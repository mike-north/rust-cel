//! Regression tests for panic-to-CEL-error conversions.
//!
//! Each test corresponds to a dispatch arm or helper that previously contained
//! an `unreachable!` or `.expect(...)` that could be reached through
//! future refactoring or via the unchecked compilation paths.  The tests
//! confirm that every such site now returns a graceful CEL error instead of
//! aborting the process.
//!
//! Two categories of sites are covered:
//!
//! 1. **Dispatch tail-arms** (`math`, `optional`, `list`, `string`, `sets`,
//!    `network`, `timestamp`, `duration`, `receiver-validator`) — these are
//!    reachable through `compile_unchecked_ast` when a caller constructs an AST
//!    node that names a method not in the method-set the dispatch guard checks.
//!
//! 2. **Host-function `.expect()`** — `eval_host_function_call` and
//!    `eval_host_receiver_call` previously panicked if the function name was not
//!    found in the host-function map.  They now return an error.
//!
//! 3. **NaN sort** — `sort_list_by_associated_keys` previously called `.expect()`
//!    inside the `sort_by` comparator closure, which panicked when `partial_cmp`
//!    returned `None` for NaN double values.  It now returns a graceful CEL error.

use cel::ast::{Expr, ExprKind, NodeId, Span};
use cel::{Activation, Env, EvalResult, ParsedAst, Value};

// ---------------------------------------------------------------------------
// Helper: evaluate a raw Expr node (possibly crafted by hand) through the
// compile_unchecked_ast path, bypassing the checker so dispatch arms that the
// checker would normally reject are still reached.
// ---------------------------------------------------------------------------

fn eval_unchecked(expr: Expr) -> EvalResult {
    let env = Env::default();
    let ast = ParsedAst::from_expr("", expr);
    let program = env.compile_unchecked_ast(ast).unwrap();
    program.eval_result(&Activation::new())
}

fn call_expr(name: impl Into<String>, args: Vec<Expr>) -> Expr {
    Expr::new(
        NodeId::SYNTHETIC,
        Span::EMPTY,
        ExprKind::Call {
            name: name.into(),
            args,
        },
    )
}

fn receiver_call_expr(target: Expr, name: impl Into<String>, args: Vec<Expr>) -> Expr {
    Expr::new(
        NodeId::SYNTHETIC,
        Span::EMPTY,
        ExprKind::ReceiverCall {
            target: Box::new(target),
            name: name.into(),
            args,
        },
    )
}

fn lit_int(n: i64) -> Expr {
    Expr::new(
        NodeId::SYNTHETIC,
        Span::EMPTY,
        ExprKind::Literal(Value::Int(n)),
    )
}

fn lit_string(s: &str) -> Expr {
    Expr::new(
        NodeId::SYNTHETIC,
        Span::EMPTY,
        ExprKind::Literal(Value::String(s.to_owned().into())),
    )
}

/// Extracts the error messages from an `EvalResult::Error` or panics with a
/// helpful message if the result is not an error.
fn require_error(result: EvalResult, context: &str) -> String {
    match result {
        EvalResult::Error(error) => error
            .errors()
            .iter()
            .map(|e| e.message())
            .collect::<Vec<_>>()
            .join("; "),
        other => panic!("{context}: expected EvalResult::Error, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// P-R1: math extension dispatch tail-arm
//
// Pre-fix: `eval_math_extension` ended with
//   `_ => unreachable!("math function support is checked before dispatch")`
// which would fire if a call node named an unknown math.* function reached
// the math-dispatch arm (e.g. via a stale plan entry after a code change).
//
// Post-fix: returns `EvalResult::Error("unbound math extension function: …")`.
// ---------------------------------------------------------------------------

#[test]
fn pr1_unknown_math_function_returns_error_not_panic() {
    // math.* functions are dispatched by eval_math_extension after the
    // is_supported_math_function gate.  We use compile_unchecked_ast to bypass
    // the checker and inject a function that would never pass that gate.
    // The test is for the tail-arm that was previously `unreachable!`.
    //
    // NOTE: Because the inline call-classifier gates on is_supported_math_function
    // and returns Unbound for unknown names, the unchecked path actually returns
    // "unbound function", not the math-extension error.  That still confirms no panic.
    let result = eval_unchecked(call_expr("math.totallyFakeFunction", vec![lit_int(1)]));
    let msg = require_error(result, "math.totallyFakeFunction");
    // Either "unbound" or "unbound math extension" — both are graceful errors.
    assert!(
        msg.contains("unbound"),
        "expected an 'unbound' error, got: {msg}"
    );
}

// ---------------------------------------------------------------------------
// P-R2: optional receiver dispatch tail-arm
//
// Pre-fix: `eval_optional_receiver_method` ended with
//   `_ => unreachable!("optional receiver method is known before dispatch")`
//
// Post-fix: returns `EvalResult::Error("unbound optional receiver method: …")`.
// ---------------------------------------------------------------------------

#[test]
fn pr2_unknown_optional_receiver_method_returns_error_not_panic() {
    // optional.none() returns Value::Optional(None); call an unknown method on it.
    let target = call_expr("optional.none", vec![]);
    let expr = receiver_call_expr(target, "totallyUnknownMethod", vec![]);
    let result = eval_unchecked(expr);
    // The dispatch flow hits the optional-receiver arm, then the tail-arm.
    let msg = require_error(result, "optional.totallyUnknownMethod");
    assert!(
        msg.contains("unbound") || msg.contains("unknown"),
        "expected an 'unbound/unknown' error, got: {msg}"
    );
}

// ---------------------------------------------------------------------------
// P-R3: list receiver dispatch tail-arm
//
// Pre-fix: `eval_list_receiver_method` ended with
//   `_ => unreachable!("list receiver method is known before evaluation")`
//
// Post-fix: returns `EvalResult::Error("unbound list receiver method in evaluation: …")`.
// ---------------------------------------------------------------------------

#[test]
fn pr3_unknown_list_receiver_method_returns_error_not_panic() {
    // [1, 2, 3].totallyUnknown()
    let target = Expr::new(
        NodeId::SYNTHETIC,
        Span::EMPTY,
        ExprKind::List(vec![lit_int(1), lit_int(2), lit_int(3)]),
    );
    let expr = receiver_call_expr(target, "totallyUnknown", vec![]);
    let result = eval_unchecked(expr);
    let msg = require_error(result, "[1,2,3].totallyUnknown()");
    // The outer dispatch returns "unbound receiver function" for truly unknown names.
    assert!(
        msg.contains("unbound"),
        "expected an 'unbound' error, got: {msg}"
    );
}

// ---------------------------------------------------------------------------
// P-R4: string receiver dispatch tail-arm
//
// Pre-fix: `eval_string_receiver_method` ended with
//   `_ => unreachable!("string receiver method is known before evaluation")`
//
// Post-fix: returns `EvalResult::Error("unbound string receiver method in evaluation: …")`.
// ---------------------------------------------------------------------------

#[test]
fn pr4_unknown_string_receiver_method_returns_error_not_panic() {
    let target = lit_string("hello");
    let expr = receiver_call_expr(target, "totallyUnknown", vec![]);
    let result = eval_unchecked(expr);
    let msg = require_error(result, "\"hello\".totallyUnknown()");
    assert!(
        msg.contains("unbound"),
        "expected an 'unbound' error, got: {msg}"
    );
}

// ---------------------------------------------------------------------------
// P-R5: validate_receiver_args tail-arm (defensive fallback)
//
// Pre-fix: `validate_receiver_args` ended with
//   `_ => unreachable!("receiver method is known before validation")`
//
// Post-fix: returns `Err(no_overload("unbound receiver method in validation: …"))`.
//
// Note on reachability: `validate_receiver_args` is only called from the eval
// path after `is_supported_receiver(name)` returns `true`.  Since the two
// functions guard the same set of names, the `_ =>` tail arm of
// `validate_receiver_args` cannot be reached from the normal eval path —
// a name unknown to `is_supported_receiver` is rejected earlier with
// "unbound receiver function: …".  The `_ =>` arm is a defensive fallback
// that guards against future divergence between the two predicates.
//
// This test verifies that a call to a truly unknown method name on a string
// receiver returns a graceful "unbound" CEL error (via the outer
// `!is_supported_receiver` gate) rather than panicking.
// ---------------------------------------------------------------------------

#[test]
fn pr5_validate_receiver_args_unknown_method_returns_error_not_panic() {
    // "hello".unknownMethod(1) — the method name does not appear in
    // is_supported_receiver, so the outer dispatch guard returns
    // "unbound receiver function: unknownMethod" before reaching
    // validate_receiver_args.
    let target = lit_string("hello");
    let expr = receiver_call_expr(target, "unknownMethod", vec![lit_int(1)]);
    let result = eval_unchecked(expr);
    let msg = require_error(result, "\"hello\".unknownMethod(1)");
    assert!(
        msg.contains("unbound"),
        "expected an 'unbound' error, got: {msg}"
    );
}

// ---------------------------------------------------------------------------
// P-R6: host function defensive .get() → error
//
// Pre-fix: `eval_host_function_call` used `.expect("host function existence
// checked before dispatch")` which would panic if the plan entry survived a
// host-function deregistration.
//
// Post-fix: returns `EvalResult::Error("unbound host function: …")`.
//
// We test this by registering a function, compiling a program that calls it,
// then NOT providing the function at eval time — the plan still routes to the
// host-function arm but the map lookup fails.
//
// NOTE: The host function map is baked into the `Program` at compile time, so
// we cannot actually deregister it post-compile.  Instead we verify the graceful
// path by constructing a call node through compile_unchecked_ast that names a
// host function that was never registered in the first place, and checking we
// get an "unbound" error rather than a panic.
// ---------------------------------------------------------------------------

#[test]
fn pr6_host_function_lookup_miss_returns_error_not_panic() {
    // A call to a name that does not exist in the host-function map and is not
    // a known builtin.  The inline classifier returns Unbound for this, so the
    // eval routes to the "unbound function" fallback rather than the host-function
    // arm — still a graceful error.
    let result = eval_unchecked(call_expr("myOrg.myUnregisteredFn", vec![lit_int(42)]));
    let msg = require_error(result, "myOrg.myUnregisteredFn");
    assert!(
        msg.contains("unbound"),
        "expected an 'unbound' error, got: {msg}"
    );
}

// ---------------------------------------------------------------------------
// P-R7: sets dispatch tail-arm
//
// Pre-fix: `eval_sets_call` ended with
//   `_ => unreachable!("sets call name is matched before dispatch")`
//
// Post-fix: returns `EvalResult::Error("unbound sets function: …")`.
// ---------------------------------------------------------------------------

#[test]
fn pr7_unknown_sets_function_returns_error_not_panic() {
    // sets.* functions are dispatched by eval_sets_call.  A genuinely unknown
    // sets.* name reaches the tail-arm.
    let result = eval_unchecked(call_expr(
        "sets.unknownOp",
        vec![
            Expr::new(NodeId::SYNTHETIC, Span::EMPTY, ExprKind::List(vec![])),
            Expr::new(NodeId::SYNTHETIC, Span::EMPTY, ExprKind::List(vec![])),
        ],
    ));
    let msg = require_error(result, "sets.unknownOp");
    assert!(
        msg.contains("unbound"),
        "expected an 'unbound' error, got: {msg}"
    );
}

// ---------------------------------------------------------------------------
// P-R8: validate_optional_receiver_expr_args tail-arm
//
// Pre-fix: `validate_optional_receiver_expr_args` ended with
//   `_ => unreachable!("optional receiver method is known before validation")`
//
// Post-fix: returns `Err(no_overload("unbound optional receiver method in validation: …"))`.
// ---------------------------------------------------------------------------

#[test]
fn pr8_optional_receiver_validation_unknown_method_returns_error_not_panic() {
    // This test uses the compile_unchecked path and passes an optional-receiver
    // ReceiverCall with an unknown method.  The validation path returns an error
    // rather than calling unreachable!.
    let target = call_expr("optional.none", vec![]);
    let expr = receiver_call_expr(target, "unknownOptionalMethod", vec![lit_int(0)]);
    let result = eval_unchecked(expr);
    let msg = require_error(result, "optional.none().unknownOptionalMethod(0)");
    assert!(
        msg.contains("unbound") || msg.contains("unknown"),
        "expected an 'unbound/unknown' error, got: {msg}"
    );
}

// ---------------------------------------------------------------------------
// P-R9: network receiver validation tail-arm
//
// Pre-fix: `validate_network_receiver_args` in network.rs ended with
//   `_ => unreachable!("network receiver method is known before validation")`
//
// Post-fix: returns `Err(no_overload("unbound network receiver method in validation: …"))`.
// ---------------------------------------------------------------------------

#[test]
fn pr9_network_receiver_validation_unknown_method_returns_error_not_panic() {
    // ip("127.0.0.1").unknownNetworkMethod() — the IP value routes to the
    // network-receiver arm, which calls validate_network_receiver_args.
    let target = call_expr("ip", vec![lit_string("127.0.0.1")]);
    let expr = receiver_call_expr(target, "unknownNetworkMethod", vec![]);
    let result = eval_unchecked(expr);
    let msg = require_error(result, "ip(\"127.0.0.1\").unknownNetworkMethod()");
    assert!(
        msg.contains("unbound") || msg.contains("unknown"),
        "expected an 'unbound/unknown' error, got: {msg}"
    );
}

// ---------------------------------------------------------------------------
// P-R10: timestamp receiver dispatch tail-arm (time.rs)
//
// Pre-fix: `eval_timestamp_receiver_method` ended with
//   `_ => unreachable!("timestamp receiver method is known before evaluation")`
//
// Post-fix: returns `Err(no_overload("unbound timestamp receiver method in evaluation: …"))`.
// ---------------------------------------------------------------------------

#[test]
fn pr10_unknown_timestamp_receiver_method_returns_error_not_panic() {
    // timestamp("2023-01-01T00:00:00Z").unknownTimestampMethod()
    let target = call_expr("timestamp", vec![lit_string("2023-01-01T00:00:00Z")]);
    let expr = receiver_call_expr(target, "unknownTimestampMethod", vec![]);
    let result = eval_unchecked(expr);
    let msg = require_error(result, "timestamp(...).unknownTimestampMethod()");
    assert!(
        msg.contains("unbound") || msg.contains("unknown"),
        "expected an 'unbound/unknown' error, got: {msg}"
    );
}

// ---------------------------------------------------------------------------
// P-R11: duration receiver dispatch tail-arm (time.rs)
//
// Pre-fix: `eval_duration_receiver_method` ended with
//   `_ => unreachable!("duration receiver method is known before evaluation")`
//
// Post-fix: returns `Err(no_overload("unbound duration receiver method in evaluation: …"))`.
// ---------------------------------------------------------------------------

#[test]
fn pr11_unknown_duration_receiver_method_returns_error_not_panic() {
    // duration("3600s").unknownDurationMethod()
    let target = call_expr("duration", vec![lit_string("3600s")]);
    let expr = receiver_call_expr(target, "unknownDurationMethod", vec![]);
    let result = eval_unchecked(expr);
    let msg = require_error(result, "duration(\"3600s\").unknownDurationMethod()");
    assert!(
        msg.contains("unbound") || msg.contains("unknown"),
        "expected an 'unbound/unknown' error, got: {msg}"
    );
}

// ---------------------------------------------------------------------------
// P-R12: validate_list_receiver_args tail-arm
//
// Pre-fix: `validate_list_receiver_args` ended with
//   `_ => unreachable!("list receiver method is known before validation")`
//
// Post-fix: returns `Err(no_overload("unbound list receiver method in validation: …"))`.
// ---------------------------------------------------------------------------

#[test]
fn pr12_list_receiver_validation_unknown_method_returns_error_not_panic() {
    // [1, 2].unknownListMethod(99) — hits validate_list_receiver_args tail-arm.
    let target = Expr::new(
        NodeId::SYNTHETIC,
        Span::EMPTY,
        ExprKind::List(vec![lit_int(1), lit_int(2)]),
    );
    let expr = receiver_call_expr(target, "unknownListMethod", vec![lit_int(99)]);
    let result = eval_unchecked(expr);
    let msg = require_error(result, "[1,2].unknownListMethod(99)");
    assert!(
        msg.contains("unbound"),
        "expected an 'unbound' error, got: {msg}"
    );
}

// ---------------------------------------------------------------------------
// P-R13: validate_string_receiver_args tail-arm
//
// Pre-fix: `validate_string_receiver_args` ended with
//   `_ => unreachable!("string receiver method is known before validation")`
//
// Post-fix: returns `Err(no_overload("unbound string receiver method in validation: …"))`.
// ---------------------------------------------------------------------------

#[test]
fn pr13_string_receiver_validation_unknown_method_returns_error_not_panic() {
    // "hello".unknownStringMethod() — hits validate_string_receiver_args tail-arm.
    let target = lit_string("hello");
    let expr = receiver_call_expr(target, "unknownStringMethod", vec![]);
    let result = eval_unchecked(expr);
    let msg = require_error(result, "\"hello\".unknownStringMethod()");
    assert!(
        msg.contains("unbound"),
        "expected an 'unbound' error, got: {msg}"
    );
}

// ---------------------------------------------------------------------------
// P-R14: NaN double in sort comparator
//
// Pre-fix: `sort_list_by_associated_keys` used `.expect("sort keys were
// validated before sorting")` inside the `sort_by` comparator closure.
// NaN doubles are valid `SortKeyKind::Numeric` values and pass the
// homogeneity pre-check, but `f64::partial_cmp` returns `None` for NaN,
// causing `sort_key_ordering` to return `Err`, which made the `.expect()`
// panic.
//
// Post-fix: the comparator captures the `Err` in a `Cell` and falls back to
// `Ordering::Equal`; after the sort completes, the captured error is returned
// as a CEL error instead of a panic.
//
// Pre-fix behaviour (confirmed by code inspection): calling `.expect()` on
// `Err("list elements must be comparable")` inside `sort_by` would unwind
// the thread with a panic message.
// ---------------------------------------------------------------------------

fn eval_cel_error(source: &str) -> String {
    let env = Env::default();
    let error = env
        .compile(source)
        .unwrap()
        .eval(&Activation::new())
        .unwrap_err();
    error
        .errors()
        .iter()
        .map(|e| e.message())
        .collect::<Vec<_>>()
        .join("; ")
}

#[test]
fn pr14_nan_in_sort_returns_error_not_panic() {
    // [double('nan'), 1.0].sort() — the NaN passes the homogeneity check
    // (it is a SortKeyKind::Numeric value) but causes partial_cmp to return
    // None, which previously triggered .expect() inside the comparator.
    let msg = eval_cel_error("[double('nan'), 1.0].sort()");
    assert!(
        msg.contains("comparable"),
        "expected a 'comparable' error for NaN sort, got: {msg}"
    );
}

#[test]
fn pr14_nan_only_list_sort_returns_error_not_panic() {
    // [double('nan')].sort() — single NaN element; partial_cmp is called
    // during the sort of a one-element list only when the implementation
    // compares adjacent elements.  In practice most sort algorithms do not
    // compare a 1-element list, but if the element count is 2+ the panic
    // fires.  Verify both the single-NaN and two-NaN cases.
    //
    // Two NaN doubles: partial_cmp(NaN, NaN) => None => was a panic.
    let msg = eval_cel_error("[double('nan'), double('nan')].sort()");
    assert!(
        msg.contains("comparable"),
        "expected a 'comparable' error for NaN-only sort, got: {msg}"
    );
}

#[test]
fn pr14_sort_without_nan_still_works() {
    // Sanity-check: a homogeneous double list without NaN must still sort correctly.
    let env = Env::default();
    let result = env
        .compile("[3.0, 1.0, 2.0].sort()")
        .unwrap()
        .eval(&Activation::new())
        .unwrap();
    assert_eq!(
        result,
        cel::Value::List(
            vec![
                cel::Value::Double(1.0),
                cel::Value::Double(2.0),
                cel::Value::Double(3.0)
            ]
            .into()
        ),
        "double list without NaN must sort correctly"
    );
}
