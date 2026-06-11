//! Shared helpers for the CEL integration test suites.
//!
//! These mirror the helper functions that previously lived at the bottom of
//! `core_eval.rs`. Each test file pulls in only the helpers it uses via
//! `use common::{...}`; `dead_code` is allowed here because no single test
//! file exercises every helper.
#![allow(dead_code)]

use cel::{Activation, Env, Value};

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
