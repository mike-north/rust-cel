//! Function declarations and the standard builtin overload registry.
//!
//! Defines the checker-visible [`FunctionDecl`]/[`FunctionOverload`] types, the
//! runtime [`HostFunction`]/[`HostFunctionDecl`]/[`HostFunctionOverload`]
//! host-function declarations, and the canonical standard-builtin overload
//! registry consumed by the checker and conformance service.

use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

use crate::{infer_value_type, match_declared_type, EvalResult, Type, Value};

/// Function declaration visible to the CEL checker.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct FunctionDecl {
    overloads: Vec<FunctionOverload>,
}

impl FunctionDecl {
    /// Builds a declaration from the overloads associated with one CEL
    /// function name.
    pub fn new(overloads: Vec<FunctionOverload>) -> Self {
        Self { overloads }
    }

    /// Returns the overload signatures in declaration order.
    pub fn overloads(&self) -> &[FunctionOverload] {
        &self.overloads
    }

    /// Returns overload ids whose parameter declarations accept the supplied
    /// argument types under CEL's gradual type and type-parameter rules.
    pub fn matching_overload_ids(&self, actual_types: &[Type]) -> Vec<&str> {
        self.matching_overload_ids_for_call(actual_types, false)
    }

    /// Returns overload ids for either a free function call or receiver-style
    /// instance call whose actual argument types match the declaration.
    ///
    /// For instance calls, `actual_types` must include the target receiver type
    /// as the first parameter, matching checked.proto's overload convention.
    pub fn matching_overload_ids_for_call(
        &self,
        actual_types: &[Type],
        receiver: bool,
    ) -> Vec<&str> {
        self.overloads
            .iter()
            .filter(|overload| overload.is_instance_function() == receiver)
            .filter(|overload| overload.params().len() == actual_types.len())
            .filter(|overload| {
                let mut substitutions = BTreeMap::new();
                overload
                    .params()
                    .iter()
                    .zip(actual_types)
                    .all(|(expected, actual)| {
                        match_declared_type(expected, actual, &mut substitutions)
                    })
            })
            .filter_map(FunctionOverload::overload_id)
            .collect()
    }
}

static STANDARD_BUILTIN_FUNCTION_OVERLOADS: OnceLock<BTreeMap<String, FunctionDecl>> =
    OnceLock::new();

/// Returns the typed overload registry for the standard CEL builtins that have
/// been migrated off ad-hoc overload-id tables.
///
/// Entries are keyed by canonical CEL function name (for example `_&&_`) and
/// carry the canonical overload ids that appear in checked expression reference
/// maps. The checker and conformance service resolve these names through
/// [`FunctionDecl::matching_overload_ids_for_call`] so checker metadata and
/// runtime dispatch share one source of truth.
pub fn standard_builtin_function_overloads() -> &'static BTreeMap<String, FunctionDecl> {
    STANDARD_BUILTIN_FUNCTION_OVERLOADS.get_or_init(build_standard_builtin_function_overloads)
}

fn build_standard_builtin_function_overloads() -> BTreeMap<String, FunctionDecl> {
    let mut registry = BTreeMap::new();
    registry.insert(
        "_&&_".to_owned(),
        FunctionDecl::new(vec![FunctionOverload::new(
            vec![Type::Bool, Type::Bool],
            Type::Bool,
        )
        .with_overload_id("logical_and")]),
    );
    registry.insert(
        "_||_".to_owned(),
        FunctionDecl::new(vec![FunctionOverload::new(
            vec![Type::Bool, Type::Bool],
            Type::Bool,
        )
        .with_overload_id("logical_or")]),
    );
    registry.insert(
        "!_".to_owned(),
        FunctionDecl::new(vec![
            FunctionOverload::new(vec![Type::Bool], Type::Bool).with_overload_id("logical_not")
        ]),
    );

    // Scalar arithmetic operators. The list-concatenation overload uses `dyn`
    // element types, which `match_declared_type` treats as a wildcard that
    // recurses into the list element, reproducing the prior `[List(_), List(_)]`
    // behavior. Timestamp/duration arithmetic overloads use `WellKnown` forms;
    // `match_declared_type` treats `WellKnown("timestamp")` and
    // `Message("google.protobuf.Timestamp")` as equivalent (likewise duration),
    // so they match regardless of which proto-encoding the checker produced.
    let overload = |params: Vec<Type>, result: Type, id: &str| {
        FunctionOverload::new(params, result).with_overload_id(id)
    };
    let ts = || Type::WellKnown("timestamp".to_owned());
    let dur = || Type::WellKnown("duration".to_owned());
    registry.insert(
        "_+_".to_owned(),
        FunctionDecl::new(vec![
            overload(vec![Type::Int, Type::Int], Type::Int, "add_int64"),
            overload(vec![Type::Uint, Type::Uint], Type::Uint, "add_uint64"),
            overload(vec![Type::Double, Type::Double], Type::Double, "add_double"),
            overload(vec![Type::String, Type::String], Type::String, "add_string"),
            overload(vec![Type::Bytes, Type::Bytes], Type::Bytes, "add_bytes"),
            overload(
                vec![
                    Type::List(Box::new(Type::Dyn)),
                    Type::List(Box::new(Type::Dyn)),
                ],
                Type::List(Box::new(Type::Dyn)),
                "add_list",
            ),
            // Timestamp/duration addition — ids from the CEL standard:
            overload(vec![ts(), dur()], ts(), "add_timestamp_duration"),
            overload(vec![dur(), ts()], ts(), "add_duration_timestamp"),
            overload(vec![dur(), dur()], dur(), "add_duration_duration"),
        ]),
    );
    registry.insert(
        "_-_".to_owned(),
        FunctionDecl::new(vec![
            overload(vec![Type::Int, Type::Int], Type::Int, "subtract_int64"),
            overload(vec![Type::Uint, Type::Uint], Type::Uint, "subtract_uint64"),
            overload(
                vec![Type::Double, Type::Double],
                Type::Double,
                "subtract_double",
            ),
            // Timestamp/duration subtraction — ids from the CEL standard:
            overload(vec![ts(), ts()], dur(), "subtract_timestamp_timestamp"),
            overload(vec![ts(), dur()], ts(), "subtract_timestamp_duration"),
            overload(vec![dur(), dur()], dur(), "subtract_duration_duration"),
        ]),
    );
    registry.insert(
        "_*_".to_owned(),
        FunctionDecl::new(vec![
            overload(vec![Type::Int, Type::Int], Type::Int, "multiply_int64"),
            overload(vec![Type::Uint, Type::Uint], Type::Uint, "multiply_uint64"),
            overload(
                vec![Type::Double, Type::Double],
                Type::Double,
                "multiply_double",
            ),
        ]),
    );
    registry.insert(
        "_/_".to_owned(),
        FunctionDecl::new(vec![
            overload(vec![Type::Int, Type::Int], Type::Int, "divide_int64"),
            overload(vec![Type::Uint, Type::Uint], Type::Uint, "divide_uint64"),
            overload(
                vec![Type::Double, Type::Double],
                Type::Double,
                "divide_double",
            ),
        ]),
    );
    registry.insert(
        "_%_".to_owned(),
        FunctionDecl::new(vec![
            overload(vec![Type::Int, Type::Int], Type::Int, "modulo_int64"),
            overload(vec![Type::Uint, Type::Uint], Type::Uint, "modulo_uint64"),
        ]),
    );
    registry.insert(
        "-_".to_owned(),
        FunctionDecl::new(vec![
            overload(vec![Type::Int], Type::Int, "negate_int64"),
            overload(vec![Type::Double], Type::Double, "negate_double"),
        ]),
    );

    // Comparison operators. Each operator shares the same concrete numeric,
    // boolean, string, and bytes type-pair overloads, whose ids are uniformly
    // `{prefix}_{suffix}`. Timestamp/duration pairs use `WellKnown` forms;
    // `match_declared_type` treats them as equivalent to the corresponding
    // `Message("google.protobuf.*")` forms, so they match regardless of which
    // proto-encoding the checker produced.
    let relation_pairs: [(Type, Type, &str); 12] = [
        (Type::Bool, Type::Bool, "bool"),
        (Type::Int, Type::Int, "int64"),
        (Type::Int, Type::Uint, "int64_uint64"),
        (Type::Int, Type::Double, "int64_double"),
        (Type::Uint, Type::Uint, "uint64"),
        (Type::Uint, Type::Int, "uint64_int64"),
        (Type::Uint, Type::Double, "uint64_double"),
        (Type::Double, Type::Double, "double"),
        (Type::Double, Type::Int, "double_int64"),
        (Type::Double, Type::Uint, "double_uint64"),
        (Type::String, Type::String, "string"),
        (Type::Bytes, Type::Bytes, "bytes"),
    ];
    for (function, prefix) in [
        ("_<_", "less"),
        ("_<=_", "less_equals"),
        ("_>_", "greater"),
        ("_>=_", "greater_equals"),
    ] {
        let mut overloads: Vec<FunctionOverload> = relation_pairs
            .iter()
            .map(|(left, right, suffix)| {
                overload(
                    vec![left.clone(), right.clone()],
                    Type::Bool,
                    &format!("{prefix}_{suffix}"),
                )
            })
            .collect();
        // Timestamp/duration comparison — ids from the CEL standard:
        overloads.push(overload(
            vec![ts(), ts()],
            Type::Bool,
            &format!("{prefix}_timestamp"),
        ));
        overloads.push(overload(
            vec![dur(), dur()],
            Type::Bool,
            &format!("{prefix}_duration"),
        ));
        registry.insert(function.to_owned(), FunctionDecl::new(overloads));
    }

    // Type-conversion functions. Concrete source types use their concrete
    // `Type` variants. Well-known-type sources (timestamp, duration) use the
    // `WellKnown` form; `match_declared_type` treats them as equivalent to
    // `Message("google.protobuf.*")` forms so they match regardless of which
    // proto-encoding the checker produced.
    registry.insert(
        "bool".to_owned(),
        FunctionDecl::new(vec![
            overload(vec![Type::Bool], Type::Bool, "bool_to_bool"),
            overload(vec![Type::String], Type::Bool, "string_to_bool"),
        ]),
    );
    registry.insert(
        "bytes".to_owned(),
        FunctionDecl::new(vec![
            overload(vec![Type::Bytes], Type::Bytes, "bytes_to_bytes"),
            overload(vec![Type::String], Type::Bytes, "string_to_bytes"),
        ]),
    );
    registry.insert(
        "double".to_owned(),
        FunctionDecl::new(vec![
            overload(vec![Type::Double], Type::Double, "double_to_double"),
            overload(vec![Type::Int], Type::Double, "int64_to_double"),
            overload(vec![Type::Uint], Type::Double, "uint64_to_double"),
            overload(vec![Type::String], Type::Double, "string_to_double"),
        ]),
    );
    registry.insert(
        "duration".to_owned(),
        FunctionDecl::new(vec![
            overload(vec![Type::String], dur(), "string_to_duration"),
            // Timestamp/duration conversion — ids from the CEL standard:
            overload(vec![dur()], dur(), "duration_to_duration"),
        ]),
    );
    registry.insert(
        "int".to_owned(),
        FunctionDecl::new(vec![
            overload(vec![Type::Int], Type::Int, "int64_to_int64"),
            overload(vec![Type::Uint], Type::Int, "uint64_to_int64"),
            overload(vec![Type::Double], Type::Int, "double_to_int64"),
            overload(vec![Type::String], Type::Int, "string_to_int64"),
            // Timestamp/duration conversion — ids from the CEL standard:
            overload(vec![ts()], Type::Int, "timestamp_to_int64"),
            overload(vec![dur()], Type::Int, "duration_to_int64"),
        ]),
    );
    registry.insert(
        "string".to_owned(),
        FunctionDecl::new(vec![
            overload(vec![Type::String], Type::String, "string_to_string"),
            overload(vec![Type::Bool], Type::String, "bool_to_string"),
            overload(vec![Type::Bytes], Type::String, "bytes_to_string"),
            overload(vec![Type::Double], Type::String, "double_to_string"),
            overload(vec![Type::Int], Type::String, "int64_to_string"),
            overload(vec![Type::Uint], Type::String, "uint64_to_string"),
            // Timestamp/duration conversion — ids from the CEL standard:
            overload(vec![ts()], Type::String, "timestamp_to_string"),
            overload(vec![dur()], Type::String, "duration_to_string"),
        ]),
    );
    registry.insert(
        "timestamp".to_owned(),
        FunctionDecl::new(vec![
            overload(vec![Type::Int], ts(), "int64_to_timestamp"),
            overload(vec![Type::String], ts(), "string_to_timestamp"),
            // Timestamp conversion — id from the CEL standard:
            overload(vec![ts()], ts(), "timestamp_to_timestamp"),
        ]),
    );
    registry.insert(
        "uint".to_owned(),
        FunctionDecl::new(vec![
            overload(vec![Type::Uint], Type::Uint, "uint64_to_uint64"),
            overload(vec![Type::Int], Type::Uint, "int64_to_uint64"),
            overload(vec![Type::Double], Type::Uint, "double_to_uint64"),
            overload(vec![Type::String], Type::Uint, "string_to_uint64"),
        ]),
    );

    // Membership operator `@in`. The element position uses `Dyn` as a wildcard
    // so that any concrete value type matches against a list or map container.
    // Optional-typed containers use `Type::Abstract` (not `Type::List`/
    // `Type::Map`), so those arms fall through to the service table.
    registry.insert(
        "@in".to_owned(),
        FunctionDecl::new(vec![
            overload(
                vec![Type::Dyn, Type::List(Box::new(Type::Dyn))],
                Type::Bool,
                "in_list",
            ),
            overload(
                vec![
                    Type::Dyn,
                    Type::Map(Box::new(Type::Dyn), Box::new(Type::Dyn)),
                ],
                Type::Bool,
                "in_map",
            ),
        ]),
    );

    // Index operator `_[_]`. `Dyn` element types act as wildcards so that any
    // concrete element/key type matches the declared overload. Optional-typed
    // list/map containers use `Type::Abstract`, which does not unify with
    // `Type::List`/`Type::Map` here, so the optional-index guarded arms in the
    // service table are still reached via the registry-first/table-fallback path.
    registry.insert(
        "_[_]".to_owned(),
        FunctionDecl::new(vec![
            overload(
                vec![Type::List(Box::new(Type::Dyn)), Type::Dyn],
                Type::Dyn,
                "index_list",
            ),
            overload(
                vec![
                    Type::Map(Box::new(Type::Dyn), Box::new(Type::Dyn)),
                    Type::Dyn,
                ],
                Type::Dyn,
                "index_map",
            ),
        ]),
    );

    // Equality operators. CEL uses a single overload id for all type pairs
    // (`equals`/`not_equals`), so these are registered as wildcard overloads
    // using `Type::Dyn` parameters. `match_declared_type` treats `Dyn` as a
    // wildcard that matches any concrete type, reproducing the prior
    // `[_, _]` table arm behaviour. Type-pair acceptance/rejection is
    // validated separately by `standard_equality_operator_accepts_call`, which
    // is not affected by this registry entry.
    registry.insert(
        "_==_".to_owned(),
        FunctionDecl::new(vec![overload(
            vec![Type::Dyn, Type::Dyn],
            Type::Bool,
            "equals",
        )]),
    );
    registry.insert(
        "_!=_".to_owned(),
        FunctionDecl::new(vec![overload(
            vec![Type::Dyn, Type::Dyn],
            Type::Bool,
            "not_equals",
        )]),
    );

    registry
}

/// Returns the cost weight charged for invoking the standard builtin named
/// `name`.
///
/// This is the **single, internal** source of per-call weights for standard
/// builtins. Standard builtins are dispatched at runtime by name (they have no
/// per-type-pair weight variance, so a name *is* a builtin's overload identity
/// for costing purposes), so a name-keyed lookup is the natural per-overload
/// weight for them. Both the evaluator and the static
/// [`CostEstimator`](crate::CostEstimator) read this one function, so estimate
/// and actual accounting cannot diverge. Names not listed here cost
/// [`DEFAULT_OVERLOAD_COST_WEIGHT`].
///
/// Host/extension overloads do **not** consult this table: they carry their own
/// [`FunctionOverload::cost_weight`] (set via
/// [`FunctionOverload::with_cost_weight`] /
/// [`HostFunctionOverload::with_cost_weight`]), which the evaluator charges
/// against the *resolved* overload after dispatch. That keeps weighting a single
/// per-call concept — builtins source it here, host calls source it from their
/// resolved overload — with no second, independently consulted charging path.
///
/// # Weight model
///
/// The relative weights follow cel-go's `checker/cost.go` calibration, scaled to
/// this evaluator's integer per-call accounting. cel-go's `StringTraversalCostFactor`
/// (`0.1`) and `RegexStringLengthCostFactor` (`0.25`) are folded into small
/// integer multipliers because this evaluator charges a fixed weight per call
/// rather than a runtime size-scaled amount:
///
/// * **Regex operations** (`matches`, `regex.extract`, `regex.extractAll`,
///   `regex.replace`) — cel-go scales these by both string length and regex
///   length (`MatchesString` ≈ `(len+1) * factor * regexLen / 4`), making them
///   the most expensive standard operation. Weight `10`.
/// * **String-traversal operations** (`contains`, `startsWith`, `endsWith`,
///   `replace`, `split`, `join`, case folding, index helpers) — cel-go scales
///   these by operand size via `StringTraversalCostFactor`. Weight `5`.
/// * **List/set helpers** (`lists.range`, `sets.contains`, `sets.equivalent`,
///   `sets.intersects`) — set operations are pairwise scans. Weight `5`.
/// * **Aggregate traversal** (`size`) — cel-go charges `size` a small
///   size-scaled traversal. Weight `2`.
///
/// Everything else (arithmetic, comparison, conversions, identifiers) keeps the
/// default weight of `1`, matching cel-go's default per-call cost of one unit
/// plus argument costs.
///
/// # Scope
///
/// Weights are charged for **call-form dispatch**: free-function calls
/// (`ExprKind::Call`) and receiver method calls (`ExprKind::ReceiverCall`). The
/// membership (`in`) and index (`[]`) *operators* reach the evaluator through
/// binary/index dispatch rather than a named call, so they are charged the flat
/// per-node step only — they are intentionally absent from this table so the
/// static [`CostEstimator`](crate::CostEstimator) brackets the runtime cost
/// exactly.
pub(crate) fn builtin_call_cost_weight(name: &str) -> u64 {
    match name {
        // Regex: the most expensive standard operation in cel-go.
        "matches" | "regex.extract" | "regex.extractAll" | "regex.replace" => 10,
        // String traversal: size-scaled in cel-go.
        "contains" | "startsWith" | "endsWith" | "replace" | "split" | "join" | "lowerAscii"
        | "upperAscii" | "indexOf" | "lastIndexOf" | "substring" => 5,
        // Set operations are pairwise scans over both lists.
        "sets.contains" | "sets.equivalent" | "sets.intersects" | "lists.range" => 5,
        // Aggregate traversal.
        "size" => 2,
        _ => DEFAULT_OVERLOAD_COST_WEIGHT,
    }
}

/// Default cost weight charged for invoking a function overload.
///
/// Matches the historical flat per-step weight of `1`, so an overload that does
/// not opt into a heavier weight is accounted exactly as before.
pub const DEFAULT_OVERLOAD_COST_WEIGHT: u64 = 1;

/// One declared CEL function overload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FunctionOverload {
    overload_id: Option<String>,
    is_instance_function: bool,
    params: Vec<Type>,
    result_type: Type,
    cost_weight: u64,
}

impl FunctionOverload {
    /// Builds an overload from positional parameter types and its result type.
    pub fn new(params: Vec<Type>, result_type: Type) -> Self {
        Self {
            overload_id: None,
            is_instance_function: false,
            params,
            result_type,
            cost_weight: DEFAULT_OVERLOAD_COST_WEIGHT,
        }
    }

    /// Attaches the canonical CEL overload id used in checked expression
    /// reference maps.
    pub fn with_overload_id(mut self, overload_id: impl Into<String>) -> Self {
        self.overload_id = Some(overload_id.into());
        self
    }

    /// Marks this overload as an instance-function overload. Instance overloads
    /// are matched against receiver calls with the target type as parameter 0.
    pub fn with_instance_function(mut self) -> Self {
        self.is_instance_function = true;
        self
    }

    /// Sets the cost weight charged when this overload is invoked.
    ///
    /// For **host/extension overloads** (the common use of this builder, via
    /// [`HostFunctionOverload::with_cost_weight`]) this is the live per-call
    /// weight: when a budget is set via
    /// [`EvalOptions::with_max_evaluation_cost`](crate::EvalOptions::with_max_evaluation_cost),
    /// the evaluator charges the *resolved* host overload's weight after dispatch,
    /// so a heavier host function consumes more budget and a tight budget
    /// interrupts it. Defaults to [`DEFAULT_OVERLOAD_COST_WEIGHT`]; leaving it at
    /// the default keeps accounting identical to the historical flat weight of
    /// `1`.
    ///
    /// Standard builtins do not use this knob — their weight is sourced
    /// internally (see the crate's builtin weight model) so there is exactly one
    /// per-call weight concept across builtins and host calls.
    pub fn with_cost_weight(mut self, cost_weight: u64) -> Self {
        self.cost_weight = cost_weight;
        self
    }

    /// Returns the cost weight charged when this overload is invoked.
    pub fn cost_weight(&self) -> u64 {
        self.cost_weight
    }

    /// Returns this overload's canonical CEL overload id, if one was supplied
    /// by a checker declaration.
    pub fn overload_id(&self) -> Option<&str> {
        self.overload_id.as_deref()
    }

    /// Returns true when checked.proto declared this overload as receiver-style.
    pub fn is_instance_function(&self) -> bool {
        self.is_instance_function
    }

    /// Returns this overload's positional parameter types.
    pub fn params(&self) -> &[Type] {
        &self.params
    }

    /// Returns this overload's declared result type.
    pub fn result_type(&self) -> &Type {
        &self.result_type
    }
}

/// Runtime implementation for one host function overload.
///
/// The callback receives already evaluated CEL argument values. Receiver-style
/// functions receive the target value as argument 0, matching checked.proto's
/// overload parameter convention.
///
/// This is a reference-counted closure rather than a bare `fn` pointer, so host
/// functions can capture state — configuration, caches, handles, counters — at
/// the point they are bound. The closure must be `Send + Sync` because compiled
/// programs are shared across threads.
///
/// Because this is an [`Arc<dyn Fn>`](Arc) alias, a plain `fn` item or closure
/// does **not** coerce into it directly — `let f: HostFunction = my_fn;` does
/// not compile. Construct overloads through [`HostFunctionOverload::new`], which
/// accepts any `impl Fn(&[Value]) -> EvalResult + Send + Sync + 'static`
/// (function items and closures alike) and wraps it in an [`Arc`] for you. Only
/// when building a [`HostFunction`] value by hand do you need `Arc::new(my_fn)`.
pub type HostFunction = Arc<dyn Fn(&[Value]) -> EvalResult + Send + Sync>;

/// Host function declaration visible to both checker and evaluator.
///
/// `Clone` is cheap: each overload's implementation is an [`Arc`], so cloning a
/// declaration only bumps reference counts. The type intentionally does **not**
/// implement `PartialEq` — a closure-backed [`HostFunction`] has no meaningful
/// structural equality — and its `Debug` output renders each implementation as
/// an opaque `<host fn>` placeholder (see [`HostFunctionOverload`]).
#[derive(Debug, Clone)]
pub struct HostFunctionDecl {
    overloads: Vec<HostFunctionOverload>,
}

impl HostFunctionDecl {
    /// Builds a host declaration from runtime overloads for one CEL function
    /// name.
    pub fn new(overloads: Vec<HostFunctionOverload>) -> Self {
        Self { overloads }
    }

    /// Returns the runtime overloads in declaration order.
    pub fn overloads(&self) -> &[HostFunctionOverload] {
        &self.overloads
    }

    pub(crate) fn checker_decl(&self) -> FunctionDecl {
        FunctionDecl::new(
            self.overloads
                .iter()
                .map(|overload| overload.signature.clone())
                .collect(),
        )
    }

    pub(crate) fn matching_overloads_for_values(
        &self,
        actual_values: &[Value],
        receiver: bool,
    ) -> Vec<&HostFunctionOverload> {
        let actual_types = actual_values
            .iter()
            .map(infer_value_type)
            .collect::<Vec<_>>();
        self.overloads
            .iter()
            .filter(|overload| overload.signature.is_instance_function() == receiver)
            .filter(|overload| overload.signature.params().len() == actual_types.len())
            .filter(|overload| {
                let mut substitutions = BTreeMap::new();
                overload
                    .signature
                    .params()
                    .iter()
                    .zip(&actual_types)
                    .all(|(expected, actual)| {
                        match_declared_type(expected, actual, &mut substitutions)
                    })
            })
            .collect()
    }

    pub(crate) fn has_matching_arity(&self, arity: usize, receiver: bool) -> bool {
        self.overloads.iter().any(|overload| {
            overload.signature.is_instance_function() == receiver
                && overload.signature.params().len() == arity
        })
    }
}

/// One runtime overload for a host function.
///
/// `Clone` only bumps the implementation's [`Arc`] reference count. `Debug`
/// renders the implementation as the opaque placeholder `<host fn>` because a
/// closure has no useful debug representation; the signature is shown in full.
#[derive(Clone)]
pub struct HostFunctionOverload {
    signature: FunctionOverload,
    implementation: HostFunction,
}

impl std::fmt::Debug for HostFunctionOverload {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostFunctionOverload")
            .field("signature", &self.signature)
            .field("implementation", &format_args!("<host fn>"))
            .finish()
    }
}

impl HostFunctionOverload {
    /// Builds a runtime overload from positional parameter types, result type,
    /// and implementation callback.
    ///
    /// The callback may be any `Fn(&[Value]) -> EvalResult` that is `Send`,
    /// `Sync`, and `'static`, including a closure capturing state. Plain `fn`
    /// items coerce automatically, so existing call sites that pass a function
    /// item continue to compile unchanged.
    pub fn new(
        params: Vec<Type>,
        result_type: Type,
        implementation: impl Fn(&[Value]) -> EvalResult + Send + Sync + 'static,
    ) -> Self {
        Self {
            signature: FunctionOverload::new(params, result_type),
            implementation: Arc::new(implementation),
        }
    }

    /// Attaches the canonical CEL overload id used in checked expression
    /// reference maps.
    pub fn with_overload_id(mut self, overload_id: impl Into<String>) -> Self {
        self.signature = self.signature.with_overload_id(overload_id);
        self
    }

    /// Marks this overload as receiver-style. Runtime callbacks receive the
    /// receiver target as parameter 0.
    pub fn with_instance_function(mut self) -> Self {
        self.signature = self.signature.with_instance_function();
        self
    }

    /// Sets the per-call cost weight charged when this host overload is the
    /// resolved target of a call.
    ///
    /// The evaluator charges this weight (above the flat per-node step) against
    /// the *resolved* overload after dispatch, so a high weight makes the host
    /// function consume more of a configured
    /// [`EvalOptions::with_max_evaluation_cost`](crate::EvalOptions::with_max_evaluation_cost)
    /// budget and lets a tight budget interrupt it. Host overloads are charged by
    /// their own weight, never by the standard-builtin weight table — so a host
    /// function whose name collides with a builtin (for example a custom
    /// `contains`) is costed by this value, not the builtin's. Defaults to
    /// [`DEFAULT_OVERLOAD_COST_WEIGHT`].
    pub fn with_cost_weight(mut self, cost_weight: u64) -> Self {
        self.signature = self.signature.with_cost_weight(cost_weight);
        self
    }

    /// Returns the checker-visible overload signature.
    pub fn signature(&self) -> &FunctionOverload {
        &self.signature
    }

    pub(crate) fn implementation(&self) -> &HostFunction {
        &self.implementation
    }
}
