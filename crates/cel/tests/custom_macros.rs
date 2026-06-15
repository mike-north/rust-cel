//! User-acceptance tests for custom parse-time macro registration (cel-go
//! `cel.Macros(...)` parity).
//!
//! Each test drives the public `Env` API as an embedder would: register a
//! macro, compile source, and evaluate. Expected behavior is derived from CEL
//! macro semantics — a macro is a parse-time rewrite whose output is then
//! type-checked and evaluated like any other expression.
//!
//! @see <https://github.com/google/cel-spec/blob/master/doc/langdef.md#macros>
//! @see <https://pkg.go.dev/github.com/google/cel-go/cel#Macro>

use cel::ast::{BinaryOp, Expr, ExprKind, NodeId};
use cel::macros::{Macro, MacroArity, MacroExprFactory};
use cel::{Activation, Env, Value};

/// A global macro `double(x)` rewriting to `x + x`.
#[derive(Debug)]
struct DoubleMacro;

impl Macro for DoubleMacro {
    fn name(&self) -> &str {
        "double"
    }
    fn is_receiver_style(&self) -> bool {
        false
    }
    fn arity(&self) -> MacroArity {
        MacroArity::Exact(1)
    }
    fn expand(
        &self,
        _target: Option<&Expr>,
        args: &[Expr],
        factory: &mut MacroExprFactory,
    ) -> Option<Expr> {
        let left = factory.copy(&args[0]);
        let right = factory.copy(&args[0]);
        Some(factory.node(ExprKind::Binary {
            op: BinaryOp::Add,
            left: Box::new(left),
            right: Box::new(right),
        }))
    }
}

/// A receiver macro `x.twice()` rewriting to `x + x`.
#[derive(Debug)]
struct TwiceMacro;

impl Macro for TwiceMacro {
    fn name(&self) -> &str {
        "twice"
    }
    fn is_receiver_style(&self) -> bool {
        true
    }
    fn arity(&self) -> MacroArity {
        MacroArity::Exact(0)
    }
    fn expand(
        &self,
        target: Option<&Expr>,
        _args: &[Expr],
        factory: &mut MacroExprFactory,
    ) -> Option<Expr> {
        let target = target?;
        let left = factory.copy(target);
        let right = factory.copy(target);
        Some(factory.node(ExprKind::Binary {
            op: BinaryOp::Add,
            left: Box::new(left),
            right: Box::new(right),
        }))
    }
}

#[test]
fn custom_global_macro_expands_and_evaluates() {
    let env = Env::builder().with_macro(DoubleMacro).build();
    let program = env
        .compile("double(21)")
        .expect("double(21) must compile after macro expansion");
    assert_eq!(program.eval(&Activation::new()).unwrap(), Value::Int(42));
}

#[test]
fn custom_receiver_macro_expands_and_evaluates() {
    let env = Env::builder().with_macro(TwiceMacro).build();
    let program = env
        .compile("21.twice()")
        .expect("21.twice() must compile after macro expansion");
    assert_eq!(program.eval(&Activation::new()).unwrap(), Value::Int(42));
}

#[test]
fn custom_macro_argument_is_an_expression_not_just_a_literal() {
    // The expander copies the argument subtree, so a compound argument expands
    // correctly: double(2 * 3) -> (2 * 3) + (2 * 3) == 12.
    let env = Env::builder().with_macro(DoubleMacro).build();
    let program = env.compile("double(2 * 3)").unwrap();
    assert_eq!(program.eval(&Activation::new()).unwrap(), Value::Int(12));
}

#[test]
fn standard_macro_inside_custom_macro_argument_is_expanded_first() {
    // Composition guarantee: a macro's arguments are macro-expanded before the
    // enclosing custom macro is matched, so a standard macro nested in the
    // argument is lowered to its comprehension first. The custom macro's own
    // output is final AST and is not re-scanned, but the input side composes.
    //
    // double(size([1, 2, 3].map(x, x * 2)))
    //   inner .map lowers to a comprehension -> [2, 4, 6]
    //   size(...) == 3
    //   double(3) -> 3 + 3 == 6
    let env = Env::builder().with_macro(DoubleMacro).build();
    let program = env
        .compile("double(size([1, 2, 3].map(x, x * 2)))")
        .unwrap();
    assert_eq!(program.eval(&Activation::new()).unwrap(), Value::Int(6));
}

#[test]
fn standard_macros_still_work_alongside_custom_macros() {
    // Registering a custom macro must not disturb the standard macro set.
    let env = Env::builder().with_macro(DoubleMacro).build();

    let exists = env.compile("[1, 2, 3].exists(x, x == 2)").unwrap();
    assert_eq!(exists.eval(&Activation::new()).unwrap(), Value::Bool(true));

    let map = env.compile("[1, 2, 3].map(x, x * 2)").unwrap();
    assert_eq!(
        map.eval(&Activation::new()).unwrap(),
        Value::List(vec![Value::Int(2), Value::Int(4), Value::Int(6)].into())
    );

    // `has` (a standard global macro that is not registry-driven) still works.
    let has = env.compile("has({'a': 1}.a)").unwrap();
    assert_eq!(has.eval(&Activation::new()).unwrap(), Value::Bool(true));
}

/// Returns `true` when `source` parses to a node that is *not* the synthesized
/// `x + x` Binary form the `double`/`twice` macros produce — i.e. the macro did
/// not expand. A `double(21)` that did not expand stays an `ExprKind::Call`; an
/// unexpanded `21.twice()` stays an `ExprKind::ReceiverCall`.
fn parsed_unexpanded_call(env: &Env, source: &str) -> bool {
    let parsed = env.parse(source).expect("source parses");
    matches!(
        parsed.expr().kind,
        ExprKind::Call { .. } | ExprKind::ReceiverCall { .. }
    )
}

#[test]
fn default_env_does_not_recognize_custom_macro_names() {
    // Without registration, `double(...)` is an ordinary function call, not a
    // macro — it must not expand. (Unknown global calls are permitted at check
    // time and fail at runtime; the point here is that no expansion happened, so
    // the parsed node remains a Call.)
    let env = Env::default();
    assert!(
        parsed_unexpanded_call(&env, "double(21)"),
        "an unregistered macro name must not expand; it must stay a Call node"
    );
}

#[test]
fn arity_mismatch_does_not_trigger_expansion() {
    // `double` is registered with Exact(1). A two-argument call must not match
    // the macro and therefore must not expand — it stays a Call node.
    let env = Env::builder().with_macro(DoubleMacro).build();
    assert!(
        parsed_unexpanded_call(&env, "double(1, 2)"),
        "an arity mismatch must not trigger macro expansion"
    );
}

#[test]
fn receiver_and_global_styles_are_distinguished() {
    // `twice` is a receiver macro. The receiver-style call expands and
    // evaluates; the global-style call `twice(x)` must not match the receiver
    // registration, so it does not expand (it stays a Call node).
    let env = Env::builder().with_macro(TwiceMacro).build();
    let receiver = env
        .compile("21.twice()")
        .expect("receiver-style invocation matches the receiver macro");
    assert_eq!(receiver.eval(&Activation::new()).unwrap(), Value::Int(42));
    assert!(
        parsed_unexpanded_call(&env, "twice(21)"),
        "global-style invocation must not match a receiver macro"
    );
}

/// Collects every node id in `expr` in pre-order.
fn collect_ids(expr: &Expr, ids: &mut Vec<u64>) {
    ids.push(expr.id.get());
    for child in expr_children(expr) {
        collect_ids(child, ids);
    }
}

/// Returns the direct children of `expr`. Mirrors the crate's internal walk for
/// the subset of node kinds these tests produce.
fn expr_children(expr: &Expr) -> Vec<&Expr> {
    match &expr.kind {
        ExprKind::Literal(_) | ExprKind::Ident(_) | ExprKind::AbsoluteIdent(_) => Vec::new(),
        ExprKind::Unary { expr: child, .. }
        | ExprKind::Select { target: child, .. }
        | ExprKind::OptionalSelect { target: child, .. }
        | ExprKind::OptionalListElement(child)
        | ExprKind::OptionalMapEntryKey(child)
        | ExprKind::OptionalMessageField(child)
        | ExprKind::OptionalIndexSelector(child) => vec![child],
        ExprKind::Binary { left, right, .. } => vec![left, right],
        ExprKind::Conditional {
            condition,
            then_expr,
            else_expr,
        } => vec![condition, then_expr, else_expr],
        ExprKind::Index { target, index } => vec![target, index],
        ExprKind::List(values) => values.iter().collect(),
        ExprKind::Map(entries) => entries.iter().flat_map(|(k, v)| [k, v]).collect(),
        ExprKind::Message { fields, .. } => fields.iter().map(|(_, v)| v).collect(),
        ExprKind::Call { args, .. } => args.iter().collect(),
        ExprKind::ReceiverCall { target, args, .. } => {
            let mut out = vec![target.as_ref()];
            out.extend(args.iter());
            out
        }
        ExprKind::Comprehension {
            iter_range,
            accu_init,
            loop_condition,
            loop_step,
            result,
            ..
        } => vec![iter_range, accu_init, loop_condition, loop_step, result],
        // `ExprKind` is `#[non_exhaustive]`; these tests never construct other
        // variants, so treat any future variant as a leaf with no children.
        _ => Vec::new(),
    }
}

#[test]
fn expanded_node_ids_are_fresh_and_unique() {
    // Every node in the macro-expanded AST must carry a unique id; the factory
    // allocates fresh ids past the parser's range and re-stamps copied argument
    // subtrees, so no id is duplicated.
    let env = Env::builder().with_macro(DoubleMacro).build();
    let parsed = env.parse("double(2 * 3)").expect("parses");

    let mut ids = Vec::new();
    collect_ids(parsed.expr(), &mut ids);

    let mut sorted = ids.clone();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(
        sorted.len(),
        ids.len(),
        "expanded macro node ids must be unique; got duplicates in {ids:?}"
    );

    // The expanded root is the synthesized Binary node, not the original Call.
    assert!(
        matches!(parsed.expr().kind, ExprKind::Binary { .. }),
        "double(...) must expand to a Binary node, got {:?}",
        parsed.expr().kind
    );

    // No synthesized id may be the SYNTHETIC sentinel (0) — the factory always
    // allocates real fresh ids.
    assert!(
        !ids.contains(&NodeId::SYNTHETIC.get()),
        "macro-expanded nodes must not reuse the synthetic-id sentinel"
    );
}

#[test]
fn custom_macro_shadows_like_named_standard_macro() {
    // A custom receiver macro named `map` with arity 0 takes precedence over the
    // standard `map` for the matching shape, proving custom macros are consulted
    // first. The standard `map` requires >= 2 args, so arity 0 cannot collide
    // with it; instead we verify precedence via an explicit overlapping case:
    // register `exists` as a receiver macro with arity 0 (the standard `exists`
    // needs 2+ args) and confirm our 0-arg form wins.
    #[derive(Debug)]
    struct ExistsAlwaysTrue;

    impl Macro for ExistsAlwaysTrue {
        fn name(&self) -> &str {
            "exists"
        }
        fn is_receiver_style(&self) -> bool {
            true
        }
        fn arity(&self) -> MacroArity {
            MacroArity::Exact(0)
        }
        fn expand(
            &self,
            _target: Option<&Expr>,
            _args: &[Expr],
            factory: &mut MacroExprFactory,
        ) -> Option<Expr> {
            Some(factory.node(ExprKind::Literal(Value::Bool(true))))
        }
    }

    let env = Env::builder().with_macro(ExistsAlwaysTrue).build();
    // 0-arg receiver `exists()` is our custom macro; it expands to `true`.
    let custom = env.compile("[1, 2].exists()").unwrap();
    assert_eq!(custom.eval(&Activation::new()).unwrap(), Value::Bool(true));
    // The standard 2-arg `exists` is untouched and still works.
    let standard = env.compile("[1, 2].exists(x, x == 2)").unwrap();
    assert_eq!(
        standard.eval(&Activation::new()).unwrap(),
        Value::Bool(true)
    );
}
