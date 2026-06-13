//! Rust-idiomatic conversions to and from [`Value`].
//!
//! This module provides [`From`] implementations for building [`Value`]s out of
//! native Rust types and [`TryFrom`] implementations for extracting native Rust
//! types back out of a [`Value`]. The goal is to remove the day-to-day friction
//! of hand-constructing the 17-variant [`Value`] enum.
//!
//! # Conversions into `Value`
//!
//! Scalar types map onto the obvious CEL variant:
//!
//! | Rust type | `Value` variant |
//! | --- | --- |
//! | `bool` | [`Value::Bool`] |
//! | `i8`, `i16`, `i32`, `i64` | [`Value::Int`] |
//! | `u8`, `u16`, `u32`, `u64` | [`Value::Uint`] |
//! | `f32`, `f64` | [`Value::Double`] |
//! | `String`, `&str`, `&String` | [`Value::String`] |
//! | `&[u8]` | [`Value::Bytes`] |
//! | `()` | [`Value::Null`] |
//!
//! Collections convert element-wise: `Vec<T>` becomes a [`Value::List`] and
//! `HashMap`/`BTreeMap` become a [`Value::Map`], provided the elements and keys
//! themselves implement [`Into<Value>`].
//!
//! ## Bytes vs. lists of `u8`
//!
//! Rust's coherence rules forbid having both `From<Vec<u8>>` (→ bytes) and the
//! blanket `From<Vec<T>>` (→ list), because `u8` itself implements
//! [`Into<Value>`]. This module keeps the blanket `From<Vec<T>>` so that
//! arbitrary element types — including nested `Vec<Vec<T>>` — convert to a
//! [`Value::List`]. Consequently **`Value::from(vec_of_u8)` produces a
//! [`Value::List`] of [`Value::Uint`]**, not a [`Value::Bytes`]. To build bytes
//! from a `Vec<u8>`, convert from a slice (`Value::from(&bytes[..])`) or
//! construct [`Value::Bytes`] directly. This matches the approach taken by
//! `serde_json::Value`.
//!
//! ## Deliberate omissions
//!
//! - **No `From<Option<T>>`.** CEL has both a `null` value and a distinct
//!   `optional` type, so mapping `Option::None` to either [`Value::Null`] or
//!   an empty [`Value::Optional`] would silently pick one semantics over the
//!   other. Callers must choose explicitly. To build an optional, construct
//!   [`Value::Optional`] directly; to build a null, use `Value::from(())` or
//!   [`Value::Null`].
//! - **No constructors for `Timestamp`/`Duration`.** Those variants carry
//!   normalization invariants enforced by the evaluator constructors (see their
//!   doc comments on [`Value`]); a bare `From` could bypass them.
//!
//! ## Map keys
//!
//! CEL only permits `int`, `uint`, `bool`, and `string` map keys. This module
//! enforces that at compile time: the `From<HashMap<K, V>>` and
//! `From<BTreeMap<K, V>>` implementations require `K: IntoMapKey`, a sealed
//! trait implemented only for the key types CEL accepts. Attempting to convert
//! a map whose key type is, say, `f64` is a compile error rather than a value
//! the evaluator would reject at runtime.
//!
//! `HashMap` iteration order is unspecified, so the resulting [`Value::Map`]
//! entry order is arbitrary. `BTreeMap` preserves ascending key order.
//!
//! # Conversions out of `Value`
//!
//! [`TryFrom`] extracts a native type from a matching variant, returning a
//! [`ValueConversionError`] on a variant mismatch. Extraction is **strict**: it
//! matches exactly one variant and performs no numeric coercion (an
//! [`Value::Int`] will not satisfy `u64::try_from`, for example). This mirrors
//! CEL's strong typing.

use std::collections::{BTreeMap, HashMap};
use std::error::Error;
use std::fmt;

use crate::value::Value;

/// The kind of a [`Value`], used to describe conversion mismatches without
/// carrying the variant's payload.
///
/// This is a coarse, payload-free classification of [`Value`] variants used in
/// [`ValueConversionError`] messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ValueKind {
    /// [`Value::Null`].
    Null,
    /// [`Value::Bool`].
    Bool,
    /// [`Value::Int`].
    Int,
    /// [`Value::Uint`].
    Uint,
    /// [`Value::Double`].
    Double,
    /// [`Value::String`].
    String,
    /// [`Value::Bytes`].
    Bytes,
    /// [`Value::Enum`].
    Enum,
    /// [`Value::Timestamp`].
    Timestamp,
    /// [`Value::Duration`].
    Duration,
    /// [`Value::Ip`].
    Ip,
    /// [`Value::Cidr`].
    Cidr,
    /// [`Value::List`].
    List,
    /// [`Value::Map`].
    Map,
    /// [`Value::Object`].
    Object,
    /// [`Value::Optional`].
    Optional,
    /// [`Value::Type`].
    Type,
}

impl ValueKind {
    /// Returns the kind of the given [`Value`].
    fn of(value: &Value) -> Self {
        match value {
            Value::Null => ValueKind::Null,
            Value::Bool(_) => ValueKind::Bool,
            Value::Int(_) => ValueKind::Int,
            Value::Uint(_) => ValueKind::Uint,
            Value::Double(_) => ValueKind::Double,
            Value::String(_) => ValueKind::String,
            Value::Bytes(_) => ValueKind::Bytes,
            Value::Enum { .. } => ValueKind::Enum,
            Value::Timestamp { .. } => ValueKind::Timestamp,
            Value::Duration { .. } => ValueKind::Duration,
            Value::Ip(_) => ValueKind::Ip,
            Value::Cidr(_) => ValueKind::Cidr,
            Value::List(_) => ValueKind::List,
            Value::Map(_) => ValueKind::Map,
            Value::Object { .. } => ValueKind::Object,
            Value::Optional(_) => ValueKind::Optional,
            Value::Type(_) => ValueKind::Type,
        }
    }

    /// Returns the CEL-facing name of this kind.
    fn name(self) -> &'static str {
        match self {
            ValueKind::Null => "null",
            ValueKind::Bool => "bool",
            ValueKind::Int => "int",
            ValueKind::Uint => "uint",
            ValueKind::Double => "double",
            ValueKind::String => "string",
            ValueKind::Bytes => "bytes",
            ValueKind::Enum => "enum",
            ValueKind::Timestamp => "timestamp",
            ValueKind::Duration => "duration",
            ValueKind::Ip => "ip",
            ValueKind::Cidr => "cidr",
            ValueKind::List => "list",
            ValueKind::Map => "map",
            ValueKind::Object => "object",
            ValueKind::Optional => "optional",
            ValueKind::Type => "type",
        }
    }
}

impl fmt::Display for ValueKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.name())
    }
}

/// Error returned when a [`Value`] cannot be converted into the requested Rust
/// type because its variant does not match.
///
/// This is intentionally distinct from the crate's compile/eval error types: a
/// conversion mismatch is a host-side type error, not a CEL program error.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ValueConversionError {
    /// The variant kind that was required by the conversion.
    expected: ValueKind,
    /// The variant kind that was actually present.
    actual: ValueKind,
}

impl ValueConversionError {
    /// Builds a new conversion error describing the expected and actual kinds.
    fn new(expected: ValueKind, actual: ValueKind) -> Self {
        Self { expected, actual }
    }

    /// Returns the variant kind the conversion required.
    pub fn expected(&self) -> ValueKind {
        self.expected
    }

    /// Returns the variant kind that was actually present.
    pub fn actual(&self) -> ValueKind {
        self.actual
    }
}

impl fmt::Display for ValueConversionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "cannot convert CEL value: expected {}, got {}",
            self.expected, self.actual
        )
    }
}

impl Error for ValueConversionError {}

// ---------------------------------------------------------------------------
// Item 1: From conversions into Value.
// ---------------------------------------------------------------------------

impl From<bool> for Value {
    fn from(value: bool) -> Self {
        Value::Bool(value)
    }
}

/// Generates `From<$ty> for Value` mapping each integer type to a variant.
macro_rules! impl_from_int {
    ($variant:ident, $($ty:ty),+ $(,)?) => {
        $(
            impl From<$ty> for Value {
                fn from(value: $ty) -> Self {
                    Value::$variant(value.into())
                }
            }
        )+
    };
}

impl_from_int!(Int, i8, i16, i32, i64);
impl_from_int!(Uint, u8, u16, u32, u64);

impl From<f32> for Value {
    fn from(value: f32) -> Self {
        Value::Double(value.into())
    }
}

impl From<f64> for Value {
    fn from(value: f64) -> Self {
        Value::Double(value)
    }
}

impl From<String> for Value {
    fn from(value: String) -> Self {
        Value::String(value.into())
    }
}

impl From<&str> for Value {
    fn from(value: &str) -> Self {
        Value::String(value.into())
    }
}

impl From<&String> for Value {
    fn from(value: &String) -> Self {
        Value::String(value.as_str().into())
    }
}

impl From<&[u8]> for Value {
    fn from(value: &[u8]) -> Self {
        Value::Bytes(value.into())
    }
}

impl From<()> for Value {
    fn from(_value: ()) -> Self {
        Value::Null
    }
}

impl<T> From<Vec<T>> for Value
where
    T: Into<Value>,
{
    fn from(values: Vec<T>) -> Self {
        Value::List(
            values
                .into_iter()
                .map(Into::into)
                .collect::<Vec<_>>()
                .into(),
        )
    }
}

/// Sealed marker trait for Rust types usable as CEL map keys.
///
/// CEL map keys must be `int`, `uint`, `bool`, or `string`. This trait is
/// implemented only for the corresponding Rust key types (and `&str`), so the
/// `From<HashMap<K, V>>` / `From<BTreeMap<K, V>>` conversions reject invalid key
/// types at compile time. It is sealed and cannot be implemented downstream.
pub trait IntoMapKey: Into<Value> + sealed::Sealed {}

mod sealed {
    /// Sealing supertrait; only this crate can name it.
    pub trait Sealed {}
}

/// Implements the sealed [`IntoMapKey`] marker for a CEL-valid key type.
macro_rules! impl_into_map_key {
    ($($ty:ty),+ $(,)?) => {
        $(
            impl sealed::Sealed for $ty {}
            impl IntoMapKey for $ty {}
        )+
    };
}

impl_into_map_key!(bool, i8, i16, i32, i64, u8, u16, u32, u64, String, &str);

impl<K, V> From<HashMap<K, V>> for Value
where
    K: IntoMapKey,
    V: Into<Value>,
{
    /// Builds a [`Value::Map`]. Because `HashMap` iteration order is
    /// unspecified, the resulting entry order is arbitrary.
    fn from(map: HashMap<K, V>) -> Self {
        Value::Map(
            map.into_iter()
                .map(|(key, value)| (key.into(), value.into()))
                .collect(),
        )
    }
}

// `MapValue` implements `FromIterator<(Value, Value)>`, so the `.collect()`
// above produces a `MapValue` directly.

impl<K, V> From<BTreeMap<K, V>> for Value
where
    K: IntoMapKey,
    V: Into<Value>,
{
    /// Builds a [`Value::Map`] with entries in ascending key order.
    fn from(map: BTreeMap<K, V>) -> Self {
        Value::Map(
            map.into_iter()
                .map(|(key, value)| (key.into(), value.into()))
                .collect(),
        )
    }
}

// ---------------------------------------------------------------------------
// Item 2: TryFrom extractions out of Value.
// ---------------------------------------------------------------------------

/// Generates `TryFrom<Value>` and `TryFrom<&Value>` for a single-payload
/// variant, extracting by clone for the reference form.
macro_rules! impl_try_from_value {
    ($ty:ty, $variant:ident, $kind:ident) => {
        impl TryFrom<Value> for $ty {
            type Error = ValueConversionError;

            fn try_from(value: Value) -> Result<Self, Self::Error> {
                match value {
                    Value::$variant(inner) => Ok(inner),
                    other => Err(ValueConversionError::new(
                        ValueKind::$kind,
                        ValueKind::of(&other),
                    )),
                }
            }
        }

        impl TryFrom<&Value> for $ty {
            type Error = ValueConversionError;

            fn try_from(value: &Value) -> Result<Self, Self::Error> {
                match value {
                    Value::$variant(inner) => Ok(inner.clone()),
                    other => Err(ValueConversionError::new(
                        ValueKind::$kind,
                        ValueKind::of(other),
                    )),
                }
            }
        }
    };
}

impl_try_from_value!(bool, Bool, Bool);
impl_try_from_value!(i64, Int, Int);
impl_try_from_value!(u64, Uint, Uint);
impl_try_from_value!(f64, Double, Double);

/// Generates `TryFrom<Value>` / `TryFrom<&Value>` for an `Arc`-backed variant
/// whose extracted Rust type owns its data.
///
/// Extraction always copies the shared backing into an owned `$ty` (the `Arc`
/// payload is immutable), so both the owned and borrowed forms allocate.
macro_rules! impl_try_from_arc_value {
    ($ty:ty, $variant:ident, $kind:ident, $convert:expr) => {
        impl TryFrom<Value> for $ty {
            type Error = ValueConversionError;

            fn try_from(value: Value) -> Result<Self, Self::Error> {
                match value {
                    Value::$variant(inner) => Ok($convert(&inner)),
                    other => Err(ValueConversionError::new(
                        ValueKind::$kind,
                        ValueKind::of(&other),
                    )),
                }
            }
        }

        impl TryFrom<&Value> for $ty {
            type Error = ValueConversionError;

            fn try_from(value: &Value) -> Result<Self, Self::Error> {
                match value {
                    Value::$variant(inner) => Ok($convert(inner)),
                    other => Err(ValueConversionError::new(
                        ValueKind::$kind,
                        ValueKind::of(other),
                    )),
                }
            }
        }
    };
}

// `TryFrom<Value> for String`/`Vec<u8>`/`Vec<Value>` copies out of the shared
// `Arc` backing: the payload is immutable, so a borrow cannot be handed out.
impl_try_from_arc_value!(String, String, String, |inner: &std::sync::Arc<str>| inner
    .to_string());
impl_try_from_arc_value!(Vec<u8>, Bytes, Bytes, |inner: &std::sync::Arc<[u8]>| inner
    .to_vec());
impl_try_from_arc_value!(Vec<Value>, List, List, |inner: &std::sync::Arc<[Value]>| {
    inner.to_vec()
});

impl Value {
    /// Extracts the entries of a [`Value::Map`] by value.
    ///
    /// Returns the underlying insertion-ordered association list. Returns a
    /// [`ValueConversionError`] if this value is not a [`Value::Map`].
    pub fn try_into_map(self) -> Result<Vec<(Value, Value)>, ValueConversionError> {
        match self {
            Value::Map(entries) => Ok(entries.into_entries()),
            other => Err(ValueConversionError::new(
                ValueKind::Map,
                ValueKind::of(&other),
            )),
        }
    }

    /// Borrows the entries of a [`Value::Map`].
    ///
    /// Returns the insertion-ordered entry slice, or a
    /// [`ValueConversionError`] if this value is not a [`Value::Map`].
    pub fn as_map(&self) -> Result<&[(Value, Value)], ValueConversionError> {
        match self {
            Value::Map(entries) => Ok(entries.entries()),
            other => Err(ValueConversionError::new(
                ValueKind::Map,
                ValueKind::of(other),
            )),
        }
    }
}

#[cfg(feature = "serde")]
mod serde_impls;
