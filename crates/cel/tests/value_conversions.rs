//! Integration tests for Rust-idiomatic [`Value`] conversions.
//!
//! Covers `From` conversions into `Value`, `TryFrom` extractions out of
//! `Value`, the `Activation::insert` ergonomics, and (behind the `serde`
//! feature) JSON round-tripping.
//!
//! @see https://github.com/google/cel-spec/blob/master/doc/langdef.md#values
//! (CEL value types and the JSON value mapping)

use std::collections::{BTreeMap, HashMap};

use cel::{Activation, Env, MapValue, Type, Value, ValueConversionError, ValueKind};

// ---------------------------------------------------------------------------
// Item 1: From conversions into Value.
// ---------------------------------------------------------------------------

#[test]
fn from_bool_maps_to_bool_variant() {
    assert_eq!(Value::from(true), Value::Bool(true));
    assert_eq!(Value::from(false), Value::Bool(false));
}

#[test]
fn from_signed_integers_map_to_int_variant() {
    assert_eq!(Value::from(7i8), Value::Int(7));
    assert_eq!(Value::from(7i16), Value::Int(7));
    assert_eq!(Value::from(7i32), Value::Int(7));
    assert_eq!(Value::from(-7i64), Value::Int(-7));
}

#[test]
fn from_unsigned_integers_map_to_uint_variant() {
    assert_eq!(Value::from(7u8), Value::Uint(7));
    assert_eq!(Value::from(7u16), Value::Uint(7));
    assert_eq!(Value::from(7u32), Value::Uint(7));
    assert_eq!(Value::from(7u64), Value::Uint(7));
}

#[test]
fn from_floats_map_to_double_variant() {
    assert_eq!(Value::from(1.5f32), Value::Double(1.5));
    assert_eq!(Value::from(2.5f64), Value::Double(2.5));
}

#[test]
fn from_strings_map_to_string_variant() {
    assert_eq!(Value::from("hi"), Value::String("hi".to_owned().into()));
    assert_eq!(
        Value::from("hi".to_owned()),
        Value::String("hi".to_owned().into())
    );
    let owned = "hi".to_owned();
    assert_eq!(Value::from(&owned), Value::String("hi".to_owned().into()));
}

#[test]
fn from_byte_slice_maps_to_bytes_variant() {
    let bytes: &[u8] = &[1, 2, 3];
    assert_eq!(Value::from(bytes), Value::Bytes(vec![1, 2, 3].into()));
}

#[test]
fn from_unit_maps_to_null() {
    assert_eq!(Value::from(()), Value::Null);
}

#[test]
fn from_vec_maps_to_list_variant() {
    assert_eq!(
        Value::from(vec![1i64, 2, 3]),
        Value::List(vec![Value::Int(1), Value::Int(2), Value::Int(3)].into())
    );
}

#[test]
fn from_vec_of_u8_is_a_list_not_bytes() {
    // Documented coherence tradeoff: `Vec<u8>` goes through the blanket
    // `From<Vec<T>>` and produces a list of uints, not bytes. Use a slice for
    // bytes (covered by `from_byte_slice_maps_to_bytes_variant`).
    assert_eq!(
        Value::from(vec![1u8, 2u8]),
        Value::List(vec![Value::Uint(1), Value::Uint(2)].into())
    );
}

#[test]
fn from_nested_vec_maps_to_nested_list() {
    let nested: Vec<Vec<i64>> = vec![vec![1, 2], vec![3]];
    assert_eq!(
        Value::from(nested),
        Value::List(
            vec![
                Value::List(vec![Value::Int(1), Value::Int(2)].into()),
                Value::List(vec![Value::Int(3)].into()),
            ]
            .into()
        )
    );
}

#[test]
fn from_btreemap_preserves_ascending_key_order() {
    let mut map = BTreeMap::new();
    map.insert("b".to_owned(), 2i64);
    map.insert("a".to_owned(), 1i64);
    assert_eq!(
        Value::from(map),
        Value::Map(MapValue::from_entries(vec![
            (Value::String("a".to_owned().into()), Value::Int(1)),
            (Value::String("b".to_owned().into()), Value::Int(2)),
        ]))
    );
}

#[test]
fn from_btreemap_with_nested_value_collections() {
    let mut map: BTreeMap<String, Vec<bool>> = BTreeMap::new();
    map.insert("flags".to_owned(), vec![true, false]);
    assert_eq!(
        Value::from(map),
        Value::Map(MapValue::from_entries(vec![(
            Value::String("flags".to_owned().into()),
            Value::List(vec![Value::Bool(true), Value::Bool(false)].into()),
        )]))
    );
}

#[test]
fn from_hashmap_produces_a_map_with_expected_entries() {
    let mut map = HashMap::new();
    map.insert(1i64, "one");
    map.insert(2i64, "two");
    let Value::Map(entries) = Value::from(map) else {
        panic!("expected a map value");
    };
    // HashMap order is arbitrary, so sort before comparing.
    let mut keys: Vec<i64> = entries
        .iter()
        .map(|(key, _)| match key {
            Value::Int(value) => *value,
            other => panic!("unexpected key {other:?}"),
        })
        .collect();
    keys.sort_unstable();
    assert_eq!(keys, vec![1, 2]);
    assert_eq!(entries.len(), 2);
}

#[test]
fn from_map_with_int_keys_is_allowed() {
    let mut map = BTreeMap::new();
    map.insert(10i64, true);
    assert_eq!(
        Value::from(map),
        Value::Map(MapValue::from_entries(vec![(
            Value::Int(10),
            Value::Bool(true)
        )]))
    );
}

// ---------------------------------------------------------------------------
// Item 2: TryFrom extractions out of Value.
// ---------------------------------------------------------------------------

#[test]
fn try_from_extracts_matching_scalar_variants() {
    assert!(bool::try_from(Value::Bool(true)).unwrap());
    assert_eq!(i64::try_from(Value::Int(-5)).unwrap(), -5);
    assert_eq!(u64::try_from(Value::Uint(5)).unwrap(), 5);
    assert_eq!(f64::try_from(Value::Double(1.25)).unwrap(), 1.25);
    assert_eq!(
        String::try_from(Value::String("x".to_owned().into())).unwrap(),
        "x"
    );
    assert_eq!(
        Vec::<u8>::try_from(Value::Bytes(vec![9].into())).unwrap(),
        vec![9]
    );
    assert_eq!(
        Vec::<Value>::try_from(Value::List(vec![Value::Int(1)].into())).unwrap(),
        vec![Value::Int(1)]
    );
}

#[test]
fn try_from_ref_avoids_consuming_the_value() {
    let value = Value::String("keep".to_owned().into());
    let extracted = String::try_from(&value).unwrap();
    assert_eq!(extracted, "keep");
    // `value` is still usable because the &Value impl clones.
    assert_eq!(value, Value::String("keep".to_owned().into()));
}

#[test]
fn try_from_reports_expected_and_actual_kinds_on_mismatch() {
    let error = i64::try_from(Value::Bool(true)).unwrap_err();
    assert_eq!(error.expected(), ValueKind::Int);
    assert_eq!(error.actual(), ValueKind::Bool);
    let message = error.to_string();
    assert!(message.contains("int"), "message was: {message}");
    assert!(message.contains("bool"), "message was: {message}");
}

#[test]
fn try_from_is_strict_and_does_not_coerce_int_to_uint() {
    // CEL's strong typing: an Int is not a Uint.
    let error = u64::try_from(Value::Int(5)).unwrap_err();
    assert_eq!(error.expected(), ValueKind::Uint);
    assert_eq!(error.actual(), ValueKind::Int);
}

#[test]
fn try_from_does_not_coerce_int_to_double() {
    assert!(f64::try_from(Value::Int(5)).is_err());
}

#[test]
fn try_into_map_extracts_entries() {
    let value = Value::Map(MapValue::from_entries(vec![(
        Value::Int(1),
        Value::Bool(true),
    )]));
    assert_eq!(
        value.try_into_map().unwrap(),
        vec![(Value::Int(1), Value::Bool(true))]
    );
}

#[test]
fn try_into_map_rejects_non_map() {
    let error: ValueConversionError = Value::Int(1).try_into_map().unwrap_err();
    assert_eq!(error.expected(), ValueKind::Map);
    assert_eq!(error.actual(), ValueKind::Int);
}

#[test]
fn as_map_borrows_without_consuming() {
    let value = Value::Map(MapValue::from_entries(vec![(
        Value::String("k".to_owned().into()),
        Value::Int(1),
    )]));
    let entries = value.as_map().unwrap();
    assert_eq!(entries.len(), 1);
    // Still usable afterwards.
    assert!(value.as_map().is_ok());
}

#[test]
fn as_map_rejects_non_map() {
    assert!(Value::Null.as_map().is_err());
}

// ---------------------------------------------------------------------------
// Item 3: Activation ergonomics + end-to-end evaluation.
// ---------------------------------------------------------------------------

#[test]
fn activation_insert_accepts_into_value() {
    let mut activation = Activation::new();
    activation.insert("x", 5i64);
    assert_eq!(activation.get("x"), Some(&Value::Int(5)));
}

#[test]
fn end_to_end_insert_eval_and_extract() {
    let env = Env::builder().with_variable("x", Type::Int).build();
    let program = env.compile("x + 1").expect("compiles");

    let mut activation = Activation::new();
    activation.insert("x", 5i64);

    let result = program.eval(&activation).expect("evaluates");
    assert_eq!(i64::try_from(result).unwrap(), 6);
}

// ---------------------------------------------------------------------------
// Item 4: serde round-tripping (feature-gated).
// ---------------------------------------------------------------------------

#[cfg(feature = "serde")]
mod serde_tests {
    use super::*;

    #[test]
    fn serialize_json_native_scalars() {
        assert_eq!(
            serde_json::to_value(Value::Null).unwrap(),
            serde_json::json!(null)
        );
        assert_eq!(
            serde_json::to_value(Value::Bool(true)).unwrap(),
            serde_json::json!(true)
        );
        assert_eq!(
            serde_json::to_value(Value::Int(3)).unwrap(),
            serde_json::json!(3)
        );
        assert_eq!(
            serde_json::to_value(Value::Uint(3)).unwrap(),
            serde_json::json!(3)
        );
        assert_eq!(
            serde_json::to_value(Value::Double(1.5)).unwrap(),
            serde_json::json!(1.5)
        );
        assert_eq!(
            serde_json::to_value(Value::String("s".to_owned().into())).unwrap(),
            serde_json::json!("s")
        );
    }

    #[test]
    fn serialize_list_as_json_array() {
        let value = Value::List(vec![Value::Int(1), Value::Bool(false)].into());
        assert_eq!(
            serde_json::to_value(value).unwrap(),
            serde_json::json!([1, false])
        );
    }

    #[test]
    fn serialize_string_keyed_map_as_json_object() {
        let value = Value::Map(MapValue::from_entries(vec![(
            Value::String("k".to_owned().into()),
            Value::Int(1),
        )]));
        assert_eq!(
            serde_json::to_value(value).unwrap(),
            serde_json::json!({ "k": 1 })
        );
    }

    #[test]
    fn serialize_non_string_keyed_map_as_pair_array() {
        let value = Value::Map(MapValue::from_entries(vec![(
            Value::Int(1),
            Value::Bool(true),
        )]));
        // Non-string keys cannot be JSON object keys without lossy stringing, so
        // the map serializes as an array of [key, value] pairs.
        assert_eq!(
            serde_json::to_value(value).unwrap(),
            serde_json::json!([[1, true]])
        );
    }

    #[test]
    fn serialize_bytes_uses_tagged_form() {
        let value = Value::Bytes(vec![1, 2, 3].into());
        assert_eq!(
            serde_json::to_value(value).unwrap(),
            serde_json::json!({ "bytes": [1, 2, 3] })
        );
    }

    #[test]
    fn serialize_timestamp_uses_structured_tagged_form() {
        let value = Value::Timestamp {
            seconds: 1,
            nanos: 2,
        };
        assert_eq!(
            serde_json::to_value(value).unwrap(),
            serde_json::json!({ "timestamp": { "seconds": 1, "nanos": 2 } })
        );
    }

    #[test]
    fn deserialize_json_native_subset() {
        let value: Value = serde_json::from_value(serde_json::json!(null)).unwrap();
        assert_eq!(value, Value::Null);

        let value: Value = serde_json::from_value(serde_json::json!(true)).unwrap();
        assert_eq!(value, Value::Bool(true));

        let value: Value = serde_json::from_value(serde_json::json!(42)).unwrap();
        assert_eq!(value, Value::Int(42));

        let value: Value = serde_json::from_value(serde_json::json!(-42)).unwrap();
        assert_eq!(value, Value::Int(-42));

        let value: Value = serde_json::from_value(serde_json::json!(1.5)).unwrap();
        assert_eq!(value, Value::Double(1.5));

        let value: Value = serde_json::from_value(serde_json::json!("text")).unwrap();
        assert_eq!(value, Value::String("text".to_owned().into()));
    }

    #[test]
    fn deserialize_large_unsigned_falls_back_to_uint() {
        // A value above i64::MAX cannot be an Int, so it must deserialize to Uint.
        let big = u64::try_from(i64::MAX).unwrap() + 1;
        let value: Value = serde_json::from_str(&big.to_string()).unwrap();
        assert_eq!(value, Value::Uint(big));
    }

    #[test]
    fn deserialize_array_and_object() {
        let value: Value = serde_json::from_value(serde_json::json!([1, "two"])).unwrap();
        assert_eq!(
            value,
            Value::List(vec![Value::Int(1), Value::String("two".to_owned().into())].into())
        );

        let value: Value = serde_json::from_value(serde_json::json!({ "k": 1 })).unwrap();
        assert_eq!(
            value,
            Value::Map(MapValue::from_entries(vec![(
                Value::String("k".to_owned().into()),
                Value::Int(1)
            )]))
        );
    }

    #[test]
    fn deserialize_tagged_form_is_an_ordinary_map_not_the_variant() {
        // The serializer emits `{"bytes": [...]}` for Value::Bytes, but
        // deserialization does not re-interpret that shape: it is plain JSON, so
        // it round-trips into an ordinary string-keyed Map rather than back into
        // Value::Bytes. Pins the documented serialize/deserialize asymmetry.
        let value: Value =
            serde_json::from_value(serde_json::json!({ "bytes": [1, 2, 3] })).unwrap();
        assert_eq!(
            value,
            Value::Map(MapValue::from_entries(vec![(
                Value::String("bytes".to_owned().into()),
                Value::List(vec![Value::Int(1), Value::Int(2), Value::Int(3)].into()),
            )]))
        );
    }

    #[test]
    fn round_trip_json_subset() {
        let original = Value::Map(MapValue::from_entries(vec![
            (
                Value::String("nums".to_owned().into()),
                Value::List(vec![Value::Int(1), Value::Int(2)].into()),
            ),
            (Value::String("flag".to_owned().into()), Value::Bool(true)),
            (
                Value::String("name".to_owned().into()),
                Value::String("cel".to_owned().into()),
            ),
        ]));
        let json = serde_json::to_string(&original).unwrap();
        let restored: Value = serde_json::from_str(&json).unwrap();
        assert_eq!(restored, original);
    }
}
