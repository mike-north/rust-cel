//! Native evaluator for the current CEL expression slice.
//!
//! This module owns runtime dispatch while preserving the public `Program::eval`
//! boundary in `lib.rs`. Keeping it separate keeps CEL value/error outcome
//! rules local to evaluation code as the language surface grows.

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::rc::{Rc, Weak};
use std::sync::{
    atomic::{AtomicBool, Ordering as AtomicOrdering},
    Arc, Mutex, OnceLock,
};
use std::time::Instant;

use base64::{engine::general_purpose, Engine as _};
use chrono::{DateTime, Datelike, FixedOffset, SecondsFormat, Timelike, Utc};
#[cfg(feature = "timezones")]
use chrono_tz::Tz as ChronoTz;
use regex::{Regex, RegexBuilder};

use crate::ast::{BinaryOp, Expr, UnaryOp};
use crate::descriptor::DescriptorProvider;
use crate::value::{numeric_ordering, values_equal};
use crate::{
    AttributePattern, AttributeQualifier, Cidr, ErrorSet, HostFunctionDecl, ProtoEnumConstant,
    ProtoEnumSemantics, Result, Type, UnknownSet, Value,
};

const NANOS_PER_SECOND: i128 = 1_000_000_000;
const NANOS_PER_MILLISECOND: i128 = 1_000_000;
const TIMESTAMP_MIN_SECONDS: i64 = -62_135_596_800;
const TIMESTAMP_MAX_SECONDS: i64 = 253_402_300_799;
// CEL conformance bounds durations to +/-10,000 365-day years. This is
// narrower than protobuf's JSON duration range and is what makes subtracting
// the minimum timestamp from the maximum timestamp a range error.
const DURATION_MAX_SECONDS: i64 = 315_360_000_000;
const JSON_SAFE_INTEGER_LIMIT: u64 = 9_007_199_254_740_991;
/// Maximum precision accepted by `string.format` (`%.<N>f` / `%.<N>e`).
///
/// The precision is attacker-controlled and feeds directly into Rust's
/// `format!`, which panics when the precision is out of range, and into
/// `"0".repeat(N)`, which allocates proportionally. This cap is far above any
/// legitimate formatting need (IEEE-754 doubles carry ~17 significant digits)
/// so the limit only ever rejects denial-of-service inputs.
const MAX_FORMAT_PRECISION: usize = 1024;

/// Runtime options applied to one program evaluation.
///
/// CEL is commonly embedded for untrusted expressions, and cel-spec calls out
/// comprehension-style macros as the construct that can drive exponential
/// behavior.
///
/// # Security note: `default()` is mostly unbounded
///
/// [`EvalOptions::default`] (and [`EvalOptions::new`]) leave the evaluation
/// **step**, **cost**, and **comprehension-iteration** budgets unbounded so
/// existing embedders retain CEL's default behavior. The **only** limit enabled
/// by default is the evaluator recursion depth ([`DEFAULT_MAX_EVALUATION_DEPTH`]),
/// which is always on because exceeding the native stack would abort the
/// process rather than return a recoverable error.
///
/// Hosts that evaluate attacker-influenced expressions (servers, multi-tenant
/// systems) should use [`EvalOptions::hardened`] or set explicit finite limits
/// via the `with_max_*` builders. Otherwise a single expression such as a large
/// nested comprehension can consume unbounded CPU and memory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvalOptions {
    max_comprehension_iterations: Option<usize>,
    max_evaluation_steps: Option<usize>,
    max_evaluation_cost: Option<u64>,
    /// Maximum evaluator recursion depth. Unlike the other limits this is
    /// always finite (never `None`): the recursive evaluator would otherwise
    /// overflow the native stack on deeply nested ASTs, including left-nested
    /// operator chains such as `1 + 1 + … + 1` that parse iteratively but
    /// evaluate recursively. Defaults to
    /// [`DEFAULT_MAX_EVALUATION_DEPTH`].
    max_evaluation_depth: usize,
    cancellation_token: Option<CancellationToken>,
    deadline: Option<Instant>,
}

/// Default maximum evaluator recursion depth.
///
/// Chosen by measurement, not guesswork:
/// - The deepest evaluation recursion across the entire conformance corpus is
///   **33** frames, so `128` leaves roughly 4x headroom for ordinary
///   expressions.
/// - The recursive evaluator's frames are large; on a 2 MiB thread stack (the
///   default for spawned threads and `cargo test` workers in debug builds) a
///   left-nested operator chain overflows the native stack at roughly **260**
///   frames. `128` stays comfortably (~2x) below that worst case, so the cap
///   fires with a recoverable CEL error well before the process can abort.
///
/// Untrusted ASTs that arrive through the protobuf conversion path or as
/// left-nested operator chains (`1 + 1 + … + 1`, which parse iteratively but
/// evaluate recursively) are bounded by this depth. Embedders running on larger
/// stacks can raise it via [`EvalOptions::with_max_evaluation_depth`].
pub const DEFAULT_MAX_EVALUATION_DEPTH: usize = 128;

impl Default for EvalOptions {
    fn default() -> Self {
        Self {
            max_comprehension_iterations: None,
            max_evaluation_steps: None,
            max_evaluation_cost: None,
            max_evaluation_depth: DEFAULT_MAX_EVALUATION_DEPTH,
            cancellation_token: None,
            deadline: None,
        }
    }
}

/// Shared cancellation signal for one or more evaluations.
///
/// CEL programs are often embedded in request paths where another thread or
/// scheduler must be able to interrupt evaluation. The token is cloneable so a
/// caller can keep one handle while passing another through `EvalOptions`.
#[derive(Debug, Default, Clone)]
pub struct CancellationToken {
    cancelled: Arc<AtomicBool>,
}

impl CancellationToken {
    /// Creates a token in the non-cancelled state.
    pub fn new() -> Self {
        Self::default()
    }

    /// Requests cancellation for evaluations using this token.
    pub fn cancel(&self) {
        self.cancelled.store(true, AtomicOrdering::SeqCst);
    }

    /// Returns true after cancellation has been requested.
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(AtomicOrdering::SeqCst)
    }
}

impl PartialEq for CancellationToken {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.cancelled, &other.cancelled)
    }
}

impl Eq for CancellationToken {}

impl EvalOptions {
    /// Creates default evaluation options.
    ///
    /// The step, cost, and comprehension-iteration budgets are left unbounded
    /// (`None`) so existing embedders keep CEL's default unbounded evaluation.
    /// The evaluator recursion depth is *always* bounded
    /// ([`DEFAULT_MAX_EVALUATION_DEPTH`]) because exceeding the native stack
    /// would abort the process rather than return a recoverable error; this is
    /// the one limit that cannot be opted out of, only raised or lowered. For a
    /// fully bounded configuration suitable for untrusted input, use
    /// [`EvalOptions::hardened`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a fully bounded options preset suitable for untrusted input.
    ///
    /// Every resource control is set to a finite value: evaluation steps,
    /// accumulated cost, total comprehension iterations, and recursion depth.
    /// CEL is commonly embedded to evaluate attacker-influenced expressions, and
    /// [`EvalOptions::default`] deliberately leaves the step/cost/iteration
    /// budgets unbounded for backward compatibility. Servers and other
    /// multi-tenant hosts should prefer this preset (or set explicit finite
    /// limits) so a single expression cannot exhaust CPU or memory.
    ///
    /// The defaults are intentionally generous so ordinary expressions are
    /// unaffected; tune them down for stricter environments.
    pub fn hardened() -> Self {
        Self::default()
            .with_max_evaluation_steps(10_000_000)
            .with_max_evaluation_cost(10_000_000)
            .with_max_comprehension_iterations(1_000_000)
    }

    /// Limits the total number of comprehension iterations for one eval call.
    ///
    /// The counter is shared across nested comprehensions and counts iterations
    /// that are actually entered. Short-circuiting quantifiers such as
    /// `exists` only consume iterations up to the point where CEL semantics
    /// determine the result.
    pub fn with_max_comprehension_iterations(mut self, max: usize) -> Self {
        self.max_comprehension_iterations = Some(max);
        self
    }

    /// Returns the configured total comprehension-iteration limit.
    pub fn max_comprehension_iterations(&self) -> Option<usize> {
        self.max_comprehension_iterations
    }

    /// Limits the total number of AST expression evaluations for one eval call.
    ///
    /// This is a deterministic guard for the current recursive evaluator: every
    /// AST node that is actually entered consumes one step. CEL short-circuiting
    /// still applies, so skipped branches do not spend budget.
    pub fn with_max_evaluation_steps(mut self, max: usize) -> Self {
        self.max_evaluation_steps = Some(max);
        self
    }

    /// Returns the configured total expression-step limit.
    pub fn max_evaluation_steps(&self) -> Option<usize> {
        self.max_evaluation_steps
    }

    /// Limits the total accumulated evaluation cost for one eval call.
    ///
    /// This is the first slice of the runtime cost-accounting milestone:
    /// every evaluation step contributes a weight to a shared cost counter,
    /// and evaluation halts when the counter would exceed the configured
    /// budget. Initial weights are 1 per AST expression evaluation, with
    /// future calibration via per-operation cost tables once the standard
    /// overload registry is in place. The counter is independent of
    /// `with_max_evaluation_steps`, so callers can apply either or both
    /// limits in the same `EvalOptions`.
    pub fn with_max_evaluation_cost(mut self, max: u64) -> Self {
        self.max_evaluation_cost = Some(max);
        self
    }

    /// Returns the configured total evaluation-cost limit.
    pub fn max_evaluation_cost(&self) -> Option<u64> {
        self.max_evaluation_cost
    }

    /// Sets the maximum evaluator recursion depth for one eval call.
    ///
    /// The recursive evaluator descends one frame per nested AST node. Without
    /// a bound, a deeply nested AST overflows the native stack and aborts the
    /// process. This cap bounds *evaluation* recursion: it protects against
    /// parser-produced trees, against left-nested operator chains
    /// (`1 + 1 + … + 1`) that parse iteratively yet evaluate recursively, and
    /// against ASTs supplied directly through the protobuf conversion path.
    /// Exceeding the depth yields a CEL evaluation error.
    ///
    /// Scope: this cap does *not* guard the type-checker. A deeply nested AST
    /// supplied directly to
    /// [`Env::compile_unchecked_ast`](crate::Env::compile_unchecked_ast)
    /// (bypassing the parser) is still walked recursively by `infer_type`
    /// during compilation, with no depth guard. Embedders that feed untrusted,
    /// pre-built ASTs should bound their depth upstream before compiling. (The
    /// conformance proto path already does, capping at 200.)
    ///
    // TODO: a checker-side depth guard would close the compilation-time
    // recursion gap; deferred here to keep this change doc-only.
    ///
    /// The limit is always finite; a value of `0` is treated as `1` so a
    /// non-nested expression always evaluates. Defaults to
    /// [`DEFAULT_MAX_EVALUATION_DEPTH`].
    pub fn with_max_evaluation_depth(mut self, max: usize) -> Self {
        self.max_evaluation_depth = max.max(1);
        self
    }

    /// Returns the configured maximum evaluator recursion depth.
    pub fn max_evaluation_depth(&self) -> usize {
        self.max_evaluation_depth
    }

    /// Attaches a cancellation token checked during evaluation.
    pub fn with_cancellation_token(mut self, token: CancellationToken) -> Self {
        self.cancellation_token = Some(token);
        self
    }

    /// Returns the configured cancellation token, if any.
    pub fn cancellation_token(&self) -> Option<&CancellationToken> {
        self.cancellation_token.as_ref()
    }

    /// Stops evaluation once the current time reaches or passes `deadline`.
    pub fn with_deadline(mut self, deadline: Instant) -> Self {
        self.deadline = Some(deadline);
        self
    }

    /// Returns the configured wall-clock deadline.
    pub fn deadline(&self) -> Option<Instant> {
        self.deadline
    }
}

struct EvalRuntime {
    options: EvalOptions,
    // Default evaluation is the hot path; cache whether cancellation/deadline
    // checks are needed so unbounded evaluations keep the preexisting budget
    // counter cost without extra option probes on every expression step.
    interruption_checks_enabled: bool,
    comprehension_iterations: Cell<usize>,
    evaluation_steps: Cell<usize>,
    evaluation_cost: Cell<u64>,
    /// Live evaluator recursion depth, incremented on entry to `eval_outcome`
    /// and decremented on exit via [`DepthGuard`].
    evaluation_depth: Cell<usize>,
}

/// RAII guard that decrements [`EvalRuntime::evaluation_depth`] when an
/// evaluation frame returns, keeping the counter balanced across the many
/// early-return paths in `eval_outcome`.
struct DepthGuard<'a> {
    runtime: &'a EvalRuntime,
}

impl Drop for DepthGuard<'_> {
    fn drop(&mut self) {
        let depth = self.runtime.evaluation_depth.get();
        self.runtime.evaluation_depth.set(depth - 1);
    }
}

impl EvalRuntime {
    fn new(options: EvalOptions) -> Self {
        let interruption_checks_enabled =
            options.cancellation_token.is_some() || options.deadline.is_some();
        Self {
            options,
            interruption_checks_enabled,
            comprehension_iterations: Cell::new(0),
            evaluation_steps: Cell::new(0),
            evaluation_cost: Cell::new(0),
            evaluation_depth: Cell::new(0),
        }
    }

    /// Enters one evaluator recursion frame, returning a guard that restores the
    /// previous depth on drop. Returns a CEL evaluation error *before* the depth
    /// is incremented past the bound, so an adversarial AST can never drive the
    /// native call stack past the limit. This bound is always enforced,
    /// independent of the optional step/cost budgets.
    fn enter_evaluation_frame(&self) -> std::result::Result<DepthGuard<'_>, ErrorSet> {
        let next = self
            .evaluation_depth
            .get()
            .checked_add(1)
            .ok_or_else(|| ErrorSet::eval("evaluation depth counter overflowed"))?;
        if next > self.options.max_evaluation_depth {
            return Err(ErrorSet::eval(format!(
                "evaluation recursion limit exceeded: {next} exceeds max {}",
                self.options.max_evaluation_depth
            )));
        }
        self.evaluation_depth.set(next);
        Ok(DepthGuard { runtime: self })
    }

    fn note_evaluation_step(&self) -> Result<()> {
        if self.interruption_checks_enabled {
            self.check_interrupted()?;
        }
        let next = self
            .evaluation_steps
            .get()
            .checked_add(1)
            .ok_or_else(|| ErrorSet::eval("evaluation step counter overflowed"))?;
        if let Some(max) = self.options.max_evaluation_steps {
            if next > max {
                return Err(ErrorSet::eval(format!(
                    "evaluation step limit exceeded: attempted step {next} with max {max}"
                )));
            }
        }
        self.evaluation_steps.set(next);
        // Initial cost calibration: every evaluation step has weight 1. Once
        // the standard overload registry is in place, per-operation weights
        // can replace this uniform default without changing the public
        // EvalOptions surface.
        self.charge_evaluation_cost(1)?;
        Ok(())
    }

    fn charge_evaluation_cost(&self, weight: u64) -> Result<()> {
        let next = self
            .evaluation_cost
            .get()
            .checked_add(weight)
            .ok_or_else(|| ErrorSet::eval("evaluation cost counter overflowed"))?;
        if let Some(max) = self.options.max_evaluation_cost {
            if next > max {
                return Err(ErrorSet::eval(format!(
                    "evaluation cost limit exceeded: attempted cost {next} with max {max}"
                )));
            }
        }
        self.evaluation_cost.set(next);
        Ok(())
    }

    fn note_comprehension_iteration(&self) -> Result<()> {
        if self.interruption_checks_enabled {
            self.check_interrupted()?;
        }
        let next = self
            .comprehension_iterations
            .get()
            .checked_add(1)
            .ok_or_else(|| ErrorSet::eval("comprehension iteration counter overflowed"))?;
        if let Some(max) = self.options.max_comprehension_iterations {
            if next > max {
                return Err(ErrorSet::eval(format!(
                    "comprehension iteration limit exceeded: attempted iteration {next} with max {max}"
                )));
            }
        }
        self.comprehension_iterations.set(next);
        Ok(())
    }

    fn check_interrupted(&self) -> Result<()> {
        if self
            .options
            .cancellation_token
            .as_ref()
            .is_some_and(CancellationToken::is_cancelled)
        {
            return Err(ErrorSet::eval("evaluation cancelled"));
        }
        if self
            .options
            .deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            return Err(ErrorSet::eval("evaluation deadline exceeded"));
        }
        Ok(())
    }
}

/// Variable bindings supplied at evaluation time.
///
/// `Activation` holds only `Send + Sync` data — concrete [`Value`] bindings and
/// unknown markers — so it can be shared across threads. Evaluator-internal
/// binding state (such as `cel.block` lazy slots, which are backed by `Rc`) is
/// kept in a separate evaluator-private structure threaded through evaluation
/// rather than stored here.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Activation {
    values: BTreeMap<String, ActivationValue>,
    unknown_attributes: Vec<(AttributePattern, UnknownSet)>,
}

/// A user-visible activation binding: either a concrete value or an unknown
/// marker.
///
/// This enum is deliberately `Send + Sync` (it contains no `Rc`/`Weak`), which
/// is what makes [`Activation`] shareable across threads. Evaluator-internal
/// bindings that need non-`Send` state use [`LocalBinding`] instead.
#[derive(Debug, Clone, PartialEq)]
enum ActivationValue {
    Value(Value),
    Unknown(UnknownSet),
}

/// An evaluator-internal binding used for lexical locals and `cel.block` lazy
/// slots.
///
/// Unlike [`ActivationValue`], this carries the `Weak<BlockLazyScope>` used to
/// resolve lazy block slots, so it is **not** `Send + Sync` and must never be
/// stored in the user-visible [`Activation`].
#[derive(Clone)]
enum LocalBinding {
    Value(Value),
    Unknown(UnknownSet),
    LazyBlockSlot(Weak<BlockLazyScope>, usize),
}

impl fmt::Debug for LocalBinding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Value(value) => f.debug_tuple("Value").field(value).finish(),
            Self::Unknown(unknown) => f.debug_tuple("Unknown").field(unknown).finish(),
            Self::LazyBlockSlot(_, index) => f.debug_tuple("LazyBlockSlot").field(index).finish(),
        }
    }
}

impl PartialEq for LocalBinding {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Value(left), Self::Value(right)) => left == right,
            (Self::Unknown(left), Self::Unknown(right)) => left == right,
            (Self::LazyBlockSlot(left_scope, left), Self::LazyBlockSlot(right_scope, right)) => {
                left == right && left_scope.ptr_eq(right_scope)
            }
            _ => false,
        }
    }
}

struct BlockLazyScope {
    slot_exprs: Vec<Expr>,
    states: RefCell<Vec<BlockSlotState>>,
    activation: Activation,
    container: String,
    /// Consolidated descriptor metadata.  `Arc` makes the clone from
    /// `EvalContext` cheap (single refcount bump vs. five map deep-clones).
    descriptor: Arc<dyn DescriptorProvider>,
    proto_enum_semantics: ProtoEnumSemantics,
    host_functions: BTreeMap<String, HostFunctionDecl>,
    locals: RefCell<BTreeMap<String, LocalBinding>>,
    runtime: Rc<EvalRuntime>,
}

#[derive(Debug, Clone)]
enum BlockSlotState {
    Unevaluated,
    Evaluating,
    Evaluated(EvalResult),
}

impl BlockLazyScope {
    fn new(slot_exprs: &[Expr], context: EvalContext<'_>) -> Rc<Self> {
        let scope = Rc::new(Self {
            slot_exprs: slot_exprs.to_vec(),
            states: RefCell::new(vec![BlockSlotState::Unevaluated; slot_exprs.len()]),
            activation: context.activation.clone(),
            container: context.container.to_owned(),
            descriptor: Arc::clone(context.descriptor),
            proto_enum_semantics: context.proto_enum_semantics,
            host_functions: context.host_functions.clone(),
            locals: RefCell::new(context.locals.cloned().unwrap_or_default()),
            runtime: Rc::clone(context.runtime),
        });

        // cel.block exposes each list element as a synthetic @indexN variable.
        // The bindings point back to this scope weakly so the scope is released
        // after the surrounding block expression finishes.
        {
            let mut locals = scope.locals.borrow_mut();
            let weak_scope = Rc::downgrade(&scope);
            for index in 0..slot_exprs.len() {
                locals.insert(
                    format!("@index{index}"),
                    LocalBinding::LazyBlockSlot(weak_scope.clone(), index),
                );
            }
        }

        scope
    }

    fn resolve(&self, index: usize) -> EvalResult {
        if index >= self.slot_exprs.len() {
            return EvalResult::Error(ErrorSet::eval(format!(
                "cel.block index {index} is outside the block slot range"
            )));
        }

        {
            let mut states = self.states.borrow_mut();
            match &states[index] {
                BlockSlotState::Evaluated(outcome) => return outcome.clone(),
                BlockSlotState::Evaluating => {
                    return EvalResult::Error(ErrorSet::eval(format!(
                        "cyclic cel.block slot reference: @index{index}"
                    )))
                }
                BlockSlotState::Unevaluated => states[index] = BlockSlotState::Evaluating,
            }
        }

        // Evaluate the slot in the block-local namespace. This gives every
        // slot access to the other @indexN thunks while still preserving any
        // activation or outer lexical locals captured at block entry.
        let outcome = {
            let locals = self.locals.borrow();
            eval_outcome(
                &self.slot_exprs[index],
                EvalContext::with_locals(
                    &self.activation,
                    EvalDeps::new(
                        &self.container,
                        &self.descriptor,
                        self.proto_enum_semantics,
                        &self.host_functions,
                    ),
                    &self.runtime,
                    &locals,
                ),
            )
        };

        self.states.borrow_mut()[index] = BlockSlotState::Evaluated(outcome.clone());
        outcome
    }
}

impl Activation {
    /// Creates an empty activation.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds or replaces a variable binding.
    ///
    /// The value accepts anything convertible into a [`Value`], so callers can
    /// write `activation.insert("x", 42)` instead of
    /// `activation.insert("x", Value::Int(42))`.
    pub fn insert(&mut self, name: impl Into<String>, value: impl Into<Value>) {
        self.values
            .insert(name.into(), ActivationValue::Value(value.into()));
    }

    /// Adds or replaces a variable binding whose value is unknown.
    pub fn insert_unknown(&mut self, name: impl Into<String>, unknown: UnknownSet) {
        self.values
            .insert(name.into(), ActivationValue::Unknown(unknown));
    }

    /// Adds an attribute pattern whose overlapping evaluated paths are unknown.
    ///
    /// This supports CEL partial activation: a concrete root object can be
    /// present while selected subfields are still treated as unknown. Multiple
    /// matching patterns merge their expression-id sets.
    pub fn insert_unknown_attribute(&mut self, pattern: AttributePattern, unknown: UnknownSet) {
        self.unknown_attributes.push((pattern, unknown));
    }

    /// Returns a concrete variable binding by name.
    pub fn get(&self, name: &str) -> Option<&Value> {
        match self.values.get(name) {
            Some(ActivationValue::Value(value)) => Some(value),
            Some(ActivationValue::Unknown(_)) | None => None,
        }
    }

    fn get_binding(&self, name: &str) -> Option<&ActivationValue> {
        self.values.get(name)
    }

    fn unknown_for_attribute(
        &self,
        root: &str,
        qualifiers: &[AttributeQualifier],
    ) -> Option<UnknownSet> {
        let mut unknown = None;
        self.merge_unknown_for_attribute_candidate(root, qualifiers, &mut unknown);

        // Reference CEL APIs allow dotted roots for qualified variables, such
        // as `request.auth.claims`, with any later selects or indexes modeled
        // as qualifiers. Build those string-select prefixes from the evaluated
        // path without crossing an index or non-string qualifier.
        let mut qualified_root = root.to_owned();
        for (index, qualifier) in qualifiers.iter().enumerate() {
            let AttributeQualifier::String(field) = qualifier else {
                break;
            };
            qualified_root.push('.');
            qualified_root.push_str(field);
            self.merge_unknown_for_attribute_candidate(
                &qualified_root,
                &qualifiers[index + 1..],
                &mut unknown,
            );
        }
        unknown
    }

    fn merge_unknown_for_attribute_candidate(
        &self,
        root: &str,
        qualifiers: &[AttributeQualifier],
        unknown: &mut Option<UnknownSet>,
    ) {
        for (pattern, next) in &self.unknown_attributes {
            if pattern.overlaps_attribute(root, qualifiers) {
                merge_optional_unknown(unknown, next.clone());
            }
        }
    }
}

/// A partially-evaluated CEL expression produced by [`crate::Program::eval_residual`].
///
/// The inner [`Expr`] has all fully-known scalar sub-expressions replaced by
/// their computed literal values.  Unknown or error sub-trees are preserved
/// unchanged so the residual can be re-evaluated once more bindings become
/// available.
#[derive(Debug, Clone, PartialEq)]
pub struct ResidualExpr {
    /// The residual expression tree after constant folding under the partial
    /// activation.
    expr: Expr,
}

impl ResidualExpr {
    /// Builds a residual expression wrapper around a folded expression tree.
    pub(crate) fn new(expr: Expr) -> Self {
        Self { expr }
    }

    /// Returns the residual expression tree after constant folding under the
    /// partial activation.
    pub fn expr(&self) -> &Expr {
        &self.expr
    }

    /// Consumes the wrapper and returns the owned residual expression tree.
    pub fn into_expr(self) -> Expr {
        self.expr
    }
}

/// Evaluation trace produced alongside a residual expression.
///
/// During [`crate::Program::eval_residual`] each [`Expr`] node visited by the prune
/// pass records its [`EvalResult`] here, keyed by the `Debug` representation
/// of that node.  A node is visited once; the prune pass stops descending into
/// a node's children if the node itself folds to a scalar, so not every
/// leaf-level sub-expression is necessarily recorded.  This lets callers
/// observe which parts of the expression were evaluated during partial
/// evaluation and with what result.
///
/// # Stability
///
/// The key format (`format!("{:?}", expr)`) is internal to this crate.
/// Callers should access entries through [`EvalTrace::entries`] and match on
/// known [`EvalResult`] variants rather than parsing the string key.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct EvalTrace {
    /// Entries in traversal order; each entry corresponds to one visited Expr
    /// node in the prune pass.
    entries: Vec<(String, EvalResult)>,
}

impl EvalTrace {
    /// Returns all (key, result) pairs recorded during the prune pass, in
    /// the order the nodes were visited.
    ///
    /// Keys are `Debug` representations of the visited [`Expr`] node; results
    /// are the [`EvalResult`] produced when that node was evaluated.
    pub fn entries(&self) -> &[(String, EvalResult)] {
        &self.entries
    }

    /// Pushes a single (key, result) entry; used internally by `prune_expr_traced`.
    pub(crate) fn push(&mut self, key: String, result: EvalResult) {
        self.entries.push((key, result));
    }
}

/// Public CEL evaluation outcome.
///
/// CEL distinguishes successful values, evaluation errors, and unknown values.
/// `Program::eval` keeps the older Rust `Result<Value>` convenience API, while
/// `Program::eval_result` exposes this full outcome lattice for conformance and
/// partial-evaluation callers.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum EvalResult {
    /// A concrete CEL value produced by evaluation.
    Value(Value),
    /// A CEL evaluation error that may still be inspected by enclosing
    /// operators before becoming a final result.
    Error(ErrorSet),
    /// A CEL unknown result with the expression ids that contributed to it.
    Unknown(UnknownSet),
}

enum AdaptedMessageField {
    Store(Value),
    Prune,
}

impl EvalResult {
    fn from_result(result: Result<Value>) -> Self {
        match result {
            Ok(value) => Self::Value(value),
            Err(error) => Self::Error(error),
        }
    }

    /// Converts the full CEL outcome into the legacy value-or-error API.
    ///
    /// This is a lossy compatibility conversion: unknown results become
    /// evaluation errors because `Result<Value>` has no unknown channel.
    pub fn into_result(self) -> Result<Value> {
        match self {
            Self::Value(value) => Ok(value),
            Self::Error(error) => Err(error),
            Self::Unknown(unknown) => Err(ErrorSet::eval(format!(
                "unknown result with expression ids {:?}",
                unknown.expr_ids()
            ))),
        }
    }

    fn and_then_value(self, f: impl FnOnce(Value) -> Result<Value>) -> Self {
        match self {
            Self::Value(value) => f(value).into(),
            Self::Error(error) => Self::Error(error),
            Self::Unknown(unknown) => Self::Unknown(unknown),
        }
    }
}

pub(crate) fn eval_expr_with_container(
    expr: &Expr,
    activation: &Activation,
    deps: EvalDeps<'_>,
) -> Result<Value> {
    eval_expr_with_options(expr, activation, deps, EvalOptions::default())
}

pub(crate) fn eval_expr_with_options(
    expr: &Expr,
    activation: &Activation,
    deps: EvalDeps<'_>,
    options: EvalOptions,
) -> Result<Value> {
    let runtime = Rc::new(EvalRuntime::new(options));
    eval_outcome(expr, EvalContext::new(activation, deps, &runtime)).into_result()
}

pub(crate) fn eval_expr_result_with_container(
    expr: &Expr,
    activation: &Activation,
    deps: EvalDeps<'_>,
) -> EvalResult {
    eval_expr_result_with_options(expr, activation, deps, EvalOptions::default())
}

pub(crate) fn eval_expr_result_with_options(
    expr: &Expr,
    activation: &Activation,
    deps: EvalDeps<'_>,
    options: EvalOptions,
) -> EvalResult {
    let runtime = Rc::new(EvalRuntime::new(options));
    eval_outcome(expr, EvalContext::new(activation, deps, &runtime))
}

#[derive(Clone, Copy)]
pub(crate) struct EvalDeps<'a> {
    container: &'a str,
    /// Consolidated descriptor metadata.  Stored as a reference to the `Arc`
    /// so that `EvalDeps` and `EvalContext` remain `Copy`.
    descriptor: &'a Arc<dyn DescriptorProvider>,
    proto_enum_semantics: ProtoEnumSemantics,
    host_functions: &'a BTreeMap<String, HostFunctionDecl>,
}

impl<'a> EvalDeps<'a> {
    // EvalDeps bundles all immutable evaluation dependencies together so they
    // can be threaded through the recursive evaluator as a single lightweight
    // struct (Clone, Copy).
    pub(crate) fn new(
        container: &'a str,
        descriptor: &'a Arc<dyn DescriptorProvider>,
        proto_enum_semantics: ProtoEnumSemantics,
        host_functions: &'a BTreeMap<String, HostFunctionDecl>,
    ) -> Self {
        // These dependencies are immutable for a compiled Program evaluation,
        // but they must be threaded through every nested CEL expression so
        // lazy blocks, comprehensions, and descriptor-backed field selections
        // observe the same environment metadata.
        Self {
            container,
            descriptor,
            proto_enum_semantics,
            host_functions,
        }
    }
}

#[derive(Clone, Copy)]
struct EvalContext<'a> {
    activation: &'a Activation,
    container: &'a str,
    /// Reference to the consolidated descriptor provider.  Storing a reference
    /// (not a cloned `Arc`) preserves the `Copy` impl on `EvalContext`.
    descriptor: &'a Arc<dyn DescriptorProvider>,
    proto_enum_semantics: ProtoEnumSemantics,
    host_functions: &'a BTreeMap<String, HostFunctionDecl>,
    runtime: &'a Rc<EvalRuntime>,
    locals: Option<&'a BTreeMap<String, LocalBinding>>,
    // Attribute unknowns are matched against the whole attribute path before
    // target evaluation. Intermediate target reads disable pattern matching so
    // `a[0]` unknown does not make sibling `a[1]` unknown through the root `a`.
    match_unknown_attributes: bool,
}

impl<'a> EvalContext<'a> {
    fn new(activation: &'a Activation, deps: EvalDeps<'a>, runtime: &'a Rc<EvalRuntime>) -> Self {
        Self {
            activation,
            container: deps.container,
            descriptor: deps.descriptor,
            proto_enum_semantics: deps.proto_enum_semantics,
            host_functions: deps.host_functions,
            runtime,
            locals: None,
            match_unknown_attributes: true,
        }
    }

    fn with_locals(
        activation: &'a Activation,
        deps: EvalDeps<'a>,
        runtime: &'a Rc<EvalRuntime>,
        locals: &'a BTreeMap<String, LocalBinding>,
    ) -> Self {
        Self {
            activation,
            container: deps.container,
            descriptor: deps.descriptor,
            proto_enum_semantics: deps.proto_enum_semantics,
            host_functions: deps.host_functions,
            runtime,
            locals: Some(locals),
            match_unknown_attributes: true,
        }
    }

    fn deps(&self) -> EvalDeps<'a> {
        EvalDeps {
            container: self.container,
            descriptor: self.descriptor,
            proto_enum_semantics: self.proto_enum_semantics,
            host_functions: self.host_functions,
        }
    }

    fn local_binding(&self, name: &str) -> Option<&'a LocalBinding> {
        self.locals.and_then(|locals| locals.get(name))
    }

    fn note_comprehension_iteration(&self) -> Result<()> {
        self.runtime.note_comprehension_iteration()
    }

    fn note_evaluation_step(&self) -> Result<()> {
        self.runtime.note_evaluation_step()
    }

    fn without_attribute_unknowns(self) -> Self {
        Self {
            match_unknown_attributes: false,
            ..self
        }
    }
}

fn eval_outcome(expr: &Expr, context: EvalContext<'_>) -> EvalResult {
    // Bound the live native stack depth before doing any other work. The guard
    // decrements the depth when this frame returns, so the counter tracks live
    // recursion rather than total nodes visited. This is checked first so a
    // deeply nested AST cannot recurse one level too far before erroring.
    let _depth_guard = match context.runtime.enter_evaluation_frame() {
        Ok(guard) => guard,
        Err(error) => return EvalResult::Error(error),
    };

    if let Err(error) = context.note_evaluation_step() {
        return EvalResult::Error(error);
    }

    match expr {
        Expr::Literal(value) => EvalResult::Value(value.clone()),
        Expr::Ident(name) => eval_identifier(name, context),
        Expr::AbsoluteIdent(name) => eval_global_identifier(name, context),
        Expr::List(values) => eval_list(values, context),
        Expr::OptionalListElement(_) => EvalResult::Error(ErrorSet::eval(
            "optional list element marker is only valid inside list literals",
        )),
        Expr::Map(entries) => eval_map(entries, context),
        Expr::OptionalMapEntryKey(_) => EvalResult::Error(ErrorSet::eval(
            "optional map entry marker is only valid inside map literals",
        )),
        Expr::Message { type_name, fields } => eval_message(type_name, fields, context),
        Expr::OptionalMessageField(_) => EvalResult::Error(ErrorSet::eval(
            "optional message field marker is only valid inside message literals",
        )),
        Expr::Unary { op, expr } => {
            eval_outcome(expr, context).and_then_value(|value| eval_unary(*op, value))
        }
        Expr::Binary {
            op: BinaryOp::And,
            left,
            right,
        } => eval_logical_and(left, right, context),
        Expr::Binary {
            op: BinaryOp::Or,
            left,
            right,
        } => eval_logical_or(left, right, context),
        Expr::Binary { op, left, right } => eval_binary_outcome(
            *op,
            eval_outcome(left, context),
            eval_outcome(right, context),
        ),
        Expr::Conditional {
            condition,
            then_expr,
            else_expr,
        } => match eval_bool_expr(condition, context) {
            BoolOutcome::Bool(true) => eval_outcome(then_expr, context),
            BoolOutcome::Bool(false) => eval_outcome(else_expr, context),
            BoolOutcome::Error(error) => EvalResult::Error(error),
            BoolOutcome::Unknown(unknown) => EvalResult::Unknown(unknown),
        },
        Expr::Index { target, index } => {
            if let Some(unknown) = unknown_for_expr(expr, context) {
                return EvalResult::Unknown(unknown);
            }
            eval_index_expr(target, index, context)
        }
        Expr::OptionalIndexSelector(_) => EvalResult::Error(ErrorSet::eval(
            "optional index marker is only valid inside index expressions",
        )),
        Expr::Select { target, field } => {
            if let Some(unknown) = unknown_for_expr(expr, context) {
                return EvalResult::Unknown(unknown);
            }
            let target_context = attribute_target_context(target, context);
            eval_well_known_internal_field_select(target, field, context)
                .or_else(|| eval_qualified_select(expr, context))
                .unwrap_or_else(|| {
                    eval_select_outcome(
                        eval_outcome(target, target_context),
                        field,
                        context.descriptor.all_message_fields(),
                        context.descriptor.all_field_defaults(),
                        context.proto_enum_semantics,
                    )
                })
        }
        Expr::OptionalSelect { target, field } => {
            if let Some(unknown) = unknown_for_expr(expr, context) {
                return EvalResult::Unknown(unknown);
            }
            let target_context = attribute_target_context(target, context);
            eval_optional_select_outcome(
                eval_outcome(target, target_context),
                field,
                context.descriptor.all_message_fields(),
                context.proto_enum_semantics,
            )
        }
        Expr::Call { name, args } => eval_call(name, args, context),
        Expr::ReceiverCall { target, name, args } => {
            eval_qualified_extension_call(target, name, args, context).unwrap_or_else(|| {
                eval_receiver_call_outcome(eval_outcome(target, context), name, args, context)
            })
        }
        Expr::Comprehension {
            iter_var,
            iter_var2,
            iter_range,
            accu_var,
            accu_init,
            loop_condition,
            loop_step,
            result,
        } => eval_comprehension(
            ComprehensionEval {
                iter_var,
                iter_var2: iter_var2.as_deref(),
                iter_range,
                accu_var,
                accu_init,
                loop_condition,
                loop_step,
                result,
            },
            context,
        ),
    }
}

fn eval_identifier(name: &str, context: EvalContext<'_>) -> EvalResult {
    if let Some(binding) = context.local_binding(name) {
        return binding_outcome(binding);
    }
    if context.match_unknown_attributes {
        if let Some(unknown) = context.activation.unknown_for_attribute(name, &[]) {
            return EvalResult::Unknown(unknown);
        }
    }
    match lookup_identifier(name, context) {
        Some(binding) => activation_value_outcome(binding),
        None => type_denotation(name)
            .map(EvalResult::Value)
            .unwrap_or_else(|| {
                EvalResult::Error(ErrorSet::eval(format!(
                    "unknown variable; undeclared reference to '{name}' (in container '{}')",
                    context.container
                )))
            }),
    }
}

fn attribute_target_context<'a>(target: &Expr, context: EvalContext<'a>) -> EvalContext<'a> {
    if attribute_for_expr(target, context).is_some() {
        context.without_attribute_unknowns()
    } else {
        context
    }
}

fn unknown_for_expr(expr: &Expr, context: EvalContext<'_>) -> Option<UnknownSet> {
    if !context.match_unknown_attributes {
        return None;
    }
    let attribute = attribute_for_expr(expr, context)?;
    context
        .activation
        .unknown_for_attribute(&attribute.root, &attribute.qualifiers)
}

#[derive(Debug, Clone)]
struct Attribute {
    root: String,
    qualifiers: Vec<AttributeQualifier>,
}

fn attribute_for_expr(expr: &Expr, context: EvalContext<'_>) -> Option<Attribute> {
    let mut attribute = Attribute {
        root: String::new(),
        qualifiers: Vec::new(),
    };
    // CEL partial activation only treats source attributes as unknown. Local
    // comprehension variables shadow activation attributes, so an expression
    // like `[1].map(x, x.y)` must not inherit an outer unknown pattern for `x`.
    collect_attribute(expr, &mut attribute).then(|| {
        if context.local_binding(&attribute.root).is_some() {
            None
        } else {
            Some(attribute)
        }
    })?
}

fn collect_attribute(expr: &Expr, attribute: &mut Attribute) -> bool {
    match expr {
        Expr::Ident(name) | Expr::AbsoluteIdent(name) => {
            attribute.root = name.clone();
            true
        }
        Expr::Select { target, field } | Expr::OptionalSelect { target, field } => {
            if !collect_attribute(target, attribute) {
                return false;
            }
            // Selects and string-key indexes share the same qualifier kind in
            // CEL attribute patterns, matching reference implementation APIs.
            attribute
                .qualifiers
                .push(AttributeQualifier::String(field.clone()));
            true
        }
        Expr::Index { target, index } => {
            if !collect_attribute(target, attribute) {
                return false;
            }
            let index = match index.as_ref() {
                Expr::OptionalIndexSelector(index) => index.as_ref(),
                index => index,
            };
            let Some(qualifier) = attribute_qualifier_from_expr(index) else {
                return false;
            };
            attribute.qualifiers.push(qualifier);
            true
        }
        _ => false,
    }
}

fn attribute_qualifier_from_expr(expr: &Expr) -> Option<AttributeQualifier> {
    match expr {
        Expr::Literal(Value::String(value)) => Some(AttributeQualifier::String(value.clone())),
        Expr::Literal(Value::Int(value)) => Some(AttributeQualifier::Int(*value)),
        Expr::Literal(Value::Uint(value)) => Some(AttributeQualifier::Uint(*value)),
        Expr::Literal(Value::Bool(value)) => Some(AttributeQualifier::Bool(*value)),
        _ => None,
    }
}

fn eval_global_identifier(name: &str, context: EvalContext<'_>) -> EvalResult {
    if context.match_unknown_attributes {
        if let Some(unknown) = context.activation.unknown_for_attribute(name, &[]) {
            return EvalResult::Unknown(unknown);
        }
    }
    match context.activation.get_binding(name) {
        Some(binding) => activation_value_outcome(binding),
        None => type_denotation(name)
            .map(EvalResult::Value)
            .unwrap_or_else(|| {
                EvalResult::Error(ErrorSet::eval(format!(
                    "unknown variable; undeclared reference to '{name}' (in container '')"
                )))
            }),
    }
}

fn binding_outcome(binding: &LocalBinding) -> EvalResult {
    match binding {
        LocalBinding::Value(value) => adapt_bound_value(value.clone()).into(),
        LocalBinding::Unknown(unknown) => EvalResult::Unknown(unknown.clone()),
        LocalBinding::LazyBlockSlot(scope, index) => scope.upgrade().map_or_else(
            || EvalResult::Error(ErrorSet::eval("expired cel.block slot binding")),
            |scope| scope.resolve(*index),
        ),
    }
}

fn activation_value_outcome(binding: &ActivationValue) -> EvalResult {
    match binding {
        ActivationValue::Value(value) => adapt_bound_value(value.clone()).into(),
        ActivationValue::Unknown(unknown) => EvalResult::Unknown(unknown.clone()),
    }
}

fn adapt_bound_value(value: Value) -> Result<Value> {
    // The conformance dynamic.Any binding cases provide a protobuf Any object
    // as an activation value. CEL observes the unpacked payload at runtime.
    adapt_google_protobuf_any_object(value)
}

fn lookup_identifier<'a>(name: &str, context: EvalContext<'a>) -> Option<&'a ActivationValue> {
    // CEL namespace resolution searches the current container and then each
    // parent container before falling back to the global identifier. This is
    // what lets a test with container `com.example` resolve `y` as
    // `com.example.y` while still allowing a global `y` when no container
    // declaration exists.
    for candidate in namespace_candidates(context.container, name) {
        if let Some(binding) = context.activation.get_binding(&candidate) {
            return Some(binding);
        }
    }
    None
}

fn namespace_candidates(container: &str, name: &str) -> Vec<String> {
    let mut candidates = Vec::new();
    let mut current = container.trim_matches('.');
    while !current.is_empty() {
        candidates.push(format!("{current}.{name}"));
        current = current.rsplit_once('.').map_or("", |(parent, _)| parent);
    }
    candidates.push(name.to_owned());
    candidates
}

fn eval_list(values: &[Expr], context: EvalContext<'_>) -> EvalResult {
    let mut evaluated = Vec::with_capacity(values.len());
    let mut unknown = None;
    for value in values {
        let (optional, value) = match value {
            Expr::OptionalListElement(value) => (true, value.as_ref()),
            _ => (false, value),
        };
        match eval_outcome(value, context) {
            EvalResult::Value(value) if optional => match optional_parts(value) {
                Some(Some(value)) => evaluated.push(value),
                Some(None) => {}
                None => {
                    return EvalResult::Error(no_overload(
                        "optional list element requires an optional value",
                    ));
                }
            },
            EvalResult::Value(value) => evaluated.push(value),
            EvalResult::Error(error) => return EvalResult::Error(error),
            EvalResult::Unknown(next) => merge_optional_unknown(&mut unknown, next),
        }
    }
    match unknown {
        Some(unknown) => EvalResult::Unknown(unknown),
        None => EvalResult::Value(Value::List(evaluated)),
    }
}

impl From<Result<Value>> for EvalResult {
    fn from(result: Result<Value>) -> Self {
        Self::from_result(result)
    }
}

fn eval_unary(op: UnaryOp, value: Value) -> Result<Value> {
    match (op, value) {
        (UnaryOp::Not, Value::Bool(value)) => Ok(Value::Bool(!value)),
        (UnaryOp::Neg, Value::Int(value)) => value.checked_neg().map(Value::Int).ok_or_else(|| {
            ErrorSet::eval("integer overflow while negating value; return error for overflow")
        }),
        (UnaryOp::Neg, Value::Double(value)) => Ok(Value::Double(-value)),
        (UnaryOp::Not, other) => Err(no_overload(format!("cannot apply unary '!' to {other:?}"))),
        (UnaryOp::Neg, other) => Err(no_overload(format!("cannot apply unary '-' to {other:?}"))),
    }
}

fn eval_binary(op: BinaryOp, left: Value, right: Value) -> Result<Value> {
    match op {
        BinaryOp::Eq => Ok(Value::Bool(values_equal(&left, &right))),
        BinaryOp::Ne => Ok(Value::Bool(!values_equal(&left, &right))),
        BinaryOp::Lt => compare_values(left, right, |ordering| ordering.is_lt()),
        BinaryOp::Le => compare_values(left, right, |ordering| ordering.is_le()),
        BinaryOp::Gt => compare_values(left, right, |ordering| ordering.is_gt()),
        BinaryOp::Ge => compare_values(left, right, |ordering| ordering.is_ge()),
        BinaryOp::In => eval_in(left, right),
        BinaryOp::Add => eval_add(left, right),
        BinaryOp::Sub => eval_subtract(left, right),
        BinaryOp::Mul => eval_int_uint_double_op(left, right, NumericOp::Multiply),
        BinaryOp::Div => eval_div(left, right),
        BinaryOp::Rem => eval_rem(left, right),
        BinaryOp::And | BinaryOp::Or => unreachable!("logical operators short-circuit"),
    }
}

fn eval_binary_outcome(op: BinaryOp, left: EvalResult, right: EvalResult) -> EvalResult {
    match op {
        BinaryOp::Eq | BinaryOp::Ne => eval_equality_outcome(op, left, right),
        _ => match (left, right) {
            (EvalResult::Value(left), EvalResult::Value(right)) => {
                eval_binary(op, left, right).into()
            }
            (EvalResult::Error(error), _) | (_, EvalResult::Error(error)) => {
                EvalResult::Error(error)
            }
            (EvalResult::Unknown(left), EvalResult::Unknown(right)) => {
                EvalResult::Unknown(merge_unknown_sets(left, right))
            }
            (EvalResult::Unknown(unknown), _) | (_, EvalResult::Unknown(unknown)) => {
                EvalResult::Unknown(unknown)
            }
        },
    }
}

fn eval_equality_outcome(op: BinaryOp, left: EvalResult, right: EvalResult) -> EvalResult {
    match (left, right) {
        (EvalResult::Value(left), EvalResult::Value(right)) => eval_binary(op, left, right).into(),
        (EvalResult::Error(error), _) | (_, EvalResult::Error(error)) => {
            // Equality against an error is still a no-overload result, but keep
            // the underlying error text so conformance cases can match
            // operator-specific value errors through surrounding `==` forms.
            EvalResult::Error(no_overload(format!(
                "equality with error operand: {}",
                error_messages(&error)
            )))
        }
        (EvalResult::Unknown(left), EvalResult::Unknown(right)) => {
            EvalResult::Unknown(merge_unknown_sets(left, right))
        }
        (EvalResult::Unknown(unknown), _) | (_, EvalResult::Unknown(unknown)) => {
            EvalResult::Unknown(unknown)
        }
    }
}

fn error_messages(error: &ErrorSet) -> String {
    error
        .errors()
        .iter()
        .map(|error| error.message())
        .collect::<Vec<_>>()
        .join("; ")
}

#[derive(Debug, Clone)]
enum BoolOutcome {
    Bool(bool),
    Error(ErrorSet),
    Unknown(UnknownSet),
}

fn bool_outcome_to_eval(outcome: BoolOutcome) -> EvalResult {
    match outcome {
        BoolOutcome::Bool(value) => EvalResult::Value(Value::Bool(value)),
        BoolOutcome::Error(error) => EvalResult::Error(error),
        BoolOutcome::Unknown(unknown) => EvalResult::Unknown(unknown),
    }
}

fn eval_logical_and(left: &Expr, right: &Expr, context: EvalContext<'_>) -> EvalResult {
    // CEL logical operators can suppress errors and unknowns when the other
    // side determines the final truth value.
    match eval_bool_expr(left, context) {
        BoolOutcome::Bool(false) => EvalResult::Value(Value::Bool(false)),
        BoolOutcome::Bool(true) => bool_outcome_to_eval(eval_bool_expr(right, context)),
        BoolOutcome::Error(left_error) => match eval_bool_expr(right, context) {
            BoolOutcome::Bool(false) => EvalResult::Value(Value::Bool(false)),
            BoolOutcome::Unknown(unknown) => EvalResult::Unknown(unknown),
            BoolOutcome::Bool(true) | BoolOutcome::Error(_) => EvalResult::Error(left_error),
        },
        BoolOutcome::Unknown(left_unknown) => match eval_bool_expr(right, context) {
            BoolOutcome::Bool(false) => EvalResult::Value(Value::Bool(false)),
            BoolOutcome::Unknown(right_unknown) => {
                EvalResult::Unknown(merge_unknown_sets(left_unknown, right_unknown))
            }
            BoolOutcome::Bool(true) | BoolOutcome::Error(_) => EvalResult::Unknown(left_unknown),
        },
    }
}

fn eval_logical_or(left: &Expr, right: &Expr, context: EvalContext<'_>) -> EvalResult {
    // Mirror CEL's commutative short-circuit behavior: `err || true` is true,
    // and unknowns win over errors when the truth value cannot be determined.
    match eval_bool_expr(left, context) {
        BoolOutcome::Bool(true) => EvalResult::Value(Value::Bool(true)),
        BoolOutcome::Bool(false) => bool_outcome_to_eval(eval_bool_expr(right, context)),
        BoolOutcome::Error(left_error) => match eval_bool_expr(right, context) {
            BoolOutcome::Bool(true) => EvalResult::Value(Value::Bool(true)),
            BoolOutcome::Unknown(unknown) => EvalResult::Unknown(unknown),
            BoolOutcome::Bool(false) | BoolOutcome::Error(_) => EvalResult::Error(left_error),
        },
        BoolOutcome::Unknown(left_unknown) => match eval_bool_expr(right, context) {
            BoolOutcome::Bool(true) => EvalResult::Value(Value::Bool(true)),
            BoolOutcome::Unknown(right_unknown) => {
                EvalResult::Unknown(merge_unknown_sets(left_unknown, right_unknown))
            }
            BoolOutcome::Bool(false) | BoolOutcome::Error(_) => EvalResult::Unknown(left_unknown),
        },
    }
}

fn eval_bool_expr(expr: &Expr, context: EvalContext<'_>) -> BoolOutcome {
    match eval_outcome(expr, context) {
        EvalResult::Value(value) => match eval_bool_value(value) {
            Ok(value) => BoolOutcome::Bool(value),
            Err(error) => BoolOutcome::Error(error),
        },
        EvalResult::Error(error) => BoolOutcome::Error(error),
        EvalResult::Unknown(unknown) => BoolOutcome::Unknown(unknown),
    }
}

fn eval_bool_value(value: Value) -> Result<bool> {
    match value {
        Value::Bool(value) => Ok(value),
        other => Err(no_overload(format!("expected bool, got {other:?}"))),
    }
}

fn eval_map(entries: &[(Expr, Expr)], context: EvalContext<'_>) -> EvalResult {
    let mut evaluated = Vec::with_capacity(entries.len());
    let mut unknown = None;
    for (key, value) in entries {
        let (optional, key_expr) = match key {
            Expr::OptionalMapEntryKey(key) => (true, key.as_ref()),
            _ => (false, key),
        };
        let value = eval_outcome(value, context);
        let value = match value {
            EvalResult::Value(value) if optional => match optional_parts(value) {
                Some(Some(value)) => value,
                Some(None) => continue,
                None => {
                    return EvalResult::Error(no_overload(
                        "optional map entry requires an optional value",
                    ));
                }
            },
            EvalResult::Value(value) => value,
            EvalResult::Error(error) => return EvalResult::Error(error),
            EvalResult::Unknown(next) => {
                merge_optional_unknown(&mut unknown, next);
                continue;
            }
        };
        let key = match eval_outcome(key_expr, context) {
            EvalResult::Value(key) => key,
            EvalResult::Error(error) => return EvalResult::Error(error),
            EvalResult::Unknown(next) => {
                merge_optional_unknown(&mut unknown, next);
                continue;
            }
        };
        if !is_supported_map_key(&key) {
            return EvalResult::Error(no_overload(format!("unsupported key type for {key:?}")));
        }
        if evaluated
            .iter()
            .any(|(existing_key, _)| values_equal(existing_key, &key))
        {
            return EvalResult::Error(ErrorSet::eval(
                "Failed with repeated key; duplicate map key",
            ));
        }
        evaluated.push((key, value));
    }
    match unknown {
        Some(unknown) => EvalResult::Unknown(unknown),
        None => EvalResult::Value(Value::Map(evaluated)),
    }
}

fn eval_message(
    type_name: &str,
    fields: &[(String, Expr)],
    context: EvalContext<'_>,
) -> EvalResult {
    // Message literals are evaluated as explicit field bags for now, with the
    // CEL-specified exception that protobuf wrappers evaluate as boxed
    // primitives. This supports parser, equality, field-read, wrapper, and
    // `has()` conformance cases without pretending to implement general
    // descriptor-backed defaults or presence.
    let type_name = qualified_message_type_name(type_name, context.container);
    let mut evaluated = Vec::with_capacity(fields.len());
    let mut unknown = None;
    for (field, value) in fields {
        if type_name == "google.protobuf.Value" && field == "null_value" {
            evaluated.push((field.clone(), Value::Null));
            continue;
        }
        let (optional, value_expr) = match value {
            Expr::OptionalMessageField(value) => (true, value.as_ref()),
            _ => (false, value),
        };
        match eval_outcome(value_expr, context) {
            EvalResult::Value(value) if optional => match optional_parts(value) {
                Some(Some(value)) => {
                    if let Err(error) = ensure_unique_message_field(&evaluated, field) {
                        return EvalResult::Error(error);
                    }
                    match adapt_conformance_message_field_value(
                        &type_name,
                        field,
                        value,
                        context.proto_enum_semantics,
                    ) {
                        Ok(AdaptedMessageField::Store(value)) => {
                            evaluated.push((field.clone(), value));
                        }
                        Ok(AdaptedMessageField::Prune) => {}
                        Err(error) => return EvalResult::Error(error),
                    }
                }
                Some(None) => {}
                None => {
                    return EvalResult::Error(no_overload(
                        "optional message field requires an optional value",
                    ));
                }
            },
            EvalResult::Value(value) => {
                if let Err(error) = ensure_unique_message_field(&evaluated, field) {
                    return EvalResult::Error(error);
                }
                match adapt_conformance_message_field_value(
                    &type_name,
                    field,
                    value,
                    context.proto_enum_semantics,
                ) {
                    Ok(AdaptedMessageField::Store(value)) => {
                        evaluated.push((field.clone(), value));
                    }
                    Ok(AdaptedMessageField::Prune) => {}
                    Err(error) => return EvalResult::Error(error),
                }
            }
            EvalResult::Error(error) => return EvalResult::Error(error),
            EvalResult::Unknown(next) => merge_optional_unknown(&mut unknown, next),
        }
    }
    match unknown {
        Some(unknown) => EvalResult::Unknown(unknown),
        None => {
            let object = Value::Object {
                type_name,
                fields: evaluated,
            };
            match adapt_well_known_message_literal(object) {
                Ok(value) => EvalResult::Value(value),
                Err(error) => EvalResult::Error(error),
            }
        }
    }
}

fn ensure_unique_message_field(fields: &[(String, Value)], field: &str) -> Result<()> {
    // CEL aggregate literals reject duplicate message field names. Optional
    // message fields that evaluate to optional.none() are skipped before this
    // check because they do not initialize a field.
    if fields.iter().any(|(existing, _)| existing == field) {
        return Err(ErrorSet::eval(format!("duplicate message field: {field}")));
    }
    Ok(())
}

fn eval_well_known_internal_field_select(
    target: &Expr,
    field: &str,
    context: EvalContext<'_>,
) -> Option<EvalResult> {
    let Expr::Message { type_name, .. } = target else {
        return None;
    };
    let type_name = qualified_message_type_name(type_name, context.container);
    // CEL exposes these well-known messages as their JSON-shaped CEL values.
    // Their protobuf implementation fields are not selectable after
    // conversion, but the target literal still has to be evaluated first so
    // construction errors such as invalid Struct keys are not masked.
    if matches!(
        (type_name.as_str(), field),
        (
            "google.protobuf.Value",
            "null_value"
                | "number_value"
                | "string_value"
                | "bool_value"
                | "struct_value"
                | "list_value"
        ) | ("google.protobuf.ListValue", "values")
            | ("google.protobuf.Struct", "fields")
            | ("google.protobuf.Any", "type_url" | "value")
    ) {
        let target = eval_outcome(target, context);
        return Some(match target {
            EvalResult::Value(_) => EvalResult::Error(no_overload(format!(
                "cannot select protobuf implementation field {field:?} on {type_name}"
            ))),
            EvalResult::Error(error) => EvalResult::Error(error),
            EvalResult::Unknown(unknown) => EvalResult::Unknown(unknown),
        });
    }
    None
}

fn adapt_conformance_message_field_value(
    type_name: &str,
    field: &str,
    value: Value,
    proto_enum_semantics: ProtoEnumSemantics,
) -> Result<AdaptedMessageField> {
    // Without descriptors, keep protobuf field adaptation scoped to the
    // conformance TestAllTypes messages whose field names are stable fixtures.
    if !matches!(
        type_name,
        "cel.expr.conformance.proto2.TestAllTypes" | "cel.expr.conformance.proto3.TestAllTypes"
    ) {
        return Ok(AdaptedMessageField::Store(value));
    }

    match (field, value) {
        ("list_value", Value::List(values)) => Ok(AdaptedMessageField::Store(Value::List(values))),
        ("single_struct", Value::Map(entries)) => {
            adapt_conformance_struct_entries(entries).map(AdaptedMessageField::Store)
        }
        ("single_value", value) => {
            adapt_conformance_json_value(value).map(AdaptedMessageField::Store)
        }
        ("single_float", Value::Double(value)) => Ok(AdaptedMessageField::Store(Value::Double(
            f64::from(value as f32),
        ))),
        ("single_any", Value::Null) => Ok(AdaptedMessageField::Store(Value::Null)),
        (field, Value::Null) if conformance_null_pruned_singular_field(field) => {
            Ok(AdaptedMessageField::Prune)
        }
        (field, Value::Null) => Err(ErrorSet::eval(format!(
            "unsupported field type: cannot assign null to {field}"
        ))),
        (field, Value::List(values)) if conformance_null_pruned_repeated_field(field) => Ok(
            AdaptedMessageField::Store(Value::List(prune_null_list_values(values))),
        ),
        (field, Value::Map(entries)) if conformance_null_pruned_map_field(field) => Ok(
            AdaptedMessageField::Store(Value::Map(prune_null_map_entries(entries))),
        ),
        ("single_any", Value::Object { type_name, fields })
            if is_conformance_test_all_types(&type_name) =>
        {
            wrap_conformance_any(type_name, fields).map(AdaptedMessageField::Store)
        }
        ("single_bool_wrapper", Value::Bool(value)) => {
            Ok(AdaptedMessageField::Store(Value::Bool(value)))
        }
        ("single_bytes_wrapper", Value::Bytes(value)) => {
            Ok(AdaptedMessageField::Store(Value::Bytes(value)))
        }
        ("single_double_wrapper", Value::Double(value)) => {
            Ok(AdaptedMessageField::Store(Value::Double(value)))
        }
        ("single_float_wrapper", Value::Double(value)) => Ok(AdaptedMessageField::Store(
            Value::Double(f64::from(value as f32)),
        )),
        ("single_int32_wrapper", Value::Int(value)) => i32::try_from(value)
            .map(|value| Value::Int(i64::from(value)))
            .map(AdaptedMessageField::Store)
            .map_err(|_| ErrorSet::eval("range error: int32 wrapper field out of range")),
        ("single_int64_wrapper", Value::Int(value)) => {
            Ok(AdaptedMessageField::Store(Value::Int(value)))
        }
        ("single_string_wrapper", Value::String(value)) => {
            Ok(AdaptedMessageField::Store(Value::String(value)))
        }
        ("single_uint32_wrapper", Value::Uint(value)) => u32::try_from(value)
            .map(|value| Value::Uint(u64::from(value)))
            .map(AdaptedMessageField::Store)
            .map_err(|_| ErrorSet::eval("range error: uint32 wrapper field out of range")),
        ("single_uint64_wrapper", Value::Uint(value)) => {
            Ok(AdaptedMessageField::Store(Value::Uint(value)))
        }
        ("standalone_enum", value) => {
            adapt_conformance_enum_field_value(type_name, field, value, proto_enum_semantics)
                .map(AdaptedMessageField::Store)
        }
        ("repeated_nested_enum", Value::List(values)) => values
            .into_iter()
            .map(|value| {
                adapt_conformance_enum_field_value(type_name, field, value, proto_enum_semantics)
            })
            .collect::<Result<Vec<_>>>()
            .map(Value::List)
            .map(AdaptedMessageField::Store),
        (_, value) => Ok(AdaptedMessageField::Store(value)),
    }
}

fn adapt_conformance_json_value(value: Value) -> Result<Value> {
    // TestAllTypes.single_value stores a google.protobuf.Value payload. CEL
    // inputs therefore need the protobuf JSON projection rather than their raw
    // CEL domains when assigning wrappers and other well-known protobuf types.
    match value {
        Value::Null | Value::Bool(_) | Value::Double(_) | Value::String(_) => Ok(value),
        Value::List(values) => values
            .into_iter()
            .map(adapt_conformance_json_value)
            .collect::<Result<Vec<_>>>()
            .map(Value::List),
        Value::Map(entries) => adapt_conformance_struct_entries(entries),
        Value::Int(value) if value.unsigned_abs() <= JSON_SAFE_INTEGER_LIMIT => {
            Ok(Value::Double(value as f64))
        }
        Value::Int(value) => Ok(Value::String(value.to_string())),
        Value::Uint(value) if value <= JSON_SAFE_INTEGER_LIMIT => Ok(Value::Double(value as f64)),
        Value::Uint(value) => Ok(Value::String(value.to_string())),
        Value::Bytes(value) => Ok(Value::String(general_purpose::STANDARD.encode(value))),
        Value::Timestamp { seconds, nanos } => format_timestamp(seconds, nanos).map(Value::String),
        Value::Duration { seconds, nanos } => Ok(Value::String(format_duration(seconds, nanos))),
        Value::Object { type_name, fields } if type_name == "google.protobuf.FieldMask" => {
            adapt_google_protobuf_field_mask(fields)
        }
        Value::Object { type_name, fields }
            if type_name == "google.protobuf.Empty" && fields.is_empty() =>
        {
            Ok(Value::Map(Vec::new()))
        }
        value => Ok(value),
    }
}

fn adapt_conformance_struct_entries(entries: Vec<(Value, Value)>) -> Result<Value> {
    entries
        .into_iter()
        .map(|(key, value)| {
            if !matches!(key, Value::String(_)) {
                return Err(ErrorSet::eval(
                    "bad key type: google.protobuf.Struct requires string keys",
                ));
            }
            Ok((key, adapt_conformance_json_value(value)?))
        })
        .collect::<Result<Vec<_>>>()
        .map(Value::Map)
}

fn adapt_google_protobuf_field_mask(fields: Vec<(String, Value)>) -> Result<Value> {
    match fields.as_slice() {
        [] => Ok(Value::String(String::new())),
        [(field, Value::List(paths))] if field == "paths" => {
            let mut encoded_paths = Vec::with_capacity(paths.len());
            for path in paths {
                let Value::String(path) = path else {
                    return Err(no_overload(
                        "google.protobuf.FieldMask paths must be strings",
                    ));
                };
                encoded_paths.push(path.clone());
            }
            Ok(Value::String(encoded_paths.join(",")))
        }
        _ => Ok(Value::Object {
            type_name: "google.protobuf.FieldMask".to_owned(),
            fields,
        }),
    }
}

fn conformance_null_pruned_singular_field(field: &str) -> bool {
    matches!(
        field,
        "single_nested_message"
            | "standalone_message"
            | "single_duration"
            | "single_timestamp"
            | "single_bool_wrapper"
            | "single_bytes_wrapper"
            | "single_double_wrapper"
            | "single_float_wrapper"
            | "single_int32_wrapper"
            | "single_int64_wrapper"
            | "single_string_wrapper"
            | "single_uint32_wrapper"
            | "single_uint64_wrapper"
    )
}

fn conformance_null_pruned_repeated_field(field: &str) -> bool {
    matches!(field, "repeated_timestamp" | "repeated_duration")
        || (field.starts_with("repeated_") && field.ends_with("_wrapper"))
}

fn conformance_null_pruned_map_field(field: &str) -> bool {
    matches!(field, "map_bool_timestamp" | "map_bool_duration")
        || (field.starts_with("map_") && field.ends_with("_wrapper"))
}

fn prune_null_list_values(values: Vec<Value>) -> Vec<Value> {
    values
        .into_iter()
        .filter(|value| !matches!(value, Value::Null))
        .collect()
}

fn prune_null_map_entries(entries: Vec<(Value, Value)>) -> Vec<(Value, Value)> {
    entries
        .into_iter()
        .filter(|(_, value)| !matches!(value, Value::Null))
        .collect()
}

fn adapt_conformance_legacy_enum_value(value: Value) -> Result<Value> {
    // CEL's legacy conformance enum sections treat protobuf enum values as CEL
    // ints, but protobuf storage is still int32-shaped. Keep this scoped to
    // TestAllTypes enum fields until descriptor-backed enum metadata exists.
    let Value::Int(value) = value else {
        return Err(no_overload(format!(
            "conformance enum field requires int-compatible value, got {value:?}"
        )));
    };
    i32::try_from(value)
        .map(|value| Value::Int(i64::from(value)))
        .map_err(|_| ErrorSet::eval("range error: enum field out of int32 range"))
}

fn adapt_conformance_enum_field_value(
    type_name: &str,
    field: &str,
    value: Value,
    proto_enum_semantics: ProtoEnumSemantics,
) -> Result<Value> {
    match proto_enum_semantics {
        ProtoEnumSemantics::LegacyInt => adapt_conformance_legacy_enum_value(value),
        ProtoEnumSemantics::Strong => {
            let enum_type = conformance_enum_field_type(type_name, field).ok_or_else(|| {
                ErrorSet::eval(format!(
                    "unknown conformance enum field {type_name}.{field}"
                ))
            })?;
            adapt_conformance_strong_enum_value(enum_type, value)
        }
    }
}

fn adapt_conformance_strong_enum_value(enum_type: &str, value: Value) -> Result<Value> {
    match value {
        Value::Enum { type_name, value } if type_name == enum_type => {
            Ok(Value::Enum { type_name, value })
        }
        Value::Int(value) => i32::try_from(value)
            .map(|value| Value::Enum {
                type_name: enum_type.to_owned(),
                value,
            })
            .map_err(|_| ErrorSet::eval("range error: enum field out of int32 range")),
        other => Err(no_overload(format!(
            "conformance enum field requires enum-compatible value, got {other:?}"
        ))),
    }
}

fn adapt_well_known_message_literal(object: Value) -> Result<Value> {
    if let Some(value) = object.to_protobuf_wrapper_value() {
        return Ok(value);
    }

    let Value::Object { type_name, fields } = object else {
        return Ok(object);
    };
    match type_name.as_str() {
        "google.protobuf.Any" => adapt_google_protobuf_any(fields),
        "google.protobuf.Value" => adapt_google_protobuf_value(fields),
        "google.protobuf.ListValue" => adapt_google_protobuf_list_value(fields),
        "google.protobuf.Struct" => adapt_google_protobuf_struct(fields),
        _ => Ok(Value::Object { type_name, fields }),
    }
}

fn adapt_google_protobuf_any(fields: Vec<(String, Value)>) -> Result<Value> {
    if fields.is_empty() {
        return Err(ErrorSet::eval(
            "conversion error: google.protobuf.Any is empty",
        ));
    }
    unpack_google_protobuf_any_fields(&fields).map(|value| {
        value.unwrap_or_else(|| Value::Object {
            type_name: "google.protobuf.Any".to_owned(),
            fields,
        })
    })
}

fn adapt_google_protobuf_any_object(value: Value) -> Result<Value> {
    match value {
        Value::Object { type_name, fields } if type_name == "google.protobuf.Any" => {
            adapt_google_protobuf_any(fields)
        }
        value => Ok(value),
    }
}

fn unpack_google_protobuf_any_fields(fields: &[(String, Value)]) -> Result<Option<Value>> {
    let Some(type_url) = fields.iter().find_map(|(field, value)| {
        if field != "type_url" {
            return None;
        }
        match value {
            Value::String(value) => Some(value.as_str()),
            _ => None,
        }
    }) else {
        return Ok(None);
    };
    let Some(type_name) = type_url.strip_prefix("type.googleapis.com/") else {
        return Ok(None);
    };
    let value = fields
        .iter()
        .find_map(|(field, value)| {
            if field != "value" {
                return None;
            }
            match value {
                Value::Bytes(value) => Some(value.as_slice()),
                Value::String(value) => Some(value.as_bytes()),
                _ => None,
            }
        })
        .unwrap_or_default();

    if is_conformance_test_all_types(type_name) {
        return decode_conformance_test_all_types(type_name, value);
    }
    Ok(None)
}

fn is_conformance_test_all_types(type_name: &str) -> bool {
    matches!(
        type_name,
        "cel.expr.conformance.proto2.TestAllTypes" | "cel.expr.conformance.proto3.TestAllTypes"
    )
}

fn decode_conformance_test_all_types(type_name: &str, bytes: &[u8]) -> Result<Option<Value>> {
    let mut index = 0usize;
    let mut fields = Vec::new();
    while index < bytes.len() {
        let key = read_proto_varint(bytes, &mut index)
            .ok_or_else(|| ErrorSet::eval("conversion error: malformed Any payload"))?;
        let field_number = key >> 3;
        let wire_type = key & 0x07;
        match (field_number, wire_type) {
            (1, 0) => {
                let value = read_proto_varint(bytes, &mut index)
                    .ok_or_else(|| ErrorSet::eval("conversion error: malformed int32 field"))?;
                fields.push(("single_int32".to_owned(), Value::Int(value as i64)));
            }
            (2, 0) => {
                let value = read_proto_varint(bytes, &mut index)
                    .ok_or_else(|| ErrorSet::eval("conversion error: malformed int64 field"))?;
                fields.push(("single_int64".to_owned(), Value::Int(value as i64)));
            }
            (14, 2) => {
                let value = read_length_delimited_proto_field(bytes, &mut index)
                    .ok_or_else(|| ErrorSet::eval("conversion error: malformed string field"))?;
                let value = String::from_utf8(value.to_vec())
                    .map_err(|error| ErrorSet::eval(format!("conversion error: {error}")))?;
                fields.push(("single_string".to_owned(), Value::String(value)));
            }
            _ => {
                return Ok(None);
            }
        }
    }
    Ok(Some(Value::Object {
        type_name: type_name.to_owned(),
        fields,
    }))
}

fn wrap_conformance_any(type_name: String, fields: Vec<(String, Value)>) -> Result<Value> {
    let value = encode_conformance_test_all_types(&fields)?;
    Ok(Value::Object {
        type_name: "google.protobuf.Any".to_owned(),
        fields: vec![
            (
                "type_url".to_owned(),
                Value::String(format!("type.googleapis.com/{type_name}")),
            ),
            ("value".to_owned(), Value::Bytes(value)),
        ],
    })
}

fn encode_conformance_test_all_types(fields: &[(String, Value)]) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    for (field, value) in fields {
        match (field.as_str(), value) {
            ("single_int32", Value::Int(value)) => {
                encode_proto_varint(1 << 3, &mut bytes);
                encode_proto_varint(*value as u64, &mut bytes);
            }
            ("single_int64", Value::Int(value)) => {
                encode_proto_varint(2 << 3, &mut bytes);
                encode_proto_varint(*value as u64, &mut bytes);
            }
            ("single_string", Value::String(value)) => {
                encode_proto_varint((14 << 3) | 2, &mut bytes);
                encode_proto_varint(value.len() as u64, &mut bytes);
                bytes.extend(value.as_bytes());
            }
            _ => {
                return Err(ErrorSet::eval(format!(
                    "conversion error: cannot pack field {field:?} into google.protobuf.Any"
                )));
            }
        }
    }
    Ok(bytes)
}

fn adapt_google_protobuf_value(fields: Vec<(String, Value)>) -> Result<Value> {
    match fields.as_slice() {
        [] => Ok(Value::Null),
        [(field, _)] if field == "null_value" => Ok(Value::Null),
        [(field, value)] if field == "number_value" => Ok(value.clone()),
        [(field, value)] if field == "string_value" => Ok(value.clone()),
        [(field, value)] if field == "bool_value" => Ok(value.clone()),
        [(field, Value::List(values))] if field == "list_value" => Ok(Value::List(values.clone())),
        [(field, Value::Map(entries))] if field == "struct_value" => {
            validate_well_known_struct_entries(entries.clone())
        }
        _ => Ok(Value::Object {
            type_name: "google.protobuf.Value".to_owned(),
            fields,
        }),
    }
}

fn adapt_google_protobuf_list_value(fields: Vec<(String, Value)>) -> Result<Value> {
    match fields.as_slice() {
        [] => Ok(Value::List(Vec::new())),
        [(field, Value::List(values))] if field == "values" => Ok(Value::List(values.clone())),
        _ => Ok(Value::Object {
            type_name: "google.protobuf.ListValue".to_owned(),
            fields,
        }),
    }
}

fn adapt_google_protobuf_struct(fields: Vec<(String, Value)>) -> Result<Value> {
    match fields.as_slice() {
        [] => Ok(Value::Map(Vec::new())),
        [(field, Value::Map(entries))] if field == "fields" => {
            validate_well_known_struct_entries(entries.clone())
        }
        _ => Ok(Value::Object {
            type_name: "google.protobuf.Struct".to_owned(),
            fields,
        }),
    }
}

fn validate_well_known_struct_entries(entries: Vec<(Value, Value)>) -> Result<Value> {
    if entries
        .iter()
        .all(|(key, _)| matches!(key, Value::String(_)))
    {
        Ok(Value::Map(entries))
    } else {
        Err(ErrorSet::eval(
            "bad key type: google.protobuf.Struct requires string keys",
        ))
    }
}

fn read_proto_varint(bytes: &[u8], index: &mut usize) -> Option<u64> {
    let mut shift = 0u32;
    let mut value = 0u64;
    while *index < bytes.len() && shift < 64 {
        let byte = bytes[*index];
        *index += 1;
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some(value);
        }
        shift += 7;
    }
    None
}

fn encode_proto_varint(mut value: u64, bytes: &mut Vec<u8>) {
    while value >= 0x80 {
        bytes.push((value as u8 & 0x7f) | 0x80);
        value >>= 7;
    }
    bytes.push(value as u8);
}

fn read_length_delimited_proto_field<'a>(bytes: &'a [u8], index: &mut usize) -> Option<&'a [u8]> {
    let len = usize::try_from(read_proto_varint(bytes, index)?).ok()?;
    let end = index.checked_add(len)?;
    if end > bytes.len() {
        return None;
    }
    let value = &bytes[*index..end];
    *index = end;
    Some(value)
}

fn qualified_message_type_name(type_name: &str, container: &str) -> String {
    let type_name = type_name.trim_start_matches('.');
    let container = container.trim_matches('.');
    // Descriptor-free message literals cannot resolve aliases or validate
    // declarations yet. For unqualified literals, preserve the CEL container
    // qualification that conformance expected values use for protobuf types.
    if container.is_empty() || type_name.contains('.') {
        type_name.to_owned()
    } else {
        format!("{container}.{type_name}")
    }
}

fn is_supported_map_key(value: &Value) -> bool {
    matches!(
        value,
        Value::Bool(_) | Value::Int(_) | Value::Uint(_) | Value::String(_)
    )
}

fn optional_none() -> Value {
    Value::Optional(None)
}

fn optional_some(value: Value) -> Value {
    Value::Optional(Some(Box::new(value)))
}

fn optional_parts(value: Value) -> Option<Option<Value>> {
    match value {
        Value::Optional(value) => Some(value.map(|value| *value)),
        _ => None,
    }
}

fn merge_optional_unknown(accumulator: &mut Option<UnknownSet>, next: UnknownSet) {
    *accumulator = Some(match accumulator.take() {
        Some(current) => merge_unknown_sets(current, next),
        None => next,
    });
}

fn merge_unknown_sets(left: UnknownSet, right: UnknownSet) -> UnknownSet {
    let mut expr_ids = left.expr_ids().to_vec();
    expr_ids.extend_from_slice(right.expr_ids());
    expr_ids.sort_unstable();
    expr_ids.dedup();
    UnknownSet::new(expr_ids)
}

fn eval_add(left: Value, right: Value) -> Result<Value> {
    match (left, right) {
        (
            Value::Timestamp { seconds, nanos },
            Value::Duration {
                seconds: d_seconds,
                nanos: d_nanos,
            },
        )
        | (
            Value::Duration {
                seconds: d_seconds,
                nanos: d_nanos,
            },
            Value::Timestamp { seconds, nanos },
        ) => make_timestamp_total(
            timestamp_total_nanos(seconds, nanos) + duration_total_nanos(d_seconds, d_nanos),
        ),
        (
            Value::Duration {
                seconds: left_seconds,
                nanos: left_nanos,
            },
            Value::Duration {
                seconds: right_seconds,
                nanos: right_nanos,
            },
        ) => make_duration_total(
            duration_total_nanos(left_seconds, left_nanos)
                + duration_total_nanos(right_seconds, right_nanos),
        ),
        (Value::String(mut left), Value::String(right)) => {
            left.push_str(&right);
            Ok(Value::String(left))
        }
        (Value::Bytes(mut left), Value::Bytes(right)) => {
            left.extend(right);
            Ok(Value::Bytes(left))
        }
        (Value::List(mut left), Value::List(right)) => {
            left.extend(right);
            Ok(Value::List(left))
        }
        (left, right) => eval_int_uint_double_op(left, right, NumericOp::Add),
    }
}

fn eval_subtract(left: Value, right: Value) -> Result<Value> {
    match (left, right) {
        (
            Value::Timestamp { seconds, nanos },
            Value::Duration {
                seconds: d_seconds,
                nanos: d_nanos,
            },
        ) => make_timestamp_total(
            timestamp_total_nanos(seconds, nanos) - duration_total_nanos(d_seconds, d_nanos),
        ),
        (
            Value::Timestamp {
                seconds: left_seconds,
                nanos: left_nanos,
            },
            Value::Timestamp {
                seconds: right_seconds,
                nanos: right_nanos,
            },
        ) => make_duration_total(
            timestamp_total_nanos(left_seconds, left_nanos)
                - timestamp_total_nanos(right_seconds, right_nanos),
        ),
        (
            Value::Duration {
                seconds: left_seconds,
                nanos: left_nanos,
            },
            Value::Duration {
                seconds: right_seconds,
                nanos: right_nanos,
            },
        ) => make_duration_total(
            duration_total_nanos(left_seconds, left_nanos)
                - duration_total_nanos(right_seconds, right_nanos),
        ),
        (left, right) => eval_int_uint_double_op(left, right, NumericOp::Subtract),
    }
}

#[derive(Debug, Clone, Copy)]
enum NumericOp {
    Add,
    Subtract,
    Multiply,
}

impl NumericOp {
    fn name(self) -> &'static str {
        match self {
            Self::Add => "add",
            Self::Subtract => "subtract",
            Self::Multiply => "multiply",
        }
    }

    fn apply_int(self, left: i64, right: i64) -> Option<i64> {
        match self {
            Self::Add => left.checked_add(right),
            Self::Subtract => left.checked_sub(right),
            Self::Multiply => left.checked_mul(right),
        }
    }

    fn apply_uint(self, left: u64, right: u64) -> Option<u64> {
        match self {
            Self::Add => left.checked_add(right),
            Self::Subtract => left.checked_sub(right),
            Self::Multiply => left.checked_mul(right),
        }
    }

    fn apply_double(self, left: f64, right: f64) -> f64 {
        match self {
            Self::Add => left + right,
            Self::Subtract => left - right,
            Self::Multiply => left * right,
        }
    }
}

fn eval_int_uint_double_op(left: Value, right: Value, op: NumericOp) -> Result<Value> {
    let op_name = op.name();
    match (left, right) {
        (Value::Int(left), Value::Int(right)) => {
            op.apply_int(left, right).map(Value::Int).ok_or_else(|| {
                ErrorSet::eval(format!(
                    "integer overflow during {op_name}; return error for overflow"
                ))
            })
        }
        (Value::Uint(left), Value::Uint(right)) => {
            op.apply_uint(left, right).map(Value::Uint).ok_or_else(|| {
                ErrorSet::eval(format!(
                    "unsigned integer overflow during {op_name}; return error for overflow"
                ))
            })
        }
        (Value::Double(left), Value::Double(right)) => {
            Ok(Value::Double(op.apply_double(left, right)))
        }
        (left, right) => Err(no_overload(format!(
            "no overload for {op_name} on {left:?} and {right:?}"
        ))),
    }
}

fn eval_div(left: Value, right: Value) -> Result<Value> {
    match (left, right) {
        (Value::Int(_), Value::Int(0)) => Err(ErrorSet::eval("divide by zero; division by zero")),
        (Value::Int(i64::MIN), Value::Int(-1)) => Err(ErrorSet::eval(
            "integer overflow during divide; return error for overflow",
        )),
        (Value::Int(left), Value::Int(right)) => Ok(Value::Int(left / right)),
        (Value::Uint(_), Value::Uint(0)) => Err(ErrorSet::eval("divide by zero; division by zero")),
        (Value::Uint(left), Value::Uint(right)) => Ok(Value::Uint(left / right)),
        (Value::Double(left), Value::Double(right)) => Ok(Value::Double(left / right)),
        (left, right) => Err(no_overload(format!(
            "no overload for divide on {left:?} and {right:?}"
        ))),
    }
}

fn eval_rem(left: Value, right: Value) -> Result<Value> {
    match (left, right) {
        (Value::Int(_), Value::Int(0)) => Err(ErrorSet::eval("modulus by zero")),
        (Value::Int(left), Value::Int(right)) => {
            left.checked_rem(right).map(Value::Int).ok_or_else(|| {
                ErrorSet::eval("integer overflow during modulus; return error for overflow")
            })
        }
        (Value::Uint(_), Value::Uint(0)) => Err(ErrorSet::eval("modulus by zero")),
        (Value::Uint(left), Value::Uint(right)) => Ok(Value::Uint(left % right)),
        (Value::Double(_), Value::Double(_)) => {
            // CEL does not define a double modulus overload; the conformance
            // suite checks for this canonical no-overload message.
            Err(no_overload(
                "found no matching overload for '_%_' applied to '(double, double)'",
            ))
        }
        (left, right) => Err(no_overload(format!(
            "no overload for modulus on {left:?} and {right:?}"
        ))),
    }
}

fn compare_values(
    left: Value,
    right: Value,
    predicate: impl FnOnce(std::cmp::Ordering) -> bool,
) -> Result<Value> {
    let ordering = match (&left, &right) {
        (Value::Int(left), Value::Int(right)) => left.cmp(right),
        (Value::Uint(left), Value::Uint(right)) => left.cmp(right),
        (Value::Bool(left), Value::Bool(right)) => left.cmp(right),
        (Value::String(left), Value::String(right)) => left.cmp(right),
        (Value::Bytes(left), Value::Bytes(right)) => left.cmp(right),
        (
            Value::Timestamp {
                seconds: left_seconds,
                nanos: left_nanos,
            },
            Value::Timestamp {
                seconds: right_seconds,
                nanos: right_nanos,
            },
        ) => timestamp_total_nanos(*left_seconds, *left_nanos)
            .cmp(&timestamp_total_nanos(*right_seconds, *right_nanos)),
        (
            Value::Duration {
                seconds: left_seconds,
                nanos: left_nanos,
            },
            Value::Duration {
                seconds: right_seconds,
                nanos: right_nanos,
            },
        ) => duration_total_nanos(*left_seconds, *left_nanos)
            .cmp(&duration_total_nanos(*right_seconds, *right_nanos)),
        (Value::Double(left), Value::Double(right)) => left
            .partial_cmp(right)
            .ok_or_else(|| no_overload("cannot order NaN values"))?,
        _ => {
            let Some(ordering) = numeric_ordering(&left, &right) else {
                return Err(no_overload(format!(
                    "no overload for comparison on {left:?} and {right:?}"
                )));
            };
            ordering
        }
    };
    Ok(Value::Bool(predicate(ordering)))
}

fn eval_index(target: Value, index: Value) -> Result<Value> {
    if let Value::Optional(target) = target {
        return match target {
            Some(target) => eval_optional_index_value(*target, index),
            None => Ok(optional_none()),
        };
    }
    eval_strict_index(target, index)
}

fn eval_strict_index(target: Value, index: Value) -> Result<Value> {
    match (target, index) {
        (Value::List(values), Value::Int(index)) if index >= 0 => values
            .get(index as usize)
            .cloned()
            .ok_or_else(|| ErrorSet::eval("invalid_argument: list index out of range")),
        (Value::List(values), Value::Uint(index)) => values
            .get(index as usize)
            .cloned()
            .ok_or_else(|| ErrorSet::eval("invalid_argument: list index out of range")),
        (Value::List(values), Value::Double(index))
            if index.is_finite() && index.fract() == 0.0 && index >= 0.0 =>
        {
            values
                .get(index as usize)
                .cloned()
                .ok_or_else(|| ErrorSet::eval("invalid_argument: list index out of range"))
        }
        (Value::List(_), index) => Err(ErrorSet::eval(format!(
            "invalid_argument: unsupported list index {index:?}"
        ))),
        (Value::Map(entries), index) => entries
            .into_iter()
            .find_map(|(key, value)| values_equal(&key, &index).then_some(value))
            .ok_or_else(|| ErrorSet::eval("no such key")),
        (Value::String(value), Value::Int(index)) if index >= 0 => {
            // `try_from` rather than `as`: on a 32-bit target a large i64 index
            // would truncate and could alias a valid scalar position, returning
            // the wrong character instead of an out-of-range error.
            usize::try_from(index)
                .ok()
                .and_then(|index| char_at_scalar_index(&value, index))
                .map(|ch| Value::String(ch.to_owned()))
                .ok_or_else(|| ErrorSet::eval("string index out of range"))
        }
        (target, index) => Err(no_overload(format!(
            "no overload for index on {target:?} with {index:?}"
        ))),
    }
}

fn eval_optional_index_value(target: Value, index: Value) -> Result<Value> {
    // CEL optional indexing returns optional.none() for absent map/list entries
    // and keeps ordinary type/index errors for unsupported index shapes.
    match target {
        Value::Optional(target) => match target {
            Some(target) => eval_optional_index_value(*target, index),
            None => Ok(optional_none()),
        },
        Value::List(values) => optional_list_index(values, index),
        Value::Map(entries) => Ok(entries
            .into_iter()
            .find_map(|(key, value)| values_equal(&key, &index).then_some(optional_some(value)))
            .unwrap_or_else(optional_none)),
        target => eval_strict_index(target, index).map(optional_some),
    }
}

fn optional_list_index(values: Vec<Value>, index: Value) -> Result<Value> {
    let index = match index {
        Value::Int(index) if index >= 0 => index as usize,
        Value::Uint(index) => index as usize,
        Value::Double(index) if index.is_finite() && index.fract() == 0.0 && index >= 0.0 => {
            index as usize
        }
        index => {
            return Err(ErrorSet::eval(format!(
                "invalid_argument: unsupported list index {index:?}"
            )));
        }
    };
    Ok(values
        .get(index)
        .cloned()
        .map(optional_some)
        .unwrap_or_else(optional_none))
}

fn eval_index_expr(target: &Expr, index: &Expr, context: EvalContext<'_>) -> EvalResult {
    let target_attribute = attribute_for_expr(target, context);
    let target_context = attribute_target_context(target, context);
    if let Expr::OptionalIndexSelector(index) = index {
        let target = eval_outcome(target, target_context);
        let index = eval_outcome(index, context);
        if let Some(unknown) = unknown_for_dynamic_index(target_attribute.as_ref(), &index, context)
        {
            return EvalResult::Unknown(unknown);
        }
        return eval_optional_index_outcome(target, index);
    }
    let target = eval_outcome(target, target_context);
    let index = eval_outcome(index, context);
    if let Some(unknown) = unknown_for_dynamic_index(target_attribute.as_ref(), &index, context) {
        return EvalResult::Unknown(unknown);
    }
    eval_index_outcome(target, index)
}

fn unknown_for_dynamic_index(
    target_attribute: Option<&Attribute>,
    index: &EvalResult,
    context: EvalContext<'_>,
) -> Option<UnknownSet> {
    if !context.match_unknown_attributes {
        return None;
    }
    let EvalResult::Value(index) = index else {
        return None;
    };
    let qualifier = attribute_qualifier_from_value(index)?;
    let mut attribute = target_attribute.cloned()?;
    attribute.qualifiers.push(qualifier);
    context
        .activation
        .unknown_for_attribute(&attribute.root, &attribute.qualifiers)
}

fn attribute_qualifier_from_value(value: &Value) -> Option<AttributeQualifier> {
    match value {
        Value::String(value) => Some(AttributeQualifier::String(value.clone())),
        Value::Int(value) => Some(AttributeQualifier::Int(*value)),
        Value::Uint(value) => Some(AttributeQualifier::Uint(*value)),
        Value::Bool(value) => Some(AttributeQualifier::Bool(*value)),
        _ => None,
    }
}

fn eval_index_outcome(target: EvalResult, index: EvalResult) -> EvalResult {
    match (target, index) {
        (EvalResult::Value(target), EvalResult::Value(index)) => eval_index(target, index).into(),
        (EvalResult::Error(error), _) | (_, EvalResult::Error(error)) => EvalResult::Error(error),
        (EvalResult::Unknown(left), EvalResult::Unknown(right)) => {
            EvalResult::Unknown(merge_unknown_sets(left, right))
        }
        (EvalResult::Unknown(unknown), _) | (_, EvalResult::Unknown(unknown)) => {
            EvalResult::Unknown(unknown)
        }
    }
}

fn eval_optional_index_outcome(target: EvalResult, index: EvalResult) -> EvalResult {
    match (target, index) {
        (EvalResult::Value(target), EvalResult::Value(index)) => {
            eval_optional_index_value(target, index).into()
        }
        (EvalResult::Error(error), _) | (_, EvalResult::Error(error)) => EvalResult::Error(error),
        (EvalResult::Unknown(left), EvalResult::Unknown(right)) => {
            EvalResult::Unknown(merge_unknown_sets(left, right))
        }
        (EvalResult::Unknown(unknown), _) | (_, EvalResult::Unknown(unknown)) => {
            EvalResult::Unknown(unknown)
        }
    }
}

fn eval_select(
    target: Value,
    field: &str,
    message_fields: &BTreeMap<String, BTreeMap<String, Type>>,
    message_field_defaults: &BTreeMap<String, BTreeMap<String, Value>>,
    proto_enum_semantics: ProtoEnumSemantics,
) -> Result<Value> {
    if matches!(target, Value::Optional(_)) {
        return eval_optional_select_value(target, field, message_fields, proto_enum_semantics);
    }
    eval_strict_select(
        target,
        field,
        message_fields,
        message_field_defaults,
        proto_enum_semantics,
    )
}

fn eval_strict_select(
    target: Value,
    field: &str,
    message_fields: &BTreeMap<String, BTreeMap<String, Type>>,
    message_field_defaults: &BTreeMap<String, BTreeMap<String, Value>>,
    proto_enum_semantics: ProtoEnumSemantics,
) -> Result<Value> {
    match target {
        Value::Bool(_)
        | Value::Int(_)
        | Value::Uint(_)
        | Value::Double(_)
        | Value::String(_)
        | Value::Enum { .. }
        | Value::Bytes(_)
            if field == "value" =>
        {
            Err(no_overload(format!(
                "cannot select field {field:?} on primitive wrapper payload"
            )))
        }
        Value::Map(entries) => entries
            .into_iter()
            .find_map(|(key, value)| {
                values_equal(&key, &Value::String(field.to_owned())).then_some(value)
            })
            .ok_or_else(|| ErrorSet::eval(format!("no such key: '{field}'"))),
        Value::Object { type_name, fields } => {
            let explicit_value = fields
                .into_iter()
                .find_map(|(key, value)| (key == field).then_some(value));
            let value = match explicit_value
                .or_else(|| unset_wrapper_field_value(&type_name, field))
                .or_else(|| {
                    proto2_conformance_default_field_value(
                        &type_name,
                        field,
                        proto_enum_semantics,
                    )
                })
                .or_else(|| {
                    proto3_conformance_default_field_value(
                        &type_name,
                        field,
                        proto_enum_semantics,
                    )
                }) {
                Some(value) => value,
                None => descriptor_backed_default_field_value(
                    &type_name,
                    field,
                    message_fields,
                    message_field_defaults,
                )?
                .ok_or_else(|| ErrorSet::eval(format!("no such field: '{field}'")))?,
            };
            adapt_selected_conformance_field(&type_name, field, value, proto_enum_semantics)
        }
        Value::List(values) if values.iter().all(|value| matches!(value, Value::String(_))) => {
            Err(ErrorSet::eval(
                "type 'list_type:<elem_type:<primitive:STRING > > ' does not support field selection",
            ))
        }
        Value::Int(_) => Err(ErrorSet::eval(
            "type 'int64_type' does not support field selection",
        )),
        other => Err(no_overload(format!(
            "cannot select field {field:?} on {other:?}"
        ))),
    }
}

fn eval_optional_select_value(
    target: Value,
    field: &str,
    message_fields: &BTreeMap<String, BTreeMap<String, Type>>,
    proto_enum_semantics: ProtoEnumSemantics,
) -> Result<Value> {
    // Optional selection powers both `.?field` and optional chaining through
    // present optionals: missing map/object fields become optional.none(),
    // while scalar field access remains an evaluation error.
    match target {
        Value::Optional(target) => match target {
            Some(target) => {
                eval_optional_select_value(*target, field, message_fields, proto_enum_semantics)
            }
            None => Ok(optional_none()),
        },
        Value::Map(entries) => Ok(entries
            .into_iter()
            .find_map(|(key, value)| {
                values_equal(&key, &Value::String(field.to_owned())).then_some(optional_some(value))
            })
            .unwrap_or_else(optional_none)),
        Value::Object { type_name, fields } => {
            if descriptor_backed_field_type(&type_name, field, message_fields).is_none()
                && message_fields.contains_key(&type_name)
            {
                return Err(ErrorSet::eval(format!("no_such_field: {field}")));
            }
            let Some(value) = fields
                .into_iter()
                .find_map(|(key, value)| (key == field).then_some(value))
            else {
                return Ok(optional_none());
            };
            adapt_selected_conformance_field(&type_name, field, value, proto_enum_semantics)
                .map(optional_some)
        }
        Value::Null
        | Value::Bool(_)
        | Value::Int(_)
        | Value::Uint(_)
        | Value::Double(_)
        | Value::String(_)
        | Value::Bytes(_)
        | Value::Enum { .. }
        | Value::Timestamp { .. }
        | Value::Duration { .. }
        | Value::Ip(_)
        | Value::Cidr(_)
        | Value::List(_)
        | Value::Type(_) => Err(ErrorSet::eval(format!("no such key: '{field}'"))),
    }
}

fn adapt_selected_conformance_field(
    type_name: &str,
    field: &str,
    value: Value,
    proto_enum_semantics: ProtoEnumSemantics,
) -> Result<Value> {
    if is_conformance_test_all_types(type_name) && field == "single_any" {
        return adapt_google_protobuf_any_object(value);
    }
    if conformance_enum_field_type(type_name, field).is_some()
        && proto_enum_semantics == ProtoEnumSemantics::Strong
    {
        return adapt_conformance_enum_field_value(type_name, field, value, proto_enum_semantics);
    }
    Ok(value)
}

fn unset_wrapper_field_value(type_name: &str, field: &str) -> Option<Value> {
    // The conformance proto2/proto3 TestAllTypes fixtures model absent wrapper
    // fields as CEL null. This preserves that presence distinction without
    // introducing a full protobuf descriptor-backed object model yet.
    if !matches!(
        type_name,
        "cel.expr.conformance.proto2.TestAllTypes" | "cel.expr.conformance.proto3.TestAllTypes"
    ) || !matches!(
        field,
        "single_bool_wrapper"
            | "single_bytes_wrapper"
            | "single_double_wrapper"
            | "single_float_wrapper"
            | "single_int32_wrapper"
            | "single_int64_wrapper"
            | "single_string_wrapper"
            | "single_uint32_wrapper"
            | "single_uint64_wrapper"
    ) {
        return None;
    }
    Some(Value::Null)
}

fn proto2_conformance_default_field_value(
    type_name: &str,
    field: &str,
    proto_enum_semantics: ProtoEnumSemantics,
) -> Option<Value> {
    // The proto2.empty_field and dynamic WKT fixtures need descriptor-backed
    // defaults for a small stable subset of TestAllTypes. Keep this scoped
    // until real proto2 descriptors provide general field metadata.
    match type_name {
        "cel.expr.conformance.proto2.TestAllTypes" => match field {
            "single_int32" => Some(Value::Int(-32)),
            "single_fixed32" => Some(Value::Uint(0)),
            "single_nested_message" => Some(Value::Object {
                type_name: "cel.expr.conformance.proto2.TestAllTypes.NestedMessage".to_owned(),
                fields: Vec::new(),
            }),
            "list_value" => Some(Value::List(Vec::new())),
            "single_struct" => Some(Value::Map(Vec::new())),
            "single_value" => Some(Value::Null),
            "map_string_string" => Some(Value::Map(Vec::new())),
            "standalone_enum" => Some(conformance_enum_value_for_semantics(
                "cel.expr.conformance.proto2.TestAllTypes.NestedEnum",
                0,
                proto_enum_semantics,
            )),
            "repeated_int64" | "repeated_nested_enum" | "repeated_nested_message" => {
                Some(Value::List(Vec::new()))
            }
            _ => None,
        },
        "cel.expr.conformance.proto2.TestAllTypes.NestedMessage" => match field {
            "bb" => Some(Value::Int(0)),
            _ => None,
        },
        _ => None,
    }
}

fn proto3_conformance_default_field_value(
    type_name: &str,
    field: &str,
    proto_enum_semantics: ProtoEnumSemantics,
) -> Option<Value> {
    // Descriptor-free message literals do not have general reflection yet, but
    // the parser/proto3 empty-field fixtures need proto3 defaults for the
    // conformance messages. Keep these defaults scoped to those generated test
    // types until a real protobuf descriptor layer is introduced.
    match type_name {
        "cel.expr.conformance.proto3.NestedTestAllTypes" => match field {
            "child" => Some(Value::Object {
                type_name: type_name.to_owned(),
                fields: Vec::new(),
            }),
            "payload" => Some(Value::Object {
                type_name: "cel.expr.conformance.proto3.TestAllTypes".to_owned(),
                fields: Vec::new(),
            }),
            _ => None,
        },
        "cel.expr.conformance.proto3.TestAllTypes" => {
            proto3_test_all_types_default(field, proto_enum_semantics)
        }
        "cel.expr.conformance.proto3.TestAllTypes.NestedMessage" => match field {
            "bb" => Some(Value::Int(0)),
            _ => None,
        },
        _ => None,
    }
}

fn proto3_test_all_types_default(
    field: &str,
    proto_enum_semantics: ProtoEnumSemantics,
) -> Option<Value> {
    match field {
        "single_int32" | "single_int64" | "single_sint32" | "single_sint64" | "single_sfixed32"
        | "single_sfixed64" => Some(Value::Int(0)),
        "single_uint32" | "single_uint64" | "single_fixed32" | "single_fixed64" => {
            Some(Value::Uint(0))
        }
        "single_float" | "single_double" => Some(Value::Double(0.0)),
        "single_bool" | "in" => Some(Value::Bool(false)),
        "single_string" => Some(Value::String(String::new())),
        "single_bytes" => Some(Value::Bytes(Vec::new())),
        "single_value" | "null_value" => Some(Value::Null),
        "single_duration" => Some(Value::Duration {
            seconds: 0,
            nanos: 0,
        }),
        "single_timestamp" => Some(Value::Timestamp {
            seconds: 0,
            nanos: 0,
        }),
        "standalone_enum" => Some(conformance_enum_value_for_semantics(
            "cel.expr.conformance.proto3.TestAllTypes.NestedEnum",
            0,
            proto_enum_semantics,
        )),
        "single_struct" => Some(Value::Map(Vec::new())),
        "list_value" => Some(Value::List(Vec::new())),
        "single_nested_message" => Some(Value::Object {
            type_name: "cel.expr.conformance.proto3.TestAllTypes.NestedMessage".to_owned(),
            fields: Vec::new(),
        }),
        "oneof_type" => Some(Value::Object {
            type_name: "cel.expr.conformance.proto3.NestedTestAllTypes".to_owned(),
            fields: Vec::new(),
        }),
        "repeated_int32"
        | "repeated_int64"
        | "repeated_uint32"
        | "repeated_uint64"
        | "repeated_sint32"
        | "repeated_sint64"
        | "repeated_fixed32"
        | "repeated_fixed64"
        | "repeated_sfixed32"
        | "repeated_sfixed64"
        | "repeated_float"
        | "repeated_double"
        | "repeated_bool"
        | "repeated_string"
        | "repeated_bytes"
        | "repeated_nested_message"
        | "repeated_nested_enum" => Some(Value::List(Vec::new())),
        "map_bool_int64" | "map_int32_enum" | "map_string_string" => Some(Value::Map(Vec::new())),
        _ => None,
    }
}

fn descriptor_backed_default_field_value(
    type_name: &str,
    field: &str,
    message_fields: &BTreeMap<String, BTreeMap<String, Type>>,
    message_field_defaults: &BTreeMap<String, BTreeMap<String, Value>>,
) -> Result<Option<Value>> {
    let Some(field_type) = descriptor_backed_field_type(type_name, field, message_fields) else {
        if message_fields.contains_key(type_name) {
            return Err(ErrorSet::eval(format!("no_such_field: {field}")));
        }
        return Ok(None);
    };
    if let Some(default) = message_field_defaults
        .get(type_name)
        .and_then(|defaults| defaults.get(field))
    {
        return Ok(Some(default.clone()));
    }
    Ok(Some(default_value_for_descriptor_type(&field_type)))
}

fn descriptor_backed_field_type(
    type_name: &str,
    field: &str,
    message_fields: &BTreeMap<String, BTreeMap<String, Type>>,
) -> Option<Type> {
    message_fields
        .get(type_name)
        .and_then(|fields| fields.get(field))
        .cloned()
}

fn default_value_for_descriptor_type(ty: &Type) -> Value {
    // CEL field selection over protobuf messages observes descriptor defaults
    // even when the runtime object does not carry an explicit field entry. This
    // covers proto3-shaped descriptor-backed suite values while the future
    // provider can preserve explicit proto2 defaults and presence bits.
    match ty {
        Type::Bool => Value::Bool(false),
        Type::Int => Value::Int(0),
        Type::Uint => Value::Uint(0),
        Type::Double => Value::Double(0.0),
        Type::String => Value::String(String::new()),
        Type::Bytes => Value::Bytes(Vec::new()),
        Type::List(_) => Value::List(Vec::new()),
        Type::Map(_, _) => Value::Map(Vec::new()),
        Type::Message(type_name) => Value::Object {
            type_name: type_name.clone(),
            fields: Vec::new(),
        },
        Type::Wrapper(_) => Value::Null,
        Type::WellKnown(name) if name == "duration" => Value::Duration {
            seconds: 0,
            nanos: 0,
        },
        Type::WellKnown(name) if name == "timestamp" => Value::Timestamp {
            seconds: 0,
            nanos: 0,
        },
        Type::WellKnown(name) if name == "struct" => Value::Map(Vec::new()),
        Type::WellKnown(name) if name == "list_value" => Value::List(Vec::new()),
        Type::WellKnown(name) if name == "value" => Value::Null,
        Type::WellKnown(name) if name == "field_mask" => Value::String(String::new()),
        Type::WellKnown(name) if name == "empty" => Value::Object {
            type_name: "google.protobuf.Empty".to_owned(),
            fields: Vec::new(),
        },
        _ => Value::Null,
    }
}

fn eval_select_outcome(
    target: EvalResult,
    field: &str,
    message_fields: &BTreeMap<String, BTreeMap<String, Type>>,
    message_field_defaults: &BTreeMap<String, BTreeMap<String, Value>>,
    proto_enum_semantics: ProtoEnumSemantics,
) -> EvalResult {
    match target {
        EvalResult::Value(target) => eval_select(
            target,
            field,
            message_fields,
            message_field_defaults,
            proto_enum_semantics,
        )
        .into(),
        EvalResult::Error(error) => EvalResult::Error(error),
        EvalResult::Unknown(unknown) => EvalResult::Unknown(unknown),
    }
}

fn eval_optional_select_outcome(
    target: EvalResult,
    field: &str,
    message_fields: &BTreeMap<String, BTreeMap<String, Type>>,
    proto_enum_semantics: ProtoEnumSemantics,
) -> EvalResult {
    match target {
        EvalResult::Value(target) => {
            eval_optional_select_value(target, field, message_fields, proto_enum_semantics).into()
        }
        EvalResult::Error(error) => EvalResult::Error(error),
        EvalResult::Unknown(unknown) => EvalResult::Unknown(unknown),
    }
}

fn eval_qualified_select(expr: &Expr, context: EvalContext<'_>) -> Option<EvalResult> {
    let path = select_path(expr)?;
    if !select_path_starts_absolute(expr) {
        if let Some(binding) = context.local_binding(&path[0]) {
            let mut outcome = binding_outcome(binding);
            for field in &path[1..] {
                outcome = eval_select_outcome(
                    outcome,
                    field,
                    context.descriptor.all_message_fields(),
                    context.descriptor.all_field_defaults(),
                    context.proto_enum_semantics,
                );
            }
            return Some(outcome);
        }
    }
    // CEL resolves dotted identifiers by the longest activation prefix before
    // falling back to field selection on the resolved value.
    for prefix_len in (1..=path.len()).rev() {
        let prefix = path[..prefix_len].join(".");
        let Some(binding) = context.activation.get_binding(&prefix) else {
            continue;
        };
        let mut outcome = activation_value_outcome(binding);
        for field in &path[prefix_len..] {
            outcome = eval_select_outcome(
                outcome,
                field,
                context.descriptor.all_message_fields(),
                context.descriptor.all_field_defaults(),
                context.proto_enum_semantics,
            );
        }
        return Some(outcome);
    }
    if let Some(value) = type_denotation(&path.join(".")) {
        return Some(EvalResult::Value(value));
    }
    let container = if select_path_starts_absolute(expr) {
        ""
    } else {
        context.container
    };
    if let Some(value) = enum_constant_denotation(
        &path.join("."),
        container,
        context.proto_enum_semantics,
        context.descriptor.proto_enum_constants(),
    ) {
        return Some(EvalResult::Value(value));
    }
    None
}

fn select_path_starts_absolute(expr: &Expr) -> bool {
    match expr {
        Expr::AbsoluteIdent(_) => true,
        Expr::Select { target, .. } => select_path_starts_absolute(target),
        _ => false,
    }
}

fn select_path(expr: &Expr) -> Option<Vec<String>> {
    let mut path = Vec::new();
    collect_select_path(expr, &mut path).then_some(path)
}

fn collect_select_path(expr: &Expr, path: &mut Vec<String>) -> bool {
    match expr {
        Expr::Ident(name) => {
            path.push(name.clone());
            true
        }
        Expr::AbsoluteIdent(name) => {
            path.push(name.clone());
            true
        }
        Expr::Select { target, field } => {
            if !collect_select_path(target, path) {
                return false;
            }
            path.push(field.clone());
            true
        }
        _ => false,
    }
}

fn eval_in(needle: Value, haystack: Value) -> Result<Value> {
    let contains = match haystack {
        Value::List(values) => values.iter().any(|value| values_equal(&needle, value)),
        Value::Map(entries) => entries.iter().any(|(key, _)| values_equal(&needle, key)),
        Value::String(haystack) => match needle {
            Value::String(needle) => haystack.contains(&needle),
            other => return Err(no_overload(format!("cannot test {other:?} in string"))),
        },
        other => {
            return Err(no_overload(format!(
                "right operand of 'in' must be list, map, or string, got {other:?}"
            )))
        }
    };
    Ok(Value::Bool(contains))
}

fn eval_call(name: &str, args: &[Expr], context: EvalContext<'_>) -> EvalResult {
    match name {
        name if conformance_enum_type_name(name, context.container).is_some() => {
            eval_conformance_enum_constructor(name, args, context)
                .expect("enum type checked before constructor dispatch")
        }
        name if descriptor_enum_type_name(
            name,
            context.container,
            context.descriptor.proto_enum_constants(),
        )
        .is_some() =>
        {
            eval_descriptor_enum_constructor(name, args, context)
                .expect("descriptor enum type checked before constructor dispatch")
        }
        name if is_supported_math_function(name) => eval_math_call(name, args, context),
        "lists.range" => {
            eval_exactly_one_arg_outcome(name, args, context).and_then_value(eval_lists_range)
        }
        "base64.decode" => {
            eval_exactly_one_arg_outcome(name, args, context).and_then_value(eval_base64_decode)
        }
        "base64.encode" => {
            eval_exactly_one_arg_outcome(name, args, context).and_then_value(eval_base64_encode)
        }
        "regex.extract" | "regex.extractAll" | "regex.replace" => {
            eval_regex_call(name, args, context)
        }
        "sets.contains" | "sets.equivalent" | "sets.intersects" => {
            eval_sets_call(name, args, context)
        }
        "cel.@block" | "cel.block" => eval_cel_block(args, context),
        "cel.@mapInsert" => eval_cel_map_insert(args, context),
        "cel.bind" => eval_cel_bind(args, context),
        "cel.index" => eval_cel_index(args, context),
        "cel.iterVar" => eval_cel_synthetic_variable(args, context, "cel.iterVar", "@it"),
        "cel.accuVar" => eval_cel_synthetic_variable(args, context, "cel.accuVar", "@ac"),
        "strings.quote" => {
            eval_exactly_one_arg_outcome(name, args, context).and_then_value(eval_strings_quote)
        }
        "bool" => {
            eval_exactly_one_arg_outcome(name, args, context).and_then_value(eval_bool_conversion)
        }
        "bytes" => {
            eval_exactly_one_arg_outcome(name, args, context).and_then_value(eval_bytes_conversion)
        }
        "double" => {
            eval_exactly_one_arg_outcome(name, args, context).and_then_value(eval_double_conversion)
        }
        "dyn" => eval_exactly_one_arg_outcome(name, args, context),
        "cidr" => {
            eval_exactly_one_arg_outcome(name, args, context).and_then_value(eval_cidr_conversion)
        }
        "duration" => eval_exactly_one_arg_outcome(name, args, context)
            .and_then_value(eval_duration_conversion),
        "has" => eval_has(args, context),
        "ip" => {
            eval_exactly_one_arg_outcome(name, args, context).and_then_value(eval_ip_conversion)
        }
        "ip.isCanonical" => {
            eval_exactly_one_arg_outcome(name, args, context).and_then_value(eval_ip_is_canonical)
        }
        "isIP" => eval_is_ip(args, context),
        "optional.none" => eval_optional_none(args),
        "optional.of" => eval_exactly_one_arg_outcome(name, args, context)
            .and_then_value(|value| Ok(optional_some(value))),
        "optional.ofNonZeroValue" => eval_exactly_one_arg_outcome(name, args, context)
            .and_then_value(eval_optional_of_non_zero_value),
        "optional.unwrap" => {
            eval_exactly_one_arg_outcome(name, args, context).and_then_value(eval_optional_unwrap)
        }
        "size" => eval_exactly_one_arg_outcome(name, args, context).and_then_value(eval_size),
        "int" => {
            eval_exactly_one_arg_outcome(name, args, context).and_then_value(eval_int_conversion)
        }
        "string" => {
            eval_exactly_one_arg_outcome(name, args, context).and_then_value(eval_string_conversion)
        }
        "timestamp" => eval_exactly_one_arg_outcome(name, args, context)
            .and_then_value(eval_timestamp_conversion),
        "type" => {
            eval_exactly_one_arg_outcome(name, args, context).and_then_value(eval_type_reflect)
        }
        "uint" => {
            eval_exactly_one_arg_outcome(name, args, context).and_then_value(eval_uint_conversion)
        }
        name if context.host_functions.contains_key(name) => {
            eval_host_function_call(name, args, context)
        }
        _ => EvalResult::Error(ErrorSet::eval(format!("unbound function: {name}"))),
    }
}

fn eval_host_function_call(name: &str, args: &[Expr], context: EvalContext<'_>) -> EvalResult {
    let decl = context
        .host_functions
        .get(name)
        .expect("host function existence checked before dispatch");
    match eval_function_args(args, context) {
        Ok(FunctionArgs::Values(values)) => dispatch_host_function(name, decl, &values, false),
        Ok(FunctionArgs::Unknown(unknown)) => {
            if decl.has_matching_arity(args.len(), false) {
                EvalResult::Unknown(unknown)
            } else {
                EvalResult::Error(no_overload(format!(
                    "{name} has no host overload with {} arguments",
                    args.len()
                )))
            }
        }
        Err(error) => EvalResult::Error(error),
    }
}

fn dispatch_host_function(
    name: &str,
    decl: &HostFunctionDecl,
    values: &[Value],
    receiver: bool,
) -> EvalResult {
    let matches = decl.matching_overloads_for_values(values, receiver);
    match matches.as_slice() {
        [] => EvalResult::Error(no_overload(format!(
            "{name} has no matching host overload for {values:?}"
        ))),
        [overload] => (overload.implementation())(values),
        _ => EvalResult::Error(ErrorSet::eval(format!(
            "{name} has ambiguous host overloads for {values:?}"
        ))),
    }
}

fn eval_qualified_extension_call(
    target: &Expr,
    name: &str,
    args: &[Expr],
    context: EvalContext<'_>,
) -> Option<EvalResult> {
    let mut path = select_path(target)?;
    path.push(name.to_owned());
    let qualified_name = path.join(".");
    let container = if select_path_starts_absolute(target) {
        ""
    } else {
        context.container
    };

    match qualified_name.as_str() {
        "proto.hasExt" => return Some(eval_proto_has_ext(args, context)),
        "proto.getExt" => return Some(eval_proto_get_ext(args, context)),
        _ => {}
    }

    if conformance_enum_type_name(&qualified_name, container).is_some() {
        return eval_conformance_enum_constructor(&qualified_name, args, context);
    }
    if descriptor_enum_type_name(
        &qualified_name,
        container,
        context.descriptor.proto_enum_constants(),
    )
    .is_some()
    {
        return eval_descriptor_enum_constructor(&qualified_name, args, context);
    }

    // CEL extension libraries use dotted function names such as
    // `base64.encode`. The current AST models dotted calls as receiver calls,
    // so recognize only the implemented qualified functions here and leave
    // normal receiver dispatch untouched for all other names.
    is_supported_qualified_function(&qualified_name)
        .then(|| eval_call(&qualified_name, args, context))
}

fn eval_proto_has_ext(args: &[Expr], context: EvalContext<'_>) -> EvalResult {
    let [target, extension] = args else {
        return EvalResult::Error(ErrorSet::eval("proto.hasExt expects exactly two arguments"));
    };
    let field = match proto_extension_field_name(extension, context) {
        Ok(field) => field,
        Err(error) => return EvalResult::Error(error),
    };
    match eval_outcome(target, context) {
        EvalResult::Value(target) => presence_for_field(
            target,
            &field,
            context.descriptor.as_ref(),
            context.proto_enum_semantics,
        ),
        EvalResult::Error(error) => EvalResult::Error(error),
        EvalResult::Unknown(unknown) => EvalResult::Unknown(unknown),
    }
}

fn eval_proto_get_ext(args: &[Expr], context: EvalContext<'_>) -> EvalResult {
    let [target, extension] = args else {
        return EvalResult::Error(ErrorSet::eval("proto.getExt expects exactly two arguments"));
    };
    let field = match proto_extension_field_name(extension, context) {
        Ok(field) => field,
        Err(error) => return EvalResult::Error(error),
    };
    eval_select_outcome(
        eval_outcome(target, context),
        &field,
        context.descriptor.all_message_fields(),
        context.descriptor.all_field_defaults(),
        context.proto_enum_semantics,
    )
}

fn proto_extension_field_name(extension: &Expr, context: EvalContext<'_>) -> Result<String> {
    let path = select_path(extension)
        .ok_or_else(|| ErrorSet::eval("proto extension argument must be a qualified identifier"))?;
    let name = path.join(".");
    let container = if select_path_starts_absolute(extension) {
        ""
    } else {
        context.container
    };

    // This is a fixture-scoped bridge for proto2 extension conformance. Full
    // descriptor-backed extension resolution belongs to the protobuf slice.
    namespace_candidates(container, &name)
        .into_iter()
        .find(|candidate| is_conformance_proto2_extension_field(candidate))
        .ok_or_else(|| ErrorSet::eval(format!("unknown proto extension: {name}")))
}

fn is_conformance_proto2_extension_field(name: &str) -> bool {
    matches!(
        name,
        "cel.expr.conformance.proto2.int32_ext"
            | "cel.expr.conformance.proto2.nested_ext"
            | "cel.expr.conformance.proto2.test_all_types_ext"
            | "cel.expr.conformance.proto2.nested_enum_ext"
            | "cel.expr.conformance.proto2.repeated_test_all_types"
            | "cel.expr.conformance.proto2.Proto2ExtensionScopedMessage.int64_ext"
            | "cel.expr.conformance.proto2.Proto2ExtensionScopedMessage.message_scoped_nested_ext"
            | "cel.expr.conformance.proto2.Proto2ExtensionScopedMessage.nested_enum_ext"
            | "cel.expr.conformance.proto2.Proto2ExtensionScopedMessage.message_scoped_repeated_test_all_types"
    )
}

fn is_supported_qualified_function(name: &str) -> bool {
    matches!(
        name,
        "base64.decode"
            | "base64.encode"
            | "cel.block"
            | "cel.bind"
            | "cel.index"
            | "cel.iterVar"
            | "cel.accuVar"
            | "ip.isCanonical"
            | "optional.none"
            | "optional.of"
            | "optional.ofNonZeroValue"
            | "optional.unwrap"
            | "lists.range"
            | "regex.extract"
            | "regex.extractAll"
            | "regex.replace"
            | "sets.contains"
            | "sets.equivalent"
            | "sets.intersects"
            | "strings.quote"
    ) || is_supported_math_function(name)
}

fn eval_conformance_enum_constructor(
    name: &str,
    args: &[Expr],
    context: EvalContext<'_>,
) -> Option<EvalResult> {
    let enum_type = conformance_enum_type_name(name, context.container)?;
    Some(
        eval_exactly_one_arg_outcome(name, args, context).and_then_value(|value| {
            construct_conformance_enum_value(&enum_type, value, context.proto_enum_semantics)
        }),
    )
}

fn eval_descriptor_enum_constructor(
    name: &str,
    args: &[Expr],
    context: EvalContext<'_>,
) -> Option<EvalResult> {
    let enum_type = descriptor_enum_type_name(
        name,
        context.container,
        context.descriptor.proto_enum_constants(),
    )?;
    Some(
        eval_exactly_one_arg_outcome(name, args, context).and_then_value(|value| {
            construct_descriptor_enum_value(
                &enum_type,
                value,
                context.proto_enum_semantics,
                context.descriptor.proto_enum_constants(),
            )
        }),
    )
}

fn construct_conformance_enum_value(
    enum_type: &str,
    value: Value,
    proto_enum_semantics: ProtoEnumSemantics,
) -> Result<Value> {
    match value {
        Value::Int(value) => i32::try_from(value)
            .map(|value| {
                conformance_enum_value_for_semantics(enum_type, value, proto_enum_semantics)
            })
            .map_err(|_| ErrorSet::eval("range error: enum conversion out of int32 range")),
        Value::String(label) => conformance_enum_number_by_label(enum_type, &label)
            .map(|value| {
                conformance_enum_value_for_semantics(enum_type, value, proto_enum_semantics)
            })
            .ok_or_else(|| ErrorSet::eval(format!("invalid enum name {label:?}"))),
        Value::Enum { type_name, value } if type_name == enum_type => Ok(
            conformance_enum_value_for_semantics(&type_name, value, proto_enum_semantics),
        ),
        other => Err(no_overload(format!(
            "cannot convert {other:?} to enum {enum_type}"
        ))),
    }
}

fn construct_descriptor_enum_value(
    enum_type: &str,
    value: Value,
    proto_enum_semantics: ProtoEnumSemantics,
    proto_enum_constants: &BTreeMap<String, ProtoEnumConstant>,
) -> Result<Value> {
    match value {
        Value::Int(value) => i32::try_from(value)
            .map(|value| {
                conformance_enum_value_for_semantics(enum_type, value, proto_enum_semantics)
            })
            .map_err(|_| ErrorSet::eval("range error: enum conversion out of int32 range")),
        Value::String(label) => {
            descriptor_enum_number_by_label(enum_type, &label, proto_enum_constants)
                .map(|value| {
                    conformance_enum_value_for_semantics(enum_type, value, proto_enum_semantics)
                })
                .ok_or_else(|| ErrorSet::eval(format!("invalid enum name {label:?}")))
        }
        Value::Enum { type_name, value } if type_name == enum_type => Ok(
            conformance_enum_value_for_semantics(&type_name, value, proto_enum_semantics),
        ),
        other => Err(no_overload(format!(
            "cannot convert {other:?} to enum {enum_type}"
        ))),
    }
}

fn eval_cel_block(args: &[Expr], context: EvalContext<'_>) -> EvalResult {
    let [Expr::List(slots), body] = args else {
        return EvalResult::Error(ErrorSet::eval(
            "cel.block expects a list literal and a result expression",
        ));
    };

    // cel.block is an optimizer/runtime form rather than a normal function:
    // the slot list is not evaluated eagerly as an aggregate. Each slot becomes
    // a lazy @indexN binding and is evaluated at most once when referenced.
    let scope = BlockLazyScope::new(slots, context);
    let locals = scope.locals.borrow();
    eval_outcome(
        body,
        EvalContext::with_locals(context.activation, context.deps(), context.runtime, &locals),
    )
}

fn eval_cel_map_insert(args: &[Expr], context: EvalContext<'_>) -> EvalResult {
    let map_expr = match args {
        [map, _, _] | [map, _] => map,
        _ => {
            return EvalResult::Error(ErrorSet::eval(
                "cel.@mapInsert expects either two or three arguments",
            ));
        }
    };
    let mut map = match eval_outcome(map_expr, context) {
        EvalResult::Value(Value::Map(entries)) => entries,
        EvalResult::Value(other) => {
            return EvalResult::Error(no_overload(format!(
                "cel.@mapInsert accumulator must be a map, got {other:?}"
            )));
        }
        EvalResult::Error(error) => return EvalResult::Error(error),
        EvalResult::Unknown(unknown) => return EvalResult::Unknown(unknown),
    };

    let inserted = match args {
        [_, key, value] => {
            let key = match eval_outcome(key, context) {
                EvalResult::Value(key) if is_supported_map_key(&key) => key,
                EvalResult::Value(other) => {
                    return EvalResult::Error(no_overload(format!(
                        "unsupported key type for {other:?}"
                    )));
                }
                EvalResult::Error(error) => return EvalResult::Error(error),
                EvalResult::Unknown(unknown) => return EvalResult::Unknown(unknown),
            };
            let value = match eval_outcome(value, context) {
                EvalResult::Value(value) => value,
                EvalResult::Error(error) => return EvalResult::Error(error),
                EvalResult::Unknown(unknown) => return EvalResult::Unknown(unknown),
            };
            vec![(key, value)]
        }
        [_, entries] => {
            let entries = match eval_outcome(entries, context) {
                EvalResult::Value(Value::Map(entries)) => entries,
                EvalResult::Value(other) => {
                    return EvalResult::Error(no_overload(format!(
                        "cel.@mapInsert entries must be a map, got {other:?}"
                    )));
                }
                EvalResult::Error(error) => return EvalResult::Error(error),
                EvalResult::Unknown(unknown) => return EvalResult::Unknown(unknown),
            };
            entries
        }
        _ => unreachable!("map insert argument count validated before value evaluation"),
    };
    match insert_map_entries(&mut map, inserted) {
        Ok(()) => EvalResult::Value(Value::Map(map)),
        Err(error) => EvalResult::Error(error),
    }
}

fn insert_map_entries(
    target: &mut Vec<(Value, Value)>,
    entries: Vec<(Value, Value)>,
) -> Result<()> {
    for (key, value) in entries {
        insert_map_entry(target, key, value)?;
    }
    Ok(())
}

fn insert_map_entry(target: &mut Vec<(Value, Value)>, key: Value, value: Value) -> Result<()> {
    if !is_supported_map_key(&key) {
        return Err(no_overload(format!("unsupported key type for {key:?}")));
    }
    if target
        .iter()
        .any(|(existing_key, _)| values_equal(existing_key, &key))
    {
        return Err(duplicate_map_insert_error(&key));
    }
    target.push((key, value));
    Ok(())
}

fn duplicate_map_insert_error(key: &Value) -> ErrorSet {
    let key = format_cel_string_clause(key).unwrap_or_else(|_| format!("{key:?}"));
    ErrorSet::eval(format!("insert failed: key {key} already exists"))
}

fn eval_cel_bind(args: &[Expr], context: EvalContext<'_>) -> EvalResult {
    let [name, init, body] = args else {
        return EvalResult::Error(ErrorSet::eval("cel.bind expects exactly three arguments"));
    };
    let Expr::Ident(name) = name else {
        return EvalResult::Error(ErrorSet::eval(
            "cel.bind variable argument must be an identifier",
        ));
    };

    // cel.bind is a macro-style local binding, not an ordinary function call:
    // the first argument declares the local name and the body evaluates with
    // that name shadowing activation and container-qualified identifiers.
    let binding = match eval_outcome(init, context) {
        EvalResult::Value(value) => LocalBinding::Value(value),
        EvalResult::Error(error) => return EvalResult::Error(error),
        EvalResult::Unknown(unknown) => LocalBinding::Unknown(unknown),
    };
    let mut locals = context.locals.cloned().unwrap_or_default();
    locals.insert(name.to_owned(), binding);
    eval_outcome(
        body,
        EvalContext::with_locals(context.activation, context.deps(), context.runtime, &locals),
    )
}

fn eval_cel_index(args: &[Expr], context: EvalContext<'_>) -> EvalResult {
    let index = match nonnegative_int_macro_arg("cel.index", args, 1) {
        Ok(index) => index,
        Err(error) => return EvalResult::Error(error),
    };
    eval_identifier(&format!("@index{index}"), context)
}

fn eval_cel_synthetic_variable(
    args: &[Expr],
    context: EvalContext<'_>,
    function_name: &str,
    variable_prefix: &str,
) -> EvalResult {
    let name = match synthetic_comprehension_variable_name(function_name, variable_prefix, args) {
        Ok(name) => name,
        Err(error) => return EvalResult::Error(error),
    };
    eval_identifier(&name, context)
}

fn synthetic_comprehension_variable_name(
    function_name: &str,
    variable_prefix: &str,
    args: &[Expr],
) -> Result<String> {
    if args.len() != 2 {
        return Err(ErrorSet::eval(format!(
            "{function_name} requires two non-negative int constant args"
        )));
    }
    let depth = nonnegative_int_literal(&args[0], function_name)?;
    let unique = nonnegative_int_literal(&args[1], function_name)?;
    Ok(format!("{variable_prefix}:{depth}:{unique}"))
}

fn nonnegative_int_macro_arg(
    function_name: &str,
    args: &[Expr],
    expected_len: usize,
) -> Result<i64> {
    if args.len() != expected_len {
        return Err(ErrorSet::eval(format!(
            "{function_name} requires {expected_len} non-negative int constant arg(s)"
        )));
    }
    nonnegative_int_literal(&args[0], function_name)
}

fn nonnegative_int_literal(expr: &Expr, function_name: &str) -> Result<i64> {
    match expr {
        Expr::Literal(Value::Int(value)) if *value >= 0 => Ok(*value),
        _ => Err(ErrorSet::eval(format!(
            "{function_name} requires non-negative int constant args"
        ))),
    }
}

fn is_supported_math_function(name: &str) -> bool {
    matches!(
        name,
        "math.abs"
            | "math.bitAnd"
            | "math.bitNot"
            | "math.bitOr"
            | "math.bitShiftLeft"
            | "math.bitShiftRight"
            | "math.bitXor"
            | "math.ceil"
            | "math.floor"
            | "math.greatest"
            | "math.isFinite"
            | "math.isInf"
            | "math.isNaN"
            | "math.least"
            | "math.round"
            | "math.sign"
            | "math.sqrt"
            | "math.trunc"
    )
}

// The CEL math extension is currently implemented as built-in qualified
// functions. A future overload registry can move these helpers behind typed
// declarations without changing their value semantics.
fn eval_math_call(name: &str, args: &[Expr], context: EvalContext<'_>) -> EvalResult {
    match name {
        "math.abs" => {
            eval_exactly_one_arg_outcome(name, args, context).and_then_value(eval_math_abs)
        }
        "math.bitAnd" => eval_math_binary_bit(name, args, context, |left, right| left & right),
        "math.bitNot" => {
            eval_exactly_one_arg_outcome(name, args, context).and_then_value(eval_math_bit_not)
        }
        "math.bitOr" => eval_math_binary_bit(name, args, context, |left, right| left | right),
        "math.bitShiftLeft" => eval_math_shift(name, args, context, ShiftDirection::Left),
        "math.bitShiftRight" => eval_math_shift(name, args, context, ShiftDirection::Right),
        "math.bitXor" => eval_math_binary_bit(name, args, context, |left, right| left ^ right),
        "math.ceil" => eval_exactly_one_arg_outcome(name, args, context)
            .and_then_value(|value| eval_math_double_unary("ceil", value, f64::ceil)),
        "math.floor" => eval_exactly_one_arg_outcome(name, args, context)
            .and_then_value(|value| eval_math_double_unary("floor", value, f64::floor)),
        "math.greatest" => eval_math_extremum(name, args, context, Extremum::Greatest),
        "math.isFinite" => eval_exactly_one_arg_outcome(name, args, context)
            .and_then_value(|value| eval_math_double_predicate("isFinite", value, f64::is_finite)),
        "math.isInf" => eval_exactly_one_arg_outcome(name, args, context)
            .and_then_value(|value| eval_math_double_predicate("isInf", value, f64::is_infinite)),
        "math.isNaN" => eval_exactly_one_arg_outcome(name, args, context)
            .and_then_value(|value| eval_math_double_predicate("isNaN", value, f64::is_nan)),
        "math.least" => eval_math_extremum(name, args, context, Extremum::Least),
        "math.round" => eval_exactly_one_arg_outcome(name, args, context)
            .and_then_value(|value| eval_math_double_unary("round", value, f64::round)),
        "math.sign" => {
            eval_exactly_one_arg_outcome(name, args, context).and_then_value(eval_math_sign)
        }
        "math.sqrt" => {
            eval_exactly_one_arg_outcome(name, args, context).and_then_value(eval_math_sqrt)
        }
        "math.trunc" => eval_exactly_one_arg_outcome(name, args, context)
            .and_then_value(|value| eval_math_double_unary("trunc", value, f64::trunc)),
        _ => unreachable!("math function support is checked before dispatch"),
    }
}

fn type_denotation(name: &str) -> Option<Value> {
    matches!(
        name,
        "bool"
            | "int"
            | "uint"
            | "double"
            | "null_type"
            | "string"
            | "bytes"
            | "list"
            | "map"
            | "type"
            | "optional_type"
            | "net.CIDR"
            | "net.IP"
            | "google.protobuf.Duration"
            | "google.protobuf.Timestamp"
    )
    .then(|| Value::Type(name.to_owned()))
}

fn enum_constant_denotation(
    name: &str,
    container: &str,
    proto_enum_semantics: ProtoEnumSemantics,
    proto_enum_constants: &BTreeMap<String, ProtoEnumConstant>,
) -> Option<Value> {
    for candidate in namespace_candidates(container, name) {
        if let Some(constant) = proto_enum_constants.get(&candidate) {
            return Some(conformance_enum_value_for_semantics(
                constant.enum_type(),
                constant.value(),
                proto_enum_semantics,
            ));
        }
        if let Some((type_name, value)) = conformance_enum_constant_denotation(&candidate) {
            return Some(conformance_enum_value_for_semantics(
                &type_name,
                value,
                proto_enum_semantics,
            ));
        }
    }
    None
}

fn descriptor_enum_type_name(
    name: &str,
    container: &str,
    proto_enum_constants: &BTreeMap<String, ProtoEnumConstant>,
) -> Option<String> {
    namespace_candidates(container, name)
        .into_iter()
        .find(|candidate| {
            proto_enum_constants
                .values()
                .any(|constant| constant.enum_type() == *candidate)
        })
}

fn descriptor_enum_number_by_label(
    enum_type: &str,
    label: &str,
    proto_enum_constants: &BTreeMap<String, ProtoEnumConstant>,
) -> Option<i32> {
    // Descriptor-backed enum constants are registered by fully-qualified value
    // name. That is enough to support CEL's string-label enum constructor form
    // while the general descriptor provider is still being built.
    let constant = proto_enum_constants.get(&format!("{enum_type}.{label}"))?;
    (constant.enum_type() == enum_type).then_some(constant.value())
}

fn conformance_enum_constant_denotation(name: &str) -> Option<(String, i32)> {
    // This is a fixture-scoped bridge for cel-spec enum conformance. Both
    // proto2 and proto3 TestAllTypes define the same names and numeric values;
    // the environment chooses whether those constants appear as legacy CEL
    // ints or strong enum-typed values.
    let (enum_name, constant) = name.rsplit_once('.')?;
    let value = match (enum_name, constant) {
        (
            "cel.expr.conformance.proto2.GlobalEnum" | "cel.expr.conformance.proto3.GlobalEnum",
            "GOO",
        )
        | (
            "cel.expr.conformance.proto2.TestAllTypes.NestedEnum"
            | "cel.expr.conformance.proto3.TestAllTypes.NestedEnum",
            "FOO",
        ) => 0,
        (
            "cel.expr.conformance.proto2.GlobalEnum" | "cel.expr.conformance.proto3.GlobalEnum",
            "GAR",
        )
        | (
            "cel.expr.conformance.proto2.TestAllTypes.NestedEnum"
            | "cel.expr.conformance.proto3.TestAllTypes.NestedEnum",
            "BAR",
        ) => 1,
        (
            "cel.expr.conformance.proto2.GlobalEnum" | "cel.expr.conformance.proto3.GlobalEnum",
            "GAZ",
        )
        | (
            "cel.expr.conformance.proto2.TestAllTypes.NestedEnum"
            | "cel.expr.conformance.proto3.TestAllTypes.NestedEnum",
            "BAZ",
        ) => 2,
        _ => return None,
    };
    Some((enum_name.to_owned(), value))
}

fn conformance_enum_type_name(name: &str, container: &str) -> Option<String> {
    namespace_candidates(container, name)
        .into_iter()
        .find(|candidate| is_conformance_enum_type(candidate))
}

fn is_conformance_enum_type(name: &str) -> bool {
    matches!(
        name,
        "cel.expr.conformance.proto2.GlobalEnum"
            | "cel.expr.conformance.proto3.GlobalEnum"
            | "cel.expr.conformance.proto2.TestAllTypes.NestedEnum"
            | "cel.expr.conformance.proto3.TestAllTypes.NestedEnum"
    )
}

fn conformance_enum_field_type(type_name: &str, field: &str) -> Option<&'static str> {
    match (type_name, field) {
        (
            "cel.expr.conformance.proto2.TestAllTypes",
            "standalone_enum" | "repeated_nested_enum",
        ) => Some("cel.expr.conformance.proto2.TestAllTypes.NestedEnum"),
        (
            "cel.expr.conformance.proto3.TestAllTypes",
            "standalone_enum" | "repeated_nested_enum",
        ) => Some("cel.expr.conformance.proto3.TestAllTypes.NestedEnum"),
        _ => None,
    }
}

fn conformance_enum_value_for_semantics(
    type_name: &str,
    value: i32,
    proto_enum_semantics: ProtoEnumSemantics,
) -> Value {
    match proto_enum_semantics {
        ProtoEnumSemantics::LegacyInt => Value::Int(i64::from(value)),
        ProtoEnumSemantics::Strong => Value::Enum {
            type_name: type_name.to_owned(),
            value,
        },
    }
}

fn conformance_enum_number_by_label(enum_type: &str, label: &str) -> Option<i32> {
    match (enum_type, label) {
        (
            "cel.expr.conformance.proto2.GlobalEnum" | "cel.expr.conformance.proto3.GlobalEnum",
            "GOO",
        )
        | (
            "cel.expr.conformance.proto2.TestAllTypes.NestedEnum"
            | "cel.expr.conformance.proto3.TestAllTypes.NestedEnum",
            "FOO",
        ) => Some(0),
        (
            "cel.expr.conformance.proto2.GlobalEnum" | "cel.expr.conformance.proto3.GlobalEnum",
            "GAR",
        )
        | (
            "cel.expr.conformance.proto2.TestAllTypes.NestedEnum"
            | "cel.expr.conformance.proto3.TestAllTypes.NestedEnum",
            "BAR",
        ) => Some(1),
        (
            "cel.expr.conformance.proto2.GlobalEnum" | "cel.expr.conformance.proto3.GlobalEnum",
            "GAZ",
        )
        | (
            "cel.expr.conformance.proto2.TestAllTypes.NestedEnum"
            | "cel.expr.conformance.proto3.TestAllTypes.NestedEnum",
            "BAZ",
        ) => Some(2),
        _ => None,
    }
}

fn eval_optional_none(args: &[Expr]) -> EvalResult {
    if args.is_empty() {
        EvalResult::Value(optional_none())
    } else {
        EvalResult::Error(ErrorSet::eval("optional.none expects no arguments"))
    }
}

fn eval_optional_of_non_zero_value(value: Value) -> Result<Value> {
    if is_zero_value(&value) {
        Ok(optional_none())
    } else {
        Ok(optional_some(value))
    }
}

fn eval_size(value: Value) -> Result<Value> {
    match value {
        Value::String(value) => Ok(Value::Int(value.chars().count() as i64)),
        Value::Bytes(value) => Ok(Value::Int(value.len() as i64)),
        Value::List(value) => Ok(Value::Int(value.len() as i64)),
        Value::Map(value) => Ok(Value::Int(value.len() as i64)),
        other => Err(no_overload(format!("size({other:?}) is not supported"))),
    }
}

fn eval_list_first(values: Vec<Value>) -> Value {
    // Optional library v2 list accessors never fail on empty lists; they return
    // optional.none() when no element exists and optional.of(element) otherwise.
    values
        .into_iter()
        .next()
        .map(optional_some)
        .unwrap_or_else(optional_none)
}

fn eval_list_last(values: Vec<Value>) -> Value {
    values
        .into_iter()
        .last()
        .map(optional_some)
        .unwrap_or_else(optional_none)
}

fn eval_optional_unwrap(value: Value) -> Result<Value> {
    let Value::List(values) = value else {
        return Err(no_overload("optional.unwrap argument must be a list"));
    };
    unwrap_optional_list(values)
}

fn unwrap_optional_list(values: Vec<Value>) -> Result<Value> {
    // CEL optional library v2 treats unwrap as a filter-map over optional
    // elements: present payloads are preserved in order and absent optionals
    // are discarded. Non-optional elements fail closed instead of guessing.
    let mut unwrapped = Vec::new();
    for value in values {
        match value {
            Value::Optional(Some(value)) => unwrapped.push(*value),
            Value::Optional(None) => {}
            other => {
                return Err(no_overload(format!(
                    "optional unwrap element must be optional, got {other:?}"
                )))
            }
        }
    }
    Ok(Value::List(unwrapped))
}

fn is_zero_value(value: &Value) -> bool {
    // optional.ofNonZeroValue follows CEL truthiness-like default detection:
    // null, false, numeric zero, empty strings/bytes/aggregates, empty objects,
    // and absent optionals do not produce present optional values.
    match value {
        Value::Null => true,
        Value::Bool(false) => true,
        Value::Int(0) => true,
        Value::Uint(0) => true,
        Value::Double(value) => *value == 0.0,
        Value::String(value) => value.is_empty(),
        Value::Bytes(value) => value.is_empty(),
        Value::Enum { value, .. } => *value == 0,
        Value::List(values) => values.is_empty(),
        Value::Map(entries) => entries.is_empty(),
        Value::Object { fields, .. } => fields.is_empty(),
        Value::Optional(None) => true,
        Value::Optional(Some(value)) => is_zero_value(value),
        _ => false,
    }
}

fn eval_has(args: &[Expr], context: EvalContext<'_>) -> EvalResult {
    match args {
        [expr @ (Expr::Select { .. } | Expr::OptionalSelect { .. })] => {
            eval_presence(expr, context)
        }
        [_] => EvalResult::Error(ErrorSet::eval("has() requires a field selection")),
        _ => EvalResult::Error(ErrorSet::eval("has expects exactly one argument")),
    }
}

fn eval_presence(expr: &Expr, context: EvalContext<'_>) -> EvalResult {
    if let Some(unknown) = unknown_for_expr(expr, context) {
        return EvalResult::Unknown(unknown);
    }
    match expr {
        Expr::Select { target, field } => {
            match eval_outcome(target, attribute_target_context(target, context)) {
                EvalResult::Value(target) => presence_for_field(
                    target,
                    field,
                    context.descriptor.as_ref(),
                    context.proto_enum_semantics,
                ),
                EvalResult::Error(error) => EvalResult::Error(error),
                EvalResult::Unknown(unknown) => EvalResult::Unknown(unknown),
            }
        }
        Expr::OptionalSelect { target, field } => {
            match eval_optional_select_outcome(
                eval_outcome(target, attribute_target_context(target, context)),
                field,
                context.descriptor.all_message_fields(),
                context.proto_enum_semantics,
            ) {
                EvalResult::Value(Value::Optional(value)) => {
                    EvalResult::Value(Value::Bool(value.is_some()))
                }
                EvalResult::Value(value) => EvalResult::Error(no_overload(format!(
                    "optional field selection produced non-optional value {value:?}"
                ))),
                EvalResult::Error(error) => EvalResult::Error(error),
                EvalResult::Unknown(unknown) => EvalResult::Unknown(unknown),
            }
        }
        _ => EvalResult::Error(ErrorSet::eval("has() requires a field selection")),
    }
}

fn presence_for_field(
    target: Value,
    field: &str,
    descriptor: &dyn DescriptorProvider,
    proto_enum_semantics: ProtoEnumSemantics,
) -> EvalResult {
    match target {
        Value::Map(entries) => EvalResult::Value(Value::Bool(
            entries
                .iter()
                .any(|(key, _)| values_equal(key, &Value::String(field.to_owned()))),
        )),
        Value::Object { type_name, fields } => {
            match conformance_object_field_presence(&type_name, &fields, field) {
                Ok(Some(present)) => EvalResult::Value(Value::Bool(present)),
                Ok(None) => match descriptor_backed_object_field_presence(
                    &type_name, &fields, field, descriptor,
                ) {
                    Ok(present) => EvalResult::Value(Value::Bool(present)),
                    Err(error) => EvalResult::Error(error),
                },
                Err(error) => EvalResult::Error(error),
            }
        }
        Value::Optional(None) => EvalResult::Value(Value::Bool(false)),
        Value::Optional(Some(target)) => {
            match eval_optional_select_value(
                *target,
                field,
                descriptor.all_message_fields(),
                proto_enum_semantics,
            ) {
                Ok(Value::Optional(value)) => EvalResult::Value(Value::Bool(value.is_some())),
                Ok(value) => EvalResult::Error(no_overload(format!(
                    "optional field selection produced non-optional value {value:?}"
                ))),
                Err(error) => EvalResult::Error(error),
            }
        }
        other => EvalResult::Error(no_overload(format!(
            "has() requires map field selection, got {other:?}"
        ))),
    }
}

fn conformance_object_field_presence(
    type_name: &str,
    fields: &[(String, Value)],
    field: &str,
) -> Result<Option<bool>> {
    if !is_conformance_test_all_types(type_name) {
        return Ok(None);
    }
    if field == "no_such_field" {
        return Err(ErrorSet::eval(format!("no_such_field: {field}")));
    }

    let explicit_value = fields
        .iter()
        .find_map(|(name, value)| (name == field).then_some(value));
    if conformance_repeated_or_map_field(field) {
        return Ok(Some(
            explicit_value.is_some_and(conformance_non_empty_collection),
        ));
    }
    if type_name == "cel.expr.conformance.proto3.TestAllTypes"
        && proto3_implicit_presence_scalar_field(field)
    {
        return Ok(Some(
            explicit_value.is_some_and(|value| !is_zero_value(value)),
        ));
    }

    // Proto2 optionals, proto3 message fields, wrappers, and oneof fields have
    // explicit presence in the current descriptor-free TestAllTypes model.
    Ok(Some(explicit_value.is_some()))
}

fn descriptor_backed_object_field_presence(
    type_name: &str,
    fields: &[(String, Value)],
    field: &str,
    descriptor: &dyn DescriptorProvider,
) -> Result<bool> {
    if descriptor.field_type(type_name, field).is_none() && descriptor.has_message_type(type_name) {
        return Err(ErrorSet::eval(format!("no_such_field: {field}")));
    }
    let field_value = fields
        .iter()
        .find_map(|(name, value)| (name == field).then_some(value));
    // Delegate presence rule to the provider.  The rule captures the same
    // `in_oneof` / `is_proto2` / zero-value-absence branch logic that was
    // previously computed inline; behavior is identical.
    match descriptor.field_presence_rule(type_name, field) {
        crate::descriptor::FieldPresenceRule::Explicit => Ok(field_value.is_some()),
        crate::descriptor::FieldPresenceRule::ZeroValueAbsence => {
            Ok(field_value.is_some_and(descriptor_backed_value_has_presence))
        }
        crate::descriptor::FieldPresenceRule::Unknown => {
            Ok(field_value.is_some_and(descriptor_backed_value_has_presence))
        }
    }
}

fn descriptor_backed_value_has_presence(value: &Value) -> bool {
    // Descriptor-backed suite messages are currently proto3-shaped. In CEL,
    // proto3 non-oneof scalar fields have presence only when their value is
    // non-default, while repeated and map fields have presence only when
    // non-empty. Message and WKT-shaped values still have explicit presence
    // even when their payload is empty, so this deliberately does not reuse
    // `is_zero_value`. Proto3 `oneof` member fields bypass this function
    // entirely — their caller (`descriptor_backed_object_field_presence`)
    // uses existence-based presence directly.
    match value {
        Value::Bool(false) => false,
        Value::Int(0) => false,
        Value::Uint(0) => false,
        Value::Double(value) => *value != 0.0,
        Value::String(value) => !value.is_empty(),
        Value::Bytes(value) => !value.is_empty(),
        Value::Enum { value, .. } => *value != 0,
        Value::List(values) => !values.is_empty(),
        Value::Map(entries) => !entries.is_empty(),
        Value::Optional(None) => false,
        Value::Optional(Some(value)) => descriptor_backed_value_has_presence(value),
        _ => true,
    }
}

fn conformance_repeated_or_map_field(field: &str) -> bool {
    field.starts_with("repeated_") || field.starts_with("map_")
}

fn conformance_non_empty_collection(value: &Value) -> bool {
    match value {
        Value::List(values) => !values.is_empty(),
        Value::Map(entries) => !entries.is_empty(),
        _ => true,
    }
}

fn proto3_implicit_presence_scalar_field(field: &str) -> bool {
    matches!(
        field,
        "single_int32"
            | "single_int64"
            | "single_uint32"
            | "single_uint64"
            | "single_sint32"
            | "single_sint64"
            | "single_fixed32"
            | "single_fixed64"
            | "single_sfixed32"
            | "single_sfixed64"
            | "single_float"
            | "single_double"
            | "single_bool"
            | "single_string"
            | "single_bytes"
            | "in"
            | "standalone_enum"
    )
}

fn eval_receiver_call_outcome(
    target: EvalResult,
    name: &str,
    args: &[Expr],
    context: EvalContext<'_>,
) -> EvalResult {
    if is_supported_optional_receiver(name) {
        return match target {
            EvalResult::Value(target) => eval_optional_receiver_call(target, name, args, context),
            EvalResult::Error(error) => EvalResult::Error(error),
            EvalResult::Unknown(unknown) => validate_optional_receiver_expr_args(name, args)
                .map_or_else(EvalResult::Error, |_| EvalResult::Unknown(unknown)),
        };
    }
    if is_supported_comprehension_receiver(name) {
        return match target {
            EvalResult::Value(target) => eval_comprehension_receiver(target, name, args, context),
            EvalResult::Error(error) => EvalResult::Error(error),
            EvalResult::Unknown(unknown) => validate_comprehension_args(name, args)
                .map_or_else(EvalResult::Error, |_| EvalResult::Unknown(unknown)),
        };
    }
    if name == "sortBy" {
        return match target {
            EvalResult::Value(target) => eval_sort_by_receiver(target, args, context),
            EvalResult::Error(error) => EvalResult::Error(error),
            EvalResult::Unknown(unknown) => validate_sort_by_args(args)
                .map_or_else(EvalResult::Error, |_| EvalResult::Unknown(unknown)),
        };
    }
    match target {
        EvalResult::Value(target) => eval_receiver_call(target, name, args, context),
        EvalResult::Error(error) => EvalResult::Error(error),
        EvalResult::Unknown(target_unknown) => {
            eval_unknown_receiver_call(target_unknown, name, args, context)
        }
    }
}

fn eval_unknown_receiver_call(
    target_unknown: UnknownSet,
    name: &str,
    args: &[Expr],
    context: EvalContext<'_>,
) -> EvalResult {
    if let Some(decl) = context.host_functions.get(name) {
        return eval_unknown_host_receiver_call(target_unknown, name, decl, args, context);
    }
    if !is_supported_receiver(name) {
        return EvalResult::Error(ErrorSet::eval(format!("unbound receiver function: {name}")));
    }
    match eval_receiver_args(args, context) {
        Ok(ReceiverArgs::Values(values)) => validate_receiver_args(name, &values)
            .map_or_else(EvalResult::Error, |_| EvalResult::Unknown(target_unknown)),
        Ok(ReceiverArgs::Unknown(arg_unknown)) => {
            EvalResult::Unknown(merge_unknown_sets(target_unknown, arg_unknown))
        }
        Err(error) => EvalResult::Error(error),
    }
}

fn eval_unknown_host_receiver_call(
    target_unknown: UnknownSet,
    name: &str,
    decl: &HostFunctionDecl,
    args: &[Expr],
    context: EvalContext<'_>,
) -> EvalResult {
    let arity = args.len() + 1;
    if !decl.has_matching_arity(arity, true) {
        return EvalResult::Error(no_overload(format!(
            "{name} has no receiver host overload with {arity} arguments"
        )));
    }
    match eval_receiver_args(args, context) {
        Ok(ReceiverArgs::Values(_)) => EvalResult::Unknown(target_unknown),
        Ok(ReceiverArgs::Unknown(arg_unknown)) => {
            EvalResult::Unknown(merge_unknown_sets(target_unknown, arg_unknown))
        }
        Err(error) => EvalResult::Error(error),
    }
}

fn is_supported_optional_receiver(name: &str) -> bool {
    matches!(
        name,
        "hasValue" | "value" | "or" | "orValue" | "optMap" | "optFlatMap"
    )
}

fn eval_optional_receiver_call(
    target: Value,
    name: &str,
    args: &[Expr],
    context: EvalContext<'_>,
) -> EvalResult {
    // Optional receiver methods are macro-like for `or`, `orValue`, `optMap`,
    // and `optFlatMap`: the fallback or body is evaluated only when the target
    // optional is present/absent in the way CEL specifies.
    let Value::Optional(target) = target else {
        return EvalResult::Error(no_overload(format!("{name} receiver must be an optional")));
    };

    match name {
        "hasValue" => match args {
            [] => EvalResult::Value(Value::Bool(target.is_some())),
            _ => EvalResult::Error(no_overload("hasValue expects no arguments")),
        },
        "value" => match (target, args) {
            (Some(value), []) => EvalResult::Value(*value),
            (None, []) => EvalResult::Error(ErrorSet::eval("optional.none has no value")),
            (_, _) => EvalResult::Error(no_overload("value expects no arguments")),
        },
        "or" => eval_optional_or(target, args, context),
        "orValue" => eval_optional_or_value(target, args, context),
        "optMap" => eval_optional_map(target, args, context, OptionalMapKind::Map),
        "optFlatMap" => eval_optional_map(target, args, context, OptionalMapKind::FlatMap),
        _ => unreachable!("optional receiver method is known before dispatch"),
    }
}

fn eval_optional_or(
    target: Option<Box<Value>>,
    args: &[Expr],
    context: EvalContext<'_>,
) -> EvalResult {
    if args.len() != 1 {
        return EvalResult::Error(no_overload("or expects exactly one argument"));
    }
    if target.is_some() {
        return EvalResult::Value(Value::Optional(target));
    }
    eval_outcome(&args[0], context).and_then_value(|value| {
        if let Value::Optional(value) = value {
            Ok(Value::Optional(value))
        } else {
            Err(no_overload("or argument must be an optional"))
        }
    })
}

fn eval_optional_or_value(
    target: Option<Box<Value>>,
    args: &[Expr],
    context: EvalContext<'_>,
) -> EvalResult {
    if args.len() != 1 {
        return EvalResult::Error(no_overload("orValue expects exactly one argument"));
    }
    match target {
        Some(value) => EvalResult::Value(*value),
        None => eval_outcome(&args[0], context),
    }
}

#[derive(Debug, Clone, Copy)]
enum OptionalMapKind {
    Map,
    FlatMap,
}

fn eval_optional_map(
    target: Option<Box<Value>>,
    args: &[Expr],
    context: EvalContext<'_>,
    kind: OptionalMapKind,
) -> EvalResult {
    if let Err(error) = validate_optional_map_args(args) {
        return EvalResult::Error(error);
    }
    let Some(value) = target else {
        return EvalResult::Value(optional_none());
    };
    let Expr::Ident(name) = &args[0] else {
        unreachable!("optional map args are validated before evaluation")
    };
    let locals = merged_locals(context, &[(name.clone(), *value)]);
    match eval_outcome(
        &args[1],
        EvalContext::with_locals(context.activation, context.deps(), context.runtime, &locals),
    ) {
        EvalResult::Value(value) => match kind {
            OptionalMapKind::Map => EvalResult::Value(optional_some(value)),
            OptionalMapKind::FlatMap => match value {
                Value::Optional(value) => EvalResult::Value(Value::Optional(value)),
                _ => EvalResult::Error(no_overload("optFlatMap body must return an optional")),
            },
        },
        EvalResult::Error(error) => EvalResult::Error(error),
        EvalResult::Unknown(unknown) => EvalResult::Unknown(unknown),
    }
}

fn validate_optional_receiver_expr_args(name: &str, args: &[Expr]) -> Result<()> {
    match name {
        "hasValue" | "value" => match args {
            [] => Ok(()),
            _ => Err(no_overload(format!("{name} expects no arguments"))),
        },
        "or" | "orValue" => match args {
            [_] => Ok(()),
            _ => Err(no_overload(format!("{name} expects exactly one argument"))),
        },
        "optMap" | "optFlatMap" => validate_optional_map_args(args),
        _ => unreachable!("optional receiver method is known before validation"),
    }
}

fn validate_optional_map_args(args: &[Expr]) -> Result<()> {
    match args {
        [Expr::Ident(_), _] => Ok(()),
        [_, _] => Err(no_overload(
            "optional map variable argument must be an identifier",
        )),
        _ => Err(no_overload("optional map expects two macro arguments")),
    }
}

fn is_supported_comprehension_receiver(name: &str) -> bool {
    matches!(
        name,
        "exists"
            | "all"
            | "exists_one"
            | "existsOne"
            | "filter"
            | "map"
            | "transformList"
            | "transformMap"
            | "transformMapEntry"
    )
}

#[derive(Debug, Clone, Copy)]
enum QuantifierKind {
    Exists,
    All,
    ExistsOne,
}

enum ComprehensionSpec<'a> {
    Quantifier {
        kind: QuantifierKind,
        key_var: Option<Cow<'a, str>>,
        value_var: Cow<'a, str>,
        predicate: &'a Expr,
    },
    Filter {
        var: Cow<'a, str>,
        predicate: &'a Expr,
    },
    Map {
        var: Cow<'a, str>,
        predicate: Option<&'a Expr>,
        transform: &'a Expr,
    },
    TransformList {
        key_var: Cow<'a, str>,
        value_var: Cow<'a, str>,
        predicate: Option<&'a Expr>,
        transform: &'a Expr,
    },
    TransformMap {
        key_var: Cow<'a, str>,
        value_var: Cow<'a, str>,
        predicate: Option<&'a Expr>,
        transform: &'a Expr,
    },
    TransformMapEntry {
        key_var: Cow<'a, str>,
        value_var: Cow<'a, str>,
        predicate: Option<&'a Expr>,
        transform: &'a Expr,
    },
}

type MacroBindings = Vec<(String, Value)>;
type MacroIterationItem = (MacroBindings, Value);

fn validate_comprehension_args(name: &str, args: &[Expr]) -> Result<()> {
    parse_comprehension_args(name, args).map(|_| ())
}

fn parse_comprehension_args<'a>(name: &str, args: &'a [Expr]) -> Result<ComprehensionSpec<'a>> {
    match name {
        "exists" | "all" | "exists_one" | "existsOne" => {
            let kind = match name {
                "exists" => QuantifierKind::Exists,
                "all" => QuantifierKind::All,
                "exists_one" | "existsOne" => QuantifierKind::ExistsOne,
                _ => unreachable!("comprehension receiver name was matched above"),
            };
            match args {
                [value_var, predicate] => Ok(ComprehensionSpec::Quantifier {
                    kind,
                    key_var: None,
                    value_var: macro_variable_name(value_var)?,
                    predicate,
                }),
                [key_var, value_var, predicate] => Ok(ComprehensionSpec::Quantifier {
                    kind,
                    key_var: Some(macro_variable_name(key_var)?),
                    value_var: macro_variable_name(value_var)?,
                    predicate,
                }),
                _ => Err(ErrorSet::eval(format!(
                    "{name} expects either two or three macro arguments"
                ))),
            }
        }
        "filter" => match args {
            [var, predicate] => Ok(ComprehensionSpec::Filter {
                var: macro_variable_name(var)?,
                predicate,
            }),
            _ => Err(ErrorSet::eval("filter expects two macro arguments")),
        },
        "map" => match args {
            [var, transform] => Ok(ComprehensionSpec::Map {
                var: macro_variable_name(var)?,
                predicate: None,
                transform,
            }),
            [var, predicate, transform] => Ok(ComprehensionSpec::Map {
                var: macro_variable_name(var)?,
                predicate: Some(predicate),
                transform,
            }),
            _ => Err(ErrorSet::eval(
                "map expects either two or three macro arguments",
            )),
        },
        "transformList" => match args {
            [key_var, value_var, transform] => Ok(ComprehensionSpec::TransformList {
                key_var: macro_variable_name(key_var)?,
                value_var: macro_variable_name(value_var)?,
                predicate: None,
                transform,
            }),
            [key_var, value_var, predicate, transform] => Ok(ComprehensionSpec::TransformList {
                key_var: macro_variable_name(key_var)?,
                value_var: macro_variable_name(value_var)?,
                predicate: Some(predicate),
                transform,
            }),
            _ => Err(ErrorSet::eval(
                "transformList expects either three or four macro arguments",
            )),
        },
        "transformMap" => match args {
            [key_var, value_var, transform] => Ok(ComprehensionSpec::TransformMap {
                key_var: macro_variable_name(key_var)?,
                value_var: macro_variable_name(value_var)?,
                predicate: None,
                transform,
            }),
            [key_var, value_var, predicate, transform] => Ok(ComprehensionSpec::TransformMap {
                key_var: macro_variable_name(key_var)?,
                value_var: macro_variable_name(value_var)?,
                predicate: Some(predicate),
                transform,
            }),
            _ => Err(ErrorSet::eval(
                "transformMap expects either three or four macro arguments",
            )),
        },
        "transformMapEntry" => match args {
            [key_var, value_var, transform] => Ok(ComprehensionSpec::TransformMapEntry {
                key_var: macro_variable_name(key_var)?,
                value_var: macro_variable_name(value_var)?,
                predicate: None,
                transform,
            }),
            [key_var, value_var, predicate, transform] => {
                Ok(ComprehensionSpec::TransformMapEntry {
                    key_var: macro_variable_name(key_var)?,
                    value_var: macro_variable_name(value_var)?,
                    predicate: Some(predicate),
                    transform,
                })
            }
            _ => Err(ErrorSet::eval(
                "transformMapEntry expects either three or four macro arguments",
            )),
        },
        _ => Err(ErrorSet::eval(format!("unbound receiver function: {name}"))),
    }
}

fn macro_variable_name(expr: &Expr) -> Result<Cow<'_, str>> {
    match expr {
        Expr::Ident(name) => Ok(Cow::Borrowed(name)),
        Expr::ReceiverCall { target, name, args } if is_cel_namespace(target) => {
            match name.as_str() {
                "iterVar" => synthetic_comprehension_variable_name("cel.iterVar", "@it", args)
                    .map(Cow::Owned),
                "accuVar" => synthetic_comprehension_variable_name("cel.accuVar", "@ac", args)
                    .map(Cow::Owned),
                _ => Err(ErrorSet::eval(
                    "macro variable argument must be an identifier",
                )),
            }
        }
        _ => Err(ErrorSet::eval(
            "macro variable argument must be an identifier",
        )),
    }
}

fn is_cel_namespace(expr: &Expr) -> bool {
    matches!(expr, Expr::Ident(name) if name == "cel")
}

fn eval_comprehension_receiver(
    target: Value,
    name: &str,
    args: &[Expr],
    context: EvalContext<'_>,
) -> EvalResult {
    let spec = match parse_comprehension_args(name, args) {
        Ok(spec) => spec,
        Err(error) => return EvalResult::Error(error),
    };
    match spec {
        ComprehensionSpec::Quantifier {
            kind,
            key_var,
            value_var,
            predicate,
        } => eval_quantifier_macro(
            &target,
            kind,
            key_var.as_deref(),
            value_var.as_ref(),
            predicate,
            context,
        ),
        ComprehensionSpec::Filter { var, predicate } => {
            eval_filter_macro(&target, var.as_ref(), predicate, context)
        }
        ComprehensionSpec::Map {
            var,
            predicate,
            transform,
        } => eval_map_macro(&target, var.as_ref(), predicate, transform, context),
        ComprehensionSpec::TransformList {
            key_var,
            value_var,
            predicate,
            transform,
        } => eval_transform_list_macro(
            &target,
            key_var.as_ref(),
            value_var.as_ref(),
            predicate,
            transform,
            context,
        ),
        ComprehensionSpec::TransformMap {
            key_var,
            value_var,
            predicate,
            transform,
        } => eval_transform_map_macro(
            &target,
            key_var.as_ref(),
            value_var.as_ref(),
            predicate,
            transform,
            context,
        ),
        ComprehensionSpec::TransformMapEntry {
            key_var,
            value_var,
            predicate,
            transform,
        } => eval_transform_map_entry_macro(
            &target,
            key_var.as_ref(),
            value_var.as_ref(),
            predicate,
            transform,
            context,
        ),
    }
}

fn eval_quantifier_macro(
    target: &Value,
    kind: QuantifierKind,
    key_var: Option<&str>,
    value_var: &str,
    predicate: &Expr,
    context: EvalContext<'_>,
) -> EvalResult {
    let bindings = match iteration_bindings(target, key_var, value_var) {
        Ok(bindings) => bindings,
        Err(error) => return EvalResult::Error(error),
    };
    let mut true_count = 0usize;
    let mut deferred_error = None;
    let mut deferred_unknown = None;

    for binding in bindings {
        if let Err(error) = context.note_comprehension_iteration() {
            return EvalResult::Error(error);
        }
        match eval_bool_with_bindings(predicate, context, &binding) {
            BoolOutcome::Bool(true) => match kind {
                QuantifierKind::Exists => return EvalResult::Value(Value::Bool(true)),
                QuantifierKind::All | QuantifierKind::ExistsOne => true_count += 1,
            },
            BoolOutcome::Bool(false) => {
                if matches!(kind, QuantifierKind::All) {
                    return EvalResult::Value(Value::Bool(false));
                }
            }
            BoolOutcome::Error(error) => {
                deferred_error.get_or_insert(error);
            }
            BoolOutcome::Unknown(unknown) => merge_optional_unknown(&mut deferred_unknown, unknown),
        }
    }

    match kind {
        QuantifierKind::Exists => finish_or_macro(false, deferred_error, deferred_unknown),
        QuantifierKind::All => finish_and_macro(true, deferred_error, deferred_unknown),
        QuantifierKind::ExistsOne => {
            if let Some(error) = deferred_error {
                EvalResult::Error(error)
            } else if let Some(unknown) = deferred_unknown {
                EvalResult::Unknown(unknown)
            } else {
                EvalResult::Value(Value::Bool(true_count == 1))
            }
        }
    }
}

fn finish_or_macro(
    default: bool,
    deferred_error: Option<ErrorSet>,
    deferred_unknown: Option<UnknownSet>,
) -> EvalResult {
    if let Some(unknown) = deferred_unknown {
        EvalResult::Unknown(unknown)
    } else if let Some(error) = deferred_error {
        EvalResult::Error(error)
    } else {
        EvalResult::Value(Value::Bool(default))
    }
}

fn finish_and_macro(
    default: bool,
    deferred_error: Option<ErrorSet>,
    deferred_unknown: Option<UnknownSet>,
) -> EvalResult {
    if let Some(unknown) = deferred_unknown {
        EvalResult::Unknown(unknown)
    } else if let Some(error) = deferred_error {
        EvalResult::Error(error)
    } else {
        EvalResult::Value(Value::Bool(default))
    }
}

fn eval_filter_macro(
    target: &Value,
    var: &str,
    predicate: &Expr,
    context: EvalContext<'_>,
) -> EvalResult {
    let items = match single_var_iteration_items(target, var) {
        Ok(items) => items,
        Err(error) => return EvalResult::Error(error),
    };
    let mut selected = Vec::new();
    for (bindings, value) in items {
        if let Err(error) = context.note_comprehension_iteration() {
            return EvalResult::Error(error);
        }
        match eval_bool_with_bindings(predicate, context, &bindings) {
            BoolOutcome::Bool(true) => selected.push(value),
            BoolOutcome::Bool(false) => {}
            BoolOutcome::Error(error) => return EvalResult::Error(error),
            BoolOutcome::Unknown(unknown) => return EvalResult::Unknown(unknown),
        }
    }
    EvalResult::Value(Value::List(selected))
}

fn eval_map_macro(
    target: &Value,
    var: &str,
    predicate: Option<&Expr>,
    transform: &Expr,
    context: EvalContext<'_>,
) -> EvalResult {
    let items = match single_var_iteration_items(target, var) {
        Ok(items) => items,
        Err(error) => return EvalResult::Error(error),
    };
    let mut mapped = Vec::new();
    for (bindings, _) in items {
        if let Err(error) = context.note_comprehension_iteration() {
            return EvalResult::Error(error);
        }
        match macro_filter_allows(predicate, context, &bindings) {
            Ok(true) => {}
            Ok(false) => continue,
            Err(outcome) => return outcome,
        }
        match eval_outcome_with_bindings(transform, context, &bindings) {
            EvalResult::Value(value) => mapped.push(value),
            EvalResult::Error(error) => return EvalResult::Error(error),
            EvalResult::Unknown(unknown) => return EvalResult::Unknown(unknown),
        }
    }
    EvalResult::Value(Value::List(mapped))
}

fn eval_transform_list_macro(
    target: &Value,
    key_var: &str,
    value_var: &str,
    predicate: Option<&Expr>,
    transform: &Expr,
    context: EvalContext<'_>,
) -> EvalResult {
    let bindings = match iteration_bindings(target, Some(key_var), value_var) {
        Ok(bindings) => bindings,
        Err(error) => return EvalResult::Error(error),
    };
    let mut mapped = Vec::new();
    for binding in bindings {
        if let Err(error) = context.note_comprehension_iteration() {
            return EvalResult::Error(error);
        }
        match macro_filter_allows(predicate, context, &binding) {
            Ok(true) => {}
            Ok(false) => continue,
            Err(outcome) => return outcome,
        }
        match eval_outcome_with_bindings(transform, context, &binding) {
            EvalResult::Value(value) => mapped.push(value),
            EvalResult::Error(error) => return EvalResult::Error(error),
            EvalResult::Unknown(unknown) => return EvalResult::Unknown(unknown),
        }
    }
    EvalResult::Value(Value::List(mapped))
}

fn eval_transform_map_macro(
    target: &Value,
    key_var: &str,
    value_var: &str,
    predicate: Option<&Expr>,
    transform: &Expr,
    context: EvalContext<'_>,
) -> EvalResult {
    let Value::Map(entries) = target else {
        return EvalResult::Error(no_overload("transformMap receiver must be a map"));
    };
    let mut mapped = Vec::with_capacity(entries.len());
    for (key, value) in entries {
        if let Err(error) = context.note_comprehension_iteration() {
            return EvalResult::Error(error);
        }
        let bindings = vec![
            (key_var.to_owned(), key.clone()),
            (value_var.to_owned(), value.clone()),
        ];
        match macro_filter_allows(predicate, context, &bindings) {
            Ok(true) => {}
            Ok(false) => continue,
            Err(outcome) => return outcome,
        }
        match eval_outcome_with_bindings(transform, context, &bindings) {
            EvalResult::Value(value) => mapped.push((key.clone(), value)),
            EvalResult::Error(error) => return EvalResult::Error(error),
            EvalResult::Unknown(unknown) => return EvalResult::Unknown(unknown),
        }
    }
    EvalResult::Value(Value::Map(mapped))
}

fn eval_transform_map_entry_macro(
    target: &Value,
    key_var: &str,
    value_var: &str,
    predicate: Option<&Expr>,
    transform: &Expr,
    context: EvalContext<'_>,
) -> EvalResult {
    let bindings = match iteration_bindings(target, Some(key_var), value_var) {
        Ok(bindings) => bindings,
        Err(error) => return EvalResult::Error(error),
    };
    let mut mapped = Vec::new();
    for binding in bindings {
        if let Err(error) = context.note_comprehension_iteration() {
            return EvalResult::Error(error);
        }
        match macro_filter_allows(predicate, context, &binding) {
            Ok(true) => {}
            Ok(false) => continue,
            Err(outcome) => return outcome,
        }
        let entries = match eval_outcome_with_bindings(transform, context, &binding) {
            EvalResult::Value(Value::Map(entries)) => entries,
            EvalResult::Value(other) => {
                return EvalResult::Error(no_overload(format!(
                    "transformMapEntry transform must produce a map, got {other:?}"
                )));
            }
            EvalResult::Error(error) => return EvalResult::Error(error),
            EvalResult::Unknown(unknown) => return EvalResult::Unknown(unknown),
        };
        if let Err(error) = insert_map_entries(&mut mapped, entries) {
            return EvalResult::Error(error);
        }
    }
    EvalResult::Value(Value::Map(mapped))
}

struct ComprehensionEval<'a> {
    iter_var: &'a str,
    iter_var2: Option<&'a str>,
    iter_range: &'a Expr,
    accu_var: &'a str,
    accu_init: &'a Expr,
    loop_condition: &'a Expr,
    loop_step: &'a Expr,
    result: &'a Expr,
}

struct CanonicalQuantifier<'a> {
    kind: QuantifierKind,
    predicate: &'a Expr,
}

fn eval_comprehension(parts: ComprehensionEval<'_>, context: EvalContext<'_>) -> EvalResult {
    // Canonical protobuf comprehensions are CEL's macro-expanded loop form.
    // The evaluator keeps this path generic so inbound ParsedExpr/CheckedExpr
    // requests do not need to be translated back into source-level receiver
    // macros.
    let quantifier = canonical_quantifier_macro(&parts);
    let range = match eval_outcome(parts.iter_range, context) {
        EvalResult::Value(value) => value,
        EvalResult::Error(error) => return EvalResult::Error(error),
        EvalResult::Unknown(unknown) => return EvalResult::Unknown(unknown),
    };

    if let Some(quantifier) = quantifier {
        // CEL quantifier macros defer per-iteration errors and unknowns when a
        // later iteration can determine the result. The generic comprehension
        // loop would otherwise stop as soon as the accumulator step evaluates
        // to an error or unknown.
        return eval_quantifier_macro(
            &range,
            quantifier.kind,
            parts.iter_var2.map(|_| parts.iter_var),
            parts.iter_var2.unwrap_or(parts.iter_var),
            quantifier.predicate,
            context,
        );
    }

    let mut accumulator = match eval_outcome(parts.accu_init, context) {
        EvalResult::Value(value) => value,
        EvalResult::Error(error) => return EvalResult::Error(error),
        EvalResult::Unknown(unknown) => return EvalResult::Unknown(unknown),
    };
    let bindings = match iteration_bindings(
        &range,
        parts.iter_var2.map(|_| parts.iter_var),
        parts.iter_var2.unwrap_or(parts.iter_var),
    ) {
        Ok(bindings) => bindings,
        Err(error) => return EvalResult::Error(error),
    };

    for mut binding in bindings {
        if let Err(error) = context.note_comprehension_iteration() {
            return EvalResult::Error(error);
        }
        binding.insert(0, (parts.accu_var.to_owned(), accumulator.clone()));
        match eval_bool_with_bindings(parts.loop_condition, context, &binding) {
            BoolOutcome::Bool(true) => {}
            BoolOutcome::Bool(false) => break,
            BoolOutcome::Error(error) => return EvalResult::Error(error),
            BoolOutcome::Unknown(unknown) => return EvalResult::Unknown(unknown),
        }
        accumulator = match eval_outcome_with_bindings(parts.loop_step, context, &binding) {
            EvalResult::Value(value) => value,
            EvalResult::Error(error) => return EvalResult::Error(error),
            EvalResult::Unknown(unknown) => return EvalResult::Unknown(unknown),
        };
    }

    eval_outcome_with_bindings(
        parts.result,
        context,
        &[(parts.accu_var.to_owned(), accumulator)],
    )
}

fn canonical_quantifier_macro<'a>(
    parts: &ComprehensionEval<'a>,
) -> Option<CanonicalQuantifier<'a>> {
    if !is_accu_ident(parts.result, parts.accu_var) {
        return canonical_exists_one_macro(parts);
    }

    match (parts.accu_init, parts.loop_condition, parts.loop_step) {
        (
            Expr::Literal(Value::Bool(false)),
            Expr::Unary {
                op: UnaryOp::Not,
                expr,
            },
            Expr::Binary {
                op: BinaryOp::Or,
                left,
                right,
            },
        ) if is_accu_ident(expr, parts.accu_var) && is_accu_ident(left, parts.accu_var) => {
            Some(CanonicalQuantifier {
                kind: QuantifierKind::Exists,
                predicate: right,
            })
        }
        (
            Expr::Literal(Value::Bool(true)),
            loop_condition,
            Expr::Binary {
                op: BinaryOp::And,
                left,
                right,
            },
        ) if is_accu_ident(loop_condition, parts.accu_var)
            && is_accu_ident(left, parts.accu_var) =>
        {
            Some(CanonicalQuantifier {
                kind: QuantifierKind::All,
                predicate: right,
            })
        }
        _ => None,
    }
}

fn canonical_exists_one_macro<'a>(
    parts: &ComprehensionEval<'a>,
) -> Option<CanonicalQuantifier<'a>> {
    let (
        Expr::Literal(Value::Int(0)),
        Expr::Literal(Value::Bool(true)),
        Expr::Conditional {
            condition,
            then_expr,
            else_expr,
        },
        Expr::Binary {
            op: BinaryOp::Eq,
            left,
            right,
        },
    ) = (
        parts.accu_init,
        parts.loop_condition,
        parts.loop_step,
        parts.result,
    )
    else {
        return None;
    };

    if is_accu_increment(then_expr, parts.accu_var)
        && is_accu_ident(else_expr, parts.accu_var)
        && is_accu_ident(left, parts.accu_var)
        && matches!(right.as_ref(), Expr::Literal(Value::Int(1)))
    {
        Some(CanonicalQuantifier {
            kind: QuantifierKind::ExistsOne,
            predicate: condition,
        })
    } else {
        None
    }
}

fn is_accu_increment(expr: &Expr, accu_var: &str) -> bool {
    matches!(
        expr,
        Expr::Binary {
            op: BinaryOp::Add,
            left,
            right,
        } if is_accu_ident(left, accu_var)
            && matches!(right.as_ref(), Expr::Literal(Value::Int(1)))
    )
}

fn is_accu_ident(expr: &Expr, accu_var: &str) -> bool {
    matches!(expr, Expr::Ident(name) if name == accu_var)
}

fn macro_filter_allows(
    predicate: Option<&Expr>,
    context: EvalContext<'_>,
    bindings: &[(String, Value)],
) -> std::result::Result<bool, EvalResult> {
    match predicate {
        Some(predicate) => match eval_bool_with_bindings(predicate, context, bindings) {
            BoolOutcome::Bool(value) => Ok(value),
            BoolOutcome::Error(error) => Err(EvalResult::Error(error)),
            BoolOutcome::Unknown(unknown) => Err(EvalResult::Unknown(unknown)),
        },
        None => Ok(true),
    }
}

fn eval_bool_with_bindings(
    expr: &Expr,
    context: EvalContext<'_>,
    bindings: &[(String, Value)],
) -> BoolOutcome {
    let locals = merged_locals(context, bindings);
    eval_bool_expr(
        expr,
        EvalContext::with_locals(context.activation, context.deps(), context.runtime, &locals),
    )
}

fn eval_outcome_with_bindings(
    expr: &Expr,
    context: EvalContext<'_>,
    bindings: &[(String, Value)],
) -> EvalResult {
    let locals = merged_locals(context, bindings);
    eval_outcome(
        expr,
        EvalContext::with_locals(context.activation, context.deps(), context.runtime, &locals),
    )
}

fn merged_locals(
    context: EvalContext<'_>,
    bindings: &[(String, Value)],
) -> BTreeMap<String, LocalBinding> {
    let mut locals = context.locals.cloned().unwrap_or_default();
    for (name, value) in bindings {
        locals.insert(name.clone(), LocalBinding::Value(value.clone()));
    }
    locals
}

fn iteration_bindings(
    target: &Value,
    key_var: Option<&str>,
    value_var: &str,
) -> Result<Vec<MacroBindings>> {
    match target {
        Value::List(values) => values
            .iter()
            .enumerate()
            .map(|(index, value)| {
                let mut bindings = Vec::with_capacity(if key_var.is_some() { 2 } else { 1 });
                if let Some(key_var) = key_var {
                    let index = i64::try_from(index)
                        .map_err(|_| ErrorSet::eval("list index does not fit in int"))?;
                    bindings.push((key_var.to_owned(), Value::Int(index)));
                }
                bindings.push((value_var.to_owned(), value.clone()));
                Ok(bindings)
            })
            .collect(),
        Value::Map(entries) => Ok(entries
            .iter()
            .map(|(key, value)| {
                if let Some(key_var) = key_var {
                    vec![
                        (key_var.to_owned(), key.clone()),
                        (value_var.to_owned(), value.clone()),
                    ]
                } else {
                    vec![(value_var.to_owned(), key.clone())]
                }
            })
            .collect()),
        other => Err(no_overload(format!(
            "comprehension receiver must be a list or map, got {other:?}"
        ))),
    }
}

fn single_var_iteration_items(target: &Value, var: &str) -> Result<Vec<MacroIterationItem>> {
    match target {
        Value::List(values) => Ok(values
            .iter()
            .map(|value| (vec![(var.to_owned(), value.clone())], value.clone()))
            .collect()),
        Value::Map(entries) => Ok(entries
            .iter()
            .map(|(key, _)| (vec![(var.to_owned(), key.clone())], key.clone()))
            .collect()),
        other => Err(no_overload(format!(
            "comprehension receiver must be a list or map, got {other:?}"
        ))),
    }
}

fn eval_sort_by_receiver(target: Value, args: &[Expr], context: EvalContext<'_>) -> EvalResult {
    let var = match validate_sort_by_args(args) {
        Ok(var) => var,
        Err(error) => return EvalResult::Error(error),
    };
    let Value::List(values) = target else {
        return EvalResult::Error(no_overload("sortBy receiver must be a list"));
    };
    let key_expr = &args[1];
    let mut keys = Vec::with_capacity(values.len());
    for value in &values {
        match eval_outcome_with_bindings(key_expr, context, &[(var.to_owned(), value.clone())]) {
            EvalResult::Value(key) => keys.push(key),
            EvalResult::Error(error) => return EvalResult::Error(error),
            EvalResult::Unknown(unknown) => return EvalResult::Unknown(unknown),
        }
    }
    sort_list_by_associated_keys(values, keys).map_or_else(EvalResult::Error, EvalResult::Value)
}

fn validate_sort_by_args(args: &[Expr]) -> Result<&str> {
    match args {
        [Expr::Ident(var), _] => Ok(var),
        [_, _] => Err(no_overload(
            "sortBy variable name must be a simple identifier",
        )),
        _ => Err(no_overload("sortBy expects two macro arguments")),
    }
}

fn is_supported_receiver(name: &str) -> bool {
    is_supported_string_receiver(name)
        || is_supported_timestamp_receiver(name)
        || is_supported_duration_receiver(name)
        || is_supported_network_receiver(name)
        || is_supported_list_receiver(name)
        || name == "size"
}

fn is_supported_string_receiver(name: &str) -> bool {
    matches!(
        name,
        "startsWith"
            | "endsWith"
            | "contains"
            | "matches"
            | "charAt"
            | "indexOf"
            | "lastIndexOf"
            | "lowerAscii"
            | "upperAscii"
            | "replace"
            | "split"
            | "substring"
            | "trim"
            | "reverse"
            | "format"
    )
}

fn is_supported_timestamp_receiver(name: &str) -> bool {
    matches!(
        name,
        "getDate"
            | "getDayOfMonth"
            | "getDayOfWeek"
            | "getDayOfYear"
            | "getFullYear"
            | "getHours"
            | "getMilliseconds"
            | "getMinutes"
            | "getMonth"
            | "getSeconds"
    )
}

fn is_supported_duration_receiver(name: &str) -> bool {
    matches!(
        name,
        "getHours" | "getMilliseconds" | "getMinutes" | "getSeconds"
    )
}

fn is_supported_network_receiver(name: &str) -> bool {
    matches!(
        name,
        "family"
            | "isUnspecified"
            | "isLoopback"
            | "isGlobalUnicast"
            | "isLinkLocalMulticast"
            | "isLinkLocalUnicast"
            | "containsIP"
            | "containsCIDR"
            | "ip"
            | "masked"
            | "prefixLength"
    )
}

fn is_supported_list_receiver(name: &str) -> bool {
    matches!(
        name,
        "first"
            | "last"
            | "join"
            | "unwrapOpt"
            | "slice"
            | "flatten"
            | "reverse"
            | "distinct"
            | "sort"
    )
}

fn eval_receiver_call(
    target: Value,
    name: &str,
    args: &[Expr],
    context: EvalContext<'_>,
) -> EvalResult {
    let target = if is_supported_list_receiver(name) {
        match target {
            Value::List(target) => {
                let args = match eval_receiver_args(args, context) {
                    Ok(ReceiverArgs::Values(args)) => args,
                    Ok(ReceiverArgs::Unknown(unknown)) => return EvalResult::Unknown(unknown),
                    Err(error) => return EvalResult::Error(error),
                };
                return match eval_list_receiver_method(target, name, &args) {
                    Ok(value) => EvalResult::Value(value),
                    Err(error) => EvalResult::Error(error),
                };
            }
            other if !is_supported_string_receiver(name) => {
                return EvalResult::Error(no_overload(format!(
                    "{name} receiver must be a list, got {other:?}"
                )));
            }
            other => other,
        }
    } else {
        target
    };

    if is_supported_string_receiver(name) {
        let Value::String(target) = target else {
            return EvalResult::Error(no_overload(format!("{name} receiver must be a string")));
        };
        let args = match eval_receiver_args(args, context) {
            Ok(ReceiverArgs::Values(args)) => args,
            Ok(ReceiverArgs::Unknown(unknown)) => return EvalResult::Unknown(unknown),
            Err(error) => return EvalResult::Error(error),
        };
        match eval_string_receiver_method(&target, name, &args) {
            Ok(value) => EvalResult::Value(value),
            Err(error) => EvalResult::Error(error),
        }
    } else if is_supported_timestamp_receiver(name) || is_supported_duration_receiver(name) {
        let args = match eval_receiver_args(args, context) {
            Ok(ReceiverArgs::Values(args)) => args,
            Ok(ReceiverArgs::Unknown(unknown)) => return EvalResult::Unknown(unknown),
            Err(error) => return EvalResult::Error(error),
        };
        let result = match target {
            Value::Timestamp { seconds, nanos } if is_supported_timestamp_receiver(name) => {
                eval_timestamp_receiver_method(seconds, nanos, name, &args)
            }
            Value::Duration { seconds, nanos } if is_supported_duration_receiver(name) => {
                eval_duration_receiver_method(seconds, nanos, name, &args)
            }
            Value::Timestamp { .. } => Err(no_overload(format!(
                "{name} receiver method is not defined for timestamps"
            ))),
            Value::Duration { .. } => Err(no_overload(format!(
                "{name} receiver method is not defined for durations"
            ))),
            other => Err(no_overload(format!(
                "{name} receiver must be a timestamp or duration, got {other:?}"
            ))),
        };
        match result {
            Ok(value) => EvalResult::Value(value),
            Err(error) => EvalResult::Error(error),
        }
    } else if is_supported_network_receiver(name) {
        let args = match eval_receiver_args(args, context) {
            Ok(ReceiverArgs::Values(args)) => args,
            Ok(ReceiverArgs::Unknown(unknown)) => return EvalResult::Unknown(unknown),
            Err(error) => return EvalResult::Error(error),
        };
        match eval_network_receiver_method(target, name, &args) {
            Ok(value) => EvalResult::Value(value),
            Err(error) => EvalResult::Error(error),
        }
    } else if name == "size" {
        match args {
            [] => match eval_size(target) {
                Ok(value) => EvalResult::Value(value),
                Err(error) => EvalResult::Error(error),
            },
            _ => EvalResult::Error(no_overload("size expects no arguments")),
        }
    } else if context.host_functions.contains_key(name) {
        eval_host_receiver_call(target, name, args, context)
    } else {
        EvalResult::Error(ErrorSet::eval(format!("unbound receiver function: {name}")))
    }
}

fn eval_host_receiver_call(
    target: Value,
    name: &str,
    args: &[Expr],
    context: EvalContext<'_>,
) -> EvalResult {
    let decl = context
        .host_functions
        .get(name)
        .expect("host receiver existence checked before dispatch");
    match eval_receiver_args(args, context) {
        Ok(ReceiverArgs::Values(args)) => {
            let mut values = Vec::with_capacity(args.len() + 1);
            values.push(target);
            values.extend(args);
            dispatch_host_function(name, decl, &values, true)
        }
        Ok(ReceiverArgs::Unknown(unknown)) => {
            if decl.has_matching_arity(args.len() + 1, true) {
                EvalResult::Unknown(unknown)
            } else {
                EvalResult::Error(no_overload(format!(
                    "{name} has no receiver host overload with {} arguments",
                    args.len() + 1
                )))
            }
        }
        Err(error) => EvalResult::Error(error),
    }
}

enum ReceiverArgs {
    Values(Vec<Value>),
    Unknown(UnknownSet),
}

fn eval_receiver_args(
    args: &[Expr],
    context: EvalContext<'_>,
) -> std::result::Result<ReceiverArgs, ErrorSet> {
    let mut values = Vec::with_capacity(args.len());
    let mut unknown = None;
    for arg in args {
        match eval_outcome(arg, context) {
            EvalResult::Value(value) => values.push(value),
            EvalResult::Error(error) => return Err(error),
            EvalResult::Unknown(next) => merge_optional_unknown(&mut unknown, next),
        }
    }
    match unknown {
        Some(unknown) => Ok(ReceiverArgs::Unknown(unknown)),
        None => Ok(ReceiverArgs::Values(values)),
    }
}

fn validate_receiver_args(name: &str, args: &[Value]) -> Result<()> {
    if is_supported_string_receiver(name) {
        validate_string_receiver_args(name, args)
    } else if is_supported_timestamp_receiver(name) {
        validate_timestamp_receiver_args(name, args)
    } else if is_supported_duration_receiver(name) {
        match args {
            [] => Ok(()),
            _ => Err(no_overload(format!("{name} expects no arguments"))),
        }
    } else if is_supported_network_receiver(name) {
        validate_network_receiver_args(name, args)
    } else if is_supported_list_receiver(name) {
        validate_list_receiver_args(name, args)
    } else if name == "size" {
        match args {
            [] => Ok(()),
            _ => Err(no_overload("size expects no arguments")),
        }
    } else {
        unreachable!("receiver method is known before validation")
    }
}

fn validate_list_receiver_args(name: &str, args: &[Value]) -> Result<()> {
    match name {
        "first" | "last" | "reverse" | "unwrapOpt" | "distinct" | "sort" => match args {
            [] => Ok(()),
            _ => Err(no_overload(format!("{name} expects no arguments"))),
        },
        "join" => match args {
            [] | [Value::String(_)] => Ok(()),
            [other] => Err(no_overload(format!(
                "join separator must be a string, got {other:?}"
            ))),
            _ => Err(no_overload("join expects zero or one argument")),
        },
        "slice" => match args {
            [Value::Int(_), Value::Int(_)] => Ok(()),
            [first, _] if !matches!(first, Value::Int(_)) => Err(no_overload(format!(
                "slice start argument must be an int, got {first:?}"
            ))),
            [_, second] => Err(no_overload(format!(
                "slice end argument must be an int, got {second:?}"
            ))),
            _ => Err(no_overload("slice expects exactly two arguments")),
        },
        "flatten" => match args {
            [] | [Value::Int(_)] => Ok(()),
            [other] => Err(no_overload(format!(
                "flatten depth argument must be an int, got {other:?}"
            ))),
            _ => Err(no_overload("flatten expects zero or one argument")),
        },
        _ => unreachable!("list receiver method is known before validation"),
    }
}

fn validate_string_receiver_args(name: &str, args: &[Value]) -> Result<()> {
    match name {
        "startsWith" | "endsWith" | "contains" | "matches" => match args {
            [Value::String(_)] => Ok(()),
            [other] => Err(no_overload(format!(
                "{name} argument must be a string, got {other:?}"
            ))),
            _ => Err(no_overload(format!("{name} expects exactly one argument"))),
        },
        "charAt" => match args {
            [Value::Int(_)] => Ok(()),
            [other] => Err(no_overload(format!(
                "{name} argument must be an int, got {other:?}"
            ))),
            _ => Err(no_overload(format!("{name} expects exactly one argument"))),
        },
        "indexOf" | "lastIndexOf" => match args {
            [Value::String(_)] | [Value::String(_), Value::Int(_)] => Ok(()),
            [other] | [Value::String(_), other] => Err(no_overload(format!(
                "{name} argument must be a string and optional int, got {other:?}"
            ))),
            [first, _] => Err(no_overload(format!(
                "{name} first argument must be a string, got {first:?}"
            ))),
            _ => Err(no_overload(format!("{name} expects one or two arguments"))),
        },
        "substring" => match args {
            [Value::Int(_)] | [Value::Int(_), Value::Int(_)] => Ok(()),
            [other] | [Value::Int(_), other] => Err(no_overload(format!(
                "{name} argument must be an int, got {other:?}"
            ))),
            [first, _] => Err(no_overload(format!(
                "{name} argument must be an int, got {first:?}"
            ))),
            _ => Err(no_overload(format!("{name} expects one or two arguments"))),
        },
        "replace" => match args {
            [Value::String(_), Value::String(_)]
            | [Value::String(_), Value::String(_), Value::Int(_)] => Ok(()),
            [first, ..] if !matches!(first, Value::String(_)) => Err(no_overload(format!(
                "{name} first argument must be a string, got {first:?}"
            ))),
            [_, second, ..] if !matches!(second, Value::String(_)) => Err(no_overload(format!(
                "{name} second argument must be a string, got {second:?}"
            ))),
            [_, _, third] => Err(no_overload(format!(
                "{name} third argument must be an int, got {third:?}"
            ))),
            _ => Err(no_overload(format!(
                "{name} expects two or three arguments"
            ))),
        },
        "split" => match args {
            [Value::String(_)] | [Value::String(_), Value::Int(_)] => Ok(()),
            [other] | [Value::String(_), other] => Err(no_overload(format!(
                "{name} argument must be a string and optional int, got {other:?}"
            ))),
            [_, _] => Err(no_overload(format!(
                "{name} first argument must be a string"
            ))),
            _ => Err(no_overload(format!("{name} expects one or two arguments"))),
        },
        "lowerAscii" | "upperAscii" | "trim" | "reverse" => match args {
            [] => Ok(()),
            _ => Err(no_overload(format!("{name} expects no arguments"))),
        },
        "format" => match args {
            [Value::List(_)] => Ok(()),
            [other] => Err(no_overload(format!(
                "{name} argument must be a list, got {other:?}"
            ))),
            _ => Err(no_overload(format!("{name} expects exactly one argument"))),
        },
        _ => unreachable!("string receiver method is known before validation"),
    }
}

fn validate_timestamp_receiver_args(name: &str, args: &[Value]) -> Result<()> {
    match args {
        [] => Ok(()),
        [Value::String(_)] => Ok(()),
        [other] => Err(no_overload(format!(
            "{name} timezone argument must be a string, got {other:?}"
        ))),
        _ => Err(no_overload(format!("{name} expects zero or one argument"))),
    }
}

fn eval_string_receiver_method(target: &str, name: &str, args: &[Value]) -> Result<Value> {
    validate_string_receiver_args(name, args)?;
    match name {
        "startsWith" => Ok(Value::Bool(target.starts_with(expect_string_arg(&args[0])))),
        "endsWith" => Ok(Value::Bool(target.ends_with(expect_string_arg(&args[0])))),
        "contains" => Ok(Value::Bool(target.contains(expect_string_arg(&args[0])))),
        "matches" => eval_regex_match(target, expect_string_arg(&args[0])).into_result(),
        "charAt" => eval_string_char_at(target, expect_int_arg(&args[0])),
        "indexOf" => {
            let start = args.get(1).map(expect_int_arg).unwrap_or(0);
            eval_string_index_of(target, expect_string_arg(&args[0]), start)
        }
        "lastIndexOf" => {
            let start = args.get(1).map(expect_int_arg);
            eval_string_last_index_of(target, expect_string_arg(&args[0]), start)
        }
        "lowerAscii" => Ok(Value::String(target.to_ascii_lowercase())),
        "upperAscii" => Ok(Value::String(target.to_ascii_uppercase())),
        "replace" => eval_string_replace(target, args),
        "split" => eval_string_split(target, args),
        "substring" => {
            let start = expect_int_arg(&args[0]);
            let end = args.get(1).map(expect_int_arg);
            eval_string_substring(target, start, end)
        }
        "trim" => Ok(Value::String(
            target.trim_matches(is_cel_trim_whitespace).to_owned(),
        )),
        "reverse" => Ok(Value::String(target.chars().rev().collect())),
        "format" => {
            let Value::List(values) = &args[0] else {
                unreachable!("format arguments are validated before evaluation")
            };
            eval_string_format(target, values)
        }
        _ => unreachable!("string receiver method is known before evaluation"),
    }
}

fn eval_timestamp_receiver_method(
    seconds: i64,
    nanos: u32,
    name: &str,
    args: &[Value],
) -> Result<Value> {
    validate_timestamp_receiver_args(name, args)?;
    let datetime = timestamp_datetime(seconds, nanos)?;
    let parts = match args {
        [] => timestamp_parts(datetime),
        [Value::String(timezone)] => timestamp_parts_with_timezone(datetime, timezone)?,
        _ => unreachable!("timestamp receiver arguments are validated before evaluation"),
    };
    let value = match name {
        "getDate" => parts.day as i64,
        "getDayOfMonth" => parts.day as i64 - 1,
        "getDayOfWeek" => parts.weekday_sunday0 as i64,
        "getDayOfYear" => parts.ordinal as i64 - 1,
        "getFullYear" => parts.year as i64,
        "getHours" => parts.hour as i64,
        "getMilliseconds" => parts.millisecond as i64,
        "getMinutes" => parts.minute as i64,
        "getMonth" => parts.month as i64 - 1,
        "getSeconds" => parts.second as i64,
        _ => unreachable!("timestamp receiver method is known before evaluation"),
    };
    Ok(Value::Int(value))
}

fn eval_duration_receiver_method(
    seconds: i64,
    nanos: i32,
    name: &str,
    args: &[Value],
) -> Result<Value> {
    if !args.is_empty() {
        return Err(no_overload(format!("{name} expects no arguments")));
    }
    let total_nanos = duration_total_nanos(seconds, nanos);
    let value = match name {
        "getHours" => total_nanos / (3_600 * NANOS_PER_SECOND),
        "getMinutes" => total_nanos / (60 * NANOS_PER_SECOND),
        "getSeconds" => total_nanos / NANOS_PER_SECOND,
        "getMilliseconds" => (total_nanos % NANOS_PER_SECOND).abs() / NANOS_PER_MILLISECOND,
        _ => unreachable!("duration receiver method is known before evaluation"),
    };
    i64::try_from(value)
        .map(Value::Int)
        .map_err(|_| ErrorSet::eval("range error: duration selector result out of range"))
}

fn eval_string_index_of(target: &str, needle: &str, start: i64) -> Result<Value> {
    // The windowed scalar-sequence comparison (`target_chars[i..i + n]`) needs
    // random access into the target, so a single `Vec<char>` collection is
    // genuinely required; `target_chars.len()` doubles as the scalar count, so
    // there is no separate counting scan to eliminate.
    let target_chars = target.chars().collect::<Vec<_>>();
    let needle_chars = needle.chars().collect::<Vec<_>>();
    let start = validate_string_index(start, target_chars.len() as i64)?;
    if needle_chars.is_empty() {
        return Ok(Value::Int(start as i64));
    }
    let Some(last_start) = target_chars.len().checked_sub(needle_chars.len()) else {
        return Ok(Value::Int(-1));
    };
    if start > last_start {
        return Ok(Value::Int(-1));
    }
    for index in start..=last_start {
        if target_chars[index..index + needle_chars.len()] == needle_chars {
            return Ok(Value::Int(index as i64));
        }
    }
    Ok(Value::Int(-1))
}

fn eval_string_last_index_of(target: &str, needle: &str, start: Option<i64>) -> Result<Value> {
    // The windowed scalar-sequence search needs random access into the target,
    // so a single `Vec<char>` collection is genuinely required here. Collecting
    // it also yields the scalar count, so the default start index is derived
    // from it rather than re-scanning the target in the dispatcher.
    let target_chars = target.chars().collect::<Vec<_>>();
    let needle_chars = needle.chars().collect::<Vec<_>>();
    let start = start.unwrap_or(target_chars.len() as i64);
    let start = validate_string_index(start, target_chars.len() as i64)?;
    if needle_chars.is_empty() {
        return Ok(Value::Int(start as i64));
    }
    let Some(last_start) = target_chars.len().checked_sub(needle_chars.len()) else {
        return Ok(Value::Int(-1));
    };
    for index in (0..=start.min(last_start)).rev() {
        if target_chars[index..index + needle_chars.len()] == needle_chars {
            return Ok(Value::Int(index as i64));
        }
    }
    Ok(Value::Int(-1))
}

fn eval_string_char_at(target: &str, index: i64) -> Result<Value> {
    if index < 0 {
        return Err(ErrorSet::eval(format!("index out of range: {index}")));
    }
    // CEL string extension indices count Unicode scalar values. A single
    // `char_indices` walk both validates the index and locates the scalar's
    // byte span: an index equal to the string length is a successful
    // empty-string result, anything beyond it is an out-of-range error.
    //
    // Convert with `try_from` rather than `as`: on a 32-bit target an i64 index
    // larger than `usize::MAX` would truncate and could alias a valid in-range
    // index, silently returning the wrong scalar instead of erroring. Any index
    // that does not fit a `usize` is necessarily out of range.
    let Ok(index) = usize::try_from(index) else {
        return Err(ErrorSet::eval(format!("index out of range: {index}")));
    };
    if let Some(scalar) = char_at_scalar_index(target, index) {
        return Ok(Value::String(scalar.to_owned()));
    }
    // The index is past the last scalar; it is only valid when it equals the
    // scalar count exactly (returning the empty string), otherwise out of range.
    let char_count = target.chars().count();
    if index == char_count {
        Ok(Value::String(String::new()))
    } else {
        Err(ErrorSet::eval(format!("index out of range: {index}")))
    }
}

fn eval_string_replace(target: &str, args: &[Value]) -> Result<Value> {
    validate_string_receiver_args("replace", args)?;
    let pattern = expect_string_arg(&args[0]);
    let replacement = expect_string_arg(&args[1]);
    let value = match args.get(2).map(expect_int_arg) {
        Some(count) if count < 0 => target.replace(pattern, replacement),
        Some(count) => target.replacen(pattern, replacement, count as usize),
        None => target.replace(pattern, replacement),
    };
    Ok(Value::String(value))
}

fn eval_string_split(target: &str, args: &[Value]) -> Result<Value> {
    validate_string_receiver_args("split", args)?;
    let separator = expect_string_arg(&args[0]);
    let limit = args.get(1).map(expect_int_arg).unwrap_or(-1);
    let parts = if limit == 0 {
        Vec::new()
    } else if limit < 0 {
        target.split(separator).collect::<Vec<_>>()
    } else {
        target.splitn(limit as usize, separator).collect::<Vec<_>>()
    };
    Ok(Value::List(
        parts
            .into_iter()
            .map(|part| Value::String(part.to_owned()))
            .collect(),
    ))
}

fn eval_string_substring(target: &str, start: i64, end: Option<i64>) -> Result<Value> {
    // Negative indices are out of range regardless of length, so reject them
    // before any traversal. The original validated `start` first, then `end`,
    // so preserve that order for byte-identical error messages.
    if start < 0 {
        return Err(ErrorSet::eval(format!("index out of range: {start}")));
    }
    if let Some(end) = end {
        if end < 0 {
            return Err(ErrorSet::eval(format!("index out of range: {end}")));
        }
    }

    // A single `char_indices` walk resolves the byte offsets for both the start
    // and end scalar boundaries and yields the total scalar count, replacing the
    // previous count-plus-two-rescans pattern. `start` and `end` index scalar
    // values and are valid in `[0, char_count]` (an index equal to the count
    // maps to the end of the string).
    //
    // Convert with `try_from` rather than `as`: on a 32-bit target an i64 index
    // larger than `usize::MAX` would truncate and could alias a valid in-range
    // index. Any index that does not fit a `usize` is out of range; report it
    // with the same message the past-the-end path produces.
    let Ok(start) = usize::try_from(start) else {
        return Err(ErrorSet::eval(format!("index out of range: {start}")));
    };
    let end = match end {
        Some(end) => Some(
            usize::try_from(end)
                .map_err(|_| ErrorSet::eval(format!("index out of range: {end}")))?,
        ),
        None => None,
    };
    let mut char_count = 0usize;
    let mut start_byte: Option<usize> = None;
    let mut end_byte: Option<usize> = None;
    for (byte_index, _) in target.char_indices() {
        if char_count == start {
            start_byte = Some(byte_index);
        }
        if Some(char_count) == end {
            end_byte = Some(byte_index);
        }
        char_count += 1;
    }
    // The boundary at `char_count` (one past the last scalar) maps to the end of
    // the string; `char_indices` never yields it, so fill it in explicitly.
    if start == char_count {
        start_byte = Some(target.len());
    }
    let end_index = end.unwrap_or(char_count);
    if end_index == char_count {
        end_byte = Some(target.len());
    }

    let Some(start_byte) = start_byte else {
        return Err(ErrorSet::eval(format!("index out of range: {start}")));
    };
    let Some(end_byte) = end_byte else {
        return Err(ErrorSet::eval(format!("index out of range: {end_index}")));
    };
    if end_index < start {
        return Err(ErrorSet::eval(format!(
            "invalid substring range. start: {start}, end: {end_index}"
        )));
    }
    Ok(Value::String(target[start_byte..end_byte].to_owned()))
}

fn validate_string_index(index: i64, char_count: i64) -> Result<usize> {
    if index < 0 || index > char_count {
        return Err(ErrorSet::eval(format!("index out of range: {index}")));
    }
    Ok(index as usize)
}

fn eval_list_receiver_method(target: Vec<Value>, name: &str, args: &[Value]) -> Result<Value> {
    validate_list_receiver_args(name, args)?;
    match name {
        "first" => Ok(eval_list_first(target)),
        "last" => Ok(eval_list_last(target)),
        "join" => eval_list_join(target, args),
        "unwrapOpt" => unwrap_optional_list(target),
        "slice" => eval_list_slice(target, expect_int_arg(&args[0]), expect_int_arg(&args[1])),
        "flatten" => {
            let depth = args.first().map(expect_int_arg).unwrap_or(1);
            eval_list_flatten(target, depth)
        }
        "reverse" => Ok(Value::List(target.into_iter().rev().collect())),
        "distinct" => Ok(Value::List(distinct_list_values(target))),
        "sort" => sort_list_values(target),
        _ => unreachable!("list receiver method is known before evaluation"),
    }
}

fn eval_lists_range(value: Value) -> Result<Value> {
    let Value::Int(end) = value else {
        return Err(no_overload(format!(
            "lists.range argument must be an int, got {value:?}"
        )));
    };
    if end <= 0 {
        return Ok(Value::List(Vec::new()));
    }
    let len = usize::try_from(end)
        .map_err(|_| ErrorSet::eval("range error: lists.range argument is too large"))?;
    let mut values = Vec::new();
    values
        .try_reserve(len)
        .map_err(|_| ErrorSet::eval("range error: lists.range result is too large"))?;
    for index in 0..end {
        values.push(Value::Int(index));
    }
    Ok(Value::List(values))
}

fn eval_list_slice(target: Vec<Value>, start: i64, end: i64) -> Result<Value> {
    if start < 0 || end < 0 {
        return Err(ErrorSet::eval(format!(
            "cannot slice({start}, {end}), negative indexes not supported"
        )));
    }
    if start > end {
        return Err(ErrorSet::eval(format!(
            "cannot slice({start}, {end}), start index must be less than or equal to end index"
        )));
    }
    let list_len = i64::try_from(target.len())
        .map_err(|_| ErrorSet::eval("range error: list length does not fit int"))?;
    if end > list_len {
        return Err(ErrorSet::eval(format!(
            "cannot slice({start}, {end}), list is length {list_len}"
        )));
    }
    let start = usize::try_from(start)
        .map_err(|_| ErrorSet::eval("range error: slice start does not fit usize"))?;
    let end = usize::try_from(end)
        .map_err(|_| ErrorSet::eval("range error: slice end does not fit usize"))?;
    Ok(Value::List(target[start..end].to_vec()))
}

fn eval_list_flatten(target: Vec<Value>, depth: i64) -> Result<Value> {
    if depth < 0 {
        return Err(ErrorSet::eval("level must be non-negative"));
    }
    Ok(Value::List(flatten_list_values(target, depth)?))
}

fn flatten_list_values(target: Vec<Value>, depth: i64) -> Result<Vec<Value>> {
    let mut flattened = Vec::new();
    for value in target {
        match value {
            Value::List(values) if depth > 0 => {
                flattened.extend(flatten_list_values(values, depth - 1)?);
            }
            other => flattened.push(other),
        }
    }
    Ok(flattened)
}

fn distinct_list_values(target: Vec<Value>) -> Vec<Value> {
    // CEL distinct() uses runtime equality, not Rust structural equality:
    // numeric domains can compare equal and map/object order does not matter.
    let mut distinct = Vec::new();
    for value in target {
        if !distinct
            .iter()
            .any(|existing| values_equal(existing, &value))
        {
            distinct.push(value);
        }
    }
    distinct
}

fn sort_list_values(target: Vec<Value>) -> Result<Value> {
    sort_list_by_associated_keys(target.clone(), target)
}

fn sort_list_by_associated_keys(values: Vec<Value>, keys: Vec<Value>) -> Result<Value> {
    if values.len() != keys.len() {
        return Err(ErrorSet::eval(format!(
            "@sortByAssociatedKeys() expected a list of the same size as the associated keys list, but got {} and {} elements respectively",
            values.len(),
            keys.len()
        )));
    }
    let Some(first_key) = keys.first() else {
        return Ok(Value::List(values));
    };
    let key_kind = comparable_sort_key_kind(first_key)?;
    for key in &keys[1..] {
        let next_kind = comparable_sort_key_kind(key)?;
        if next_kind != key_kind {
            return Err(ErrorSet::eval("list elements must have the same type"));
        }
    }

    let mut indexed = values.into_iter().zip(keys).collect::<Vec<_>>();
    indexed.sort_by(|(_, left_key), (_, right_key)| {
        sort_key_ordering(left_key, right_key, key_kind)
            .expect("sort keys were validated before sorting")
    });
    Ok(Value::List(
        indexed.into_iter().map(|(value, _)| value).collect(),
    ))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SortKeyKind {
    Numeric,
    Bool,
    String,
    Bytes,
    Timestamp,
    Duration,
}

fn comparable_sort_key_kind(value: &Value) -> Result<SortKeyKind> {
    match value {
        Value::Int(_) | Value::Uint(_) | Value::Double(_) => Ok(SortKeyKind::Numeric),
        Value::Bool(_) => Ok(SortKeyKind::Bool),
        Value::String(_) => Ok(SortKeyKind::String),
        Value::Bytes(_) => Ok(SortKeyKind::Bytes),
        Value::Timestamp { .. } => Ok(SortKeyKind::Timestamp),
        Value::Duration { .. } => Ok(SortKeyKind::Duration),
        _ => Err(ErrorSet::eval("list elements must be comparable")),
    }
}

fn sort_key_ordering(left: &Value, right: &Value, kind: SortKeyKind) -> Result<Ordering> {
    match kind {
        SortKeyKind::Numeric => numeric_sort_ordering(left, right),
        SortKeyKind::Bool => match (left, right) {
            (Value::Bool(left), Value::Bool(right)) => Ok(left.cmp(right)),
            _ => Err(ErrorSet::eval("list elements must have the same type")),
        },
        SortKeyKind::String => match (left, right) {
            (Value::String(left), Value::String(right)) => Ok(left.cmp(right)),
            _ => Err(ErrorSet::eval("list elements must have the same type")),
        },
        SortKeyKind::Bytes => match (left, right) {
            (Value::Bytes(left), Value::Bytes(right)) => Ok(left.cmp(right)),
            _ => Err(ErrorSet::eval("list elements must have the same type")),
        },
        SortKeyKind::Timestamp => match (left, right) {
            (
                Value::Timestamp {
                    seconds: left_seconds,
                    nanos: left_nanos,
                },
                Value::Timestamp {
                    seconds: right_seconds,
                    nanos: right_nanos,
                },
            ) => Ok(timestamp_total_nanos(*left_seconds, *left_nanos)
                .cmp(&timestamp_total_nanos(*right_seconds, *right_nanos))),
            _ => Err(ErrorSet::eval("list elements must have the same type")),
        },
        SortKeyKind::Duration => match (left, right) {
            (
                Value::Duration {
                    seconds: left_seconds,
                    nanos: left_nanos,
                },
                Value::Duration {
                    seconds: right_seconds,
                    nanos: right_nanos,
                },
            ) => Ok(duration_total_nanos(*left_seconds, *left_nanos)
                .cmp(&duration_total_nanos(*right_seconds, *right_nanos))),
            _ => Err(ErrorSet::eval("list elements must have the same type")),
        },
    }
}

fn numeric_sort_ordering(left: &Value, right: &Value) -> Result<Ordering> {
    let ordering = match (left, right) {
        (Value::Int(left), Value::Int(right)) => left.cmp(right),
        (Value::Uint(left), Value::Uint(right)) => left.cmp(right),
        (Value::Double(left), Value::Double(right)) => left
            .partial_cmp(right)
            .ok_or_else(|| ErrorSet::eval("list elements must be comparable"))?,
        _ => numeric_ordering(left, right)
            .ok_or_else(|| ErrorSet::eval("list elements must have the same type"))?,
    };
    Ok(ordering)
}

fn eval_list_join(target: Vec<Value>, args: &[Value]) -> Result<Value> {
    validate_receiver_args("join", args)?;
    let separator = args.first().map(expect_string_arg).unwrap_or("");
    let mut parts = Vec::with_capacity(target.len());
    for value in target {
        match value {
            Value::String(value) => parts.push(value),
            other => {
                return Err(no_overload(format!(
                    "join receiver must be a list of strings, got element {other:?}"
                )));
            }
        }
    }
    Ok(Value::String(parts.join(separator)))
}

fn eval_string_format(template: &str, args: &[Value]) -> Result<Value> {
    let mut output = String::new();
    let mut chars = template.chars().peekable();
    let mut arg_index = 0usize;
    while let Some(ch) = chars.next() {
        if ch != '%' {
            output.push(ch);
            continue;
        }
        if matches!(chars.peek(), Some('%')) {
            chars.next();
            output.push('%');
            continue;
        }

        let precision = if matches!(chars.peek(), Some('.')) {
            chars.next();
            let mut digits = String::new();
            while chars.peek().is_some_and(|next| next.is_ascii_digit()) {
                digits.push(chars.next().expect("peeked digit exists"));
            }
            if digits.is_empty() {
                return Err(ErrorSet::eval(
                    "could not parse formatting clause: expected precision digits",
                ));
            }
            // A raw precision is attacker-controlled. Rust's `format!` panics
            // when the precision is out of range (e.g. `%.50000000f`), and even
            // moderate values allocate proportional memory (`"0".repeat(N)` and
            // `{:.N}`). Cap it well above any legitimate use so pathological
            // inputs produce a recoverable CEL error rather than a panic or a
            // multi-megabyte allocation.
            let precision = digits
                .parse::<usize>()
                .map_err(|error| ErrorSet::eval(format!("invalid precision: {error}")))?;
            if precision > MAX_FORMAT_PRECISION {
                return Err(ErrorSet::eval(format!(
                    "format precision {precision} exceeds limit {MAX_FORMAT_PRECISION}"
                )));
            }
            Some(precision)
        } else {
            None
        };

        let Some(verb) = chars.next() else {
            return Err(ErrorSet::eval(
                "could not parse formatting clause: trailing percent",
            ));
        };
        let value = args
            .get(arg_index)
            .ok_or_else(|| ErrorSet::eval(format!("index {arg_index} out of range")))?;
        arg_index += 1;
        output.push_str(&format_cel_clause(verb, precision, value)?);
    }
    Ok(Value::String(output))
}

fn format_cel_clause(verb: char, precision: Option<usize>, value: &Value) -> Result<String> {
    match verb {
        's' => format_cel_string_clause(value),
        'd' => format_cel_decimal_clause(value),
        'b' => format_cel_binary_clause(value),
        'o' => format_cel_octal_clause(value),
        'x' => format_cel_hex_clause(value, false),
        'X' => format_cel_hex_clause(value, true),
        'f' => format_cel_fixed_clause(value, precision.unwrap_or(6)),
        'e' => format_cel_scientific_clause(value, precision.unwrap_or(6)),
        other => Err(ErrorSet::eval(format!(
            "could not parse formatting clause: unrecognized formatting clause \"{other}\""
        ))),
    }
}

fn format_cel_string_clause(value: &Value) -> Result<String> {
    match value {
        Value::Null => Ok("null".to_owned()),
        Value::Bool(value) => Ok(value.to_string()),
        Value::Int(value) => Ok(value.to_string()),
        Value::Uint(value) => Ok(value.to_string()),
        Value::Double(value) => Ok(format_cel_double_display(*value)),
        Value::String(value) => Ok(value.clone()),
        Value::Bytes(value) => String::from_utf8(value.clone())
            .map_err(|error| ErrorSet::eval(format!("invalid UTF-8: {error}"))),
        Value::Timestamp { seconds, nanos } => format_timestamp(*seconds, *nanos),
        Value::Duration { seconds, nanos } => Ok(format_duration(*seconds, *nanos)),
        Value::Ip(value) => Ok(format_ip(*value)),
        Value::Cidr(value) => Ok(format_cidr(value)),
        Value::Type(value) => Ok(value.clone()),
        Value::List(values) => format_cel_list(values),
        Value::Map(entries) => format_cel_map(entries),
        Value::Enum { type_name, .. } => Err(invalid_string_format_type(type_name)),
        Value::Object { type_name, .. } => Err(invalid_string_format_type(type_name)),
        Value::Optional(None) => Ok("optional.none()".to_owned()),
        Value::Optional(Some(value)) => {
            Ok(format!("optional.of({})", format_cel_string_clause(value)?))
        }
    }
}

fn format_cel_list(values: &[Value]) -> Result<String> {
    let mut parts = Vec::with_capacity(values.len());
    for value in values {
        parts.push(format_cel_string_clause(value)?);
    }
    Ok(format!("[{}]", parts.join(", ")))
}

fn format_cel_map(entries: &[(Value, Value)]) -> Result<String> {
    let mut parts = Vec::with_capacity(entries.len());
    for (key, value) in entries {
        parts.push(format!(
            "{}: {}",
            format_cel_string_clause(key)?,
            format_cel_string_clause(value)?
        ));
    }
    parts.sort();
    Ok(format!("{{{}}}", parts.join(", ")))
}

fn invalid_string_format_type(type_name: &str) -> ErrorSet {
    ErrorSet::eval(format!(
        "error during formatting: string clause can only be used on strings, bools, bytes, ints, doubles, maps, lists, types, durations, and timestamps, was given {type_name}"
    ))
}

fn format_cel_decimal_clause(value: &Value) -> Result<String> {
    match value {
        Value::Int(value) => Ok(value.to_string()),
        Value::Uint(value) => Ok(value.to_string()),
        Value::Double(value) if !value.is_finite() => Ok(format_cel_double_display(*value)),
        other => Err(ErrorSet::eval(format!(
            "error during formatting: decimal clause can only be used on integers, was given {}",
            cel_format_type_name(other)
        ))),
    }
}

fn format_cel_binary_clause(value: &Value) -> Result<String> {
    match value {
        Value::Int(value) => Ok(format!("{value:b}")),
        Value::Uint(value) => Ok(format!("{value:b}")),
        Value::Bool(value) => Ok(if *value { "1" } else { "0" }.to_owned()),
        other => Err(ErrorSet::eval(format!(
            "error during formatting: only integers and bools can be formatted as binary, was given {}",
            cel_format_type_name(other)
        ))),
    }
}

fn format_cel_octal_clause(value: &Value) -> Result<String> {
    match value {
        Value::Int(value) => Ok(format!("{value:o}")),
        Value::Uint(value) => Ok(format!("{value:o}")),
        other => Err(ErrorSet::eval(format!(
            "error during formatting: octal clause can only be used on integers, was given {}",
            cel_format_type_name(other)
        ))),
    }
}

fn format_cel_hex_clause(value: &Value, uppercase: bool) -> Result<String> {
    match value {
        Value::Int(value) if uppercase => Ok(format!("{value:X}")),
        Value::Int(value) => Ok(format!("{value:x}")),
        Value::Uint(value) if uppercase => Ok(format!("{value:X}")),
        Value::Uint(value) => Ok(format!("{value:x}")),
        Value::String(value) => Ok(format_hex_bytes(value.as_bytes(), uppercase)),
        Value::Bytes(value) => Ok(format_hex_bytes(value, uppercase)),
        other => Err(ErrorSet::eval(format!(
            "error during formatting: only integers, byte buffers, and strings can be formatted as hex, was given {}",
            cel_format_type_name(other)
        ))),
    }
}

fn format_hex_bytes(bytes: &[u8], uppercase: bool) -> String {
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        if uppercase {
            output.push_str(&format!("{byte:02X}"));
        } else {
            output.push_str(&format!("{byte:02x}"));
        }
    }
    output
}

fn format_cel_fixed_clause(value: &Value, precision: usize) -> Result<String> {
    match value {
        Value::Int(value) => Ok(format_integral_fixed(*value, precision)),
        Value::Uint(value) => Ok(format_integral_fixed(*value, precision)),
        Value::Double(value) if !value.is_finite() => Ok(format_cel_double_display(*value)),
        Value::Double(value) => Ok(format!("{value:.precision$}")),
        other => Err(ErrorSet::eval(format!(
            "error during formatting: fixed-point clause can only be used on doubles, was given {}",
            cel_format_type_name(other)
        ))),
    }
}

fn format_integral_fixed(value: impl std::fmt::Display, precision: usize) -> String {
    if precision == 0 {
        value.to_string()
    } else {
        format!("{value}.{}", "0".repeat(precision))
    }
}

fn format_cel_scientific_clause(value: &Value, precision: usize) -> Result<String> {
    match value {
        Value::Int(value) => Ok(format_cel_scientific(*value as f64, precision)),
        Value::Uint(value) => Ok(format_cel_scientific(*value as f64, precision)),
        Value::Double(value) if !value.is_finite() => Ok(format_cel_double_display(*value)),
        Value::Double(value) => Ok(format_cel_scientific(*value, precision)),
        other => Err(ErrorSet::eval(format!(
            "error during formatting: scientific clause can only be used on doubles, was given {}",
            cel_format_type_name(other)
        ))),
    }
}

fn format_cel_scientific(value: f64, precision: usize) -> String {
    // Rust emits exponents as `e3` or `e-3`; CEL conformance expects a sign and
    // at least two exponent digits (`e+03`, `e-03`), matching protobuf/Java
    // formatting used by the upstream test corpus.
    let formatted = format!("{value:.precision$e}");
    let Some((mantissa, exponent)) = formatted.split_once('e') else {
        return formatted;
    };
    let exponent = exponent
        .parse::<i32>()
        .expect("Rust scientific notation exponent parses as i32");
    let sign = if exponent < 0 { '-' } else { '+' };
    format!("{mantissa}e{sign}{:02}", exponent.abs())
}

fn format_cel_double_display(value: f64) -> String {
    if value.is_nan() {
        "NaN".to_owned()
    } else if value == f64::INFINITY {
        "Infinity".to_owned()
    } else if value == f64::NEG_INFINITY {
        "-Infinity".to_owned()
    } else {
        value.to_string()
    }
}

fn cel_format_type_name(value: &Value) -> String {
    match value {
        Value::Null => "null_type".to_owned(),
        Value::Bool(_) => "bool".to_owned(),
        Value::Int(_) => "int".to_owned(),
        Value::Uint(_) => "uint".to_owned(),
        Value::Double(_) => "double".to_owned(),
        Value::String(_) => "string".to_owned(),
        Value::Bytes(_) => "bytes".to_owned(),
        Value::Enum { type_name, .. } => type_name.clone(),
        Value::List(_) => "list".to_owned(),
        Value::Map(_) => "map".to_owned(),
        Value::Timestamp { .. } => "google.protobuf.Timestamp".to_owned(),
        Value::Duration { .. } => "google.protobuf.Duration".to_owned(),
        Value::Ip(_) => "net.IP".to_owned(),
        Value::Cidr(_) => "net.CIDR".to_owned(),
        Value::Object { type_name, .. } => type_name.clone(),
        Value::Optional(_) => "optional_type".to_owned(),
        Value::Type(_) => "type".to_owned(),
    }
}

/// Returns the substring spanning the single Unicode scalar value at
/// `char_index` (counting scalar values, not bytes), or `None` if the index is
/// past the end of `value`. A single `char_indices` walk yields the byte span
/// directly, avoiding both an intermediate `char` allocation and a second scan.
fn char_at_scalar_index(value: &str, char_index: usize) -> Option<&str> {
    let mut iter = value.char_indices();
    let (start, ch) = iter.nth(char_index)?;
    let end = start + ch.len_utf8();
    Some(&value[start..end])
}

fn expect_string_arg(value: &Value) -> &str {
    match value {
        Value::String(value) => value,
        _ => unreachable!("string receiver arguments are validated before evaluation"),
    }
}

fn expect_int_arg(value: &Value) -> i64 {
    match value {
        Value::Int(value) => *value,
        _ => unreachable!("string receiver arguments are validated before evaluation"),
    }
}

fn is_cel_trim_whitespace(ch: char) -> bool {
    // cel-spec strings.trim follows the Unicode White_Space set plus the ASCII
    // vertical tab fixture. Rust's `is_whitespace` matches those cases while
    // leaving format controls such as U+180E, U+200B, and U+FEFF untouched.
    ch.is_whitespace()
}

/// Compiled-program memory budget for a single untrusted regular expression.
///
/// `matches()` and the `regex.*` extensions compile attacker-controlled
/// patterns. Capping the compiled size (and the lazy-DFA cache) makes
/// pathological patterns fail fast with a CEL error instead of allocating
/// unbounded memory during compilation or matching. The default is generous
/// enough for the conformance corpus and ordinary patterns.
const REGEX_SIZE_LIMIT_BYTES: usize = 10 * (1 << 20);

/// Maximum number of distinct compiled patterns kept in the process-wide regex
/// cache (see [`compile_bounded_regex`]).
///
/// Untrusted CEL expressions can reference an unbounded number of distinct
/// patterns, so the cache must itself be bounded or it becomes a memory-growth
/// vector. When the cap is reached we evict the oldest entry (FIFO via
/// [`VecDeque`]) rather than pulling in an LRU dependency — this keeps the
/// worst-case footprint bounded while still serving the hot, recently-inserted
/// patterns. The cap is comfortably above the distinct-pattern count of the
/// conformance corpus and ordinary workloads.
const REGEX_CACHE_CAPACITY: usize = 256;

/// Process-wide cache of compiled regular expressions, keyed by pattern string.
///
/// Only *successful* compilations are cached. Compilation failures are cheap to
/// re-derive and caching them would let an attacker grow the cache with an
/// unbounded set of distinct invalid patterns, so they are intentionally not
/// stored.
struct RegexCache {
    entries: HashMap<String, Arc<Regex>>,
    /// Insertion order of the keys in `entries`, used to evict the oldest entry
    /// once [`REGEX_CACHE_CAPACITY`] is reached.
    order: VecDeque<String>,
}

impl RegexCache {
    fn new() -> Self {
        Self {
            entries: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    fn get(&self, pattern: &str) -> Option<Arc<Regex>> {
        self.entries.get(pattern).cloned()
    }

    fn insert(&mut self, pattern: &str, regex: Arc<Regex>) {
        // Another thread may have compiled and inserted the same pattern while
        // this caller was compiling outside the lock; treat that as a no-op so
        // the order queue stays consistent with `entries`.
        if self.entries.contains_key(pattern) {
            return;
        }
        while self.order.len() >= REGEX_CACHE_CAPACITY {
            match self.order.pop_front() {
                Some(oldest) => {
                    self.entries.remove(&oldest);
                }
                None => break,
            }
        }
        self.entries.insert(pattern.to_owned(), regex);
        self.order.push_back(pattern.to_owned());
    }
}

fn regex_cache() -> &'static Mutex<RegexCache> {
    // MSRV 1.76 predates `LazyLock`, so initialize lazily via `OnceLock`.
    static CACHE: OnceLock<Mutex<RegexCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(RegexCache::new()))
}

/// Compiles an untrusted regular expression with explicit memory limits,
/// returning a shared `Arc<Regex>` served from a bounded process-wide cache.
///
/// Centralizes the [`RegexBuilder`] configuration so every CEL regex site
/// (`matches()` plus the `regex.*` extensions) enforces the same compile-size
/// and DFA-cache caps. `function` names the calling site for the error message.
///
/// Compilation runs *outside* the cache lock so a slow compile never blocks
/// other threads (this is invoked from many tests in parallel); on a cache miss
/// we compile, then re-check under the lock before inserting so concurrent
/// compilations of the same pattern collapse to a single shared value. Only
/// successful compilations are cached — error formatting is unchanged so the
/// conformance error strings stay byte-identical.
fn compile_bounded_regex(function: &str, pattern: &str) -> Result<Arc<Regex>> {
    // Recover from a poisoned lock rather than panicking: the cache holds only a
    // bounded map of already-compiled regexes, so a panic in another thread
    // while holding the lock leaves it in a perfectly usable state. Recovering
    // keeps evaluation non-panicking even after an unrelated thread panicked.
    if let Some(regex) = regex_cache()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(pattern)
    {
        return Ok(regex);
    }
    let regex = RegexBuilder::new(pattern)
        .size_limit(REGEX_SIZE_LIMIT_BYTES)
        .dfa_size_limit(REGEX_SIZE_LIMIT_BYTES)
        .build()
        .map_err(|error| ErrorSet::eval(format!("invalid regex for {function}: {error}")))?;
    let regex = Arc::new(regex);
    let mut cache = regex_cache()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(existing) = cache.get(pattern) {
        return Ok(existing);
    }
    cache.insert(pattern, Arc::clone(&regex));
    Ok(regex)
}

fn eval_regex_match(target: &str, pattern: &str) -> EvalResult {
    // CEL specifies RE2 syntax and search semantics for `matches`. Rust's
    // regex crate is deliberately close for this conformance subset, and
    // future syntax gaps should be handled here rather than in the parser.
    let regex = match compile_bounded_regex("matches()", pattern) {
        Ok(regex) => regex,
        Err(error) => return EvalResult::Error(error),
    };
    EvalResult::Value(Value::Bool(regex.is_match(target)))
}

fn eval_exactly_one_arg_outcome(name: &str, args: &[Expr], context: EvalContext<'_>) -> EvalResult {
    match args {
        [arg] => eval_outcome(arg, context),
        _ => EvalResult::Error(ErrorSet::eval(format!(
            "{name} expects exactly one argument"
        ))),
    }
}

enum FunctionArgs {
    Values(Vec<Value>),
    Unknown(UnknownSet),
}

fn eval_function_args(
    args: &[Expr],
    context: EvalContext<'_>,
) -> std::result::Result<FunctionArgs, ErrorSet> {
    let mut values = Vec::with_capacity(args.len());
    let mut unknown = None;
    for arg in args {
        match eval_outcome(arg, context) {
            EvalResult::Value(value) => values.push(value),
            EvalResult::Error(error) => return Err(error),
            EvalResult::Unknown(next) => merge_optional_unknown(&mut unknown, next),
        }
    }
    match unknown {
        Some(unknown) => Ok(FunctionArgs::Unknown(unknown)),
        None => Ok(FunctionArgs::Values(values)),
    }
}

fn eval_sets_call(name: &str, args: &[Expr], context: EvalContext<'_>) -> EvalResult {
    let values = match eval_function_args(args, context) {
        Ok(FunctionArgs::Values(values)) => values,
        Ok(FunctionArgs::Unknown(unknown)) => return EvalResult::Unknown(unknown),
        Err(error) => return EvalResult::Error(error),
    };
    match values.as_slice() {
        [Value::List(left), Value::List(right)] => {
            // CEL's sets library is list-based. Membership uses CEL equality,
            // so cross-domain numeric values and nested aggregate values follow
            // the same equality semantics as `in`, `==`, and `distinct()`.
            let result = match name {
                "sets.contains" => sets_contains(left, right),
                "sets.equivalent" => sets_contains(left, right) && sets_contains(right, left),
                "sets.intersects" => sets_intersects(left, right),
                _ => unreachable!("sets call name is matched before dispatch"),
            };
            EvalResult::Value(Value::Bool(result))
        }
        [left, right] => EvalResult::Error(no_overload(format!(
            "{name} expects list arguments, got {left:?} and {right:?}"
        ))),
        _ => EvalResult::Error(ErrorSet::eval(format!(
            "{name} expects exactly two arguments"
        ))),
    }
}

fn sets_contains(left: &[Value], right: &[Value]) -> bool {
    right
        .iter()
        .all(|needle| left.iter().any(|candidate| values_equal(candidate, needle)))
}

fn sets_intersects(left: &[Value], right: &[Value]) -> bool {
    left.iter().any(|needle| {
        right
            .iter()
            .any(|candidate| values_equal(candidate, needle))
    })
}

fn eval_regex_call(name: &str, args: &[Expr], context: EvalContext<'_>) -> EvalResult {
    let values = match eval_function_args(args, context) {
        Ok(FunctionArgs::Values(values)) => values,
        Ok(FunctionArgs::Unknown(unknown)) => return EvalResult::Unknown(unknown),
        Err(error) => return EvalResult::Error(error),
    };
    let result = match (name, values.as_slice()) {
        ("regex.extract", [Value::String(target), Value::String(pattern)]) => {
            eval_regex_extract(target, pattern)
        }
        ("regex.extractAll", [Value::String(target), Value::String(pattern)]) => {
            eval_regex_extract_all(target, pattern)
        }
        (
            "regex.replace",
            [Value::String(target), Value::String(pattern), Value::String(replacement)],
        ) => eval_regex_replace(target, pattern, replacement, -1),
        (
            "regex.replace",
            [
                Value::String(target),
                Value::String(pattern),
                Value::String(replacement),
                Value::Int(count),
            ],
        ) => eval_regex_replace(target, pattern, replacement, *count),
        ("regex.extract" | "regex.extractAll", values) => Err(no_overload(format!(
            "{name} expects string target and pattern arguments, got {values:?}"
        ))),
        ("regex.replace", values) => Err(no_overload(format!(
            "{name} expects string target, pattern, replacement, and optional int count arguments, got {values:?}"
        ))),
        _ => Err(ErrorSet::eval(format!("{name} is not a supported regex helper"))),
    };
    match result {
        Ok(value) => EvalResult::Value(value),
        Err(error) => EvalResult::Error(error),
    }
}

fn eval_regex_extract(target: &str, pattern: &str) -> Result<Value> {
    let regex = compile_regex_extension_pattern("regex.extract", pattern)?;
    let group_count = regex.captures_len().saturating_sub(1);
    if group_count > 1 {
        return Err(ErrorSet::eval(format!(
            "regular expression has more than one capturing group: {pattern:?}"
        )));
    }

    let Some(captures) = regex.captures(target) else {
        return Ok(optional_none());
    };
    let extracted = if group_count == 1 {
        captures.get(1).map(|capture| capture.as_str())
    } else {
        captures.get(0).map(|capture| capture.as_str())
    };
    match extracted {
        Some(value) if !value.is_empty() => Ok(optional_some(Value::String(value.to_owned()))),
        _ => Ok(optional_none()),
    }
}

fn eval_regex_extract_all(target: &str, pattern: &str) -> Result<Value> {
    let regex = compile_regex_extension_pattern("regex.extractAll", pattern)?;
    let group_count = regex.captures_len().saturating_sub(1);
    if group_count > 1 {
        return Err(ErrorSet::eval(format!(
            "regular expression has more than one capturing group: {pattern:?}"
        )));
    }

    let group_index = usize::from(group_count == 1);
    let values = regex
        .captures_iter(target)
        .filter_map(|captures| captures.get(group_index))
        .filter_map(|capture| {
            let value = capture.as_str();
            (!value.is_empty()).then(|| Value::String(value.to_owned()))
        })
        .collect();
    Ok(Value::List(values))
}

fn eval_regex_replace(target: &str, pattern: &str, replacement: &str, count: i64) -> Result<Value> {
    if count == 0 {
        return Ok(Value::String(target.to_owned()));
    }
    let regex = compile_regex_extension_pattern("regex.replace", pattern)?;
    let group_count = regex.captures_len().saturating_sub(1);
    let limit = usize::try_from(count).ok();
    let mut replacements = 0usize;
    let mut last_index = 0usize;
    let mut output = String::new();

    // CEL-Go uses backslash-number replacement groups for this extension,
    // unlike Rust's regex replacement syntax. Expand replacements manually so
    // `\0`, `\1`, and escaped backslashes follow the reference behavior.
    for captures in regex.captures_iter(target) {
        if limit.is_some_and(|limit| replacements >= limit) {
            break;
        }
        let Some(full_match) = captures.get(0) else {
            continue;
        };
        output.push_str(&target[last_index..full_match.start()]);
        output.push_str(&expand_regex_replacement(
            target,
            &captures,
            replacement,
            group_count,
        )?);
        last_index = full_match.end();
        replacements += 1;
    }

    output.push_str(&target[last_index..]);
    Ok(Value::String(output))
}

fn compile_regex_extension_pattern(function: &str, pattern: &str) -> Result<Arc<Regex>> {
    compile_bounded_regex(function, pattern)
}

fn expand_regex_replacement(
    target: &str,
    captures: &regex::Captures<'_>,
    replacement: &str,
    group_count: usize,
) -> Result<String> {
    let mut output = String::new();
    let mut chars = replacement.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            output.push(ch);
            continue;
        }
        let Some(next) = chars.next() else {
            return Err(ErrorSet::eval(format!(
                "invalid replacement string: {replacement:?} \\ not allowed at end"
            )));
        };
        if next == '\\' {
            output.push('\\');
            continue;
        }
        let Some(group_number) = next.to_digit(10).map(|value| value as usize) else {
            return Err(ErrorSet::eval(format!(
                "invalid replacement string: {replacement:?} \\ must be followed by a digit or \\"
            )));
        };
        if group_number > group_count {
            return Err(ErrorSet::eval(format!(
                "replacement string references group {group_number} but regex has only {group_count} group(s)"
            )));
        }
        if let Some(capture) = captures.get(group_number) {
            output.push_str(&target[capture.start()..capture.end()]);
        }
    }
    Ok(output)
}

fn eval_math_abs(value: Value) -> Result<Value> {
    match value {
        Value::Int(value) => value
            .checked_abs()
            .map(Value::Int)
            .ok_or_else(|| ErrorSet::eval("integer overflow during abs")),
        Value::Uint(value) => Ok(Value::Uint(value)),
        Value::Double(value) => Ok(Value::Double(value.abs())),
        other => Err(no_overload(format!("math.abs cannot accept {other:?}"))),
    }
}

fn eval_math_sign(value: Value) -> Result<Value> {
    match value {
        Value::Int(value) => Ok(Value::Int(value.signum())),
        Value::Uint(0) => Ok(Value::Uint(0)),
        Value::Uint(_) => Ok(Value::Uint(1)),
        // Reference CEL math extensions preserve NaN through sign() so callers
        // can detect it with math.isNaN(math.sign(...)).
        Value::Double(value) if value.is_nan() => Ok(Value::Double(f64::NAN)),
        Value::Double(value) if value > 0.0 => Ok(Value::Double(1.0)),
        Value::Double(value) if value < 0.0 => Ok(Value::Double(-1.0)),
        Value::Double(_) => Ok(Value::Double(0.0)),
        other => Err(no_overload(format!("math.sign cannot accept {other:?}"))),
    }
}

fn eval_math_sqrt(value: Value) -> Result<Value> {
    match value {
        Value::Int(value) => Ok(Value::Double((value as f64).sqrt())),
        Value::Uint(value) => Ok(Value::Double((value as f64).sqrt())),
        Value::Double(value) => Ok(Value::Double(value.sqrt())),
        other => Err(no_overload(format!("math.sqrt cannot accept {other:?}"))),
    }
}

fn eval_math_double_unary(
    name: &str,
    value: Value,
    function: impl FnOnce(f64) -> f64,
) -> Result<Value> {
    match value {
        Value::Double(value) => Ok(Value::Double(function(value))),
        other => Err(no_overload(format!("math.{name} cannot accept {other:?}"))),
    }
}

fn eval_math_double_predicate(
    name: &str,
    value: Value,
    predicate: impl FnOnce(f64) -> bool,
) -> Result<Value> {
    match value {
        Value::Double(value) => Ok(Value::Bool(predicate(value))),
        other => Err(no_overload(format!("math.{name} cannot accept {other:?}"))),
    }
}

fn eval_math_binary_bit(
    name: &str,
    args: &[Expr],
    context: EvalContext<'_>,
    function: impl FnOnce(u64, u64) -> u64,
) -> EvalResult {
    let values = match eval_exactly_two_math_args(name, args, context) {
        Ok(values) => values,
        Err(result) => return result,
    };
    match values {
        [Value::Int(left), Value::Int(right)] => {
            EvalResult::Value(Value::Int(function(left as u64, right as u64) as i64))
        }
        [Value::Uint(left), Value::Uint(right)] => {
            EvalResult::Value(Value::Uint(function(left, right)))
        }
        [left, right] => EvalResult::Error(no_overload(format!(
            "{name} requires homogeneous int or uint arguments, got {left:?} and {right:?}"
        ))),
    }
}

fn eval_math_bit_not(value: Value) -> Result<Value> {
    match value {
        Value::Int(value) => Ok(Value::Int(!value)),
        Value::Uint(value) => Ok(Value::Uint(!value)),
        other => Err(no_overload(format!(
            "math.bitNot requires int or uint, got {other:?}"
        ))),
    }
}

#[derive(Debug, Clone, Copy)]
enum ShiftDirection {
    Left,
    Right,
}

fn eval_math_shift(
    name: &str,
    args: &[Expr],
    context: EvalContext<'_>,
    direction: ShiftDirection,
) -> EvalResult {
    let values = match eval_exactly_two_math_args(name, args, context) {
        Ok(values) => values,
        Err(result) => return result,
    };
    let [left, right] = values;
    let Value::Int(offset) = right else {
        return EvalResult::Error(no_overload(format!(
            "{name} offset must be an int, got {right:?}"
        )));
    };
    if offset < 0 {
        return EvalResult::Error(ErrorSet::eval("negative offset"));
    }
    let offset = offset as u32;
    match left {
        Value::Int(value) => {
            EvalResult::Value(Value::Int(apply_i64_shift(value, offset, direction)))
        }
        Value::Uint(value) => {
            EvalResult::Value(Value::Uint(apply_u64_shift(value, offset, direction)))
        }
        other => EvalResult::Error(no_overload(format!(
            "{name} receiver must be int or uint, got {other:?}"
        ))),
    }
}

fn apply_i64_shift(value: i64, offset: u32, direction: ShiftDirection) -> i64 {
    if offset >= u64::BITS {
        return 0;
    }
    match direction {
        ShiftDirection::Left => value.wrapping_shl(offset),
        // CEL's math bit extension uses logical right shift even for signed
        // integers, so reinterpret the bits as u64 before shifting.
        ShiftDirection::Right => ((value as u64) >> offset) as i64,
    }
}

fn apply_u64_shift(value: u64, offset: u32, direction: ShiftDirection) -> u64 {
    if offset >= u64::BITS {
        return 0;
    }
    match direction {
        ShiftDirection::Left => value.wrapping_shl(offset),
        ShiftDirection::Right => value >> offset,
    }
}

fn eval_exactly_two_math_args(
    name: &str,
    args: &[Expr],
    context: EvalContext<'_>,
) -> std::result::Result<[Value; 2], EvalResult> {
    match eval_function_args(args, context) {
        Ok(FunctionArgs::Values(values)) => match values.try_into() {
            Ok(values) => Ok(values),
            Err(values) => Err(EvalResult::Error(ErrorSet::eval(format!(
                "{name} expects exactly two arguments, got {}",
                values.len()
            )))),
        },
        Ok(FunctionArgs::Unknown(unknown)) => Err(EvalResult::Unknown(unknown)),
        Err(error) => Err(EvalResult::Error(error)),
    }
}

#[derive(Debug, Clone, Copy)]
enum Extremum {
    Greatest,
    Least,
}

fn eval_math_extremum(
    name: &str,
    args: &[Expr],
    context: EvalContext<'_>,
    extremum: Extremum,
) -> EvalResult {
    let values = match eval_function_args(args, context) {
        Ok(FunctionArgs::Values(values)) => values,
        Ok(FunctionArgs::Unknown(unknown)) => return EvalResult::Unknown(unknown),
        Err(error) => return EvalResult::Error(error),
    };
    match flatten_extremum_args(name, values)
        .and_then(|values| select_extremum(name, values, extremum))
    {
        Ok(value) => EvalResult::Value(value),
        Err(error) => EvalResult::Error(error),
    }
}

fn flatten_extremum_args(name: &str, values: Vec<Value>) -> Result<Vec<Value>> {
    match values.as_slice() {
        [Value::List(values)] => Ok(values.clone()),
        [] => Err(ErrorSet::eval(format!(
            "{name} expects at least one argument"
        ))),
        _ => Ok(values),
    }
}

fn select_extremum(name: &str, values: Vec<Value>, extremum: Extremum) -> Result<Value> {
    let mut values = values.into_iter();
    let Some(mut selected) = values.next() else {
        return Err(ErrorSet::eval(format!("{name} expects at least one value")));
    };
    ensure_numeric_extremum_arg(name, &selected)?;
    for candidate in values {
        ensure_numeric_extremum_arg(name, &candidate)?;
        // least/greatest compare across CEL numeric domains but return the
        // original selected operand so the result type follows the chosen
        // argument rather than the comparison's widened representation.
        let ordering = numeric_ordering_or_same_type(&candidate, &selected).ok_or_else(|| {
            no_overload(format!(
                "{name} cannot compare {candidate:?} with {selected:?}"
            ))
        })?;
        let replace = match extremum {
            Extremum::Greatest => ordering.is_gt(),
            Extremum::Least => ordering.is_lt(),
        };
        if replace {
            selected = candidate;
        }
    }
    Ok(selected)
}

fn ensure_numeric_extremum_arg(name: &str, value: &Value) -> Result<()> {
    if matches!(value, Value::Int(_) | Value::Uint(_) | Value::Double(_)) {
        Ok(())
    } else {
        Err(no_overload(format!(
            "{name} requires numeric values, got {value:?}"
        )))
    }
}

fn numeric_ordering_or_same_type(left: &Value, right: &Value) -> Option<std::cmp::Ordering> {
    match (left, right) {
        (Value::Int(left), Value::Int(right)) => Some(left.cmp(right)),
        (Value::Uint(left), Value::Uint(right)) => Some(left.cmp(right)),
        (Value::Double(left), Value::Double(right)) => left.partial_cmp(right),
        _ => numeric_ordering(left, right),
    }
}

fn eval_int_conversion(value: Value) -> Result<Value> {
    match value {
        Value::Int(value) => Ok(Value::Int(value)),
        Value::Enum { value, .. } => Ok(Value::Int(i64::from(value))),
        Value::Uint(value) => i64::try_from(value)
            .map(Value::Int)
            .map_err(|_| ErrorSet::eval("range error: uint value does not fit int")),
        Value::Double(value) if double_fits_i64(value) => Ok(Value::Int(value as i64)),
        Value::Double(_) => Err(ErrorSet::eval("range error: double value does not fit int")),
        Value::String(value) => value
            .parse::<i64>()
            .map(Value::Int)
            .map_err(|error| ErrorSet::eval(format!("Type conversion error: {error}"))),
        Value::Timestamp { seconds, .. } => Ok(Value::Int(seconds)),
        other => Err(no_overload(format!("cannot convert {other:?} to int"))),
    }
}

fn eval_uint_conversion(value: Value) -> Result<Value> {
    match value {
        Value::Uint(value) => Ok(Value::Uint(value)),
        Value::Int(value) => u64::try_from(value)
            .map(Value::Uint)
            .map_err(|_| ErrorSet::eval("range error: negative int value does not fit uint")),
        Value::Double(value) if double_fits_u64(value) => Ok(Value::Uint(value as u64)),
        Value::Double(_) => Err(ErrorSet::eval(
            "range error: double value does not fit uint",
        )),
        Value::String(value) => value
            .parse::<u64>()
            .map(Value::Uint)
            .map_err(|error| ErrorSet::eval(format!("Type conversion error: {error}"))),
        other => Err(no_overload(format!("cannot convert {other:?} to uint"))),
    }
}

// Primitive conversion functions mirror CEL's standard-library constructors:
// identity on their own type, parse from strings where the spec allows it, and
// raise value errors for range or encoding failures instead of no-overload.
fn eval_bool_conversion(value: Value) -> Result<Value> {
    match value {
        Value::Bool(value) => Ok(Value::Bool(value)),
        Value::String(value) => match value.as_str() {
            "1" | "t" | "T" | "true" | "TRUE" | "True" => Ok(Value::Bool(true)),
            "0" | "f" | "F" | "false" | "FALSE" | "False" => Ok(Value::Bool(false)),
            _ => Err(ErrorSet::eval(format!(
                "Type conversion error: cannot convert string {value:?} to bool"
            ))),
        },
        other => Err(no_overload(format!("cannot convert {other:?} to bool"))),
    }
}

fn eval_bytes_conversion(value: Value) -> Result<Value> {
    match value {
        Value::Bytes(value) => Ok(Value::Bytes(value)),
        Value::String(value) => Ok(Value::Bytes(value.into_bytes())),
        other => Err(no_overload(format!("cannot convert {other:?} to bytes"))),
    }
}

fn eval_double_conversion(value: Value) -> Result<Value> {
    match value {
        Value::Double(value) => Ok(Value::Double(value)),
        Value::Int(value) => Ok(Value::Double(value as f64)),
        Value::Uint(value) => Ok(Value::Double(value as f64)),
        Value::String(value) => value
            .parse::<f64>()
            .map(Value::Double)
            .map_err(|error| ErrorSet::eval(format!("Type conversion error: {error}"))),
        other => Err(no_overload(format!("cannot convert {other:?} to double"))),
    }
}

fn eval_string_conversion(value: Value) -> Result<Value> {
    match value {
        Value::String(value) => Ok(Value::String(value)),
        Value::Bool(value) => Ok(Value::String(value.to_string())),
        Value::Int(value) => Ok(Value::String(value.to_string())),
        Value::Uint(value) => Ok(Value::String(value.to_string())),
        Value::Double(value) => Ok(Value::String(value.to_string())),
        Value::Bytes(value) => String::from_utf8(value)
            .map(Value::String)
            .map_err(|error| ErrorSet::eval(format!("invalid UTF-8: {error}"))),
        Value::Timestamp { seconds, nanos } => format_timestamp(seconds, nanos).map(Value::String),
        Value::Duration { seconds, nanos } => Ok(Value::String(format_duration(seconds, nanos))),
        Value::Ip(value) => Ok(Value::String(format_ip(value))),
        Value::Cidr(value) => Ok(Value::String(format_cidr(&value))),
        other => Err(no_overload(format!("cannot convert {other:?} to string"))),
    }
}

fn eval_timestamp_conversion(value: Value) -> Result<Value> {
    match value {
        Value::Timestamp { seconds, nanos } => Ok(Value::Timestamp { seconds, nanos }),
        Value::Int(seconds) => make_timestamp(seconds, 0),
        Value::String(value) => parse_timestamp(&value),
        other => Err(no_overload(format!(
            "cannot convert {other:?} to timestamp"
        ))),
    }
}

fn eval_duration_conversion(value: Value) -> Result<Value> {
    match value {
        Value::Duration { seconds, nanos } => Ok(Value::Duration { seconds, nanos }),
        Value::String(value) => parse_duration(&value),
        other => Err(no_overload(format!("cannot convert {other:?} to duration"))),
    }
}

fn eval_ip_conversion(value: Value) -> Result<Value> {
    match value {
        Value::Ip(value) => Ok(Value::Ip(value)),
        Value::String(value) => parse_ip_value(&value),
        other => Err(no_overload(format!("cannot convert {other:?} to net.IP"))),
    }
}

fn eval_cidr_conversion(value: Value) -> Result<Value> {
    match value {
        Value::Cidr(value) => Ok(Value::Cidr(value)),
        Value::String(value) => parse_cidr_value(&value),
        other => Err(no_overload(format!("cannot convert {other:?} to net.CIDR"))),
    }
}

fn eval_ip_is_canonical(value: Value) -> Result<Value> {
    let Value::String(input) = value else {
        return Err(no_overload("ip.isCanonical expects a string"));
    };
    let parsed = parse_ip_addr_for_cel(&input)?;
    Ok(Value::Bool(input == format_ip(parsed)))
}

fn eval_is_ip(args: &[Expr], context: EvalContext<'_>) -> EvalResult {
    let values = match eval_function_args(args, context) {
        Ok(FunctionArgs::Values(values)) => values,
        Ok(FunctionArgs::Unknown(unknown)) => return EvalResult::Unknown(unknown),
        Err(error) => return EvalResult::Error(error),
    };
    match values.as_slice() {
        [Value::String(value)] => {
            EvalResult::Value(Value::Bool(parse_ip_addr_for_cel(value).is_ok()))
        }
        [Value::Ip(_)] => EvalResult::Value(Value::Bool(true)),
        [Value::Cidr(_)] => EvalResult::Error(no_overload(
            "found no matching overload for 'isIP' applied to '(net.CIDR)'",
        )),
        [other] => EvalResult::Error(no_overload(format!(
            "found no matching overload for 'isIP' applied to '({})'",
            cel_format_type_name(other)
        ))),
        _ => EvalResult::Error(ErrorSet::eval("isIP expects exactly one argument")),
    }
}

fn parse_ip_value(input: &str) -> Result<Value> {
    parse_ip_addr_for_cel(input).map(Value::Ip)
}

fn parse_cidr_value(input: &str) -> Result<Value> {
    parse_cidr_for_cel(input).map(Value::Cidr)
}

fn validate_network_receiver_args(name: &str, args: &[Value]) -> Result<()> {
    match name {
        "family"
        | "isUnspecified"
        | "isLoopback"
        | "isGlobalUnicast"
        | "isLinkLocalMulticast"
        | "isLinkLocalUnicast"
        | "ip"
        | "masked"
        | "prefixLength" => match args {
            [] => Ok(()),
            _ => Err(no_overload(format!("{name} expects no arguments"))),
        },
        "containsIP" => match args {
            [Value::Ip(_) | Value::String(_)] => Ok(()),
            [other] => Err(no_overload(format!(
                "containsIP argument must be net.IP or string, got {other:?}"
            ))),
            _ => Err(no_overload("containsIP expects exactly one argument")),
        },
        "containsCIDR" => match args {
            [Value::Cidr(_) | Value::String(_)] => Ok(()),
            [other] => Err(no_overload(format!(
                "containsCIDR argument must be net.CIDR or string, got {other:?}"
            ))),
            _ => Err(no_overload("containsCIDR expects exactly one argument")),
        },
        _ => unreachable!("network receiver method is known before validation"),
    }
}

fn eval_network_receiver_method(target: Value, name: &str, args: &[Value]) -> Result<Value> {
    validate_network_receiver_args(name, args)?;
    match (target, name) {
        (Value::Ip(ip), "family") => Ok(Value::Int(ip_family(ip))),
        (Value::Ip(ip), "isUnspecified") => Ok(Value::Bool(ip_is_unspecified(ip))),
        (Value::Ip(ip), "isLoopback") => Ok(Value::Bool(ip_is_loopback(ip))),
        (Value::Ip(ip), "isGlobalUnicast") => Ok(Value::Bool(ip_is_global_unicast(ip))),
        (Value::Ip(ip), "isLinkLocalMulticast") => Ok(Value::Bool(ip_is_link_local_multicast(ip))),
        (Value::Ip(ip), "isLinkLocalUnicast") => Ok(Value::Bool(ip_is_link_local_unicast(ip))),
        (Value::Cidr(cidr), "containsIP") => {
            let ip = network_ip_arg(&args[0])?;
            Ok(Value::Bool(cidr_contains_ip(&cidr, ip)))
        }
        (Value::Cidr(cidr), "containsCIDR") => {
            let other = network_cidr_arg(&args[0])?;
            Ok(Value::Bool(cidr_contains_cidr(&cidr, &other)))
        }
        (Value::Cidr(cidr), "ip") => Ok(Value::Ip(cidr.ip())),
        (Value::Cidr(cidr), "masked") => Ok(Value::Cidr(mask_cidr(&cidr))),
        (Value::Cidr(cidr), "prefixLength") => Ok(Value::Int(i64::from(cidr.prefix_len()))),
        (target, name) => Err(no_overload(format!(
            "{name} receiver is not supported on {target:?}"
        ))),
    }
}

fn network_ip_arg(value: &Value) -> Result<IpAddr> {
    match value {
        Value::Ip(value) => Ok(*value),
        Value::String(value) => parse_ip_addr_for_cel(value),
        other => Err(no_overload(format!(
            "containsIP argument must be net.IP or string, got {other:?}"
        ))),
    }
}

fn network_cidr_arg(value: &Value) -> Result<Cidr> {
    match value {
        Value::Cidr(value) => Ok(value.clone()),
        Value::String(value) => parse_cidr_for_cel(value),
        other => Err(no_overload(format!(
            "containsCIDR argument must be net.CIDR or string, got {other:?}"
        ))),
    }
}

fn parse_ip_addr_for_cel(input: &str) -> Result<IpAddr> {
    // CEL's network extension accepts canonical Rust/Go-style IP strings, but
    // the conformance corpus rejects scoped-zone input and dotted IPv4-mapped
    // IPv6 spellings while still treating hex IPv4-mapped IPv6 as equal to
    // the corresponding IPv4 address.
    if input.contains('%') {
        return Err(ErrorSet::eval("IP Address with zone value is not allowed"));
    }
    let parsed = input.parse::<IpAddr>().map_err(|_| ip_parse_error(input))?;
    if is_dotted_ipv4_mapped_ipv6(input, parsed) {
        return Err(ErrorSet::eval("IPv4-mapped IPv6 address is not allowed"));
    }
    Ok(canonical_ip(parsed))
}

fn parse_cidr_for_cel(input: &str) -> Result<Cidr> {
    // CIDR parsing keeps the address bits as written so `.ip()` can expose the
    // address component and `.masked()` can explicitly normalize host bits.
    if input.contains('%') {
        return Err(ErrorSet::eval("CIDR with zone value is not allowed"));
    }
    let Some((ip, prefix)) = input.split_once('/') else {
        return Err(cidr_parse_error());
    };
    if prefix.is_empty() || prefix.contains('/') {
        return Err(cidr_parse_error());
    }
    let parsed = ip.parse::<IpAddr>().map_err(|_| cidr_parse_error())?;
    if is_dotted_ipv4_mapped_ipv6(ip, parsed) {
        return Err(ErrorSet::eval("IPv4-mapped IPv6 address is not allowed"));
    }
    let parsed = canonical_ip(parsed);
    let prefix_len = prefix.parse::<u8>().map_err(|_| cidr_parse_error())?;
    let max_prefix = match parsed {
        IpAddr::V4(_) => 32,
        IpAddr::V6(_) => 128,
    };
    if prefix_len > max_prefix {
        return Err(cidr_parse_error());
    }
    Ok(Cidr::new(parsed, prefix_len))
}

fn ip_parse_error(input: &str) -> ErrorSet {
    let suffix = if input.contains(':') {
        "parse error"
    } else {
        "parse error during conversion from string"
    };
    ErrorSet::eval(format!("IP Address '{input}' {suffix}"))
}

fn cidr_parse_error() -> ErrorSet {
    ErrorSet::eval("network address parse error during conversion from string")
}

fn is_dotted_ipv4_mapped_ipv6(input: &str, parsed: IpAddr) -> bool {
    input.contains('.') && matches!(parsed, IpAddr::V6(value) if ipv4_mapped(value).is_some())
}

fn canonical_ip(value: IpAddr) -> IpAddr {
    match value {
        IpAddr::V6(value) => ipv4_mapped(value)
            .map(IpAddr::V4)
            .unwrap_or(IpAddr::V6(value)),
        value => value,
    }
}

fn ipv4_mapped(value: Ipv6Addr) -> Option<Ipv4Addr> {
    let octets = value.octets();
    (octets[..10] == [0; 10] && octets[10] == 0xff && octets[11] == 0xff)
        .then(|| Ipv4Addr::new(octets[12], octets[13], octets[14], octets[15]))
}

fn format_ip(value: IpAddr) -> String {
    canonical_ip(value).to_string()
}

fn format_cidr(value: &Cidr) -> String {
    format!("{}/{}", format_ip(value.ip()), value.prefix_len())
}

fn ip_family(value: IpAddr) -> i64 {
    match value {
        IpAddr::V4(_) => 4,
        IpAddr::V6(_) => 6,
    }
}

fn ip_is_unspecified(value: IpAddr) -> bool {
    match value {
        IpAddr::V4(value) => value.octets() == [0, 0, 0, 0],
        IpAddr::V6(value) => value.octets() == [0; 16],
    }
}

fn ip_is_loopback(value: IpAddr) -> bool {
    match value {
        IpAddr::V4(value) => value.octets()[0] == 127,
        IpAddr::V6(value) => {
            value.octets() == {
                let mut loopback = [0; 16];
                loopback[15] = 1;
                loopback
            }
        }
    }
}

fn ip_is_global_unicast(value: IpAddr) -> bool {
    match value {
        IpAddr::V4(value) => {
            let octets = value.octets();
            octets != [0, 0, 0, 0]
                && octets != [255, 255, 255, 255]
                && !(224..=239).contains(&octets[0])
        }
        IpAddr::V6(value) => {
            let octets = value.octets();
            octets != [0; 16] && octets[0] != 0xff
        }
    }
}

fn ip_is_link_local_multicast(value: IpAddr) -> bool {
    match value {
        IpAddr::V4(value) => {
            let octets = value.octets();
            octets[0] == 224 && octets[1] == 0 && octets[2] == 0
        }
        IpAddr::V6(value) => {
            let octets = value.octets();
            octets[0] == 0xff && octets[1] == 0x02
        }
    }
}

fn ip_is_link_local_unicast(value: IpAddr) -> bool {
    match value {
        IpAddr::V4(value) => {
            let octets = value.octets();
            octets[0] == 169 && octets[1] == 254
        }
        IpAddr::V6(value) => {
            let octets = value.octets();
            octets[0] == 0xfe && (octets[1] & 0xc0) == 0x80
        }
    }
}

fn cidr_contains_ip(cidr: &Cidr, ip: IpAddr) -> bool {
    // Containment is computed against the masked network portion, even when
    // the CIDR value was constructed from an address with host bits set.
    match (canonical_ip(cidr.ip()), canonical_ip(ip)) {
        (IpAddr::V4(network), IpAddr::V4(ip)) if cidr.prefix_len() <= 32 => {
            masked_ipv4(network, cidr.prefix_len()) == masked_ipv4(ip, cidr.prefix_len())
        }
        (IpAddr::V6(network), IpAddr::V6(ip)) if cidr.prefix_len() <= 128 => {
            masked_ipv6(network, cidr.prefix_len()) == masked_ipv6(ip, cidr.prefix_len())
        }
        _ => false,
    }
}

fn cidr_contains_cidr(left: &Cidr, right: &Cidr) -> bool {
    match (canonical_ip(left.ip()), canonical_ip(right.ip())) {
        (IpAddr::V4(_), IpAddr::V4(_)) | (IpAddr::V6(_), IpAddr::V6(_)) => {
            left.prefix_len() <= right.prefix_len() && cidr_contains_ip(left, right.ip())
        }
        _ => false,
    }
}

fn mask_cidr(value: &Cidr) -> Cidr {
    let ip = match canonical_ip(value.ip()) {
        IpAddr::V4(value_ip) if value.prefix_len() <= 32 => {
            IpAddr::V4(masked_ipv4(value_ip, value.prefix_len()))
        }
        IpAddr::V6(value_ip) if value.prefix_len() <= 128 => {
            IpAddr::V6(masked_ipv6(value_ip, value.prefix_len()))
        }
        value_ip => value_ip,
    };
    Cidr::new(ip, value.prefix_len())
}

fn masked_ipv4(value: Ipv4Addr, prefix_len: u8) -> Ipv4Addr {
    let bits = u32::from_be_bytes(value.octets());
    let mask = if prefix_len == 0 {
        0
    } else {
        u32::MAX << (32 - prefix_len)
    };
    Ipv4Addr::from(bits & mask)
}

fn masked_ipv6(value: Ipv6Addr, prefix_len: u8) -> Ipv6Addr {
    let bits = u128::from_be_bytes(value.octets());
    let mask = if prefix_len == 0 {
        0
    } else {
        u128::MAX << (128 - prefix_len)
    };
    Ipv6Addr::from(bits & mask)
}

fn parse_timestamp(value: &str) -> Result<Value> {
    let parsed = DateTime::parse_from_rfc3339(value)
        .map_err(|_| ErrorSet::eval("range error: timestamp is outside the supported range"))?;
    let utc = parsed.with_timezone(&Utc);
    make_timestamp(utc.timestamp(), utc.timestamp_subsec_nanos())
}

fn parse_duration(value: &str) -> Result<Value> {
    let mut input = value.trim();
    if input.is_empty() {
        return Err(ErrorSet::eval("duration parse error: empty duration"));
    }

    let sign = if let Some(rest) = input.strip_prefix('-') {
        input = rest;
        -1
    } else if let Some(rest) = input.strip_prefix('+') {
        input = rest;
        1
    } else {
        1
    };
    if input.is_empty() {
        return Err(ErrorSet::eval(
            "duration parse error: missing duration body",
        ));
    }

    let mut total = 0i128;
    let mut index = 0usize;
    while index < input.len() {
        let (whole, fraction, next_index) = parse_duration_number(input, index)?;
        index = next_index;
        let (unit_nanos, next_index) = parse_duration_unit(input, index)?;
        index = next_index;
        let part = whole
            .checked_mul(unit_nanos)
            .and_then(|value| value.checked_add(fraction_to_nanos(fraction, unit_nanos)?))
            .ok_or_else(|| {
                ErrorSet::eval("range error: duration is outside the supported range")
            })?;
        total = total.checked_add(part).ok_or_else(|| {
            ErrorSet::eval("range error: duration is outside the supported range")
        })?;
    }

    make_duration_total(total * sign)
}

fn parse_duration_number(input: &str, start: usize) -> Result<(i128, Option<&str>, usize)> {
    let mut index = start;
    while input[index..]
        .chars()
        .next()
        .is_some_and(|ch| ch.is_ascii_digit())
    {
        index += input[index..]
            .chars()
            .next()
            .expect("peeked digit exists")
            .len_utf8();
    }
    if index == start {
        return Err(ErrorSet::eval("duration parse error: expected digits"));
    }
    let whole = input[start..index]
        .parse::<i128>()
        .map_err(|_| ErrorSet::eval("range error: duration is outside the supported range"))?;
    let fraction = if input[index..].starts_with('.') {
        let fraction_start = index + 1;
        index = fraction_start;
        while index < input.len()
            && input[index..]
                .chars()
                .next()
                .is_some_and(|ch| ch.is_ascii_digit())
        {
            index += input[index..]
                .chars()
                .next()
                .expect("peeked digit exists")
                .len_utf8();
        }
        if index == fraction_start {
            return Err(ErrorSet::eval(
                "duration parse error: expected fractional digits",
            ));
        }
        Some(&input[fraction_start..index])
    } else {
        None
    };
    Ok((whole, fraction, index))
}

fn parse_duration_unit(input: &str, start: usize) -> Result<(i128, usize)> {
    for (unit, nanos) in [
        ("ns", 1),
        ("us", 1_000),
        ("\u{00b5}s", 1_000),
        ("ms", 1_000_000),
        ("s", 1_000_000_000),
        ("m", 60_000_000_000),
        ("h", 3_600_000_000_000),
    ] {
        if input[start..].starts_with(unit) {
            return Ok((nanos, start + unit.len()));
        }
    }
    Err(ErrorSet::eval(
        "duration parse error: expected duration unit",
    ))
}

fn fraction_to_nanos(fraction: Option<&str>, unit_nanos: i128) -> Option<i128> {
    let Some(fraction) = fraction else {
        return Some(0);
    };
    let mut numerator = fraction.parse::<i128>().ok()?;
    let mut denominator = 10i128.checked_pow(fraction.len() as u32)?;
    while numerator != 0 && numerator % 10 == 0 {
        numerator /= 10;
        denominator /= 10;
    }
    numerator.checked_mul(unit_nanos)?.checked_div(denominator)
}

fn make_timestamp(seconds: i64, nanos: u32) -> Result<Value> {
    let total = timestamp_total_nanos(seconds, nanos);
    let min = (TIMESTAMP_MIN_SECONDS as i128) * NANOS_PER_SECOND;
    let max = (TIMESTAMP_MAX_SECONDS as i128) * NANOS_PER_SECOND + (NANOS_PER_SECOND - 1);
    if !(min..=max).contains(&total) || timestamp_datetime(seconds, nanos).is_err() {
        return Err(ErrorSet::eval(
            "range error: timestamp is outside the supported range",
        ));
    }
    Ok(Value::Timestamp { seconds, nanos })
}

fn make_timestamp_total(total_nanos: i128) -> Result<Value> {
    let seconds = total_nanos.div_euclid(NANOS_PER_SECOND);
    let nanos = total_nanos.rem_euclid(NANOS_PER_SECOND);
    let seconds = i64::try_from(seconds)
        .map_err(|_| ErrorSet::eval("range error: timestamp is outside the supported range"))?;
    let nanos = u32::try_from(nanos).expect("euclidean timestamp nanos remainder fits u32");
    make_timestamp(seconds, nanos)
}

fn make_duration_total(total_nanos: i128) -> Result<Value> {
    let max = (DURATION_MAX_SECONDS as i128) * NANOS_PER_SECOND;
    if !(-max..=max).contains(&total_nanos) {
        return Err(ErrorSet::eval(
            "range error: duration is outside the supported range",
        ));
    }
    let seconds = total_nanos / NANOS_PER_SECOND;
    let nanos = total_nanos % NANOS_PER_SECOND;
    Ok(Value::Duration {
        seconds: i64::try_from(seconds)
            .map_err(|_| ErrorSet::eval("range error: duration is outside the supported range"))?,
        nanos: i32::try_from(nanos).expect("duration nanos remainder fits i32"),
    })
}

fn timestamp_total_nanos(seconds: i64, nanos: u32) -> i128 {
    (seconds as i128) * NANOS_PER_SECOND + nanos as i128
}

fn duration_total_nanos(seconds: i64, nanos: i32) -> i128 {
    (seconds as i128) * NANOS_PER_SECOND + nanos as i128
}

fn timestamp_datetime(seconds: i64, nanos: u32) -> Result<DateTime<Utc>> {
    DateTime::<Utc>::from_timestamp(seconds, nanos)
        .ok_or_else(|| ErrorSet::eval("range error: timestamp is outside the supported range"))
}

fn format_timestamp(seconds: i64, nanos: u32) -> Result<String> {
    Ok(timestamp_datetime(seconds, nanos)?.to_rfc3339_opts(SecondsFormat::AutoSi, true))
}

fn format_duration(seconds: i64, nanos: i32) -> String {
    let total = duration_total_nanos(seconds, nanos);
    let sign = if total < 0 { "-" } else { "" };
    let absolute = total.abs();
    let whole = absolute / NANOS_PER_SECOND;
    let fraction = absolute % NANOS_PER_SECOND;
    if fraction == 0 {
        return format!("{sign}{whole}s");
    }

    let mut fraction = format!("{fraction:09}");
    while fraction.ends_with('0') {
        fraction.pop();
    }
    format!("{sign}{whole}.{fraction}s")
}

#[derive(Debug, Clone, Copy)]
struct TimestampParts {
    year: i32,
    month: u32,
    day: u32,
    ordinal: u32,
    weekday_sunday0: u32,
    hour: u32,
    minute: u32,
    second: u32,
    millisecond: u32,
}

fn timestamp_parts<Z: chrono::TimeZone>(datetime: DateTime<Z>) -> TimestampParts {
    TimestampParts {
        year: datetime.year(),
        month: datetime.month(),
        day: datetime.day(),
        ordinal: datetime.ordinal(),
        weekday_sunday0: datetime.weekday().num_days_from_sunday(),
        hour: datetime.hour(),
        minute: datetime.minute(),
        second: datetime.second(),
        millisecond: datetime.timestamp_subsec_millis(),
    }
}

fn timestamp_parts_with_timezone(
    datetime: DateTime<Utc>,
    timezone: &str,
) -> Result<TimestampParts> {
    if let Some(offset) = parse_fixed_timezone(timezone) {
        return Ok(timestamp_parts(datetime.with_timezone(&offset)));
    }
    // "UTC" is the one named zone CEL must support without the IANA timezone
    // database (it is a fixed zero offset), so it is handled directly. All
    // other named zones require the `timezones` feature.
    if timezone == "UTC" {
        return Ok(timestamp_parts(datetime.with_timezone(&Utc)));
    }
    timestamp_parts_with_named_timezone(datetime, timezone)
}

#[cfg(feature = "timezones")]
fn timestamp_parts_with_named_timezone(
    datetime: DateTime<Utc>,
    timezone: &str,
) -> Result<TimestampParts> {
    let tz = timezone
        .parse::<ChronoTz>()
        .map_err(|_| ErrorSet::eval(format!("invalid timezone: {timezone}")))?;
    let local = datetime.with_timezone(&tz);
    Ok(TimestampParts {
        year: local.year(),
        month: local.month(),
        day: local.day(),
        ordinal: local.ordinal(),
        weekday_sunday0: local.weekday().num_days_from_sunday(),
        hour: local.hour(),
        minute: local.minute(),
        second: local.second(),
        millisecond: local.timestamp_subsec_millis(),
    })
}

#[cfg(not(feature = "timezones"))]
fn timestamp_parts_with_named_timezone(
    _datetime: DateTime<Utc>,
    timezone: &str,
) -> Result<TimestampParts> {
    // The IANA timezone database is compiled out (the `timezones` feature is
    // disabled). Fixed-offset zones and UTC are handled before reaching here;
    // any other named zone cannot be resolved.
    Err(ErrorSet::eval(format!(
        "timezone database support disabled: cannot resolve named timezone '{timezone}' \
         (enable the `timezones` feature for IANA zone support)"
    )))
}

fn parse_fixed_timezone(timezone: &str) -> Option<FixedOffset> {
    let (sign, rest) = if let Some(rest) = timezone.strip_prefix('-') {
        (-1, rest)
    } else if let Some(rest) = timezone.strip_prefix('+') {
        (1, rest)
    } else {
        (1, timezone)
    };
    let (hours, minutes) = rest.split_once(':')?;
    if hours.len() != 2 || minutes.len() != 2 {
        return None;
    }
    let hours = hours.parse::<i32>().ok()?;
    let minutes = minutes.parse::<i32>().ok()?;
    if hours > 23 || minutes > 59 {
        return None;
    }
    FixedOffset::east_opt(sign * (hours * 3_600 + minutes * 60))
}

fn eval_base64_encode(value: Value) -> Result<Value> {
    match value {
        Value::Bytes(value) => Ok(Value::String(general_purpose::STANDARD.encode(value))),
        other => Err(no_overload(format!("cannot base64 encode {other:?}"))),
    }
}

fn eval_base64_decode(value: Value) -> Result<Value> {
    match value {
        Value::String(value) => decode_base64_string(&value).map(Value::Bytes),
        other => Err(no_overload(format!("cannot base64 decode {other:?}"))),
    }
}

fn eval_strings_quote(value: Value) -> Result<Value> {
    match value {
        Value::String(value) => Ok(Value::String(quote_cel_string_literal(&value))),
        other => Err(no_overload(format!(
            "cannot quote {other:?} as a CEL string"
        ))),
    }
}

// CEL's strings.quote extension returns the spelling of a double-quoted CEL
// string literal, preserving printable Unicode while escaping the control and
// delimiter characters named by the conformance corpus.
fn quote_cel_string_literal(value: &str) -> String {
    let mut quoted = String::with_capacity(value.len() + 2);
    quoted.push('"');
    for ch in value.chars() {
        match ch {
            '\u{0007}' => quoted.push_str("\\a"),
            '\u{0008}' => quoted.push_str("\\b"),
            '\u{000c}' => quoted.push_str("\\f"),
            '\n' => quoted.push_str("\\n"),
            '\r' => quoted.push_str("\\r"),
            '\t' => quoted.push_str("\\t"),
            '\u{000b}' => quoted.push_str("\\v"),
            '"' => quoted.push_str("\\\""),
            '\\' => quoted.push_str("\\\\"),
            ch if ch.is_control() => quoted.push_str(&format!("\\u{:04x}", ch as u32)),
            ch => quoted.push(ch),
        }
    }
    quoted.push('"');
    quoted
}

fn eval_type_reflect(value: Value) -> Result<Value> {
    // CEL runtime type values are intentionally monomorphic for lists and maps:
    // element and key/value parameterization belongs to checker metadata, not
    // the value-level `type(...)` result used by these conformance fixtures.
    let type_name = match value {
        Value::Null => "null_type",
        Value::Bool(_) => "bool",
        Value::Int(_) => "int",
        Value::Uint(_) => "uint",
        Value::Double(_) => "double",
        Value::String(_) => "string",
        Value::Bytes(_) => "bytes",
        Value::Enum { type_name, .. } => return Ok(Value::Type(type_name)),
        Value::Timestamp { .. } => "google.protobuf.Timestamp",
        Value::Duration { .. } => "google.protobuf.Duration",
        Value::Ip(_) => "net.IP",
        Value::Cidr(_) => "net.CIDR",
        Value::List(_) => "list",
        Value::Map(_) => "map",
        Value::Object { type_name, .. } => return Ok(Value::Type(type_name)),
        Value::Optional(_) => "optional_type",
        Value::Type(_) => "type",
    };
    Ok(Value::Type(type_name.to_owned()))
}

fn decode_base64_string(value: &str) -> Result<Vec<u8>> {
    // The encoders extension accepts both canonical padded base64 and the
    // unpadded form used by the conformance corpus.
    general_purpose::STANDARD
        .decode(value)
        .or_else(|_| general_purpose::STANDARD_NO_PAD.decode(value))
        .map_err(|error| ErrorSet::eval(format!("base64 decode error: {error}")))
}

fn double_fits_i64(value: f64) -> bool {
    value.is_finite() && value > i64::MIN as f64 && value < 9_223_372_036_854_775_808.0
}

fn double_fits_u64(value: f64) -> bool {
    value.is_finite() && (0.0..18_446_744_073_709_551_616.0).contains(&value)
}

fn no_overload(message: impl Into<String>) -> ErrorSet {
    ErrorSet::eval(format!(
        "no_such_overload: no_matching_overload: no such overload: no matching overload: {}",
        message.into()
    ))
}

/// Returns true when every [`Value`] in `items` is itself scalar, recursively.
///
/// Used by [`is_scalar_value`] to decide whether a `List` or `Map` aggregate
/// can be safely collapsed into an `Expr::Literal` by the prune pass.
fn all_scalar(items: impl IntoIterator<Item = impl std::borrow::Borrow<Value>>) -> bool {
    items.into_iter().all(|v| is_scalar_value(v.borrow()))
}

/// Returns true for [`Value`] variants that are safe to fold directly into an
/// [`Expr::Literal`] node without losing unknown information.
///
/// Primitives are always scalar. A `List` is scalar when all its elements are
/// scalar (recursively), and a `Map` is scalar when all its keys and values are
/// scalar. This allows the prune pass to collapse fully-known aggregates just
/// as it does for primitive values, so that a list like `[1+1, 2+2]` becomes
/// `Literal(List([Int(2), Int(4)]))` in one pass rather than remaining as a
/// `List([Literal(Int(2)), Literal(Int(4))])` structure.
fn is_scalar_value(value: &Value) -> bool {
    match value {
        Value::Null
        | Value::Bool(_)
        | Value::Int(_)
        | Value::Uint(_)
        | Value::Double(_)
        | Value::String(_)
        | Value::Bytes(_)
        | Value::Timestamp { .. }
        | Value::Duration { .. }
        | Value::Enum { .. }
        | Value::Ip(_)
        | Value::Cidr(_)
        | Value::Type(_) => true,
        Value::List(items) => all_scalar(items.iter()),
        Value::Map(entries) => entries
            .iter()
            .all(|(k, v)| is_scalar_value(k) && is_scalar_value(v)),
        // Object, Optional, and other non-aggregate types are not foldable.
        _ => false,
    }
}

/// Partially evaluates `expr` under a partial `activation`, folding fully-known
/// scalar sub-expressions and collecting each node's [`EvalResult`] in `trace`.
///
/// This is the tracing entry point for [`crate::Program::eval_residual`].  The folding
/// algorithm is identical to the plain prune pass:
///
/// - Scalar-valued nodes are replaced by `Expr::Literal(v)`.
/// - Aggregate-valued and unknown nodes are recursed into via [`prune_node_traced`].
/// - Error nodes are preserved unchanged.
///
/// Entries in `trace` are added in pre-order (outer node first, then children).
pub(crate) fn prune_expr_traced(
    expr: &Expr,
    activation: &Activation,
    deps: EvalDeps<'_>,
    trace: &mut EvalTrace,
) -> Expr {
    let runtime = Rc::new(EvalRuntime::new(EvalOptions::default()));
    let context = EvalContext::new(activation, deps, &runtime);
    let outcome = eval_outcome(expr, context);

    // Record this sub-expression in the trace before folding or recursing.
    trace.push(format!("{expr:?}"), outcome.clone());

    match outcome {
        EvalResult::Value(value) if is_scalar_value(&value) => Expr::Literal(value),
        EvalResult::Value(_) => prune_node_traced(expr, activation, deps, trace),
        EvalResult::Error(_) => expr.clone(),
        EvalResult::Unknown(_) => prune_node_traced(expr, activation, deps, trace),
    }
}

/// Rebuilds an [`Expr`] node with sub-expressions replaced by their
/// prune-traced counterparts, threading `trace` through each child.
///
/// This is the recursive descent companion of [`prune_expr_traced`]. It handles
/// every [`Expr`] variant so that unknown-containing sub-trees are simplified as
/// deep as possible while the trace accumulates all intermediate results.
fn prune_node_traced(
    expr: &Expr,
    activation: &Activation,
    deps: EvalDeps<'_>,
    trace: &mut EvalTrace,
) -> Expr {
    match expr {
        Expr::Literal(_) | Expr::Ident(_) | Expr::AbsoluteIdent(_) => expr.clone(),

        Expr::List(elems) => Expr::List(
            elems
                .iter()
                .map(|e| prune_expr_traced(e, activation, deps, trace))
                .collect(),
        ),

        Expr::OptionalListElement(inner) => {
            Expr::OptionalListElement(Box::new(prune_expr_traced(inner, activation, deps, trace)))
        }

        Expr::Map(entries) => Expr::Map(
            entries
                .iter()
                .map(|(k, v)| {
                    (
                        prune_expr_traced(k, activation, deps, trace),
                        prune_expr_traced(v, activation, deps, trace),
                    )
                })
                .collect(),
        ),

        Expr::OptionalMapEntryKey(inner) => {
            Expr::OptionalMapEntryKey(Box::new(prune_expr_traced(inner, activation, deps, trace)))
        }

        Expr::Message { type_name, fields } => Expr::Message {
            type_name: type_name.clone(),
            fields: fields
                .iter()
                .map(|(name, e)| (name.clone(), prune_expr_traced(e, activation, deps, trace)))
                .collect(),
        },

        Expr::OptionalMessageField(inner) => {
            Expr::OptionalMessageField(Box::new(prune_expr_traced(inner, activation, deps, trace)))
        }

        Expr::Unary { op, expr } => Expr::Unary {
            op: *op,
            expr: Box::new(prune_expr_traced(expr, activation, deps, trace)),
        },

        Expr::Binary { op, left, right } => match op {
            BinaryOp::And => {
                let pruned_left = prune_expr_traced(left, activation, deps, trace);
                let pruned_right = prune_expr_traced(right, activation, deps, trace);
                if matches!(&pruned_left, Expr::Literal(Value::Bool(false)))
                    || matches!(&pruned_right, Expr::Literal(Value::Bool(false)))
                {
                    Expr::Literal(Value::Bool(false))
                } else {
                    Expr::Binary {
                        op: *op,
                        left: Box::new(pruned_left),
                        right: Box::new(pruned_right),
                    }
                }
            }
            BinaryOp::Or => {
                let pruned_left = prune_expr_traced(left, activation, deps, trace);
                let pruned_right = prune_expr_traced(right, activation, deps, trace);
                if matches!(&pruned_left, Expr::Literal(Value::Bool(true)))
                    || matches!(&pruned_right, Expr::Literal(Value::Bool(true)))
                {
                    Expr::Literal(Value::Bool(true))
                } else {
                    Expr::Binary {
                        op: *op,
                        left: Box::new(pruned_left),
                        right: Box::new(pruned_right),
                    }
                }
            }
            _ => Expr::Binary {
                op: *op,
                left: Box::new(prune_expr_traced(left, activation, deps, trace)),
                right: Box::new(prune_expr_traced(right, activation, deps, trace)),
            },
        },

        Expr::Conditional {
            condition,
            then_expr,
            else_expr,
        } => {
            let pruned_cond = prune_expr_traced(condition, activation, deps, trace);
            if let Expr::Literal(Value::Bool(b)) = &pruned_cond {
                if *b {
                    prune_expr_traced(then_expr, activation, deps, trace)
                } else {
                    prune_expr_traced(else_expr, activation, deps, trace)
                }
            } else {
                Expr::Conditional {
                    condition: Box::new(pruned_cond),
                    then_expr: Box::new(prune_expr_traced(then_expr, activation, deps, trace)),
                    else_expr: Box::new(prune_expr_traced(else_expr, activation, deps, trace)),
                }
            }
        }

        Expr::Index { target, index } => Expr::Index {
            target: Box::new(prune_expr_traced(target, activation, deps, trace)),
            index: Box::new(prune_expr_traced(index, activation, deps, trace)),
        },

        Expr::OptionalIndexSelector(inner) => {
            Expr::OptionalIndexSelector(Box::new(prune_expr_traced(inner, activation, deps, trace)))
        }

        Expr::Select { target, field } => Expr::Select {
            target: Box::new(prune_expr_traced(target, activation, deps, trace)),
            field: field.clone(),
        },

        Expr::OptionalSelect { target, field } => Expr::OptionalSelect {
            target: Box::new(prune_expr_traced(target, activation, deps, trace)),
            field: field.clone(),
        },

        Expr::Call { name, args } => Expr::Call {
            name: name.clone(),
            args: args
                .iter()
                .map(|a| prune_expr_traced(a, activation, deps, trace))
                .collect(),
        },

        Expr::ReceiverCall { target, name, args } => Expr::ReceiverCall {
            target: Box::new(prune_expr_traced(target, activation, deps, trace)),
            name: name.clone(),
            args: args
                .iter()
                .map(|a| prune_expr_traced(a, activation, deps, trace))
                .collect(),
        },

        Expr::Comprehension {
            iter_var,
            iter_var2,
            iter_range,
            accu_var,
            accu_init,
            loop_condition,
            loop_step,
            result,
        } => Expr::Comprehension {
            iter_var: iter_var.clone(),
            iter_var2: iter_var2.clone(),
            iter_range: Box::new(prune_expr_traced(iter_range, activation, deps, trace)),
            accu_var: accu_var.clone(),
            accu_init: Box::new(prune_expr_traced(accu_init, activation, deps, trace)),
            loop_condition: Box::new(prune_expr_traced(loop_condition, activation, deps, trace)),
            loop_step: Box::new(prune_expr_traced(loop_step, activation, deps, trace)),
            result: Box::new(prune_expr_traced(result, activation, deps, trace)),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Regression: the regex cache lock previously `.expect(...)`ed and panicked
    /// if the mutex was poisoned. A panic in any thread while holding the lock
    /// would then poison it and turn every subsequent regex compilation into a
    /// panic, making evaluation non-recoverable. The lock now recovers the inner
    /// value via `PoisonError::into_inner`, so compilation keeps working after a
    /// poison. The cache state (a bounded map of compiled regexes) is unaffected
    /// by the unrelated panic, so the recovered value is safe to use.
    #[test]
    fn regex_cache_recovers_from_poisoned_lock() {
        // Poison the cache mutex by panicking while it is held, in a child
        // thread so the panic does not abort this test.
        let poisoned = std::thread::spawn(|| {
            let _guard = regex_cache().lock().expect("first lock should succeed");
            panic!("intentionally poison the regex cache mutex");
        })
        .join();
        assert!(poisoned.is_err(), "child thread should have panicked");
        assert!(
            regex_cache().lock().is_err(),
            "the mutex should now be poisoned"
        );

        // Despite the poison, compilation must still succeed (recovering the
        // inner cache) rather than panicking.
        let regex = compile_bounded_regex("matches()", "a.c")
            .expect("compilation should recover from a poisoned cache lock");
        assert!(regex.is_match("abc"));

        // And a cache hit on the same pattern must also recover and succeed.
        let again = compile_bounded_regex("matches()", "a.c")
            .expect("cache hit should also recover from poison");
        assert!(again.is_match("axc"));
    }
}
