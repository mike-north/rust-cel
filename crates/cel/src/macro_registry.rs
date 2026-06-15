//! Custom macro registration (cel-go `cel.Macros(...)` parity).
//!
//! CEL macros are *parse-time* rewrites: a call that matches a registered macro
//! by name, call style (receiver vs global), and arity is replaced by the
//! expression its expander produces, before type-checking. The standard library
//! macros (`has`, `all`, `exists`, `exists_one`, `map`, `filter`, the two-var
//! comprehension macros, …) are built in and always available; this module lets
//! embedders register **additional** macros through
//! [`EnvBuilder::with_macro`](crate::EnvBuilder::with_macro).
//!
//! # The [`Macro`] abstraction
//!
//! A [`Macro`] declares its [`name`](Macro::name), whether it is invoked
//! [receiver-style](Macro::is_receiver_style) (`target.name(args)`) or
//! globally (`name(args)`), and its [`arity`](Macro::arity). Its
//! [`expand`](Macro::expand) callback receives the macro call's target (for
//! receiver macros) and arguments and returns the replacement expression, built
//! through a [`MacroExprFactory`] that allocates fresh node ids and stamps the
//! originating call's span on every synthesized node — matching the identity and
//! span discipline of the standard expander.
//!
//! Custom macros take precedence over a standard macro with the same name, call
//! style, and arity, so an embedder can deliberately shadow a built-in.
//!
//! # The expander produces final AST
//!
//! An expander must return the **fully-lowered** replacement: the expansion pass
//! does not re-scan the returned expression for further macro calls. This
//! matches cel-go, whose macro expanders build their target AST directly (e.g.
//! via `NewComprehension`) rather than emitting surface-syntax macro calls. To
//! produce a comprehension, build an [`ExprKind::Comprehension`] node through the
//! factory — do not emit a `target.map(...)` / `target.filter(...)` receiver
//! call expecting it to be lowered afterward, as it will be left as a literal
//! call.
//!
//! Macro **arguments**, by contrast, are already macro-expanded when the expander
//! receives them (children are expanded before the enclosing call is matched), so
//! standard or custom macros *inside a macro's arguments* compose normally.
//!
//! # Example
//!
//! ```rust
//! use cel::ast::{BinaryOp, Expr, ExprKind};
//! use cel::macros::{Macro, MacroArity, MacroExprFactory};
//! use cel::{Activation, Env, Value};
//!
//! /// A global macro `double(x)` that rewrites to `x + x`.
//! #[derive(Debug)]
//! struct DoubleMacro;
//!
//! impl Macro for DoubleMacro {
//!     fn name(&self) -> &str {
//!         "double"
//!     }
//!     fn is_receiver_style(&self) -> bool {
//!         false
//!     }
//!     fn arity(&self) -> MacroArity {
//!         MacroArity::Exact(1)
//!     }
//!     fn expand(
//!         &self,
//!         _target: Option<&Expr>,
//!         args: &[Expr],
//!         factory: &mut MacroExprFactory,
//!     ) -> Option<Expr> {
//!         let left = factory.copy(&args[0]);
//!         let right = factory.copy(&args[0]);
//!         Some(factory.node(ExprKind::Binary {
//!             op: BinaryOp::Add,
//!             left: Box::new(left),
//!             right: Box::new(right),
//!         }))
//!     }
//! }
//!
//! let env = Env::builder().with_macro(DoubleMacro).build();
//! let program = env.compile("double(21)").unwrap();
//! assert_eq!(program.eval(&Activation::new()).unwrap(), Value::Int(42));
//! ```

use std::fmt::Debug;
use std::sync::Arc;

use crate::ast::{Expr, ExprKind, NodeId, Span};
use crate::macro_expand::renumber_in_place;

/// The number of arguments a [`Macro`] accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MacroArity {
    /// The macro matches calls with exactly this many arguments.
    Exact(usize),
    /// The macro matches calls with any number of arguments (cel-go
    /// "global var-arg" / "receiver var-arg" macros).
    VarArg,
}

impl MacroArity {
    /// Returns whether a call with `count` arguments matches this arity.
    pub fn matches(self, count: usize) -> bool {
        match self {
            MacroArity::Exact(expected) => expected == count,
            MacroArity::VarArg => true,
        }
    }
}

/// A custom parse-time macro (cel-go `cel.Macro`).
///
/// See the [module docs](crate::macros) for the registration model and an
/// example. Implementations must be `Send + Sync` (an [`Env`](crate::Env) stores
/// them behind `Arc`) and `Debug` (so `Env` can derive `Debug`).
pub trait Macro: Debug + Send + Sync {
    /// Returns the macro's call name (the function name in source).
    fn name(&self) -> &str;

    /// Returns `true` for receiver-style macros (`target.name(args)`) and
    /// `false` for global macros (`name(args)`).
    fn is_receiver_style(&self) -> bool;

    /// Returns the argument count the macro matches.
    fn arity(&self) -> MacroArity;

    /// Produces the replacement expression for a matched macro call.
    ///
    /// `target` is `Some` for receiver macros (the receiver expression) and
    /// `None` for global macros. `args` holds the already-expanded call
    /// arguments. Build the returned node(s) through `factory` so they receive
    /// fresh, unique node ids and inherit the macro call's span.
    ///
    /// Returning `None` declines the expansion (for example when the arguments
    /// are not in a shape the macro accepts); the call is then left unchanged
    /// for the checker to reject or for a standard macro to handle.
    fn expand(
        &self,
        target: Option<&Expr>,
        args: &[Expr],
        factory: &mut MacroExprFactory,
    ) -> Option<Expr>;
}

/// Factory handed to a [`Macro::expand`] implementation for constructing the
/// replacement AST.
///
/// It allocates **fresh, unique node ids** from the same counter the standard
/// expander uses (so synthesized ids never collide with parser-assigned ids or
/// with each other) and stamps the **originating macro call's span** on every
/// node it builds — the same identity and span discipline cel-go applies to
/// macro output, so diagnostics on expanded nodes point back at the macro call
/// in source.
#[derive(Debug)]
pub struct MacroExprFactory<'a> {
    next_id: &'a mut u64,
    span: Span,
}

impl<'a> MacroExprFactory<'a> {
    /// Creates a factory borrowing the shared id counter and the macro call's
    /// span. Crate-internal: only the expansion pass constructs these.
    pub(crate) fn new(next_id: &'a mut u64, span: Span) -> Self {
        Self { next_id, span }
    }

    /// Allocates one fresh, unique [`NodeId`].
    pub fn alloc_id(&mut self) -> NodeId {
        let id = NodeId(*self.next_id);
        *self.next_id += 1;
        id
    }

    /// Returns the originating macro call's span, inherited by synthesized
    /// nodes.
    pub fn span(&self) -> Span {
        self.span
    }

    /// Wraps an [`ExprKind`] in a node with a fresh id and the macro call's
    /// span.
    pub fn node(&mut self, kind: ExprKind) -> Expr {
        let id = self.alloc_id();
        Expr::new(id, self.span, kind)
    }

    /// Builds an identifier node.
    pub fn ident(&mut self, name: impl Into<String>) -> Expr {
        self.node(ExprKind::Ident(name.into()))
    }

    /// Deep-copies a source subtree (typically a macro argument), re-stamping
    /// every node with a fresh id while preserving each node's original span.
    ///
    /// Use this to lift an argument expression into the replacement tree without
    /// duplicating the source node ids it already carries.
    pub fn copy(&mut self, expr: &Expr) -> Expr {
        let mut cloned = expr.clone();
        renumber_in_place(&mut cloned, self.next_id);
        cloned
    }
}

/// Registry of embedder-registered custom macros consulted by the expansion
/// pass.
///
/// The standard macro set is **not** stored here; it remains built into the
/// expansion pass and is always available. This registry holds only the
/// additional macros an embedder registers, and is empty for a default
/// environment (so the standard pipeline is unchanged).
#[derive(Debug, Clone, Default)]
pub(crate) struct MacroRegistry {
    macros: Vec<Arc<dyn Macro>>,
}

impl MacroRegistry {
    /// Creates an empty registry.
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Registers a custom macro.
    pub(crate) fn register(&mut self, macro_def: Arc<dyn Macro>) {
        self.macros.push(macro_def);
    }

    /// Attempts to expand a global call `name(args)` with a matching custom
    /// macro. Returns the replacement expression, or `None` when no registered
    /// global macro matches (or the matching macro declined via `expand`).
    pub(crate) fn expand_global(
        &self,
        name: &str,
        args: &[Expr],
        factory: &mut MacroExprFactory,
    ) -> Option<Expr> {
        self.expand_matching(false, None, name, args, factory)
    }

    /// Attempts to expand a receiver call `target.name(args)` with a matching
    /// custom macro. Returns the replacement expression, or `None` when no
    /// registered receiver macro matches (or the matching macro declined).
    pub(crate) fn expand_receiver(
        &self,
        target: &Expr,
        name: &str,
        args: &[Expr],
        factory: &mut MacroExprFactory,
    ) -> Option<Expr> {
        self.expand_matching(true, Some(target), name, args, factory)
    }

    /// Shared matching logic for global and receiver calls. The first registered
    /// macro whose style, name, and arity match is given the chance to expand;
    /// registration order therefore decides precedence among ambiguous matches.
    fn expand_matching(
        &self,
        receiver_style: bool,
        target: Option<&Expr>,
        name: &str,
        args: &[Expr],
        factory: &mut MacroExprFactory,
    ) -> Option<Expr> {
        for macro_def in &self.macros {
            if macro_def.is_receiver_style() == receiver_style
                && macro_def.name() == name
                && macro_def.arity().matches(args.len())
            {
                if let Some(expanded) = macro_def.expand(target, args, factory) {
                    return Some(expanded);
                }
            }
        }
        None
    }
}
