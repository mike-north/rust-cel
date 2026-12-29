//! Runtime value model and CEL equality helpers.
//!
//! Rust structural equality remains available through `PartialEq`; evaluator
//! code uses the helpers in this module when CEL equality rules differ.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Arc;

/// CEL network CIDR value used by the `net.CIDR` extension type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cidr {
    /// Address component as parsed from the CEL `cidr()` constructor.
    ip: IpAddr,
    /// Prefix length in bits.
    prefix_len: u8,
}

impl Cidr {
    /// Builds a CIDR value from an address and a prefix length in bits.
    ///
    /// `prefix_len` is expected to be in `0..=32` for an IPv4 address and
    /// `0..=128` for an IPv6 address. This constructor performs **no**
    /// validation: it stores whatever `prefix_len` it is given.
    ///
    /// A prefix length outside the valid range for the address family is not an
    /// error at construction time, but evaluation treats it as **non-matching**:
    /// `containsIP` and `containsCIDR` against such a CIDR return `false` rather
    /// than raising a CEL error (the matching code only applies a mask when the
    /// prefix is in range). The `masked()` method likewise returns the address
    /// unchanged for an out-of-range prefix. Callers that need rejection of
    /// invalid prefixes should validate before constructing.
    pub fn new(ip: IpAddr, prefix_len: u8) -> Self {
        Self { ip, prefix_len }
    }

    /// Returns the address component of the CIDR network.
    pub fn ip(&self) -> IpAddr {
        self.ip
    }

    /// Returns the prefix length in bits.
    pub fn prefix_len(&self) -> u8 {
        self.prefix_len
    }
}

/// CEL runtime value model.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum Value {
    /// CEL null value.
    Null,
    /// CEL boolean value.
    Bool(bool),
    /// CEL signed integer value.
    Int(i64),
    /// CEL unsigned integer value.
    Uint(u64),
    /// CEL double-precision floating-point value.
    Double(f64),
    /// CEL string value.
    ///
    /// Backed by `Arc<str>` so cloning a [`Value::String`] is a reference-count
    /// bump rather than a heap copy. The contents are immutable; build a
    /// [`String`] and convert once (`Value::String(s.into())`) rather than
    /// mutating in place.
    String(Arc<str>),
    /// CEL bytes value.
    ///
    /// Backed by `Arc<[u8]>` for cheap structural sharing. Build a `Vec<u8>` and
    /// convert once (`Value::Bytes(v.into())`); the stored slice is immutable.
    Bytes(Arc<[u8]>),
    /// CEL protobuf enum value with its fully-qualified enum type name.
    ///
    /// This is used when an environment opts into strong protobuf enum
    /// semantics. The legacy CEL conformance mode represents the same
    /// protobuf enum constants as `Int` values instead.
    Enum {
        /// Fully-qualified protobuf enum type name.
        type_name: String,
        /// Numeric enum value, constrained by protobuf's int32 enum domain.
        value: i32,
    },
    /// CEL timestamp value, stored in protobuf `Timestamp` shape.
    ///
    /// `seconds` is the UTC Unix epoch offset and `nanos` is the non-negative
    /// fractional second component. Range validation is performed by the
    /// evaluator constructors that create timestamp values.
    Timestamp {
        /// Seconds since 1970-01-01T00:00:00Z.
        seconds: i64,
        /// Nanoseconds within the second.
        nanos: u32,
    },
    /// CEL duration value, stored in protobuf `Duration` shape.
    ///
    /// `seconds` and `nanos` are normalized with matching signs when both are
    /// non-zero. Evaluator helpers use the total-nanosecond interpretation for
    /// equality, ordering, and arithmetic.
    Duration {
        /// Whole seconds in the duration.
        seconds: i64,
        /// Fractional nanoseconds in the duration.
        nanos: i32,
    },
    /// CEL network IP address value for the `net.IP` extension type.
    Ip(IpAddr),
    /// CEL CIDR network value for the `net.CIDR` extension type.
    Cidr(Cidr),
    /// CEL list value.
    ///
    /// Backed by `Arc<[Value]>` so cloning the list — and therefore cloning a
    /// [`Value`] that contains it — is a reference-count bump. The slice is
    /// immutable; builders collect into a `Vec<Value>` and convert once
    /// (`Value::List(v.into())`).
    List(Arc<[Value]>),
    /// CEL map value.
    ///
    /// Backed by [`MapValue`], an insertion-ordered map with O(1) average-time
    /// key lookup keyed by CEL map-key equality (cross-numeric `int`/`uint`
    /// equality included). Cloning is a reference-count bump.
    Map(MapValue),
    /// CEL object value for explicitly constructed message literals.
    ///
    /// Descriptor-backed field defaults live on the checked environment rather
    /// than in this value, so the fields here remain only the values explicitly
    /// present in the source message literal or decoded protobuf payload.
    Object {
        /// Fully-qualified CEL message type name as written in source.
        type_name: String,
        /// Explicitly initialized field values, preserving source order.
        ///
        /// Backed by `Arc<[(String, Value)]>` so cloning the object shares the
        /// field storage. Builders collect into a `Vec<(String, Value)>` and
        /// convert once (`fields: v.into()`).
        fields: Arc<[(String, Value)]>,
    },
    /// CEL optional value.
    ///
    /// `None` represents `optional.none()`. `Some` carries the present value
    /// for optional chaining, aggregate-entry omission, and optional receiver
    /// methods. The boxed representation keeps the public enum size bounded as
    /// the value model grows.
    Optional(Option<Box<Value>>),
    /// CEL runtime type value, represented by the conformance type name such
    /// as `int`, `list`, or `null_type`.
    Type(String),
}

impl Value {
    /// Returns CEL's primitive view of a protobuf wrapper object.
    ///
    /// Protobuf wrapper messages are nullable message types at the protobuf
    /// boundary, but CEL evaluates explicitly boxed wrapper values as their
    /// primitive payloads. Empty wrapper literals carry the protobuf default
    /// for the payload field.
    pub fn to_protobuf_wrapper_value(&self) -> Option<Self> {
        protobuf_wrapper_value(self)
    }
}

/// Normalized lookup key for [`MapValue`].
///
/// CEL permits only `bool`, `int`, `uint`, and `string` map keys, and treats a
/// signed and unsigned integer of the same non-negative magnitude as the **same
/// key** (for example `{1: 'a'}[1u]` succeeds). This enum collapses those
/// equivalences into a single hashable representation so lookups are O(1):
///
/// - A `bool` key normalizes to [`NormalizedKey::Bool`].
/// - A `string` key normalizes to [`NormalizedKey::Str`].
/// - A non-negative `int` and any `uint` normalize to
///   [`NormalizedKey::NonNegInt`] keyed by their shared `u64` magnitude, so the
///   two compare and hash identically.
/// - A negative `int` normalizes to [`NormalizedKey::NegInt`]; it can never
///   collide with a `uint`, matching the runtime equality rule that
///   `int(-1) != uint(...)`.
///
/// Values whose variant is not a permitted map key normalize to `None` (see
/// [`NormalizedKey::from_value`]); callers reject such keys before insertion, so
/// they never reach the index.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum NormalizedKey {
    /// Normalized `bool` key.
    Bool(bool),
    /// Normalized `string` key.
    Str(Arc<str>),
    /// Non-negative `int` or any `uint`, keyed by shared `u64` magnitude.
    NonNegInt(u64),
    /// Negative `int` key; never equal to a `uint`.
    NegInt(i64),
}

impl NormalizedKey {
    /// Computes the normalized key for a candidate map key (or index value), or
    /// `None` when the value cannot name a key under CEL map-key equality.
    ///
    /// `bool`, `string`, `int`, and `uint` are the only types permitted as
    /// stored map keys. A `double` is never a *stored* key (the evaluator
    /// rejects double keys in map literals), but it can appear as an *index*:
    /// CEL compares numbers cross-type, so `{1u: 'a'}[1.0]` succeeds and
    /// `{1u: 'a'}[1.1]` does not. A `double` therefore normalizes to the same
    /// integer key as an `int`/`uint` of equal value when it is integral and in
    /// range, and to `None` otherwise (so a fractional or out-of-range index
    /// misses, producing a "no such key" error rather than a spurious match).
    fn from_value(value: &Value) -> Option<Self> {
        match value {
            Value::Bool(value) => Some(NormalizedKey::Bool(*value)),
            Value::String(value) => Some(NormalizedKey::Str(Arc::clone(value))),
            Value::Int(value) => Some(NormalizedKey::from_i64(*value)),
            Value::Uint(value) => Some(NormalizedKey::NonNegInt(*value)),
            Value::Double(value) => NormalizedKey::from_double(*value),
            _ => None,
        }
    }

    /// Normalizes a signed integer to its shared-magnitude key form.
    fn from_i64(value: i64) -> Self {
        match u64::try_from(value) {
            Ok(magnitude) => NormalizedKey::NonNegInt(magnitude),
            Err(_) => NormalizedKey::NegInt(value),
        }
    }

    /// Normalizes an integral, in-range `double` index to the integer key it
    /// names under CEL cross-numeric equality, or `None` for a fractional,
    /// non-finite, or out-of-range value.
    ///
    /// The round-trip check (`magnitude as f64 == value`) mirrors the
    /// `(int as f64) == double` rule in [`numeric_equal`], so a `double` index
    /// collides with an `int`/`uint` key exactly when those two would compare
    /// equal at runtime.
    fn from_double(value: f64) -> Option<Self> {
        if !value.is_finite() || value.fract() != 0.0 {
            return None;
        }
        if value >= 0.0 {
            let magnitude = value as u64;
            (magnitude as f64 == value).then_some(NormalizedKey::NonNegInt(magnitude))
        } else {
            let magnitude = value as i64;
            (magnitude as f64 == value).then_some(NormalizedKey::from_i64(magnitude))
        }
    }
}

/// CEL map value: insertion-ordered entries with O(1) average-time key lookup.
///
/// # Semantics
///
/// - **Insertion order is preserved.** Iteration and the entry slice returned by
///   [`MapValue::entries`] yield entries in the order they were inserted.
/// - **Key equality follows CEL map-key rules.** Keys are `bool`, `int`,
///   `uint`, or `string`; a non-negative `int` and a `uint` of the same
///   magnitude are the same key, and an integral `double` index matches an
///   integer key of equal value.
/// - **Last write wins on a duplicate key.** When [`MapValue`] is built from an
///   iterator that repeats a key, the later entry replaces the earlier one in
///   place — keeping the earlier entry's position but taking the later entry's
///   key and value. The evaluator performs
///   its own duplicate-key *rejection* for map literals and `cel.@mapInsert`
///   before constructing a [`MapValue`], so this last-write-wins rule only
///   affects host-side construction from already-unique sources (conversions,
///   protobuf decoding, value transforms), where it is never observed.
///
/// # Representation
///
/// Entries live in a shared `Arc<Vec<(Value, Value)>>` so cloning the map — and
/// therefore cloning a [`Value::Map`] — is a reference-count bump. A parallel
/// `HashMap<NormalizedKey, usize>` maps each key to its entry index for O(1)
/// average lookup; it is built once when the entries are set and shares the
/// same `Arc`-based cheap-clone lifetime as the entries.
#[derive(Debug, Clone)]
pub struct MapValue {
    /// Insertion-ordered entries, shared for cheap cloning.
    entries: Arc<Vec<(Value, Value)>>,
    /// Key → entry-index lookup table over `entries`.
    index: Arc<HashMap<NormalizedKey, usize>>,
}

impl MapValue {
    /// Returns an empty map.
    pub fn new() -> Self {
        Self {
            entries: Arc::new(Vec::new()),
            index: Arc::new(HashMap::new()),
        }
    }

    /// Builds a map from insertion-ordered entries, applying CEL map-key
    /// equality with last-write-wins on duplicate keys.
    ///
    /// Entries whose key is not a permitted CEL map-key type are retained in
    /// insertion order but are not added to the lookup index, so [`get`] will
    /// not find them. (The evaluator rejects such keys before building a map; a
    /// non-key entry here can only arise from host construction.)
    ///
    /// [`get`]: MapValue::get
    pub fn from_entries(entries: Vec<(Value, Value)>) -> Self {
        let mut ordered: Vec<(Value, Value)> = Vec::with_capacity(entries.len());
        let mut index: HashMap<NormalizedKey, usize> = HashMap::with_capacity(entries.len());
        for (key, value) in entries {
            match NormalizedKey::from_value(&key) {
                Some(normalized) => match index.get(&normalized) {
                    Some(&existing) => {
                        // Last write wins, preserving the original position.
                        ordered[existing] = (key, value);
                    }
                    None => {
                        index.insert(normalized, ordered.len());
                        ordered.push((key, value));
                    }
                },
                None => ordered.push((key, value)),
            }
        }
        Self {
            entries: Arc::new(ordered),
            index: Arc::new(index),
        }
    }

    /// Returns the number of entries in the map.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` when the map has no entries.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Borrows the entries in insertion order.
    pub fn entries(&self) -> &[(Value, Value)] {
        self.entries.as_slice()
    }

    /// Iterates the entries in insertion order.
    pub fn iter(&self) -> std::slice::Iter<'_, (Value, Value)> {
        self.entries.iter()
    }

    /// Looks up the value associated with `key` using CEL map-key equality.
    ///
    /// Returns `None` when the key is absent or is not a permitted map-key type.
    /// Lookup is O(1) on average.
    pub fn get(&self, key: &Value) -> Option<&Value> {
        let normalized = NormalizedKey::from_value(key)?;
        let entry_index = *self.index.get(&normalized)?;
        self.entries.get(entry_index).map(|(_, value)| value)
    }

    /// Returns `true` when `key` is present under CEL map-key equality.
    pub fn contains_key(&self, key: &Value) -> bool {
        self.get(key).is_some()
    }

    /// Appends an entry whose key the caller has checked is not present.
    ///
    /// Extends the backing storage in place when it is not shared; otherwise
    /// copies it first.
    pub(crate) fn insert_unique(&mut self, key: Value, value: Value) {
        if let Some(normalized) = NormalizedKey::from_value(&key) {
            Arc::make_mut(&mut self.index).insert(normalized, self.entries.len());
        }
        Arc::make_mut(&mut self.entries).push((key, value));
    }

    /// Consumes the map and returns its insertion-ordered entries.
    ///
    /// Reuses the backing allocation when this is the only reference to it;
    /// otherwise clones the entries.
    pub fn into_entries(self) -> Vec<(Value, Value)> {
        Arc::try_unwrap(self.entries).unwrap_or_else(|shared| (*shared).clone())
    }
}

impl Default for MapValue {
    fn default() -> Self {
        Self::new()
    }
}

impl PartialEq for MapValue {
    /// Compares two maps with CEL map equality: order-insensitive, recursive,
    /// and using CEL value equality (so cross-numeric keys and values compare
    /// equal). This mirrors [`Value`] equality for the [`Value::Map`] arm.
    fn eq(&self, other: &Self) -> bool {
        maps_equal(self.entries(), other.entries())
    }
}

impl FromIterator<(Value, Value)> for MapValue {
    fn from_iter<I: IntoIterator<Item = (Value, Value)>>(iter: I) -> Self {
        MapValue::from_entries(iter.into_iter().collect())
    }
}

impl From<Vec<(Value, Value)>> for MapValue {
    fn from(entries: Vec<(Value, Value)>) -> Self {
        MapValue::from_entries(entries)
    }
}

impl<'a> IntoIterator for &'a MapValue {
    type Item = &'a (Value, Value);
    type IntoIter = std::slice::Iter<'a, (Value, Value)>;

    fn into_iter(self) -> Self::IntoIter {
        self.entries.iter()
    }
}

pub(crate) fn values_equal(left: &Value, right: &Value) -> bool {
    if let Some((left, right)) = well_known_comparison_values(left, right) {
        return values_equal(&left, &right);
    }
    if let Some((left, right)) = wrapper_comparison_values(left, right) {
        return values_equal(&left, &right);
    }

    // Conformance equality is recursive, treats map entry order as irrelevant,
    // and allows dynamic numeric comparisons across int/uint/double values.
    match (left, right) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(left), Value::Bool(right)) => left == right,
        (Value::Int(left), Value::Int(right)) => left == right,
        (Value::Uint(left), Value::Uint(right)) => left == right,
        (Value::Double(left), Value::Double(right)) => {
            left == right && !left.is_nan() && !right.is_nan()
        }
        (Value::String(left), Value::String(right)) => left == right,
        (Value::Bytes(left), Value::Bytes(right)) => left == right,
        (
            Value::Enum {
                type_name: left_type,
                value: left_value,
            },
            Value::Enum {
                type_name: right_type,
                value: right_value,
            },
        ) => left_type == right_type && left_value == right_value,
        (
            Value::Timestamp {
                seconds: left_seconds,
                nanos: left_nanos,
            },
            Value::Timestamp {
                seconds: right_seconds,
                nanos: right_nanos,
            },
        ) => left_seconds == right_seconds && left_nanos == right_nanos,
        (
            Value::Duration {
                seconds: left_seconds,
                nanos: left_nanos,
            },
            Value::Duration {
                seconds: right_seconds,
                nanos: right_nanos,
            },
        ) => left_seconds == right_seconds && left_nanos == right_nanos,
        (Value::Ip(left), Value::Ip(right)) => left == right,
        (Value::Cidr(left), Value::Cidr(right)) => left == right,
        (Value::Type(left), Value::Type(right)) => left == right,
        (Value::Optional(left), Value::Optional(right)) => match (left, right) {
            (Some(left), Some(right)) => values_equal(left, right),
            (None, None) => true,
            _ => false,
        },
        (
            Value::Object {
                type_name: left_type,
                fields: left_fields,
            },
            Value::Object {
                type_name: right_type,
                fields: right_fields,
            },
        ) => left_type == right_type && object_fields_equal(left_fields, right_fields),
        (Value::List(left), Value::List(right)) => {
            left.len() == right.len()
                && left
                    .iter()
                    .zip(right.iter())
                    .all(|(left, right)| values_equal(left, right))
        }
        (Value::Map(left), Value::Map(right)) => maps_equal(left.entries(), right.entries()),
        _ => numeric_equal(left, right).unwrap_or(false),
    }
}

fn well_known_comparison_values(left: &Value, right: &Value) -> Option<(Value, Value)> {
    match (
        protobuf_json_null_value(left),
        protobuf_json_null_value(right),
    ) {
        (Some(left), Some(right)) => return Some((left, right)),
        (Some(left), None) => return Some((left, right.clone())),
        (None, Some(right)) => return Some((left.clone(), right)),
        (None, None) => {}
    }

    // Two `Any` values that both name a type and hold well-formed wire data are
    // equal exactly when those contents are, so compare a verdict for the pair.
    let (left_type, left_fields) = protobuf_any_contents(left)?;
    let (right_type, right_fields) = protobuf_any_contents(right)?;
    let equal = left_type == right_type && left_fields == right_fields;
    Some((Value::Bool(true), Value::Bool(equal)))
}

fn protobuf_json_null_value(value: &Value) -> Option<Value> {
    let Value::Object { type_name, fields } = value else {
        return None;
    };
    if type_name != "google.protobuf.Value" {
        return None;
    }
    match &fields[..] {
        [] => Some(Value::Null),
        [(field, _)] if field == "null_value" => Some(Value::Null),
        _ => None,
    }
}

/// Returns the message type name and canonical wire fields of a
/// `google.protobuf.Any`, or `None` when `value` is not a well-formed one.
fn protobuf_any_contents(value: &Value) -> Option<(&str, Vec<WireField<'_>>)> {
    let Value::Object { type_name, fields } = value else {
        return None;
    };
    if type_name != "google.protobuf.Any" {
        return None;
    }
    let type_name =
        object_string_field(fields, "type_url")?.strip_prefix("type.googleapis.com/")?;
    let value = object_bytes_field(fields, "value").unwrap_or_default();
    Some((type_name, canonical_proto_wire_fields(value)?))
}

fn object_string_field<'a>(fields: &'a [(String, Value)], name: &str) -> Option<&'a str> {
    fields.iter().find_map(|(field, value)| match value {
        Value::String(value) if field == name => Some(&**value),
        _ => None,
    })
}

fn object_bytes_field<'a>(fields: &'a [(String, Value)], name: &str) -> Option<&'a [u8]> {
    fields.iter().find_map(|(field, value)| match value {
        Value::Bytes(value) if field == name => Some(&**value),
        Value::String(value) if field == name => Some(value.as_bytes()),
        _ => None,
    })
}

/// One top-level protobuf field: its number, wire type, and raw payload.
type WireField<'a> = (u64, u64, &'a [u8]);

fn canonical_proto_wire_fields(bytes: &[u8]) -> Option<Vec<WireField<'_>>> {
    // Any equality needs protobuf field-order-insensitive comparison, but this
    // crate does not have descriptors yet. Canonicalize only the top-level wire
    // fields and keep each field payload raw; this preserves bytewise fallback
    // behavior for nested unknown messages while allowing reordered known
    // top-level fields to compare equal.
    let mut index = 0usize;
    let mut fields = Vec::new();

    while index < bytes.len() {
        let key = read_varint(bytes, &mut index)?;
        let field_number = key >> 3;
        let wire_type = key & 0x07;
        if field_number == 0 {
            return None;
        }
        let payload_start = index;
        match wire_type {
            0 => {
                read_varint(bytes, &mut index)?;
            }
            1 => {
                index = index.checked_add(8)?;
                if index > bytes.len() {
                    return None;
                }
            }
            2 => {
                let len = usize::try_from(read_varint(bytes, &mut index)?).ok()?;
                index = index.checked_add(len)?;
                if index > bytes.len() {
                    return None;
                }
            }
            5 => {
                index = index.checked_add(4)?;
                if index > bytes.len() {
                    return None;
                }
            }
            _ => return None,
        }
        fields.push((field_number, wire_type, &bytes[payload_start..index]));
    }

    // The sort is stable, so repeated occurrences of a field keep their order.
    fields.sort_by_key(|(field_number, wire_type, _)| (*field_number, *wire_type));
    Some(fields)
}

fn read_varint(bytes: &[u8], index: &mut usize) -> Option<u64> {
    let mut shift = 0u32;
    let mut value = 0u64;
    while *index < bytes.len() && shift < 64 {
        let byte = bytes[*index];
        *index += 1;
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some(value);
        }
        shift += 7;
    }
    None
}

fn wrapper_comparison_values(left: &Value, right: &Value) -> Option<(Value, Value)> {
    match (protobuf_wrapper_value(left), protobuf_wrapper_value(right)) {
        (Some(left), Some(right)) => Some((left, right)),
        (Some(left), None) => Some((left, right.clone())),
        (None, Some(right)) => Some((left.clone(), right)),
        (None, None) => None,
    }
}

fn protobuf_wrapper_value(value: &Value) -> Option<Value> {
    let Value::Object { type_name, fields } = value else {
        return None;
    };
    let default = protobuf_wrapper_default(type_name)?;
    match &fields[..] {
        [] => Some(default),
        [(field, value)] if field == "value" => protobuf_wrapper_payload(type_name, value),
        _ => None,
    }
}

fn protobuf_wrapper_payload(type_name: &str, value: &Value) -> Option<Value> {
    match (type_name, value) {
        ("google.protobuf.BytesValue", Value::String(value)) => {
            Some(Value::Bytes(value.as_bytes().into()))
        }
        ("google.protobuf.FloatValue", Value::Double(value)) => {
            Some(Value::Double(f64::from(*value as f32)))
        }
        ("google.protobuf.UInt32Value" | "google.protobuf.UInt64Value", Value::Int(value)) => {
            u64::try_from(*value).ok().map(Value::Uint)
        }
        _ => Some(value.clone()),
    }
}

fn protobuf_wrapper_default(type_name: &str) -> Option<Value> {
    // CEL treats explicitly constructed protobuf wrappers as boxed primitive
    // values for equality; empty wrappers carry the protobuf default for their
    // primitive payload. Unset message fields are handled separately by select.
    match type_name {
        "google.protobuf.BoolValue" => Some(Value::Bool(false)),
        "google.protobuf.BytesValue" => Some(Value::Bytes(Arc::from([] as [u8; 0]))),
        "google.protobuf.DoubleValue" | "google.protobuf.FloatValue" => Some(Value::Double(0.0)),
        "google.protobuf.Int32Value" | "google.protobuf.Int64Value" => Some(Value::Int(0)),
        "google.protobuf.StringValue" => Some(Value::String(Arc::from(""))),
        "google.protobuf.UInt32Value" | "google.protobuf.UInt64Value" => Some(Value::Uint(0)),
        _ => None,
    }
}

fn maps_equal(left: &[(Value, Value)], right: &[(Value, Value)]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut matched = vec![false; right.len()];
    'outer: for (left_key, left_value) in left {
        for (index, (right_key, right_value)) in right.iter().enumerate() {
            if !matched[index]
                && values_equal(left_key, right_key)
                && values_equal(left_value, right_value)
            {
                matched[index] = true;
                continue 'outer;
            }
        }
        return false;
    }
    true
}

fn object_fields_equal(left: &[(String, Value)], right: &[(String, Value)]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut matched = vec![false; right.len()];
    'outer: for (left_key, left_value) in left {
        for (index, (right_key, right_value)) in right.iter().enumerate() {
            if !matched[index] && left_key == right_key && values_equal(left_value, right_value) {
                matched[index] = true;
                continue 'outer;
            }
        }
        return false;
    }
    true
}

fn numeric_equal(left: &Value, right: &Value) -> Option<bool> {
    match (left, right) {
        (Value::Int(left), Value::Uint(right)) | (Value::Uint(right), Value::Int(left)) => {
            u64::try_from(*left).ok().map(|left| left == *right)
        }
        (Value::Int(left), Value::Double(right)) | (Value::Double(right), Value::Int(left)) => {
            Some(!right.is_nan() && (*left as f64) == *right)
        }
        (Value::Uint(left), Value::Double(right)) | (Value::Double(right), Value::Uint(left)) => {
            Some(!right.is_nan() && (*left as f64) == *right)
        }
        _ => None,
    }
}

pub(crate) fn numeric_ordering(left: &Value, right: &Value) -> Option<std::cmp::Ordering> {
    match (left, right) {
        (Value::Int(left), Value::Uint(right)) => Some(if *left < 0 {
            std::cmp::Ordering::Less
        } else {
            u64::try_from(*left)
                .expect("non-negative i64 fits u64")
                .cmp(right)
        }),
        (Value::Uint(left), Value::Int(right)) => Some(if *right < 0 {
            std::cmp::Ordering::Greater
        } else {
            left.cmp(&u64::try_from(*right).expect("non-negative i64 fits u64"))
        }),
        (Value::Int(left), Value::Double(right)) => (*left as f64).partial_cmp(right),
        (Value::Double(left), Value::Int(right)) => left.partial_cmp(&(*right as f64)),
        (Value::Uint(left), Value::Double(right)) => (*left as f64).partial_cmp(right),
        (Value::Double(left), Value::Uint(right)) => left.partial_cmp(&(*right as f64)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    //! Unit coverage for [`MapValue`] key semantics.
    //!
    //! The cross-numeric and fractional-index cases trace to the CEL spec
    //! `fields.textproto` map-key tests:
    //!
    //! @see <https://github.com/google/cel-spec/blob/master/tests/simple/testdata/fields.textproto>
    //! @see <https://github.com/google/cel-spec/blob/master/doc/langdef.md>

    use super::*;

    fn s(value: &str) -> Value {
        Value::String(Arc::from(value))
    }

    #[test]
    fn lookup_treats_int_and_uint_of_equal_magnitude_as_one_key() {
        // cel-spec `map_key_mixed_numbers_*`: `{1u: ...}[1]` and `{1: ...}[1u]`
        // resolve to the same entry because non-negative int and uint of equal
        // magnitude are the same key.
        let map = MapValue::from_entries(vec![(Value::Uint(1), s("a")), (Value::Int(2), s("b"))]);
        assert_eq!(map.get(&Value::Int(1)), Some(&s("a")));
        assert_eq!(map.get(&Value::Uint(1)), Some(&s("a")));
        assert_eq!(map.get(&Value::Uint(2)), Some(&s("b")));
        assert_eq!(map.get(&Value::Int(2)), Some(&s("b")));
    }

    #[test]
    fn lookup_matches_integral_double_index_against_integer_key() {
        // cel-spec `map_key_mixed_numbers_double_key`:
        // `{1u: 1.0, 2: 2.0, 3u: 3.0}[3.0]` == 3.0.
        let map = MapValue::from_entries(vec![
            (Value::Uint(1), Value::Double(1.0)),
            (Value::Int(2), Value::Double(2.0)),
            (Value::Uint(3), Value::Double(3.0)),
        ]);
        assert_eq!(map.get(&Value::Double(3.0)), Some(&Value::Double(3.0)));
        assert_eq!(map.get(&Value::Double(2.0)), Some(&Value::Double(2.0)));
    }

    #[test]
    fn lookup_rejects_fractional_or_out_of_range_double_index() {
        // cel-spec `map_key_mixed_numbers_lossy_double_key`:
        // `{...}[3.1]` is a "no such key" error, i.e. the index does not match.
        let map = MapValue::from_entries(vec![(Value::Uint(3), Value::Double(3.0))]);
        assert_eq!(map.get(&Value::Double(3.1)), None);
        assert_eq!(map.get(&Value::Double(f64::NAN)), None);
        // 1e20 exceeds u64::MAX; it must not saturate into a spurious match.
        assert_eq!(map.get(&Value::Double(1e20)), None);
    }

    #[test]
    fn negative_int_key_never_collides_with_uint() {
        // `int(-1)` and any `uint` are distinct keys at runtime.
        let map = MapValue::from_entries(vec![(Value::Int(-1), s("neg"))]);
        assert_eq!(map.get(&Value::Int(-1)), Some(&s("neg")));
        assert_eq!(map.get(&Value::Double(-1.0)), Some(&s("neg")));
        assert_eq!(map.get(&Value::Uint(u64::MAX)), None);
    }

    #[test]
    fn iteration_preserves_insertion_order() {
        let map = MapValue::from_entries(vec![
            (s("z"), Value::Int(1)),
            (s("a"), Value::Int(2)),
            (s("m"), Value::Int(3)),
        ]);
        let keys: Vec<&Value> = map.iter().map(|(key, _)| key).collect();
        assert_eq!(keys, vec![&s("z"), &s("a"), &s("m")]);
    }

    #[test]
    fn duplicate_key_keeps_first_position_with_last_entry() {
        // Host-side construction with a repeated key (here `1` and `1u`, the
        // same key under cross-numeric equality): the later entry replaces the
        // earlier one in place, so the slot keeps its original *position* but
        // takes the later entry's key and value. The evaluator rejects literal
        // duplicates before this point, so this path only affects host
        // construction from otherwise-unique sources.
        let map = MapValue::from_entries(vec![
            (Value::Int(1), s("first")),
            (Value::Int(2), s("other")),
            (Value::Uint(1), s("second")),
        ]);
        assert_eq!(map.len(), 2);
        assert_eq!(map.get(&Value::Int(1)), Some(&s("second")));
        assert_eq!(map.get(&Value::Uint(1)), Some(&s("second")));
        // Position 0 is retained; its entry is now the later (key, value) pair.
        let entries = map.entries();
        assert_eq!(entries[0], (Value::Uint(1), s("second")));
        assert_eq!(entries[1], (Value::Int(2), s("other")));
    }

    #[test]
    fn equality_is_order_insensitive_and_cross_numeric() {
        // CEL map equality ignores entry order and compares values with CEL
        // numeric rules, so int/uint/double of equal magnitude match.
        let left = MapValue::from_entries(vec![(s("a"), Value::Int(1)), (s("b"), Value::Uint(2))]);
        let right =
            MapValue::from_entries(vec![(s("b"), Value::Double(2.0)), (s("a"), Value::Uint(1))]);
        assert_eq!(left, right);

        let different =
            MapValue::from_entries(vec![(s("a"), Value::Int(1)), (s("b"), Value::Int(3))]);
        assert_ne!(left, different);
    }

    #[test]
    fn into_entries_round_trips_through_from_entries() {
        let entries = vec![(s("a"), Value::Int(1)), (s("b"), Value::Int(2))];
        let map = MapValue::from_entries(entries.clone());
        assert_eq!(map.into_entries(), entries);
    }

    #[test]
    fn non_key_typed_index_returns_none() {
        // A list or null index can never name a map key.
        let map = MapValue::from_entries(vec![(s("a"), Value::Int(1))]);
        assert_eq!(map.get(&Value::Null), None);
        assert_eq!(map.get(&Value::List(Arc::from([] as [Value; 0]))), None);
    }

    // -----------------------------------------------------------------------
    // values_equal: reflexivity, symmetry, transitivity
    // -----------------------------------------------------------------------
    // CEL spec §5 defines equality as an equivalence relation for same-type
    // values. The cross-numeric cases follow from §6.2 numeric comparison.
    // @see https://github.com/google/cel-spec/blob/master/doc/langdef.md#6-equality

    #[test]
    fn equality_is_reflexive_for_same_type_scalars() {
        // A value must equal itself for every scalar type.
        let scalars: Vec<Value> = vec![
            Value::Null,
            Value::Bool(true),
            Value::Bool(false),
            Value::Int(0),
            Value::Int(i64::MIN),
            Value::Int(i64::MAX),
            Value::Uint(0),
            Value::Uint(u64::MAX),
            Value::Double(0.0),
            Value::Double(-0.0),
            Value::Double(f64::INFINITY),
            Value::Double(f64::NEG_INFINITY),
            Value::String(Arc::from("")),
            Value::String(Arc::from("hello")),
            Value::Bytes(Arc::from([] as [u8; 0])),
            Value::Bytes(Arc::from([1u8, 2, 3] as [u8; 3])),
        ];
        for v in &scalars {
            assert!(values_equal(v, v), "value should equal itself: {v:?}");
        }
    }

    #[test]
    fn nan_is_not_equal_to_nan() {
        // CEL spec §6.2: NaN != NaN (IEEE 754 semantics preserved).
        assert!(
            !values_equal(&Value::Double(f64::NAN), &Value::Double(f64::NAN)),
            "NaN must not equal NaN"
        );
    }

    #[test]
    fn equality_is_symmetric_for_same_type() {
        // If values_equal(a, b) then values_equal(b, a).
        let pairs: Vec<(Value, Value)> = vec![
            (Value::Int(1), Value::Int(1)),
            (Value::Uint(5), Value::Uint(5)),
            (Value::Bool(true), Value::Bool(true)),
            (s("abc"), s("abc")),
        ];
        for (a, b) in &pairs {
            assert_eq!(
                values_equal(a, b),
                values_equal(b, a),
                "equality must be symmetric: {a:?} vs {b:?}"
            );
        }
    }

    #[test]
    fn cross_numeric_int_equals_uint() {
        // CEL spec §6.2: `int(1) == uint(1)` is true.
        assert!(values_equal(&Value::Int(1), &Value::Uint(1)));
        assert!(values_equal(&Value::Uint(1), &Value::Int(1)));
    }

    #[test]
    fn cross_numeric_int_equals_double() {
        // CEL spec §6.2: `int(2) == double(2.0)` is true.
        assert!(values_equal(&Value::Int(2), &Value::Double(2.0)));
        assert!(values_equal(&Value::Double(2.0), &Value::Int(2)));
    }

    #[test]
    fn cross_numeric_uint_equals_double() {
        // CEL spec §6.2: `uint(3) == double(3.0)` is true.
        assert!(values_equal(&Value::Uint(3), &Value::Double(3.0)));
        assert!(values_equal(&Value::Double(3.0), &Value::Uint(3)));
    }

    #[test]
    fn cross_numeric_negative_int_does_not_equal_uint() {
        // Negative int can never equal a uint.
        assert!(!values_equal(&Value::Int(-1), &Value::Uint(0)));
        assert!(!values_equal(&Value::Uint(0), &Value::Int(-1)));
    }

    #[test]
    fn cross_numeric_fractional_double_does_not_equal_int() {
        // 1.5 ≠ int(1) since 1.5 is not integral.
        assert!(!values_equal(&Value::Double(1.5), &Value::Int(1)));
    }

    #[test]
    fn equality_is_transitive_for_cross_numeric() {
        // int(1) == uint(1) and uint(1) == double(1.0) → int(1) == double(1.0).
        let a = Value::Int(1);
        let b = Value::Uint(1);
        let c = Value::Double(1.0);
        assert!(values_equal(&a, &b), "int(1) == uint(1)");
        assert!(values_equal(&b, &c), "uint(1) == double(1.0)");
        assert!(
            values_equal(&a, &c),
            "int(1) == double(1.0) by transitivity"
        );
    }

    #[test]
    fn different_types_without_numeric_relation_are_unequal() {
        // Bool and Int are not cross-numerically equal.
        assert!(!values_equal(&Value::Bool(true), &Value::Int(1)));
        assert!(!values_equal(&Value::Null, &Value::Bool(false)));
        assert!(!values_equal(
            &Value::String(Arc::from("1")),
            &Value::Int(1)
        ));
    }

    // -----------------------------------------------------------------------
    // MapValue: additional edge cases
    // -----------------------------------------------------------------------

    #[test]
    fn empty_map_is_equal_to_itself() {
        let empty = MapValue::new();
        assert_eq!(empty, MapValue::new());
    }

    #[test]
    fn map_with_different_lengths_are_unequal() {
        let one = MapValue::from_entries(vec![(s("a"), Value::Int(1))]);
        let two = MapValue::from_entries(vec![(s("a"), Value::Int(1)), (s("b"), Value::Int(2))]);
        assert_ne!(one, two);
    }

    #[test]
    fn contains_key_respects_cross_numeric_equality() {
        let map = MapValue::from_entries(vec![(Value::Int(0), s("zero"))]);
        assert!(map.contains_key(&Value::Uint(0)));
        assert!(map.contains_key(&Value::Double(0.0)));
        assert!(!map.contains_key(&Value::Double(0.1)));
    }

    #[test]
    fn empty_map_is_empty_and_len_zero() {
        let map = MapValue::new();
        assert!(map.is_empty());
        assert_eq!(map.len(), 0);
    }

    #[test]
    fn non_empty_map_is_not_empty() {
        let map = MapValue::from_entries(vec![(s("x"), Value::Int(1))]);
        assert!(!map.is_empty());
        assert_eq!(map.len(), 1);
    }

    #[test]
    fn from_iterator_builds_map() {
        let entries = vec![(Value::from("k"), Value::Int(99))];
        let map: MapValue = entries.into_iter().collect();
        assert_eq!(map.get(&Value::from("k")), Some(&Value::Int(99)));
    }
}
