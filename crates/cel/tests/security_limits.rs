//! Regression tests for the P0 denial-of-service hardening.
//!
//! Each `test` here corresponds to a confirmed (reproduced) DoS vector. The
//! comments name the finding (S1–S6). The pre-fix behavior for the
//! stack-overflow cases was a process abort (`SIGABRT`/`SIGSEGV`) rather than a
//! recoverable error; for the format-precision case it was a `panic!` inside
//! `format!`. Every test asserts that the post-fix behavior is a graceful CEL
//! error and includes a boundary case proving inputs *below* the limit still
//! evaluate correctly.
//!
//! @see https://github.com/google/cel-go (default `MaxRecursionDepth` = 32)
//! @see https://github.com/google/cel-spec/blob/master/doc/langdef.md

use cel::ast::{Expr, ExprKind, UnaryOp};
use cel::{
    Activation, Env, EnvBuilder, EvalOptions, ParsedAst, Value, DEFAULT_MAX_EVALUATION_DEPTH,
    MAX_CHECKER_AST_DEPTH,
};

/// Evaluates `source` against `env`, returning the success value.
fn eval(env: &Env, source: &str) -> Value {
    env.compile(source)
        .expect("compiles")
        .eval(&Activation::new())
        .expect("evaluates")
}

/// Parses `source` and returns the parse-error message, asserting parsing failed.
fn parse_error(env: &Env, source: &str) -> String {
    let error = env.parse(source).expect_err("parse should fail");
    error.errors()[0].message().to_owned()
}

// ---------------------------------------------------------------------------
// S1 — Parser recursion depth limit.
//
// Pre-fix: the recursive-descent parser had no depth bound, so inputs like
// `((((…))))`, `[[[[…]]]]`, `----…1`, and `!!!…true` overflowed the native
// stack and aborted the process at ~250–500 levels.
// ---------------------------------------------------------------------------

#[test]
fn s1_deeply_nested_parens_error_instead_of_stack_overflow() {
    let env = Env::default();
    // 10_000 nesting levels is far past the default limit of 32 and well past
    // the ~250-level depth that previously aborted the process.
    let source = format!("{}1{}", "(".repeat(10_000), ")".repeat(10_000));
    let message = parse_error(&env, &source);
    assert!(
        message.contains("recursion limit exceeded"),
        "expected a recursion-limit parse error, got: {message}"
    );
}

#[test]
fn s1_deeply_nested_lists_error_instead_of_stack_overflow() {
    let env = Env::default();
    let source = format!("{}1{}", "[".repeat(10_000), "]".repeat(10_000));
    let message = parse_error(&env, &source);
    assert!(
        message.contains("recursion limit exceeded"),
        "expected a recursion-limit parse error, got: {message}"
    );
}

#[test]
fn s1_deeply_nested_negation_errors_instead_of_stack_overflow() {
    let env = Env::default();
    // Prefix `-` chains recurse through `parse_unary` without re-entering
    // `parse_expr`, so they need their own depth charge.
    let source = format!("{}1", "-".repeat(10_000));
    let message = parse_error(&env, &source);
    assert!(
        message.contains("recursion limit exceeded"),
        "expected a recursion-limit parse error, got: {message}"
    );
}

#[test]
fn s1_deeply_nested_logical_not_errors_instead_of_stack_overflow() {
    let env = Env::default();
    let source = format!("{}true", "!".repeat(10_000));
    let message = parse_error(&env, &source);
    assert!(
        message.contains("recursion limit exceeded"),
        "expected a recursion-limit parse error, got: {message}"
    );
}

#[test]
fn s1_boundary_thirty_two_nested_parens_still_parses() {
    // cel-spec's `parse/nest/parens` "must support" case nests 32 parentheses.
    // The default limit of 32 must accept it (matching cel-go).
    let env = Env::default();
    let source = format!("{}7{}", "(".repeat(32), ")".repeat(32));
    assert_eq!(eval(&env, &source), Value::Int(7));
}

#[test]
fn s1_boundary_thirty_two_unary_operators_still_parse() {
    // cel-spec's `repeat/not` and `repeat/unary_neg` cases use 32 operators.
    let env = Env::default();
    assert_eq!(
        eval(&env, &format!("{}true", "!".repeat(32))),
        Value::Bool(true)
    );
    assert_eq!(eval(&env, &format!("{}19", "-".repeat(32))), Value::Int(19));
}

#[test]
fn s1_parse_recursion_depth_is_configurable() {
    // A custom (higher) limit accepts expressions the default would reject,
    // proving the limit is configurable while always remaining finite.
    let deep = format!("{}1{}", "(".repeat(64), ")".repeat(64));

    let default_env = Env::default();
    assert!(
        default_env.parse(&deep).is_err(),
        "64-deep nesting should exceed the default limit of 32"
    );

    let permissive = EnvBuilder::new()
        .with_max_parse_recursion_depth(128)
        .build();
    assert_eq!(eval(&permissive, &deep), Value::Int(1));
}

#[test]
fn s1_lower_parse_recursion_depth_rejects_sooner() {
    // Lowering the limit rejects expressions the default would accept.
    let strict = EnvBuilder::new().with_max_parse_recursion_depth(4).build();
    let message = parse_error(&strict, "(((((1)))))");
    assert!(
        message.contains("recursion limit exceeded"),
        "expected a recursion-limit parse error, got: {message}"
    );
    // But a shallow expression within the limit still parses.
    assert_eq!(eval(&strict, "((1))"), Value::Int(1));
}

// ---------------------------------------------------------------------------
// S2 — Evaluator recursion depth limit.
//
// Pre-fix: `eval_outcome` recursed per AST node with no depth guard. A deep AST
// — whether a left-associative chain `1+1+1+…` (which parses iteratively into a
// deep left-nested tree) or a tree that bypasses the parser entirely via the
// programmatic AST / protobuf path — overflowed the process. The optional
// step/cost budgets are default-off and checked after the frame is pushed, so
// they cannot prevent the overflow.
//
// Note: the parser (S1) now also bounds left-nested operator chains, so such
// chains are rejected at parse time (`s2_long_add_chain_rejected_at_parse`
// below). The evaluator cap remains independently necessary for ASTs that never
// pass through the parser, which these tests build directly with `cel::ast`.
// ---------------------------------------------------------------------------

/// Builds a `depth`-deep unary negation tree over an integer literal:
/// `Neg(Neg(… Neg(Int(0)) …))`. The tree never passes through the parser, so it
/// isolates the *evaluator* depth cap. `depth` is kept small enough that
/// constructing, type-checking, evaluating, and dropping the tree never itself
/// overflows the native stack.
fn deep_neg_program(env: &Env, depth: usize) -> cel::Program {
    let mut expr = Expr::synthetic(ExprKind::Literal(Value::Int(0)));
    for _ in 0..depth {
        expr = Expr::synthetic(ExprKind::Unary {
            op: UnaryOp::Neg,
            expr: Box::new(expr),
        });
    }
    // Use the unchecked compile path so the deep tree becomes a Program without
    // routing back through the source parser. `depth` stays below
    // MAX_CHECKER_AST_DEPTH so the unchecked depth guard does not reject it.
    env.compile_unchecked_ast(ParsedAst::from_expr("<deep>", expr))
        .expect("depth is below the unchecked compile depth guard")
}

#[test]
fn s2_long_add_chain_rejected_at_parse() {
    // A 10_000-term `1 + 1 + … + 1` chain parses iteratively into a 10_000-deep
    // left-nested tree. Pre-fix this overflowed the stack during macro
    // expansion / checking / evaluation / drop. The parser now bounds chain
    // depth, so it is rejected gracefully before any deep tree is built.
    let env = Env::default();
    let chain = std::iter::repeat("1")
        .take(10_000)
        .collect::<Vec<_>>()
        .join(" + ");
    let error = env
        .parse(&chain)
        .expect_err("deep chain should be rejected");
    assert!(
        error.errors()[0]
            .message()
            .contains("recursion limit exceeded"),
        "expected a recursion-limit parse error, got: {}",
        error.errors()[0].message()
    );
}

#[test]
fn s2_deep_ast_errors_instead_of_stack_overflow() {
    // A 200-deep AST built directly (bypassing the parser) exceeds the default
    // eval depth of 128. Pre-fix the evaluator recursed unbounded and aborted;
    // post-fix it returns a recoverable CEL error. 200 stays safely below the
    // native-stack overflow point so the test exercises the cap, not the stack.
    let env = Env::default();
    let program = deep_neg_program(&env, 200);
    let error = program
        .eval(&Activation::new())
        .expect_err("deep AST should hit the eval depth limit");
    assert!(
        error.errors()[0]
            .message()
            .contains("recursion limit exceeded"),
        "expected an evaluation recursion-limit error, got: {}",
        error.errors()[0].message()
    );
}

#[test]
fn s2_eval_depth_limit_is_on_by_default_even_with_unbounded_options() {
    // `EvalOptions::default()` leaves steps/cost/iterations unbounded, but the
    // depth cap is always on. The deep AST must still error under default
    // options, proving the depth cap is not gated behind the optional budgets.
    let env = Env::default();
    let program = deep_neg_program(&env, 200);
    let error = program
        .eval_with_options(&Activation::new(), EvalOptions::default())
        .expect_err("default options still enforce the depth cap");
    assert!(error.errors()[0]
        .message()
        .contains("recursion limit exceeded"));
}

#[test]
fn s2_boundary_ast_within_eval_depth_evaluates_correctly() {
    // An AST comfortably within the default depth limit evaluates correctly.
    // A 64-deep negation tree nests well under the default eval depth (128),
    // while the conformance corpus's deepest case is only 33.
    let env = Env::default();
    let depth = DEFAULT_MAX_EVALUATION_DEPTH / 2;
    let program = deep_neg_program(&env, depth);
    // Any number of integer negations of 0 is still 0.
    assert_eq!(
        program.eval(&Activation::new()).expect("evaluates"),
        Value::Int(0)
    );
}

#[test]
fn s2_eval_depth_is_configurable() {
    // A 160-deep AST exceeds the default 128 but is admitted under a raised
    // (200) cap. The raised value stays safely below the native-stack overflow
    // point so the test exercises the cap, not the real stack.
    let env = Env::default();
    let program = deep_neg_program(&env, 160);

    assert!(
        program
            .eval_with_options(&Activation::new(), EvalOptions::default())
            .is_err(),
        "160-deep AST should exceed the default depth of {DEFAULT_MAX_EVALUATION_DEPTH}"
    );

    let raised = EvalOptions::default().with_max_evaluation_depth(200);
    assert_eq!(
        program
            .eval_with_options(&Activation::new(), raised)
            .expect("evaluates under the raised depth"),
        Value::Int(0)
    );
}

// ---------------------------------------------------------------------------
// S4 — string.format precision DoS / panic.
//
// Pre-fix: `'%.50000000f'.format([1.5])` PANICKED inside `format!` with
// "Formatting argument out of range", and `'%.10000000f'.format([1])`
// allocated tens of MB via `"0".repeat(precision)`.
// ---------------------------------------------------------------------------

#[test]
fn s4_huge_double_precision_errors_instead_of_panicking() {
    // Previously panicked: `format!("{value:.precision$}")` with an out-of-range
    // precision aborts the process.
    let env = Env::default();
    let program = env
        .compile("'%.50000000f'.format([1.5])")
        .expect("compiles");
    let error = program
        .eval(&Activation::new())
        .expect_err("oversized precision should error");
    assert!(
        error.errors()[0].message().contains("precision"),
        "expected a precision-limit error, got: {}",
        error.errors()[0].message()
    );
}

#[test]
fn s4_huge_integer_precision_errors_instead_of_allocating() {
    // Previously allocated `"0".repeat(precision)` (tens of MB) for an int.
    let env = Env::default();
    let program = env.compile("'%.10000000f'.format([1])").expect("compiles");
    let error = program
        .eval(&Activation::new())
        .expect_err("oversized precision should error");
    assert!(
        error.errors()[0].message().contains("precision"),
        "expected a precision-limit error, got: {}",
        error.errors()[0].message()
    );
}

#[test]
fn s4_boundary_small_precision_still_formats() {
    // A normal precision well within the cap formats correctly.
    let env = Env::default();
    assert_eq!(
        eval(&env, "'%.2f'.format([3.14159])"),
        Value::String("3.14".to_owned().into())
    );
    // A precision exactly at the cap (1024) is still accepted: it produces a
    // long but bounded string rather than an error.
    let result = eval(&env, "'%.1024f'.format([1.5])");
    match result {
        Value::String(text) => {
            assert!(text.starts_with("1.5"));
            // "1.5" + 1022 trailing zeros = 1026 chars.
            assert_eq!(text.len(), 1026);
        }
        other => panic!("expected a string, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// S6 — Regex compilation size limits.
//
// Pre-fix: `matches()` and the `regex.*` extensions compiled untrusted patterns
// with `Regex::new`, with no compiled-size bound. Pathological patterns could
// drive large allocations during compilation. Post-fix the patterns are
// compiled with an explicit `size_limit`, so an over-large compiled program
// fails fast with a CEL error.
// ---------------------------------------------------------------------------

#[test]
fn s6_oversized_regex_program_errors_gracefully() {
    let env = Env::default();
    // Nested bounded repetitions: the pattern is syntactically valid and parses
    // cleanly, but the counted repetitions multiply out (100^3 = 1_000_000
    // copies of `a`) to a compiled program far larger than the 10 MiB size
    // limit. The failure therefore exercises the *size-limit* path
    // ("Compiled regex exceeds size limit ..."), not a syntax/parse rejection —
    // confirming the bound on compiled regex memory rather than merely
    // re-testing the regex crate's parser.
    let program = env
        .compile(r#"'aaaa'.matches('((a{100}){100}){100}')"#)
        .expect("compiles");
    let error = program
        .eval(&Activation::new())
        .expect_err("oversized regex should error");
    let message = error.errors()[0].message();
    assert!(
        message.contains("invalid regex for matches()"),
        "expected a matches() regex error, got: {message}"
    );
    // Assert the specific failure path: the compiled-size cap, not a parse error.
    assert!(
        message.contains("exceeds size limit"),
        "expected the compiled-size-limit error path, got: {message}"
    );
}

#[test]
fn s6_boundary_ordinary_regex_still_matches() {
    // An ordinary pattern compiles within the size limit and matches correctly.
    let env = Env::default();
    assert_eq!(
        eval(&env, r#"'hello world'.matches('w.*d')"#),
        Value::Bool(true)
    );
    assert_eq!(eval(&env, r#"'hello'.matches('^z')"#), Value::Bool(false));
}

// ---------------------------------------------------------------------------
// S5 — Hardened preset.
//
// `EvalOptions::hardened()` sets finite step/cost/iteration budgets in addition
// to the always-on depth cap, for hosts evaluating untrusted input.
// ---------------------------------------------------------------------------

#[test]
fn s5_hardened_preset_has_finite_resource_budgets() {
    let hardened = EvalOptions::hardened();
    assert!(
        hardened.max_evaluation_steps().is_some(),
        "hardened preset must bound evaluation steps"
    );
    assert!(
        hardened.max_evaluation_cost().is_some(),
        "hardened preset must bound evaluation cost"
    );
    assert!(
        hardened.max_comprehension_iterations().is_some(),
        "hardened preset must bound comprehension iterations"
    );
    // The depth cap is finite in every configuration, including the default.
    assert_eq!(
        EvalOptions::default().max_evaluation_depth(),
        DEFAULT_MAX_EVALUATION_DEPTH
    );
}

#[test]
fn s5_default_preset_leaves_optional_budgets_unbounded() {
    // The library default must remain unbounded for steps/cost/iterations so
    // existing embedders are unaffected; only the depth cap is always on.
    let default = EvalOptions::default();
    assert!(default.max_evaluation_steps().is_none());
    assert!(default.max_evaluation_cost().is_none());
    assert!(default.max_comprehension_iterations().is_none());
    assert_eq!(default.max_evaluation_depth(), DEFAULT_MAX_EVALUATION_DEPTH);
}

#[test]
fn s5_hardened_preset_evaluates_ordinary_expressions() {
    // The generous hardened budgets do not interfere with normal expressions.
    let env = Env::default();
    let program = env.compile("1 + 2 * 3").expect("compiles");
    assert_eq!(
        program
            .eval_with_options(&Activation::new(), EvalOptions::hardened())
            .expect("evaluates under hardened options"),
        Value::Int(7)
    );
}

// ---------------------------------------------------------------------------
// S3a — Checker recursion depth limit.
//
// Pre-fix: `infer_type` recurses per AST node with no depth bound, so an AST
// supplied programmatically (bypassing the parser's own 32-level cap) can
// overflow the native stack during the checker walk. The `Env::compile_ast`
// path (which runs `check`) now returns a recoverable `CelErrorKind::Check`
// error for ASTs deeper than `MAX_CHECKER_AST_DEPTH` (200), and the depth walk
// runs FIRST — before the other recursive AST rewrites and validations in
// `check` (import/JSON-field resolution, message-literal and declared-function
// validation, `infer_type`) — so a deeply nested AST cannot overflow inside
// those earlier walks. `compile_unchecked_ast` runs the same up-front depth
// guard before its own unbounded import/JSON-field rewrites and likewise
// returns a graceful error.
// ---------------------------------------------------------------------------

/// Builds a `depth`-deep unary negation tree over an integer literal without
/// going through the source parser, so the depth is not constrained by the
/// parser's own cap.
fn deep_neg_ast(depth: u32) -> Expr {
    let mut expr = Expr::synthetic(ExprKind::Literal(Value::Int(0)));
    for _ in 0..depth {
        expr = Expr::synthetic(ExprKind::Unary {
            op: UnaryOp::Neg,
            expr: Box::new(expr),
        });
    }
    expr
}

#[test]
fn s3a_deep_ast_check_errors_instead_of_stack_overflow() {
    // An AST deeper than the checker limit (200) must return a graceful
    // `CelErrorKind::Check` error from `compile_ast`, not crash.
    //
    // We use 100_000 levels — far past not only the 200-node checker limit but
    // also past what the *other* recursive walks in `check`
    // (`resolve_type_imports`, `resolve_json_field_names`,
    // `validate_message_literal_fields`, `validate_declared_function_calls`,
    // `infer_type`) could survive. Those walks run unbounded, so if the depth
    // guard ran AFTER any of them (as it did pre-fix) this AST would overflow
    // the native stack before reaching the guard. Asserting a graceful error at
    // this depth proves the guard runs FIRST. The depth walk itself short-
    // circuits at the limit (~201 frames) and the iterative `Drop` (S3b) tears
    // the tree down on the heap, so the test never itself overflows.
    let env = Env::default();
    let expr = deep_neg_ast(100_000);
    let error = env
        .compile_ast(ParsedAst::from_expr("<deep>", expr))
        .expect_err("100_000-deep AST should exceed the checker depth limit");
    assert!(
        error.errors()[0]
            .message()
            .contains("checker recursion limit exceeded"),
        "expected a checker recursion-limit error, got: {}",
        error.errors()[0].message()
    );
}

#[test]
fn s3a_deep_ast_unchecked_compile_errors_instead_of_stack_overflow() {
    // `compile_unchecked_ast` skips type-checking but still runs the recursive,
    // unbounded `resolve_type_imports` / `resolve_json_field_names` rewrites. A
    // deeply nested AST would overflow the native stack inside those rewrites if
    // no guard ran first. The up-front depth guard must reject it gracefully
    // with a `CelErrorKind::Check` error instead.
    //
    // As above, 100_000 is far past any unbounded recursive walk's tolerance, so
    // a graceful error here proves the guard runs before the rewrites. The depth
    // walk short-circuits at the limit and the iterative `Drop` (S3b) reclaims
    // the tree, so the test never overflows.
    let env = Env::default();
    let expr = deep_neg_ast(100_000);
    let error = env
        .compile_unchecked_ast(ParsedAst::from_expr("<deep>", expr))
        .expect_err("100_000-deep AST should exceed the unchecked compile depth guard");
    assert!(
        error.errors()[0]
            .message()
            .contains("checker recursion limit exceeded"),
        "expected a checker recursion-limit error, got: {}",
        error.errors()[0].message()
    );
}

#[test]
fn s3a_boundary_ast_within_checker_depth_compiles_correctly() {
    // An AST comfortably below the checker limit must compile and evaluate.
    // The limit is MAX_CHECKER_AST_DEPTH = 200; we use half that (100), well
    // within the limit. The exact boundary is covered by
    // `s3a_checker_depth_limit_is_max_checker_ast_depth`.
    let env = Env::default();
    let depth = MAX_CHECKER_AST_DEPTH / 2;
    let expr = deep_neg_ast(depth);
    let program = env
        .compile_ast(ParsedAst::from_expr("<deep>", expr))
        .expect("AST within checker depth limit should compile");
    // Any number of integer negations of 0 is still 0.
    assert_eq!(
        program.eval(&Activation::new()).expect("evaluates"),
        Value::Int(0)
    );
}

#[test]
fn s3a_checker_depth_limit_is_max_checker_ast_depth() {
    // An AST one step over the limit errors; one step under it succeeds.
    // This verifies the exact boundary value.
    let env = Env::default();

    // MAX_CHECKER_AST_DEPTH + 1 levels should fail.
    let over_limit = deep_neg_ast(MAX_CHECKER_AST_DEPTH + 1);
    assert!(
        env.compile_ast(ParsedAst::from_expr("<over>", over_limit))
            .is_err(),
        "AST exceeding MAX_CHECKER_AST_DEPTH by 1 should fail"
    );

    // MAX_CHECKER_AST_DEPTH levels should succeed.
    let at_limit = deep_neg_ast(MAX_CHECKER_AST_DEPTH);
    assert!(
        env.compile_ast(ParsedAst::from_expr("<at>", at_limit))
            .is_ok(),
        "AST at exactly MAX_CHECKER_AST_DEPTH should compile"
    );
}

// ---------------------------------------------------------------------------
// S3b — Iterative `Drop` for `ast::Expr`.
//
// Pre-fix: the compiler-generated destructor recurses once per AST node.
// Dropping a 1 000 000-deep chain overflows the native stack even if the
// tree is never evaluated. Post-fix `impl Drop for Expr` drives destruction
// from the heap via a worklist, so the drop is O(n) heap operations rather
// than O(n) stack frames.
// ---------------------------------------------------------------------------

#[test]
fn s3b_million_deep_expr_drops_without_stack_overflow() {
    // Build a 1 000 000-deep unary-negation chain and immediately drop it.
    // Pre-fix: process abort (SIGABRT/SIGSEGV) from native stack overflow.
    // Post-fix: clean return — the iterative Drop walks the worklist on the heap.
    //
    // We do not route this through compile_ast because the checker's own depth
    // guard would reject it. We just build the Expr and let it go out of scope.
    let depth: u32 = 1_000_000;
    let expr = deep_neg_ast(depth);
    drop(expr); // This line is the whole test: it must return, not crash.
}

// ---------------------------------------------------------------------------
// S3c — string.format WIDTH finding.
//
// Investigation: the `eval_string_format` parser does NOT support width
// specifiers (`%<N>d`, `%0<N>d`, etc.). After `%` the implementation checks
// only for an optional `.` (precision) and then reads the verb character.
// A digit immediately after `%` is treated as the verb character itself;
// since a digit is not a recognised verb (`s`, `d`, `b`, `o`, `x`, `X`,
// `f`, `e`), it produces a "could not parse formatting clause: unrecognized
// formatting clause" error rather than allocating width-padded output.
//
// Consequence: there is no width-allocation DoS vector to cap. The tests
// below pin the current behavior so any future addition of width support is
// done deliberately and tested explicitly.
// ---------------------------------------------------------------------------

#[test]
fn s3c_format_width_digit_is_treated_as_unrecognized_verb() {
    // `%5d` — the `5` is consumed as the verb character, which is not a valid
    // CEL format verb. The implementation returns a parsing error, not a
    // width-padded decimal. This pins the "no width support" behavior.
    let env = Env::default();
    let program = env.compile("'%5d'.format([42])").expect("compiles");
    let error = program
        .eval(&Activation::new())
        .expect_err("unrecognized verb should produce a CEL error");
    assert!(
        error.errors()[0]
            .message()
            .contains("unrecognized formatting clause"),
        "expected an unrecognized-verb error, got: {}",
        error.errors()[0].message()
    );
}

#[test]
fn s3c_format_huge_width_digit_also_produces_unrecognized_verb_error() {
    // `%999999999d` — the `9` is the verb, not a width field. No GB allocation
    // occurs. This confirms the large-width DoS vector does not exist in the
    // current implementation.
    let env = Env::default();
    let program = env.compile("'%999999999d'.format([1])").expect("compiles");
    let error = program
        .eval(&Activation::new())
        .expect_err("leading digit should be treated as unrecognized verb");
    assert!(
        error.errors()[0]
            .message()
            .contains("unrecognized formatting clause"),
        "expected an unrecognized-verb error for `%9...9d`, got: {}",
        error.errors()[0].message()
    );
}

#[test]
fn s3c_format_precision_without_width_still_works() {
    // Verify that the precision specifier (`%.Nf`) continues to work correctly
    // in the absence of width support.
    let env = Env::default();
    assert_eq!(
        eval(&env, "'%.3f'.format([3.14159])"),
        Value::String("3.142".to_owned().into())
    );
}
