//! Native evaluator for the current CEL expression slice.
//!
//! This module owns runtime dispatch while preserving the public `Program::eval`
//! boundary in `lib.rs`. Keeping it separate keeps CEL value/error outcome
//! rules local to evaluation code as the language surface grows.

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fmt;
use std::rc::{Rc, Weak};
use std::sync::{
    atomic::{AtomicBool, Ordering as AtomicOrdering},
    Arc, Mutex, OnceLock,
};
use std::time::Instant;

use regex::{Regex, RegexBuilder};

use crate::ast::{BinaryOp, Expr, ExprKind, NodeId, UnaryOp};
use crate::descriptor::{DescriptorProvider, ProtoScalarKind};
use crate::macro_expand::visit_children;
use crate::value::{numeric_ordering, values_equal, MapValue};
use crate::{
    AttributePattern, AttributeQualifier, ErrorSet, HostFunctionDecl, ProtoEnumConstant,
    ProtoEnumSemantics, Result, Type, UnknownSet, Value,
};

mod conversions;
mod math_ext;
mod memory;
mod network;
mod sets_lists;
mod strings;
mod time;

use conversions::{
    eval_base64_decode, eval_base64_encode, eval_bool_conversion, eval_bytes_conversion,
    eval_double_conversion, eval_int_conversion, eval_string_conversion, eval_strings_quote,
    eval_type_reflect, eval_uint_conversion,
};
use math_ext::{
    apply_i64_shift, apply_u64_shift, eval_math_abs, eval_math_bit_not, eval_math_double_predicate,
    eval_math_double_unary, eval_math_sign, eval_math_sqrt, flatten_extremum_args, select_extremum,
    Extremum, ShiftDirection,
};
use memory::{brief, MemoryMeter};
use network::{
    eval_cidr_conversion, eval_ip_conversion, eval_ip_is_canonical, eval_network_receiver_method,
    format_cidr, format_ip, parse_ip_addr_for_cel, validate_network_receiver_args,
};
use sets_lists::{
    distinct_list_values, eval_list_flatten, eval_list_join, eval_list_slice, eval_lists_range,
    sets_contains, sets_intersects, sort_list_by_associated_keys, sort_list_values,
};
use strings::{
    eval_string_char_at, eval_string_index_of, eval_string_last_index_of, eval_string_replace,
    eval_string_split, eval_string_substring,
};
use time::{
    duration_total_nanos, eval_duration_conversion, eval_duration_receiver_method,
    eval_timestamp_conversion, eval_timestamp_receiver_method, format_duration, format_timestamp,
    make_duration_total, make_timestamp_total, timestamp_total_nanos,
    validate_timestamp_receiver_args,
};

pub(in crate::eval) const NANOS_PER_SECOND: i128 = 1_000_000_000;
pub(in crate::eval) const NANOS_PER_MILLISECOND: i128 = 1_000_000;
pub(in crate::eval) const TIMESTAMP_MIN_SECONDS: i64 = -62_135_596_800;
pub(in crate::eval) const TIMESTAMP_MAX_SECONDS: i64 = 253_402_300_799;
// CEL conformance bounds durations to +/-10,000 365-day years. This is
// narrower than protobuf's JSON duration range and is what makes subtracting
// the minimum timestamp from the maximum timestamp a range error.
pub(in crate::eval) const DURATION_MAX_SECONDS: i64 = 315_360_000_000;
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
/// **step**, **cost**, **comprehension-iteration**, and **allocated-bytes**
/// budgets unbounded so existing embedders retain CEL's default behavior. The
/// **only** budget enabled by default is the evaluator recursion depth ([`DEFAULT_MAX_EVALUATION_DEPTH`]),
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
    max_allocated_bytes: Option<u64>,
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

/// Allocation budget used by [`EvalOptions::hardened`]: 64 MiB.
const HARDENED_MAX_ALLOCATED_BYTES: u64 = 64 << 20;

impl Default for EvalOptions {
    fn default() -> Self {
        Self {
            max_comprehension_iterations: None,
            max_evaluation_steps: None,
            max_evaluation_cost: None,
            max_allocated_bytes: None,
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
    /// The step, cost, comprehension-iteration, and allocated-bytes budgets are
    /// left unbounded (`None`) so existing embedders keep CEL's default unbounded evaluation.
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
    /// accumulated cost, total comprehension iterations, allocated bytes, and
    /// recursion depth.
    /// CEL is commonly embedded to evaluate attacker-influenced expressions, and
    /// [`EvalOptions::default`] deliberately leaves the step/cost/iteration/memory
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
            .with_max_allocated_bytes(HARDENED_MAX_ALLOCATED_BYTES)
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

    /// Limits the total memory allocated for values built during one eval call.
    ///
    /// Operations whose result grows with their operands (concatenation,
    /// `replace`, `join`, `format`, list and map construction, and so on) are
    /// charged for the size of that result before it is allocated, and
    /// evaluation fails with a CEL error once the budget would be exceeded.
    ///
    /// The budget is cumulative: memory is not credited back when an
    /// intermediate value is dropped, so an expression that builds many
    /// short-lived values needs more than its peak usage. Sizes are
    /// approximate, and an operation may briefly hold a second copy of the value
    /// it is building, so allow headroom above the configured limit.
    ///
    /// Values supplied by the host are not charged: neither variables bound in
    /// the [`Activation`] nor the results of host functions.
    pub fn with_max_allocated_bytes(mut self, max: u64) -> Self {
        self.max_allocated_bytes = Some(max);
        self
    }

    /// Returns the configured allocation limit, in bytes.
    pub fn max_allocated_bytes(&self) -> Option<u64> {
        self.max_allocated_bytes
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
    memory: MemoryMeter,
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
        let memory = MemoryMeter::new(options.max_allocated_bytes);
        Self {
            options,
            interruption_checks_enabled,
            comprehension_iterations: Cell::new(0),
            evaluation_steps: Cell::new(0),
            evaluation_cost: Cell::new(0),
            memory,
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
        // Every evaluation step has a flat weight of 1. Per-call weighting is
        // layered on top of this flat step by the resolved-overload charge sites
        // (`charge_builtin_weight` for builtins, `charge_overload_weight` for
        // resolved host overloads), which add only the weight *above* this 1.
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

    /// Charges the per-call cost weight for a standard builtin named `name`,
    /// beyond the flat per-node step (weight 1) already charged when the call
    /// node was entered via [`note_evaluation_step`](Self::note_evaluation_step).
    ///
    /// Builtins source their weight from the single internal
    /// `builtin_call_cost_weight` table (see [`crate::decls`]); host/extension
    /// calls are charged separately by their resolved overload's weight via
    /// [`charge_overload_weight`](Self::charge_overload_weight), so there is one
    /// per-call weight concept and no second, name-keyed charging path for host
    /// calls.
    fn charge_builtin_weight(&self, name: &str) -> Result<()> {
        self.charge_overload_weight(crate::decls::builtin_call_cost_weight(name))
    }

    /// Charges the *resolved* per-call weight for a call, beyond the flat
    /// per-node step (weight 1) already charged on node entry.
    ///
    /// Only the *additional* weight (`cost_weight - 1`) is charged here, because
    /// the flat step already accounted for one unit. A weight of the default `1`
    /// adds nothing, preserving historical accounting; this is what keeps
    /// weighted accounting inert unless a call resolves to a heavier overload.
    /// Like every cost charge, this only ever errors when a finite
    /// `max_evaluation_cost` budget is configured.
    fn charge_overload_weight(&self, cost_weight: u64) -> Result<()> {
        let extra = cost_weight.saturating_sub(crate::decls::DEFAULT_OVERLOAD_COST_WEIGHT);
        if extra == 0 {
            return Ok(());
        }
        self.charge_evaluation_cost(extra)
    }

    /// Returns the total evaluation cost accumulated so far. Read after
    /// evaluation completes to report the cost actually consumed.
    fn consumed_cost(&self) -> u64 {
        self.evaluation_cost.get()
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

/// Resolves CEL variables on demand instead of materializing them up front.
///
/// CEL's reference `interpreter.Activation` lets an embedder supply variable
/// values lazily — looked up from a request context, a database, or any other
/// source — only when an expression actually reads them. This trait is the Rust
/// equivalent: install an implementation on an [`Activation`] with
/// [`Activation::with_resolver`] and the evaluator calls
/// [`resolve`](VariableResolver::resolve) the first time it needs a variable
/// that is not already bound eagerly.
///
/// # Resolution order
///
/// An [`Activation`] always consults its eager bindings (those added with
/// [`insert`](Activation::insert) / [`insert_unknown`](Activation::insert_unknown))
/// **first**; the resolver is a fallback for names the eager map does not
/// contain. This makes hierarchical activations natural: eager overrides layered
/// over a lazy base.
///
/// # Thread-safety
///
/// Compiled programs are shared across threads, so a resolver must be
/// `Send + Sync`. This keeps [`Activation`] itself `Send + Sync` (the same
/// contract its eager-only form already upholds).
///
/// # Example
///
/// ```rust
/// use cel::{Activation, Env, ResolvedValue, Value, VariableResolver};
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// struct Doubler;
/// impl VariableResolver for Doubler {
///     fn resolve(&self, name: &str) -> Option<ResolvedValue> {
///         name.strip_prefix("x")?
///             .parse::<i64>()
///             .ok()
///             .map(|n| ResolvedValue::Value(Value::Int(n * 2)))
///     }
/// }
///
/// let env = Env::builder().with_variable("x21", cel::Type::Int).build();
/// let program = env.compile("x21")?;
/// let activation = Activation::new().with_resolver(Doubler);
/// assert_eq!(program.eval(&activation)?, Value::Int(42));
/// # Ok(())
/// # }
/// ```
pub trait VariableResolver: Send + Sync {
    /// Resolves `name` to a concrete value or an unknown marker, or returns
    /// `None` when this resolver does not provide the variable.
    ///
    /// `None` means "I don't have this name" — the evaluator then falls back to
    /// the same undeclared-reference handling it uses for any unbound variable.
    /// To make a variable *known to be unknown* (for partial evaluation), return
    /// [`ResolvedValue::Unknown`].
    fn resolve(&self, name: &str) -> Option<ResolvedValue>;
}

/// A value produced by a [`VariableResolver`]: either a concrete [`Value`] or an
/// unknown marker for partial evaluation.
#[derive(Debug, Clone, PartialEq)]
pub enum ResolvedValue {
    /// A concrete bound value.
    Value(Value),
    /// The variable is known to be unknown; its [`UnknownSet`] propagates
    /// through evaluation exactly as an eagerly inserted unknown would.
    Unknown(UnknownSet),
}

/// Variable bindings supplied at evaluation time.
///
/// `Activation` holds only `Send + Sync` data — concrete [`Value`] bindings,
/// unknown markers, and an optional `Send + Sync` [`VariableResolver`] — so it
/// can be shared across threads. Evaluator-internal binding state (such as
/// `cel.block` lazy slots, which are backed by `Rc`) is kept in a separate
/// evaluator-private structure threaded through evaluation rather than stored
/// here.
///
/// Bindings are resolved eager-map-first: a name present in the eager map (from
/// [`insert`](Activation::insert) / [`insert_unknown`](Activation::insert_unknown))
/// shadows the optional [`VariableResolver`] fallback installed with
/// [`with_resolver`](Activation::with_resolver).
#[derive(Default, Clone)]
pub struct Activation {
    values: BTreeMap<String, ActivationValue>,
    unknown_attributes: Vec<(AttributePattern, UnknownSet)>,
    /// Optional lazy fallback consulted only for names absent from `values`.
    /// `Arc` keeps `Activation: Clone` cheap and `Send + Sync`.
    resolver: Option<Arc<dyn VariableResolver>>,
}

impl fmt::Debug for Activation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Activation")
            .field("values", &self.values)
            .field("unknown_attributes", &self.unknown_attributes)
            .field(
                "resolver",
                &self.resolver.as_ref().map(|_| format_args!("<resolver>")),
            )
            .finish()
    }
}

impl PartialEq for Activation {
    /// Compares only the eager bindings and unknown attributes. A
    /// [`VariableResolver`] is an opaque closure-like object with no meaningful
    /// structural equality, so two activations that differ only in their
    /// resolver compare equal — matching how the rest of the API treats
    /// closure-backed state (see [`HostFunctionDecl`]).
    fn eq(&self, other: &Self) -> bool {
        self.values == other.values && self.unknown_attributes == other.unknown_attributes
    }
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

impl From<ResolvedValue> for ActivationValue {
    fn from(resolved: ResolvedValue) -> Self {
        match resolved {
            ResolvedValue::Value(value) => ActivationValue::Value(value),
            ResolvedValue::Unknown(unknown) => ActivationValue::Unknown(unknown),
        }
    }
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

    /// Installs a lazy [`VariableResolver`] fallback, returning the modified
    /// activation.
    ///
    /// The resolver is consulted only for names **not** present in this
    /// activation's eager bindings, so eager bindings (added via
    /// [`insert`](Activation::insert) /
    /// [`insert_unknown`](Activation::insert_unknown)) layer over — and shadow —
    /// the resolver. This is the hierarchical "overrides over a lazy base"
    /// pattern. A later call replaces any previously installed resolver.
    ///
    /// The resolver must be `Send + Sync`, which preserves
    /// [`Activation`]'s own thread-safety contract.
    #[must_use]
    pub fn with_resolver(mut self, resolver: impl VariableResolver + 'static) -> Self {
        self.resolver = Some(Arc::new(resolver));
        self
    }

    /// Returns a concrete variable binding by name.
    ///
    /// This accessor reads only the **eager** bindings; it does not consult a
    /// [`VariableResolver`] installed with [`with_resolver`](Activation::with_resolver),
    /// because the resolver may return owned values with no stable storage to
    /// borrow from. Lazy resolution is observed through expression evaluation.
    pub fn get(&self, name: &str) -> Option<&Value> {
        match self.values.get(name) {
            Some(ActivationValue::Value(value)) => Some(value),
            Some(ActivationValue::Unknown(_)) | None => None,
        }
    }

    /// Resolves a binding for the evaluator: the eager map first, then the lazy
    /// [`VariableResolver`] fallback. Returns an owned [`Cow`] so a
    /// resolver-produced value (which has no borrowable storage) and an eager
    /// borrow share one return type.
    fn get_binding(&self, name: &str) -> Option<Cow<'_, ActivationValue>> {
        if let Some(binding) = self.values.get(name) {
            return Some(Cow::Borrowed(binding));
        }
        self.resolver
            .as_ref()
            .and_then(|resolver| resolver.resolve(name))
            .map(|resolved| Cow::Owned(ActivationValue::from(resolved)))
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
/// During [`crate::Program::eval_residual`] each [`Expr`] node visited by the
/// prune pass records its [`EvalResult`] here, keyed by the node's stable
/// [`NodeId`].  A node is visited once; the prune pass stops descending into a
/// node's children if the node itself folds to a scalar, so not every
/// leaf-level sub-expression is necessarily recorded.  This lets callers
/// observe which parts of the expression were evaluated during partial
/// evaluation and with what result.
///
/// # Key stability
///
/// Keys are [`NodeId`]s assigned by the parser in pre-order, starting from 1.
/// They are unique within a single parse and deterministic for identical input,
/// so they are safe to use as map keys for looking up source positions.
///
/// The trace key is simply `expr.id`.  Collisions therefore occur only when
/// the input AST already contains duplicate [`NodeId`]s — for example, an
/// expression tree that was constructed with [`NodeId::SYNTHETIC`] (id 0) for
/// every node, or one where ids were not assigned by the parser.  The prune
/// pass itself preserves `expr.id` for rebuilt and folded nodes; macro
/// expansion allocates fresh unique ids.  When inspecting trace entries whose
/// source AST may contain `NodeId::SYNTHETIC`, callers should match on the
/// [`EvalResult`] rather than the key.
///
/// # Accessing entries
///
/// Use [`EvalTrace::entries`] to iterate over `(NodeId, EvalResult)` pairs.
/// You can cross-reference a `NodeId` with the original [`Expr`] tree or the
/// [`crate::ast::Span`] positions to determine which source sub-expression
/// produced a given result.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct EvalTrace {
    /// Entries in traversal order; each entry corresponds to one visited Expr
    /// node in the prune pass.
    entries: Vec<(NodeId, EvalResult)>,
}

impl EvalTrace {
    /// Returns all `(NodeId, EvalResult)` pairs recorded during the prune pass,
    /// in the order the nodes were visited.
    ///
    /// Keys are the [`NodeId`]s of the visited [`Expr`] nodes; results are the
    /// [`EvalResult`] produced when each node was evaluated.  The key for each
    /// entry is `expr.id` directly — collisions arise only when the input AST
    /// already contains duplicate ids (e.g. every node was constructed with
    /// [`NodeId::SYNTHETIC`]).
    pub fn entries(&self) -> &[(NodeId, EvalResult)] {
        &self.entries
    }

    /// Pushes a single `(NodeId, EvalResult)` entry; used internally by
    /// [`prune_expr_traced`].
    pub(crate) fn push(&mut self, key: NodeId, result: EvalResult) {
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

/// Evaluates `expr` and additionally reports the total cost consumed.
///
/// This is the actual-cost analogue of cel-go's `ActualCostTracker`: the second
/// tuple element is the cost the evaluation actually spent, accumulated from the
/// per-node step weight plus any per-call overload weights. The cost is reported
/// even when evaluation fails (including when it is interrupted by a cost
/// budget), reflecting the work done up to that point.
pub(crate) fn eval_expr_result_with_cost(
    expr: &Expr,
    activation: &Activation,
    deps: EvalDeps<'_>,
    options: EvalOptions,
) -> (EvalResult, u64) {
    let runtime = Rc::new(EvalRuntime::new(options));
    let outcome = eval_outcome(expr, EvalContext::new(activation, deps, &runtime));
    (outcome, runtime.consumed_cost())
}

/// Evaluates `expr` for constant folding, charging everything it allocates to
/// `remaining_bytes`. An evaluation that would exceed the remainder errors.
pub(crate) fn eval_expr_result_for_folding(
    expr: &Expr,
    activation: &Activation,
    deps: EvalDeps<'_>,
    remaining_bytes: &Cell<u64>,
) -> EvalResult {
    let options = EvalOptions::default().with_max_allocated_bytes(remaining_bytes.get());
    let runtime = Rc::new(EvalRuntime::new(options));
    let outcome = eval_outcome(expr, EvalContext::new(activation, deps, &runtime));
    remaining_bytes.set(remaining_bytes.get() - runtime.memory.used());
    outcome
}

#[derive(Clone, Copy)]
pub(crate) struct EvalDeps<'a> {
    container: &'a str,
    /// Consolidated descriptor metadata.  Stored as a reference to the `Arc`
    /// so that `EvalDeps` and `EvalContext` remain `Copy`.
    descriptor: &'a Arc<dyn DescriptorProvider>,
    proto_enum_semantics: ProtoEnumSemantics,
    host_functions: &'a BTreeMap<String, HostFunctionDecl>,
    /// Compile-time plan binding free-call dispatch, threaded from the compiled
    /// [`Program`](crate::Program). Populated whenever a caller adds it via
    /// [`EvalDeps::with_plan`] — which `Program::eval_deps` always does, so the
    /// residual-prune path (`Program::eval_residual`) carries the plan too and
    /// resolves original `Call` nodes against it. `None` only for callers that
    /// build `EvalDeps` directly (via [`EvalDeps::new`]) without `with_plan` —
    /// ad-hoc evaluation of synthesized sub-trees — where calls are classified
    /// inline.
    plan: Option<&'a crate::plan::Plan>,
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
            plan: None,
        }
    }

    /// Returns a copy of these dependencies carrying the compile-time `plan`, so
    /// the evaluator consults pre-resolved call dispatch. Used by
    /// [`Program`](crate::Program)'s planned evaluation entry points.
    pub(crate) fn with_plan(mut self, plan: &'a crate::plan::Plan) -> Self {
        self.plan = Some(plan);
        self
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
    /// Compile-time plan binding free-call dispatch, when evaluating a planned
    /// [`Program`](crate::Program). Present on the residual-prune path too,
    /// since `Program::eval_residual` evaluates through `Program::eval_deps`,
    /// which always attaches the plan — original `Call` nodes there resolve
    /// against it, while synthesized nodes (with no plan entry) fall back to
    /// inline classification. `None` only when a caller builds `EvalDeps`
    /// without `with_plan` (ad-hoc sub-tree evaluation), where every call is
    /// classified inline.
    plan: Option<&'a crate::plan::Plan>,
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
            plan: deps.plan,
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
            plan: deps.plan,
        }
    }

    fn deps(&self) -> EvalDeps<'a> {
        EvalDeps {
            container: self.container,
            descriptor: self.descriptor,
            proto_enum_semantics: self.proto_enum_semantics,
            host_functions: self.host_functions,
            plan: self.plan,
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

    /// Accounts for entering one AST node: a recursion frame, released when the
    /// returned guard drops, and one evaluation step.
    fn enter_node(&self) -> Result<DepthGuard<'a>> {
        // The depth check comes first so a deeply nested AST cannot recurse one
        // level too far before erroring.
        let guard = self.runtime.enter_evaluation_frame()?;
        self.note_evaluation_step()?;
        Ok(guard)
    }

    fn memory(&self) -> &'a MemoryMeter {
        &self.runtime.memory
    }

    fn charge_builtin_weight(&self, name: &str) -> Result<()> {
        self.runtime.charge_builtin_weight(name)
    }

    fn charge_overload_weight(&self, cost_weight: u64) -> Result<()> {
        self.runtime.charge_overload_weight(cost_weight)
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
    // recursion rather than total nodes visited.
    let _depth_guard = match context.enter_node() {
        Ok(guard) => guard,
        Err(error) => return EvalResult::Error(error),
    };

    match &expr.kind {
        ExprKind::Literal(value) => EvalResult::Value(value.clone()),
        ExprKind::Ident(name) => eval_identifier(name, context),
        ExprKind::AbsoluteIdent(name) => eval_global_identifier(name, context),
        ExprKind::List(values) => eval_list(values, context),
        ExprKind::OptionalListElement(_) => EvalResult::Error(ErrorSet::eval(
            "optional list element marker is only valid inside list literals",
        )),
        ExprKind::Map(entries) => eval_map(entries, context),
        ExprKind::OptionalMapEntryKey(_) => EvalResult::Error(ErrorSet::eval(
            "optional map entry marker is only valid inside map literals",
        )),
        ExprKind::Message { type_name, fields } => eval_message(type_name, fields, context),
        ExprKind::OptionalMessageField(_) => EvalResult::Error(ErrorSet::eval(
            "optional message field marker is only valid inside message literals",
        )),
        ExprKind::Unary { op, expr } => {
            eval_outcome(expr, context).and_then_value(|value| eval_unary(*op, value))
        }
        ExprKind::Binary {
            op: BinaryOp::And,
            left,
            right,
        } => eval_logical_and(left, right, context),
        ExprKind::Binary {
            op: BinaryOp::Or,
            left,
            right,
        } => eval_logical_or(left, right, context),
        ExprKind::Binary { op, left, right } => eval_binary_outcome(
            *op,
            eval_outcome(left, context),
            eval_outcome(right, context),
            context.memory(),
        ),
        ExprKind::Conditional {
            condition,
            then_expr,
            else_expr,
        } => match eval_bool_expr(condition, context) {
            BoolOutcome::Bool(true) => eval_outcome(then_expr, context),
            BoolOutcome::Bool(false) => eval_outcome(else_expr, context),
            BoolOutcome::Error(error) => EvalResult::Error(error),
            BoolOutcome::Unknown(unknown) => EvalResult::Unknown(unknown),
        },
        ExprKind::Index { target, index } => {
            if let Some(unknown) = unknown_for_expr(expr, context) {
                return EvalResult::Unknown(unknown);
            }
            eval_index_expr(target, index, context)
        }
        ExprKind::OptionalIndexSelector(_) => EvalResult::Error(ErrorSet::eval(
            "optional index marker is only valid inside index expressions",
        )),
        ExprKind::Select { target, field } => {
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
                        context.descriptor.as_ref(),
                        context.proto_enum_semantics,
                        context.memory(),
                    )
                })
        }
        ExprKind::OptionalSelect { target, field } => {
            if let Some(unknown) = unknown_for_expr(expr, context) {
                return EvalResult::Unknown(unknown);
            }
            let target_context = attribute_target_context(target, context);
            eval_optional_select_outcome(
                eval_outcome(target, target_context),
                field,
                context.descriptor.as_ref(),
                context.proto_enum_semantics,
                context.memory(),
            )
        }
        ExprKind::Call { name, args } => {
            // Resolve this node's dispatch class from the compile-time plan,
            // keyed by its own `NodeId`. Because we look up by the node's id
            // here — not by any state stashed on the context — a nested call
            // can never inherit an enclosing call's plan entry, and a call
            // reached without going through this arm (e.g. a qualified
            // extension call) is classified inline rather than against a
            // stale entry.
            eval_call_planned(
                planned_call_kind(expr.id, name, &context),
                name,
                args,
                context,
            )
        }
        ExprKind::ReceiverCall { target, name, args } => {
            eval_qualified_extension_call(target, name, args, context).unwrap_or_else(|| {
                eval_receiver_call_outcome(eval_outcome(target, context), name, args, context)
            })
        }
        ExprKind::Comprehension {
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
        return binding_outcome(binding, context.descriptor.as_ref(), context.memory());
    }
    if context.match_unknown_attributes {
        if let Some(unknown) = context.activation.unknown_for_attribute(name, &[]) {
            return EvalResult::Unknown(unknown);
        }
    }
    match lookup_identifier(name, context) {
        Some(binding) => {
            activation_value_outcome(&binding, context.descriptor.as_ref(), context.memory())
        }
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
    match &expr.kind {
        ExprKind::Ident(name) | ExprKind::AbsoluteIdent(name) => {
            attribute.root = name.clone();
            true
        }
        ExprKind::Select { target, field } | ExprKind::OptionalSelect { target, field } => {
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
        ExprKind::Index { target, index } => {
            if !collect_attribute(target, attribute) {
                return false;
            }
            let index = match &index.kind {
                ExprKind::OptionalIndexSelector(index) => index.as_ref(),
                _ => index.as_ref(),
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
    match &expr.kind {
        ExprKind::Literal(Value::String(value)) => {
            Some(AttributeQualifier::String(value.to_string()))
        }
        ExprKind::Literal(Value::Int(value)) => Some(AttributeQualifier::Int(*value)),
        ExprKind::Literal(Value::Uint(value)) => Some(AttributeQualifier::Uint(*value)),
        ExprKind::Literal(Value::Bool(value)) => Some(AttributeQualifier::Bool(*value)),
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
        Some(binding) => {
            activation_value_outcome(&binding, context.descriptor.as_ref(), context.memory())
        }
        None => type_denotation(name)
            .map(EvalResult::Value)
            .unwrap_or_else(|| {
                EvalResult::Error(ErrorSet::eval(format!(
                    "unknown variable; undeclared reference to '{name}' (in container '')"
                )))
            }),
    }
}

fn binding_outcome(
    binding: &LocalBinding,
    descriptor: &dyn DescriptorProvider,
    memory: &MemoryMeter,
) -> EvalResult {
    match binding {
        LocalBinding::Value(value) => adapt_bound_value(value.clone(), descriptor, memory).into(),
        LocalBinding::Unknown(unknown) => EvalResult::Unknown(unknown.clone()),
        LocalBinding::LazyBlockSlot(scope, index) => scope.upgrade().map_or_else(
            || EvalResult::Error(ErrorSet::eval("expired cel.block slot binding")),
            |scope| scope.resolve(*index),
        ),
    }
}

fn activation_value_outcome(
    binding: &ActivationValue,
    descriptor: &dyn DescriptorProvider,
    memory: &MemoryMeter,
) -> EvalResult {
    match binding {
        ActivationValue::Value(value) => {
            adapt_bound_value(value.clone(), descriptor, memory).into()
        }
        ActivationValue::Unknown(unknown) => EvalResult::Unknown(unknown.clone()),
    }
}

fn adapt_bound_value(
    value: Value,
    descriptor: &dyn DescriptorProvider,
    memory: &MemoryMeter,
) -> Result<Value> {
    // The conformance dynamic.Any binding cases provide a protobuf Any object
    // as an activation value. CEL observes the unpacked payload at runtime.
    adapt_google_protobuf_any_object(value, descriptor, memory)
}

fn lookup_identifier<'a>(name: &str, context: EvalContext<'a>) -> Option<Cow<'a, ActivationValue>> {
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
        let (optional, value) = match &value.kind {
            ExprKind::OptionalListElement(inner) => (true, inner.as_ref()),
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
        None => match context.memory().charge_values(&evaluated) {
            Ok(()) => EvalResult::Value(Value::List(evaluated.into())),
            Err(error) => EvalResult::Error(error),
        },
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
        (UnaryOp::Not, other) => Err(no_overload(format!(
            "cannot apply unary '!' to {other:?}",
            other = brief(&other)
        ))),
        (UnaryOp::Neg, other) => Err(no_overload(format!(
            "cannot apply unary '-' to {other:?}",
            other = brief(&other)
        ))),
    }
}

fn eval_binary(op: BinaryOp, left: Value, right: Value, memory: &MemoryMeter) -> Result<Value> {
    match op {
        BinaryOp::Eq => Ok(Value::Bool(values_equal(&left, &right))),
        BinaryOp::Ne => Ok(Value::Bool(!values_equal(&left, &right))),
        BinaryOp::Lt => compare_values(left, right, |ordering| ordering.is_lt()),
        BinaryOp::Le => compare_values(left, right, |ordering| ordering.is_le()),
        BinaryOp::Gt => compare_values(left, right, |ordering| ordering.is_gt()),
        BinaryOp::Ge => compare_values(left, right, |ordering| ordering.is_ge()),
        BinaryOp::In => eval_in(left, right),
        BinaryOp::Add => eval_add(left, right, memory),
        BinaryOp::Sub => eval_subtract(left, right),
        BinaryOp::Mul => eval_int_uint_double_op(left, right, NumericOp::Multiply),
        BinaryOp::Div => eval_div(left, right),
        BinaryOp::Rem => eval_rem(left, right),
        // Safety: And/Or are matched and routed to eval_logical_and/eval_logical_or
        // in eval_outcome before eval_binary_outcome (and therefore eval_binary) is
        // ever reached.  The AST dispatch arms are exhaustive and in the correct
        // order, so this arm is structurally unreachable under the current call graph.
        BinaryOp::And | BinaryOp::Or => unreachable!("logical operators short-circuit"),
    }
}

fn eval_binary_outcome(
    op: BinaryOp,
    left: EvalResult,
    right: EvalResult,
    memory: &MemoryMeter,
) -> EvalResult {
    match op {
        BinaryOp::Eq | BinaryOp::Ne => eval_equality_outcome(op, left, right, memory),
        _ => match (left, right) {
            (EvalResult::Value(left), EvalResult::Value(right)) => {
                eval_binary(op, left, right, memory).into()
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

fn eval_equality_outcome(
    op: BinaryOp,
    left: EvalResult,
    right: EvalResult,
    memory: &MemoryMeter,
) -> EvalResult {
    match (left, right) {
        (EvalResult::Value(left), EvalResult::Value(right)) => {
            eval_binary(op, left, right, memory).into()
        }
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
        other => Err(no_overload(format!(
            "expected bool, got {other:?}",
            other = brief(&other)
        ))),
    }
}

fn eval_map(entries: &[(Expr, Expr)], context: EvalContext<'_>) -> EvalResult {
    let mut evaluated = Vec::with_capacity(entries.len());
    let mut unknown = None;
    for (key, value) in entries {
        let (optional, key_expr) = match &key.kind {
            ExprKind::OptionalMapEntryKey(inner) => (true, inner.as_ref()),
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
            return EvalResult::Error(no_overload(format!(
                "unsupported key type for {key:?}",
                key = brief(&key)
            )));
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
        None => match context.memory().charge_entries(&evaluated) {
            Ok(()) => EvalResult::Value(Value::Map(MapValue::from_entries(evaluated))),
            Err(error) => EvalResult::Error(error),
        },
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
        let (optional, value_expr) = match &value.kind {
            ExprKind::OptionalMessageField(inner) => (true, inner.as_ref()),
            _ => (false, value),
        };
        match eval_outcome(value_expr, context) {
            EvalResult::Value(value) if optional => match optional_parts(value) {
                Some(Some(value)) => {
                    if let Err(error) = ensure_unique_message_field(&evaluated, field) {
                        return EvalResult::Error(error);
                    }
                    match adapt_message_field_value(
                        &type_name,
                        field,
                        value,
                        context.descriptor.as_ref(),
                        context.proto_enum_semantics,
                        context.memory(),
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
                match adapt_message_field_value(
                    &type_name,
                    field,
                    value,
                    context.descriptor.as_ref(),
                    context.proto_enum_semantics,
                    context.memory(),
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
            if let Err(error) = context.memory().charge_fields(&evaluated) {
                return EvalResult::Error(error);
            }
            let object = Value::Object {
                type_name,
                fields: evaluated.into(),
            };
            match adapt_well_known_message_literal(
                object,
                context.descriptor.as_ref(),
                context.memory(),
            ) {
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
    let ExprKind::Message { type_name, .. } = &target.kind else {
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

fn adapt_message_field_value(
    type_name: &str,
    field: &str,
    value: Value,
    descriptor: &dyn DescriptorProvider,
    proto_enum_semantics: ProtoEnumSemantics,
    memory: &MemoryMeter,
) -> Result<AdaptedMessageField> {
    // Field adaptation is driven entirely by the field's descriptor type.  An
    // unregistered field (or unregistered message) has nothing to adapt.
    let Some(field_type) = descriptor.field_type(type_name, field) else {
        return Ok(AdaptedMessageField::Store(value));
    };

    // Enum-typed fields adapt their value(s) under the active enum semantics.
    // A repeated enum field carries a list of enum values to adapt element-wise.
    if descriptor.field_enum_type(type_name, field).is_some() {
        if let Value::List(values) = &value {
            memory.charge_values(values)?;
        }
        return match value {
            Value::List(values) => values
                .iter()
                .cloned()
                .map(|value| {
                    adapt_enum_field(type_name, field, value, descriptor, proto_enum_semantics)
                })
                .collect::<Result<Vec<_>>>()
                .map(|values| Value::List(values.into()))
                .map(AdaptedMessageField::Store),
            value => adapt_enum_field(type_name, field, value, descriptor, proto_enum_semantics)
                .map(AdaptedMessageField::Store),
        };
    }

    match (&field_type, value) {
        // google.protobuf.Value / Struct / ListValue accept their JSON
        // projection of arbitrary CEL inputs.
        (Type::WellKnown(name), value) if name == "value" => {
            adapt_protobuf_json_value(value, memory).map(AdaptedMessageField::Store)
        }
        (Type::WellKnown(name), Value::Map(entries)) if name == "struct" => {
            adapt_protobuf_struct_entries(entries, memory).map(AdaptedMessageField::Store)
        }
        (Type::WellKnown(name), Value::List(values)) if name == "list_value" => {
            Ok(AdaptedMessageField::Store(Value::List(values)))
        }
        // google.protobuf.Any: null stores as null; a registered message packs.
        (Type::WellKnown(name), Value::Null) if name == "any" => {
            Ok(AdaptedMessageField::Store(Value::Null))
        }
        (Type::WellKnown(name), Value::Object { type_name, fields })
            if name == "any" && descriptor.has_message_type(&type_name) =>
        {
            // The wire format repeats every shared sub-value in full.
            for (_, value) in fields.iter() {
                memory.charge_expanded(value)?;
            }
            wrap_message_in_any(type_name, fields.to_vec(), descriptor)
                .map(AdaptedMessageField::Store)
        }
        // `float` scalars narrow through f32; other scalars store unchanged.
        (Type::Double, Value::Double(value))
            if descriptor.field_proto_scalar(type_name, field)
                == Some(ProtoScalarKind::Float32) =>
        {
            Ok(AdaptedMessageField::Store(Value::Double(f64::from(
                value as f32,
            ))))
        }
        // Nullable singular fields (message, wrapper, message-shaped WKT) prune a
        // null assignment; a non-nullable scalar rejects it.
        (field_type, Value::Null) if type_is_nullable_message(field_type) => {
            Ok(AdaptedMessageField::Prune)
        }
        (_, Value::Null) => Err(ErrorSet::eval(format!(
            "unsupported field type: cannot assign null to {field}"
        ))),
        // Repeated/map fields whose element/value is nullable prune null entries.
        (Type::List(element), Value::List(values)) if type_is_nullable_message(element) => {
            memory.charge_values(&values)?;
            Ok(AdaptedMessageField::Store(Value::List(
                prune_null_list_values(values.to_vec()).into(),
            )))
        }
        (Type::Map(_, value_type), Value::Map(entries)) if type_is_nullable_message(value_type) => {
            memory.charge_entries(entries.entries())?;
            Ok(AdaptedMessageField::Store(Value::Map(
                MapValue::from_entries(prune_null_map_entries(entries.into_entries())),
            )))
        }
        // Wrapper scalars: narrow `float`, range-check 32-bit integers, otherwise
        // store the unwrapped value as-is.
        (Type::Wrapper(_), Value::Double(value))
            if descriptor.field_proto_scalar(type_name, field)
                == Some(ProtoScalarKind::Float32) =>
        {
            Ok(AdaptedMessageField::Store(Value::Double(f64::from(
                value as f32,
            ))))
        }
        (Type::Wrapper(_), Value::Int(value))
            if descriptor.field_proto_scalar(type_name, field) == Some(ProtoScalarKind::Int32) =>
        {
            i32::try_from(value)
                .map(|value| Value::Int(i64::from(value)))
                .map(AdaptedMessageField::Store)
                .map_err(|_| ErrorSet::eval("range error: int32 wrapper field out of range"))
        }
        (Type::Wrapper(_), Value::Uint(value))
            if descriptor.field_proto_scalar(type_name, field) == Some(ProtoScalarKind::Uint32) =>
        {
            u32::try_from(value)
                .map(|value| Value::Uint(u64::from(value)))
                .map(AdaptedMessageField::Store)
                .map_err(|_| ErrorSet::eval("range error: uint32 wrapper field out of range"))
        }
        (_, value) => Ok(AdaptedMessageField::Store(value)),
    }
}

/// Returns true when a CEL field type is a nullable protobuf message reference:
/// a plain message, a wrapper, or a message-shaped well-known type.  CEL prunes
/// a `null` assigned to such a field rather than storing it.
fn type_is_nullable_message(ty: &Type) -> bool {
    match ty {
        Type::Message(_) | Type::Wrapper(_) => true,
        // `duration`/`timestamp` are message-shaped WKTs (nullable); the JSON
        // WKTs `value`/`struct`/`list_value`/`any` model null as a value and are
        // handled by their own match arms above.
        Type::WellKnown(name) => matches!(name.as_str(), "duration" | "timestamp"),
        _ => false,
    }
}

fn adapt_protobuf_json_value(value: Value, memory: &MemoryMeter) -> Result<Value> {
    // TestAllTypes.single_value stores a google.protobuf.Value payload. CEL
    // inputs therefore need the protobuf JSON projection rather than their raw
    // CEL domains when assigning wrappers and other well-known protobuf types.
    match value {
        Value::Null | Value::Bool(_) | Value::Double(_) | Value::String(_) => Ok(value),
        Value::List(values) => {
            memory.charge_values(&values)?;
            values
                .iter()
                .cloned()
                .map(|value| adapt_protobuf_json_value(value, memory))
                .collect::<Result<Vec<_>>>()
                .map(|values| Value::List(values.into()))
        }
        Value::Map(entries) => adapt_protobuf_struct_entries(entries, memory),
        Value::Int(value) if value.unsigned_abs() <= JSON_SAFE_INTEGER_LIMIT => {
            Ok(Value::Double(value as f64))
        }
        Value::Int(value) => Ok(Value::from(value.to_string())),
        Value::Uint(value) if value <= JSON_SAFE_INTEGER_LIMIT => Ok(Value::Double(value as f64)),
        Value::Uint(value) => Ok(Value::from(value.to_string())),
        Value::Bytes(_) => eval_base64_encode(value, memory),
        Value::Timestamp { seconds, nanos } => format_timestamp(seconds, nanos).map(Value::from),
        Value::Duration { seconds, nanos } => Ok(Value::from(format_duration(seconds, nanos))),
        Value::Object { type_name, fields } if type_name == "google.protobuf.FieldMask" => {
            adapt_google_protobuf_field_mask(fields.to_vec(), memory)
        }
        Value::Object { type_name, fields }
            if type_name == "google.protobuf.Empty" && fields.is_empty() =>
        {
            Ok(Value::Map(MapValue::new()))
        }
        value => Ok(value),
    }
}

fn adapt_protobuf_struct_entries(entries: MapValue, memory: &MemoryMeter) -> Result<Value> {
    memory.charge_entries(entries.entries())?;
    entries
        .into_entries()
        .into_iter()
        .map(|(key, value)| {
            if !matches!(key, Value::String(_)) {
                return Err(ErrorSet::eval(
                    "bad key type: google.protobuf.Struct requires string keys",
                ));
            }
            Ok((key, adapt_protobuf_json_value(value, memory)?))
        })
        .collect::<Result<Vec<_>>>()
        .map(|entries| Value::Map(MapValue::from_entries(entries)))
}

fn adapt_google_protobuf_field_mask(
    fields: Vec<(String, Value)>,
    memory: &MemoryMeter,
) -> Result<Value> {
    match fields.as_slice() {
        [] => Ok(Value::from(String::new())),
        [(field, Value::List(paths))] if field == "paths" => {
            let mut encoded_paths = Vec::with_capacity(paths.len());
            for path in paths.iter() {
                let Value::String(path) = path else {
                    return Err(no_overload(
                        "google.protobuf.FieldMask paths must be strings",
                    ));
                };
                memory.charge(path.len() + 1)?;
                encoded_paths.push(path.clone());
            }
            Ok(Value::from(encoded_paths.join(",")))
        }
        _ => Ok(Value::Object {
            type_name: "google.protobuf.FieldMask".to_owned(),
            fields: fields.into(),
        }),
    }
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

fn adapt_legacy_enum_value(value: Value) -> Result<Value> {
    // Under legacy enum semantics, CEL represents protobuf enum values as CEL
    // ints while protobuf storage stays int32-shaped.
    let Value::Int(value) = value else {
        return Err(no_overload(format!(
            "enum field requires an int-compatible value, got {value:?}",
            value = brief(&value)
        )));
    };
    i32::try_from(value)
        .map(|value| Value::Int(i64::from(value)))
        .map_err(|_| ErrorSet::eval("range error: enum field out of int32 range"))
}

fn adapt_enum_field(
    type_name: &str,
    field: &str,
    value: Value,
    descriptor: &dyn DescriptorProvider,
    proto_enum_semantics: ProtoEnumSemantics,
) -> Result<Value> {
    match proto_enum_semantics {
        ProtoEnumSemantics::LegacyInt => adapt_legacy_enum_value(value),
        ProtoEnumSemantics::Strong => {
            // Resolve the field's enum type through the descriptor provider.
            let enum_type = descriptor
                .field_enum_type(type_name, field)
                .ok_or_else(|| ErrorSet::eval(format!("unknown enum field {type_name}.{field}")))?;
            adapt_strong_enum_value(&enum_type, value)
        }
    }
}

fn adapt_strong_enum_value(enum_type: &str, value: Value) -> Result<Value> {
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
            "enum field requires an enum-compatible value, got {other:?}",
            other = brief(&other)
        ))),
    }
}

fn adapt_well_known_message_literal(
    object: Value,
    descriptor: &dyn DescriptorProvider,
    memory: &MemoryMeter,
) -> Result<Value> {
    if let Some(value) = object.to_protobuf_wrapper_value() {
        return Ok(value);
    }

    let Value::Object { type_name, fields } = object else {
        return Ok(object);
    };
    match type_name.as_str() {
        "google.protobuf.Any" => adapt_google_protobuf_any(fields.to_vec(), descriptor, memory),
        "google.protobuf.Value" => adapt_google_protobuf_value(fields.to_vec()),
        "google.protobuf.ListValue" => adapt_google_protobuf_list_value(fields.to_vec()),
        "google.protobuf.Struct" => adapt_google_protobuf_struct(fields.to_vec()),
        _ => Ok(Value::Object { type_name, fields }),
    }
}

fn adapt_google_protobuf_any(
    fields: Vec<(String, Value)>,
    descriptor: &dyn DescriptorProvider,
    memory: &MemoryMeter,
) -> Result<Value> {
    if fields.is_empty() {
        return Err(ErrorSet::eval(
            "conversion error: google.protobuf.Any is empty",
        ));
    }
    unpack_google_protobuf_any_fields(&fields, descriptor, memory).map(|value| {
        value.unwrap_or_else(|| Value::Object {
            type_name: "google.protobuf.Any".to_owned(),
            fields: fields.into(),
        })
    })
}

fn adapt_google_protobuf_any_object(
    value: Value,
    descriptor: &dyn DescriptorProvider,
    memory: &MemoryMeter,
) -> Result<Value> {
    match value {
        Value::Object { type_name, fields } if type_name == "google.protobuf.Any" => {
            adapt_google_protobuf_any(fields.to_vec(), descriptor, memory)
        }
        value => Ok(value),
    }
}

/// Largest `google.protobuf.Any` payload charged by its actual decoded size.
const MAX_ANY_BYTES_CHARGED_AFTER_DECODE: usize = 64 << 10;

fn unpack_google_protobuf_any_fields(
    fields: &[(String, Value)],
    descriptor: &dyn DescriptorProvider,
    memory: &MemoryMeter,
) -> Result<Option<Value>> {
    let Some(type_url) = fields.iter().find_map(|(field, value)| {
        if field != "type_url" {
            return None;
        }
        match value {
            Value::String(value) => Some(&**value),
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
                Value::Bytes(value) => Some(&**value),
                Value::String(value) => Some(value.as_bytes()),
                _ => None,
            }
        })
        .unwrap_or_default();

    // The descriptor provider decodes the named message type via reflection; an
    // unregistered type yields `None` so the Any value stays opaque.
    // A packed scalar field can decode to one element per payload byte, so a
    // large payload is charged for that worst case up front. For small ones the
    // decoded size is charged once it is known.
    if value.len() > MAX_ANY_BYTES_CHARGED_AFTER_DECODE && descriptor.has_message_type(type_name) {
        memory.charge_slots(value.len())?;
    }
    if let Some(decoded) = descriptor.decode_message(type_name, value) {
        let decoded = decoded.map_err(ErrorSet::eval)?;
        memory.charge_expanded(&decoded)?;
        return Ok(Some(decoded));
    }
    Ok(None)
}

fn wrap_message_in_any(
    type_name: String,
    fields: Vec<(String, Value)>,
    descriptor: &dyn DescriptorProvider,
) -> Result<Value> {
    // The descriptor provider encodes the message type via reflection.  An
    // unregistered type cannot be packed into an `Any`.
    let value = descriptor
        .encode_message(&type_name, &fields)
        .ok_or_else(|| {
            ErrorSet::eval(format!(
                "conversion error: cannot pack unregistered type {type_name} into google.protobuf.Any"
            ))
        })?
        .map_err(ErrorSet::eval)?;
    Ok(Value::Object {
        type_name: "google.protobuf.Any".to_owned(),
        fields: vec![
            (
                "type_url".to_owned(),
                Value::from(format!("type.googleapis.com/{type_name}")),
            ),
            ("value".to_owned(), Value::Bytes(value.into())),
        ]
        .into(),
    })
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
            validate_well_known_struct_entries(entries.entries().to_vec())
        }
        _ => Ok(Value::Object {
            type_name: "google.protobuf.Value".to_owned(),
            fields: fields.into(),
        }),
    }
}

fn adapt_google_protobuf_list_value(fields: Vec<(String, Value)>) -> Result<Value> {
    match fields.as_slice() {
        [] => Ok(Value::List(Vec::new().into())),
        [(field, Value::List(values))] if field == "values" => Ok(Value::List(values.clone())),
        _ => Ok(Value::Object {
            type_name: "google.protobuf.ListValue".to_owned(),
            fields: fields.into(),
        }),
    }
}

fn adapt_google_protobuf_struct(fields: Vec<(String, Value)>) -> Result<Value> {
    match fields.as_slice() {
        [] => Ok(Value::Map(MapValue::new())),
        [(field, Value::Map(entries))] if field == "fields" => {
            validate_well_known_struct_entries(entries.entries().to_vec())
        }
        _ => Ok(Value::Object {
            type_name: "google.protobuf.Struct".to_owned(),
            fields: fields.into(),
        }),
    }
}

fn validate_well_known_struct_entries(entries: Vec<(Value, Value)>) -> Result<Value> {
    if entries
        .iter()
        .all(|(key, _)| matches!(key, Value::String(_)))
    {
        Ok(Value::Map(MapValue::from_entries(entries)))
    } else {
        Err(ErrorSet::eval(
            "bad key type: google.protobuf.Struct requires string keys",
        ))
    }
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

fn eval_add(left: Value, right: Value, memory: &MemoryMeter) -> Result<Value> {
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
        (Value::String(left), Value::String(right)) => {
            memory.charge_buffer(left.len() + right.len())?;
            // `Arc<str>` is immutable: build the concatenation in an owned
            // `String` and convert once.
            let mut combined = String::with_capacity(left.len() + right.len());
            combined.push_str(&left);
            combined.push_str(&right);
            Ok(Value::from(combined))
        }
        (Value::Bytes(left), Value::Bytes(right)) => {
            memory.charge_buffer(left.len() + right.len())?;
            // `Arc<[u8]>` is immutable: build the concatenation in an owned
            // `Vec<u8>` and convert once.
            let mut combined = Vec::with_capacity(left.len() + right.len());
            combined.extend_from_slice(&left);
            combined.extend_from_slice(&right);
            Ok(Value::Bytes(combined.into()))
        }
        (Value::List(left), Value::List(right)) => {
            // Concatenation produces a fresh list, but an empty operand lets the
            // other be returned by sharing its `Arc` rather than copying.
            if right.is_empty() {
                Ok(Value::List(left))
            } else if left.is_empty() {
                Ok(Value::List(right))
            } else {
                memory.charge_values(&left)?;
                memory.charge_values(&right)?;
                let mut combined = Vec::with_capacity(left.len() + right.len());
                combined.extend_from_slice(&left);
                combined.extend_from_slice(&right);
                Ok(Value::List(combined.into()))
            }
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
            "no overload for {op_name} on {left:?} and {right:?}",
            left = brief(&left),
            right = brief(&right)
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
            "no overload for divide on {left:?} and {right:?}",
            left = brief(&left),
            right = brief(&right)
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
            "no overload for modulus on {left:?} and {right:?}",
            left = brief(&left),
            right = brief(&right)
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
                    "no overload for comparison on {left:?} and {right:?}",
                    left = brief(&left),
                    right = brief(&right)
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
            "invalid_argument: unsupported list index {index:?}",
            index = brief(&index)
        ))),
        (Value::Map(entries), index) => entries
            .get(&index)
            .cloned()
            .ok_or_else(|| ErrorSet::eval("no such key")),
        (Value::String(value), Value::Int(index)) if index >= 0 => {
            // `try_from` rather than `as`: on a 32-bit target a large i64 index
            // would truncate and could alias a valid scalar position, returning
            // the wrong character instead of an out-of-range error.
            usize::try_from(index)
                .ok()
                .and_then(|index| char_at_scalar_index(&value, index))
                .map(|ch| Value::String(ch.to_string().into()))
                .ok_or_else(|| ErrorSet::eval("string index out of range"))
        }
        (target, index) => Err(no_overload(format!(
            "no overload for index on {target:?} with {index:?}",
            target = brief(&target),
            index = brief(&index)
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
            .get(&index)
            .map(|value| optional_some(value.clone()))
            .unwrap_or_else(optional_none)),
        target => eval_strict_index(target, index).map(optional_some),
    }
}

fn optional_list_index(values: Arc<[Value]>, index: Value) -> Result<Value> {
    let index = match index {
        Value::Int(index) if index >= 0 => index as usize,
        Value::Uint(index) => index as usize,
        Value::Double(index) if index.is_finite() && index.fract() == 0.0 && index >= 0.0 => {
            index as usize
        }
        index => {
            return Err(ErrorSet::eval(format!(
                "invalid_argument: unsupported list index {index:?}",
                index = brief(&index)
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
    if let ExprKind::OptionalIndexSelector(index) = &index.kind {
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
        Value::String(value) => Some(AttributeQualifier::String(value.to_string())),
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
    descriptor: &dyn DescriptorProvider,
    proto_enum_semantics: ProtoEnumSemantics,
    memory: &MemoryMeter,
) -> Result<Value> {
    if matches!(target, Value::Optional(_)) {
        return eval_optional_select_value(target, field, descriptor, proto_enum_semantics, memory);
    }
    eval_strict_select(target, field, descriptor, proto_enum_semantics, memory)
}

fn eval_strict_select(
    target: Value,
    field: &str,
    descriptor: &dyn DescriptorProvider,
    proto_enum_semantics: ProtoEnumSemantics,
    memory: &MemoryMeter,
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
            .get(&Value::String(Arc::from(field)))
            .cloned()
            .ok_or_else(|| ErrorSet::eval(format!("no such key: '{field}'"))),
        Value::Object { type_name, fields } => {
            let explicit_value = fields
                .iter()
                .find_map(|(key, value)| (key == field).then_some(value.clone()));
            // A descriptor-derived default for an absent field is the single
            // source of truth.  When the provider has no default, the field is
            // either unknown on a registered message (a `no_such_field` error) or
            // selected on an unregistered object type (a `no such field` error).
            let value = match explicit_value
                .or_else(|| descriptor.default_field_value(&type_name, field, proto_enum_semantics))
            {
                Some(value) => value,
                None if descriptor.has_message_type(&type_name) => {
                    return Err(ErrorSet::eval(format!("no_such_field: {field}")));
                }
                None => {
                    return Err(ErrorSet::eval(format!("no such field: '{field}'")));
                }
            };
            adapt_selected_field(&type_name, field, value, descriptor, proto_enum_semantics, memory)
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
            "cannot select field {field:?} on {other:?}", other = brief(&other)))),
    }
}

fn eval_optional_select_value(
    target: Value,
    field: &str,
    descriptor: &dyn DescriptorProvider,
    proto_enum_semantics: ProtoEnumSemantics,
    memory: &MemoryMeter,
) -> Result<Value> {
    // Optional selection powers both `.?field` and optional chaining through
    // present optionals: missing map/object fields become optional.none(),
    // while scalar field access remains an evaluation error.
    match target {
        Value::Optional(target) => match target {
            Some(target) => {
                eval_optional_select_value(*target, field, descriptor, proto_enum_semantics, memory)
            }
            None => Ok(optional_none()),
        },
        Value::Map(entries) => Ok(entries
            .get(&Value::String(Arc::from(field)))
            .map(|value| optional_some(value.clone()))
            .unwrap_or_else(optional_none)),
        Value::Object { type_name, fields } => {
            if descriptor.field_type(&type_name, field).is_none()
                && descriptor.has_message_type(&type_name)
            {
                return Err(ErrorSet::eval(format!("no_such_field: {field}")));
            }
            let Some(value) = fields
                .iter()
                .find_map(|(key, value)| (key == field).then_some(value.clone()))
            else {
                return Ok(optional_none());
            };
            adapt_selected_field(
                &type_name,
                field,
                value,
                descriptor,
                proto_enum_semantics,
                memory,
            )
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

fn adapt_selected_field(
    type_name: &str,
    field: &str,
    value: Value,
    descriptor: &dyn DescriptorProvider,
    proto_enum_semantics: ProtoEnumSemantics,
    memory: &MemoryMeter,
) -> Result<Value> {
    // Selecting a `google.protobuf.Any`-typed field unpacks the stored message.
    if matches!(descriptor.field_type(type_name, field), Some(Type::WellKnown(name)) if name == "any")
    {
        return adapt_google_protobuf_any_object(value, descriptor, memory);
    }
    // The descriptor's field→enum-type mapping decides whether to apply strong
    // enum semantics to a selected field.
    if descriptor.field_enum_type(type_name, field).is_some()
        && proto_enum_semantics == ProtoEnumSemantics::Strong
    {
        return adapt_enum_field(type_name, field, value, descriptor, proto_enum_semantics);
    }
    Ok(value)
}

fn eval_select_outcome(
    target: EvalResult,
    field: &str,
    descriptor: &dyn DescriptorProvider,
    proto_enum_semantics: ProtoEnumSemantics,
    memory: &MemoryMeter,
) -> EvalResult {
    match target {
        EvalResult::Value(target) => {
            eval_select(target, field, descriptor, proto_enum_semantics, memory).into()
        }
        EvalResult::Error(error) => EvalResult::Error(error),
        EvalResult::Unknown(unknown) => EvalResult::Unknown(unknown),
    }
}

fn eval_optional_select_outcome(
    target: EvalResult,
    field: &str,
    descriptor: &dyn DescriptorProvider,
    proto_enum_semantics: ProtoEnumSemantics,
    memory: &MemoryMeter,
) -> EvalResult {
    match target {
        EvalResult::Value(target) => {
            eval_optional_select_value(target, field, descriptor, proto_enum_semantics, memory)
                .into()
        }
        EvalResult::Error(error) => EvalResult::Error(error),
        EvalResult::Unknown(unknown) => EvalResult::Unknown(unknown),
    }
}

fn eval_qualified_select(expr: &Expr, context: EvalContext<'_>) -> Option<EvalResult> {
    let path = select_path(expr)?;
    if !select_path_starts_absolute(expr) {
        if let Some(binding) = context.local_binding(&path[0]) {
            let mut outcome =
                binding_outcome(binding, context.descriptor.as_ref(), context.memory());
            for field in &path[1..] {
                outcome = eval_select_outcome(
                    outcome,
                    field,
                    context.descriptor.as_ref(),
                    context.proto_enum_semantics,
                    context.memory(),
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
        let mut outcome =
            activation_value_outcome(&binding, context.descriptor.as_ref(), context.memory());
        for field in &path[prefix_len..] {
            outcome = eval_select_outcome(
                outcome,
                field,
                context.descriptor.as_ref(),
                context.proto_enum_semantics,
                context.memory(),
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
    match &expr.kind {
        ExprKind::AbsoluteIdent(_) => true,
        ExprKind::Select { target, .. } => select_path_starts_absolute(target),
        _ => false,
    }
}

fn select_path(expr: &Expr) -> Option<Vec<String>> {
    let mut path = Vec::new();
    collect_select_path(expr, &mut path).then_some(path)
}

fn collect_select_path(expr: &Expr, path: &mut Vec<String>) -> bool {
    match &expr.kind {
        ExprKind::Ident(name) => {
            path.push(name.clone());
            true
        }
        ExprKind::AbsoluteIdent(name) => {
            path.push(name.clone());
            true
        }
        ExprKind::Select { target, field } => {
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
        Value::Map(entries) => entries.contains_key(&needle),
        Value::String(haystack) => match needle {
            Value::String(needle) => haystack.contains(&*needle),
            other => {
                return Err(no_overload(format!(
                    "cannot test {other:?} in string",
                    other = brief(&other)
                )))
            }
        },
        other => {
            return Err(no_overload(format!(
                "right operand of 'in' must be list, map, or string, got {other:?}",
                other = brief(&other)
            )))
        }
    };
    Ok(Value::Bool(contains))
}

/// Classifies a free-function (`ExprKind::Call`) name into its dispatch class.
///
/// This is the first-stage routing decision that [`eval_call_planned`] consumes,
/// factored out so the planner can resolve it once at compile time. It depends
/// only on the call name and environment metadata (`container`, `descriptor`,
/// `host_functions`) — never the runtime activation — so the result is stable
/// for the lifetime of a compiled program. [`eval_call_planned`] and the planner
/// share this single source of truth, guaranteeing planned and inline dispatch
/// agree.
pub(crate) fn classify_free_call(
    name: &str,
    container: &str,
    descriptor: &dyn DescriptorProvider,
    host_functions: &BTreeMap<String, HostFunctionDecl>,
) -> crate::plan::CallKind {
    use crate::plan::CallKind;
    // Resolve enum constructors through the descriptor provider's enum table
    // first, matching `eval_call_planned`'s arm order. The resolved type name is
    // cached so the per-eval namespace search and descriptor probe are skipped.
    if let Some(enum_type) = descriptor_enum_type_name(name, container, descriptor) {
        return CallKind::DescriptorEnumConstructor(enum_type);
    }
    if is_builtin_free_call(name) {
        return CallKind::Builtin;
    }
    if host_functions.contains_key(name) {
        return CallKind::HostFunction;
    }
    CallKind::Unbound
}

/// Returns true for every name handled by the static builtin arms of
/// [`eval_builtin_call`]. Kept in lockstep with that match so classification and
/// dispatch never disagree.
fn is_builtin_free_call(name: &str) -> bool {
    is_supported_math_function(name)
        || matches!(
            name,
            "lists.range"
                | "base64.decode"
                | "base64.encode"
                | "regex.extract"
                | "regex.extractAll"
                | "regex.replace"
                | "sets.contains"
                | "sets.equivalent"
                | "sets.intersects"
                | "cel.@block"
                | "cel.block"
                | "cel.@mapInsert"
                | "cel.bind"
                | "cel.index"
                | "cel.iterVar"
                | "cel.accuVar"
                | "strings.quote"
                | "bool"
                | "bytes"
                | "double"
                | "dyn"
                | "cidr"
                | "duration"
                | "has"
                | "matches"
                | "ip"
                | "ip.isCanonical"
                | "isIP"
                | "optional.none"
                | "optional.of"
                | "optional.ofNonZeroValue"
                | "optional.unwrap"
                | "size"
                | "int"
                | "string"
                | "timestamp"
                | "type"
                | "uint"
        )
}

/// Resolves the dispatch class for a `Call` node identified by `id`, preferring
/// the compile-time plan (keyed by [`NodeId`](crate::ast::NodeId)) and falling
/// back to inline classification when the plan has no entry for this node.
///
/// Looking up by the node's own id — rather than any state carried on the
/// context — guarantees a node's class is never consulted for a different node.
fn planned_call_kind<'a>(
    id: crate::ast::NodeId,
    name: &str,
    context: &EvalContext<'a>,
) -> Cow<'a, crate::plan::CallKind> {
    if let Some(plan) = context.plan {
        if let Some(kind) = plan.call_kind(id) {
            return Cow::Borrowed(kind);
        }
    }
    inline_call_kind(name, context)
}

/// Classifies a free call inline, ignoring any compile-time plan. Used for calls
/// that have no backing AST node to key on (a qualified extension call's joined
/// name) and as the fallback for nodes the plan did not bind.
fn inline_call_kind<'a>(name: &str, context: &EvalContext<'a>) -> Cow<'a, crate::plan::CallKind> {
    Cow::Owned(classify_free_call(
        name,
        context.container,
        context.descriptor.as_ref(),
        context.host_functions,
    ))
}

/// Dispatches a free-function call given its pre-resolved dispatch class. The
/// class is determined either from the compile-time plan or by inline
/// classification; both share [`classify_free_call`] so they cannot diverge.
fn eval_call_planned(
    kind: Cow<'_, crate::plan::CallKind>,
    name: &str,
    args: &[Expr],
    context: EvalContext<'_>,
) -> EvalResult {
    match kind.as_ref() {
        crate::plan::CallKind::DescriptorEnumConstructor(enum_type) => {
            eval_exactly_one_arg_outcome(name, args, context).and_then_value(|value| {
                construct_descriptor_enum_value(
                    enum_type,
                    value,
                    context.proto_enum_semantics,
                    context.descriptor.as_ref(),
                )
            })
        }
        crate::plan::CallKind::HostFunction => eval_host_function_call(name, args, context),
        crate::plan::CallKind::Unbound => {
            EvalResult::Error(ErrorSet::eval(format!("unbound function: {name}")))
        }
        crate::plan::CallKind::Builtin => {
            // Charge the builtin's per-call cost weight before dispatch. This is
            // additive over the flat per-node step already charged on entry and
            // is inert (adds 0) for the default weight, so existing eval is
            // behavior-identical unless a cost budget is set on a weighted call.
            // Host calls are NOT charged here — they are charged against their
            // resolved overload in `dispatch_host_function`.
            if let Err(error) = context.charge_builtin_weight(name) {
                return EvalResult::Error(error);
            }
            eval_builtin_call(name, args, context)
        }
    }
}

/// Dispatches the static builtin arms of a free-function call. Reached either
/// from the plan fast path (when the call was classified as a builtin at
/// compile time) or as the inline fallback after the enum/host checks.
fn eval_builtin_call(name: &str, args: &[Expr], context: EvalContext<'_>) -> EvalResult {
    match name {
        name if is_supported_math_function(name) => eval_math_call(name, args, context),
        "lists.range" => eval_exactly_one_arg_outcome(name, args, context)
            .and_then_value(|value| eval_lists_range(value, context.memory())),
        "base64.decode" => eval_exactly_one_arg_outcome(name, args, context)
            .and_then_value(|value| eval_base64_decode(value, context.memory())),
        "base64.encode" => eval_exactly_one_arg_outcome(name, args, context)
            .and_then_value(|value| eval_base64_encode(value, context.memory())),
        "regex.extract" | "regex.extractAll" | "regex.replace" => {
            eval_regex_call(name, args, context)
        }
        "sets.contains" | "sets.equivalent" | "sets.intersects" => {
            eval_sets_call(name, args, context)
        }
        "cel.@block" | "cel.block" => eval_cel_block(args, context),
        MAP_INSERT => eval_cel_map_insert(args, context),
        "cel.bind" => eval_cel_bind(args, context),
        "cel.index" => eval_cel_index(args, context),
        "cel.iterVar" => eval_cel_synthetic_variable(args, context, "cel.iterVar", "@it"),
        "cel.accuVar" => eval_cel_synthetic_variable(args, context, "cel.accuVar", "@ac"),
        "strings.quote" => eval_exactly_one_arg_outcome(name, args, context)
            .and_then_value(|value| eval_strings_quote(value, context.memory())),
        "bool" => {
            eval_exactly_one_arg_outcome(name, args, context).and_then_value(eval_bool_conversion)
        }
        "bytes" => eval_exactly_one_arg_outcome(name, args, context)
            .and_then_value(|value| eval_bytes_conversion(value, context.memory())),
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
        "matches" => eval_matches_global_call(args, context),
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
        "optional.unwrap" => eval_exactly_one_arg_outcome(name, args, context)
            .and_then_value(|value| eval_optional_unwrap(value, context.memory())),
        "size" => eval_exactly_one_arg_outcome(name, args, context).and_then_value(eval_size),
        "int" => {
            eval_exactly_one_arg_outcome(name, args, context).and_then_value(eval_int_conversion)
        }
        "string" => eval_exactly_one_arg_outcome(name, args, context)
            .and_then_value(|value| eval_string_conversion(value, context.memory())),
        "timestamp" => eval_exactly_one_arg_outcome(name, args, context)
            .and_then_value(eval_timestamp_conversion),
        "type" => {
            eval_exactly_one_arg_outcome(name, args, context).and_then_value(eval_type_reflect)
        }
        "uint" => {
            eval_exactly_one_arg_outcome(name, args, context).and_then_value(eval_uint_conversion)
        }
        _ => EvalResult::Error(ErrorSet::eval(format!("unbound function: {name}"))),
    }
}

fn eval_host_function_call(name: &str, args: &[Expr], context: EvalContext<'_>) -> EvalResult {
    // Defensive: the call site (classify_free_call) only routes here when
    // host_functions.contains_key(name), so .get() should always succeed.
    // Convert to a graceful error rather than panic in case the invariant
    // is broken by future refactoring (e.g. a plan entry that outlives the
    // host function map).
    let Some(decl) = context.host_functions.get(name) else {
        return EvalResult::Error(ErrorSet::eval(format!("unbound host function: {name}")));
    };
    match eval_function_args(args, context) {
        Ok(FunctionArgs::Values(values)) => {
            dispatch_host_function(name, decl, &values, false, context)
        }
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
    context: EvalContext<'_>,
) -> EvalResult {
    let matches = decl.matching_overloads_for_values(values, receiver);
    match matches.as_slice() {
        [] => EvalResult::Error(no_overload(format!(
            "{name} has no matching host overload for {values:?}",
            values = brief(&values)
        ))),
        [overload] => {
            // Charge the *resolved* host overload's own cost weight — never the
            // builtin weight table — so `with_cost_weight` is the single source
            // of truth for host/extension calls (and a host function whose name
            // collides with a builtin is costed by its overload, not the
            // builtin). Additive over the flat per-node step, inert at the
            // default weight.
            if let Err(error) = context.charge_overload_weight(overload.signature().cost_weight()) {
                return EvalResult::Error(error);
            }
            (overload.implementation())(values)
        }
        _ => EvalResult::Error(ErrorSet::eval(format!(
            "{name} has ambiguous host overloads for {values:?}",
            values = brief(&values)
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

    // A descriptor-known enum type resolves to its enum constructor.
    if descriptor_enum_type_name(&qualified_name, container, context.descriptor.as_ref()).is_some()
    {
        return eval_descriptor_enum_constructor(&qualified_name, args, context);
    }

    // CEL extension libraries use dotted function names such as
    // `base64.encode`. The current AST models dotted calls as receiver calls,
    // so recognize only the implemented qualified functions here and leave
    // normal receiver dispatch untouched for all other names.
    is_supported_qualified_function(&qualified_name).then(|| {
        // The qualified name (e.g. `base64.encode`) is synthesized by joining
        // the receiver path; it is not a `Call` node in the AST and so has no
        // plan entry of its own. Classify it inline rather than consulting the
        // plan, which would otherwise have no key for it (and must never reuse
        // the enclosing `Call` node's entry).
        let kind = inline_call_kind(&qualified_name, &context);
        eval_call_planned(kind, &qualified_name, args, context)
    })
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
            context.memory(),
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
        context.descriptor.as_ref(),
        context.proto_enum_semantics,
        context.memory(),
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

    // Resolve the extension through the descriptor provider's extension table.
    namespace_candidates(container, &name)
        .into_iter()
        .find(|candidate| context.descriptor.extension_field_type(candidate).is_some())
        .ok_or_else(|| ErrorSet::eval(format!("unknown proto extension: {name}")))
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

fn eval_descriptor_enum_constructor(
    name: &str,
    args: &[Expr],
    context: EvalContext<'_>,
) -> Option<EvalResult> {
    let enum_type =
        descriptor_enum_type_name(name, context.container, context.descriptor.as_ref())?;
    Some(
        eval_exactly_one_arg_outcome(name, args, context).and_then_value(|value| {
            construct_descriptor_enum_value(
                &enum_type,
                value,
                context.proto_enum_semantics,
                context.descriptor.as_ref(),
            )
        }),
    )
}

fn construct_descriptor_enum_value(
    enum_type: &str,
    value: Value,
    proto_enum_semantics: ProtoEnumSemantics,
    descriptor: &dyn DescriptorProvider,
) -> Result<Value> {
    match value {
        Value::Int(value) => i32::try_from(value)
            .map(|value| enum_value_for_semantics(enum_type, value, proto_enum_semantics))
            .map_err(|_| ErrorSet::eval("range error: enum conversion out of int32 range")),
        Value::String(label) => {
            // `None` => unknown label (a name error); `Some(Err)` => a known
            // label whose value is outside int32 range (a range error, matching
            // the integer constructor above); `Some(Ok)` => a valid number.
            let value = descriptor_enum_number_by_label(enum_type, &label, descriptor)
                .ok_or_else(|| ErrorSet::eval(format!("invalid enum name {label:?}")))??;
            Ok(enum_value_for_semantics(
                enum_type,
                value,
                proto_enum_semantics,
            ))
        }
        Value::Enum { type_name, value } if type_name == enum_type => Ok(enum_value_for_semantics(
            &type_name,
            value,
            proto_enum_semantics,
        )),
        other => Err(no_overload(format!(
            "cannot convert {other:?} to enum {enum_type}",
            other = brief(&other)
        ))),
    }
}

fn eval_cel_block(args: &[Expr], context: EvalContext<'_>) -> EvalResult {
    let [slots_expr, body] = args else {
        return EvalResult::Error(ErrorSet::eval(
            "cel.block expects a list literal and a result expression",
        ));
    };
    let ExprKind::List(slots) = &slots_expr.kind else {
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

/// Function that the map-building macros expand to.
const MAP_INSERT: &str = "cel.@mapInsert";

fn eval_cel_map_insert(args: &[Expr], context: EvalContext<'_>) -> EvalResult {
    let map_expr = match args {
        [map, _, _] | [map, _] => map,
        _ => {
            return EvalResult::Error(ErrorSet::eval(
                "cel.@mapInsert expects either two or three arguments",
            ));
        }
    };
    let map = match eval_outcome(map_expr, context) {
        EvalResult::Value(Value::Map(entries)) => entries,
        EvalResult::Value(other) => {
            return EvalResult::Error(no_overload(format!(
                "cel.@mapInsert accumulator must be a map, got {other:?}",
                other = brief(&other)
            )));
        }
        EvalResult::Error(error) => return EvalResult::Error(error),
        EvalResult::Unknown(unknown) => return EvalResult::Unknown(unknown),
    };

    let entries = match eval_map_insert_operands(&args[1..], context) {
        Ok(entries) => entries,
        Err(outcome) => return outcome,
    };
    // The accumulator is shared with whatever produced it, so inserting copies
    // its storage once.
    if let Err(error) = context.memory().charge_entries(map.entries()) {
        return EvalResult::Error(error);
    }
    let mut map = map;
    match insert_map_entries(&mut map, entries, context.memory()) {
        Ok(()) => EvalResult::Value(Value::Map(map)),
        Err(error) => EvalResult::Error(error),
    }
}

/// Evaluates the operands of `cel.@mapInsert` that follow the accumulator:
/// either a key and a value, or a map of entries to merge.
fn eval_map_insert_operands(
    operands: &[Expr],
    context: EvalContext<'_>,
) -> std::result::Result<Vec<(Value, Value)>, EvalResult> {
    match operands {
        [key, value] => {
            let key = match eval_outcome(key, context) {
                EvalResult::Value(key) if is_supported_map_key(&key) => key,
                EvalResult::Value(other) => {
                    return Err(EvalResult::Error(no_overload(format!(
                        "unsupported key type for {:?}",
                        brief(&other)
                    ))));
                }
                outcome => return Err(outcome),
            };
            match eval_outcome(value, context) {
                EvalResult::Value(value) => Ok(vec![(key, value)]),
                outcome => Err(outcome),
            }
        }
        [entries] => match eval_outcome(entries, context) {
            EvalResult::Value(Value::Map(entries)) => Ok(entries.into_entries()),
            EvalResult::Value(other) => Err(EvalResult::Error(no_overload(format!(
                "cel.@mapInsert entries must be a map, got {:?}",
                brief(&other)
            )))),
            outcome => Err(outcome),
        },
        _ => Err(EvalResult::Error(ErrorSet::eval(
            "cel.@mapInsert expects either two or three arguments",
        ))),
    }
}

/// Inserts `entries` into `target`, rejecting unsupported and duplicate keys.
///
/// Storage that `target` does not share is extended in place.
fn insert_map_entries(
    target: &mut MapValue,
    entries: Vec<(Value, Value)>,
    memory: &MemoryMeter,
) -> Result<()> {
    memory.charge_entries(&entries)?;
    for (key, value) in entries {
        if !is_supported_map_key(&key) {
            return Err(no_overload(format!(
                "unsupported key type for {:?}",
                brief(&key)
            )));
        }
        if target.contains_key(&key) {
            return Err(duplicate_map_insert_error(&key));
        }
        target.insert_unique(key, value);
    }
    Ok(())
}

fn duplicate_map_insert_error(key: &Value) -> ErrorSet {
    let key = match key {
        Value::Bool(key) => key.to_string(),
        Value::Int(key) => key.to_string(),
        Value::Uint(key) => key.to_string(),
        Value::String(key) if key.len() <= MAX_ERROR_KEY_BYTES => key.to_string(),
        key => format!("{:?}", brief(key)),
    };
    ErrorSet::eval(format!("insert failed: key {key} already exists"))
}

/// Longest string key repeated verbatim in a duplicate-key error.
const MAX_ERROR_KEY_BYTES: usize = 1024;

fn eval_cel_bind(args: &[Expr], context: EvalContext<'_>) -> EvalResult {
    let [name, init, body] = args else {
        return EvalResult::Error(ErrorSet::eval("cel.bind expects exactly three arguments"));
    };
    let ExprKind::Ident(name) = &name.kind else {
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
    match &expr.kind {
        ExprKind::Literal(Value::Int(value)) if *value >= 0 => Ok(*value),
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
        _ => EvalResult::Error(ErrorSet::eval(format!(
            "unbound math extension function: {name}"
        ))),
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
            return Some(enum_value_for_semantics(
                constant.enum_type(),
                constant.value(),
                proto_enum_semantics,
            ));
        }
    }
    None
}

fn descriptor_enum_type_name(
    name: &str,
    container: &str,
    descriptor: &dyn DescriptorProvider,
) -> Option<String> {
    // Provider-first: consult the descriptor's enum-type registry through the
    // `has_enum_type` query rather than scanning the raw constant map.
    namespace_candidates(container, name)
        .into_iter()
        .find(|candidate| descriptor.has_enum_type(candidate))
}

fn descriptor_enum_number_by_label(
    enum_type: &str,
    label: &str,
    descriptor: &dyn DescriptorProvider,
) -> Option<Result<i32>> {
    // The provider maps a label to its numeric value directly; it carries
    // descriptor-backed enum constants so this supports CEL's string-label enum
    // constructor form without the evaluator inspecting the raw constant map.
    //
    // `None` distinguishes an unknown label (which the caller surfaces as
    // "invalid enum name") from a known label whose value falls outside int32
    // range, which is a genuine int32 range error — the same one the integer
    // enum constructor reports — rather than a name error.
    let value = descriptor.enum_value_by_label(enum_type, label)?;
    Some(
        i32::try_from(value)
            .map_err(|_| ErrorSet::eval("range error: enum conversion out of int32 range")),
    )
}

fn enum_value_for_semantics(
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
        other => Err(no_overload(format!(
            "size({other:?}) is not supported",
            other = brief(&other)
        ))),
    }
}

fn eval_list_first(values: &[Value]) -> Value {
    // Optional library v2 list accessors never fail on empty lists; they return
    // optional.none() when no element exists and optional.of(element) otherwise.
    values
        .first()
        .cloned()
        .map(optional_some)
        .unwrap_or_else(optional_none)
}

fn eval_list_last(values: &[Value]) -> Value {
    values
        .last()
        .cloned()
        .map(optional_some)
        .unwrap_or_else(optional_none)
}

fn eval_optional_unwrap(value: Value, memory: &MemoryMeter) -> Result<Value> {
    let Value::List(values) = value else {
        return Err(no_overload("optional.unwrap argument must be a list"));
    };
    unwrap_optional_list(&values, memory)
}

fn unwrap_optional_list(values: &[Value], memory: &MemoryMeter) -> Result<Value> {
    // CEL optional library v2 treats unwrap as a filter-map over optional
    // elements: present payloads are preserved in order and absent optionals
    // are discarded. Non-optional elements fail closed instead of guessing.
    memory.charge_values(values)?;
    let mut unwrapped = Vec::new();
    for value in values {
        match value {
            Value::Optional(Some(value)) => unwrapped.push((**value).clone()),
            Value::Optional(None) => {}
            other => {
                return Err(no_overload(format!(
                    "optional unwrap element must be optional, got {other:?}",
                    other = brief(&other)
                )))
            }
        }
    }
    Ok(Value::List(unwrapped.into()))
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
        [expr]
            if matches!(
                &expr.kind,
                ExprKind::Select { .. } | ExprKind::OptionalSelect { .. }
            ) =>
        {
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
    match &expr.kind {
        ExprKind::Select { target, field } => {
            match eval_outcome(target, attribute_target_context(target, context)) {
                EvalResult::Value(target) => presence_for_field(
                    target,
                    field,
                    context.descriptor.as_ref(),
                    context.proto_enum_semantics,
                    context.memory(),
                ),
                EvalResult::Error(error) => EvalResult::Error(error),
                EvalResult::Unknown(unknown) => EvalResult::Unknown(unknown),
            }
        }
        ExprKind::OptionalSelect { target, field } => {
            match eval_optional_select_outcome(
                eval_outcome(target, attribute_target_context(target, context)),
                field,
                context.descriptor.as_ref(),
                context.proto_enum_semantics,
                context.memory(),
            ) {
                EvalResult::Value(Value::Optional(value)) => {
                    EvalResult::Value(Value::Bool(value.is_some()))
                }
                EvalResult::Value(value) => EvalResult::Error(no_overload(format!(
                    "optional field selection produced non-optional value {value:?}",
                    value = brief(&value)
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
    memory: &MemoryMeter,
) -> EvalResult {
    match target {
        Value::Map(entries) => EvalResult::Value(Value::Bool(
            entries.contains_key(&Value::String(Arc::from(field))),
        )),
        Value::Object { type_name, fields } => {
            match descriptor_backed_object_field_presence(&type_name, &fields, field, descriptor) {
                Ok(present) => EvalResult::Value(Value::Bool(present)),
                Err(error) => EvalResult::Error(error),
            }
        }
        Value::Optional(None) => EvalResult::Value(Value::Bool(false)),
        Value::Optional(Some(target)) => {
            match eval_optional_select_value(
                *target,
                field,
                descriptor,
                proto_enum_semantics,
                memory,
            ) {
                Ok(Value::Optional(value)) => EvalResult::Value(Value::Bool(value.is_some())),
                Ok(value) => EvalResult::Error(no_overload(format!(
                    "optional field selection produced non-optional value {value:?}",
                    value = brief(&value)
                ))),
                Err(error) => EvalResult::Error(error),
            }
        }
        other => EvalResult::Error(no_overload(format!(
            "has() requires map field selection, got {other:?}",
            other = brief(&other)
        ))),
    }
}

fn descriptor_backed_object_field_presence(
    type_name: &str,
    fields: &[(String, Value)],
    field: &str,
    descriptor: &dyn DescriptorProvider,
) -> Result<bool> {
    // A field is selectable if it is a declared field of the message or a
    // registered proto2 extension (extensions are selected by their
    // fully-qualified name).  Anything else on a known message is a no-such-field
    // error.
    if descriptor.field_type(type_name, field).is_none()
        && descriptor.extension_field_type(field).is_none()
        && descriptor.has_message_type(type_name)
    {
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

fn eval_receiver_call_outcome(
    target: EvalResult,
    name: &str,
    args: &[Expr],
    context: EvalContext<'_>,
) -> EvalResult {
    // Charge the receiver method's per-call cost weight, but only for builtin
    // receivers (e.g. `matches`, `contains`, `exists`). The charge is keyed by
    // *resolved target*: a builtin-receiver name is costed from the builtin
    // weight table here, while a host receiver (a name that is not a builtin
    // receiver but is a registered host function) is costed against its resolved
    // overload inside `dispatch_host_function`. This prevents charging a host
    // receiver from the builtin table just because its name collides with one.
    // Additive over the flat per-node step, inert for the default weight.
    if is_builtin_receiver(name) {
        if let Err(error) = context.charge_builtin_weight(name) {
            return EvalResult::Error(error);
        }
    }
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
        _ => EvalResult::Error(ErrorSet::eval(format!(
            "unbound optional receiver method: {name}"
        ))),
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
    // Safety: validate_optional_map_args (called above) already checks that
    // args[0] is ExprKind::Ident before returning Ok(()); so this arm is
    // structurally unreachable when reached through the normal call path.
    let ExprKind::Ident(name) = &args[0].kind else {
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
        _ => Err(no_overload(format!(
            "unbound optional receiver method in validation: {name}"
        ))),
    }
}

fn validate_optional_map_args(args: &[Expr]) -> Result<()> {
    match args {
        [first, _] if matches!(first.kind, ExprKind::Ident(_)) => Ok(()),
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
                // Safety: this inner match is nested inside the outer arm that already
                // constrains name to "exists" | "all" | "exists_one" | "existsOne",
                // so the wildcard is structurally unreachable within this outer arm.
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
    match &expr.kind {
        ExprKind::Ident(name) => Ok(Cow::Borrowed(name)),
        ExprKind::ReceiverCall { target, name, args } if is_cel_namespace(target) => {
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
    matches!(&expr.kind, ExprKind::Ident(name) if name == "cel")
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
            BoolOutcome::Bool(true) => {
                if let Err(error) = context.memory().charge_values(std::slice::from_ref(&value)) {
                    return EvalResult::Error(error);
                }
                selected.push(value);
            }
            BoolOutcome::Bool(false) => {}
            BoolOutcome::Error(error) => return EvalResult::Error(error),
            BoolOutcome::Unknown(unknown) => return EvalResult::Unknown(unknown),
        }
    }
    EvalResult::Value(Value::List(selected.into()))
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
            EvalResult::Value(value) => {
                if let Err(error) = context.memory().charge_values(std::slice::from_ref(&value)) {
                    return EvalResult::Error(error);
                }
                mapped.push(value);
            }
            EvalResult::Error(error) => return EvalResult::Error(error),
            EvalResult::Unknown(unknown) => return EvalResult::Unknown(unknown),
        }
    }
    EvalResult::Value(Value::List(mapped.into()))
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
            EvalResult::Value(value) => {
                if let Err(error) = context.memory().charge_values(std::slice::from_ref(&value)) {
                    return EvalResult::Error(error);
                }
                mapped.push(value);
            }
            EvalResult::Error(error) => return EvalResult::Error(error),
            EvalResult::Unknown(unknown) => return EvalResult::Unknown(unknown),
        }
    }
    EvalResult::Value(Value::List(mapped.into()))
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
    let mut mapped = Vec::new();
    for (key, value) in entries.iter() {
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
            EvalResult::Value(value) => {
                let entry = (key.clone(), value);
                if let Err(error) = context
                    .memory()
                    .charge_entries(std::slice::from_ref(&entry))
                {
                    return EvalResult::Error(error);
                }
                mapped.push(entry);
            }
            EvalResult::Error(error) => return EvalResult::Error(error),
            EvalResult::Unknown(unknown) => return EvalResult::Unknown(unknown),
        }
    }
    EvalResult::Value(Value::Map(MapValue::from_entries(mapped)))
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
    let mut mapped = MapValue::new();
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
                    "transformMapEntry transform must produce a map, got {other:?}",
                    other = brief(&other)
                )));
            }
            EvalResult::Error(error) => return EvalResult::Error(error),
            EvalResult::Unknown(unknown) => return EvalResult::Unknown(unknown),
        };
        if let Err(error) =
            insert_map_entries(&mut mapped, entries.into_entries(), context.memory())
        {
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
    let mut append_step = AppendStep::recognize(&parts, &accumulator, context);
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
        if let Some(append_step) = &mut append_step {
            match append_step.run(parts.loop_condition, context, &binding) {
                Ok(()) => continue,
                Err(outcome) => return outcome,
            }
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

    if let Some(append_step) = append_step {
        accumulator = append_step.accumulated.into_value();
    }
    eval_outcome_with_bindings(
        parts.result,
        context,
        &[(parts.accu_var.to_owned(), accumulator)],
    )
}

/// The aggregate an [`AppendStep`] extends, held unshared so that each append
/// is in place.
enum Accumulated {
    List(Vec<Value>),
    Map(MapValue),
}

impl Accumulated {
    fn into_value(self) -> Value {
        match self {
            Self::List(values) => Value::List(values.into()),
            Self::Map(entries) => Value::Map(entries),
        }
    }
}

/// A loop step that only ever appends to its accumulator.
///
/// `map`, `filter`, `transformList`, `transformMap`, and `transformMapEntry`
/// expand to `accu + <list>` or `cel.@mapInsert(accu, ...)`, optionally guarded
/// by `<filter> ? <append> : accu`. Evaluated literally, every iteration copies
/// everything accumulated so far. This runs the same step in place, visiting
/// the same nodes in the same order so that step, cost, and depth accounting and
/// the reported outcome are unchanged.
struct AppendStep<'a> {
    filter: Option<&'a Expr>,
    append: &'a Expr,
    accumulated: Accumulated,
}

impl<'a> AppendStep<'a> {
    fn recognize(
        parts: &ComprehensionEval<'a>,
        initial: &Value,
        context: EvalContext<'_>,
    ) -> Option<Self> {
        if !matches!(
            parts.loop_condition.kind,
            ExprKind::Literal(Value::Bool(true))
        ) {
            return None;
        }
        let (filter, append) = match &parts.loop_step.kind {
            ExprKind::Conditional {
                condition,
                then_expr,
                else_expr,
            } if is_accu_ident(else_expr, parts.accu_var) => {
                (Some(condition.as_ref()), then_expr.as_ref())
            }
            _ => (None, parts.loop_step),
        };
        let (accu, operands, accumulated) = match (&append.kind, initial) {
            (
                ExprKind::Binary {
                    op: BinaryOp::Add,
                    left,
                    right,
                },
                Value::List(values),
            ) => (
                left.as_ref(),
                std::slice::from_ref(right.as_ref()),
                Accumulated::List(values.to_vec()),
            ),
            (ExprKind::Call { name, args }, Value::Map(entries))
                if name == MAP_INSERT
                    && matches!(args.len(), 2 | 3)
                    && matches!(
                        planned_call_kind(append.id, name, &context).as_ref(),
                        crate::plan::CallKind::Builtin
                    ) =>
            {
                (&args[0], &args[1..], Accumulated::Map(entries.clone()))
            }
            _ => return None,
        };
        // The accumulator is not bound while it is being extended, so nothing
        // else in the step may read it.
        let reads_accu = |expr: &Expr| may_read_variable(expr, parts.accu_var);
        if !is_accu_ident(accu, parts.accu_var)
            || operands.iter().any(reads_accu)
            || filter.is_some_and(reads_accu)
            || parts.iter_var == parts.accu_var
            || parts.iter_var2 == Some(parts.accu_var)
        {
            return None;
        }
        Some(Self {
            filter,
            append,
            accumulated,
        })
    }

    /// Runs one iteration, or returns the outcome that ends the comprehension.
    fn run(
        &mut self,
        loop_condition: &Expr,
        context: EvalContext<'_>,
        bindings: &[(String, Value)],
    ) -> std::result::Result<(), EvalResult> {
        // `recognize` admits only a literal `true` condition; evaluating it
        // keeps the accounting identical.
        if let BoolOutcome::Error(error) = eval_bool_expr(loop_condition, context) {
            return Err(EvalResult::Error(error));
        }
        let locals = merged_locals(context, bindings);
        let context =
            EvalContext::with_locals(context.activation, context.deps(), context.runtime, &locals);

        let _conditional_guard = match self.filter {
            Some(filter) => {
                let guard = context.enter_node().map_err(EvalResult::Error)?;
                match eval_bool_expr(filter, context) {
                    BoolOutcome::Bool(true) => {}
                    // The `else` branch is a read of the accumulator.
                    BoolOutcome::Bool(false) => return visit_leaf(context),
                    BoolOutcome::Error(error) => return Err(EvalResult::Error(error)),
                    BoolOutcome::Unknown(unknown) => return Err(EvalResult::Unknown(unknown)),
                }
                Some(guard)
            }
            None => None,
        };

        let _append_guard = context.enter_node().map_err(EvalResult::Error)?;
        match (&self.append.kind, &mut self.accumulated) {
            (ExprKind::Binary { right, .. }, Accumulated::List(accumulated)) => {
                visit_leaf(context)?;
                match eval_outcome(right, context) {
                    EvalResult::Value(Value::List(values)) => {
                        context
                            .memory()
                            .charge_values(&values)
                            .map_err(EvalResult::Error)?;
                        accumulated.extend_from_slice(&values);
                        Ok(())
                    }
                    // Not a list: report it exactly as `+` would.
                    EvalResult::Value(other) => Err(eval_add(
                        Value::List(std::mem::take(accumulated).into()),
                        other,
                        context.memory(),
                    )
                    .into()),
                    outcome => Err(outcome),
                }
            }
            (ExprKind::Call { name, args }, Accumulated::Map(accumulated)) => {
                context
                    .charge_builtin_weight(name)
                    .map_err(EvalResult::Error)?;
                visit_leaf(context)?;
                let entries = eval_map_insert_operands(&args[1..], context)?;
                insert_map_entries(accumulated, entries, context.memory())
                    .map_err(EvalResult::Error)
            }
            _ => unreachable!("recognize pairs each append form with its accumulator"),
        }
    }
}

/// Accounts for evaluating a leaf node whose value is not needed.
fn visit_leaf(context: EvalContext<'_>) -> std::result::Result<(), EvalResult> {
    context.enter_node().map(drop).map_err(EvalResult::Error)
}

/// Returns true unless evaluating `expr` certainly never reads the variable
/// `name` from the enclosing scope.
///
/// Scoping is modeled only for comprehensions, whose nested macro expansions
/// reuse one accumulator name. Any other binding of `name` counts as a read.
fn may_read_variable(expr: &Expr, name: &str) -> bool {
    match &expr.kind {
        ExprKind::Ident(ident) => ident == name,
        ExprKind::Comprehension {
            iter_var,
            iter_var2,
            iter_range,
            accu_var,
            accu_init,
            loop_condition,
            loop_step,
            result,
        } => {
            let accu_shadows = accu_var == name;
            let loop_shadows =
                accu_shadows || iter_var == name || iter_var2.as_deref() == Some(name);
            may_read_variable(iter_range, name)
                || may_read_variable(accu_init, name)
                || (!loop_shadows
                    && (may_read_variable(loop_condition, name)
                        || may_read_variable(loop_step, name)))
                || (!accu_shadows && may_read_variable(result, name))
        }
        _ => {
            let mut found = false;
            visit_children(expr, &mut |child| {
                found = found || may_read_variable(child, name);
            });
            found
        }
    }
}

fn canonical_quantifier_macro<'a>(
    parts: &ComprehensionEval<'a>,
) -> Option<CanonicalQuantifier<'a>> {
    if !is_accu_ident(parts.result, parts.accu_var) {
        return canonical_exists_one_macro(parts);
    }

    match (
        &parts.accu_init.kind,
        &parts.loop_condition.kind,
        &parts.loop_step.kind,
    ) {
        (
            ExprKind::Literal(Value::Bool(false)),
            ExprKind::Unary {
                op: UnaryOp::Not,
                expr,
            },
            ExprKind::Binary {
                op: BinaryOp::Or,
                left,
                right,
            },
        ) if is_accu_ident(expr, parts.accu_var) && is_accu_ident(left, parts.accu_var) => {
            Some(CanonicalQuantifier {
                kind: QuantifierKind::Exists,
                predicate: right.as_ref(),
            })
        }
        (
            ExprKind::Literal(Value::Bool(true)),
            _,
            ExprKind::Binary {
                op: BinaryOp::And,
                left,
                right,
            },
        ) if is_accu_ident(parts.loop_condition, parts.accu_var)
            && is_accu_ident(left, parts.accu_var) =>
        {
            Some(CanonicalQuantifier {
                kind: QuantifierKind::All,
                predicate: right.as_ref(),
            })
        }
        _ => None,
    }
}

fn canonical_exists_one_macro<'a>(
    parts: &ComprehensionEval<'a>,
) -> Option<CanonicalQuantifier<'a>> {
    let (
        ExprKind::Literal(Value::Int(0)),
        ExprKind::Literal(Value::Bool(true)),
        ExprKind::Conditional {
            condition,
            then_expr,
            else_expr,
        },
        ExprKind::Binary {
            op: BinaryOp::Eq,
            left,
            right,
        },
    ) = (
        &parts.accu_init.kind,
        &parts.loop_condition.kind,
        &parts.loop_step.kind,
        &parts.result.kind,
    )
    else {
        return None;
    };

    if is_accu_increment(then_expr, parts.accu_var)
        && is_accu_ident(else_expr, parts.accu_var)
        && is_accu_ident(left, parts.accu_var)
        && matches!(right.as_ref().kind, ExprKind::Literal(Value::Int(1)))
    {
        Some(CanonicalQuantifier {
            kind: QuantifierKind::ExistsOne,
            predicate: condition.as_ref(),
        })
    } else {
        None
    }
}

fn is_accu_increment(expr: &Expr, accu_var: &str) -> bool {
    matches!(
        &expr.kind,
        ExprKind::Binary {
            op: BinaryOp::Add,
            left,
            right,
        } if is_accu_ident(left, accu_var)
            && matches!(right.as_ref().kind, ExprKind::Literal(Value::Int(1)))
    )
}

fn is_accu_ident(expr: &Expr, accu_var: &str) -> bool {
    matches!(&expr.kind, ExprKind::Ident(name) if name == accu_var)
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

/// Yields the variable bindings for each iteration over `target`.
///
/// Bindings are produced on demand, so iterating a large aggregate needs no
/// storage proportional to its size.
fn iteration_bindings<'a>(
    target: &'a Value,
    key_var: Option<&'a str>,
    value_var: &'a str,
) -> Result<Box<dyn Iterator<Item = MacroBindings> + 'a>> {
    match target {
        Value::List(values) => Ok(Box::new(values.iter().enumerate().map(
            move |(index, value)| {
                let mut bindings = Vec::with_capacity(if key_var.is_some() { 2 } else { 1 });
                if let Some(key_var) = key_var {
                    // A list index always fits: allocations are capped at
                    // `isize::MAX` bytes.
                    bindings.push((key_var.to_owned(), Value::Int(index as i64)));
                }
                bindings.push((value_var.to_owned(), value.clone()));
                bindings
            },
        ))),
        Value::Map(entries) => Ok(Box::new(entries.iter().map(move |(key, value)| {
            if let Some(key_var) = key_var {
                vec![
                    (key_var.to_owned(), key.clone()),
                    (value_var.to_owned(), value.clone()),
                ]
            } else {
                vec![(value_var.to_owned(), key.clone())]
            }
        }))),
        other => Err(no_overload(format!(
            "comprehension receiver must be a list or map, got {:?}",
            brief(other)
        ))),
    }
}

/// Yields, for each iteration over `target`, the binding of `var` together with
/// the element it is bound to.
fn single_var_iteration_items<'a>(
    target: &'a Value,
    var: &'a str,
) -> Result<impl Iterator<Item = MacroIterationItem> + 'a> {
    Ok(iteration_bindings(target, None, var)?.map(|bindings| {
        let element = bindings[0].1.clone();
        (bindings, element)
    }))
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
    // The list is paired with its keys and reordered before the result is built.
    if let Err(error) = context
        .memory()
        .charge_slots(values.len().saturating_mul(4))
    {
        return EvalResult::Error(error);
    }
    let mut keys = Vec::with_capacity(values.len());
    for value in values.iter() {
        match eval_outcome_with_bindings(key_expr, context, &[(var.to_owned(), value.clone())]) {
            EvalResult::Value(key) => keys.push(key),
            EvalResult::Error(error) => return EvalResult::Error(error),
            EvalResult::Unknown(unknown) => return EvalResult::Unknown(unknown),
        }
    }
    sort_list_by_associated_keys(values.to_vec(), keys)
        .map_or_else(EvalResult::Error, EvalResult::Value)
}

fn validate_sort_by_args(args: &[Expr]) -> Result<&str> {
    match args {
        [first, _] => match &first.kind {
            ExprKind::Ident(var) => Ok(var),
            _ => Err(no_overload(
                "sortBy variable name must be a simple identifier",
            )),
        },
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

/// Returns `true` when `name` dispatches to a built-in receiver method rather
/// than a host function.
///
/// This mirrors the receiver dispatch order in [`eval_receiver_call_outcome`]
/// (optional, comprehension, `sortBy`, then the type-specific builtins of
/// [`eval_receiver_call`]): builtins are matched before host functions, so a
/// name covered here is always costed from the builtin weight table, and any
/// other (host) receiver is costed against its resolved overload. Keeping this
/// in lockstep with the dispatch is what makes per-call weighting a single
/// resolved-target concept for receiver calls.
fn is_builtin_receiver(name: &str) -> bool {
    is_supported_optional_receiver(name)
        || is_supported_comprehension_receiver(name)
        || name == "sortBy"
        || is_supported_receiver(name)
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
                return match eval_list_receiver_method(&target, name, &args, context.memory()) {
                    Ok(value) => EvalResult::Value(value),
                    Err(error) => EvalResult::Error(error),
                };
            }
            other if !is_supported_string_receiver(name) => {
                return EvalResult::Error(no_overload(format!(
                    "{name} receiver must be a list, got {other:?}",
                    other = brief(&other)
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
        match eval_string_receiver_method(&target, name, &args, context.memory()) {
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
                "{name} receiver must be a timestamp or duration, got {other:?}",
                other = brief(&other)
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
    // Defensive: the call site gates on host_functions.contains_key(name), so
    // .get() should always succeed.  Return a graceful error rather than panic
    // in case the invariant is violated by future refactoring.
    let Some(decl) = context.host_functions.get(name) else {
        return EvalResult::Error(ErrorSet::eval(format!(
            "unbound host receiver function: {name}"
        )));
    };
    match eval_receiver_args(args, context) {
        Ok(ReceiverArgs::Values(args)) => {
            let mut values = Vec::with_capacity(args.len() + 1);
            values.push(target);
            values.extend(args);
            dispatch_host_function(name, decl, &values, true, context)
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

pub(in crate::eval) fn validate_receiver_args(name: &str, args: &[Value]) -> Result<()> {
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
        Err(no_overload(format!(
            "unbound receiver method in validation: {name}"
        )))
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
                "join separator must be a string, got {other:?}",
                other = brief(&other)
            ))),
            _ => Err(no_overload("join expects zero or one argument")),
        },
        "slice" => match args {
            [Value::Int(_), Value::Int(_)] => Ok(()),
            [first, _] if !matches!(first, Value::Int(_)) => Err(no_overload(format!(
                "slice start argument must be an int, got {first:?}",
                first = brief(&first)
            ))),
            [_, second] => Err(no_overload(format!(
                "slice end argument must be an int, got {second:?}",
                second = brief(&second)
            ))),
            _ => Err(no_overload("slice expects exactly two arguments")),
        },
        "flatten" => match args {
            [] | [Value::Int(_)] => Ok(()),
            [other] => Err(no_overload(format!(
                "flatten depth argument must be an int, got {other:?}",
                other = brief(&other)
            ))),
            _ => Err(no_overload("flatten expects zero or one argument")),
        },
        _ => Err(no_overload(format!(
            "unbound list receiver method in validation: {name}"
        ))),
    }
}

pub(in crate::eval) fn validate_string_receiver_args(name: &str, args: &[Value]) -> Result<()> {
    match name {
        "startsWith" | "endsWith" | "contains" | "matches" => match args {
            [Value::String(_)] => Ok(()),
            [other] => Err(no_overload(format!(
                "{name} argument must be a string, got {other:?}",
                other = brief(&other)
            ))),
            _ => Err(no_overload(format!("{name} expects exactly one argument"))),
        },
        "charAt" => match args {
            [Value::Int(_)] => Ok(()),
            [other] => Err(no_overload(format!(
                "{name} argument must be an int, got {other:?}",
                other = brief(&other)
            ))),
            _ => Err(no_overload(format!("{name} expects exactly one argument"))),
        },
        "indexOf" | "lastIndexOf" => match args {
            [Value::String(_)] | [Value::String(_), Value::Int(_)] => Ok(()),
            [other] | [Value::String(_), other] => Err(no_overload(format!(
                "{name} argument must be a string and optional int, got {other:?}",
                other = brief(&other)
            ))),
            [first, _] => Err(no_overload(format!(
                "{name} first argument must be a string, got {first:?}",
                first = brief(&first)
            ))),
            _ => Err(no_overload(format!("{name} expects one or two arguments"))),
        },
        "substring" => match args {
            [Value::Int(_)] | [Value::Int(_), Value::Int(_)] => Ok(()),
            [other] | [Value::Int(_), other] => Err(no_overload(format!(
                "{name} argument must be an int, got {other:?}",
                other = brief(&other)
            ))),
            [first, _] => Err(no_overload(format!(
                "{name} argument must be an int, got {first:?}",
                first = brief(&first)
            ))),
            _ => Err(no_overload(format!("{name} expects one or two arguments"))),
        },
        "replace" => match args {
            [Value::String(_), Value::String(_)]
            | [Value::String(_), Value::String(_), Value::Int(_)] => Ok(()),
            [first, ..] if !matches!(first, Value::String(_)) => Err(no_overload(format!(
                "{name} first argument must be a string, got {first:?}",
                first = brief(&first)
            ))),
            [_, second, ..] if !matches!(second, Value::String(_)) => Err(no_overload(format!(
                "{name} second argument must be a string, got {second:?}",
                second = brief(&second)
            ))),
            [_, _, third] => Err(no_overload(format!(
                "{name} third argument must be an int, got {third:?}",
                third = brief(&third)
            ))),
            _ => Err(no_overload(format!(
                "{name} expects two or three arguments"
            ))),
        },
        "split" => match args {
            [Value::String(_)] | [Value::String(_), Value::Int(_)] => Ok(()),
            [other] | [Value::String(_), other] => Err(no_overload(format!(
                "{name} argument must be a string and optional int, got {other:?}",
                other = brief(&other)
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
                "{name} argument must be a list, got {other:?}",
                other = brief(&other)
            ))),
            _ => Err(no_overload(format!("{name} expects exactly one argument"))),
        },
        _ => Err(no_overload(format!(
            "unbound string receiver method in validation: {name}"
        ))),
    }
}

fn eval_string_receiver_method(
    target: &str,
    name: &str,
    args: &[Value],
    memory: &MemoryMeter,
) -> Result<Value> {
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
        "lowerAscii" => {
            memory.charge_buffer(target.len())?;
            Ok(Value::String(target.to_ascii_lowercase().into()))
        }
        "upperAscii" => {
            memory.charge_buffer(target.len())?;
            Ok(Value::String(target.to_ascii_uppercase().into()))
        }
        "replace" => eval_string_replace(target, args, memory),
        "split" => eval_string_split(target, args, memory),
        "substring" => {
            let start = expect_int_arg(&args[0]);
            let end = args.get(1).map(expect_int_arg);
            eval_string_substring(target, start, end, memory)
        }
        "trim" => {
            let trimmed = target.trim_matches(is_cel_trim_whitespace);
            memory.charge_buffer(trimmed.len())?;
            Ok(Value::String(trimmed.into()))
        }
        "reverse" => {
            memory.charge_buffer(target.len())?;
            Ok(Value::String(
                target.chars().rev().collect::<String>().into(),
            ))
        }
        "format" => {
            // Safety: validate_string_receiver_args checks args[0] is Value::List
            // before returning Ok(()); this arm is only reached after that guard.
            let Value::List(values) = &args[0] else {
                unreachable!("format arguments are validated before evaluation")
            };
            eval_string_format(target, values, memory)
        }
        _ => Err(no_overload(format!(
            "unbound string receiver method in evaluation: {name}"
        ))),
    }
}

fn eval_list_receiver_method(
    target: &[Value],
    name: &str,
    args: &[Value],
    memory: &MemoryMeter,
) -> Result<Value> {
    validate_list_receiver_args(name, args)?;
    match name {
        "first" => Ok(eval_list_first(target)),
        "last" => Ok(eval_list_last(target)),
        "join" => eval_list_join(target, args, memory),
        "unwrapOpt" => unwrap_optional_list(target, memory),
        "slice" => eval_list_slice(
            target,
            expect_int_arg(&args[0]),
            expect_int_arg(&args[1]),
            memory,
        ),
        "flatten" => {
            let depth = args.first().map(expect_int_arg).unwrap_or(1);
            eval_list_flatten(target, depth, memory)
        }
        "reverse" => {
            memory.charge_values(target)?;
            Ok(Value::List(target.iter().rev().cloned().collect()))
        }
        "distinct" => {
            memory.charge_values(target)?;
            Ok(Value::List(distinct_list_values(target.to_vec()).into()))
        }
        "sort" => {
            // Sorting works on a copy of the list paired with its keys.
            memory.charge_slots(target.len().saturating_mul(4))?;
            sort_list_values(target.to_vec())
        }
        _ => Err(no_overload(format!(
            "unbound list receiver method in evaluation: {name}"
        ))),
    }
}

fn eval_string_format(template: &str, args: &[Value], memory: &MemoryMeter) -> Result<Value> {
    memory.charge_buffer(template.len())?;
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
            // Safety: .next() is called only when .peek() returned Some(ascii_digit),
            // and the iterator is not advanced between the two calls.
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
        let clause = format_cel_clause(verb, precision, value, memory)?;
        memory.charge(clause.len())?;
        output.push_str(&clause);
    }
    Ok(Value::String(output.into()))
}

fn format_cel_clause(
    verb: char,
    precision: Option<usize>,
    value: &Value,
    memory: &MemoryMeter,
) -> Result<String> {
    match verb {
        's' => format_cel_string_clause(value, memory),
        'd' => format_cel_decimal_clause(value),
        'b' => format_cel_binary_clause(value),
        'o' => format_cel_octal_clause(value),
        'x' => format_cel_hex_clause(value, false, memory),
        'X' => format_cel_hex_clause(value, true, memory),
        'f' => format_cel_fixed_clause(value, precision.unwrap_or(6)),
        'e' => format_cel_scientific_clause(value, precision.unwrap_or(6)),
        other => Err(ErrorSet::eval(format!(
            "could not parse formatting clause: unrecognized formatting clause \"{other}\""
        ))),
    }
}

fn format_cel_string_clause(value: &Value, memory: &MemoryMeter) -> Result<String> {
    match value {
        Value::Null => Ok("null".to_owned()),
        Value::Bool(value) => Ok(value.to_string()),
        Value::Int(value) => Ok(value.to_string()),
        Value::Uint(value) => Ok(value.to_string()),
        Value::Double(value) => Ok(format_cel_double_display(*value)),
        Value::String(value) => {
            memory.charge(value.len())?;
            Ok(value.to_string())
        }
        Value::Bytes(value) => {
            memory.charge(value.len())?;
            String::from_utf8(value.to_vec())
                .map_err(|error| ErrorSet::eval(format!("invalid UTF-8: {error}")))
        }
        Value::Timestamp { seconds, nanos } => format_timestamp(*seconds, *nanos),
        Value::Duration { seconds, nanos } => Ok(format_duration(*seconds, *nanos)),
        Value::Ip(value) => Ok(format_ip(*value)),
        Value::Cidr(value) => Ok(format_cidr(value)),
        Value::Type(value) => Ok(value.clone()),
        Value::List(values) => format_cel_list(values, memory),
        Value::Map(entries) => format_cel_map(entries.entries(), memory),
        Value::Enum { type_name, .. } => Err(invalid_string_format_type(type_name)),
        Value::Object { type_name, .. } => Err(invalid_string_format_type(type_name)),
        Value::Optional(None) => Ok("optional.none()".to_owned()),
        Value::Optional(Some(value)) => {
            let value = format_cel_string_clause(value, memory)?;
            memory.charge(value.len())?;
            Ok(format!("optional.of({value})"))
        }
    }
}

/// Bookkeeping charged for each element while formatting an aggregate.
const FORMAT_PART_BYTES: usize = 2 * std::mem::size_of::<String>();

fn format_cel_list(values: &[Value], memory: &MemoryMeter) -> Result<String> {
    let mut parts = Vec::new();
    for value in values {
        let part = format_cel_string_clause(value, memory)?;
        // Each part is held here and then copied into the joined text.
        memory.charge(part.len().saturating_add(FORMAT_PART_BYTES))?;
        parts.push(part);
    }
    Ok(format!("[{}]", parts.join(", ")))
}

fn format_cel_map(entries: &[(Value, Value)], memory: &MemoryMeter) -> Result<String> {
    let mut parts = Vec::new();
    for (key, value) in entries {
        let key = format_cel_string_clause(key, memory)?;
        let value = format_cel_string_clause(value, memory)?;
        // Each entry is copied into its own part and then into the joined text.
        let entry_len = key.len().saturating_add(value.len());
        memory.charge(
            entry_len
                .saturating_mul(2)
                .saturating_add(FORMAT_PART_BYTES),
        )?;
        parts.push(format!("{key}: {value}"));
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

fn format_cel_hex_clause(value: &Value, uppercase: bool, memory: &MemoryMeter) -> Result<String> {
    match value {
        Value::Int(value) if uppercase => Ok(format!("{value:X}")),
        Value::Int(value) => Ok(format!("{value:x}")),
        Value::Uint(value) if uppercase => Ok(format!("{value:X}")),
        Value::Uint(value) => Ok(format!("{value:x}")),
        Value::String(value) => {
            memory.charge(value.len().saturating_mul(2))?;
            Ok(format_hex_bytes(value.as_bytes(), uppercase))
        }
        Value::Bytes(value) => {
            memory.charge(value.len().saturating_mul(2))?;
            Ok(format_hex_bytes(value, uppercase))
        }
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
    // Safety: Rust's `{:.Ne}` formatter always emits an exponent that fits in
    // i32 (f64 exponents are bounded by ±308), so this parse never fails.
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
pub(in crate::eval) fn char_at_scalar_index(value: &str, char_index: usize) -> Option<&str> {
    let mut iter = value.char_indices();
    let (start, ch) = iter.nth(char_index)?;
    let end = start + ch.len_utf8();
    Some(&value[start..end])
}

/// Extracts the inner `&str` from a `Value::String`.
///
/// # Safety
/// Callers MUST call `validate_string_receiver_args` (or an equivalent
/// validation step that verifies the required `Value::String` / `Value::Int`
/// types) before indexing into `args` and passing those elements here.  The
/// helper will panic if that invariant is violated, which should not be
/// reachable through the normal dispatch path.
pub(in crate::eval) fn expect_string_arg(value: &Value) -> &str {
    match value {
        Value::String(value) => value,
        // Safety: validate_string_receiver_args / validate_list_receiver_args
        // checks the type of every argument before dispatch reaches here, so
        // this arm is structurally unreachable through the normal call path.
        _ => unreachable!("string receiver arguments are validated before evaluation"),
    }
}

/// Extracts the inner `i64` from a `Value::Int`.
///
/// See `expect_string_arg` for the validation contract.
pub(in crate::eval) fn expect_int_arg(value: &Value) -> i64 {
    match value {
        Value::Int(value) => *value,
        // Safety: see expect_string_arg.
        _ => unreachable!("int receiver arguments are validated before evaluation"),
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

/// Compile-size limits tried in turn for an uncached pattern.
///
/// A compiled regex does not report its own size, but the limit it compiled
/// under bounds it. Starting small lets the cache tell ordinary patterns, which
/// fit the first limit, from the few that are orders of magnitude larger.
const REGEX_SIZE_TIERS_BYTES: [usize; 3] = [256 << 10, 2 << 20, REGEX_SIZE_LIMIT_BYTES];

/// Longest pattern that is compiled at all.
///
/// Parsing needs memory proportional to the pattern before the compiled-size
/// limit applies. A literal of this length already exceeds that limit.
const MAX_REGEX_PATTERN_BYTES: usize = 256 << 10;

/// Total size of the process-wide regex cache (see [`compile_bounded_regex`]).
///
/// Untrusted CEL expressions can reference an unbounded number of distinct
/// patterns, so the cache must itself be bounded or it becomes a memory-growth
/// vector. When the cap is reached we evict the oldest entry (FIFO via
/// [`VecDeque`]) rather than pulling in an LRU dependency. The cap holds 255
/// ordinary patterns, comfortably above the distinct-pattern count of the
/// conformance corpus and ordinary workloads.
const REGEX_CACHE_CAPACITY_BYTES: usize = 64 << 20;

/// Process-wide cache of compiled regular expressions, keyed by pattern string.
///
/// Only *successful* compilations are cached. Compilation failures are cheap to
/// re-derive and caching them would let an attacker grow the cache with an
/// unbounded set of distinct invalid patterns, so they are intentionally not
/// stored.
struct RegexCache {
    entries: HashMap<String, Arc<Regex>>,
    /// Keys of `entries` in insertion order, each with the size it is accounted
    /// at, used to evict the oldest entries once the cache is full.
    order: VecDeque<(String, usize)>,
    /// Sum of the sizes in `order`.
    size: usize,
}

impl RegexCache {
    fn new() -> Self {
        Self {
            entries: HashMap::new(),
            order: VecDeque::new(),
            size: 0,
        }
    }

    fn get(&self, pattern: &str) -> Option<Arc<Regex>> {
        self.entries.get(pattern).cloned()
    }

    fn insert(&mut self, pattern: &str, regex: Arc<Regex>, compiled_size: usize) {
        // Another thread may have compiled and inserted the same pattern while
        // this caller was compiling outside the lock; treat that as a no-op so
        // the order queue stays consistent with `entries`.
        if self.entries.contains_key(pattern) {
            return;
        }
        // The pattern is stored twice: as the key and in the eviction queue.
        let size = compiled_size + 2 * pattern.len();
        while self.size + size > REGEX_CACHE_CAPACITY_BYTES {
            match self.order.pop_front() {
                Some((oldest, oldest_size)) => {
                    self.entries.remove(&oldest);
                    self.size -= oldest_size;
                }
                None => break,
            }
        }
        self.entries.insert(pattern.to_owned(), regex);
        self.order.push_back((pattern.to_owned(), size));
        self.size += size;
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
    let invalid =
        |error: &dyn fmt::Display| ErrorSet::eval(format!("invalid regex for {function}: {error}"));
    if pattern.len() > MAX_REGEX_PATTERN_BYTES {
        return Err(invalid(&format_args!(
            "pattern length {} exceeds limit {MAX_REGEX_PATTERN_BYTES}",
            pattern.len()
        )));
    }
    let mut tiers = REGEX_SIZE_TIERS_BYTES.into_iter().peekable();
    let (regex, compiled_size) = loop {
        let size_limit = tiers.next().unwrap_or(REGEX_SIZE_LIMIT_BYTES);
        match RegexBuilder::new(pattern)
            .size_limit(size_limit)
            .dfa_size_limit(size_limit)
            .build()
        {
            Ok(regex) => break (Arc::new(regex), size_limit),
            Err(regex::Error::CompiledTooBig(_)) if tiers.peek().is_some() => {}
            Err(error) => return Err(invalid(&error)),
        }
    };
    let mut cache = regex_cache()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(existing) = cache.get(pattern) {
        return Ok(existing);
    }
    cache.insert(pattern, Arc::clone(&regex), compiled_size);
    Ok(regex)
}

/// Crate-internal reuse surface for static (check-time) literal validation.
///
/// The post-check [`Validator`](crate::validate::Validator) framework reuses the
/// evaluator's already-tested timestamp, duration, and regex parsers to validate
/// constant literal arguments at check time, instead of reimplementing those
/// grammars. Each helper accepts the raw literal text and returns the parser's
/// error verbatim when the literal is malformed or out of range. That error
/// carries the evaluator's own kind (an `eval`-kind [`ErrorSet`](crate::ErrorSet),
/// since these are the evaluation-path parsers); the validators consume only its
/// message and re-emit it as a [`Check`](crate::CelErrorKind::Check) diagnostic,
/// so the kind here is irrelevant to callers that route through a validator.
pub(crate) mod literal_validation {
    use crate::{Result, Value};

    /// Validates a `timestamp("…")` string literal by running it through the
    /// evaluator's RFC 3339 timestamp parser. Returns the parser's error when
    /// the literal is malformed or outside the supported range.
    pub(crate) fn validate_timestamp_string_literal(value: &str) -> Result<()> {
        super::time::eval_timestamp_conversion(Value::String(value.into())).map(|_| ())
    }

    /// Validates a `timestamp(<int>)` integer-seconds literal by running it
    /// through the evaluator's timestamp constructor, which enforces the
    /// supported epoch-seconds range.
    pub(crate) fn validate_timestamp_int_literal(seconds: i64) -> Result<()> {
        super::time::eval_timestamp_conversion(Value::Int(seconds)).map(|_| ())
    }

    /// Validates a `duration("…")` string literal by running it through the
    /// evaluator's duration parser. Returns the parser's error when the literal
    /// is malformed or outside the supported range.
    pub(crate) fn validate_duration_string_literal(value: &str) -> Result<()> {
        super::time::eval_duration_conversion(Value::String(value.into())).map(|_| ())
    }

    /// Validates a `matches` regex pattern literal by compiling it through the
    /// evaluator's bounded-regex compiler. Returns the compiler's error when the
    /// pattern is not a valid RE2-subset regular expression.
    pub(crate) fn validate_regex_pattern_literal(pattern: &str) -> Result<()> {
        super::compile_bounded_regex("matches()", pattern).map(|_| ())
    }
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

/// Evaluates the global `matches(string, string) -> bool` overload
/// (`matches_string_string`), the free-function counterpart of the
/// `<string>.matches(string)` receiver method. Both share
/// [`eval_regex_match`], so a malformed pattern yields the same error.
fn eval_matches_global_call(args: &[Expr], context: EvalContext<'_>) -> EvalResult {
    let values = match eval_function_args(args, context) {
        Ok(FunctionArgs::Values(values)) => values,
        Ok(FunctionArgs::Unknown(unknown)) => return EvalResult::Unknown(unknown),
        Err(error) => return EvalResult::Error(error),
    };
    match values.as_slice() {
        [Value::String(target), Value::String(pattern)] => eval_regex_match(target, pattern),
        [left, right] => EvalResult::Error(no_overload(format!(
            "matches expects string arguments, got {left:?} and {right:?}",
            left = brief(&left),
            right = brief(&right)
        ))),
        _ => EvalResult::Error(ErrorSet::eval(
            "matches expects exactly two arguments".to_owned(),
        )),
    }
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
                _ => {
                    return EvalResult::Error(ErrorSet::eval(format!(
                        "unbound sets function: {name}"
                    )))
                }
            };
            EvalResult::Value(Value::Bool(result))
        }
        [left, right] => EvalResult::Error(no_overload(format!(
            "{name} expects list arguments, got {left:?} and {right:?}",
            left = brief(&left),
            right = brief(&right)
        ))),
        _ => EvalResult::Error(ErrorSet::eval(format!(
            "{name} expects exactly two arguments"
        ))),
    }
}

fn eval_regex_call(name: &str, args: &[Expr], context: EvalContext<'_>) -> EvalResult {
    let values = match eval_function_args(args, context) {
        Ok(FunctionArgs::Values(values)) => values,
        Ok(FunctionArgs::Unknown(unknown)) => return EvalResult::Unknown(unknown),
        Err(error) => return EvalResult::Error(error),
    };
    let result = match (name, values.as_slice()) {
        ("regex.extract", [Value::String(target), Value::String(pattern)]) => {
            eval_regex_extract(target, pattern, context.memory())
        }
        ("regex.extractAll", [Value::String(target), Value::String(pattern)]) => {
            eval_regex_extract_all(target, pattern, context.memory())
        }
        (
            "regex.replace",
            [Value::String(target), Value::String(pattern), Value::String(replacement)],
        ) => eval_regex_replace(target, pattern, replacement, -1, context.memory()),
        (
            "regex.replace",
            [
                Value::String(target),
                Value::String(pattern),
                Value::String(replacement),
                Value::Int(count),
            ],
        ) => eval_regex_replace(target, pattern, replacement, *count, context.memory()),
        ("regex.extract" | "regex.extractAll", values) => Err(no_overload(format!(
            "{name} expects string target and pattern arguments, got {values:?}", values = brief(&values)))),
        ("regex.replace", values) => Err(no_overload(format!(
            "{name} expects string target, pattern, replacement, and optional int count arguments, got {values:?}", values = brief(&values)))),
        _ => Err(ErrorSet::eval(format!("{name} is not a supported regex helper"))),
    };
    match result {
        Ok(value) => EvalResult::Value(value),
        Err(error) => EvalResult::Error(error),
    }
}

fn eval_regex_extract(target: &str, pattern: &str, memory: &MemoryMeter) -> Result<Value> {
    let regex = compile_regex_extension_pattern("regex.extract", pattern)?;
    let group_count = regex.captures_len().saturating_sub(1);
    if group_count > 1 {
        return Err(ErrorSet::eval(format!(
            "regular expression has more than one capturing group: {pattern:?}",
            pattern = brief(&pattern)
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
        Some(value) if !value.is_empty() => {
            memory.charge_buffer(value.len())?;
            Ok(optional_some(Value::String(value.to_owned().into())))
        }
        _ => Ok(optional_none()),
    }
}

fn eval_regex_extract_all(target: &str, pattern: &str, memory: &MemoryMeter) -> Result<Value> {
    let regex = compile_regex_extension_pattern("regex.extractAll", pattern)?;
    let group_count = regex.captures_len().saturating_sub(1);
    if group_count > 1 {
        return Err(ErrorSet::eval(format!(
            "regular expression has more than one capturing group: {pattern:?}",
            pattern = brief(&pattern)
        )));
    }

    let group_index = usize::from(group_count == 1);
    let mut values = Vec::new();
    for capture in regex
        .captures_iter(target)
        .filter_map(|captures| captures.get(group_index))
    {
        let value = capture.as_str();
        if !value.is_empty() {
            memory.charge_buffer(value.len())?;
            memory.charge_slots(1)?;
            values.push(Value::String(value.into()));
        }
    }
    Ok(Value::List(values.into()))
}

fn eval_regex_replace(
    target: &str,
    pattern: &str,
    replacement: &str,
    count: i64,
    memory: &MemoryMeter,
) -> Result<Value> {
    if count == 0 {
        return Ok(Value::String(target.to_owned().into()));
    }
    let regex = compile_regex_extension_pattern("regex.replace", pattern)?;
    let group_count = regex.captures_len().saturating_sub(1);
    let limit = usize::try_from(count).ok();
    let mut replacements = 0usize;
    let mut last_index = 0usize;
    // Text outside the matches is copied through at most once.
    memory.charge_buffer(target.len())?;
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
        let expanded = expand_regex_replacement(&captures, replacement, group_count, memory)?;
        memory.charge(expanded.len())?;
        output.push_str(&expanded);
        last_index = full_match.end();
        replacements += 1;
    }

    output.push_str(&target[last_index..]);
    Ok(Value::String(output.into()))
}

fn compile_regex_extension_pattern(function: &str, pattern: &str) -> Result<Arc<Regex>> {
    compile_bounded_regex(function, pattern)
}

fn expand_regex_replacement(
    captures: &regex::Captures<'_>,
    replacement: &str,
    group_count: usize,
    memory: &MemoryMeter,
) -> Result<String> {
    memory.charge(replacement.len())?;
    let mut output = String::new();
    let mut chars = replacement.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            output.push(ch);
            continue;
        }
        let Some(next) = chars.next() else {
            return Err(ErrorSet::eval(format!(
                "invalid replacement string: {replacement:?} \\ not allowed at end",
                replacement = brief(&replacement)
            )));
        };
        if next == '\\' {
            output.push('\\');
            continue;
        }
        let Some(group_number) = next.to_digit(10).map(|value| value as usize) else {
            return Err(ErrorSet::eval(format!(
                "invalid replacement string: {replacement:?} \\ must be followed by a digit or \\",
                replacement = brief(&replacement)
            )));
        };
        if group_number > group_count {
            return Err(ErrorSet::eval(format!(
                "replacement string references group {group_number} but regex has only {group_count} group(s)"
            )));
        }
        if let Some(capture) = captures.get(group_number) {
            // Counted twice because the buffer grows by doubling.
            memory.charge(capture.len().saturating_mul(2))?;
            output.push_str(capture.as_str());
        }
    }
    Ok(output)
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
            "{name} requires homogeneous int or uint arguments, got {left:?} and {right:?}",
            left = brief(&left),
            right = brief(&right)
        ))),
    }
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
            "{name} offset must be an int, got {right:?}",
            right = brief(&right)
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
            "{name} receiver must be int or uint, got {other:?}",
            other = brief(&other)
        ))),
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

pub(in crate::eval) fn no_overload(message: impl Into<String>) -> ErrorSet {
    ErrorSet::eval(format!(
        "no_such_overload: no_matching_overload: no such overload: no matching overload: {}",
        message.into()
    ))
}

/// Returns true when every [`Value`] in `items` is itself scalar, recursively.
///
/// Used by [`is_scalar_value`] to decide whether a `List` or `Map` aggregate
/// can be safely collapsed into an `ExprKind::Literal` by the prune pass.
fn all_scalar(items: impl IntoIterator<Item = impl std::borrow::Borrow<Value>>) -> bool {
    items.into_iter().all(|v| is_scalar_value(v.borrow()))
}

/// Returns true for [`Value`] variants that are safe to fold directly into an
/// [`ExprKind::Literal`] node without losing unknown information.
///
/// Primitives are always scalar. A `List` is scalar when all its elements are
/// scalar (recursively), and a `Map` is scalar when all its keys and values are
/// scalar. This allows the prune pass to collapse fully-known aggregates just
/// as it does for primitive values, so that a list like `[1+1, 2+2]` becomes
/// `Literal(List([Int(2), Int(4)]))` in one pass rather than remaining as a
/// `List([Literal(Int(2)), Literal(Int(4))])` structure.
pub(crate) fn is_scalar_value(value: &Value) -> bool {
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
/// scalar sub-expressions and collecting each node's [`EvalResult`] in `trace`,
/// keyed by [`NodeId`].
///
/// This is the tracing entry point for [`crate::Program::eval_residual`].  The folding
/// algorithm is identical to the plain prune pass:
///
/// - Scalar-valued nodes are replaced by `ExprKind::Literal(v)`.
/// - Aggregate-valued and unknown nodes are recursed into via [`prune_node_traced`].
/// - Error nodes are preserved unchanged.
///
/// Entries in `trace` are added in pre-order (outer node first, then children).
/// Each entry's key is `expr.id` — the node's id as it exists in the input
/// AST.  Collisions occur only when the input AST already contains duplicate
/// ids; the prune pass itself preserves `expr.id` for rebuilt/folded nodes and
/// does not introduce new `NodeId::SYNTHETIC` keys.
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
    // The key is expr.id directly — the node's id as it exists in the input
    // AST.  Collisions arise only when the input AST already contains duplicate
    // NodeIds (e.g. every node was constructed with NodeId::SYNTHETIC).
    trace.push(expr.id, outcome.clone());

    match outcome {
        // A folded scalar replaces this node, inheriting its id and span so the
        // residual still maps back to the original source location.
        EvalResult::Value(value) if is_scalar_value(&value) => {
            Expr::new(expr.id, expr.span, ExprKind::Literal(value))
        }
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
    // Rebuilds preserve the original node's id and span so the residual still
    // maps back to source. And/Or short-circuits produce a new Literal node
    // that inherits the enclosing binary op's id and span (there is no subtree
    // to return; only a scalar result). Resolved conditionals are different:
    // the surviving then/else branch is returned as-is, keeping its own id and
    // span, which point to the exact source text of that branch — the most
    // accurate provenance available.
    let rebuild = |kind: ExprKind| Expr::new(expr.id, expr.span, kind);
    let fold_bool =
        |value: bool| Expr::new(expr.id, expr.span, ExprKind::Literal(Value::Bool(value)));

    match &expr.kind {
        ExprKind::Literal(_) | ExprKind::Ident(_) | ExprKind::AbsoluteIdent(_) => expr.clone(),

        ExprKind::List(elems) => rebuild(ExprKind::List(
            elems
                .iter()
                .map(|e| prune_expr_traced(e, activation, deps, trace))
                .collect(),
        )),

        ExprKind::OptionalListElement(inner) => rebuild(ExprKind::OptionalListElement(Box::new(
            prune_expr_traced(inner, activation, deps, trace),
        ))),

        ExprKind::Map(entries) => rebuild(ExprKind::Map(
            entries
                .iter()
                .map(|(k, v)| {
                    (
                        prune_expr_traced(k, activation, deps, trace),
                        prune_expr_traced(v, activation, deps, trace),
                    )
                })
                .collect(),
        )),

        ExprKind::OptionalMapEntryKey(inner) => rebuild(ExprKind::OptionalMapEntryKey(Box::new(
            prune_expr_traced(inner, activation, deps, trace),
        ))),

        ExprKind::Message { type_name, fields } => rebuild(ExprKind::Message {
            type_name: type_name.clone(),
            fields: fields
                .iter()
                .map(|(name, e)| (name.clone(), prune_expr_traced(e, activation, deps, trace)))
                .collect(),
        }),

        ExprKind::OptionalMessageField(inner) => rebuild(ExprKind::OptionalMessageField(Box::new(
            prune_expr_traced(inner, activation, deps, trace),
        ))),

        ExprKind::Unary { op, expr: operand } => rebuild(ExprKind::Unary {
            op: *op,
            expr: Box::new(prune_expr_traced(operand, activation, deps, trace)),
        }),

        ExprKind::Binary { op, left, right } => match op {
            BinaryOp::And => {
                let pruned_left = prune_expr_traced(left, activation, deps, trace);
                let pruned_right = prune_expr_traced(right, activation, deps, trace);
                if matches!(&pruned_left.kind, ExprKind::Literal(Value::Bool(false)))
                    || matches!(&pruned_right.kind, ExprKind::Literal(Value::Bool(false)))
                {
                    fold_bool(false)
                } else {
                    rebuild(ExprKind::Binary {
                        op: *op,
                        left: Box::new(pruned_left),
                        right: Box::new(pruned_right),
                    })
                }
            }
            BinaryOp::Or => {
                let pruned_left = prune_expr_traced(left, activation, deps, trace);
                let pruned_right = prune_expr_traced(right, activation, deps, trace);
                if matches!(&pruned_left.kind, ExprKind::Literal(Value::Bool(true)))
                    || matches!(&pruned_right.kind, ExprKind::Literal(Value::Bool(true)))
                {
                    fold_bool(true)
                } else {
                    rebuild(ExprKind::Binary {
                        op: *op,
                        left: Box::new(pruned_left),
                        right: Box::new(pruned_right),
                    })
                }
            }
            _ => rebuild(ExprKind::Binary {
                op: *op,
                left: Box::new(prune_expr_traced(left, activation, deps, trace)),
                right: Box::new(prune_expr_traced(right, activation, deps, trace)),
            }),
        },

        ExprKind::Conditional {
            condition,
            then_expr,
            else_expr,
        } => {
            let pruned_cond = prune_expr_traced(condition, activation, deps, trace);
            if let ExprKind::Literal(Value::Bool(b)) = &pruned_cond.kind {
                if *b {
                    prune_expr_traced(then_expr, activation, deps, trace)
                } else {
                    prune_expr_traced(else_expr, activation, deps, trace)
                }
            } else {
                rebuild(ExprKind::Conditional {
                    condition: Box::new(pruned_cond),
                    then_expr: Box::new(prune_expr_traced(then_expr, activation, deps, trace)),
                    else_expr: Box::new(prune_expr_traced(else_expr, activation, deps, trace)),
                })
            }
        }

        ExprKind::Index { target, index } => rebuild(ExprKind::Index {
            target: Box::new(prune_expr_traced(target, activation, deps, trace)),
            index: Box::new(prune_expr_traced(index, activation, deps, trace)),
        }),

        ExprKind::OptionalIndexSelector(inner) => rebuild(ExprKind::OptionalIndexSelector(
            Box::new(prune_expr_traced(inner, activation, deps, trace)),
        )),

        ExprKind::Select { target, field } => rebuild(ExprKind::Select {
            target: Box::new(prune_expr_traced(target, activation, deps, trace)),
            field: field.clone(),
        }),

        ExprKind::OptionalSelect { target, field } => rebuild(ExprKind::OptionalSelect {
            target: Box::new(prune_expr_traced(target, activation, deps, trace)),
            field: field.clone(),
        }),

        ExprKind::Call { name, args } => rebuild(ExprKind::Call {
            name: name.clone(),
            args: args
                .iter()
                .map(|a| prune_expr_traced(a, activation, deps, trace))
                .collect(),
        }),

        ExprKind::ReceiverCall { target, name, args } => rebuild(ExprKind::ReceiverCall {
            target: Box::new(prune_expr_traced(target, activation, deps, trace)),
            name: name.clone(),
            args: args
                .iter()
                .map(|a| prune_expr_traced(a, activation, deps, trace))
                .collect(),
        }),

        ExprKind::Comprehension {
            iter_var,
            iter_var2,
            iter_range,
            accu_var,
            accu_init,
            loop_condition,
            loop_step,
            result,
        } => rebuild(ExprKind::Comprehension {
            iter_var: iter_var.clone(),
            iter_var2: iter_var2.clone(),
            iter_range: Box::new(prune_expr_traced(iter_range, activation, deps, trace)),
            accu_var: accu_var.clone(),
            accu_init: Box::new(prune_expr_traced(accu_init, activation, deps, trace)),
            loop_condition: Box::new(prune_expr_traced(loop_condition, activation, deps, trace)),
            loop_step: Box::new(prune_expr_traced(loop_step, activation, deps, trace)),
            result: Box::new(prune_expr_traced(result, activation, deps, trace)),
        }),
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
