//! Environment-configuration parity with cel-go: first-class standard-library
//! subsetting, per-extension opt-in, and lazy variable resolution.
//!
//! These tests exercise the public [`EnvBuilder`]/[`Env`] subsetting surface and
//! the [`VariableResolver`] activation trait. They assert behavior against the
//! cel-go reference model:
//!
//! * Standard-library subsetting mirrors cel-go `cel.StdLib` `LibrarySubset`
//!   include/exclude of functions.
//! * Per-extension opt-in mirrors cel-go `ext.Strings()` / `ext.Math()` etc.
//! * The resolver trait mirrors cel-go `interpreter.Activation` lazy lookup.
//!
//! @see https://github.com/google/cel-go/blob/master/cel/library.go (LibrarySubset)
//! @see https://pkg.go.dev/github.com/google/cel-go/interpreter#Activation

use cel::{
    Activation, Env, Extension, ResolvedValue, StdLibSubset, Type, UnknownSet, Value,
    VariableResolver,
};

// ---------------------------------------------------------------------------
// Shared test helpers
// ---------------------------------------------------------------------------

/// Builds an environment declaring a single `int` list variable `xs` plus a
/// scalar `n`, used across the subsetting tests so each test only varies the
/// library selection.
fn list_env() -> Env {
    Env::builder()
        .with_variable("xs", Type::List(Box::new(Type::Int)))
        .with_variable("n", Type::Int)
        .build()
}

/// Asserts that compiling `source` fails static checking with an availability
/// diagnostic, and that the message names the offending function.
fn assert_unavailable(env: &Env, source: &str, function_fragment: &str) {
    let error = env
        .compile(source)
        .expect_err("expression should fail checking under the restricted library");
    let rendered = error.to_string();
    assert!(
        rendered.contains("not available in this environment"),
        "expected an availability diagnostic, got: {rendered}"
    );
    assert!(
        rendered.contains(function_fragment),
        "diagnostic should name {function_fragment:?}, got: {rendered}"
    );
}

// ---------------------------------------------------------------------------
// Default environment: full library is available (no regression).
// ---------------------------------------------------------------------------

#[test]
fn default_env_exposes_every_standard_and_extension_group() {
    // A representative call from each standard family and each extension group
    // must still compile on a default environment so existing embedders and the
    // conformance corpus are unaffected.
    let env = Env::builder()
        .with_variable("s", Type::String)
        .with_variable("xs", Type::List(Box::new(Type::Int)))
        .with_variable("b", Type::Bytes)
        .build();

    // Standard library: arithmetic, comparison, conversion, size, predicate.
    assert!(env.compile("1 + 2").is_ok());
    assert!(env.compile("1 < 2").is_ok());
    assert!(env.compile("int(\"3\")").is_ok());
    assert!(env.compile("size(s)").is_ok());
    assert!(env.compile("s.contains(\"x\")").is_ok());

    // Extensions: strings, math, lists, sets, encoders, regex, optional.
    assert!(env.compile("s.charAt(0)").is_ok(), "strings ext");
    assert!(env.compile("math.abs(-1)").is_ok(), "math ext");
    assert!(env.compile("xs.slice(0, 1)").is_ok(), "lists ext");
    assert!(env.compile("sets.contains(xs, xs)").is_ok(), "sets ext");
    assert!(env.compile("base64.encode(b)").is_ok(), "encoders ext");
    assert!(env.compile("regex.extract(s, \"a\")").is_ok(), "regex ext");
    assert!(env.compile("optional.of(1)").is_ok(), "optional ext");
}

// ---------------------------------------------------------------------------
// Standard-library subsetting (cel.StdLib LibrarySubset parity).
// ---------------------------------------------------------------------------

#[test]
fn include_subset_rejects_excluded_standard_function() {
    // Allow-list only `size` and addition. Subtraction is a standard function
    // outside the subset, so it must fail checking while the full env accepts
    // it — proving the subset, not the type checker, is what rejects it.
    let restricted = list_env().with_stdlib_subset(StdLibSubset::including(["size", "_+_"]));

    assert!(
        restricted.compile("size(xs) + 1").is_ok(),
        "included functions remain available"
    );
    assert_unavailable(&restricted, "n - 1", "_-_");

    // The full environment accepts the same subtraction expression.
    assert!(
        list_env().compile("n - 1").is_ok(),
        "full env still allows subtraction"
    );
}

#[test]
fn exclude_subset_rejects_only_named_standard_function() {
    // Deny-list `size`: everything else stays available.
    let restricted = list_env().with_stdlib_subset(StdLibSubset::excluding(["size"]));

    assert_unavailable(&restricted, "size(xs)", "size");
    assert!(
        restricted.compile("n + 1").is_ok(),
        "non-excluded functions remain available"
    );
}

#[test]
fn subset_does_not_reject_user_declared_functions() {
    // An allow-list subset that names no user function must not block a function
    // the embedder declared: subsetting governs the standard library only.
    use cel::{FunctionDecl, FunctionOverload};
    let env = Env::builder()
        .with_variable("n", Type::Int)
        .with_function(
            "triple",
            FunctionDecl::new(vec![
                FunctionOverload::new(vec![Type::Int], Type::Int).with_overload_id("triple_int")
            ]),
        )
        .with_stdlib_subset(StdLibSubset::including(["_+_"]))
        .build();

    assert!(
        env.compile("triple(n)").is_ok(),
        "declared functions are not gated by the stdlib subset"
    );
}

// ---------------------------------------------------------------------------
// Per-extension opt-in (ext.Strings()-style parity).
// ---------------------------------------------------------------------------

#[test]
fn extension_opt_in_rejects_group_that_was_not_enabled() {
    // Enable only the strings extension. A strings-ext call compiles; a math-ext
    // call is rejected because math was never opted in.
    let strings_only = Env::builder()
        .with_variable("s", Type::String)
        .with_extension(Extension::Strings)
        .build();

    assert!(
        strings_only.compile("s.charAt(0)").is_ok(),
        "enabled strings extension is available"
    );
    assert_unavailable(&strings_only, "math.abs(-1)", "math.abs");
}

#[test]
fn extension_opt_in_can_enable_multiple_groups() {
    let env = Env::builder()
        .with_variable("s", Type::String)
        .with_extension(Extension::Strings)
        .with_extension(Extension::Math)
        .build();

    assert!(env.compile("s.charAt(0)").is_ok(), "strings enabled");
    assert!(env.compile("math.abs(-1)").is_ok(), "math enabled");
    // A group still not opted in (lists) remains unavailable.
    let xs_env = env.with_variable("xs", Type::List(Box::new(Type::Int)));
    assert_unavailable(&xs_env, "xs.slice(0, 1)", "slice");
}

#[test]
fn stdlib_stays_available_under_extension_opt_in() {
    // Opting into a single extension must not disable the standard library:
    // extension opt-in and stdlib subsetting are orthogonal.
    let env = Env::builder()
        .with_variable("n", Type::Int)
        .with_extension(Extension::Strings)
        .build();
    assert!(
        env.compile("n + 1").is_ok(),
        "standard library remains available under extension opt-in"
    );
}

// ---------------------------------------------------------------------------
// Lazy variable resolution (interpreter.Activation parity).
// ---------------------------------------------------------------------------

/// A resolver that computes `x<N>` as `N * 2` on demand and reports a specific
/// name as unknown, so tests can observe both the value and unknown paths.
struct ComputingResolver;

impl VariableResolver for ComputingResolver {
    fn resolve(&self, name: &str) -> Option<ResolvedValue> {
        if name == "pending" {
            return Some(ResolvedValue::Unknown(UnknownSet::new(vec![7])));
        }
        name.strip_prefix('x')?
            .parse::<i64>()
            .ok()
            .map(|n| ResolvedValue::Value(Value::Int(n * 2)))
    }
}

#[test]
fn resolver_is_consulted_lazily_for_declared_variable() -> Result<(), Box<dyn std::error::Error>> {
    let env = Env::builder().with_variable("x21", Type::Int).build();
    let program = env.compile("x21 + 0")?;

    let activation = Activation::new().with_resolver(ComputingResolver);
    // 21 * 2 == 42, computed on demand by the resolver, not inserted eagerly.
    assert_eq!(program.eval(&activation)?, Value::Int(42));
    Ok(())
}

#[test]
fn eager_binding_shadows_resolver() -> Result<(), Box<dyn std::error::Error>> {
    let env = Env::builder().with_variable("x21", Type::Int).build();
    let program = env.compile("x21")?;

    // Eager bindings layer over the lazy base: the inserted value wins over the
    // resolver's computed 42.
    let mut activation = Activation::new().with_resolver(ComputingResolver);
    activation.insert("x21", Value::Int(100));
    assert_eq!(program.eval(&activation)?, Value::Int(100));
    Ok(())
}

#[test]
fn resolver_unknown_propagates() -> Result<(), Box<dyn std::error::Error>> {
    let env = Env::builder().with_variable("pending", Type::Int).build();
    let program = env.compile("pending + 1")?;

    let activation = Activation::new().with_resolver(ComputingResolver);
    match program.eval_result(&activation) {
        cel::EvalResult::Unknown(unknown) => {
            assert!(
                unknown.expr_ids().contains(&7),
                "resolver-provided unknown should propagate its expr id"
            );
        }
        other => panic!("expected an unknown result, got {other:?}"),
    }
    Ok(())
}

#[test]
fn resolver_none_falls_through_to_undeclared_reference() -> Result<(), Box<dyn std::error::Error>> {
    // A name the resolver does not provide (returns None) must surface the same
    // undeclared-reference evaluation error as any unbound variable, not a
    // silent success.
    let env = Env::builder().with_variable("missing", Type::Int).build();
    let program = env.compile("missing")?;

    let activation = Activation::new().with_resolver(ComputingResolver);
    match program.eval_result(&activation) {
        cel::EvalResult::Error(error) => {
            assert!(
                error
                    .to_string()
                    .contains("undeclared reference to 'missing'"),
                "unresolved name should error, got: {error}"
            );
        }
        other => panic!("expected an evaluation error, got {other:?}"),
    }
    Ok(())
}

#[test]
fn resolver_backed_activation_is_send_and_sync() {
    fn assert_send_sync<T: Send + Sync>() {}
    // Installing a resolver must not regress Activation's thread-safety contract.
    assert_send_sync::<Activation>();
    let _activation = Activation::new().with_resolver(ComputingResolver);
}
