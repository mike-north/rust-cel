//! The tagged-JSON value form shared by both sides of the differential harness.
//!
//! The cel-go shim (`tools/diffharness/go/main.go`) encodes every CEL result
//! value into a single-key tagged JSON object so that types JSON cannot
//! distinguish (int vs uint vs double, list vs map order) round-trip losslessly.
//! This module mirrors that encoding for the Rust `cel` crate's [`cel::Value`]
//! and parses the Go side's wire form into the same [`TaggedValue`] tree, so the
//! two outcomes can be compared structurally.
//!
//! See `tools/diffharness/README.md` for the canonical normalization rules.

use std::cmp::Ordering;

use base64::Engine as _;
use cel::Value;
use serde_json::Value as Json;

/// A CEL value normalized into the comparison form shared by both engines.
///
/// Doubles are stored as `f64` (not text) so the comparison is by IEEE-754
/// value rather than by the textual float formatting each language happens to
/// produce. Maps are stored as a `Vec` of pairs sorted by the canonical JSON
/// encoding of the key, matching the Go side's deterministic ordering.
#[derive(Debug, Clone, PartialEq)]
pub enum TaggedValue {
    /// CEL `null`.
    Null,
    /// CEL `bool`.
    Bool(bool),
    /// CEL `int` (signed 64-bit).
    Int(i64),
    /// CEL `uint` (unsigned 64-bit).
    Uint(u64),
    /// CEL `double`. Any two NaN values are considered equal (both engines
    /// producing NaN is agreement regardless of bit-pattern differences), while
    /// `+0.0` and `-0.0` remain distinct (a real divergence worth surfacing).
    Double(Double),
    /// CEL `string`.
    String(String),
    /// CEL `bytes`, stored decoded.
    Bytes(Vec<u8>),
    /// CEL `list`.
    List(Vec<TaggedValue>),
    /// CEL `map`, key/value pairs sorted by canonical key JSON.
    Map(Vec<(TaggedValue, TaggedValue)>),
    /// CEL runtime `type` value, by type name (e.g. `int`, `list`,
    /// `google.protobuf.Timestamp`).
    Type(String),
    /// CEL `google.protobuf.Timestamp`, RFC3339 UTC.
    Timestamp(String),
    /// CEL `google.protobuf.Duration`, canonical `<seconds>s` form.
    Duration(String),
    /// A value with no comparable cel-go default-environment encoding (e.g. a
    /// rust-only extension type, a constructed protobuf message, or an
    /// optional). Carries a short descriptor so SKIP reasons are actionable.
    Unrepresentable(String),
}

/// IEEE-754 double wrapper with total-equality and total-ordering semantics so
/// `TaggedValue` can derive `PartialEq` and sort map keys deterministically.
///
/// Equality semantics for the differential harness:
/// - **Any two NaN values are equal**: if both engines produce NaN (regardless
///   of sign bit or payload), that is agreement, not a difference. Rust's
///   `0.0 / 0.0` and Go's `math.NaN()` can have different bit patterns, so
///   comparing by raw bits would produce a spurious DIFFER.
/// - **`+0.0` and `-0.0` are distinct**: both engines producing signed zeros
///   that differ is a real divergence; raw-bit comparison preserves this.
/// - **A NaN and a non-NaN are always unequal**: if one engine returns NaN and
///   the other returns any non-NaN, that is a real value divergence.
#[derive(Debug, Clone, Copy)]
pub struct Double(pub f64);

impl PartialEq for Double {
    fn eq(&self, other: &Self) -> bool {
        match (self.0.is_nan(), other.0.is_nan()) {
            // Both NaN → agreement regardless of bit-pattern differences
            // between engines (Rust's 0.0/0.0 vs Go's math.NaN() can differ).
            (true, true) => true,
            // One NaN, one non-NaN → genuine divergence.
            (true, false) | (false, true) => false,
            // Neither NaN → compare by raw bits so +0.0 ≠ -0.0.
            (false, false) => self.0.to_bits() == other.0.to_bits(),
        }
    }
}

/// Errors produced while decoding the cel-go shim's tagged JSON wire form.
#[derive(Debug)]
pub struct TaggedDecodeError(pub String);

impl std::fmt::Display for TaggedDecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "tagged value decode error: {}", self.0)
    }
}

impl std::error::Error for TaggedDecodeError {}

impl TaggedValue {
    /// Normalizes a rust-cel [`Value`] into the shared tagged form.
    ///
    /// Variants with no cel-go default-environment counterpart (extension IP /
    /// CIDR types, constructed protobuf messages, optionals, strong enum
    /// values) map to [`TaggedValue::Unrepresentable`] with a reason string so
    /// the diff driver records a SKIP rather than a spurious DIFFER.
    pub fn from_cel_value(value: &Value) -> Self {
        match value {
            Value::Null => TaggedValue::Null,
            Value::Bool(b) => TaggedValue::Bool(*b),
            Value::Int(i) => TaggedValue::Int(*i),
            Value::Uint(u) => TaggedValue::Uint(*u),
            Value::Double(d) => TaggedValue::Double(Double(*d)),
            Value::String(s) => TaggedValue::String(s.to_string()),
            Value::Bytes(b) => TaggedValue::Bytes(b.to_vec()),
            Value::List(items) => {
                TaggedValue::List(items.iter().map(TaggedValue::from_cel_value).collect())
            }
            Value::Map(entries) => {
                let mut pairs: Vec<(TaggedValue, TaggedValue)> = entries
                    .iter()
                    .map(|(k, v)| {
                        (
                            TaggedValue::from_cel_value(k),
                            TaggedValue::from_cel_value(v),
                        )
                    })
                    .collect();
                sort_map_pairs(&mut pairs);
                TaggedValue::Map(pairs)
            }
            Value::Type(name) => TaggedValue::Type(name.clone()),
            Value::Timestamp { seconds, nanos } => {
                TaggedValue::Timestamp(format_timestamp(*seconds, *nanos))
            }
            Value::Duration { seconds, nanos } => {
                TaggedValue::Duration(format_duration(*seconds, *nanos))
            }
            // Variants below have no comparable value in cel-go's default
            // environment as configured by the shim. The driver turns these
            // into SKIPs rather than DIFFERs.
            Value::Enum { type_name, value } => {
                TaggedValue::Unrepresentable(format!("strong enum {type_name}={value}"))
            }
            Value::Object { type_name, .. } => {
                TaggedValue::Unrepresentable(format!("constructed message {type_name}"))
            }
            Value::Optional(_) => TaggedValue::Unrepresentable("optional value".to_owned()),
            Value::Ip(_) => TaggedValue::Unrepresentable("net.IP extension value".to_owned()),
            Value::Cidr(_) => TaggedValue::Unrepresentable("net.CIDR extension value".to_owned()),
            // `cel::Value` is `#[non_exhaustive]`: fail closed by treating any
            // future variant as unrepresentable rather than silently comparing
            // it as some default form.
            other => {
                TaggedValue::Unrepresentable(format!("unhandled cel value variant: {other:?}"))
            }
        }
    }

    /// Normalizes a conformance-spec `ConformanceValue` into the shared tagged
    /// form. Used to attribute a rust/cel-go value disagreement against the
    /// CEL-spec-expected value. Mirrors [`TaggedValue::from_cel_value`].
    pub fn from_conformance_value(value: &cel_conformance::matcher::ConformanceValue) -> Self {
        use cel_conformance::matcher::ConformanceValue as Cv;
        match value {
            Cv::Null => TaggedValue::Null,
            Cv::Bool(b) => TaggedValue::Bool(*b),
            Cv::Int(i) => TaggedValue::Int(*i),
            Cv::Uint(u) => TaggedValue::Uint(*u),
            Cv::Double(d) => TaggedValue::Double(Double(*d)),
            Cv::String(s) => TaggedValue::String(s.clone()),
            Cv::Bytes(b) => TaggedValue::Bytes(b.clone()),
            Cv::List(items) => TaggedValue::List(
                items
                    .iter()
                    .map(TaggedValue::from_conformance_value)
                    .collect(),
            ),
            Cv::Map(entries) => {
                let mut pairs: Vec<(TaggedValue, TaggedValue)> = entries
                    .iter()
                    .map(|(k, v)| {
                        (
                            TaggedValue::from_conformance_value(k),
                            TaggedValue::from_conformance_value(v),
                        )
                    })
                    .collect();
                sort_map_pairs(&mut pairs);
                TaggedValue::Map(pairs)
            }
            Cv::Type(name) => TaggedValue::Type(name.clone()),
            Cv::Timestamp { seconds, nanos } => {
                TaggedValue::Timestamp(format_timestamp(*seconds, *nanos))
            }
            Cv::Duration { seconds, nanos } => {
                TaggedValue::Duration(format_duration(*seconds, *nanos))
            }
            Cv::Enum { type_name, value } => {
                TaggedValue::Unrepresentable(format!("strong enum {type_name}={value}"))
            }
            Cv::Object { type_name, .. } => {
                TaggedValue::Unrepresentable(format!("constructed message {type_name}"))
            }
            Cv::Optional(_) => TaggedValue::Unrepresentable("optional value".to_owned()),
            Cv::Ip(_) => TaggedValue::Unrepresentable("net.IP extension value".to_owned()),
            Cv::Cidr(_) => TaggedValue::Unrepresentable("net.CIDR extension value".to_owned()),
        }
    }

    /// Parses the cel-go shim's tagged JSON object into a [`TaggedValue`].
    pub fn from_go_json(json: &Json) -> Result<Self, TaggedDecodeError> {
        let obj = json
            .as_object()
            .ok_or_else(|| TaggedDecodeError(format!("expected tagged object, got {json}")))?;
        let (tag, payload) = match obj.iter().next() {
            Some(entry) if obj.len() == 1 => entry,
            _ => {
                return Err(TaggedDecodeError(format!(
                    "expected single-key tagged object, got {json}"
                )))
            }
        };
        match tag.as_str() {
            "null" => {
                if payload.is_null() {
                    Ok(TaggedValue::Null)
                } else {
                    Err(TaggedDecodeError(format!(
                        "null tag payload must be JSON null, got {payload}"
                    )))
                }
            }
            "bool" => payload
                .as_bool()
                .map(TaggedValue::Bool)
                .ok_or_else(|| TaggedDecodeError(format!("bool tag with non-bool {payload}"))),
            "int" => decode_int_string(payload).map(TaggedValue::Int),
            "uint" => decode_uint_string(payload).map(TaggedValue::Uint),
            "double" => decode_double(payload).map(|d| TaggedValue::Double(Double(d))),
            "string" => payload
                .as_str()
                .map(|s| TaggedValue::String(s.to_owned()))
                .ok_or_else(|| TaggedDecodeError(format!("string tag with non-string {payload}"))),
            "bytes" => decode_bytes(payload).map(TaggedValue::Bytes),
            "list" => decode_list(payload),
            "map" => decode_map(payload),
            "type" => payload
                .as_str()
                .map(|s| TaggedValue::Type(s.to_owned()))
                .ok_or_else(|| TaggedDecodeError(format!("type tag with non-string {payload}"))),
            "timestamp" => payload
                .as_str()
                .map(|s| TaggedValue::Timestamp(s.to_owned()))
                .ok_or_else(|| {
                    TaggedDecodeError(format!("timestamp tag with non-string {payload}"))
                }),
            "duration" => payload
                .as_str()
                .map(|s| TaggedValue::Duration(s.to_owned()))
                .ok_or_else(|| {
                    TaggedDecodeError(format!("duration tag with non-string {payload}"))
                }),
            other => Err(TaggedDecodeError(format!("unknown value tag {other:?}"))),
        }
    }

    /// Recursively reports whether any node in this value is unrepresentable.
    ///
    /// A list or map can contain an unrepresentable element (e.g. a list of
    /// optionals) even when the aggregate itself encodes fine; such a value
    /// cannot be faithfully compared and is treated as a SKIP.
    pub fn contains_unrepresentable(&self) -> Option<&str> {
        match self {
            TaggedValue::Unrepresentable(reason) => Some(reason),
            TaggedValue::List(items) => {
                items.iter().find_map(TaggedValue::contains_unrepresentable)
            }
            TaggedValue::Map(pairs) => pairs.iter().find_map(|(k, v)| {
                k.contains_unrepresentable()
                    .or_else(|| v.contains_unrepresentable())
            }),
            _ => None,
        }
    }
}

/// Sorts map pairs by the canonical encoding of the key so both engines order
/// entries identically. The Go side sorts by the JSON text of the tagged key;
/// we reproduce that by serializing each key to canonical JSON.
fn sort_map_pairs(pairs: &mut [(TaggedValue, TaggedValue)]) {
    pairs.sort_by(|(ka, _), (kb, _)| canonical_key_cmp(ka, kb));
}

/// Orders two tagged keys to match the Go side's `sort.Slice` over the JSON
/// text of the key. We compare structurally in a way that is consistent with
/// that text ordering for the scalar key types CEL permits (int, uint, double,
/// bool, string), falling back to a stable per-variant order otherwise.
fn canonical_key_cmp(a: &TaggedValue, b: &TaggedValue) -> Ordering {
    // The Go side serializes the *tagged* key to JSON and sorts lexically. We
    // reproduce the exact same bytes here so the orderings are identical, then
    // compare those byte strings.
    canonical_key_json(a).cmp(&canonical_key_json(b))
}

/// Reproduces the Go side's canonical JSON encoding of a tagged key, used only
/// for deterministic map-entry ordering. Mirrors Go's `json.Marshal` of the
/// `map[string]any` tagged form (keys quoted, ints/uints as decimal strings,
/// doubles via the shared sentinel form).
fn canonical_key_json(value: &TaggedValue) -> String {
    match value {
        TaggedValue::Null => "{\"null\":null}".to_owned(),
        TaggedValue::Bool(b) => format!("{{\"bool\":{b}}}"),
        TaggedValue::Int(i) => format!("{{\"int\":\"{i}\"}}"),
        TaggedValue::Uint(u) => format!("{{\"uint\":\"{u}\"}}"),
        TaggedValue::Double(d) => format!("{{\"double\":{}}}", go_double_json(d.0)),
        TaggedValue::String(s) => {
            format!(
                "{{\"string\":{}}}",
                serde_json::to_string(s).unwrap_or_default()
            )
        }
        // Non-scalar keys are not valid CEL map keys; keep a stable fallback.
        other => format!("{other:?}"),
    }
}

/// Reproduces Go's `encoding/json` rendering of a float64 for the canonical key
/// ordering only. Non-finite values use the shared string sentinels.
fn go_double_json(d: f64) -> String {
    if d.is_nan() {
        "\"NaN\"".to_owned()
    } else if d.is_infinite() {
        if d > 0.0 {
            "\"Inf\"".to_owned()
        } else {
            "\"-Inf\"".to_owned()
        }
    } else {
        // serde_json renders integral floats as `1.0`; Go renders `1`. The
        // difference is harmless here: CEL's type checker restricts map keys to
        // int, uint, bool, and string — doubles are never valid map keys in a
        // well-typed program. `go_double_json` therefore cannot influence any
        // real key sort order; it exists only as a stable fallback in case a
        // type-check bypass or future extension ever produces a double key.
        serde_json::Number::from_f64(d)
            .map(|n| n.to_string())
            .unwrap_or_else(|| d.to_string())
    }
}

fn decode_int_string(payload: &Json) -> Result<i64, TaggedDecodeError> {
    payload
        .as_str()
        .ok_or_else(|| TaggedDecodeError(format!("int tag with non-string {payload}")))?
        .parse::<i64>()
        .map_err(|e| TaggedDecodeError(format!("int parse: {e}")))
}

fn decode_uint_string(payload: &Json) -> Result<u64, TaggedDecodeError> {
    payload
        .as_str()
        .ok_or_else(|| TaggedDecodeError(format!("uint tag with non-string {payload}")))?
        .parse::<u64>()
        .map_err(|e| TaggedDecodeError(format!("uint parse: {e}")))
}

fn decode_double(payload: &Json) -> Result<f64, TaggedDecodeError> {
    match payload {
        Json::Number(n) => n
            .as_f64()
            .ok_or_else(|| TaggedDecodeError(format!("double number out of range: {n}"))),
        Json::String(s) => match s.as_str() {
            "NaN" => Ok(f64::NAN),
            "Inf" => Ok(f64::INFINITY),
            "-Inf" => Ok(f64::NEG_INFINITY),
            other => Err(TaggedDecodeError(format!(
                "unknown double sentinel {other:?}"
            ))),
        },
        other => Err(TaggedDecodeError(format!("double tag with {other}"))),
    }
}

fn decode_bytes(payload: &Json) -> Result<Vec<u8>, TaggedDecodeError> {
    let text = payload
        .as_str()
        .ok_or_else(|| TaggedDecodeError(format!("bytes tag with non-string {payload}")))?;
    base64::engine::general_purpose::STANDARD
        .decode(text)
        .map_err(|e| TaggedDecodeError(format!("bytes base64 decode: {e}")))
}

fn decode_list(payload: &Json) -> Result<TaggedValue, TaggedDecodeError> {
    let items = payload
        .as_array()
        .ok_or_else(|| TaggedDecodeError(format!("list tag with non-array {payload}")))?;
    let mut decoded = Vec::with_capacity(items.len());
    for item in items {
        decoded.push(TaggedValue::from_go_json(item)?);
    }
    Ok(TaggedValue::List(decoded))
}

fn decode_map(payload: &Json) -> Result<TaggedValue, TaggedDecodeError> {
    let entries = payload
        .as_array()
        .ok_or_else(|| TaggedDecodeError(format!("map tag with non-array {payload}")))?;
    let mut pairs = Vec::with_capacity(entries.len());
    for entry in entries {
        let pair = entry
            .as_array()
            .filter(|pair| pair.len() == 2)
            .ok_or_else(|| TaggedDecodeError(format!("map entry not a [k,v] pair: {entry}")))?;
        let key = TaggedValue::from_go_json(&pair[0])?;
        let val = TaggedValue::from_go_json(&pair[1])?;
        pairs.push((key, val));
    }
    // The Go side already sorts; re-sort here so equality is order-independent
    // regardless of which side produced the entries.
    sort_map_pairs(&mut pairs);
    Ok(TaggedValue::Map(pairs))
}

/// Renders a timestamp in canonical RFC3339 UTC form matching Go's
/// `time.RFC3339Nano`: a `Z`-suffixed UTC instant, fractional seconds present
/// only when non-zero and with trailing zeros trimmed.
fn format_timestamp(seconds: i64, nanos: u32) -> String {
    use chrono::{TimeZone, Utc};
    // rust-cel constrains timestamps to protobuf's valid range, so this maps
    // cleanly. Fall back to a sentinel only if a value somehow escapes range.
    match Utc.timestamp_opt(seconds, nanos) {
        chrono::LocalResult::Single(dt) => {
            if nanos == 0 {
                dt.format("%Y-%m-%dT%H:%M:%SZ").to_string()
            } else {
                // %.9f then trim trailing zeros to match RFC3339Nano.
                let frac = format!("{nanos:09}");
                let trimmed = frac.trim_end_matches('0');
                dt.format(&format!("%Y-%m-%dT%H:%M:%S.{trimmed}Z"))
                    .to_string()
            }
        }
        _ => format!("INVALID_TIMESTAMP(seconds={seconds},nanos={nanos})"),
    }
}

/// Renders a duration in CEL's canonical `<seconds>s` form matching the Go
/// side's `strconv.FormatFloat(seconds, 'f', -1, 64) + "s"`.
fn format_duration(seconds: i64, nanos: i32) -> String {
    // Compose the signed fractional second count, then render with the shortest
    // representation that round-trips (the `-1` precision in Go).
    let total = seconds as f64 + (nanos as f64) / 1_000_000_000.0;
    let mut text = format_shortest_f64(total);
    text.push('s');
    text
}

/// Renders an f64 with the shortest decimal representation that round-trips,
/// matching Go's `strconv.FormatFloat(f, 'f', -1, 64)` non-exponential form for
/// the magnitudes durations occupy. Rust's default `f64` `Display` already uses
/// the shortest round-tripping form (Ryū / Grisu), so this is a thin wrapper
/// that strips a trailing `.0` Rust appends to integral values (Go does not).
fn format_shortest_f64(value: f64) -> String {
    let s = value.to_string();
    if let Some(stripped) = s.strip_suffix(".0") {
        stripped.to_owned()
    } else {
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cel::Value;
    use serde_json::json;

    #[test]
    fn int_roundtrips_from_both_sides() {
        let from_cel = TaggedValue::from_cel_value(&Value::Int(42));
        let from_go = TaggedValue::from_go_json(&json!({"int": "42"})).unwrap();
        assert_eq!(from_cel, TaggedValue::Int(42));
        assert_eq!(from_cel, from_go);
    }

    #[test]
    fn uint_distinct_from_int() {
        let int = TaggedValue::from_go_json(&json!({"int": "5"})).unwrap();
        let uint = TaggedValue::from_go_json(&json!({"uint": "5"})).unwrap();
        assert_ne!(int, uint, "int and uint with same magnitude must differ");
    }

    #[test]
    fn double_nan_equals_nan() {
        let a = TaggedValue::from_cel_value(&Value::Double(f64::NAN));
        let b = TaggedValue::from_go_json(&json!({"double": "NaN"})).unwrap();
        assert_eq!(a, b, "both engines yielding NaN must compare equal");
    }

    /// NaN comparison: any two NaN bit patterns must be equal in the harness so
    /// that `0.0 / 0.0` (which yields NaN in both rust-cel and cel-go) is
    /// classified AGREE even when the two NaN bit patterns differ.
    #[test]
    fn double_any_nan_bit_pattern_equals_any_other_nan() {
        // IEEE 754: any bit pattern with all exponent bits set and a nonzero
        // mantissa is NaN. Use two distinct bit patterns to verify our harness
        // equality treats them as the same (both engines producing NaN = AGREE).
        //
        // Positive quiet NaN (Rust's f64::NAN canonical bit pattern).
        let pos_nan = Double(f64::NAN);
        // Negative quiet NaN — sign bit set, otherwise same payload.
        let neg_nan = Double(f64::from_bits(f64::NAN.to_bits() | (1u64 << 63)));
        // Quiet NaN with a different mantissa payload.
        let payload_nan = Double(f64::from_bits(f64::NAN.to_bits() | 0x0000_0000_0000_0001));

        assert_eq!(
            pos_nan, neg_nan,
            "positive NaN and negative NaN must compare equal"
        );
        assert_eq!(
            pos_nan, payload_nan,
            "NaN values with different mantissa payloads must compare equal"
        );
    }

    #[test]
    fn double_nan_not_equal_to_non_nan() {
        // A NaN from one engine and a finite value from the other is a genuine
        // value divergence and must not be elided.
        let nan = Double(f64::NAN);
        let zero = Double(0.0);
        let inf = Double(f64::INFINITY);
        assert_ne!(nan, zero, "NaN must not equal 0.0");
        assert_ne!(nan, inf, "NaN must not equal +Inf");
    }

    #[test]
    fn double_integral_value_compares_across_text_forms() {
        // rust side: Double(1.0); go side: JSON number 1 (integral).
        let from_cel = TaggedValue::from_cel_value(&Value::Double(1.0));
        let from_go = TaggedValue::from_go_json(&json!({"double": 1})).unwrap();
        assert_eq!(
            from_cel, from_go,
            "1.0 (rust) and 1 (go) must compare equal by f64 value"
        );
    }

    #[test]
    fn double_plus_and_minus_zero_differ() {
        let pos = TaggedValue::from_cel_value(&Value::Double(0.0));
        let neg = TaggedValue::from_cel_value(&Value::Double(-0.0));
        assert_ne!(pos, neg, "+0.0 and -0.0 are distinct bit patterns");
    }

    #[test]
    fn bytes_decode_from_base64() {
        let from_cel = TaggedValue::from_cel_value(&Value::Bytes(vec![104, 105].into()));
        let from_go = TaggedValue::from_go_json(&json!({"bytes": "aGk="})).unwrap();
        assert_eq!(from_cel, TaggedValue::Bytes(vec![104, 105]));
        assert_eq!(from_cel, from_go);
    }

    #[test]
    fn map_entries_compare_order_independently() {
        let cel_map = Value::Map(
            vec![
                (Value::String("b".into()), Value::Int(2)),
                (Value::String("a".into()), Value::Int(1)),
            ]
            .into(),
        );
        let from_cel = TaggedValue::from_cel_value(&cel_map);
        // Go side emits sorted pairs; provide them in the other order to prove
        // re-sorting on decode makes the comparison order-independent.
        let from_go = TaggedValue::from_go_json(&json!({"map": [
            [{"string": "b"}, {"int": "2"}],
            [{"string": "a"}, {"int": "1"}],
        ]}))
        .unwrap();
        assert_eq!(from_cel, from_go);
    }

    #[test]
    fn list_preserves_order() {
        let from_cel =
            TaggedValue::from_cel_value(&Value::List(vec![Value::Int(1), Value::Int(2)].into()));
        let reversed =
            TaggedValue::from_cel_value(&Value::List(vec![Value::Int(2), Value::Int(1)].into()));
        assert_ne!(from_cel, reversed, "list order is significant");
    }

    #[test]
    fn timestamp_formats_match_rfc3339() {
        let from_cel = TaggedValue::from_cel_value(&Value::Timestamp {
            seconds: 1,
            nanos: 0,
        });
        assert_eq!(
            from_cel,
            TaggedValue::Timestamp("1970-01-01T00:00:01Z".to_owned())
        );
    }

    #[test]
    fn timestamp_trims_trailing_fractional_zeros() {
        let from_cel = TaggedValue::from_cel_value(&Value::Timestamp {
            seconds: 0,
            nanos: 500_000_000,
        });
        assert_eq!(
            from_cel,
            TaggedValue::Timestamp("1970-01-01T00:00:00.5Z".to_owned())
        );
    }

    #[test]
    fn duration_canonical_seconds_form() {
        let whole = TaggedValue::from_cel_value(&Value::Duration {
            seconds: 3600,
            nanos: 0,
        });
        assert_eq!(whole, TaggedValue::Duration("3600s".to_owned()));
        let frac = TaggedValue::from_cel_value(&Value::Duration {
            seconds: 1,
            nanos: 500_000_000,
        });
        assert_eq!(frac, TaggedValue::Duration("1.5s".to_owned()));
    }

    #[test]
    fn optional_value_is_unrepresentable() {
        let opt = TaggedValue::from_cel_value(&Value::Optional(Some(Box::new(Value::Int(1)))));
        assert!(
            opt.contains_unrepresentable().is_some(),
            "an optional value has no comparable cel-go default encoding"
        );
    }

    #[test]
    fn nested_unrepresentable_is_detected() {
        let list = TaggedValue::from_cel_value(&Value::List(vec![Value::Optional(None)].into()));
        assert!(
            list.contains_unrepresentable().is_some(),
            "a list containing an optional must be flagged unrepresentable"
        );
    }

    #[test]
    fn null_tag_accepts_json_null() {
        let ok = TaggedValue::from_go_json(&json!({"null": null}));
        assert_eq!(ok.unwrap(), TaggedValue::Null);
    }

    #[test]
    fn null_tag_rejects_non_null_payload() {
        // Protocol validation: {"null": 1} is a malformed wire message and must
        // be rejected, not silently decoded as Null (regression for the case
        // where any payload was accepted for the "null" tag).
        let err = TaggedValue::from_go_json(&json!({"null": 1}));
        assert!(
            err.is_err(),
            "null tag with non-null payload must be rejected"
        );
        let err = TaggedValue::from_go_json(&json!({"null": "something"}));
        assert!(
            err.is_err(),
            "null tag with string payload must be rejected"
        );
    }

    #[test]
    fn rejects_multi_key_tagged_object() {
        let err = TaggedValue::from_go_json(&json!({"int": "1", "bool": true}));
        assert!(err.is_err(), "tagged objects must have exactly one key");
    }

    #[test]
    fn rejects_unknown_tag() {
        let err = TaggedValue::from_go_json(&json!({"frobnicate": 1}));
        assert!(err.is_err(), "unknown tags must be rejected");
    }

    #[test]
    fn rejects_unknown_double_sentinel() {
        let err = TaggedValue::from_go_json(&json!({"double": "Bogus"}));
        assert!(err.is_err(), "unknown double sentinels must be rejected");
    }
}
