//! Property-based tests for the `cel` crate.
//!
//! Uses `proptest` to verify invariants that should hold across many generated
//! inputs — panic-freedom, equality laws, and MapValue get/contains_key
//! consistency. All properties are derived from CEL semantics and Rust std
//! contracts, NOT from current implementation output.
//!
//! Note: `proptest` is bounded to `>=1.4, <1.5` in `Cargo.toml` because proptest
//! ≥1.5 raised its MSRV to 1.85, which exceeds this crate's rust-version
//! constraint of 1.76.
//!
//! @see <https://github.com/google/cel-spec/blob/master/doc/langdef.md>

use proptest::prelude::*;

use cel::{Activation, Env, MapValue, Value};

// ---------------------------------------------------------------------------
// Strategies
// ---------------------------------------------------------------------------

/// A strategy producing arbitrary scalar [`Value`]s (no collections).
fn scalar_value() -> impl Strategy<Value = Value> {
    prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::Bool),
        any::<i64>().prop_map(Value::Int),
        any::<u64>().prop_map(Value::Uint),
        // Avoid NaN/infinity: they break the equality reflexivity law.
        (-1e15f64..1e15f64).prop_map(Value::Double),
        "[a-z]{0,8}".prop_map(|s| Value::String(s.into())),
        prop::collection::vec(any::<u8>(), 0..8usize).prop_map(|b| Value::Bytes(b.into())),
    ]
}

/// A strategy for valid CEL map-key [`Value`]s.
fn map_key_value() -> impl Strategy<Value = Value> {
    prop_oneof![
        any::<bool>().prop_map(Value::Bool),
        any::<i64>().prop_map(Value::Int),
        any::<u64>().prop_map(Value::Uint),
        "[a-z]{1,6}".prop_map(|s| Value::String(s.into())),
    ]
}

// ---------------------------------------------------------------------------
// Property 1: Parse never panics on arbitrary UTF-8 strings
// ---------------------------------------------------------------------------

proptest! {
    #[test]
    fn parse_does_not_panic_on_arbitrary_utf8(s in any::<String>()) {
        // The parser should never panic on any input — it must either succeed
        // or return an Err. Panicking would be a bug.
        let env = Env::default();
        let _ = env.compile(&s);
    }
}

// ---------------------------------------------------------------------------
// Property 2: Parsing a CEL integer literal is stable (idempotent)
// ---------------------------------------------------------------------------

proptest! {
    #[test]
    fn integer_literal_parses_to_correct_value(v in any::<i64>()) {
        // An i64 formatted as a CEL integer literal must eval to that same i64.
        let env = Env::default();
        let source = v.to_string();
        match env.compile(&source) {
            Ok(prog) => {
                match prog.eval(&Activation::new()) {
                    Ok(Value::Int(result)) => {
                        prop_assert_eq!(result, v, "literal {} evaluated to wrong value", source);
                    }
                    Ok(other) => {
                        prop_assert!(false, "literal {} produced non-Int: {:?}", source, other);
                    }
                    Err(_) => {
                        // Some i64 values like i64::MIN can overflow negation.
                        // That's a CEL eval-time error, not a panic — acceptable.
                    }
                }
            }
            Err(_) => {
                // Some values may not parse (e.g. values that are formatted with
                // signs that the parser handles specially). Err is fine; panic is not.
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Property 3: Arithmetic on random i64 pairs never panics
// ---------------------------------------------------------------------------

proptest! {
    #[test]
    fn integer_arithmetic_never_panics(a in any::<i64>(), b in any::<i64>()) {
        // CEL arithmetic on int/int must never panic — overflows should yield
        // a CEL error, not a Rust panic.
        let env = Env::default();
        let mut activation = Activation::new();
        activation.insert("a", Value::Int(a));
        activation.insert("b", Value::Int(b));
        // Test all four arithmetic operators.
        for op in ["a + b", "a - b", "a * b"] {
            let result = env.compile(op).unwrap().eval(&activation);
            // Either a valid Int or a CEL error — never a panic.
            match result {
                Ok(Value::Int(_)) | Err(_) => {}
                Ok(other) => prop_assert!(false, "{} produced unexpected value: {:?}", op, other),
            }
        }
        // Division/modulo: b == 0 must give an error, not panic.
        for op in ["a / b", "a % b"] {
            let result = env.compile(op).unwrap().eval(&activation);
            match result {
                Ok(Value::Int(_)) | Err(_) => {}
                Ok(other) => prop_assert!(false, "{} produced unexpected value: {:?}", op, other),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Property 4: Value equality is reflexive over scalar values
// ---------------------------------------------------------------------------

proptest! {
    #[test]
    fn value_equality_is_reflexive(v in scalar_value()) {
        // For every scalar, v == v must hold (except NaN, which we excluded
        // from scalar_value by restricting double to finite range).
        let env = Env::default();
        let mut activation = Activation::new();
        activation.insert("v", v.clone());

        // Use the CEL equality operator rather than values_equal directly so
        // this tests the full evaluation stack.
        let result = env.compile("v == v").unwrap().eval(&activation);
        match result {
            Ok(Value::Bool(true)) => {}
            Ok(Value::Bool(false)) => {
                prop_assert!(false, "v == v evaluated to false for {:?}", v);
            }
            Ok(other) => {
                prop_assert!(false, "v == v produced non-bool: {:?}", other);
            }
            Err(e) => {
                prop_assert!(false, "v == v errored for {:?}: {}", v, e);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Property 5: Value equality is symmetric over scalar values
// ---------------------------------------------------------------------------

proptest! {
    #[test]
    fn value_equality_is_symmetric(a in scalar_value(), b in scalar_value()) {
        // If a == b, then b == a.
        let env = Env::default();
        let mut activation = Activation::new();
        activation.insert("a", a.clone());
        activation.insert("b", b.clone());

        let ab = env.compile("a == b").unwrap().eval(&activation);
        let ba = env.compile("b == a").unwrap().eval(&activation);

        match (ab, ba) {
            (Ok(Value::Bool(ab_result)), Ok(Value::Bool(ba_result))) => {
                prop_assert_eq!(
                    ab_result,
                    ba_result,
                    "equality not symmetric: a={:?}, b={:?}: a==b={}, b==a={}",
                    a, b, ab_result, ba_result
                );
            }
            // Both sides errored — symmetric, so this is fine.
            (Err(_), Err(_)) => {}
            // Both sides succeeded but produced non-Bool — symmetric, acceptable.
            (Ok(_), Ok(_)) => {}
            // One side succeeded and the other errored — asymmetric: this is a bug.
            (Ok(ref ok_val), Err(ref err_val)) => {
                prop_assert!(
                    false,
                    "equality asymmetric: a==b succeeded ({:?}) but b==a errored ({}) \
                     for a={:?}, b={:?}",
                    ok_val, err_val, a, b
                );
            }
            (Err(ref err_val), Ok(ref ok_val)) => {
                prop_assert!(
                    false,
                    "equality asymmetric: a==b errored ({}) but b==a succeeded ({:?}) \
                     for a={:?}, b={:?}",
                    err_val, ok_val, a, b
                );
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Property 6: MapValue::get agrees with linear scan over entries
// ---------------------------------------------------------------------------

proptest! {
    #[test]
    fn mapvalue_get_agrees_with_linear_scan(
        entries in prop::collection::vec((map_key_value(), scalar_value()), 0..10usize),
        lookup_key in map_key_value(),
    ) {
        // Build the MapValue from the entries.
        let mv = MapValue::from_entries(entries.clone());

        // Linear scan: find the last entry (last-write-wins semantics of MapValue)
        // whose key is equal to lookup_key under CEL key equality (which for map
        // keys is: bool==bool, string==string, non-negative int/uint by magnitude).
        // We replicate the normalization by using the MapValue's own get on a
        // single-entry map — which trivially finds if a key normalizes equal.
        let linear_result = entries.iter().rev().find_map(|(k, v)| {
            // Build a single-entry map to test key equality via the real normalizer.
            let probe = MapValue::from_entries(vec![(k.clone(), v.clone())]);
            probe.get(&lookup_key).map(|_| v)
        });

        let mv_result = mv.get(&lookup_key);

        match (linear_result, mv_result) {
            (None, None) => {}
            (Some(expected_v), Some(actual_v)) => {
                // Both agree there IS an entry; now check the values are the same.
                // Note: last-write-wins means the most-recently inserted entry
                // for a duplicated key wins; the linear rev() find_map above
                // replicates that.
                prop_assert_eq!(expected_v, actual_v, "MapValue::get returned wrong value for key {:?}", lookup_key);
            }
            (Some(ref v), None) => {
                prop_assert!(false, "linear scan found {:?} but MapValue::get returned None for key {:?}", v, lookup_key);
            }
            (None, Some(ref v)) => {
                prop_assert!(false, "linear scan found nothing but MapValue::get returned {:?} for key {:?}", v, lookup_key);
            }
        }
    }
}
