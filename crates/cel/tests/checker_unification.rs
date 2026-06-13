//! Type-parameter unification and instantiation in the static checker.
//!
//! These tests pin the checker's generic-overload behavior: a declared type
//! parameter binds to a concrete type on first contact, must AGREE on every
//! later occurrence within the same call, and substitutes through the result
//! type. They also pin CEL's gradual-typing escape hatch — `dyn` arguments
//! still unify with any binding so dynamic code is never over-rejected.
//!
//! Expectations are derived from CEL type-checking semantics as implemented by
//! cel-go, not from this crate's current output.
//!
//! @see https://github.com/google/cel-spec/blob/master/doc/langdef.md#gradual-type-checking
//! @see https://github.com/google/cel-go/blob/master/checker/types.go (isAssignable / substitute)

use cel::{Env, FunctionDecl, FunctionOverload, Type};

/// Builds a `Type::TypeParam` for a single-letter generic parameter name.
fn tp(name: &str) -> Type {
    Type::TypeParam(name.to_owned())
}

/// Builds an environment with one global declared function `name` carrying a
/// single overload `params -> result` and the given overload id.
fn env_with_global_fn(name: &str, params: Vec<Type>, result: Type) -> Env {
    let decl = FunctionDecl::new(vec![
        FunctionOverload::new(params, result).with_overload_id(name)
    ]);
    Env::builder().with_function(name, decl).build()
}

/// Returns the checker's inferred output type for `source` under `env`.
fn checked_type(env: &Env, source: &str) -> Type {
    env.check(env.parse(source).expect("parse"))
        .expect("check")
        .output_type()
        .clone()
}

/// Returns the check error message for `source`, panicking if the checker
/// accepts the expression.
fn check_error(env: &Env, source: &str) -> String {
    let err = env
        .check(env.parse(source).expect("parse"))
        .expect_err("expected a check error");
    err.to_string()
}

#[test]
fn identity_overload_returns_argument_type() {
    // fn identity(A) -> A. CEL binds A to the argument's type and substitutes
    // it into the result, so identity(42) checks as int — not dyn.
    let env = env_with_global_fn("identity", vec![tp("A")], tp("A"));

    assert_eq!(checked_type(&env, "identity(42)"), Type::Int);
    assert_eq!(checked_type(&env, "identity(42u)"), Type::Uint);
    assert_eq!(checked_type(&env, "identity('s')"), Type::String);
    assert_eq!(checked_type(&env, "identity(1.5)"), Type::Double);
    assert_eq!(checked_type(&env, "identity(true)"), Type::Bool);
}

#[test]
fn identity_overload_substitutes_through_aggregate_arguments() {
    // A binds to the full aggregate type, so identity([1,2,3]) -> list(int)
    // and identity({'k': 1}) -> map(string, int).
    let env = env_with_global_fn("identity", vec![tp("A")], tp("A"));

    assert_eq!(
        checked_type(&env, "identity([1, 2, 3])"),
        Type::List(Box::new(Type::Int))
    );
    assert_eq!(
        checked_type(&env, "identity({'k': 1})"),
        Type::Map(Box::new(Type::String), Box::new(Type::Int))
    );
}

#[test]
fn repeated_param_agrees_on_matching_concrete_types() {
    // fn pair(A, A) -> A. Two occurrences that bind A to the same concrete type
    // agree, and the result is that shared type.
    let env = env_with_global_fn("pair", vec![tp("A"), tp("A")], tp("A"));

    assert_eq!(checked_type(&env, "pair(1, 2)"), Type::Int);
    assert_eq!(checked_type(&env, "pair('a', 'b')"), Type::String);
}

#[test]
fn repeated_param_rejects_conflicting_concrete_types() {
    // fn pair(A, A) -> A applied to (int, string) binds A to two distinct
    // concrete types. cel-go reports no matching overload; the previous
    // finalize-to-dyn shortcut accepted it and returned dyn, masking the error.
    let env = env_with_global_fn("pair", vec![tp("A"), tp("A")], tp("A"));

    let message = check_error(&env, "pair(1, 'x')");
    assert!(
        message.contains("no matching overload") && message.contains("pair"),
        "expected a no-matching-overload error mentioning the function, got: {message}"
    );
    // The diagnostic should surface the offending concrete argument types.
    assert!(
        message.contains("int") && message.contains("string"),
        "expected the conflicting argument types in the message, got: {message}"
    );
}

#[test]
fn repeated_param_rejects_conflicting_numeric_domains() {
    // CEL keeps numeric domains distinct for type-parameter binding: int and
    // uint are different types, so binding A to both is a conflict even though
    // both are numeric. (Cross-numeric *comparison* is a separate, operator-only
    // allowance handled elsewhere.)
    let env = env_with_global_fn("pair", vec![tp("A"), tp("A")], tp("A"));

    let message = check_error(&env, "pair(1, 2u)");
    assert!(
        message.contains("no matching overload"),
        "int vs uint should conflict for type-parameter binding, got: {message}"
    );
}

#[test]
fn dyn_argument_keeps_repeated_param_permissive() {
    // Gradual typing: a dyn occurrence must never cause rejection. pair(int, dyn)
    // and pair(dyn, int) both type-check. The result collapses to dyn because the
    // parameter can no longer be proven monomorphic — sound, never over-rejecting.
    let env = {
        let decl = FunctionDecl::new(vec![
            FunctionOverload::new(vec![tp("A"), tp("A")], tp("A")).with_overload_id("pair")
        ]);
        Env::builder()
            .with_function("pair", decl)
            .with_variable("d", Type::Dyn)
            .build()
    };

    assert_eq!(checked_type(&env, "pair(1, d)"), Type::Dyn);
    assert_eq!(checked_type(&env, "pair(d, 1)"), Type::Dyn);
    // Two dyn arguments remain dyn.
    assert_eq!(checked_type(&env, "pair(d, d)"), Type::Dyn);
}

#[test]
fn list_element_param_propagates_to_result() {
    // fn first(list(A)) -> A. Binding A through the list element type lets the
    // checker prove first([1,2,3]) is int and first(['a']) is string.
    let env = env_with_global_fn("first", vec![Type::List(Box::new(tp("A")))], tp("A"));

    assert_eq!(checked_type(&env, "first([1, 2, 3])"), Type::Int);
    assert_eq!(checked_type(&env, "first(['a', 'b'])"), Type::String);
    assert_eq!(
        checked_type(&env, "first([[1], [2]])"),
        Type::List(Box::new(Type::Int))
    );
}

#[test]
fn list_element_param_rejects_non_list_argument() {
    // fn first(list(A)) -> A applied to a plain int does not match the declared
    // list shape, so the call is rejected.
    let env = env_with_global_fn("first", vec![Type::List(Box::new(tp("A")))], tp("A"));

    let message = check_error(&env, "first(1)");
    assert!(
        message.contains("no matching overload") && message.contains("first"),
        "expected first(int) to be rejected, got: {message}"
    );
}

#[test]
fn independent_params_bind_separately_into_map_result() {
    // fn zip(list(A), list(B)) -> map(A, B). A and B are independent parameters,
    // so the result reflects each list's element type.
    let env = {
        let decl = FunctionDecl::new(vec![FunctionOverload::new(
            vec![Type::List(Box::new(tp("A"))), Type::List(Box::new(tp("B")))],
            Type::Map(Box::new(tp("A")), Box::new(tp("B"))),
        )
        .with_overload_id("zip")]);
        Env::builder().with_function("zip", decl).build()
    };

    assert_eq!(
        checked_type(&env, "zip([1], ['a'])"),
        Type::Map(Box::new(Type::Int), Box::new(Type::String))
    );
    // Distinct A and B never conflict with each other, even when the two lists
    // hold the same element type.
    assert_eq!(
        checked_type(&env, "zip([1], [2])"),
        Type::Map(Box::new(Type::Int), Box::new(Type::Int))
    );
}

#[test]
fn nested_structured_param_detects_element_conflict() {
    // fn merge(list(A), list(A)) -> list(A). The shared A is bound through each
    // list's element type; list<int> then list<string> is a conflict caught by
    // recursive agreement, not silently widened to list<dyn>.
    let env = env_with_global_fn(
        "merge",
        vec![Type::List(Box::new(tp("A"))), Type::List(Box::new(tp("A")))],
        Type::List(Box::new(tp("A"))),
    );

    assert_eq!(
        checked_type(&env, "merge([1], [2])"),
        Type::List(Box::new(Type::Int))
    );

    let message = check_error(&env, "merge([1], ['a'])");
    assert!(
        message.contains("no matching overload"),
        "list<int> vs list<string> should conflict on the shared element param, got: {message}"
    );
}

#[test]
fn dyn_element_list_keeps_shared_param_permissive() {
    // A dyn list element must not conflict with a concrete binding: merge with a
    // list<int> and a list<dyn> type-checks. (`[]` infers an empty-list element
    // as a checker-internal type parameter, which is also gradual.)
    let env = {
        let decl = FunctionDecl::new(vec![FunctionOverload::new(
            vec![Type::List(Box::new(tp("A"))), Type::List(Box::new(tp("A")))],
            Type::List(Box::new(tp("A"))),
        )
        .with_overload_id("merge")]);
        Env::builder()
            .with_function("merge", decl)
            .with_variable("dl", Type::List(Box::new(Type::Dyn)))
            .build()
    };

    // list<int> meets list<dyn> -> list<dyn>: permissive, accepted.
    assert_eq!(
        checked_type(&env, "merge([1], dl)"),
        Type::List(Box::new(Type::Dyn))
    );
    // An empty-list literal contributes a checker-internal unresolved element
    // type, which must not conflict with the concrete int binding.
    assert_eq!(
        checked_type(&env, "merge([1], [])"),
        Type::List(Box::new(Type::Int))
    );
}

#[test]
fn first_occurrence_dyn_then_concrete_stays_permissive() {
    // When the first occurrence binds A to dyn, a later concrete occurrence must
    // still type-check (dyn is assignable in both directions). The result stays
    // dyn — sound and non-rejecting.
    let env = {
        let decl = FunctionDecl::new(vec![
            FunctionOverload::new(vec![tp("A"), tp("A")], tp("A")).with_overload_id("pair")
        ]);
        Env::builder()
            .with_function("pair", decl)
            .with_variable("d", Type::Dyn)
            .build()
    };

    assert_eq!(checked_type(&env, "pair(d, 'x')"), Type::Dyn);
}

#[test]
fn sibling_overload_unaffected_by_failed_param_binding() {
    // A function with two overloads — a generic pair(A, A) and a concrete
    // (int, string) overload — must still match the concrete overload when the
    // generic one fails to bind. This pins that a failed parameter binding in
    // one candidate does not poison the substitution map of another candidate.
    let decl = FunctionDecl::new(vec![
        FunctionOverload::new(vec![tp("A"), tp("A")], tp("A")).with_overload_id("pair_generic"),
        FunctionOverload::new(vec![Type::Int, Type::String], Type::Bool)
            .with_overload_id("pair_int_string"),
    ]);
    let env = Env::builder().with_function("combine", decl).build();

    // (int, string) fails the generic overload (conflict) but matches the
    // concrete overload, whose result type is bool.
    assert_eq!(checked_type(&env, "combine(1, 'x')"), Type::Bool);
    // (int, int) matches only the generic overload, yielding int.
    assert_eq!(checked_type(&env, "combine(1, 2)"), Type::Int);
}

#[test]
fn receiver_generic_overload_binds_through_target_and_arg() {
    // Receiver-style generic overload: fn (list(A)).pick(A) -> A. The receiver
    // (param 0) and the argument share A, so list<int>.pick(int) checks as int
    // while list<int>.pick(string) conflicts.
    let decl = FunctionDecl::new(vec![FunctionOverload::new(
        vec![Type::List(Box::new(tp("A"))), tp("A")],
        tp("A"),
    )
    .with_instance_function()
    .with_overload_id("list_pick")]);
    let env = Env::builder()
        .with_function("pick", decl)
        .with_variable("xs", Type::List(Box::new(Type::Int)))
        .build();

    assert_eq!(checked_type(&env, "xs.pick(7)"), Type::Int);

    let message = check_error(&env, "xs.pick('s')");
    assert!(
        message.contains("no matching overload") && message.contains("pick"),
        "list<int>.pick(string) should conflict on the shared param, got: {message}"
    );
}

#[test]
fn matching_overload_ids_reject_conflicting_param_binding() {
    // The same agreement rule governs `FunctionDecl::matching_overload_ids`,
    // which runtime dispatch and checked-metadata emission consume. A generic
    // pair(A, A) overload must report a matching id for (int, int) but none for
    // (int, string).
    let decl = FunctionDecl::new(vec![
        FunctionOverload::new(vec![tp("A"), tp("A")], tp("A")).with_overload_id("pair")
    ]);

    assert_eq!(
        decl.matching_overload_ids(&[Type::Int, Type::Int]),
        vec!["pair"],
        "matching concrete types should select the generic overload"
    );
    assert!(
        decl.matching_overload_ids(&[Type::Int, Type::String])
            .is_empty(),
        "conflicting concrete types must not match the generic overload"
    );
    // A dyn argument keeps the overload eligible (gradual typing).
    assert_eq!(
        decl.matching_overload_ids(&[Type::Int, Type::Dyn]),
        vec!["pair"],
        "a dyn argument must keep the generic overload eligible"
    );
}

#[test]
fn comprehension_map_propagates_element_type() {
    // [1, 2, 3].map(x, x) iterates over an int list and the transform returns the
    // element, so the result is list<int> — not list<dyn>. This exercises the
    // checker proving an element type through a comprehension scope.
    let env = Env::default();

    assert_eq!(
        checked_type(&env, "[1, 2, 3].map(x, x)"),
        Type::List(Box::new(Type::Int))
    );
    assert_eq!(
        checked_type(&env, "['a', 'b'].map(x, x)"),
        Type::List(Box::new(Type::String))
    );
    // A transform that changes the element type is reflected in the result.
    assert_eq!(
        checked_type(&env, "[1, 2, 3].map(x, x + 1 > 0)"),
        Type::List(Box::new(Type::Bool))
    );
}
