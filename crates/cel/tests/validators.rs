//! User-acceptance tests for the post-check [`Validator`] framework (cel-go
//! `cel.NewEnv(cel.WithValidators(...))` parity).
//!
//! Each test drives the public `Env` API exactly as an embedder would: register
//! a validator, compile source, and assert on the check-time outcome. Expected
//! behavior is derived from cel-go validator semantics:
//!
//! - `cel.ValidateHomogeneousAggregateLiterals` rejects mixed-type aggregate
//!   literals.
//! - `cel.ValidateTimestampLiterals` / `cel.ValidateDurationLiterals` reject
//!   malformed/out-of-range constant timestamp/duration constructor arguments at
//!   check time.
//! - `cel.ValidateRegexLiterals` rejects constant invalid `matches` patterns at
//!   check time.
//!
//! @see <https://pkg.go.dev/github.com/google/cel-go/cel#ASTValidators>
//! @see <https://github.com/google/cel-spec/blob/master/doc/langdef.md>

use std::sync::Arc;

use cel::validate::{
    DurationLiteralValidator, HomogeneousAggregateLiteralValidator, RegexLiteralValidator,
    TimestampLiteralValidator, Validator, ValidatorIssues,
};
use cel::{Activation, CelErrorKind, CheckedAst, Env, Value};

/// Compiles `source` under a default environment (no validators) and asserts it
/// succeeds — the baseline every "validator off" case shares.
fn assert_default_compiles(source: &str) {
    let env = Env::default();
    assert!(
        env.compile(source).is_ok(),
        "default environment (no validators) must still compile {source:?}, \
         deferring any error to runtime as before"
    );
}

/// Asserts that compiling `source` under `env` fails at check time with a
/// `Check`-kind diagnostic whose message contains `needle`.
fn assert_check_error_contains(env: &Env, source: &str, needle: &str) {
    let error = env
        .compile(source)
        .expect_err(&format!("{source:?} must fail to compile"));
    assert!(
        error
            .errors()
            .iter()
            .all(|e| e.kind() == CelErrorKind::Check),
        "validator diagnostics must be Check-kind, got {error}"
    );
    assert!(
        error.to_string().contains(needle),
        "expected diagnostic to mention {needle:?}, got {error}"
    );
}

// ---------------------------------------------------------------------------
// Homogeneous aggregate literals
// ---------------------------------------------------------------------------

#[test]
fn homogeneous_validator_rejects_mixed_type_list() {
    // cel-go ValidateHomogeneousAggregateLiterals: `[1, "a"]` mixes int and
    // string element literals and must be a check-time error when enabled.
    let env = Env::builder()
        .with_validator(HomogeneousAggregateLiteralValidator::new())
        .build();
    assert_check_error_contains(&env, r#"[1, "a"]"#, "heterogeneous");
}

#[test]
fn homogeneous_validator_accepts_uniform_list() {
    // A list of all-int literals is homogeneous and must pass.
    let env = Env::builder()
        .with_validator(HomogeneousAggregateLiteralValidator::new())
        .build();
    assert!(
        env.compile("[1, 2, 3]").is_ok(),
        "uniform int list must pass the homogeneous validator"
    );
}

#[test]
fn homogeneous_validator_rejects_mixed_map_values() {
    // Map values mixing bool and int literals must be rejected.
    let env = Env::builder()
        .with_validator(HomogeneousAggregateLiteralValidator::new())
        .build();
    assert_check_error_contains(&env, r#"{"a": true, "b": 1}"#, "heterogeneous");
}

#[test]
fn homogeneous_validator_rejects_mixed_map_keys() {
    // Map keys mixing int and string literals must be rejected.
    let env = Env::builder()
        .with_validator(HomogeneousAggregateLiteralValidator::new())
        .build();
    assert_check_error_contains(&env, r#"{1: "x", "k": "y"}"#, "heterogeneous");
}

#[test]
fn default_env_accepts_mixed_type_list_as_dyn() {
    // Without the validator, a mixed-type list is accepted (inferred as a dyn
    // list) and only the runtime would observe heterogeneity — unchanged
    // behavior.
    assert_default_compiles(r#"[1, "a"]"#);
}

// ---------------------------------------------------------------------------
// Timestamp literals
// ---------------------------------------------------------------------------

#[test]
fn timestamp_validator_rejects_malformed_literal_at_check_time() {
    // cel-go ValidateTimestampLiterals: a constant `timestamp("not-a-time")`
    // must fail at CHECK time (compile), not be deferred to eval.
    let env = Env::builder()
        .with_validator(TimestampLiteralValidator::new())
        .build();
    assert_check_error_contains(
        &env,
        r#"timestamp("not-a-time")"#,
        "cel.validator.timestamp",
    );
}

#[test]
fn timestamp_validator_accepts_valid_literal() {
    // A well-formed RFC 3339 timestamp literal must pass.
    let env = Env::builder()
        .with_validator(TimestampLiteralValidator::new())
        .build();
    assert!(
        env.compile(r#"timestamp("2024-01-01T00:00:00Z")"#).is_ok(),
        "valid timestamp literal must pass the timestamp validator"
    );
}

#[test]
fn timestamp_validator_leaves_non_literal_argument_to_runtime() {
    // A non-constant argument is not statically validated; it must still
    // compile (the validator only inspects constant literals).
    let env = Env::builder()
        .with_variable("s", cel::Type::String)
        .with_validator(TimestampLiteralValidator::new())
        .build();
    assert!(
        env.compile("timestamp(s)").is_ok(),
        "timestamp() of a variable must not be statically rejected"
    );
}

#[test]
fn default_env_defers_malformed_timestamp_to_runtime() {
    // Without the validator, the malformed literal compiles and fails only at
    // eval — unchanged behavior.
    let env = Env::default();
    let program = env
        .compile(r#"timestamp("not-a-time")"#)
        .expect("default env compiles malformed timestamp literal");
    assert!(
        program.eval(&Activation::new()).is_err(),
        "malformed timestamp must still fail at runtime under a default env"
    );
}

// ---------------------------------------------------------------------------
// Duration literals
// ---------------------------------------------------------------------------

#[test]
fn duration_validator_rejects_malformed_literal_at_check_time() {
    // cel-go ValidateDurationLiterals: a constant `duration("nonsense")` must
    // fail at check time.
    let env = Env::builder()
        .with_validator(DurationLiteralValidator::new())
        .build();
    assert_check_error_contains(&env, r#"duration("nonsense")"#, "cel.validator.duration");
}

#[test]
fn duration_validator_accepts_valid_literal() {
    // `duration("1h")` is well formed and must pass.
    let env = Env::builder()
        .with_validator(DurationLiteralValidator::new())
        .build();
    assert!(
        env.compile(r#"duration("1h")"#).is_ok(),
        "valid duration literal must pass the duration validator"
    );
}

#[test]
fn default_env_defers_malformed_duration_to_runtime() {
    let env = Env::default();
    let program = env
        .compile(r#"duration("nonsense")"#)
        .expect("default env compiles malformed duration literal");
    assert!(
        program.eval(&Activation::new()).is_err(),
        "malformed duration must still fail at runtime under a default env"
    );
}

// ---------------------------------------------------------------------------
// Regex literals
// ---------------------------------------------------------------------------

#[test]
fn regex_validator_rejects_invalid_receiver_pattern_at_check_time() {
    // cel-go ValidateRegexLiterals: a constant invalid pattern in the receiver
    // form `"x".matches("(")` must fail at check time.
    let env = Env::builder()
        .with_validator(RegexLiteralValidator::new())
        .build();
    assert_check_error_contains(&env, r#""x".matches("(")"#, "cel.validator.matches");
}

#[test]
fn regex_validator_rejects_invalid_global_pattern_at_check_time() {
    // The global form `matches(x, "(")` must also be rejected.
    let env = Env::builder()
        .with_validator(RegexLiteralValidator::new())
        .build();
    assert_check_error_contains(&env, r#"matches("x", "(")"#, "cel.validator.matches");
}

#[test]
fn regex_validator_accepts_valid_pattern() {
    let env = Env::builder()
        .with_validator(RegexLiteralValidator::new())
        .build();
    assert!(
        env.compile(r#""abc".matches("a.*")"#).is_ok(),
        "valid regex literal must pass the regex validator"
    );
}

#[test]
fn default_env_defers_invalid_regex_to_runtime() {
    let env = Env::default();
    let program = env
        .compile(r#""x".matches("(")"#)
        .expect("default env compiles invalid regex literal");
    assert!(
        program.eval(&Activation::new()).is_err(),
        "invalid regex must still fail at runtime under a default env"
    );
}

// ---------------------------------------------------------------------------
// Framework behavior
// ---------------------------------------------------------------------------

#[test]
fn multiple_validators_aggregate_their_diagnostics() {
    // Registering several validators must run all of them and aggregate every
    // reported diagnostic into one ErrorSet.
    let env = Env::builder()
        .with_validator(TimestampLiteralValidator::new())
        .with_validator(DurationLiteralValidator::new())
        .build();
    let error = env
        .compile(r#"timestamp("bad") == duration("worse")"#)
        .expect_err("both literals are invalid");
    assert!(
        error.errors().len() >= 2,
        "both the timestamp and duration validators must report, got {} diagnostic(s): {error}",
        error.errors().len()
    );
}

#[test]
fn with_validators_registers_a_batch() {
    // The Arc-based batch registration hook must behave like individual
    // registration.
    let validators: Vec<Arc<dyn Validator>> = vec![
        Arc::new(TimestampLiteralValidator::new()),
        Arc::new(RegexLiteralValidator::new()),
    ];
    let env = Env::builder().with_validators(validators).build();
    assert_check_error_contains(&env, r#"timestamp("bad")"#, "cel.validator.timestamp");
    assert_check_error_contains(&env, r#""x".matches("(")"#, "cel.validator.matches");
}

#[test]
fn custom_validator_can_inspect_checked_ast() {
    // A user-defined validator is invoked with the CheckedAst and can report a
    // diagnostic that surfaces as a check error.
    #[derive(Debug)]
    struct RejectByOutputType;

    impl Validator for RejectByOutputType {
        fn name(&self) -> &str {
            "test.reject_bool"
        }

        fn validate(&self, ast: &CheckedAst, issues: &mut ValidatorIssues) {
            // Reject any expression whose deduced output type is bool, proving
            // the validator can read checker results, not just the raw AST.
            if *ast.output_type() == cel::Type::Bool {
                issues.report("test.reject_bool: bool-typed expressions are rejected");
            }
        }
    }

    let env = Env::builder().with_validator(RejectByOutputType).build();
    assert_check_error_contains(&env, "1 == 1", "test.reject_bool");
    // A non-bool expression passes the same validator.
    assert!(
        env.compile("1 + 1").is_ok(),
        "int-typed expression must pass the bool-rejecting validator"
    );
}

#[test]
fn validator_does_not_alter_evaluation_when_it_passes() {
    // When a validator passes, the program evaluates exactly as it would under a
    // default environment — the validator is read-only.
    let env = Env::builder()
        .with_validator(HomogeneousAggregateLiteralValidator::new())
        .build();
    let program = env.compile("[1, 2, 3].size()").unwrap();
    assert_eq!(program.eval(&Activation::new()).unwrap(), Value::Int(3));
}
