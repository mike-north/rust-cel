//! Behavioral regression tests for CEL string operations and indexing.
//!
//! These tests pin the exact, observable behavior of the string receiver
//! methods (`charAt`, `indexOf`, `lastIndexOf`, `substring`) and string
//! index access (`s[i]`) — including multibyte UTF-8 handling, boundary
//! indices, out-of-range behavior, empty-needle conventions, and the exact
//! error message strings (which the conformance suite matches on).
//!
//! They were captured against the original single/double-scan implementations
//! BEFORE the single-pass `char_indices()` refactor, by running this file
//! first and recording the produced values/messages. They must continue to
//! pass after the refactor — they are the guardrail proving the optimization
//! preserves semantics exactly.
//!
//! @see https://github.com/google/cel-spec/blob/master/doc/langdef.md
//! @see https://github.com/google/cel-spec/blob/master/doc/extensions/strings.md

use cel::{Activation, Env, Value};

fn eval(env: &Env, source: &str) -> Value {
    env.compile(source)
        .unwrap_or_else(|error| panic!("compile failed for {source:?}: {error:?}"))
        .eval(&Activation::new())
        .unwrap_or_else(|error| panic!("eval failed for {source:?}: {error:?}"))
}

fn eval_error(env: &Env, source: &str) -> String {
    let error = env
        .compile(source)
        .unwrap_or_else(|error| panic!("compile failed for {source:?}: {error:?}"))
        .eval(&Activation::new())
        .expect_err(&format!("expected eval error for {source:?}"));
    join_messages(error)
}

/// Evaluates `source` through the unchecked path (parse + eval, no static type
/// check). `string[int]` indexing has no checker overload at this revision, so
/// the runtime dispatch in `eval_strict_index` is only reachable for fixtures
/// marked `disable_check`; this helper exercises exactly that path.
fn eval_unchecked(env: &Env, source: &str) -> Value {
    let parsed = env
        .parse(source)
        .unwrap_or_else(|error| panic!("parse failed for {source:?}: {error:?}"));
    env.compile_unchecked_ast(parsed)
        .unwrap_or_else(|error| panic!("unchecked compile failed for {source:?}: {error:?}"))
        .eval(&Activation::new())
        .unwrap_or_else(|error| panic!("eval failed for {source:?}: {error:?}"))
}

fn eval_unchecked_error(env: &Env, source: &str) -> String {
    let parsed = env
        .parse(source)
        .unwrap_or_else(|error| panic!("parse failed for {source:?}: {error:?}"));
    let error = env
        .compile_unchecked_ast(parsed)
        .unwrap_or_else(|error| panic!("unchecked compile failed for {source:?}: {error:?}"))
        .eval(&Activation::new())
        .expect_err(&format!("expected eval error for {source:?}"));
    join_messages(error)
}

fn join_messages(error: cel::ErrorSet) -> String {
    error
        .errors()
        .iter()
        .map(|error| error.message())
        .collect::<Vec<_>>()
        .join("\n")
}

fn s(value: &str) -> Value {
    Value::String(value.to_owned().into())
}

// --- string index access: s[i] ----------------------------------------------
//
// `string[int]` has no checker overload at this revision (the type checker
// rejects it), so these exercise the runtime dispatch via the unchecked path —
// the same dispatch reached by `disable_check` conformance fixtures.

#[test]
fn string_index_ascii() {
    let env = Env::default();
    assert_eq!(eval_unchecked(&env, "'hello'[0]"), s("h"));
    assert_eq!(eval_unchecked(&env, "'hello'[4]"), s("o"));
}

#[test]
fn string_index_multibyte_emoji_and_cjk() {
    let env = Env::default();
    // "a😀b漢c": scalar values a, 😀(4 bytes), b, 漢(3 bytes), c.
    assert_eq!(eval_unchecked(&env, "'a😀b漢c'[0]"), s("a"));
    assert_eq!(eval_unchecked(&env, "'a😀b漢c'[1]"), s("😀"));
    assert_eq!(eval_unchecked(&env, "'a😀b漢c'[2]"), s("b"));
    assert_eq!(eval_unchecked(&env, "'a😀b漢c'[3]"), s("漢"));
    assert_eq!(eval_unchecked(&env, "'a😀b漢c'[4]"), s("c"));
}

#[test]
fn string_index_out_of_range_errors() {
    let env = Env::default();
    // Index equal to length is out of range for s[i] (distinct from charAt).
    assert_eq!(
        eval_unchecked_error(&env, "'hello'[5]"),
        "string index out of range"
    );
    assert_eq!(
        eval_unchecked_error(&env, "'abc'[10]"),
        "string index out of range"
    );
}

#[test]
fn string_index_empty_string_out_of_range() {
    let env = Env::default();
    assert_eq!(
        eval_unchecked_error(&env, "''[0]"),
        "string index out of range"
    );
}

// --- charAt ----------------------------------------------------------------

#[test]
fn char_at_ascii() {
    let env = Env::default();
    assert_eq!(eval(&env, "'hello'.charAt(0)"), s("h"));
    assert_eq!(eval(&env, "'hello'.charAt(4)"), s("o"));
}

#[test]
fn char_at_multibyte() {
    let env = Env::default();
    assert_eq!(eval(&env, "'a😀b漢c'.charAt(1)"), s("😀"));
    assert_eq!(eval(&env, "'a😀b漢c'.charAt(3)"), s("漢"));
}

#[test]
fn char_at_index_equal_to_length_is_empty_string() {
    let env = Env::default();
    // cel-spec: charAt(len) succeeds and returns the empty string.
    assert_eq!(eval(&env, "'hello'.charAt(5)"), s(""));
    assert_eq!(eval(&env, "''.charAt(0)"), s(""));
    // multibyte: 5 scalar values "a😀b漢c", charAt(5) == "".
    assert_eq!(eval(&env, "'a😀b漢c'.charAt(5)"), s(""));
}

#[test]
fn char_at_out_of_range_errors() {
    let env = Env::default();
    assert_eq!(
        eval_error(&env, "'hello'.charAt(6)"),
        "index out of range: 6"
    );
    assert_eq!(
        eval_error(&env, "'hello'.charAt(-1)"),
        "index out of range: -1"
    );
}

// --- indexOf ---------------------------------------------------------------

#[test]
fn index_of_basic() {
    let env = Env::default();
    assert_eq!(eval(&env, "'hello'.indexOf('l')"), Value::Int(2));
    assert_eq!(eval(&env, "'hello'.indexOf('ll')"), Value::Int(2));
    assert_eq!(eval(&env, "'hello'.indexOf('z')"), Value::Int(-1));
}

#[test]
fn index_of_with_start() {
    let env = Env::default();
    assert_eq!(eval(&env, "'hello'.indexOf('l', 3)"), Value::Int(3));
    assert_eq!(eval(&env, "'hello'.indexOf('l', 4)"), Value::Int(-1));
}

#[test]
fn index_of_empty_needle() {
    let env = Env::default();
    // cel-spec: empty needle returns the start index (0 by default).
    assert_eq!(eval(&env, "'hello'.indexOf('')"), Value::Int(0));
    assert_eq!(eval(&env, "'hello'.indexOf('', 2)"), Value::Int(2));
    // Empty needle at start == length returns length.
    assert_eq!(eval(&env, "'hello'.indexOf('', 5)"), Value::Int(5));
    assert_eq!(eval(&env, "''.indexOf('')"), Value::Int(0));
}

#[test]
fn index_of_multibyte_char_indices() {
    let env = Env::default();
    // "a😀b😀c": indexOf counts scalar values, not bytes.
    assert_eq!(eval(&env, "'a😀b😀c'.indexOf('b')"), Value::Int(2));
    assert_eq!(eval(&env, "'a😀b😀c'.indexOf('😀')"), Value::Int(1));
    assert_eq!(eval(&env, "'a😀b😀c'.indexOf('😀', 2)"), Value::Int(3));
}

#[test]
fn index_of_out_of_range_start_errors() {
    let env = Env::default();
    // start beyond length is an index error; start == length is valid.
    assert_eq!(eval(&env, "'hello'.indexOf('x', 5)"), Value::Int(-1));
    assert_eq!(
        eval_error(&env, "'hello'.indexOf('x', 6)"),
        "index out of range: 6"
    );
    assert_eq!(
        eval_error(&env, "'hello'.indexOf('x', -1)"),
        "index out of range: -1"
    );
}

// --- lastIndexOf -----------------------------------------------------------

#[test]
fn last_index_of_basic() {
    let env = Env::default();
    assert_eq!(eval(&env, "'hello'.lastIndexOf('l')"), Value::Int(3));
    assert_eq!(eval(&env, "'hello'.lastIndexOf('z')"), Value::Int(-1));
}

#[test]
fn last_index_of_with_start() {
    let env = Env::default();
    // Searches backward from the start index.
    assert_eq!(eval(&env, "'hello'.lastIndexOf('l', 2)"), Value::Int(2));
    assert_eq!(eval(&env, "'hello'.lastIndexOf('l', 1)"), Value::Int(-1));
}

#[test]
fn last_index_of_empty_needle() {
    let env = Env::default();
    // cel-spec: empty needle returns the (clamped) start index, default len.
    assert_eq!(eval(&env, "'hello'.lastIndexOf('')"), Value::Int(5));
    assert_eq!(eval(&env, "'hello'.lastIndexOf('', 2)"), Value::Int(2));
    assert_eq!(eval(&env, "''.lastIndexOf('')"), Value::Int(0));
}

#[test]
fn last_index_of_multibyte() {
    let env = Env::default();
    assert_eq!(eval(&env, "'a😀b😀c'.lastIndexOf('😀')"), Value::Int(3));
    assert_eq!(eval(&env, "'a😀b😀c'.lastIndexOf('😀', 2)"), Value::Int(1));
}

#[test]
fn last_index_of_start_before_a_wider_scalar() {
    // `start` plus the needle's byte length falls inside `é`, `日`, or `😀`.
    assert_eq!(
        eval(&Env::default(), "'aéa'.lastIndexOf('a', 1)"),
        Value::Int(0)
    );
    assert_eq!(
        eval(&Env::default(), "'ab日b'.lastIndexOf('bb', 1)"),
        Value::Int(-1)
    );
    assert_eq!(
        eval(&Env::default(), "'ab😀b'.lastIndexOf('b', 2)"),
        Value::Int(1)
    );
    assert_eq!(
        eval(&Env::default(), "'日本日本'.lastIndexOf('日本', 1)"),
        Value::Int(0)
    );
    assert_eq!(
        eval(&Env::default(), "'日本日本'.lastIndexOf('日本', 2)"),
        Value::Int(2)
    );
}

#[test]
fn last_index_of_out_of_range_start_errors() {
    let env = Env::default();
    assert_eq!(
        eval_error(&env, "'hello'.lastIndexOf('x', 6)"),
        "index out of range: 6"
    );
    assert_eq!(
        eval_error(&env, "'hello'.lastIndexOf('x', -1)"),
        "index out of range: -1"
    );
}

// --- substring -------------------------------------------------------------

#[test]
fn substring_single_arg() {
    let env = Env::default();
    assert_eq!(eval(&env, "'hello'.substring(2)"), s("llo"));
    assert_eq!(eval(&env, "'hello'.substring(0)"), s("hello"));
    assert_eq!(eval(&env, "'hello'.substring(5)"), s(""));
}

#[test]
fn substring_two_args() {
    let env = Env::default();
    assert_eq!(eval(&env, "'hello'.substring(1, 4)"), s("ell"));
    assert_eq!(eval(&env, "'hello'.substring(0, 0)"), s(""));
    assert_eq!(eval(&env, "'hello'.substring(5, 5)"), s(""));
    assert_eq!(eval(&env, "'hello'.substring(2, 2)"), s(""));
}

#[test]
fn substring_multibyte() {
    let env = Env::default();
    // "a😀b漢c": scalar indices into a byte-correct slice.
    assert_eq!(eval(&env, "'a😀b漢c'.substring(1, 4)"), s("😀b漢"));
    assert_eq!(eval(&env, "'a😀b漢c'.substring(1, 2)"), s("😀"));
    assert_eq!(eval(&env, "'a😀b漢c'.substring(3)"), s("漢c"));
}

#[test]
fn substring_out_of_range_errors() {
    let env = Env::default();
    assert_eq!(
        eval_error(&env, "'hello'.substring(6)"),
        "index out of range: 6"
    );
    assert_eq!(
        eval_error(&env, "'hello'.substring(0, 6)"),
        "index out of range: 6"
    );
    assert_eq!(
        eval_error(&env, "'hello'.substring(-1)"),
        "index out of range: -1"
    );
    assert_eq!(
        eval_error(&env, "'hello'.substring(0, -1)"),
        "index out of range: -1"
    );
}

#[test]
fn substring_end_before_start_errors() {
    let env = Env::default();
    assert_eq!(
        eval_error(&env, "'hello'.substring(3, 1)"),
        "invalid substring range. start: 3, end: 1"
    );
}

// --- regex matches (cache must preserve exact error strings) ---------------

#[test]
fn matches_basic_and_repeated() {
    let env = Env::default();
    // Repeated evaluation must remain correct with a compiled-regex cache.
    assert_eq!(eval(&env, "'foobar'.matches('o+')"), Value::Bool(true));
    assert_eq!(eval(&env, "'foobar'.matches('o+')"), Value::Bool(true));
    assert_eq!(eval(&env, "'foobar'.matches('z+')"), Value::Bool(false));
}

#[test]
fn matches_invalid_regex_error_message() {
    let env = Env::default();
    let message = eval_error(&env, "'x'.matches('(')");
    assert!(
        message.starts_with("invalid regex for matches(): "),
        "unexpected message: {message}"
    );
}

#[test]
fn matches_global_overload_equivalent_to_receiver() {
    // The CEL standard library defines `matches` with two overloads: the
    // receiver form `<string>.matches(string)` and the global form
    // `matches(string, string) -> bool` (overload id `matches_string_string`).
    // Both must evaluate identically.
    // @see https://github.com/google/cel-spec/blob/master/doc/langdef.md#string-functions
    let env = Env::default();
    assert_eq!(eval(&env, "matches('foobar', 'o+')"), Value::Bool(true));
    assert_eq!(eval(&env, "matches('foobar', 'z+')"), Value::Bool(false));
    // Equivalence with the receiver spelling on the same inputs.
    assert_eq!(
        eval(&env, "matches('foobar', 'o+') == 'foobar'.matches('o+')"),
        Value::Bool(true)
    );
}

#[test]
fn matches_global_invalid_regex_error_message() {
    // The global form shares the receiver form's bounded-regex compiler, so a
    // malformed pattern produces the same evaluation error.
    let env = Env::default();
    let message = eval_error(&env, "matches('x', '(')");
    assert!(
        message.starts_with("invalid regex for matches(): "),
        "unexpected message: {message}"
    );
}

#[test]
fn matches_global_rejects_non_string_arguments() {
    // The global overload accepts only (string, string); a non-string argument
    // must fail static checking, not silently pass through as `dyn`.
    let env = Env::default();
    let error = env
        .compile("matches(1, 'o+')")
        .expect_err("matches(int, string) should fail checking");
    let message = join_messages(error);
    assert!(
        message.contains("matches"),
        "diagnostic should name the matches overload, got: {message}"
    );
}

#[test]
fn regex_extract_basic_and_repeated() {
    let env = Env::default();
    // Use `.value()` so the assertion does not couple to the internal optional
    // representation; exercises the same compiled-regex cache path twice.
    assert_eq!(
        eval(&env, "regex.extract('foo123', '[0-9]+').value()"),
        s("123")
    );
    assert_eq!(
        eval(&env, "regex.extract('foo123', '[0-9]+').value()"),
        s("123")
    );
}

#[test]
fn regex_extract_invalid_regex_error_message() {
    let env = Env::default();
    let message = eval_error(&env, "regex.extract('x', '(')");
    assert!(
        message.starts_with("invalid regex for regex.extract: "),
        "unexpected message: {message}"
    );
}

#[test]
fn regex_replace_invalid_regex_error_message() {
    let env = Env::default();
    let message = eval_error(&env, "regex.replace('x', '(', 'y')");
    assert!(
        message.starts_with("invalid regex for regex.replace: "),
        "unexpected message: {message}"
    );
}
