//! Shared helpers for the CEL integration test suites.
//!
//! These mirror the helper functions that previously lived at the bottom of
//! `core_eval.rs`. Each test file pulls in only the helpers it uses via
//! `use common::{...}`; `dead_code` is allowed here because no single test
//! file exercises every helper.
#![allow(dead_code)]

use std::collections::BTreeMap;

use cel::{Activation, Env, EnvBuilder, Type, Value};

/// Registers the subset of `cel.expr.conformance.proto3.TestAllTypes` (and its
/// `NestedMessage`) field metadata that the checker-type-deduction suites
/// exercise.
///
/// The library no longer carries hardcoded conformance schema knowledge — all
/// descriptor metadata flows through a [`cel::DescriptorProvider`] — so these
/// unit tests register the schema they need explicitly via the flat-map
/// convenience mutators rather than relying on a built-in table.
#[must_use]
pub fn with_proto3_test_all_types(builder: EnvBuilder) -> EnvBuilder {
    let msg = "cel.expr.conformance.proto3.TestAllTypes";
    let nested = "cel.expr.conformance.proto3.TestAllTypes.NestedMessage";
    let nested_type = Type::Message(nested.to_owned());
    let fields: BTreeMap<String, Type> = [
        ("single_int64".to_owned(), Type::Int),
        (
            "single_int64_wrapper".to_owned(),
            Type::Wrapper(Box::new(Type::Int)),
        ),
        (
            "single_string_wrapper".to_owned(),
            Type::Wrapper(Box::new(Type::String)),
        ),
        (
            "single_duration".to_owned(),
            Type::WellKnown("duration".to_owned()),
        ),
        (
            "single_timestamp".to_owned(),
            Type::WellKnown("timestamp".to_owned()),
        ),
        ("repeated_int64".to_owned(), Type::List(Box::new(Type::Int))),
        (
            "repeated_nested_enum".to_owned(),
            Type::List(Box::new(Type::Int)),
        ),
        (
            "repeated_nested_message".to_owned(),
            Type::List(Box::new(nested_type.clone())),
        ),
        (
            "map_bool_int64".to_owned(),
            Type::Map(Box::new(Type::Bool), Box::new(Type::Int)),
        ),
        (
            "map_int32_enum".to_owned(),
            Type::Map(Box::new(Type::Int), Box::new(Type::Int)),
        ),
        ("standalone_enum".to_owned(), Type::Int),
    ]
    .into();
    let nested_fields: BTreeMap<String, Type> = [("bb".to_owned(), Type::Int)].into();
    builder
        .with_message_type_fields(msg, fields)
        .with_message_type_fields(nested, nested_fields)
}

pub fn eval(env: &Env, source: &str) -> Value {
    env.compile(source)
        .unwrap()
        .eval(&Activation::new())
        .unwrap()
}

pub fn assert_double_bits(env: &Env, source: &str, expected: f64) {
    let Value::Double(actual) = eval(env, source) else {
        panic!("{source}: expected double");
    };
    assert_eq!(actual.to_bits(), expected.to_bits(), "{source}");
}

pub fn eval_error(env: &Env, source: &str) -> String {
    eval_error_with_activation(env, source, &Activation::new())
}

pub fn eval_error_with_activation(env: &Env, source: &str, activation: &Activation) -> String {
    let error = env.compile(source).unwrap().eval(activation).unwrap_err();
    error
        .errors()
        .iter()
        .map(|error| error.message())
        .collect::<Vec<_>>()
        .join("\n")
}
