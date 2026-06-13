//! Arithmetic, numeric conversions, and numeric edge cases
//! (integer/float math, primitive conversions, dyn comparisons, cross-type comparison flag).

use cel::{Activation, Env, Type, Value};

mod common;
use common::{assert_double_bits, eval, eval_error};

#[test]
fn evals_integer_math_and_division_errors() {
    let env = Env::default();

    assert_eq!(eval(&env, "3 - 3 + 3"), Value::Int(3));
    assert_eq!(eval(&env, "4 * 4 / 4"), Value::Int(4));
    assert_eq!(eval(&env, "47 % 5"), Value::Int(2));
    assert_eq!(
        eval(&env, "5 * (15 + 25) == 5 * 15 + 5 * 25"),
        Value::Bool(true)
    );
    assert!(env
        .compile("15 / 0")
        .unwrap()
        .eval(&Activation::new())
        .is_err());
    assert!(env
        .compile("9223372036854775807 + 1")
        .unwrap()
        .eval(&Activation::new())
        .is_err());
    assert!(env
        .compile("-9223372036854775808 % -1")
        .unwrap()
        .eval(&Activation::new())
        .is_err());
}

#[test]
fn evals_floating_point_math_from_cel_spec() {
    let env = Env::default();

    // These cases mirror cel-spec's fp_math.textproto section and pin the
    // IEEE-754 edges that are easy to regress when broadening numeric support.
    for (source, expected) in [
        ("4.25 + 15.25", 19.5),
        ("17.75 + (-7.75)", 10.0),
        ("-4.125 + (-2.125)", -6.25),
        ("42.0 - 12.0", 30.0),
        ("42.875 - (-22.0)", 64.875),
        ("-4.875 - (-0.125)", -4.75),
        ("42.5 * 0.2", 8.5),
        ("40.75 * (-2.25)", -91.6875),
        ("-3.0 * (-2.5)", 7.5),
        ("0.0625 / 0.002", 31.25),
        ("-2.0 / 2.0", -1.0),
        ("-8.875 / (-0.0625)", 142.0),
        ("-(4.5)", -4.5),
        ("-(-1.25)", 1.25),
        ("15.75 / 0.0", f64::INFINITY),
        ("15.36 * 0.0", 0.0),
        ("0.0 + 1.75", 1.75),
        ("2.5 + 0.0", 2.5),
        ("1.0 * 45.25", 45.25),
        ("-25.25 * 1.0", -25.25),
        ("2.0 * 8.988466e+307", f64::INFINITY),
        ("2.0 * -8.988466e+307", f64::NEG_INFINITY),
        ("1e-324 / 2.0", 0.0),
    ] {
        assert_eq!(eval(&env, source), Value::Double(expected), "{source}");
    }

    assert_eq!(eval(&env, "7.5 + 1.5 == 1.5 + 7.5"), Value::Bool(true));
    assert_eq!(
        eval(&env, "5.625 + (15.75 + 2.0) == (5.625 + 15.75) + 2.0"),
        Value::Bool(true)
    );
    assert_eq!(
        eval(&env, "1.5 * 25.875 == 25.875 * 1.5"),
        Value::Bool(true)
    );
    assert_eq!(
        eval(&env, "1.5 * (23.625 * 0.75) == (1.5 * 23.625) * 0.75"),
        Value::Bool(true)
    );
    assert_eq!(
        eval(&env, "5.75 * (1.5 + 2.5) == 5.75 * 1.5 + 5.75 * 2.5"),
        Value::Bool(true)
    );

    assert_double_bits(&env, "-(0.0)", -0.0);
    // Modulo is rejected at check time when both operands are statically
    // doubles; the runtime no-overload path is exercised by upstream
    // disable_check cases.
    let error = env.compile("47.5 % 5.5").unwrap_err();
    assert!(
        error.errors().iter().any(|error| error
            .message()
            .contains("found no matching overload for '_%_' applied to '(double, double)'")),
        "unexpected error set for 47.5 % 5.5: {:?}",
        error.errors()
    );
}

#[test]
fn conversion_errors_reject_out_of_range_doubles() {
    let env = Env::default();

    for source in [
        "int(1e99)",
        "int(9223372036854775807.0)",
        "int(-9223372036854775808.0)",
        "int(18446744073709551615.0)",
        "uint(1e99)",
        "uint(-1)",
        "uint(-1.0)",
    ] {
        let error = eval_error(&env, source);
        assert!(
            error.contains("range"),
            "{source}: expected range error, got {error}"
        );
    }
}

#[test]
fn evals_numeric_conversions_from_cel_spec() {
    let env = Env::default();

    for (source, expected) in [
        ("int(1)", Value::Int(1)),
        ("uint(1u)", Value::Uint(1)),
        ("int(42u)", Value::Int(42)),
        ("int(0u)", Value::Int(0)),
        ("int(9223372036854775807u)", Value::Int(9223372036854775807)),
        ("int(-123.456)", Value::Int(-123)),
        ("int(1.9)", Value::Int(1)),
        ("int(-7.9)", Value::Int(-7)),
        ("int(11.5)", Value::Int(11)),
        ("int(-3.5)", Value::Int(-3)),
        (
            "int(double(36028797018963968))",
            Value::Int(36028797018963968),
        ),
        (
            "int(double(36028797018963969))",
            Value::Int(36028797018963968),
        ),
        ("int('987')", Value::Int(987)),
        ("uint(1729)", Value::Uint(1729)),
        (
            "uint(9223372036854775807)",
            Value::Uint(9223372036854775807),
        ),
        ("uint(3.14159265)", Value::Uint(3)),
        ("uint(1.9)", Value::Uint(1)),
        ("uint(25.5)", Value::Uint(25)),
        (
            "uint(double(36028797018963968u))",
            Value::Uint(36028797018963968),
        ),
        (
            "uint(double(36028797018963969u))",
            Value::Uint(36028797018963968),
        ),
        ("uint('300')", Value::Uint(300)),
    ] {
        assert_eq!(eval(&env, source), expected, "{source}");
    }
}

#[test]
fn evals_primitive_conversions_from_cel_spec() {
    let env = Env::default();

    for (source, expected) in [
        ("bool(true)", Value::Bool(true)),
        ("bool('1')", Value::Bool(true)),
        ("bool('t')", Value::Bool(true)),
        ("bool('true')", Value::Bool(true)),
        ("bool('TRUE')", Value::Bool(true)),
        ("bool('True')", Value::Bool(true)),
        ("bool('0')", Value::Bool(false)),
        ("bool('f')", Value::Bool(false)),
        ("bool('false')", Value::Bool(false)),
        ("bool('FALSE')", Value::Bool(false)),
        ("bool('False')", Value::Bool(false)),
        ("bytes('')", Value::Bytes(Vec::new().into())),
        ("bytes('abc')", Value::Bytes(b"abc".to_vec().into())),
        ("bytes('ÿ')", Value::Bytes(vec![0xc3, 0xbf].into())),
        ("bytes('\\377') == b'\\377'", Value::Bool(false)),
        ("bytes(b'abc')", Value::Bytes(b"abc".to_vec().into())),
        ("double(0)", Value::Double(0.0)),
        ("double(1000000000000)", Value::Double(1e12)),
        ("double(-1000000000000000)", Value::Double(-1e15)),
        (
            "double(-9007199254740992)",
            Value::Double(-9.007199254740992e15),
        ),
        (
            "double(9007199254740992)",
            Value::Double(9.007199254740992e15),
        ),
        (
            "double(9223372036854775807)",
            Value::Double(9.223_372_036_854_776e18),
        ),
        ("double(0u)", Value::Double(0.0)),
        ("double(123u)", Value::Double(123.0)),
        (
            "double(9007199254740992u)",
            Value::Double(9.007199254740992e15),
        ),
        (
            "double(18446744073709551615u)",
            Value::Double(1.844_674_407_370_955_2e19),
        ),
        ("double('0')", Value::Double(0.0)),
        ("double('0.0')", Value::Double(0.0)),
        ("double('123')", Value::Double(123.0)),
        ("double('123.456')", Value::Double(123.456)),
        ("double('-987.654')", Value::Double(-987.654)),
        ("double('6.02214e23')", Value::Double(6.02214e23)),
        ("double('1.38e-23')", Value::Double(1.38e-23)),
        ("double('-84.32e7')", Value::Double(-8.432e8)),
        ("double('-5.43e-21')", Value::Double(-5.43e-21)),
        ("double(5.5)", Value::Double(5.5)),
        ("string(123)", Value::String("123".to_owned().into())),
        ("string(-456)", Value::String("-456".to_owned().into())),
        ("string(9876u)", Value::String("9876".to_owned().into())),
        (
            "string(123.456)",
            Value::String("123.456".to_owned().into()),
        ),
        (
            "string(-4.5e-3)",
            Value::String("-0.0045".to_owned().into()),
        ),
        ("string(true)", Value::String("true".to_owned().into())),
        ("string(false)", Value::String("false".to_owned().into())),
        ("string(b'abc')", Value::String("abc".to_owned().into())),
        (
            "string(b'\\303\\277')",
            Value::String("ÿ".to_owned().into()),
        ),
        ("string('hello')", Value::String("hello".to_owned().into())),
    ] {
        assert_eq!(eval(&env, source), expected, "{source}");
    }

    assert_double_bits(&env, "double('-0.0')", -0.0);

    for source in ["bool('TrUe')", "bool('FaLsE')"] {
        assert!(
            eval_error(&env, source).contains("Type conversion error"),
            "{source}"
        );
    }
    assert!(eval_error(&env, "string(b'\\000\\xff')").contains("invalid UTF-8"));
}

#[test]
fn evals_cel_spec_type_reflection_conversions() {
    let env = Env::default();

    // These cases mirror the conversions/type section and assert CEL's
    // monomorphic runtime type values for lists and maps.
    for (source, expected) in [
        ("type(true)", Value::Type("bool".to_owned())),
        ("bool", Value::Type("bool".to_owned())),
        ("type(0)", Value::Type("int".to_owned())),
        ("int", Value::Type("int".to_owned())),
        ("type(type(7))", Value::Type("type".to_owned())),
        ("type", Value::Type("type".to_owned())),
        ("type(64u)", Value::Type("uint".to_owned())),
        ("uint", Value::Type("uint".to_owned())),
        ("type(3.14)", Value::Type("double".to_owned())),
        ("double", Value::Type("double".to_owned())),
        ("type(null)", Value::Type("null_type".to_owned())),
        ("null_type", Value::Type("null_type".to_owned())),
        ("type('foo')", Value::Type("string".to_owned())),
        ("string", Value::Type("string".to_owned())),
        ("type(b'\\xff')", Value::Type("bytes".to_owned())),
        ("bytes", Value::Type("bytes".to_owned())),
        ("type([1, 2, 3])", Value::Type("list".to_owned())),
        ("list", Value::Type("list".to_owned())),
        ("type({4: 16})", Value::Type("map".to_owned())),
        ("map", Value::Type("map".to_owned())),
        ("type(dyn([1, 'one']))", Value::Type("list".to_owned())),
    ] {
        assert_eq!(eval(&env, source), expected, "{source}");
    }

    for source in [
        "type(true) == type(false)",
        "type([1, 2, 3]) == type(['one', 'two', 'three'])",
        "type({'one': 1}) == type({1: 'one'})",
        "type(0.0) != type(0)",
        "type(type(7)) == type(type(7u))",
        "type(int) == type",
        "type(type) == type",
    ] {
        assert_eq!(eval(&env, source), Value::Bool(true), "{source}");
    }

    for source in ["type(7) == type(7u)", "type(0.0) != type(-0.0)"] {
        assert_eq!(eval(&env, source), Value::Bool(false), "{source}");
    }

    // checked.proto represents CEL type values as `type<T>`, so the native
    // checker should preserve the target type instead of collapsing
    // `type(...)` calls to dyn.
    assert_eq!(
        env.check(env.parse("type(1)").unwrap())
            .unwrap()
            .output_type(),
        &Type::Type(Box::new(Type::Int))
    );
    assert_eq!(
        env.check(env.parse("type([1])").unwrap())
            .unwrap()
            .output_type(),
        &Type::Type(Box::new(Type::List(Box::new(Type::Int))))
    );
    // CEL type denotations evaluate as type values, and checked.proto carries
    // their denoted target type in the `type<T>` wrapper.
    for (source, expected) in [
        ("int", Type::Type(Box::new(Type::Int))),
        ("string", Type::Type(Box::new(Type::String))),
        (
            "list",
            Type::Type(Box::new(Type::List(Box::new(Type::Dyn)))),
        ),
        (
            "map",
            Type::Type(Box::new(Type::Map(
                Box::new(Type::Dyn),
                Box::new(Type::Dyn),
            ))),
        ),
        (
            "google.protobuf.Timestamp",
            Type::Type(Box::new(Type::WellKnown("timestamp".to_owned()))),
        ),
    ] {
        assert_eq!(
            env.check(env.parse(source).unwrap()).unwrap().output_type(),
            &expected,
            "{source}"
        );
    }
    let shadowed_int = Env::builder().with_variable("int", Type::String).build();
    assert_eq!(
        shadowed_int
            .check(shadowed_int.parse("int").unwrap())
            .unwrap()
            .output_type(),
        &Type::String
    );

    assert!(eval_error(&env, "dyn").contains("unknown variable"));
}

#[test]
fn evals_dyn_greater_than_numeric_literals() {
    let env = Env::default();

    for (source, expected) in [
        ("dyn(2) > 1u", true),
        ("dyn(2) > 1.0", true),
        ("dyn(2u) > 1", true),
        ("dyn(2u) > 1.0", true),
        ("dyn(2.0) > 1", true),
        ("dyn(2.0) > 1u", true),
        ("dyn(1) > 1u", false),
        ("dyn(1) > 1.0", false),
        ("dyn(1u) > 1", false),
        ("dyn(1u) > 1.0", false),
        ("dyn(1.0) > 1", false),
        ("dyn(1.0) > 1u", false),
        ("dyn(1) > 9223372036854775808u", false),
        ("dyn(-1) > 0u", false),
        ("dyn(9223372036854775807) > 9223372036854775808.0", false),
        ("dyn(-9223372036854775808) > -9223372036854775809.0", false),
        ("dyn(-9223372036854775808) > -9223372036854777857.0", true),
        ("dyn(1u) > -1", true),
        ("dyn(9223372036854775808u) > 1", true),
        ("dyn(9223372036854775807u) > -1.0", true),
        ("dyn(18446744073709551615u) > 18446744073709590000.0", false),
        ("dyn(18446744073709553665.0) > 18446744073709551615u", true),
        ("dyn(9223372036854775808.0) > 9223372036854775807", false),
        ("dyn(-9223372036854775809.0) > -9223372036854775808", false),
    ] {
        assert_eq!(eval(&env, source), Value::Bool(expected), "{source}");
    }
}

#[test]
fn evals_dyn_greater_than_or_equal_numeric_literals() {
    let env = Env::default();

    for (source, expected) in [
        ("dyn(2) >= 1u", true),
        ("dyn(2) >= 1.0", true),
        ("dyn(2u) >= 1", true),
        ("dyn(2u) >= 1.0", true),
        ("dyn(2.0) >= 1", true),
        ("dyn(2.0) >= 1u", true),
        ("dyn(0) >= 1u", false),
        ("dyn(0) >= 1.0", false),
        ("dyn(0u) >= 1", false),
        ("dyn(0u) >= 1.0", false),
        ("dyn(0.0) >= 1", false),
        ("dyn(0.0) >= 1u", false),
        ("dyn(1) >= 9223372036854775808u", false),
        ("dyn(-1) >= 0u", false),
        ("dyn(9223372036854775807) >= 9223372036854775808.0", true),
        ("dyn(9223372036854775807) >= 9223372036854777857.0", false),
        ("dyn(-9223372036854775808) >= -9223372036854775809.0", true),
        ("dyn(-9223372036854775808) >= -9223372036854777857.0", true),
        ("dyn(1u) >= -1", true),
        ("dyn(9223372036854775808u) >= 1", true),
        ("dyn(9223372036854775807u) >= -1.0", true),
        (
            "dyn(18446744073709551615u) >= 18446744073709553665.0",
            false,
        ),
        ("dyn(18446744073709553665.0) >= 18446744073709551615u", true),
        ("dyn(9223372036854775808.0) >= 9223372036854775807", true),
        ("dyn(-9223372036854775809.0) >= -9223372036854775808", true),
    ] {
        assert_eq!(eval(&env, source), Value::Bool(expected), "{source}");
    }
}

#[test]
fn evals_dyn_less_than_numeric_literals() {
    let env = Env::default();

    for (source, expected) in [
        ("dyn(1) < 2u", true),
        ("dyn(1) < 2.0", true),
        ("dyn(1u) < 2", true),
        ("dyn(1u) < 2.0", true),
        ("dyn(1.0) < 2", true),
        ("dyn(1.0) < 2u", true),
        ("dyn(1) < 1u", false),
        ("dyn(1) < 1.0", false),
        ("dyn(1u) < 1", false),
        ("dyn(1u) < 1.0", false),
        ("dyn(1.0) < 1", false),
        ("dyn(1.0) < 1u", false),
        ("dyn(1) < 9223372036854775808u", true),
        ("dyn(-1) < 0u", true),
        ("dyn(9223372036854775807) < 9223372036854775808.0", false),
        ("dyn(9223372036854775807) < 9223372036854777857.0", true),
        ("dyn(9223372036854775807) < -9223372036854777857.0", false),
        ("dyn(-9223372036854775808) < -9223372036854775809.0", false),
        ("dyn(1u) < -9223372036854775808", false),
        ("dyn(9223372036854775808u) < 1", false),
        ("dyn(18446744073709551615u) < -1.0", false),
        ("dyn(18446744073709551615u) < 18446744073709590000.0", true),
        ("dyn(18446744073709553665.0) < 18446744073709551615u", false),
        ("dyn(9223372036854775808.0) < 9223372036854775807", false),
        ("dyn(-9223372036854775809.0) < -9223372036854775808", false),
    ] {
        assert_eq!(eval(&env, source), Value::Bool(expected), "{source}");
    }
}

#[test]
fn evals_dyn_less_than_or_equal_numeric_literals() {
    let env = Env::default();

    for (source, expected) in [
        ("dyn(1) <= 2u", true),
        ("dyn(1) <= 2.0", true),
        ("dyn(1u) <= 2", true),
        ("dyn(1u) <= 2.0", true),
        ("dyn(1.0) <= 2", true),
        ("dyn(1.0) <= 2u", true),
        ("dyn(2) <= 1u", false),
        ("dyn(2) <= 1.0", false),
        ("dyn(2u) <= 1", false),
        ("dyn(2u) <= 1.0", false),
        ("dyn(2.0) <= 1", false),
        ("dyn(2.0) <= 1u", false),
        ("dyn(1) <= 9223372036854775808u", true),
        ("dyn(-1) <= 0u", true),
        ("dyn(9223372036854775807) <= 9223372036854775808.0", true),
        ("dyn(-9223372036854775808) <= -9223372036854775809.0", true),
        ("dyn(-9223372036854775808) <= -9223372036854777857.0", false),
        ("dyn(1u) <= -9223372036854775808", false),
        ("dyn(9223372036854775808u) <= 1", false),
        ("dyn(18446744073709551615u) <= -1.0", false),
        ("dyn(18446744073709551615u) <= 18446744073709590000.0", true),
        (
            "dyn(18446744073709553665.0) <= 18446744073709551615u",
            false,
        ),
        ("dyn(9223372036854775808.0) <= 9223372036854775807", true),
        ("dyn(-9223372036854775809.0) <= -9223372036854775808", true),
    ] {
        assert_eq!(eval(&env, source), Value::Bool(expected), "{source}");
    }
}

#[test]
fn checks_cross_type_numeric_comparison_feature_flag() {
    let default_env = Env::default();
    assert_eq!(eval(&default_env, "1.0 < 2"), Value::Bool(true));

    let disabled_env = Env::default().with_cross_type_numeric_comparisons(false);
    assert_eq!(eval(&disabled_env, "dyn(1.0) < 2"), Value::Bool(true));

    let error = disabled_env
        .check(disabled_env.parse("1.0 < 2").unwrap())
        .unwrap_err()
        .errors()
        .iter()
        .map(|error| error.message())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        error.contains("found no matching overload for '_<_' applied to '(double, int)'"),
        "expected static cross-type check error, got {error:?}"
    );
}
