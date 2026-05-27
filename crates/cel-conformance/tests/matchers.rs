use cel_conformance::matcher::{
    assert_match, ConformanceOutcome, ConformanceValue, ExpectedResult, TypedExpectedResult,
};

#[test]
fn matcher_default_result_is_true_bool() {
    assert_match(
        &ExpectedResult::default(),
        &ConformanceOutcome::Value(ConformanceValue::Bool(true)),
    )
    .expect("missing result matcher defaults to true");
}

#[test]
fn matcher_typed_result_checks_value_and_deduced_type() {
    let expected = ExpectedResult::Typed(TypedExpectedResult {
        value: ConformanceValue::String("ok".to_owned()),
        deduced_type: "string".to_owned(),
    });

    assert_match(
        &expected,
        &ConformanceOutcome::Typed {
            value: ConformanceValue::String("ok".to_owned()),
            deduced_type: "string".to_owned(),
        },
    )
    .expect("matching value and type should pass");

    assert!(
        assert_match(
            &expected,
            &ConformanceOutcome::Typed {
                value: ConformanceValue::String("ok".to_owned()),
                deduced_type: "int".to_owned(),
            },
        )
        .is_err(),
        "a typed result must reject the wrong deduced type"
    );
}

#[test]
fn matcher_type_only_result_checks_deduced_type() {
    let expected = ExpectedResult::TypeOnly {
        deduced_type: "abstract<optional_type:int>".to_owned(),
    };

    assert_match(
        &expected,
        &ConformanceOutcome::TypeOnly {
            deduced_type: "abstract<optional_type:int>".to_owned(),
        },
    )
    .expect("matching type-only result should pass");

    assert!(
        assert_match(
            &expected,
            &ConformanceOutcome::TypeOnly {
                deduced_type: "abstract<optional_type:dyn>".to_owned(),
            },
        )
        .is_err(),
        "a type-only result must reject the wrong deduced type"
    );
}

#[test]
fn matcher_accepts_expected_eval_errors() {
    assert_match(
        &ExpectedResult::EvalError(vec!["division by zero".to_owned()]),
        &ConformanceOutcome::EvalError("division by zero".to_owned()),
    )
    .expect("eval error matcher accepts eval errors");

    assert_match(
        &ExpectedResult::EvalError(vec!["no matching overload".to_owned()]),
        &ConformanceOutcome::CheckError("found no matching overload".to_owned()),
    )
    .expect("eval_error fixtures also model check-time diagnostics");
}

#[test]
fn matcher_rejects_wrong_eval_error_messages() {
    assert!(
        assert_match(
            &ExpectedResult::EvalError(vec!["divide by zero".to_owned()]),
            &ConformanceOutcome::EvalError("no_such_overload".to_owned()),
        )
        .is_err(),
        "eval_error matchers must prove the expected error text"
    );
}

#[test]
fn matcher_accepts_any_listed_eval_error() {
    assert_match(
        &ExpectedResult::AnyEvalErrors(vec![
            vec!["other implementation error".to_owned()],
            vec!["implementation-specific".to_owned()],
        ]),
        &ConformanceOutcome::EvalError("implementation-specific error".to_owned()),
    )
    .expect("any_eval_errors accepts one listed eval error payload");
}

#[test]
fn matcher_accepts_expected_unknowns() {
    assert_match(
        &ExpectedResult::Unknown(vec![2, 7]),
        &ConformanceOutcome::Unknown(vec![7, 2]),
    )
    .expect("unknown expression ids are order independent");
}

#[test]
fn matcher_treats_nan_as_equal() {
    assert_match(
        &ExpectedResult::Value(ConformanceValue::Double(f64::NAN)),
        &ConformanceOutcome::Value(ConformanceValue::Double(f64::NAN)),
    )
    .expect("CEL conformance treats NaN as matching any NaN");
}

#[test]
fn matcher_treats_map_entries_as_order_independent() {
    let expected = ConformanceValue::Map(vec![
        (
            ConformanceValue::String("k1".to_owned()),
            ConformanceValue::Int(1),
        ),
        (
            ConformanceValue::String("k2".to_owned()),
            ConformanceValue::Int(2),
        ),
    ]);
    let actual = ConformanceValue::Map(vec![
        (
            ConformanceValue::String("k2".to_owned()),
            ConformanceValue::Int(2),
        ),
        (
            ConformanceValue::String("k1".to_owned()),
            ConformanceValue::Int(1),
        ),
    ]);

    assert_match(
        &ExpectedResult::Value(expected),
        &ConformanceOutcome::Value(actual),
    )
    .expect("map order must not affect conformance equality");
}

#[test]
fn matcher_treats_object_fields_as_order_independent() {
    let expected = ConformanceValue::Object {
        type_name: "cel.expr.conformance.proto3.TestAllTypes".to_owned(),
        fields: vec![
            ("single_int64".to_owned(), ConformanceValue::Int(1)),
            (
                "single_string".to_owned(),
                ConformanceValue::String("one".to_owned()),
            ),
        ],
    };
    let actual = ConformanceValue::Object {
        type_name: "cel.expr.conformance.proto3.TestAllTypes".to_owned(),
        fields: vec![
            (
                "single_string".to_owned(),
                ConformanceValue::String("one".to_owned()),
            ),
            ("single_int64".to_owned(), ConformanceValue::Int(1)),
        ],
    };

    assert_match(
        &ExpectedResult::Value(expected),
        &ConformanceOutcome::Value(actual),
    )
    .expect("message field order must not affect conformance equality");
}
