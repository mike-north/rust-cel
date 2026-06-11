//! Regression tests for the conformance-service DoS hardening.
//!
//! These cover the two findings that live in the conformance crate:
//!   * S3 — `expr_from_proto` recursion depth limit (untrusted protobuf AST).
//!   * S5 — the persistent stdio server binaries apply a bounded
//!     `EvalOptions::hardened()` preset instead of the unbounded library default.
//!
//! The pre-fix behavior for S3 was a native-stack overflow (process abort) when
//! converting a deeply nested protobuf `Expr`; post-fix the service returns a
//! graceful error issue.
//!
//! @see https://github.com/google/cel-spec/blob/master/proto/cel/expr/syntax.proto

use cel_conformance::pb;
use cel_conformance::NativeConformanceService;
use protobuf::MessageField;

/// Builds a `depth`-deep protobuf select chain `root.f.f.…` over an identifier
/// leaf. The chain never passes through the wire decoder (which has its own
/// recursion limit), so it isolates the conversion-time depth guard. `depth` is
/// kept small enough that building, converting, and dropping the message does
/// not itself overflow the native stack.
fn deep_proto_select(depth: usize) -> pb::syntax::Expr {
    let mut expr = pb::syntax::Expr::new();
    expr.id = 1;
    let mut ident = pb::syntax::expr::Ident::new();
    ident.name = "root".to_owned();
    expr.set_ident_expr(ident);

    for level in 0..depth {
        let mut select = pb::syntax::expr::Select::new();
        select.operand = MessageField::some(expr);
        select.field = "f".to_owned();

        let mut outer = pb::syntax::Expr::new();
        outer.id = (level + 2) as i64;
        outer.set_select_expr(select);
        expr = outer;
    }
    expr
}

/// Returns the message of the first issue in a check response, asserting the
/// response carries at least one issue.
fn check_issue_message(response: &pb::conformance_service::CheckResponse) -> String {
    let issues = response
        .issues
        .as_ref()
        .expect("response should carry issues");
    let status = issues.errors.first().expect("issues should be non-empty");
    status.message.clone()
}

// ---------------------------------------------------------------------------
// S3 — Proto-AST conversion recursion depth limit.
// ---------------------------------------------------------------------------

#[test]
fn s3_deeply_nested_proto_ast_errors_instead_of_stack_overflow() {
    // 220 levels exceeds the conversion limit (200) but is shallow enough to
    // build, convert, and drop without overflowing the native stack. Pre-fix
    // `expr_from_proto` recursed unbounded and aborted the process.
    let service = NativeConformanceService::new();
    let mut request = pb::conformance_service::CheckRequest::new();
    let mut parsed = pb::syntax::ParsedExpr::new();
    parsed.expr = MessageField::some(deep_proto_select(220));
    request.parsed_expr = MessageField::some(parsed);

    let response = service.check(request);
    let message = check_issue_message(&response);
    assert!(
        message.contains("nesting exceeds limit"),
        "expected a proto-AST nesting-limit issue, got: {message}"
    );
}

#[test]
fn s3_boundary_shallow_proto_ast_converts_successfully() {
    // A select chain well within the conversion limit must not be rejected by
    // the depth guard. With no type environment the unknown `root` identifier
    // produces a *checker* issue, but never the nesting-limit issue.
    let service = NativeConformanceService::new();
    let mut request = pb::conformance_service::CheckRequest::new();
    let mut parsed = pb::syntax::ParsedExpr::new();
    parsed.expr = MessageField::some(deep_proto_select(8));
    request.parsed_expr = MessageField::some(parsed);

    let response = service.check(request);
    if let Some(issues) = response.issues.as_ref() {
        for status in &issues.errors {
            assert!(
                !status.message.contains("nesting exceeds limit"),
                "shallow proto AST must not trip the nesting limit: {}",
                status.message
            );
        }
    }
}

// ---------------------------------------------------------------------------
// S5 — Server binaries apply a bounded preset.
//
// The binaries are not directly unit-testable, but the service exposes the
// configured options. This guards against a regression that reverts the
// binaries (or the `with_eval_options` plumbing) back to the unbounded default.
// ---------------------------------------------------------------------------

#[test]
fn s5_service_can_install_hardened_eval_options() {
    let service = NativeConformanceService::new().with_eval_options(cel::EvalOptions::hardened());
    let options = service.eval_options();
    assert!(
        options.max_evaluation_steps().is_some(),
        "hardened service must bound evaluation steps"
    );
    assert!(
        options.max_evaluation_cost().is_some(),
        "hardened service must bound evaluation cost"
    );
    assert!(
        options.max_comprehension_iterations().is_some(),
        "hardened service must bound comprehension iterations"
    );
}
