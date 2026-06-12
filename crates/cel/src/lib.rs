//! A native Rust implementation of Google's
//! [Common Expression Language (CEL)](https://github.com/google/cel-spec).
//!
//! CEL is a non-Turing-complete expression language designed for safe
//! evaluation of user-authored expressions in policies, configuration, and
//! filtering. This crate provides parsing, static checking, and evaluation
//! through three core types:
//!
//! - [`Env`] — the parsing, checking, and program-construction context. Build
//!   one with [`Env::builder`] (or [`Env::default`]) and declare any variables
//!   the expression refers to.
//! - [`Program`] — a compiled, ready-to-evaluate expression produced by
//!   [`Env::compile`].
//! - [`Activation`] — the variable bindings supplied at evaluation time.
//!
//! # Quickstart
//!
//! ```rust
//! use cel::{Activation, Env, Type, Value};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! // Build an environment that declares a single `int` variable.
//! let env = Env::builder().with_variable("x", Type::Int).build();
//!
//! // Compile a CEL expression into a reusable program.
//! let program = env.compile("x + 1 > 10")?;
//!
//! // Bind `x` and evaluate.
//! let mut activation = Activation::new();
//! activation.insert("x", Value::Int(11));
//!
//! match program.eval(&activation)? {
//!     Value::Bool(result) => assert!(result),
//!     other => panic!("expected a boolean result, got {other:?}"),
//! }
//! # Ok(())
//! # }
//! ```
//!
//! [`ErrorSet`] and [`CelError`] implement [`std::error::Error`], so the `?`
//! operator works against `Box<dyn std::error::Error>` as shown above.

#![warn(missing_docs)]

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, OnceLock};

pub mod ast;
pub mod convert;
mod descriptor;
mod eval;
mod macro_expand;
mod parser;
mod value;

use ast::{BinaryOp, Expr};

pub use convert::{IntoMapKey, ValueConversionError, ValueKind};
pub use descriptor::{DescriptorProvider, FieldPresenceRule, FlatMapDescriptorProvider};
pub use eval::{
    Activation, CancellationToken, EvalOptions, EvalResult, EvalTrace, ResidualExpr,
    DEFAULT_MAX_EVALUATION_DEPTH,
};
pub use value::{Cidr, Value};

/// Result alias used by the CEL API.
pub type Result<T> = std::result::Result<T, ErrorSet>;

/// Stable categories for CEL diagnostics.
pub type ErrorKind = CelErrorKind;

/// A collection of CEL diagnostics or execution errors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErrorSet {
    errors: Vec<CelError>,
}

impl ErrorSet {
    /// Creates an error set from a single unsupported-operation diagnostic.
    pub fn unsupported(message: impl Into<String>) -> Self {
        Self {
            errors: vec![CelError::new(CelErrorKind::Unsupported, message)],
        }
    }

    /// Creates an error set from a single parse diagnostic.
    pub fn parse(message: impl Into<String>) -> Self {
        Self {
            errors: vec![CelError::new(CelErrorKind::Parse, message)],
        }
    }

    /// Creates an error set from a single static checking diagnostic.
    pub fn check(message: impl Into<String>) -> Self {
        Self {
            errors: vec![CelError::new(CelErrorKind::Check, message)],
        }
    }

    /// Creates an error set from a single evaluation diagnostic.
    pub fn eval(message: impl Into<String>) -> Self {
        Self {
            errors: vec![CelError::new(CelErrorKind::Eval, message)],
        }
    }

    /// Returns the contained diagnostics.
    pub fn errors(&self) -> &[CelError] {
        &self.errors
    }

    /// Returns true when the set contains no diagnostics.
    pub fn is_empty(&self) -> bool {
        self.errors.is_empty()
    }
}

impl std::fmt::Display for ErrorSet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.errors.as_slice() {
            [] => f.write_str("no CEL diagnostics"),
            [single] => std::fmt::Display::fmt(single, f),
            [first, rest @ ..] => {
                // Render the first diagnostic in full and summarize the count of
                // the remaining ones so the message stays readable for large
                // sets while still surfacing the leading error.
                write!(f, "{first} (and {} more error(s))", rest.len())
            }
        }
    }
}

impl std::error::Error for ErrorSet {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        // The first contained diagnostic is the most actionable; expose it as
        // the error source so `Error::source` chains reach the underlying
        // `CelError`.
        self.errors
            .first()
            .map(|error| error as &(dyn std::error::Error + 'static))
    }
}

/// A single CEL diagnostic or execution error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CelError {
    kind: CelErrorKind,
    message: String,
}

impl CelError {
    /// Builds a diagnostic with a stable category and human-readable message.
    pub fn new(kind: CelErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    /// Returns the diagnostic category.
    pub fn kind(&self) -> CelErrorKind {
        self.kind
    }

    /// Returns the diagnostic message.
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl std::fmt::Display for CelError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.kind, self.message)
    }
}

impl std::error::Error for CelError {}

impl std::fmt::Display for CelErrorKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let label = match self {
            CelErrorKind::Unsupported => "unsupported",
            CelErrorKind::Parse => "parse error",
            CelErrorKind::Check => "check error",
            CelErrorKind::Eval => "evaluation error",
        };
        f.write_str(label)
    }
}

/// Stable categories for CEL diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum CelErrorKind {
    /// The requested behavior is part of the planned CEL port but is not built
    /// in the current implementation slice.
    Unsupported,
    /// Source text could not be parsed into a CEL AST.
    Parse,
    /// A parsed CEL AST failed static checking.
    Check,
    /// Evaluation failed before producing a CEL value, error value, or unknown.
    Eval,
}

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

/// One declared CEL function overload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FunctionOverload {
    overload_id: Option<String>,
    is_instance_function: bool,
    params: Vec<Type>,
    result_type: Type,
}

impl FunctionOverload {
    /// Builds an overload from positional parameter types and its result type.
    pub fn new(params: Vec<Type>, result_type: Type) -> Self {
        Self {
            overload_id: None,
            is_instance_function: false,
            params,
            result_type,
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

    fn checker_decl(&self) -> FunctionDecl {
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

    /// Returns the checker-visible overload signature.
    pub fn signature(&self) -> &FunctionOverload {
        &self.signature
    }

    pub(crate) fn implementation(&self) -> &HostFunction {
        &self.implementation
    }
}

/// Builder for CEL environments.
#[derive(Debug, Clone)]
pub struct EnvBuilder {
    variables: BTreeMap<String, Type>,
    functions: BTreeMap<String, FunctionDecl>,
    host_functions: BTreeMap<String, HostFunctionDecl>,
    /// Accumulates flat-map descriptor metadata registered through the per-type
    /// `with_message_type_*` / `with_proto_enum_constant` methods; finalized
    /// into an `Arc<dyn DescriptorProvider>` by [`EnvBuilder::build`].
    descriptor: FlatMapDescriptorProvider,
    /// An explicit custom provider installed via
    /// [`EnvBuilder::with_descriptor_provider`].  When set it fully replaces the
    /// flat-map accumulator; the two registration paths are mutually exclusive
    /// (see that method's docs for the interaction rule).
    descriptor_override: Option<Arc<dyn DescriptorProvider>>,
    type_imports: BTreeMap<String, String>,
    container: String,
    proto_enum_semantics: ProtoEnumSemantics,
    cross_type_numeric_comparisons: bool,
    json_field_names: bool,
    max_parse_recursion_depth: usize,
}

impl Default for EnvBuilder {
    fn default() -> Self {
        Self {
            variables: BTreeMap::new(),
            functions: BTreeMap::new(),
            host_functions: BTreeMap::new(),
            descriptor: FlatMapDescriptorProvider::default(),
            descriptor_override: None,
            type_imports: BTreeMap::new(),
            container: String::new(),
            proto_enum_semantics: ProtoEnumSemantics::default(),
            cross_type_numeric_comparisons: false,
            json_field_names: false,
            max_parse_recursion_depth: parser::DEFAULT_MAX_PARSE_RECURSION_DEPTH,
        }
    }
}

impl EnvBuilder {
    /// Creates a new builder with the standard CEL environment selected.
    pub fn new() -> Self {
        Self {
            cross_type_numeric_comparisons: true,
            ..Self::default()
        }
    }

    /// Adds a variable declaration to the environment under construction.
    pub fn with_variable(mut self, name: impl Into<String>, ty: Type) -> Self {
        self.variables.insert(name.into(), ty);
        self
    }

    /// Adds a function declaration to the environment under construction.
    pub fn with_function(mut self, name: impl Into<String>, decl: FunctionDecl) -> Self {
        let name = name.into();
        self.functions.insert(name.clone(), decl);
        self.host_functions.remove(&name);
        self
    }

    /// Adds a host function declaration with runtime implementations.
    ///
    /// Host functions are installed into the checker as ordinary function
    /// declarations and retained by compiled programs for typed runtime
    /// overload dispatch.
    pub fn with_host_function(mut self, name: impl Into<String>, decl: HostFunctionDecl) -> Self {
        let name = name.into();
        self.functions.insert(name.clone(), decl.checker_decl());
        self.host_functions.insert(name, decl);
        self
    }

    /// Installs a custom [`DescriptorProvider`] for protobuf message and enum
    /// metadata, replacing the built-in flat-map registry.
    ///
    /// Embedders that already hold protobuf descriptor metadata — for example a
    /// decoded `FileDescriptorSet` or a hand-rolled table for a synthetic
    /// message type — implement [`DescriptorProvider`] and install it here. The
    /// checker then resolves field-selection types and the evaluator resolves
    /// field presence and defaults entirely through the supplied provider.
    ///
    /// # Interaction with per-type registration (mutually exclusive)
    ///
    /// An explicit provider and the per-type `with_message_type_*` /
    /// [`with_proto_enum_constant`](EnvBuilder::with_proto_enum_constant)
    /// methods are **mutually exclusive**: the two paths describe the same
    /// metadata in incompatible ways and layering them would make field
    /// resolution order-dependent and surprising. Mixing them is a programming
    /// error and **panics regardless of order** — there is no last-call-wins
    /// override:
    ///
    /// - Calling this method after any per-type registration **panics** — the
    ///   accumulated flat-map data would otherwise be silently discarded.
    /// - Calling a per-type registration after this method **panics** — the
    ///   explicit provider is authoritative and cannot be partially overridden.
    ///
    /// Panicking (rather than silently overriding) surfaces the mistake at the
    /// call site during environment construction instead of producing an
    /// environment that resolves fields differently than the caller intended.
    /// To combine descriptor sources, compose them inside a single custom
    /// provider instead.
    ///
    /// # Panics
    ///
    /// Panics if any per-type descriptor registration method has already been
    /// called on this builder.
    pub fn with_descriptor_provider(mut self, provider: Arc<dyn DescriptorProvider>) -> Self {
        assert!(
            self.descriptor.is_empty(),
            "with_descriptor_provider cannot be combined with per-type descriptor \
             registration (with_message_type_fields / with_message_type_field_defaults / \
             with_message_type_oneof_fields / with_message_type_proto2_fields / \
             with_proto_enum_constant); install all metadata through the custom provider instead"
        );
        self.descriptor_override = Some(provider);
        self
    }

    /// Asserts that no explicit custom provider has been installed before a
    /// per-type descriptor registration mutates the flat-map accumulator.
    fn assert_no_descriptor_override(&self, method: &str) {
        assert!(
            self.descriptor_override.is_none(),
            "{method} cannot be combined with with_descriptor_provider; a custom \
             DescriptorProvider is authoritative — register all metadata through it instead"
        );
    }

    /// Adds descriptor-derived field types for a protobuf message.
    ///
    /// CEL environments can be extended with protobuf descriptors for message
    /// types outside the built-in well-known and conformance fixtures. This
    /// registry gives the current checker enough descriptor metadata to type
    /// field selections on declared message variables while the full
    /// descriptor-provider layer is still under construction.
    ///
    /// # Panics
    ///
    /// Panics if [`with_descriptor_provider`](EnvBuilder::with_descriptor_provider)
    /// has already installed a custom provider on this builder.
    pub fn with_message_type_fields(
        mut self,
        type_name: impl Into<String>,
        fields: BTreeMap<String, Type>,
    ) -> Self {
        self.assert_no_descriptor_override("with_message_type_fields");
        self.descriptor
            .message_fields
            .insert(type_name.into(), fields);
        self
    }

    /// Adds explicit descriptor defaults for fields on one protobuf message.
    ///
    /// Proto2 descriptors can attach scalar defaults that CEL observes during
    /// field selection even when the message payload did not contain the
    /// field. Keeping these values separate from runtime object fields lets
    /// `has()` still report absent-field presence correctly.
    ///
    /// # Panics
    ///
    /// Panics if [`with_descriptor_provider`](EnvBuilder::with_descriptor_provider)
    /// has already installed a custom provider on this builder.
    pub fn with_message_type_field_defaults(
        mut self,
        type_name: impl Into<String>,
        defaults: BTreeMap<String, Value>,
    ) -> Self {
        self.assert_no_descriptor_override("with_message_type_field_defaults");
        self.descriptor
            .message_field_defaults
            .insert(type_name.into(), defaults);
        self
    }

    /// Records the set of field names that belong to a `oneof` declaration for
    /// one protobuf message type.
    ///
    /// Proto3 `oneof` members have explicit field presence even when their
    /// value is zero or default.  `has(msg.field)` must return `true` when
    /// `field` is the active oneof member regardless of its value.  Passing
    /// the oneof field set here lets the evaluator grant explicit presence to
    /// zero-value oneof scalars while keeping the zero-value-absence rule for
    /// ordinary proto3 scalars.
    ///
    /// # Panics
    ///
    /// Panics if [`with_descriptor_provider`](EnvBuilder::with_descriptor_provider)
    /// has already installed a custom provider on this builder.
    pub fn with_message_type_oneof_fields(
        mut self,
        type_name: impl Into<String>,
        oneof_fields: BTreeSet<String>,
    ) -> Self {
        self.assert_no_descriptor_override("with_message_type_oneof_fields");
        self.descriptor
            .descriptor_oneof_fields
            .insert(type_name.into(), oneof_fields);
        self
    }

    /// Records the set of field names that are proto2 singular fields for one
    /// protobuf message type.
    ///
    /// Proto2 singular (non-repeated) fields have explicit field presence even
    /// when their value is zero or default.  `has(msg.field)` must return `true`
    /// whenever the field has been explicitly set.  Passing the proto2 field set
    /// here lets the evaluator apply existence-based presence to those fields
    /// while keeping the zero-value-absence rule for proto3 non-oneof scalars.
    ///
    /// # Panics
    ///
    /// Panics if [`with_descriptor_provider`](EnvBuilder::with_descriptor_provider)
    /// has already installed a custom provider on this builder.
    pub fn with_message_type_proto2_fields(
        mut self,
        type_name: impl Into<String>,
        proto2_fields: BTreeSet<String>,
    ) -> Self {
        self.assert_no_descriptor_override("with_message_type_proto2_fields");
        self.descriptor
            .descriptor_proto2_fields
            .insert(type_name.into(), proto2_fields);
        self
    }

    /// Adds a descriptor-derived protobuf enum constant.
    ///
    /// CEL resolves enum constants through the namespace provider. Until the
    /// full provider exists, this registry gives descriptor-backed conformance
    /// cases the same checked type and runtime value behavior without
    /// hard-coding their enum names.
    ///
    /// # Panics
    ///
    /// Panics if [`with_descriptor_provider`](EnvBuilder::with_descriptor_provider)
    /// has already installed a custom provider on this builder.
    pub fn with_proto_enum_constant(
        mut self,
        name: impl Into<String>,
        enum_type: impl Into<String>,
        value: i32,
    ) -> Self {
        self.assert_no_descriptor_override("with_proto_enum_constant");
        let name = name.into();
        self.variables.entry(name.clone()).or_insert(Type::Int);
        self.descriptor
            .proto_enum_constants
            .insert(name, ProtoEnumConstant::new(enum_type, value));
        self
    }

    /// Imports a protobuf type so CEL source can refer to it by simple name.
    ///
    /// `env_config.proto` imports abbreviate fully qualified type names such
    /// as `cel.expr.conformance.proto3.TestAllTypes` to `TestAllTypes`. The
    /// current native checker resolves those aliases for message literals
    /// before evaluation while the full descriptor namespace provider is still
    /// under construction.
    pub fn with_type_import(mut self, type_name: impl Into<String>) -> Self {
        if let Some((alias, qualified)) = type_import_alias(type_name.into()) {
            self.type_imports.insert(alias, qualified);
        }
        self
    }

    /// Sets the CEL namespace container used for unqualified identifier
    /// resolution.
    pub fn with_container(mut self, container: impl Into<String>) -> Self {
        self.container = container.into();
        self
    }

    /// Selects how protobuf enum constants are represented at runtime.
    ///
    /// CEL's historical conformance suites include both legacy int-valued
    /// protobuf enums and strong enum-typed values. The default preserves
    /// legacy int behavior; conformance runners can opt into strong enum values
    /// for the CEL spec sections that require distinct enum types.
    pub fn with_proto_enum_semantics(mut self, semantics: ProtoEnumSemantics) -> Self {
        self.proto_enum_semantics = semantics;
        self
    }

    /// Enables or disables statically typed numeric comparisons across CEL's
    /// int, uint, and double domains.
    ///
    /// CEL environments can opt out of these checker overloads while still
    /// allowing dynamic operands to compare at runtime. The default remains
    /// enabled to preserve the already-promoted conformance corpus until the
    /// full standard feature model is represented in the public API.
    pub fn with_cross_type_numeric_comparisons(mut self, enabled: bool) -> Self {
        self.cross_type_numeric_comparisons = enabled;
        self
    }

    /// Enables or disables protobuf JSON-name field lookup.
    ///
    /// When enabled, protobuf message fields can be selected or initialized by
    /// their JSON lower-camel names, for example `singleInt32`, while the
    /// checked program still stores the canonical proto field name
    /// `single_int32`.
    pub fn with_json_field_names(mut self, enabled: bool) -> Self {
        self.json_field_names = enabled;
        self
    }

    /// Sets the maximum expression nesting depth accepted by the parser.
    ///
    /// CEL is frequently embedded to evaluate untrusted expressions. The
    /// recursive-descent parser would otherwise overflow the native stack on
    /// adversarial inputs such as `((((…))))`, `[[[[…]]]]`, or long prefix
    /// chains like `!!!…true`. Exceeding the limit produces an ordinary parse
    /// error (`expression recursion limit exceeded`) *before* the parser
    /// recurses, so the process can never be aborted by deep nesting.
    ///
    /// The default is `32`, matching cel-go's `MaxRecursionDepth` and sufficient
    /// for the upstream conformance suite. Raise it only when an embedder must
    /// accept legitimately deeper expressions; doing so re-exposes the stack to
    /// proportionally deeper inputs. A value of `0` is treated as `1` so at
    /// least a single (non-nested) expression always parses.
    pub fn with_max_parse_recursion_depth(mut self, max_depth: usize) -> Self {
        self.max_parse_recursion_depth = max_depth.max(1);
        self
    }

    /// Returns the configured maximum parser recursion depth.
    pub fn max_parse_recursion_depth(&self) -> usize {
        self.max_parse_recursion_depth
    }

    /// Finishes the environment configuration.
    pub fn build(self) -> Env {
        let (descriptor, descriptor_is_custom): (Arc<dyn DescriptorProvider>, bool) =
            match self.descriptor_override {
                Some(provider) => (provider, true),
                None => (Arc::new(self.descriptor), false),
            };
        Env {
            variables: self.variables,
            functions: self.functions,
            host_functions: self.host_functions,
            descriptor,
            descriptor_is_custom,
            type_imports: self.type_imports,
            container: self.container,
            proto_enum_semantics: self.proto_enum_semantics,
            cross_type_numeric_comparisons: self.cross_type_numeric_comparisons,
            json_field_names: self.json_field_names,
            max_parse_recursion_depth: self.max_parse_recursion_depth,
        }
    }
}

/// Runtime representation mode for protobuf enum constants.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ProtoEnumSemantics {
    /// Represent protobuf enum values as CEL ints.
    #[default]
    LegacyInt,
    /// Represent protobuf enum values as distinct enum-typed CEL values.
    Strong,
}

/// Descriptor-derived protobuf enum constant metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProtoEnumConstant {
    /// Fully-qualified protobuf enum type name.
    enum_type: String,
    /// Numeric enum value from the descriptor.
    value: i32,
}

impl ProtoEnumConstant {
    /// Builds an enum constant from its fully-qualified enum type name and the
    /// numeric value drawn from the descriptor.
    pub fn new(enum_type: impl Into<String>, value: i32) -> Self {
        Self {
            enum_type: enum_type.into(),
            value,
        }
    }

    /// Returns the fully-qualified protobuf enum type name.
    pub fn enum_type(&self) -> &str {
        &self.enum_type
    }

    /// Returns the numeric enum value from the descriptor.
    pub fn value(&self) -> i32 {
        self.value
    }
}

/// CEL parsing, checking, and program-construction context.
#[derive(Debug, Clone)]
pub struct Env {
    variables: BTreeMap<String, Type>,
    functions: BTreeMap<String, FunctionDecl>,
    host_functions: BTreeMap<String, HostFunctionDecl>,
    /// Consolidated descriptor metadata for protobuf message types and enum
    /// constants, behind the [`DescriptorProvider`] trait object so embedders
    /// can supply their own implementation.  Cloning an `Env` is cheap because
    /// `Arc` only bumps the reference count.
    descriptor: Arc<dyn DescriptorProvider>,
    /// `true` when [`descriptor`](Self::descriptor) is an embedder-supplied
    /// custom provider rather than the built-in flat-map registry.  The
    /// post-build `with_message_type_*` convenience mutators are flat-map-only
    /// and panic when this is set (see their docs).
    descriptor_is_custom: bool,
    type_imports: BTreeMap<String, String>,
    container: String,
    proto_enum_semantics: ProtoEnumSemantics,
    cross_type_numeric_comparisons: bool,
    json_field_names: bool,
    max_parse_recursion_depth: usize,
}

impl Env {
    /// Starts building an environment.
    pub fn builder() -> EnvBuilder {
        EnvBuilder::new()
    }

    /// Parses CEL source text into an AST with standard receiver macros
    /// expanded into canonical comprehension nodes.
    ///
    /// # Errors
    ///
    /// Returns an [`ErrorSet`] with [`CelErrorKind::Parse`] diagnostics when the
    /// source text is not valid CEL syntax or exceeds the configured maximum
    /// parse recursion depth.
    pub fn parse(&self, source: impl Into<String>) -> Result<ParsedAst> {
        self.parse_with_macros(source, true)
    }

    /// Parses CEL source text into an AST, optionally preserving source-level
    /// macro calls.
    ///
    /// Normal CEL compilation should leave `expand_macros` enabled so parser
    /// output matches the canonical `cel.expr.Expr.Comprehension` shape used
    /// by the conformance service and checked ASTs. Compatibility code can
    /// disable expansion when it must honor `ParseRequest.disable_macros`.
    ///
    /// # Errors
    ///
    /// Returns an [`ErrorSet`] with [`CelErrorKind::Parse`] diagnostics when the
    /// source text is not valid CEL syntax or exceeds the configured maximum
    /// parse recursion depth.
    pub fn parse_with_macros(
        &self,
        source: impl Into<String>,
        expand_macros: bool,
    ) -> Result<ParsedAst> {
        let _ = (&self.variables, &self.functions, &self.container);
        let source = source.into();
        let mut expr = parser::parse_with_max_depth(&source, self.max_parse_recursion_depth)?;
        if expand_macros {
            expr = macro_expand::expand_receiver_macros(expr);
        }
        Ok(ParsedAst { source, expr })
    }

    /// Applies static checking to a parsed AST.
    ///
    /// # Errors
    ///
    /// Returns an [`ErrorSet`] with [`CelErrorKind::Check`] diagnostics when the
    /// AST fails static checking — for example a message literal that names a
    /// field absent from its descriptor, a call that matches no declared
    /// function overload, or a cross-type numeric comparison that the
    /// environment forbids.
    pub fn check(&self, ast: ParsedAst) -> Result<CheckedAst> {
        // This checker is still intentionally descriptor-free. It covers CEL
        // spec type_deduction cases whose types are stable with the current
        // variable declarations, simple function declarations, and expression
        // local inference; later slices can replace it with full inference.
        let ParsedAst { source, expr } = ast;
        let mut expr = resolve_type_imports(expr, &self.type_imports);
        if self.json_field_names {
            expr = resolve_json_field_names(
                expr,
                &self.container,
                &self.variables,
                &self.functions,
                self.descriptor.all_message_fields(),
            );
        }
        let parsed = ParsedAst { source, expr };
        if !self.cross_type_numeric_comparisons {
            validate_static_cross_type_numeric_comparisons(
                &parsed.expr,
                &self.container,
                &self.variables,
                &self.functions,
                self.descriptor.all_message_fields(),
            )?;
        }
        // Descriptor-backed message literals should fail during checking when
        // a constructor names a field that does not exist on the descriptor.
        // Unknown arbitrary object types remain permissive until the full type
        // provider can distinguish them from protobuf messages.
        validate_message_literal_fields(
            &parsed.expr,
            &self.container,
            self.descriptor.all_message_fields(),
        )?;
        // Declared functions are checker-visible contracts; reject concrete
        // calls that cannot match any declared overload before producing a
        // CheckedAst that would otherwise carry a misleading dyn output type.
        validate_declared_function_calls(
            &parsed.expr,
            &self.container,
            &self.variables,
            &self.functions,
            self.descriptor.all_message_fields(),
        )?;
        let output_type = finalize_inferred_type(infer_type(
            &parsed.expr,
            &self.container,
            &self.variables,
            &self.functions,
            self.descriptor.all_message_fields(),
        ));
        Ok(CheckedAst {
            parsed,
            output_type,
            container: self.container.clone(),
            descriptor: Arc::clone(&self.descriptor),
            proto_enum_semantics: self.proto_enum_semantics,
        })
    }

    /// Parses and checks source text, returning a program ready for evaluation.
    ///
    /// # Errors
    ///
    /// Returns an [`ErrorSet`] when parsing fails ([`CelErrorKind::Parse`]) or
    /// static checking fails ([`CelErrorKind::Check`]); see [`Env::parse`] and
    /// [`Env::check`] for the specific conditions.
    pub fn compile(&self, source: impl Into<String>) -> Result<Program> {
        let parsed = self.parse(source)?;
        self.compile_ast(parsed)
    }

    /// Checks an existing parsed AST and returns a program ready for
    /// evaluation.
    ///
    /// Compatibility layers use this when they receive a canonical CEL AST and
    /// translate it into the native expression tree without going through the
    /// source parser again.
    ///
    /// # Errors
    ///
    /// Returns an [`ErrorSet`] with [`CelErrorKind::Check`] diagnostics when the
    /// AST fails static checking; see [`Env::check`] for the specific
    /// conditions.
    pub fn compile_ast(&self, parsed: ParsedAst) -> Result<Program> {
        let checked = self.check(parsed)?;
        Ok(Program {
            ast: checked,
            host_functions: self.host_functions.clone(),
        })
    }

    /// Builds a program from an already parsed AST without static validation.
    ///
    /// This exists for conformance-driver compatibility with fixtures marked
    /// `disable_check`: those cases intentionally exercise runtime dispatch
    /// errors that a checker would otherwise reject first. The method still
    /// applies environment-controlled AST rewrites such as imports and JSON
    /// field-name lowering so unchecked evaluation observes the same namespace
    /// and protobuf-field configuration as checked programs.
    pub fn compile_unchecked_ast(&self, parsed: ParsedAst) -> Program {
        let ParsedAst { source, expr } = parsed;
        let mut expr = resolve_type_imports(expr, &self.type_imports);
        if self.json_field_names {
            expr = resolve_json_field_names(
                expr,
                &self.container,
                &self.variables,
                &self.functions,
                self.descriptor.all_message_fields(),
            );
        }
        let parsed = ParsedAst { source, expr };
        let output_type = finalize_inferred_type(infer_type(
            &parsed.expr,
            &self.container,
            &self.variables,
            &self.functions,
            self.descriptor.all_message_fields(),
        ));
        Program {
            ast: CheckedAst {
                parsed,
                output_type,
                container: self.container.clone(),
                descriptor: Arc::clone(&self.descriptor),
                proto_enum_semantics: self.proto_enum_semantics,
            },
            host_functions: self.host_functions.clone(),
        }
    }

    /// Returns a copy of this environment that resolves unqualified
    /// identifiers relative to `container`.
    pub fn with_container(mut self, container: impl Into<String>) -> Self {
        self.container = container.into();
        self
    }

    /// Returns a copy of this environment with protobuf enum runtime
    /// representation changed.
    pub fn with_proto_enum_semantics(mut self, semantics: ProtoEnumSemantics) -> Self {
        self.proto_enum_semantics = semantics;
        self
    }

    /// Returns a copy of this environment with statically typed cross-domain
    /// numeric comparisons enabled or disabled.
    pub fn with_cross_type_numeric_comparisons(mut self, enabled: bool) -> Self {
        self.cross_type_numeric_comparisons = enabled;
        self
    }

    /// Returns a copy of this environment with protobuf JSON-name field lookup
    /// enabled or disabled.
    pub fn with_json_field_names(mut self, enabled: bool) -> Self {
        self.json_field_names = enabled;
        self
    }

    /// Snapshots the current descriptor into an owned flat-map provider, applies
    /// `mutate`, and re-installs it — the shared mutation path for the
    /// post-build `with_message_type_*` / `with_proto_enum_constant`
    /// convenience mutators.
    ///
    /// These mutators are flat-map-only. For a flat-map-backed `Env` the
    /// snapshot is a faithful deep copy. For an `Env` built from a custom
    /// [`DescriptorProvider`](crate::DescriptorProvider) they panic, because
    /// converting the provider to a flat-map snapshot would silently discard
    /// any dynamic resolution behavior.
    ///
    /// # Cost
    ///
    /// Each call **deep-clones the entire descriptor table** via
    /// [`FlatMapDescriptorProvider::from_provider`]. Because `descriptor` is now
    /// stored as an `Arc<dyn DescriptorProvider>` (to support custom providers),
    /// the previous `Arc::make_mut` copy-on-write fast path — which mutated in
    /// place when the `Arc` was uniquely owned — is no longer reachable: a trait
    /// object cannot be `make_mut`'d in place without downcasting. This is an
    /// accepted trade-off: these mutators are **environment-construction-time
    /// conveniences** on a cold path (the conformance harness, for instance,
    /// calls them once per fixture *setup*, never per `eval`), so the snapshot
    /// cost is paid during configuration, not during evaluation. Embedders that
    /// register many message types should prefer building a single
    /// [`DescriptorProvider`] up front over chaining many of these mutators.
    fn mutate_flat_descriptor(
        &mut self,
        method: &str,
        mutate: impl FnOnce(&mut FlatMapDescriptorProvider),
    ) {
        assert!(
            !self.descriptor_is_custom,
            "{method} is only available on environments using the built-in flat-map \
             descriptor registry; this environment was built with a custom \
             DescriptorProvider via EnvBuilder::with_descriptor_provider — register all \
             metadata through that provider instead"
        );
        let mut snapshot = FlatMapDescriptorProvider::from_provider(self.descriptor.as_ref());
        mutate(&mut snapshot);
        self.descriptor = Arc::new(snapshot);
    }

    /// Returns a copy of this environment with one additional descriptor-backed
    /// protobuf enum constant.
    ///
    /// This is a construction-time convenience and clones the descriptor tables
    /// on each call; prefer building a single
    /// [`DescriptorProvider`] when registering many
    /// constants. It is a cold path, not intended for use during evaluation.
    ///
    /// # Panics
    ///
    /// Panics if this environment was built with a custom
    /// [`DescriptorProvider`] via
    /// [`EnvBuilder::with_descriptor_provider`]; register enum constants through
    /// that provider instead.
    pub fn with_proto_enum_constant(
        mut self,
        name: impl Into<String>,
        enum_type: impl Into<String>,
        value: i32,
    ) -> Self {
        let name = name.into();
        self.variables.entry(name.clone()).or_insert(Type::Int);
        self.mutate_flat_descriptor("with_proto_enum_constant", |descriptor| {
            descriptor
                .proto_enum_constants
                .insert(name, ProtoEnumConstant::new(enum_type, value));
        });
        self
    }

    /// Returns a copy of this environment with one additional variable
    /// declaration.
    pub fn with_variable(mut self, name: impl Into<String>, ty: Type) -> Self {
        self.variables.insert(name.into(), ty);
        self
    }

    /// Returns a copy of this environment with one additional function
    /// declaration.
    pub fn with_function(mut self, name: impl Into<String>, decl: FunctionDecl) -> Self {
        let name = name.into();
        self.functions.insert(name.clone(), decl);
        self.host_functions.remove(&name);
        self
    }

    /// Returns a copy of this environment with one additional host function
    /// declaration and runtime implementation.
    pub fn with_host_function(mut self, name: impl Into<String>, decl: HostFunctionDecl) -> Self {
        let name = name.into();
        self.functions.insert(name.clone(), decl.checker_decl());
        self.host_functions.insert(name, decl);
        self
    }

    /// Returns a copy of this environment with descriptor-derived field types
    /// for one protobuf message type.
    ///
    /// This is a construction-time convenience and clones the descriptor tables
    /// on each call; prefer building a single
    /// [`DescriptorProvider`] when registering many
    /// types. It is a cold path, not intended for use during evaluation.
    ///
    /// # Panics
    ///
    /// Panics if this environment was built with a custom
    /// [`DescriptorProvider`] via
    /// [`EnvBuilder::with_descriptor_provider`].
    pub fn with_message_type_fields(
        mut self,
        type_name: impl Into<String>,
        fields: BTreeMap<String, Type>,
    ) -> Self {
        self.mutate_flat_descriptor("with_message_type_fields", |descriptor| {
            descriptor.message_fields.insert(type_name.into(), fields);
        });
        self
    }

    /// Returns a copy of this environment with descriptor defaults for one
    /// protobuf message type.
    ///
    /// This is a construction-time convenience and clones the descriptor tables
    /// on each call; prefer building a single
    /// [`DescriptorProvider`] when registering many
    /// types. It is a cold path, not intended for use during evaluation.
    ///
    /// # Panics
    ///
    /// Panics if this environment was built with a custom
    /// [`DescriptorProvider`] via
    /// [`EnvBuilder::with_descriptor_provider`].
    pub fn with_message_type_field_defaults(
        mut self,
        type_name: impl Into<String>,
        defaults: BTreeMap<String, Value>,
    ) -> Self {
        self.mutate_flat_descriptor("with_message_type_field_defaults", |descriptor| {
            descriptor
                .message_field_defaults
                .insert(type_name.into(), defaults);
        });
        self
    }

    /// Returns a copy of this environment with the set of `oneof` member
    /// field names for one protobuf message type.
    ///
    /// See `EnvBuilder::with_message_type_oneof_fields` for semantics.
    ///
    /// This is a construction-time convenience and clones the descriptor tables
    /// on each call; prefer building a single
    /// [`DescriptorProvider`] when registering many
    /// types. It is a cold path, not intended for use during evaluation.
    ///
    /// # Panics
    ///
    /// Panics if this environment was built with a custom
    /// [`DescriptorProvider`] via
    /// [`EnvBuilder::with_descriptor_provider`].
    pub fn with_message_type_oneof_fields(
        mut self,
        type_name: impl Into<String>,
        oneof_fields: BTreeSet<String>,
    ) -> Self {
        self.mutate_flat_descriptor("with_message_type_oneof_fields", |descriptor| {
            descriptor
                .descriptor_oneof_fields
                .insert(type_name.into(), oneof_fields);
        });
        self
    }

    /// Returns a copy of this environment with the set of proto2 singular field
    /// names for one protobuf message type.
    ///
    /// See `EnvBuilder::with_message_type_proto2_fields` for semantics.
    ///
    /// This is a construction-time convenience and clones the descriptor tables
    /// on each call; prefer building a single
    /// [`DescriptorProvider`] when registering many
    /// types. It is a cold path, not intended for use during evaluation.
    ///
    /// # Panics
    ///
    /// Panics if this environment was built with a custom
    /// [`DescriptorProvider`] via
    /// [`EnvBuilder::with_descriptor_provider`].
    pub fn with_message_type_proto2_fields(
        mut self,
        type_name: impl Into<String>,
        proto2_fields: BTreeSet<String>,
    ) -> Self {
        self.mutate_flat_descriptor("with_message_type_proto2_fields", |descriptor| {
            descriptor
                .descriptor_proto2_fields
                .insert(type_name.into(), proto2_fields);
        });
        self
    }

    /// Returns a copy of this environment with one additional protobuf type
    /// import for simple-name message literal resolution.
    pub fn with_type_import(mut self, type_name: impl Into<String>) -> Self {
        if let Some((alias, qualified)) = type_import_alias(type_name.into()) {
            self.type_imports.insert(alias, qualified);
        }
        self
    }
}

impl Default for Env {
    fn default() -> Self {
        EnvBuilder::new().build()
    }
}

fn type_import_alias(type_name: String) -> Option<(String, String)> {
    let qualified = type_name.trim().trim_start_matches('.').to_owned();
    let alias = qualified.rsplit('.').next()?.to_owned();
    (!qualified.is_empty() && !alias.is_empty()).then_some((alias, qualified))
}

fn resolve_type_imports(expr: Expr, type_imports: &BTreeMap<String, String>) -> Expr {
    if type_imports.is_empty() {
        return expr;
    }

    match expr {
        Expr::List(values) => Expr::List(
            values
                .into_iter()
                .map(|expr| resolve_type_imports(expr, type_imports))
                .collect(),
        ),
        Expr::OptionalListElement(value) => {
            Expr::OptionalListElement(Box::new(resolve_type_imports(*value, type_imports)))
        }
        Expr::Map(entries) => Expr::Map(
            entries
                .into_iter()
                .map(|(key, value)| {
                    (
                        resolve_type_imports(key, type_imports),
                        resolve_type_imports(value, type_imports),
                    )
                })
                .collect(),
        ),
        Expr::OptionalMapEntryKey(key) => {
            Expr::OptionalMapEntryKey(Box::new(resolve_type_imports(*key, type_imports)))
        }
        Expr::Message { type_name, fields } => {
            let type_name = type_imports.get(&type_name).cloned().unwrap_or(type_name);
            let fields = fields
                .into_iter()
                .map(|(field, value)| (field, resolve_type_imports(value, type_imports)))
                .collect();
            Expr::Message { type_name, fields }
        }
        Expr::OptionalMessageField(value) => {
            Expr::OptionalMessageField(Box::new(resolve_type_imports(*value, type_imports)))
        }
        Expr::Unary { op, expr } => Expr::Unary {
            op,
            expr: Box::new(resolve_type_imports(*expr, type_imports)),
        },
        Expr::Binary { op, left, right } => Expr::Binary {
            op,
            left: Box::new(resolve_type_imports(*left, type_imports)),
            right: Box::new(resolve_type_imports(*right, type_imports)),
        },
        Expr::Conditional {
            condition,
            then_expr,
            else_expr,
        } => Expr::Conditional {
            condition: Box::new(resolve_type_imports(*condition, type_imports)),
            then_expr: Box::new(resolve_type_imports(*then_expr, type_imports)),
            else_expr: Box::new(resolve_type_imports(*else_expr, type_imports)),
        },
        Expr::Index { target, index } => Expr::Index {
            target: Box::new(resolve_type_imports(*target, type_imports)),
            index: Box::new(resolve_type_imports(*index, type_imports)),
        },
        Expr::OptionalIndexSelector(index) => {
            Expr::OptionalIndexSelector(Box::new(resolve_type_imports(*index, type_imports)))
        }
        Expr::Select { target, field } => Expr::Select {
            target: Box::new(resolve_type_imports(*target, type_imports)),
            field,
        },
        Expr::OptionalSelect { target, field } => Expr::OptionalSelect {
            target: Box::new(resolve_type_imports(*target, type_imports)),
            field,
        },
        Expr::Call { name, args } => Expr::Call {
            name,
            args: args
                .into_iter()
                .map(|expr| resolve_type_imports(expr, type_imports))
                .collect(),
        },
        Expr::ReceiverCall { target, name, args } => Expr::ReceiverCall {
            target: Box::new(resolve_type_imports(*target, type_imports)),
            name,
            args: args
                .into_iter()
                .map(|expr| resolve_type_imports(expr, type_imports))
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
            iter_var,
            iter_var2,
            iter_range: Box::new(resolve_type_imports(*iter_range, type_imports)),
            accu_var,
            accu_init: Box::new(resolve_type_imports(*accu_init, type_imports)),
            loop_condition: Box::new(resolve_type_imports(*loop_condition, type_imports)),
            loop_step: Box::new(resolve_type_imports(*loop_step, type_imports)),
            result: Box::new(resolve_type_imports(*result, type_imports)),
        },
        Expr::Literal(_) | Expr::Ident(_) | Expr::AbsoluteIdent(_) => expr,
    }
}

fn resolve_json_field_names(
    expr: Expr,
    container: &str,
    variables: &BTreeMap<String, Type>,
    functions: &BTreeMap<String, FunctionDecl>,
    message_fields: &BTreeMap<String, BTreeMap<String, Type>>,
) -> Expr {
    // JSON-name lookup is a checker option, not a parser grammar feature. Walk
    // the checked tree after imports are resolved and lower only protobuf
    // message fields whose target type can be identified by the current
    // descriptor-free or descriptor-derived field tables.
    match expr {
        Expr::Message { type_name, fields } => {
            let qualified_type_name = qualify_type_name(&type_name, container);
            Expr::Message {
                type_name,
                fields: fields
                    .into_iter()
                    .map(|(field, value)| {
                        let field =
                            canonical_json_field_name(&qualified_type_name, &field, message_fields)
                                .unwrap_or(field);
                        (
                            field,
                            resolve_json_field_names(
                                value,
                                container,
                                variables,
                                functions,
                                message_fields,
                            ),
                        )
                    })
                    .collect(),
            }
        }
        Expr::Select { target, field } => {
            let target =
                resolve_json_field_names(*target, container, variables, functions, message_fields);
            let target_type = infer_type(&target, container, variables, functions, message_fields);
            let field = canonical_json_select_field_name(&target_type, &field, message_fields)
                .unwrap_or(field);
            Expr::Select {
                target: Box::new(target),
                field,
            }
        }
        Expr::OptionalSelect { target, field } => {
            let target =
                resolve_json_field_names(*target, container, variables, functions, message_fields);
            let target_type = infer_type(&target, container, variables, functions, message_fields);
            let field = canonical_json_select_field_name(&target_type, &field, message_fields)
                .unwrap_or(field);
            Expr::OptionalSelect {
                target: Box::new(target),
                field,
            }
        }
        Expr::List(values) => Expr::List(
            values
                .into_iter()
                .map(|value| {
                    resolve_json_field_names(value, container, variables, functions, message_fields)
                })
                .collect(),
        ),
        Expr::OptionalListElement(value) => Expr::OptionalListElement(Box::new(
            resolve_json_field_names(*value, container, variables, functions, message_fields),
        )),
        Expr::Map(entries) => Expr::Map(
            entries
                .into_iter()
                .map(|(key, value)| {
                    (
                        resolve_json_field_names(
                            key,
                            container,
                            variables,
                            functions,
                            message_fields,
                        ),
                        resolve_json_field_names(
                            value,
                            container,
                            variables,
                            functions,
                            message_fields,
                        ),
                    )
                })
                .collect(),
        ),
        Expr::OptionalMapEntryKey(key) => Expr::OptionalMapEntryKey(Box::new(
            resolve_json_field_names(*key, container, variables, functions, message_fields),
        )),
        Expr::OptionalMessageField(value) => Expr::OptionalMessageField(Box::new(
            resolve_json_field_names(*value, container, variables, functions, message_fields),
        )),
        Expr::Unary { op, expr } => Expr::Unary {
            op,
            expr: Box::new(resolve_json_field_names(
                *expr,
                container,
                variables,
                functions,
                message_fields,
            )),
        },
        Expr::Binary { op, left, right } => Expr::Binary {
            op,
            left: Box::new(resolve_json_field_names(
                *left,
                container,
                variables,
                functions,
                message_fields,
            )),
            right: Box::new(resolve_json_field_names(
                *right,
                container,
                variables,
                functions,
                message_fields,
            )),
        },
        Expr::Conditional {
            condition,
            then_expr,
            else_expr,
        } => Expr::Conditional {
            condition: Box::new(resolve_json_field_names(
                *condition,
                container,
                variables,
                functions,
                message_fields,
            )),
            then_expr: Box::new(resolve_json_field_names(
                *then_expr,
                container,
                variables,
                functions,
                message_fields,
            )),
            else_expr: Box::new(resolve_json_field_names(
                *else_expr,
                container,
                variables,
                functions,
                message_fields,
            )),
        },
        Expr::Index { target, index } => Expr::Index {
            target: Box::new(resolve_json_field_names(
                *target,
                container,
                variables,
                functions,
                message_fields,
            )),
            index: Box::new(resolve_json_field_names(
                *index,
                container,
                variables,
                functions,
                message_fields,
            )),
        },
        Expr::OptionalIndexSelector(index) => Expr::OptionalIndexSelector(Box::new(
            resolve_json_field_names(*index, container, variables, functions, message_fields),
        )),
        Expr::Call { name, args } => Expr::Call {
            name,
            args: args
                .into_iter()
                .map(|arg| {
                    resolve_json_field_names(arg, container, variables, functions, message_fields)
                })
                .collect(),
        },
        Expr::ReceiverCall { target, name, args } => Expr::ReceiverCall {
            target: Box::new(resolve_json_field_names(
                *target,
                container,
                variables,
                functions,
                message_fields,
            )),
            name,
            args: args
                .into_iter()
                .map(|arg| {
                    resolve_json_field_names(arg, container, variables, functions, message_fields)
                })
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
            iter_var,
            iter_var2,
            iter_range: Box::new(resolve_json_field_names(
                *iter_range,
                container,
                variables,
                functions,
                message_fields,
            )),
            accu_var,
            accu_init: Box::new(resolve_json_field_names(
                *accu_init,
                container,
                variables,
                functions,
                message_fields,
            )),
            loop_condition: Box::new(resolve_json_field_names(
                *loop_condition,
                container,
                variables,
                functions,
                message_fields,
            )),
            loop_step: Box::new(resolve_json_field_names(
                *loop_step,
                container,
                variables,
                functions,
                message_fields,
            )),
            result: Box::new(resolve_json_field_names(
                *result,
                container,
                variables,
                functions,
                message_fields,
            )),
        },
        Expr::Literal(_) | Expr::Ident(_) | Expr::AbsoluteIdent(_) => expr,
    }
}

fn infer_type(
    expr: &Expr,
    container: &str,
    variables: &BTreeMap<String, Type>,
    functions: &BTreeMap<String, FunctionDecl>,
    message_fields: &BTreeMap<String, BTreeMap<String, Type>>,
) -> Type {
    if let Some(ty) = infer_declared_path_type(expr, container, variables) {
        return ty;
    }
    if let Some(ty) = infer_type_denotation(expr) {
        return ty;
    }
    if let Some(ty) = infer_conformance_enum_constant_type(expr, container) {
        return ty;
    }

    match expr {
        Expr::Literal(value) => infer_value_type(value),
        Expr::List(values) => {
            infer_list_type(values, container, variables, functions, message_fields)
        }
        Expr::Map(entries) if entries.is_empty() => Type::Map(
            Box::new(Type::TypeParam("_empty_map_key".to_owned())),
            Box::new(Type::TypeParam("_empty_map_value".to_owned())),
        ),
        Expr::Map(entries) => {
            let key_type = infer_homogeneous_type(entries.iter().map(|(key, _)| {
                let key = match key {
                    Expr::OptionalMapEntryKey(key) => key.as_ref(),
                    key => key,
                };
                infer_type(key, container, variables, functions, message_fields)
            }));
            let value_type = infer_homogeneous_type(entries.iter().map(|(key, value)| {
                if matches!(key, Expr::OptionalMapEntryKey(_)) {
                    infer_optional_aggregate_value_type(
                        value,
                        container,
                        variables,
                        functions,
                        message_fields,
                    )
                } else {
                    infer_type(value, container, variables, functions, message_fields)
                }
            }));
            Type::Map(Box::new(key_type), Box::new(value_type))
        }
        Expr::Message { type_name, .. } => Type::Message(qualify_type_name(type_name, container)),
        Expr::Select { target, field } | Expr::OptionalSelect { target, field } => {
            infer_select_type(
                &infer_type(target, container, variables, functions, message_fields),
                field,
                message_fields,
            )
        }
        Expr::Index { target, .. } => {
            match infer_type(target, container, variables, functions, message_fields) {
                Type::List(element) => *element,
                Type::Map(_, value) => *value,
                _ => Type::Dyn,
            }
        }
        Expr::Unary { op, expr } => match op {
            ast::UnaryOp::Not => Type::Bool,
            ast::UnaryOp::Neg => infer_type(expr, container, variables, functions, message_fields),
        },
        Expr::Binary { op, left, right } => infer_binary_type(
            *op,
            left,
            right,
            container,
            variables,
            functions,
            message_fields,
        ),
        Expr::Conditional {
            then_expr,
            else_expr,
            ..
        } => unify_type(
            infer_type(then_expr, container, variables, functions, message_fields),
            infer_type(else_expr, container, variables, functions, message_fields),
        ),
        Expr::ReceiverCall { target, name, args }
            if matches!(target.as_ref(), Expr::Ident(qualifier) if qualifier == "optional")
                && name == "none"
                && args.is_empty() =>
        {
            optional_type(Type::TypeParam("_optional_none".to_owned()))
        }
        Expr::ReceiverCall { target, name, args }
            if matches!(target.as_ref(), Expr::Ident(qualifier) if qualifier == "optional")
                && matches!(name.as_str(), "of" | "ofNonZeroValue")
                && args.len() == 1 =>
        {
            optional_type(infer_type(
                &args[0],
                container,
                variables,
                functions,
                message_fields,
            ))
        }
        Expr::ReceiverCall { target, name, args }
            if matches!(target.as_ref(), Expr::Ident(qualifier) if qualifier == "optional")
                && name == "unwrap"
                && args.len() == 1 =>
        {
            infer_optional_unwrap_result(infer_type(
                &args[0],
                container,
                variables,
                functions,
                message_fields,
            ))
        }
        Expr::ReceiverCall { target, name, args } => infer_receiver_call_type(
            target,
            name,
            args,
            container,
            variables,
            functions,
            message_fields,
        ),
        Expr::Comprehension {
            iter_var,
            iter_var2,
            iter_range,
            accu_var,
            accu_init,
            loop_step,
            result,
            ..
        } => infer_comprehension_type(
            ComprehensionTypeInput {
                iter_var,
                iter_var2: iter_var2.as_deref(),
                iter_range,
                accu_var,
                accu_init,
                loop_step,
                result,
            },
            container,
            variables,
            functions,
            message_fields,
        ),
        Expr::Call { name, args } if name == "dyn" && args.len() == 1 => Type::Dyn,
        Expr::Call { name, args } if name == "type" && args.len() == 1 => {
            // checked.proto models type values as `type<T>`, where `T` is the
            // statically inferred type of the argument passed to `type(...)`.
            Type::Type(Box::new(infer_type(
                &args[0],
                container,
                variables,
                functions,
                message_fields,
            )))
        }
        Expr::Call { name, args }
            if args.len() == 1 && standard_conversion_result_type(name).is_some() =>
        {
            infer_declared_call_type(name, args, container, variables, functions, message_fields)
                .unwrap_or_else(|| {
                    standard_conversion_result_type(name).expect("guard checked conversion name")
                })
        }
        Expr::Call { name, args } if name == "has" && args.len() == 1 => {
            // CEL lowers `has(select)` to a presence test in canonical ASTs.
            // Its result type is bool regardless of the selected field type.
            Type::Bool
        }
        Expr::Call { name, args } if name == "size" && args.len() == 1 => {
            // CEL's standard `size` overloads all return int for strings,
            // bytes, lists, and maps. Static argument validation lives in the
            // checker-owned standard overload helper below.
            Type::Int
        }
        Expr::Call { name, args } if name == "cel.@mapInsert" => {
            infer_map_insert_type(args, container, variables, functions, message_fields)
        }
        Expr::Call { name, args } if name == "cidr" && args.len() == 1 => {
            infer_network_constructor_type(
                &args[0],
                &network_cidr_type(),
                container,
                variables,
                functions,
                message_fields,
            )
        }
        Expr::Call { name, args } if name == "ip" && args.len() == 1 => {
            infer_network_constructor_type(
                &args[0],
                &network_ip_type(),
                container,
                variables,
                functions,
                message_fields,
            )
        }
        Expr::Call { name, args }
            if matches!(name.as_str(), "ip.isCanonical" | "isIP") && args.len() == 1 =>
        {
            Type::Bool
        }
        Expr::Call { name, args } if name == "optional.none" && args.is_empty() => {
            optional_type(Type::TypeParam("_optional_none".to_owned()))
        }
        Expr::Call { name, args }
            if matches!(name.as_str(), "optional.of" | "optional.ofNonZeroValue")
                && args.len() == 1 =>
        {
            optional_type(infer_type(
                &args[0],
                container,
                variables,
                functions,
                message_fields,
            ))
        }
        Expr::Call { name, args } if name == "optional.unwrap" && args.len() == 1 => {
            infer_optional_unwrap_result(infer_type(
                &args[0],
                container,
                variables,
                functions,
                message_fields,
            ))
        }
        Expr::Call { name, args } => {
            infer_declared_call_type(name, args, container, variables, functions, message_fields)
                .unwrap_or(Type::Dyn)
        }
        Expr::Ident(_) | Expr::AbsoluteIdent(_) => Type::Dyn,
        Expr::OptionalListElement(_)
        | Expr::OptionalMapEntryKey(_)
        | Expr::OptionalMessageField(_)
        | Expr::OptionalIndexSelector(_) => Type::Dyn,
    }
}

fn infer_declared_path_type(
    expr: &Expr,
    container: &str,
    variables: &BTreeMap<String, Type>,
) -> Option<Type> {
    let (absolute, path) = declared_path(expr)?;
    lookup_declared_path_type(&path, absolute, container, variables).cloned()
}

fn lookup_declared_path_type<'a>(
    path: &str,
    absolute: bool,
    container: &str,
    variables: &'a BTreeMap<String, Type>,
) -> Option<&'a Type> {
    if absolute {
        return variables.get(path);
    }
    namespace_candidates(container, path)
        .into_iter()
        .find_map(|candidate| variables.get(&candidate))
}

fn infer_type_denotation(expr: &Expr) -> Option<Type> {
    let (_, path) = declared_path(expr)?;
    type_denotation_target(&path).map(|target| Type::Type(Box::new(target)))
}

fn type_denotation_target(name: &str) -> Option<Type> {
    // CEL predeclares type denotations as ordinary identifiers once no local,
    // activation, or type_env declaration shadows the name. Their runtime
    // value is monomorphic, but checked.proto records the denoted target type.
    let target = match name {
        "bool" => Type::Bool,
        "int" => Type::Int,
        "uint" => Type::Uint,
        "double" => Type::Double,
        "null_type" => Type::Null,
        "string" => Type::String,
        "bytes" => Type::Bytes,
        "list" => Type::List(Box::new(Type::Dyn)),
        "map" => Type::Map(Box::new(Type::Dyn), Box::new(Type::Dyn)),
        "type" => Type::Dyn,
        "optional_type" => optional_type(Type::Dyn),
        "google.protobuf.Duration" => Type::WellKnown("duration".to_owned()),
        "google.protobuf.Timestamp" => Type::WellKnown("timestamp".to_owned()),
        "net.CIDR" => network_cidr_type(),
        "net.IP" => network_ip_type(),
        _ => return None,
    };
    Some(target)
}

fn standard_conversion_result_type(name: &str) -> Option<Type> {
    // Standard conversion functions have monomorphic result types even though
    // their accepted argument overloads differ by input type. Recording those
    // results keeps checked type maps precise inside macro-generated
    // comprehensions before the full overload checker is available.
    let ty = match name {
        "bool" => Type::Bool,
        "bytes" => Type::Bytes,
        "double" => Type::Double,
        "duration" => Type::WellKnown("duration".to_owned()),
        "int" => Type::Int,
        "string" => Type::String,
        "timestamp" => Type::WellKnown("timestamp".to_owned()),
        "uint" => Type::Uint,
        _ => return None,
    };
    Some(ty)
}

fn infer_conformance_enum_constant_type(expr: &Expr, container: &str) -> Option<Type> {
    let (absolute, path) = declared_path(expr)?;
    conformance_enum_constant_name(&path, absolute, container).map(|_| Type::Int)
}

fn conformance_enum_constant_name(path: &str, absolute: bool, container: &str) -> Option<String> {
    // Until descriptor-backed enum declarations exist, mirror the conformance
    // TestAllTypes enum constants that the evaluator already supports. CEL's
    // checked type model treats protobuf enum constants as ints.
    if absolute {
        return is_conformance_enum_constant_name(path).then(|| path.to_owned());
    }
    namespace_candidates(container, path)
        .into_iter()
        .find(|candidate| is_conformance_enum_constant_name(candidate))
}

fn is_conformance_enum_constant_name(name: &str) -> bool {
    let Some((enum_name, constant)) = name.rsplit_once('.') else {
        return false;
    };
    matches!(
        (enum_name, constant),
        (
            "cel.expr.conformance.proto2.GlobalEnum" | "cel.expr.conformance.proto3.GlobalEnum",
            "GOO" | "GAR" | "GAZ"
        ) | (
            "cel.expr.conformance.proto2.TestAllTypes.NestedEnum"
                | "cel.expr.conformance.proto3.TestAllTypes.NestedEnum",
            "FOO" | "BAR" | "BAZ"
        )
    )
}

fn declared_path(expr: &Expr) -> Option<(bool, String)> {
    match expr {
        Expr::Ident(name) => Some((false, name.clone())),
        Expr::AbsoluteIdent(name) => Some((true, name.clone())),
        Expr::Select { target, field } => {
            let (absolute, mut path) = declared_path(target)?;
            path.push('.');
            path.push_str(field);
            Some((absolute, path))
        }
        _ => None,
    }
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

fn infer_list_type(
    values: &[Expr],
    container: &str,
    variables: &BTreeMap<String, Type>,
    functions: &BTreeMap<String, FunctionDecl>,
    message_fields: &BTreeMap<String, BTreeMap<String, Type>>,
) -> Type {
    let mut element_types = values
        .iter()
        .map(|expr| match expr {
            Expr::OptionalListElement(value) => infer_optional_aggregate_value_type(
                value,
                container,
                variables,
                functions,
                message_fields,
            ),
            expr => infer_type(expr, container, variables, functions, message_fields),
        })
        .peekable();
    let element_type = if element_types.peek().is_some() {
        infer_homogeneous_type(element_types)
    } else {
        Type::TypeParam("_empty_list".to_owned())
    };
    Type::List(Box::new(element_type))
}

fn infer_optional_aggregate_value_type(
    value: &Expr,
    container: &str,
    variables: &BTreeMap<String, Type>,
    functions: &BTreeMap<String, FunctionDecl>,
    message_fields: &BTreeMap<String, BTreeMap<String, Type>>,
) -> Type {
    // Optional aggregate entries contribute their present value type to the
    // containing list or map. The optional wrapper controls entry presence; it
    // is not part of the aggregate's element/value type.
    optional_parameter(&infer_type(
        value,
        container,
        variables,
        functions,
        message_fields,
    ))
    .cloned()
    .unwrap_or(Type::Dyn)
}

fn infer_declared_call_type(
    name: &str,
    args: &[Expr],
    container: &str,
    variables: &BTreeMap<String, Type>,
    functions: &BTreeMap<String, FunctionDecl>,
    message_fields: &BTreeMap<String, BTreeMap<String, Type>>,
) -> Option<Type> {
    infer_declared_function_result_type(
        name,
        args.iter()
            .map(|arg| infer_type(arg, container, variables, functions, message_fields))
            .collect(),
        functions,
        false,
    )
}

fn infer_declared_receiver_call_type(
    target: &Expr,
    name: &str,
    args: &[Expr],
    container: &str,
    variables: &BTreeMap<String, Type>,
    functions: &BTreeMap<String, FunctionDecl>,
    message_fields: &BTreeMap<String, BTreeMap<String, Type>>,
) -> Option<Type> {
    let mut actual_types = Vec::with_capacity(args.len() + 1);
    actual_types.push(infer_type(
        target,
        container,
        variables,
        functions,
        message_fields,
    ));
    actual_types.extend(
        args.iter()
            .map(|arg| infer_type(arg, container, variables, functions, message_fields)),
    );
    infer_declared_function_result_type(name, actual_types, functions, true)
}

fn infer_declared_function_result_type(
    name: &str,
    actual_types: Vec<Type>,
    functions: &BTreeMap<String, FunctionDecl>,
    receiver: bool,
) -> Option<Type> {
    let decl = functions.get(name)?;
    let mut matched_results = Vec::new();

    for overload in decl.overloads() {
        if overload.is_instance_function() != receiver {
            continue;
        }
        if overload.params().len() != actual_types.len() {
            continue;
        }
        let mut substitutions = BTreeMap::new();
        let matches = overload
            .params()
            .iter()
            .zip(&actual_types)
            .all(|(expected, actual)| match_declared_type(expected, actual, &mut substitutions));
        if matches {
            matched_results.push(instantiate_type(overload.result_type(), &substitutions));
        }
    }

    (!matched_results.is_empty()).then(|| infer_homogeneous_type(matched_results))
}

fn infer_receiver_call_type(
    target: &Expr,
    name: &str,
    args: &[Expr],
    container: &str,
    variables: &BTreeMap<String, Type>,
    functions: &BTreeMap<String, FunctionDecl>,
    message_fields: &BTreeMap<String, BTreeMap<String, Type>>,
) -> Type {
    if let Some(ty) = infer_declared_receiver_call_type(
        target,
        name,
        args,
        container,
        variables,
        functions,
        message_fields,
    ) {
        return ty;
    }
    if let Some(qualified_name) = qualified_receiver_call_name(target, name) {
        match qualified_name.as_str() {
            "strings.quote" if args.len() == 1 => {
                // The strings extension's quote helper always returns the CEL
                // source spelling of a string literal. Argument validation
                // remains in the evaluator until overload checking is complete.
                return Type::String;
            }
            "base64.encode" if args.len() == 1 => return Type::String,
            "base64.decode" if args.len() == 1 => return Type::Bytes,
            "lists.range" if args.len() == 1 => return Type::List(Box::new(Type::Int)),
            "regex.extract" if args.len() == 2 => return optional_type(Type::String),
            "regex.extractAll" if args.len() == 2 => {
                return Type::List(Box::new(Type::String));
            }
            "regex.replace" if args.len() == 3 || args.len() == 4 => return Type::String,
            "sets.contains" | "sets.equivalent" | "sets.intersects" if args.len() == 2 => {
                return Type::Bool;
            }
            "proto.hasExt" if args.len() == 2 => {
                // The protos extension presence helper is a predicate over a
                // message and extension field reference. Exact extension
                // value typing remains descriptor-backed future work, but the
                // presence result is always bool.
                return Type::Bool;
            }
            "proto.getExt" if args.len() == 2 => {
                // The native checker does not have a descriptor-backed
                // extension registry yet. This mirrors the pinned cel-spec
                // proto2 extension field types so promoted conformance cases
                // can carry checked result metadata without treating the table
                // as general protobuf reflection.
                if let Some(ty) = conformance_proto2_extension_type(&args[1], container) {
                    return ty;
                }
            }
            "ip.isCanonical" if args.len() == 1 => return Type::Bool,
            "math.greatest" | "math.least" => {
                return infer_math_extremum_type(
                    args,
                    container,
                    variables,
                    functions,
                    message_fields,
                );
            }
            name if name.starts_with("math.") => {
                return infer_math_call_type(
                    name,
                    args,
                    container,
                    variables,
                    functions,
                    message_fields,
                );
            }
            _ => {}
        }
    }

    let target_type = infer_type(target, container, variables, functions, message_fields);
    match (&target_type, name) {
        (Type::String | Type::Bytes | Type::List(_) | Type::Map(_, _), "size")
            if args.is_empty() =>
        {
            Type::Int
        }
        // JSON WKT field types keep their WellKnown names in the checker so
        // the runtime decoder can dispatch correctly.  Accept size() on their
        // semantic container equivalents:
        //   WellKnown("list_value") ≡ list(dyn)
        //   WellKnown("struct")     ≡ map(string, dyn)
        //   WellKnown("value")      ≡ dyn (any JSON value)
        (Type::WellKnown(wkt), "size")
            if args.is_empty() && matches!(wkt.as_str(), "list_value" | "struct" | "value") =>
        {
            Type::Int
        }
        (Type::String, "startsWith" | "endsWith" | "contains" | "matches") => Type::Bool,
        (
            Type::String,
            "charAt" | "lowerAscii" | "upperAscii" | "replace" | "substring" | "trim" | "reverse",
        ) => Type::String,
        (Type::String, "indexOf" | "lastIndexOf") => Type::Int,
        (Type::String, "split") => Type::List(Box::new(Type::String)),
        (Type::String, "format") if args.len() == 1 => Type::String,
        (Type::List(_), "slice") if args.len() == 2 => target_type.clone(),
        (Type::List(_), "reverse") if args.is_empty() => target_type.clone(),
        (Type::List(_), "distinct" | "sort") if args.is_empty() => target_type.clone(),
        (Type::List(_), "sortBy") if args.len() == 2 => target_type.clone(),
        (Type::List(element), "flatten") if args.len() <= 1 => {
            infer_flattened_list_type(element.as_ref(), args)
        }
        (target, "family") if is_network_ip_type(target) => Type::Int,
        (
            target,
            "isUnspecified"
            | "isLoopback"
            | "isGlobalUnicast"
            | "isLinkLocalMulticast"
            | "isLinkLocalUnicast",
        ) if is_network_ip_type(target) => Type::Bool,
        (target, "containsIP" | "containsCIDR") if is_network_cidr_type(target) => Type::Bool,
        (target, "ip") if is_network_cidr_type(target) => network_ip_type(),
        (target, "masked") if is_network_cidr_type(target) => network_cidr_type(),
        (target, "prefixLength") if is_network_cidr_type(target) => Type::Int,
        (Type::List(element), "first" | "last") if args.is_empty() => {
            optional_type(element.as_ref().clone())
        }
        (Type::List(element), "unwrapOpt") if args.is_empty() => optional_parameter(element)
            .map(|parameter| Type::List(Box::new(parameter.clone())))
            .unwrap_or(Type::Dyn),
        (Type::List(_), "join") if args.len() <= 1 => Type::String,
        (target, "hasValue") if args.is_empty() && optional_parameter(target).is_some() => {
            Type::Bool
        }
        (target, "value") if args.is_empty() => {
            optional_parameter(target).cloned().unwrap_or(Type::Dyn)
        }
        (target, "or") if args.len() == 1 && optional_parameter(target).is_some() => unify_type(
            target_type.clone(),
            infer_type(&args[0], container, variables, functions, message_fields),
        ),
        (target, "orValue") if args.len() == 1 => optional_parameter(target)
            .map(|parameter| {
                unify_type(
                    parameter.clone(),
                    infer_type(&args[0], container, variables, functions, message_fields),
                )
            })
            .unwrap_or(Type::Dyn),
        (target, "optMap") if optional_parameter(target).is_some() => {
            infer_optional_map_receiver_type(
                target,
                args,
                container,
                variables,
                functions,
                message_fields,
                false,
            )
        }
        (target, "optFlatMap") if optional_parameter(target).is_some() => {
            infer_optional_map_receiver_type(
                target,
                args,
                container,
                variables,
                functions,
                message_fields,
                true,
            )
        }
        (_, "map") => infer_map_macro_type(
            &target_type,
            args,
            container,
            variables,
            functions,
            message_fields,
        ),
        (_, "transformMapEntry") => infer_transform_map_entry_type(
            &target_type,
            args,
            container,
            variables,
            functions,
            message_fields,
        ),
        _ => Type::Dyn,
    }
}

fn infer_flattened_list_type(element: &Type, args: &[Expr]) -> Type {
    let depth = match args {
        [] => Some(1),
        [Expr::Literal(Value::Int(depth))] if *depth >= 0 => Some(*depth),
        [_] => None,
        _ => return Type::Dyn,
    };
    let Some(depth) = depth else {
        return Type::List(Box::new(Type::Dyn));
    };
    if depth == 0 {
        return Type::List(Box::new(element.clone()));
    }
    match element {
        Type::List(nested) => infer_flattened_list_element_type(nested.as_ref(), depth - 1),
        Type::Dyn => Type::List(Box::new(Type::Dyn)),
        other => Type::List(Box::new(other.clone())),
    }
}

fn infer_flattened_list_element_type(element: &Type, depth: i64) -> Type {
    if depth == 0 {
        return Type::List(Box::new(element.clone()));
    }
    match element {
        Type::List(nested) => infer_flattened_list_element_type(nested.as_ref(), depth - 1),
        Type::Dyn => Type::List(Box::new(Type::Dyn)),
        other => Type::List(Box::new(other.clone())),
    }
}

fn infer_optional_map_receiver_type(
    target_type: &Type,
    args: &[Expr],
    container: &str,
    variables: &BTreeMap<String, Type>,
    functions: &BTreeMap<String, FunctionDecl>,
    message_fields: &BTreeMap<String, BTreeMap<String, Type>>,
    flat_map: bool,
) -> Type {
    let (var, body) = match args {
        [Expr::Ident(var), body] => (var, body),
        _ => return Type::Dyn,
    };
    let Some(parameter) = optional_parameter(target_type) else {
        return Type::Dyn;
    };
    // `optMap` and `optFlatMap` introduce a lexical payload variable scoped to
    // the transform body, mirroring the evaluator's macro-like optional
    // receiver behavior without general overload inference.
    let mut scoped_variables = variables.clone();
    scoped_variables.insert(var.clone(), parameter.clone());
    let body_type = infer_type(
        body,
        container,
        &scoped_variables,
        functions,
        message_fields,
    );
    if flat_map {
        if optional_parameter(&body_type).is_some() {
            body_type
        } else {
            Type::Dyn
        }
    } else {
        optional_type(body_type)
    }
}

fn infer_optional_unwrap_result(list_type: Type) -> Type {
    match list_type {
        Type::List(element) => optional_parameter(&element)
            .map(|parameter| Type::List(Box::new(parameter.clone())))
            .unwrap_or(Type::Dyn),
        _ => Type::Dyn,
    }
}

fn infer_transform_map_entry_type(
    target_type: &Type,
    args: &[Expr],
    container: &str,
    variables: &BTreeMap<String, Type>,
    functions: &BTreeMap<String, FunctionDecl>,
    message_fields: &BTreeMap<String, BTreeMap<String, Type>>,
) -> Type {
    let (key_var, value_var, transform) = match args {
        [key_var, value_var, transform] | [key_var, value_var, _, transform] => {
            (key_var, value_var, transform)
        }
        _ => return Type::Dyn,
    };
    let (Some(key_var), Some(value_var)) =
        (macro_variable_name(key_var), macro_variable_name(value_var))
    else {
        return Type::Dyn;
    };
    let mut scoped_variables = variables.clone();
    add_comprehension_iteration_types(key_var, Some(value_var), target_type, &mut scoped_variables);
    match infer_type(
        transform,
        container,
        &scoped_variables,
        functions,
        message_fields,
    ) {
        Type::Map(key, value) => Type::Map(key, value),
        _ => Type::Dyn,
    }
}

fn qualified_receiver_call_name(target: &Expr, name: &str) -> Option<String> {
    let (absolute, path) = declared_path(target)?;
    (!absolute).then(|| format!("{path}.{name}"))
}

fn infer_math_extremum_type(
    args: &[Expr],
    container: &str,
    variables: &BTreeMap<String, Type>,
    functions: &BTreeMap<String, FunctionDecl>,
    message_fields: &BTreeMap<String, BTreeMap<String, Type>>,
) -> Type {
    // The math extension extrema helpers return the same numeric domain as
    // their homogeneous scalar inputs, or the element domain for list input.
    // Mixed-domain extrema stay dyn until the checker has full overload
    // resolution for cross-type numeric comparison rules.
    let mut inferred = args.iter().map(|arg| {
        let arg_type = infer_type(arg, container, variables, functions, message_fields);
        match arg_type {
            Type::List(element) => *element,
            other => other,
        }
    });
    let Some(first) = inferred.next() else {
        return Type::Dyn;
    };
    inferred
        .try_fold(first, |acc, ty| (acc == ty).then_some(acc))
        .filter(|ty| matches!(ty, Type::Int | Type::Uint | Type::Double))
        .unwrap_or(Type::Dyn)
}

fn infer_math_call_type(
    name: &str,
    args: &[Expr],
    container: &str,
    variables: &BTreeMap<String, Type>,
    functions: &BTreeMap<String, FunctionDecl>,
    message_fields: &BTreeMap<String, BTreeMap<String, Type>>,
) -> Type {
    let arg_types = args
        .iter()
        .map(|arg| infer_type(arg, container, variables, functions, message_fields))
        .collect::<Vec<_>>();
    match (name, arg_types.as_slice()) {
        ("math.ceil" | "math.floor" | "math.round" | "math.trunc", [Type::Double]) => Type::Double,
        ("math.isInf" | "math.isNaN" | "math.isFinite", [Type::Double]) => Type::Bool,
        ("math.abs" | "math.sign", [ty]) if is_math_numeric_type(ty) => ty.clone(),
        ("math.sqrt", [ty]) if is_math_numeric_type(ty) => Type::Double,
        ("math.bitAnd" | "math.bitOr" | "math.bitXor", [Type::Int, Type::Int]) => Type::Int,
        ("math.bitAnd" | "math.bitOr" | "math.bitXor", [Type::Uint, Type::Uint]) => Type::Uint,
        ("math.bitNot", [Type::Int]) => Type::Int,
        ("math.bitNot", [Type::Uint]) => Type::Uint,
        ("math.bitShiftLeft" | "math.bitShiftRight", [Type::Int, Type::Int]) => Type::Int,
        ("math.bitShiftLeft" | "math.bitShiftRight", [Type::Uint, Type::Int]) => Type::Uint,
        _ => Type::Dyn,
    }
}

fn is_math_numeric_type(ty: &Type) -> bool {
    matches!(ty, Type::Int | Type::Uint | Type::Double)
}

fn infer_network_constructor_type(
    arg: &Expr,
    result: &Type,
    container: &str,
    variables: &BTreeMap<String, Type>,
    functions: &BTreeMap<String, FunctionDecl>,
    message_fields: &BTreeMap<String, BTreeMap<String, Type>>,
) -> Type {
    // CEL's network extension constructors accept strings. A dyn argument may
    // still evaluate to a string, so preserve the opaque result for string and
    // dyn inputs and fall back to dyn only when the static argument type is
    // known to be incompatible.
    match infer_type(arg, container, variables, functions, message_fields) {
        Type::String | Type::Dyn => result.clone(),
        _ => Type::Dyn,
    }
}

fn infer_map_macro_type(
    target_type: &Type,
    args: &[Expr],
    container: &str,
    variables: &BTreeMap<String, Type>,
    functions: &BTreeMap<String, FunctionDecl>,
    message_fields: &BTreeMap<String, BTreeMap<String, Type>>,
) -> Type {
    let (var, transform) = match args {
        [var, transform] => (var, transform),
        [var, _predicate, transform] => (var, transform),
        _ => return Type::Dyn,
    };
    let Some(var) = macro_variable_name(var) else {
        return Type::Dyn;
    };
    let Some(iteration_type) = single_var_iteration_type(target_type) else {
        return Type::Dyn;
    };

    // CEL receiver `map` introduces a lexical iteration variable scoped only
    // to the predicate/transform expression. Clone the current declaration
    // map so the surrounding environment stays unchanged.
    let mut scoped_variables = variables.clone();
    scoped_variables.insert(var.to_owned(), iteration_type);
    Type::List(Box::new(infer_type(
        transform,
        container,
        &scoped_variables,
        functions,
        message_fields,
    )))
}

fn macro_variable_name(expr: &Expr) -> Option<&str> {
    match expr {
        Expr::Ident(name) => Some(name),
        _ => None,
    }
}

fn single_var_iteration_type(target_type: &Type) -> Option<Type> {
    match target_type {
        Type::List(element) => Some((**element).clone()),
        // CEL map/filter macros with one variable iterate over map keys.
        Type::Map(key, _) => Some((**key).clone()),
        _ => None,
    }
}

struct ComprehensionTypeInput<'a> {
    iter_var: &'a str,
    iter_var2: Option<&'a str>,
    iter_range: &'a Expr,
    accu_var: &'a str,
    accu_init: &'a Expr,
    loop_step: &'a Expr,
    result: &'a Expr,
}

fn infer_comprehension_type(
    input: ComprehensionTypeInput<'_>,
    container: &str,
    variables: &BTreeMap<String, Type>,
    functions: &BTreeMap<String, FunctionDecl>,
    message_fields: &BTreeMap<String, BTreeMap<String, Type>>,
) -> Type {
    let range_type = infer_type(
        input.iter_range,
        container,
        variables,
        functions,
        message_fields,
    );
    let accu_init_type = infer_type(
        input.accu_init,
        container,
        variables,
        functions,
        message_fields,
    );
    let mut loop_variables = variables.clone();
    add_comprehension_iteration_types(
        input.iter_var,
        input.iter_var2,
        &range_type,
        &mut loop_variables,
    );
    loop_variables.insert(input.accu_var.to_owned(), accu_init_type.clone());
    let accu_type = unify_type(
        accu_init_type,
        infer_type(
            input.loop_step,
            container,
            &loop_variables,
            functions,
            message_fields,
        ),
    );

    let mut result_variables = variables.clone();
    result_variables.insert(input.accu_var.to_owned(), accu_type);
    infer_type(
        input.result,
        container,
        &result_variables,
        functions,
        message_fields,
    )
}

fn add_comprehension_iteration_types(
    iter_var: &str,
    iter_var2: Option<&str>,
    range_type: &Type,
    variables: &mut BTreeMap<String, Type>,
) {
    match (iter_var2, range_type) {
        (Some(value_var), Type::List(element)) => {
            variables.insert(iter_var.to_owned(), Type::Int);
            variables.insert(value_var.to_owned(), (**element).clone());
        }
        (Some(value_var), Type::Map(key, value)) => {
            variables.insert(iter_var.to_owned(), (**key).clone());
            variables.insert(value_var.to_owned(), (**value).clone());
        }
        (None, Type::List(element)) => {
            variables.insert(iter_var.to_owned(), (**element).clone());
        }
        (None, Type::Map(key, _)) => {
            variables.insert(iter_var.to_owned(), (**key).clone());
        }
        (Some(value_var), _) => {
            variables.insert(iter_var.to_owned(), Type::Dyn);
            variables.insert(value_var.to_owned(), Type::Dyn);
        }
        (None, _) => {
            variables.insert(iter_var.to_owned(), Type::Dyn);
        }
    }
}

fn infer_map_insert_type(
    args: &[Expr],
    container: &str,
    variables: &BTreeMap<String, Type>,
    functions: &BTreeMap<String, FunctionDecl>,
    message_fields: &BTreeMap<String, BTreeMap<String, Type>>,
) -> Type {
    match args {
        [map, key, value] => {
            let key_type = infer_type(key, container, variables, functions, message_fields);
            let value_type = infer_type(value, container, variables, functions, message_fields);
            merge_map_insert_result_type(
                infer_type(map, container, variables, functions, message_fields),
                key_type,
                value_type,
            )
        }
        [map, entries] => {
            let map_type = infer_type(map, container, variables, functions, message_fields);
            match infer_type(entries, container, variables, functions, message_fields) {
                Type::Map(key_type, value_type) => {
                    merge_map_insert_result_type(map_type, *key_type, *value_type)
                }
                _ => Type::Dyn,
            }
        }
        _ => Type::Dyn,
    }
}

fn merge_map_insert_result_type(map_type: Type, key_type: Type, value_type: Type) -> Type {
    match map_type {
        Type::Map(existing_key, existing_value) => Type::Map(
            Box::new(merge_map_insert_type(*existing_key, key_type)),
            Box::new(merge_map_insert_type(*existing_value, value_type)),
        ),
        _ => Type::Map(Box::new(key_type), Box::new(value_type)),
    }
}

fn merge_map_insert_type(existing: Type, inserted: Type) -> Type {
    if existing == Type::Dyn {
        inserted
    } else {
        unify_type(existing, inserted)
    }
}

fn match_declared_type(
    expected: &Type,
    actual: &Type,
    substitutions: &mut BTreeMap<String, Type>,
) -> bool {
    if let Type::TypeParam(name) = expected {
        let next = substitutions
            .remove(name)
            .map(|existing| unify_type(existing, actual.clone()))
            .unwrap_or_else(|| actual.clone());
        substitutions.insert(name.clone(), next);
        return true;
    }

    // Empty aggregate literals and unresolved comprehension-local values carry
    // checker-internal type parameters. They should not produce a no-overload
    // diagnostic when a concrete declared parameter can still constrain them.
    if expected == actual
        || matches!(expected, Type::Dyn)
        || matches!(actual, Type::Dyn | Type::TypeParam(_))
    {
        return true;
    }

    match (expected, actual) {
        (Type::List(expected), Type::List(actual)) => {
            match_declared_type(expected, actual, substitutions)
        }
        (Type::Map(expected_key, expected_value), Type::Map(actual_key, actual_value)) => {
            match_declared_type(expected_key, actual_key, substitutions)
                && match_declared_type(expected_value, actual_value, substitutions)
        }
        (Type::Type(expected), Type::Type(actual)) => {
            match_declared_type(expected, actual, substitutions)
        }
        (Type::Wrapper(expected), Type::Wrapper(actual)) => {
            match_declared_type(expected, actual, substitutions)
        }
        // CEL wrappers are nullable around primitive payloads, so declared
        // wrapper parameters can accept either the boxed primitive or null.
        (Type::Wrapper(expected), actual) if expected.as_ref() == actual => true,
        (expected, Type::Null) if is_nullable_type(expected) => true,
        (
            Type::Abstract {
                name: expected_name,
                parameters: expected_params,
            },
            Type::Abstract {
                name: actual_name,
                parameters: actual_params,
            },
        ) if expected_name == actual_name && expected_params.len() == actual_params.len() => {
            expected_params
                .iter()
                .zip(actual_params)
                .all(|(expected, actual)| match_declared_type(expected, actual, substitutions))
        }
        // Well-known types appear in two forms depending on whether the checker
        // resolved them from a WellKnownType proto enum (`WellKnown("timestamp")`)
        // or from a fully-qualified message name (`Message("google.protobuf.Timestamp")`).
        // Treat both forms as equivalent so that registry overloads declared with
        // the `WellKnown` form also match `Message`-form actuals (and vice versa).
        (expected, actual) if are_equivalent_wkt_forms(expected, actual) => true,
        _ => false,
    }
}

/// Returns `true` when `a` and `b` are the two syntactic forms of the same
/// well-known timestamp or duration type:
/// - `WellKnown("timestamp")` ≡ `Message("google.protobuf.Timestamp")`
/// - `WellKnown("duration")`  ≡ `Message("google.protobuf.Duration")`
///
/// The check is symmetric: either argument may be the `WellKnown` or the
/// `Message` form, and the comparison holds in both directions.
fn are_equivalent_wkt_forms(a: &Type, b: &Type) -> bool {
    (is_timestamp_like_type(a) && is_timestamp_like_type(b))
        || (is_duration_like_type(a) && is_duration_like_type(b))
}

fn instantiate_type(value: &Type, substitutions: &BTreeMap<String, Type>) -> Type {
    match value {
        Type::TypeParam(name) => substitutions
            .get(name)
            .cloned()
            .unwrap_or_else(|| Type::TypeParam(name.clone())),
        Type::List(element) => Type::List(Box::new(instantiate_type(element, substitutions))),
        Type::Map(key, value) => Type::Map(
            Box::new(instantiate_type(key, substitutions)),
            Box::new(instantiate_type(value, substitutions)),
        ),
        Type::Type(inner) => Type::Type(Box::new(instantiate_type(inner, substitutions))),
        Type::Wrapper(inner) => Type::Wrapper(Box::new(instantiate_type(inner, substitutions))),
        Type::Abstract { name, parameters } => Type::Abstract {
            name: name.clone(),
            parameters: parameters
                .iter()
                .map(|parameter| instantiate_type(parameter, substitutions))
                .collect(),
        },
        other => other.clone(),
    }
}

fn infer_value_type(value: &Value) -> Type {
    match value {
        Value::Null => Type::Null,
        Value::Bool(_) => Type::Bool,
        Value::Int(_) => Type::Int,
        Value::Uint(_) => Type::Uint,
        Value::Double(_) => Type::Double,
        Value::String(_) => Type::String,
        Value::Bytes(_) => Type::Bytes,
        Value::Enum { .. } => Type::Int,
        Value::List(values) if values.is_empty() => {
            Type::List(Box::new(Type::TypeParam("_empty_list".to_owned())))
        }
        Value::List(values) => Type::List(Box::new(infer_homogeneous_type(
            values.iter().map(infer_value_type),
        ))),
        Value::Map(entries) => Type::Map(
            Box::new(infer_homogeneous_type(
                entries.iter().map(|(key, _)| infer_value_type(key)),
            )),
            Box::new(infer_homogeneous_type(
                entries.iter().map(|(_, value)| infer_value_type(value)),
            )),
        ),
        Value::Object { type_name, .. } => Type::Message(type_name.clone()),
        Value::Timestamp { .. } => Type::WellKnown("timestamp".to_owned()),
        Value::Duration { .. } => Type::WellKnown("duration".to_owned()),
        Value::Ip(_) => network_ip_type(),
        Value::Cidr(_) => network_cidr_type(),
        Value::Optional(Some(value)) => optional_type(infer_value_type(value)),
        Value::Optional(None) => optional_type(Type::TypeParam("_optional_none".to_owned())),
        Value::Type(_) => Type::Type(Box::new(Type::Dyn)),
    }
}

fn infer_homogeneous_type(types: impl IntoIterator<Item = Type>) -> Type {
    types.into_iter().reduce(unify_type).unwrap_or(Type::Dyn)
}

fn unify_type(left: Type, right: Type) -> Type {
    if left == right {
        return left;
    }
    match (left, right) {
        (Type::TypeParam(_), other) | (other, Type::TypeParam(_)) => other,
        (Type::List(left), Type::List(right)) => Type::List(Box::new(unify_type(*left, *right))),
        (Type::Map(left_key, left_value), Type::Map(right_key, right_value)) => Type::Map(
            Box::new(unify_type(*left_key, *right_key)),
            Box::new(unify_type(*left_value, *right_value)),
        ),
        (Type::Type(left), Type::Type(right)) => {
            let inner = unify_type(*left, *right);
            if inner == Type::Dyn {
                Type::Dyn
            } else {
                Type::Type(Box::new(inner))
            }
        }
        (Type::Wrapper(left), Type::Wrapper(right)) => {
            let inner = unify_type(*left, *right);
            if inner == Type::Dyn {
                Type::Dyn
            } else {
                Type::Wrapper(Box::new(inner))
            }
        }
        // CEL wrapper types are nullable unions around primitive payloads. In
        // aggregate and ternary inference, combining a wrapper with its
        // primitive payload preserves the wider wrapper type.
        (Type::Wrapper(inner), other) | (other, Type::Wrapper(inner)) if *inner == other => {
            Type::Wrapper(inner)
        }
        (
            Type::Abstract {
                name: left_name,
                parameters: left_params,
            },
            Type::Abstract {
                name: right_name,
                parameters: right_params,
            },
        ) if left_name == right_name && left_params.len() == right_params.len() => Type::Abstract {
            name: left_name,
            parameters: left_params
                .into_iter()
                .zip(right_params)
                .map(|(left, right)| unify_type(left, right))
                .collect(),
        },
        (Type::Null, other) if is_nullable_type(&other) => other,
        (other, Type::Null) if is_nullable_type(&other) => other,
        (Type::Dyn, _) | (_, Type::Dyn) => Type::Dyn,
        _ => Type::Dyn,
    }
}

fn infer_binary_type(
    op: BinaryOp,
    left: &Expr,
    right: &Expr,
    container: &str,
    variables: &BTreeMap<String, Type>,
    functions: &BTreeMap<String, FunctionDecl>,
    message_fields: &BTreeMap<String, BTreeMap<String, Type>>,
) -> Type {
    match op {
        BinaryOp::Eq
        | BinaryOp::Ne
        | BinaryOp::Lt
        | BinaryOp::Le
        | BinaryOp::Gt
        | BinaryOp::Ge
        | BinaryOp::In
        | BinaryOp::Or
        | BinaryOp::And => Type::Bool,
        BinaryOp::Add => {
            let left_type = infer_type(left, container, variables, functions, message_fields);
            let right_type = infer_type(right, container, variables, functions, message_fields);
            if left_type == Type::String && right_type == Type::String {
                Type::String
            } else if let Some(numeric_type) =
                infer_unboxed_numeric_binary_type(&left_type, &right_type)
            {
                numeric_type
            } else {
                unify_type(left_type, right_type)
            }
        }
        BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Rem => {
            let left_type = infer_type(left, container, variables, functions, message_fields);
            let right_type = infer_type(right, container, variables, functions, message_fields);
            infer_unboxed_numeric_binary_type(&left_type, &right_type)
                .unwrap_or_else(|| unify_type(left_type, right_type))
        }
    }
}

fn validate_message_literal_fields(
    expr: &Expr,
    container: &str,
    message_fields: &BTreeMap<String, BTreeMap<String, Type>>,
) -> Result<()> {
    match expr {
        Expr::Literal(_) | Expr::Ident(_) | Expr::AbsoluteIdent(_) => Ok(()),
        Expr::List(values) => validate_message_literal_exprs(values, container, message_fields),
        Expr::OptionalListElement(value)
        | Expr::OptionalMapEntryKey(value)
        | Expr::OptionalMessageField(value)
        | Expr::OptionalIndexSelector(value) => {
            validate_message_literal_fields(value, container, message_fields)
        }
        Expr::Map(entries) => {
            for (key, value) in entries {
                validate_message_literal_fields(key, container, message_fields)?;
                validate_message_literal_fields(value, container, message_fields)?;
            }
            Ok(())
        }
        Expr::Message { type_name, fields } => {
            let qualified_type_name = qualify_type_name(type_name, container);
            for (field, value) in fields {
                if message_literal_type_has_known_fields(&qualified_type_name, message_fields)
                    && known_message_field_type(&qualified_type_name, field, message_fields)
                        .is_none()
                {
                    return Err(ErrorSet::check(format!("no_such_field: {field}")));
                }
                validate_message_literal_fields(value, container, message_fields)?;
            }
            Ok(())
        }
        Expr::Unary { expr, .. } => {
            validate_message_literal_fields(expr, container, message_fields)
        }
        Expr::Binary { left, right, .. } => {
            validate_message_literal_fields(left, container, message_fields)?;
            validate_message_literal_fields(right, container, message_fields)
        }
        Expr::Conditional {
            condition,
            then_expr,
            else_expr,
        } => {
            validate_message_literal_fields(condition, container, message_fields)?;
            validate_message_literal_fields(then_expr, container, message_fields)?;
            validate_message_literal_fields(else_expr, container, message_fields)
        }
        Expr::Index { target, index } => {
            validate_message_literal_fields(target, container, message_fields)?;
            validate_message_literal_fields(index, container, message_fields)
        }
        Expr::Select { target, .. } | Expr::OptionalSelect { target, .. } => {
            validate_message_literal_fields(target, container, message_fields)
        }
        Expr::Call { args, .. } => validate_message_literal_exprs(args, container, message_fields),
        Expr::ReceiverCall { target, args, .. } => {
            validate_message_literal_fields(target, container, message_fields)?;
            validate_message_literal_exprs(args, container, message_fields)
        }
        Expr::Comprehension {
            iter_range,
            accu_init,
            loop_condition,
            loop_step,
            result,
            ..
        } => {
            validate_message_literal_fields(iter_range, container, message_fields)?;
            validate_message_literal_fields(accu_init, container, message_fields)?;
            validate_message_literal_fields(loop_condition, container, message_fields)?;
            validate_message_literal_fields(loop_step, container, message_fields)?;
            validate_message_literal_fields(result, container, message_fields)
        }
    }
}

fn validate_message_literal_exprs(
    exprs: &[Expr],
    container: &str,
    message_fields: &BTreeMap<String, BTreeMap<String, Type>>,
) -> Result<()> {
    for expr in exprs {
        validate_message_literal_fields(expr, container, message_fields)?;
    }
    Ok(())
}

fn message_literal_type_has_known_fields(
    type_name: &str,
    message_fields: &BTreeMap<String, BTreeMap<String, Type>>,
) -> bool {
    message_fields.contains_key(type_name)
}

fn validate_declared_function_calls(
    expr: &Expr,
    container: &str,
    variables: &BTreeMap<String, Type>,
    functions: &BTreeMap<String, FunctionDecl>,
    message_fields: &BTreeMap<String, BTreeMap<String, Type>>,
) -> Result<()> {
    match expr {
        Expr::Literal(_) | Expr::Ident(_) | Expr::AbsoluteIdent(_) => Ok(()),
        Expr::List(values) => validate_declared_function_exprs(
            values,
            container,
            variables,
            functions,
            message_fields,
        ),
        Expr::OptionalListElement(value)
        | Expr::OptionalMapEntryKey(value)
        | Expr::OptionalMessageField(value)
        | Expr::OptionalIndexSelector(value) => {
            validate_declared_function_calls(value, container, variables, functions, message_fields)
        }
        Expr::Map(entries) => {
            for (key, value) in entries {
                validate_declared_function_calls(
                    key,
                    container,
                    variables,
                    functions,
                    message_fields,
                )?;
                validate_declared_function_calls(
                    value,
                    container,
                    variables,
                    functions,
                    message_fields,
                )?;
            }
            Ok(())
        }
        Expr::Message { fields, .. } => {
            for (_, value) in fields {
                validate_declared_function_calls(
                    value,
                    container,
                    variables,
                    functions,
                    message_fields,
                )?;
            }
            Ok(())
        }
        Expr::Unary { op, expr } => {
            validate_declared_function_calls(
                expr,
                container,
                variables,
                functions,
                message_fields,
            )?;
            if let Some(function) = logical_unary_operator_function_name(*op)
                .or_else(|| arithmetic_unary_operator_function_name(*op))
            {
                let actual_types = [infer_type(
                    expr,
                    container,
                    variables,
                    functions,
                    message_fields,
                )];
                validate_function_overload(function, &actual_types, functions, false)?;
            }
            Ok(())
        }
        Expr::Binary { op, left, right } => {
            validate_declared_function_calls(
                left,
                container,
                variables,
                functions,
                message_fields,
            )?;
            validate_declared_function_calls(
                right,
                container,
                variables,
                functions,
                message_fields,
            )?;
            if let Some(function) = arithmetic_operator_function_name(*op)
                .or_else(|| {
                    // Relation overload metadata already uses CEL checked.proto
                    // function names; validating those operators here keeps the
                    // checker from emitting references for statically impossible
                    // calls.
                    relation_function_name(*op)
                })
                .or_else(|| logical_binary_operator_function_name(*op))
                .or_else(|| equality_function_name(*op))
                .or_else(|| membership_function_name(*op))
            {
                let actual_types = [
                    infer_type(left, container, variables, functions, message_fields),
                    infer_type(right, container, variables, functions, message_fields),
                ];
                validate_function_overload(function, &actual_types, functions, false)?;
            }
            Ok(())
        }
        Expr::Conditional {
            condition,
            then_expr,
            else_expr,
        } => {
            validate_declared_function_exprs(
                [condition.as_ref(), then_expr.as_ref(), else_expr.as_ref()],
                container,
                variables,
                functions,
                message_fields,
            )?;
            // Ternary condition must be bool (or gradual). Then/else types are
            // unified by infer_type and are not constrained here.
            let condition_type =
                infer_type(condition, container, variables, functions, message_fields);
            let then_type = infer_type(then_expr, container, variables, functions, message_fields);
            let else_type = infer_type(else_expr, container, variables, functions, message_fields);
            validate_function_overload(
                "_?_:_",
                &[condition_type, then_type, else_type],
                functions,
                false,
            )
        }
        Expr::Index { target, index } => {
            validate_declared_function_exprs(
                [target.as_ref(), index.as_ref()],
                container,
                variables,
                functions,
                message_fields,
            )?;
            let actual_types = [
                infer_type(target, container, variables, functions, message_fields),
                infer_type(index, container, variables, functions, message_fields),
            ];
            validate_function_overload("_[_]", &actual_types, functions, false)
        }
        Expr::Select { target, .. } | Expr::OptionalSelect { target, .. } => {
            validate_declared_function_calls(
                target,
                container,
                variables,
                functions,
                message_fields,
            )
        }
        Expr::Call { name, args } => {
            validate_declared_function_exprs(
                args,
                container,
                variables,
                functions,
                message_fields,
            )?;
            let actual_types = args
                .iter()
                .map(|arg| infer_type(arg, container, variables, functions, message_fields))
                .collect::<Vec<_>>();
            validate_function_overload(name, &actual_types, functions, false)
        }
        Expr::ReceiverCall { target, name, args } => {
            validate_declared_function_calls(
                target,
                container,
                variables,
                functions,
                message_fields,
            )?;
            validate_declared_function_exprs(
                args,
                container,
                variables,
                functions,
                message_fields,
            )?;
            let mut actual_types = Vec::with_capacity(args.len() + 1);
            actual_types.push(infer_type(
                target,
                container,
                variables,
                functions,
                message_fields,
            ));
            actual_types.extend(
                args.iter()
                    .map(|arg| infer_type(arg, container, variables, functions, message_fields)),
            );
            // Qualified calls like `math.bitAnd(x, y)` are syntactically
            // receiver calls but semantically global calls under a dotted
            // name. Validate them against the global-overload tables using
            // the joined name and the argument list without the synthetic
            // module receiver.
            if let Some(qualified) = qualified_receiver_call_name(target, name) {
                let arg_types: Vec<Type> = actual_types[1..].to_vec();
                validate_function_overload(&qualified, &arg_types, functions, false)?;
            }
            validate_function_overload(name, &actual_types, functions, true)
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
        } => {
            validate_declared_function_exprs(
                [iter_range.as_ref(), accu_init.as_ref()],
                container,
                variables,
                functions,
                message_fields,
            )?;

            let range_type =
                infer_type(iter_range, container, variables, functions, message_fields);
            let accu_init_type =
                infer_type(accu_init, container, variables, functions, message_fields);
            let mut loop_variables = variables.clone();
            add_comprehension_iteration_types(
                iter_var,
                iter_var2.as_deref(),
                &range_type,
                &mut loop_variables,
            );
            loop_variables.insert(accu_var.to_owned(), accu_init_type.clone());

            validate_declared_function_exprs(
                [loop_condition.as_ref(), loop_step.as_ref()],
                container,
                &loop_variables,
                functions,
                message_fields,
            )?;

            let accu_type = unify_type(
                accu_init_type,
                infer_type(
                    loop_step,
                    container,
                    &loop_variables,
                    functions,
                    message_fields,
                ),
            );
            let mut result_variables = variables.clone();
            result_variables.insert(accu_var.to_owned(), accu_type);
            validate_declared_function_calls(
                result,
                container,
                &result_variables,
                functions,
                message_fields,
            )
        }
    }
}

fn validate_declared_function_exprs<'a>(
    exprs: impl IntoIterator<Item = &'a Expr>,
    container: &str,
    variables: &BTreeMap<String, Type>,
    functions: &BTreeMap<String, FunctionDecl>,
    message_fields: &BTreeMap<String, BTreeMap<String, Type>>,
) -> Result<()> {
    for expr in exprs {
        validate_declared_function_calls(expr, container, variables, functions, message_fields)?;
    }
    Ok(())
}

fn validate_function_overload(
    name: &str,
    actual_types: &[Type],
    functions: &BTreeMap<String, FunctionDecl>,
    receiver: bool,
) -> Result<()> {
    if let Some(decl) = functions.get(name) {
        if declared_function_has_matching_overload(decl, actual_types, receiver) {
            return Ok(());
        }
        return Err(no_matching_overload_error(name, actual_types));
    }
    validate_standard_function_overload(name, actual_types, receiver)
}

fn validate_standard_function_overload(
    name: &str,
    actual_types: &[Type],
    receiver: bool,
) -> Result<()> {
    // These are the first checker-owned standard overload families. Keep this
    // table small until the full standard-library overload registry is
    // represented as data and shared with checked metadata emission.
    if name == "size" && !standard_size_accepts_call(actual_types) {
        return Err(no_matching_overload_error(name, actual_types));
    }
    if receiver
        && is_standard_string_predicate(name)
        && !standard_string_predicate_accepts_call(actual_types)
    {
        return Err(no_matching_overload_error(name, actual_types));
    }
    if receiver
        && is_standard_time_accessor(name)
        && !standard_time_accessor_accepts_call(name, actual_types)
    {
        return Err(no_matching_overload_error(name, actual_types));
    }
    if receiver
        && is_strings_extension_integer_arg_method(name)
        && !standard_strings_extension_integer_arg_accepts_call(name, actual_types)
    {
        return Err(no_matching_overload_error(name, actual_types));
    }
    if receiver
        && is_strings_extension_string_arg_method(name)
        && !standard_strings_extension_string_arg_accepts_call(name, actual_types)
    {
        return Err(no_matching_overload_error(name, actual_types));
    }
    if receiver
        && is_strings_extension_format_method(name)
        && !standard_strings_extension_format_accepts_call(actual_types)
    {
        return Err(no_matching_overload_error(name, actual_types));
    }
    if receiver
        && is_strings_extension_join_method(name)
        && !standard_strings_extension_join_accepts_call(actual_types)
    {
        return Err(no_matching_overload_error(name, actual_types));
    }
    if receiver
        && is_lists_extension_receiver_method(name)
        && !standard_lists_extension_receiver_accepts_call(name, actual_types)
    {
        return Err(no_matching_overload_error(name, actual_types));
    }
    if !receiver
        && is_math_extension_bit_operation(name)
        && !standard_math_extension_bit_operation_accepts_call(name, actual_types)
    {
        return Err(no_matching_overload_error(name, actual_types));
    }
    if !receiver
        && is_math_extension_scalar_function(name)
        && !standard_math_extension_scalar_accepts_call(name, actual_types)
    {
        return Err(no_matching_overload_error(name, actual_types));
    }
    if !receiver
        && is_extension_qualified_function(name)
        && !standard_extension_qualified_accepts_call(name, actual_types)
    {
        return Err(no_matching_overload_error(name, actual_types));
    }
    if let Some(accepted) = standard_conversion_accepts_call(name, actual_types) {
        if !accepted {
            return Err(no_matching_overload_error(name, actual_types));
        }
    }
    if let Some(accepted) = standard_arithmetic_operator_accepts_call(name, actual_types) {
        if !accepted {
            return Err(no_matching_overload_error(name, actual_types));
        }
    }
    if let Some(accepted) = standard_relation_operator_accepts_call(name, actual_types) {
        if !accepted {
            return Err(no_matching_overload_error(name, actual_types));
        }
    }
    if let Some(accepted) = standard_logical_operator_accepts_call(name, actual_types) {
        if !accepted {
            return Err(no_matching_overload_error(name, actual_types));
        }
    }
    if let Some(accepted) = standard_unary_negation_accepts_call(name, actual_types) {
        if !accepted {
            return Err(no_matching_overload_error(name, actual_types));
        }
    }
    if let Some(accepted) = standard_equality_operator_accepts_call(name, actual_types) {
        if !accepted {
            return Err(no_matching_overload_error(name, actual_types));
        }
    }
    if let Some(accepted) = standard_membership_operator_accepts_call(name, actual_types) {
        if !accepted {
            return Err(no_matching_overload_error(name, actual_types));
        }
    }
    if let Some(accepted) = standard_index_operator_accepts_call(name, actual_types) {
        if !accepted {
            return Err(no_matching_overload_error(name, actual_types));
        }
    }
    if let Some(accepted) = standard_ternary_operator_accepts_call(name, actual_types) {
        if !accepted {
            return Err(no_matching_overload_error(name, actual_types));
        }
    }
    Ok(())
}

fn arithmetic_operator_function_name(op: BinaryOp) -> Option<&'static str> {
    match op {
        BinaryOp::Add => Some("_+_"),
        BinaryOp::Sub => Some("_-_"),
        BinaryOp::Mul => Some("_*_"),
        BinaryOp::Div => Some("_/_"),
        BinaryOp::Rem => Some("_%_"),
        _ => None,
    }
}

fn standard_arithmetic_operator_accepts_call(name: &str, actual_types: &[Type]) -> Option<bool> {
    if actual_types.iter().any(accepts_gradual_static_type) {
        return Some(true);
    }

    let accepts = match (name, actual_types) {
        ("_+_", [left, right]) => {
            standard_add_accepts_static_types(left, right)
                || infer_unboxed_numeric_binary_type(left, right).is_some()
        }
        ("_-_", [left, right]) => {
            standard_subtract_accepts_static_types(left, right)
                || infer_unboxed_numeric_binary_type(left, right).is_some()
        }
        ("_*_" | "_/_", [left, right]) => infer_unboxed_numeric_binary_type(left, right).is_some(),
        // Modulo is defined only for matching integer domains, not double.
        ("_%_", [left, right]) => infer_unboxed_integer_binary_type(left, right).is_some(),
        ("_+_", _) | ("_-_", _) | ("_*_", _) | ("_/_", _) | ("_%_", _) => false,
        _ => return None,
    };
    Some(accepts)
}

fn infer_unboxed_integer_binary_type(left: &Type, right: &Type) -> Option<Type> {
    let left = wrapper_inner_type(left).unwrap_or(left);
    let right = wrapper_inner_type(right).unwrap_or(right);
    (left == right && matches!(left, Type::Int | Type::Uint)).then(|| left.clone())
}

fn standard_add_accepts_static_types(left: &Type, right: &Type) -> bool {
    matches!(
        (left, right),
        (Type::String, Type::String) | (Type::Bytes, Type::Bytes) | (Type::List(_), Type::List(_))
    ) || (is_well_known_type(left, "timestamp") && is_well_known_type(right, "duration"))
        || (is_well_known_type(left, "duration") && is_well_known_type(right, "timestamp"))
        || (is_well_known_type(left, "duration") && is_well_known_type(right, "duration"))
}

fn standard_subtract_accepts_static_types(left: &Type, right: &Type) -> bool {
    (is_well_known_type(left, "timestamp") && is_well_known_type(right, "timestamp"))
        || (is_well_known_type(left, "timestamp") && is_well_known_type(right, "duration"))
        || (is_well_known_type(left, "duration") && is_well_known_type(right, "duration"))
}

fn standard_relation_operator_accepts_call(name: &str, actual_types: &[Type]) -> Option<bool> {
    let relation_operator = matches!(name, "_<_" | "_<=_" | "_>_" | "_>=_");
    if !relation_operator {
        return None;
    }
    let [left, right] = actual_types else {
        return Some(false);
    };
    if actual_types.iter().any(accepts_gradual_static_type) {
        return Some(true);
    }

    let left = wrapper_inner_type(left).unwrap_or(left);
    let right = wrapper_inner_type(right).unwrap_or(right);
    Some(
        standard_ordered_scalar_types_accept_call(left, right)
            || standard_ordered_well_known_types_accept_call(left, right)
            // Heterogeneous numeric relation overloads are accepted in the
            // default environment. If the feature is disabled,
            // validate_static_cross_type_numeric_comparisons rejects them
            // before this standard-overload table runs.
            || (numeric_domain(left).is_some() && numeric_domain(right).is_some()),
    )
}

fn standard_ordered_scalar_types_accept_call(left: &Type, right: &Type) -> bool {
    matches!(
        (left, right),
        (Type::Bool, Type::Bool) | (Type::String, Type::String) | (Type::Bytes, Type::Bytes)
    )
}

fn standard_ordered_well_known_types_accept_call(left: &Type, right: &Type) -> bool {
    (is_well_known_type(left, "timestamp") && is_well_known_type(right, "timestamp"))
        || (is_well_known_type(left, "duration") && is_well_known_type(right, "duration"))
}

fn standard_ternary_operator_accepts_call(name: &str, actual_types: &[Type]) -> Option<bool> {
    if name != "_?_:_" {
        return None;
    }
    let [condition, _then, _else] = actual_types else {
        return Some(false);
    };
    if accepts_gradual_static_type(condition) {
        return Some(true);
    }
    let condition = wrapper_inner_type(condition).unwrap_or(condition);
    Some(matches!(condition, Type::Bool))
}

fn standard_index_operator_accepts_call(name: &str, actual_types: &[Type]) -> Option<bool> {
    if name != "_[_]" {
        return None;
    }
    let [target, index] = actual_types else {
        return Some(false);
    };
    if actual_types.iter().any(accepts_gradual_static_type) {
        return Some(true);
    }
    let target = wrapper_inner_type(target).unwrap_or(target);
    let accepts = match target {
        Type::List(_) => {
            let index = wrapper_inner_type(index).unwrap_or(index);
            // Cel-go accepts int and uint indices into lists.
            matches!(index, Type::Int | Type::Uint)
        }
        Type::Map(key, _) => {
            let key = wrapper_inner_type(key).unwrap_or(key);
            let index = wrapper_inner_type(index).unwrap_or(index);
            accepts_gradual_static_type(key)
                || index == key
                || (numeric_domain(index).is_some() && numeric_domain(key).is_some())
        }
        // Abstract types (optionals etc.), well-known types (Struct/Value/
        // ListValue), and message types carry their own indexing semantics
        // handled by the runtime; defer rather than reject.
        Type::Abstract { .. } | Type::WellKnown(_) | Type::Message(_) => true,
        _ => false,
    };
    Some(accepts)
}

fn standard_membership_operator_accepts_call(name: &str, actual_types: &[Type]) -> Option<bool> {
    if name != "@in" {
        return None;
    }
    let [needle, haystack] = actual_types else {
        return Some(false);
    };
    if actual_types.iter().any(accepts_gradual_static_type) {
        return Some(true);
    }
    let needle = wrapper_inner_type(needle).unwrap_or(needle);
    let accepts = match haystack {
        Type::List(element) => {
            let element = wrapper_inner_type(element).unwrap_or(element);
            // Element-level equality follows the same default policy as the
            // standalone equality operator, so cross-numeric needles are
            // still admitted in the default environment.
            needle == element
                || matches!(element, Type::Dyn | Type::TypeParam(_))
                || (numeric_domain(needle).is_some() && numeric_domain(element).is_some())
        }
        Type::Map(key, _) => {
            let key = wrapper_inner_type(key).unwrap_or(key);
            needle == key
                || matches!(key, Type::Dyn | Type::TypeParam(_))
                || (numeric_domain(needle).is_some() && numeric_domain(key).is_some())
        }
        // `'sub' in 'haystack'` is a Rust-CEL substring shortcut preserved by
        // the runtime; defer to evaluation when both sides are strings.
        Type::String => matches!(needle, Type::String),
        _ => false,
    };
    Some(accepts)
}

fn standard_equality_operator_accepts_call(name: &str, actual_types: &[Type]) -> Option<bool> {
    let equality_operator = matches!(name, "_==_" | "_!=_");
    if !equality_operator {
        return None;
    }
    let [left, right] = actual_types else {
        return Some(false);
    };
    if actual_types.iter().any(accepts_gradual_static_type) {
        return Some(true);
    }

    // Null compares against any nullable type (wrappers, messages, well-known,
    // abstract types). Evaluate this BEFORE wrapper unwrapping so wrapper<X>
    // is still seen as nullable.
    if matches!(left, Type::Null) && is_nullable_type(right) {
        return Some(true);
    }
    if matches!(right, Type::Null) && is_nullable_type(left) {
        return Some(true);
    }

    // Aggregate, type-value, and well-known equality is left to runtime
    // dispatch — element/field types may broaden via dyn at runtime and
    // type values compare across distinct underlying type parameters.
    if matches!(
        left,
        Type::List(_)
            | Type::Map(_, _)
            | Type::Message(_)
            | Type::Abstract { .. }
            | Type::Type(_)
            | Type::WellKnown(_)
    ) || matches!(
        right,
        Type::List(_)
            | Type::Map(_, _)
            | Type::Message(_)
            | Type::Abstract { .. }
            | Type::Type(_)
            | Type::WellKnown(_)
    ) {
        return Some(true);
    }

    let left = wrapper_inner_type(left).unwrap_or(left);
    let right = wrapper_inner_type(right).unwrap_or(right);

    // Matching primitive types are always equality-comparable.
    if left == right {
        return Some(true);
    }
    // Cross-numeric equality follows the same default-on policy as relations.
    if numeric_domain(left).is_some() && numeric_domain(right).is_some() {
        return Some(true);
    }
    Some(false)
}

fn standard_unary_negation_accepts_call(name: &str, actual_types: &[Type]) -> Option<bool> {
    if name != "-_" {
        return None;
    }
    if actual_types.iter().any(accepts_gradual_static_type) {
        return Some(true);
    }
    let accepts = match actual_types {
        [value] => {
            let value = wrapper_inner_type(value).unwrap_or(value);
            matches!(value, Type::Int | Type::Double)
        }
        _ => false,
    };
    Some(accepts)
}

fn standard_logical_operator_accepts_call(name: &str, actual_types: &[Type]) -> Option<bool> {
    let logical_operator = matches!(name, "_&&_" | "_||_" | "!_");
    if !logical_operator {
        return None;
    }
    if actual_types.iter().any(accepts_gradual_static_type) {
        return Some(true);
    }
    let accepts = matches!(
        (name, actual_types),
        ("_&&_" | "_||_", [Type::Bool, Type::Bool]) | ("!_", [Type::Bool])
    );
    Some(accepts)
}

fn standard_size_accepts_call(actual_types: &[Type]) -> bool {
    // The three JSON WKT types carry WellKnown names rather than their
    // semantic CEL equivalents because the runtime decoder dispatches on
    // those names.  Accept them here with their semantic counterparts:
    //   WellKnown("value")      ≡ Dyn   (any JSON value)
    //   WellKnown("list_value") ≡ List  (JSON array)
    //   WellKnown("struct")     ≡ Map   (JSON object)
    if let [Type::WellKnown(name)] = actual_types {
        return matches!(name.as_str(), "value" | "list_value" | "struct");
    }
    matches!(
        actual_types,
        [Type::Dyn
            | Type::TypeParam(_)
            | Type::String
            | Type::Bytes
            | Type::List(_)
            | Type::Map(_, _)]
    )
}

fn is_standard_string_predicate(name: &str) -> bool {
    matches!(name, "contains" | "endsWith" | "matches" | "startsWith")
}

fn is_strings_extension_integer_arg_method(name: &str) -> bool {
    matches!(name, "charAt" | "substring" | "indexOf" | "lastIndexOf")
}

fn is_strings_extension_string_arg_method(name: &str) -> bool {
    matches!(name, "replace" | "split")
}

fn is_strings_extension_format_method(name: &str) -> bool {
    matches!(name, "format")
}

fn standard_strings_extension_format_accepts_call(actual_types: &[Type]) -> bool {
    // string.format(list) -> string
    let Some(receiver) = actual_types.first() else {
        return false;
    };
    if accepts_gradual_static_type(receiver) {
        return true;
    }
    if !matches!(receiver, Type::String) {
        return false;
    }
    match &actual_types[1..] {
        [arg] => accepts_gradual_static_type(arg) || matches!(arg, Type::List(_)),
        _ => false,
    }
}

fn is_strings_extension_join_method(name: &str) -> bool {
    matches!(name, "join")
}

fn is_extension_qualified_function(name: &str) -> bool {
    matches!(
        name,
        "regex.extract"
            | "regex.extractAll"
            | "regex.replace"
            | "sets.contains"
            | "sets.equivalent"
            | "sets.intersects"
            | "base64.encode"
            | "base64.decode"
            | "strings.quote"
            | "lists.range"
            | "proto.hasExt"
            | "proto.getExt"
            | "ip.isCanonical"
            | "optional.of"
            | "optional.ofNonZeroValue"
            | "optional.none"
    )
}

fn standard_extension_qualified_accepts_call(name: &str, actual_types: &[Type]) -> bool {
    if actual_types.iter().any(accepts_gradual_static_type) {
        return true;
    }
    let unwrapped: Vec<&Type> = actual_types
        .iter()
        .map(|ty| wrapper_inner_type(ty).unwrap_or(ty))
        .collect();
    let is_string = |ty: &Type| matches!(*ty, Type::String);
    let is_list = |ty: &Type| matches!(*ty, Type::List(_));
    match (name, unwrapped.as_slice()) {
        // regex.extract(string, string) -> optional<string>
        // regex.extractAll(string, string) -> list<string>
        ("regex.extract" | "regex.extractAll", [a, b]) => is_string(a) && is_string(b),
        // regex.replace(string, string, string [, int])
        ("regex.replace", [a, b, c]) => is_string(a) && is_string(b) && is_string(c),
        ("regex.replace", [a, b, c, Type::Int]) => is_string(a) && is_string(b) && is_string(c),
        // sets.* take (list, list)
        ("sets.contains" | "sets.equivalent" | "sets.intersects", [a, b]) => {
            is_list(a) && is_list(b)
        }
        // base64.encode(bytes) -> string ; base64.decode(string) -> bytes
        ("base64.encode", [Type::Bytes]) => true,
        ("base64.decode", [Type::String]) => true,
        // strings.quote(string) -> string
        ("strings.quote", [Type::String]) => true,
        // lists.range(int) -> list<int>
        ("lists.range", [Type::Int]) => true,
        // proto.hasExt(message, type<X>) -> bool — second arg must be a type.
        // proto.getExt has the same shape. We accept any message/abstract
        // shape on the first arg and require Type::Type or a checker
        // type value on the second.
        ("proto.hasExt" | "proto.getExt", [_, Type::Type(_)]) => true,
        // ip.isCanonical(string) -> bool
        ("ip.isCanonical", [Type::String]) => true,
        // optional.* are polymorphic constructors with fixed arity.
        ("optional.none", []) => true,
        ("optional.of" | "optional.ofNonZeroValue", [_]) => true,
        _ => false,
    }
}

fn is_math_extension_scalar_function(name: &str) -> bool {
    matches!(
        name,
        "math.abs"
            | "math.sign"
            | "math.ceil"
            | "math.floor"
            | "math.round"
            | "math.trunc"
            | "math.sqrt"
            | "math.isInf"
            | "math.isNaN"
            | "math.isFinite"
    )
}

fn standard_math_extension_scalar_accepts_call(name: &str, actual_types: &[Type]) -> bool {
    if actual_types.iter().any(accepts_gradual_static_type) {
        return true;
    }
    let unwrapped: Vec<&Type> = actual_types
        .iter()
        .map(|ty| wrapper_inner_type(ty).unwrap_or(ty))
        .collect();
    let is_numeric = |ty: &Type| matches!(*ty, Type::Int | Type::Uint | Type::Double);
    match (name, unwrapped.as_slice()) {
        // math.abs / math.sign / math.sqrt accept any numeric scalar.
        ("math.abs" | "math.sign" | "math.sqrt", [a]) => is_numeric(a),
        // math.ceil / floor / round / trunc require double.
        ("math.ceil" | "math.floor" | "math.round" | "math.trunc", [Type::Double]) => true,
        // math.isInf / isNaN / isFinite require double.
        ("math.isInf" | "math.isNaN" | "math.isFinite", [Type::Double]) => true,
        _ => false,
    }
}

fn is_math_extension_bit_operation(name: &str) -> bool {
    matches!(
        name,
        "math.bitAnd"
            | "math.bitOr"
            | "math.bitXor"
            | "math.bitNot"
            | "math.bitShiftLeft"
            | "math.bitShiftRight"
    )
}

fn standard_math_extension_bit_operation_accepts_call(name: &str, actual_types: &[Type]) -> bool {
    if actual_types.iter().any(accepts_gradual_static_type) {
        return true;
    }
    let unwrapped: Vec<&Type> = actual_types
        .iter()
        .map(|ty| wrapper_inner_type(ty).unwrap_or(ty))
        .collect();
    match (name, unwrapped.as_slice()) {
        ("math.bitNot", [a]) => matches!(a, Type::Int | Type::Uint),
        (
            "math.bitAnd" | "math.bitOr" | "math.bitXor",
            [Type::Int, Type::Int] | [Type::Uint, Type::Uint],
        ) => true,
        (
            "math.bitShiftLeft" | "math.bitShiftRight",
            [Type::Int, Type::Int] | [Type::Uint, Type::Int],
        ) => true,
        _ => false,
    }
}

fn is_lists_extension_receiver_method(name: &str) -> bool {
    // `reverse` is intentionally omitted because both strings and lists
    // ship a reverse method and the string overload is validated through
    // the string-receiver path; this list-only table would otherwise
    // reject `string.reverse()` calls.
    matches!(name, "slice" | "distinct" | "sort" | "flatten")
}

fn standard_lists_extension_receiver_accepts_call(name: &str, actual_types: &[Type]) -> bool {
    let Some(receiver) = actual_types.first() else {
        return false;
    };
    if accepts_gradual_static_type(receiver) {
        return true;
    }
    if !matches!(receiver, Type::List(_)) {
        return false;
    }
    let args = &actual_types[1..];
    let is_int_or_dyn = |t: &Type| accepts_gradual_static_type(t) || matches!(t, Type::Int);
    match (name, args) {
        // slice(int, int) -> list<T>
        ("slice", [a, b]) => is_int_or_dyn(a) && is_int_or_dyn(b),
        // distinct() | sort() -> list<T>
        ("distinct" | "sort", []) => true,
        // flatten() | flatten(int) -> list<...>
        ("flatten", []) => true,
        ("flatten", [a]) => is_int_or_dyn(a),
        _ => false,
    }
}

fn standard_strings_extension_join_accepts_call(actual_types: &[Type]) -> bool {
    // list<string>.join() | list<string>.join(string) -> string
    let Some(receiver) = actual_types.first() else {
        return false;
    };
    if accepts_gradual_static_type(receiver) {
        return true;
    }
    let receiver_is_string_list = matches!(
        receiver,
        Type::List(element) if matches!(element.as_ref(), Type::String | Type::Dyn | Type::TypeParam(_))
    );
    if !receiver_is_string_list {
        return false;
    }
    match &actual_types[1..] {
        [] => true,
        [arg] => accepts_gradual_static_type(arg) || matches!(arg, Type::String),
        _ => false,
    }
}

fn standard_strings_extension_string_arg_accepts_call(name: &str, actual_types: &[Type]) -> bool {
    let Some(receiver) = actual_types.first() else {
        return false;
    };
    if accepts_gradual_static_type(receiver) {
        return true;
    }
    if !matches!(receiver, Type::String) {
        return false;
    }
    let args = &actual_types[1..];
    let is_string_or_dyn = |t: &Type| accepts_gradual_static_type(t) || matches!(t, Type::String);
    let is_int_or_dyn = |t: &Type| accepts_gradual_static_type(t) || matches!(t, Type::Int);
    match (name, args) {
        ("replace", [a, b]) => is_string_or_dyn(a) && is_string_or_dyn(b),
        ("replace", [a, b, c]) => is_string_or_dyn(a) && is_string_or_dyn(b) && is_int_or_dyn(c),
        ("split", [a]) => is_string_or_dyn(a),
        ("split", [a, b]) => is_string_or_dyn(a) && is_int_or_dyn(b),
        _ => false,
    }
}

fn standard_strings_extension_integer_arg_accepts_call(name: &str, actual_types: &[Type]) -> bool {
    // Receiver-style call: types[0] is the receiver, rest are args.
    let Some(receiver) = actual_types.first() else {
        return false;
    };
    if accepts_gradual_static_type(receiver) {
        return true;
    }
    if !matches!(receiver, Type::String) {
        return false;
    }
    let args = &actual_types[1..];
    match (name, args) {
        // charAt(int)
        ("charAt", [arg]) => accepts_gradual_static_type(arg) || matches!(arg, Type::Int),
        // substring(int) | substring(int, int)
        ("substring", [arg]) => accepts_gradual_static_type(arg) || matches!(arg, Type::Int),
        ("substring", [a, b]) => {
            (accepts_gradual_static_type(a) || matches!(a, Type::Int))
                && (accepts_gradual_static_type(b) || matches!(b, Type::Int))
        }
        // indexOf(string) | indexOf(string, int)
        // lastIndexOf(string) | lastIndexOf(string, int)
        ("indexOf" | "lastIndexOf", [a]) => {
            accepts_gradual_static_type(a) || matches!(a, Type::String)
        }
        ("indexOf" | "lastIndexOf", [a, b]) => {
            (accepts_gradual_static_type(a) || matches!(a, Type::String))
                && (accepts_gradual_static_type(b) || matches!(b, Type::Int))
        }
        _ => false,
    }
}

fn is_standard_time_accessor(name: &str) -> bool {
    matches!(
        name,
        "getDate"
            | "getDayOfMonth"
            | "getDayOfWeek"
            | "getDayOfYear"
            | "getFullYear"
            | "getMonth"
            | "getHours"
            | "getMinutes"
            | "getSeconds"
            | "getMilliseconds"
    )
}

fn standard_time_accessor_accepts_call(name: &str, actual_types: &[Type]) -> bool {
    // Receiver-style time accessors take an optional timezone string. If the
    // receiver is gradual (dyn or a type parameter) the checker defers to
    // runtime dispatch.
    let receiver_dyn = actual_types
        .first()
        .is_some_and(accepts_gradual_static_type);
    if receiver_dyn {
        return true;
    }
    let timestamp_receiver = actual_types.first().is_some_and(is_timestamp_like_type);
    let duration_receiver = actual_types.first().is_some_and(is_duration_like_type);
    let duration_capable = matches!(
        name,
        "getHours" | "getMinutes" | "getSeconds" | "getMilliseconds"
    );

    if !(timestamp_receiver || (duration_capable && duration_receiver)) {
        return false;
    }

    match actual_types.len() {
        // No argument: receiver only.
        1 => true,
        // One argument: timezone string. Duration-only accessors do not accept
        // a timezone argument.
        2 => {
            if !timestamp_receiver {
                return false;
            }
            let tz = &actual_types[1];
            accepts_gradual_static_type(tz) || matches!(tz, Type::String)
        }
        _ => false,
    }
}

fn is_timestamp_like_type(value: &Type) -> bool {
    is_well_known_type(value, "timestamp")
        || matches!(value, Type::Message(name) if name == "google.protobuf.Timestamp")
}

fn is_duration_like_type(value: &Type) -> bool {
    is_well_known_type(value, "duration")
        || matches!(value, Type::Message(name) if name == "google.protobuf.Duration")
}

fn standard_string_predicate_accepts_call(actual_types: &[Type]) -> bool {
    match actual_types {
        // Dynamic receivers preserve CEL's gradual-typing behavior. The
        // evaluator still validates the concrete method and argument shape once
        // the unknown receiver is resolved or propagated.
        [Type::Dyn | Type::TypeParam(_), ..] => true,
        [Type::String, argument] => accepts_static_string_argument(argument),
        _ => false,
    }
}

fn accepts_static_string_argument(ty: &Type) -> bool {
    matches!(ty, Type::Dyn | Type::TypeParam(_) | Type::String)
}

fn standard_conversion_accepts_call(name: &str, actual_types: &[Type]) -> Option<bool> {
    let [actual] = actual_types else {
        return standard_conversion_result_type(name).map(|_| false);
    };
    if accepts_gradual_static_type(actual) {
        return standard_conversion_result_type(name).map(|_| true);
    }
    let accepts = match name {
        "bool" => matches!(actual, Type::Bool | Type::String),
        "bytes" => matches!(actual, Type::Bytes | Type::String),
        "double" => matches!(actual, Type::Double | Type::Int | Type::Uint | Type::String),
        "duration" => is_well_known_type(actual, "duration") || matches!(actual, Type::String),
        "int" => {
            matches!(actual, Type::Int | Type::Uint | Type::Double | Type::String)
                || is_well_known_type(actual, "timestamp")
                || is_well_known_type(actual, "duration")
        }
        "timestamp" => {
            is_well_known_type(actual, "timestamp") || matches!(actual, Type::Int | Type::String)
        }
        "uint" => matches!(actual, Type::Uint | Type::Int | Type::Double | Type::String),
        "string" => {
            matches!(
                actual,
                Type::String | Type::Bool | Type::Bytes | Type::Double | Type::Int | Type::Uint
            ) || is_well_known_type(actual, "timestamp")
                || is_well_known_type(actual, "duration")
                || is_network_ip_type(actual)
                || is_network_cidr_type(actual)
        }
        _ => return None,
    };
    Some(accepts)
}

fn accepts_gradual_static_type(ty: &Type) -> bool {
    matches!(ty, Type::Dyn | Type::TypeParam(_))
}

fn is_well_known_type(value: &Type, name: &str) -> bool {
    matches!(value, Type::WellKnown(actual) if actual == name)
}

fn no_matching_overload_error(name: &str, actual_types: &[Type]) -> ErrorSet {
    ErrorSet::check(format!(
        "found no matching overload for '{name}' applied to '({})'",
        format_declared_call_arg_types(actual_types)
    ))
}

fn declared_function_has_matching_overload(
    decl: &FunctionDecl,
    actual_types: &[Type],
    receiver: bool,
) -> bool {
    decl.overloads().iter().any(|overload| {
        if overload.is_instance_function() != receiver
            || overload.params().len() != actual_types.len()
        {
            return false;
        }
        let mut substitutions = BTreeMap::new();
        overload
            .params()
            .iter()
            .zip(actual_types)
            .all(|(expected, actual)| match_declared_type(expected, actual, &mut substitutions))
    })
}

fn format_declared_call_arg_types(actual_types: &[Type]) -> String {
    actual_types
        .iter()
        .map(format_declared_type)
        .collect::<Vec<_>>()
        .join(", ")
}

fn format_declared_type(value: &Type) -> String {
    match value {
        Type::Dyn | Type::TypeParam(_) => "dyn".to_owned(),
        Type::Bool => "bool".to_owned(),
        Type::Int => "int".to_owned(),
        Type::Uint => "uint".to_owned(),
        Type::Double => "double".to_owned(),
        Type::String => "string".to_owned(),
        Type::Bytes => "bytes".to_owned(),
        Type::Null => "null_type".to_owned(),
        Type::List(element) => format!("list<{}>", format_declared_type(element)),
        Type::Map(key, value) => format!(
            "map<{},{}>",
            format_declared_type(key),
            format_declared_type(value)
        ),
        Type::Type(inner) => format!("type<{}>", format_declared_type(inner)),
        Type::Wrapper(inner) => format!("wrapper<{}>", format_declared_type(inner)),
        Type::WellKnown(name) => name.clone(),
        Type::Message(name) => format!("message<{name}>"),
        Type::Abstract { name, parameters } => {
            let parameters = parameters
                .iter()
                .map(format_declared_type)
                .collect::<Vec<_>>()
                .join(",");
            format!("abstract<{name}:{parameters}>")
        }
    }
}

fn validate_static_cross_type_numeric_comparisons(
    expr: &Expr,
    container: &str,
    variables: &BTreeMap<String, Type>,
    functions: &BTreeMap<String, FunctionDecl>,
    message_fields: &BTreeMap<String, BTreeMap<String, Type>>,
) -> Result<()> {
    match expr {
        Expr::Literal(_) | Expr::Ident(_) | Expr::AbsoluteIdent(_) => Ok(()),
        Expr::List(values) => validate_static_cross_type_numeric_exprs(
            values,
            container,
            variables,
            functions,
            message_fields,
        ),
        Expr::OptionalListElement(value)
        | Expr::OptionalMapEntryKey(value)
        | Expr::OptionalMessageField(value)
        | Expr::OptionalIndexSelector(value) => validate_static_cross_type_numeric_comparisons(
            value,
            container,
            variables,
            functions,
            message_fields,
        ),
        Expr::Map(entries) => {
            for (key, value) in entries {
                validate_static_cross_type_numeric_comparisons(
                    key,
                    container,
                    variables,
                    functions,
                    message_fields,
                )?;
                validate_static_cross_type_numeric_comparisons(
                    value,
                    container,
                    variables,
                    functions,
                    message_fields,
                )?;
            }
            Ok(())
        }
        Expr::Message { fields, .. } => {
            for (_, value) in fields {
                validate_static_cross_type_numeric_comparisons(
                    value,
                    container,
                    variables,
                    functions,
                    message_fields,
                )?;
            }
            Ok(())
        }
        Expr::Unary { expr, .. } => validate_static_cross_type_numeric_comparisons(
            expr,
            container,
            variables,
            functions,
            message_fields,
        ),
        Expr::Binary { op, left, right } => {
            validate_static_cross_type_numeric_comparisons(
                left,
                container,
                variables,
                functions,
                message_fields,
            )?;
            validate_static_cross_type_numeric_comparisons(
                right,
                container,
                variables,
                functions,
                message_fields,
            )?;
            if let Some(function) = relation_function_name(*op) {
                let left_type = infer_type(left, container, variables, functions, message_fields);
                let right_type = infer_type(right, container, variables, functions, message_fields);
                if let (Some(left_domain), Some(right_domain)) =
                    (numeric_domain(&left_type), numeric_domain(&right_type))
                {
                    if left_domain != right_domain {
                        return Err(ErrorSet::check(format!(
                            "found no matching overload for '{function}' applied to '({left_domain}, {right_domain})'"
                        )));
                    }
                }
            }
            Ok(())
        }
        Expr::Conditional {
            condition,
            then_expr,
            else_expr,
        } => validate_static_cross_type_numeric_exprs(
            [condition.as_ref(), then_expr.as_ref(), else_expr.as_ref()],
            container,
            variables,
            functions,
            message_fields,
        ),
        Expr::Index { target, index } => validate_static_cross_type_numeric_exprs(
            [target.as_ref(), index.as_ref()],
            container,
            variables,
            functions,
            message_fields,
        ),
        Expr::Select { target, .. } | Expr::OptionalSelect { target, .. } => {
            validate_static_cross_type_numeric_comparisons(
                target,
                container,
                variables,
                functions,
                message_fields,
            )
        }
        Expr::Call { args, .. } => validate_static_cross_type_numeric_exprs(
            args,
            container,
            variables,
            functions,
            message_fields,
        ),
        Expr::ReceiverCall { target, args, .. } => {
            validate_static_cross_type_numeric_comparisons(
                target,
                container,
                variables,
                functions,
                message_fields,
            )?;
            validate_static_cross_type_numeric_exprs(
                args,
                container,
                variables,
                functions,
                message_fields,
            )
        }
        Expr::Comprehension {
            iter_range,
            accu_init,
            loop_condition,
            loop_step,
            result,
            ..
        } => validate_static_cross_type_numeric_exprs(
            [
                iter_range.as_ref(),
                accu_init.as_ref(),
                loop_condition.as_ref(),
                loop_step.as_ref(),
                result.as_ref(),
            ],
            container,
            variables,
            functions,
            message_fields,
        ),
    }
}

fn validate_static_cross_type_numeric_exprs<'a>(
    values: impl IntoIterator<Item = &'a Expr>,
    container: &str,
    variables: &BTreeMap<String, Type>,
    functions: &BTreeMap<String, FunctionDecl>,
    message_fields: &BTreeMap<String, BTreeMap<String, Type>>,
) -> Result<()> {
    for value in values {
        validate_static_cross_type_numeric_comparisons(
            value,
            container,
            variables,
            functions,
            message_fields,
        )?;
    }
    Ok(())
}

fn relation_function_name(op: BinaryOp) -> Option<&'static str> {
    match op {
        BinaryOp::Lt => Some("_<_"),
        BinaryOp::Le => Some("_<=_"),
        BinaryOp::Gt => Some("_>_"),
        BinaryOp::Ge => Some("_>=_"),
        _ => None,
    }
}

fn equality_function_name(op: BinaryOp) -> Option<&'static str> {
    match op {
        BinaryOp::Eq => Some("_==_"),
        BinaryOp::Ne => Some("_!=_"),
        _ => None,
    }
}

fn membership_function_name(op: BinaryOp) -> Option<&'static str> {
    match op {
        BinaryOp::In => Some("@in"),
        _ => None,
    }
}

fn logical_binary_operator_function_name(op: BinaryOp) -> Option<&'static str> {
    match op {
        BinaryOp::And => Some("_&&_"),
        BinaryOp::Or => Some("_||_"),
        _ => None,
    }
}

fn logical_unary_operator_function_name(op: ast::UnaryOp) -> Option<&'static str> {
    match op {
        ast::UnaryOp::Not => Some("!_"),
        ast::UnaryOp::Neg => None,
    }
}

fn arithmetic_unary_operator_function_name(op: ast::UnaryOp) -> Option<&'static str> {
    match op {
        ast::UnaryOp::Neg => Some("-_"),
        ast::UnaryOp::Not => None,
    }
}

fn numeric_domain(value: &Type) -> Option<&'static str> {
    match wrapper_inner_type(value).unwrap_or(value) {
        Type::Int => Some("int"),
        Type::Uint => Some("uint"),
        Type::Double => Some("double"),
        _ => None,
    }
}

fn infer_unboxed_numeric_binary_type(left: &Type, right: &Type) -> Option<Type> {
    // Arithmetic operators auto-unbox protobuf wrappers, so wrapper<int> + int
    // checks as int even though aggregate unification preserves wrapper<int>.
    let left = wrapper_inner_type(left).unwrap_or(left);
    let right = wrapper_inner_type(right).unwrap_or(right);
    (left == right && matches!(left, Type::Int | Type::Uint | Type::Double)).then(|| left.clone())
}

fn wrapper_inner_type(value: &Type) -> Option<&Type> {
    match value {
        Type::Wrapper(inner) => Some(inner),
        _ => None,
    }
}

const CONFORMANCE_PROTO2_TEST_ALL_TYPES: &str = "cel.expr.conformance.proto2.TestAllTypes";
const CONFORMANCE_PROTO2_TEST_ALL_TYPES_NESTED_MESSAGE: &str =
    "cel.expr.conformance.proto2.TestAllTypes.NestedMessage";
const CONFORMANCE_PROTO2_NESTED_TEST_ALL_TYPES: &str =
    "cel.expr.conformance.proto2.NestedTestAllTypes";
const CONFORMANCE_PROTO3_TEST_ALL_TYPES: &str = "cel.expr.conformance.proto3.TestAllTypes";
const CONFORMANCE_PROTO3_TEST_ALL_TYPES_NESTED_MESSAGE: &str =
    "cel.expr.conformance.proto3.TestAllTypes.NestedMessage";
const CONFORMANCE_PROTO3_NESTED_TEST_ALL_TYPES: &str =
    "cel.expr.conformance.proto3.NestedTestAllTypes";

fn infer_select_type(
    target_type: &Type,
    field: &str,
    message_fields: &BTreeMap<String, BTreeMap<String, Type>>,
) -> Type {
    match target_type {
        Type::Message(type_name) => {
            known_message_field_type(type_name, field, message_fields).unwrap_or(Type::Dyn)
        }
        _ => Type::Dyn,
    }
}

fn canonical_json_select_field_name(
    target_type: &Type,
    field: &str,
    message_fields: &BTreeMap<String, BTreeMap<String, Type>>,
) -> Option<String> {
    let Type::Message(type_name) = target_type else {
        return None;
    };
    canonical_json_field_name(type_name, field, message_fields)
}

fn canonical_json_field_name(
    type_name: &str,
    field: &str,
    message_fields: &BTreeMap<String, BTreeMap<String, Type>>,
) -> Option<String> {
    if known_message_field_type(type_name, field, message_fields).is_some() {
        return Some(field.to_owned());
    }
    let proto_name = proto_json_name_to_field_name(field);
    (proto_name != field
        && known_message_field_type(type_name, &proto_name, message_fields).is_some())
    .then_some(proto_name)
}

fn known_message_field_type(
    type_name: &str,
    field: &str,
    message_fields: &BTreeMap<String, BTreeMap<String, Type>>,
) -> Option<Type> {
    if let Some(fields) = message_fields.get(type_name) {
        return fields.get(field).cloned();
    }
    if type_name == CONFORMANCE_PROTO2_TEST_ALL_TYPES {
        if let Some(ty) = conformance_proto2_extension_field_type(field) {
            return Some(ty);
        }
    }
    if is_conformance_test_all_types(type_name) {
        return conformance_test_all_types_known_field_type(type_name, field);
    }
    if is_conformance_test_all_types_nested_message(type_name) {
        return conformance_test_all_types_nested_message_known_field_type(field);
    }
    if is_conformance_nested_test_all_types(type_name) {
        return conformance_nested_test_all_types_known_field_type(type_name, field);
    }
    None
}

fn proto_json_name_to_field_name(name: &str) -> String {
    // Protobuf's default JSON name is lowerCamelCase derived from the proto
    // field name. The current descriptor bridge does not carry explicit
    // json_name overrides yet, so this inverse covers the conformance fields
    // and descriptor-derived fields that use default JSON names.
    let mut field = String::with_capacity(name.len());
    for ch in name.chars() {
        if ch.is_ascii_uppercase() {
            if !field.is_empty() {
                field.push('_');
            }
            field.push(ch.to_ascii_lowercase());
        } else {
            field.push(ch);
        }
    }
    field
}

fn conformance_proto2_extension_type(expr: &Expr, container: &str) -> Option<Type> {
    let (absolute, path) = declared_path(expr)?;
    if absolute {
        return conformance_proto2_extension_field_type(&path);
    }
    namespace_candidates(container, &path)
        .into_iter()
        .find_map(|candidate| conformance_proto2_extension_field_type(&candidate))
}

fn conformance_proto2_extension_field_type(name: &str) -> Option<Type> {
    match name {
        "cel.expr.conformance.proto2.int32_ext"
        | "cel.expr.conformance.proto2.Proto2ExtensionScopedMessage.int64_ext" => Some(Type::Int),
        "cel.expr.conformance.proto2.nested_ext"
        | "cel.expr.conformance.proto2.test_all_types_ext"
        | "cel.expr.conformance.proto2.Proto2ExtensionScopedMessage.message_scoped_nested_ext" => {
            Some(Type::Message(CONFORMANCE_PROTO2_TEST_ALL_TYPES.to_owned()))
        }
        "cel.expr.conformance.proto2.nested_enum_ext"
        | "cel.expr.conformance.proto2.Proto2ExtensionScopedMessage.nested_enum_ext" => {
            Some(Type::Int)
        }
        "cel.expr.conformance.proto2.repeated_test_all_types"
        | "cel.expr.conformance.proto2.Proto2ExtensionScopedMessage.message_scoped_repeated_test_all_types" => {
            Some(Type::List(Box::new(Type::Message(
                CONFORMANCE_PROTO2_TEST_ALL_TYPES.to_owned(),
            ))))
        }
        _ => None,
    }
}

fn is_conformance_test_all_types(type_name: &str) -> bool {
    matches!(
        type_name,
        CONFORMANCE_PROTO2_TEST_ALL_TYPES | CONFORMANCE_PROTO3_TEST_ALL_TYPES
    )
}

fn is_conformance_test_all_types_nested_message(type_name: &str) -> bool {
    matches!(
        type_name,
        CONFORMANCE_PROTO2_TEST_ALL_TYPES_NESTED_MESSAGE
            | CONFORMANCE_PROTO3_TEST_ALL_TYPES_NESTED_MESSAGE
    )
}

fn is_conformance_nested_test_all_types(type_name: &str) -> bool {
    matches!(
        type_name,
        CONFORMANCE_PROTO2_NESTED_TEST_ALL_TYPES | CONFORMANCE_PROTO3_NESTED_TEST_ALL_TYPES
    )
}

fn nested_message_type_name_for_test_all_types(type_name: &str) -> &'static str {
    match type_name {
        CONFORMANCE_PROTO2_TEST_ALL_TYPES => CONFORMANCE_PROTO2_TEST_ALL_TYPES_NESTED_MESSAGE,
        CONFORMANCE_PROTO3_TEST_ALL_TYPES => CONFORMANCE_PROTO3_TEST_ALL_TYPES_NESTED_MESSAGE,
        _ => unreachable!("checked TestAllTypes type name"),
    }
}

fn nested_test_all_types_type_name_for_test_all_types(type_name: &str) -> &'static str {
    match type_name {
        CONFORMANCE_PROTO2_TEST_ALL_TYPES => CONFORMANCE_PROTO2_NESTED_TEST_ALL_TYPES,
        CONFORMANCE_PROTO3_TEST_ALL_TYPES => CONFORMANCE_PROTO3_NESTED_TEST_ALL_TYPES,
        _ => unreachable!("checked TestAllTypes type name"),
    }
}

fn test_all_types_name_for_nested_test_all_types(type_name: &str) -> &'static str {
    match type_name {
        CONFORMANCE_PROTO2_NESTED_TEST_ALL_TYPES => CONFORMANCE_PROTO2_TEST_ALL_TYPES,
        CONFORMANCE_PROTO3_NESTED_TEST_ALL_TYPES => CONFORMANCE_PROTO3_TEST_ALL_TYPES,
        _ => unreachable!("checked NestedTestAllTypes type name"),
    }
}

fn conformance_test_all_types_field_type(type_name: &str, field: &str) -> Type {
    // Until the checker has a descriptor-backed type provider, this fixture
    // table mirrors the stable `cel-spec` TestAllTypes schema. Keeping the
    // table here lets checked conformance metadata progress without pretending
    // these names are generally valid protobuf reflection.
    match field {
        "in" | "optional_bool" => Type::Bool,
        "optional_string" => Type::String,
        "standalone_enum" => Type::Int,
        "standalone_message" => {
            Type::Message(nested_message_type_name_for_test_all_types(type_name).to_owned())
        }
        "oneof_type" => {
            Type::Message(nested_test_all_types_type_name_for_test_all_types(type_name).to_owned())
        }
        "optional_null_value" => Type::Null,
        _ => {
            if let Some(value_kind) = field.strip_prefix("single_") {
                conformance_test_all_types_value_type(type_name, value_kind)
            } else if let Some(value_kind) = field.strip_prefix("repeated_") {
                Type::List(Box::new(conformance_test_all_types_value_type(
                    type_name, value_kind,
                )))
            } else if let Some(map_kind) = field.strip_prefix("map_") {
                conformance_test_all_types_map_field_type(type_name, map_kind)
            } else {
                Type::Dyn
            }
        }
    }
}

fn conformance_test_all_types_known_field_type(type_name: &str, field: &str) -> Option<Type> {
    match field {
        "in"
        | "optional_bool"
        | "optional_string"
        | "standalone_enum"
        | "standalone_message"
        | "oneof_type"
        | "optional_null_value" => Some(conformance_test_all_types_field_type(type_name, field)),
        _ => {
            if let Some(value_kind) = field.strip_prefix("single_") {
                conformance_test_all_types_known_value_type(type_name, value_kind)
            } else if let Some(value_kind) = field.strip_prefix("repeated_") {
                conformance_test_all_types_known_value_type(type_name, value_kind)
                    .map(|value_type| Type::List(Box::new(value_type)))
            } else if let Some(map_kind) = field.strip_prefix("map_") {
                conformance_test_all_types_known_map_field_type(type_name, map_kind)
            } else {
                None
            }
        }
    }
}

fn conformance_test_all_types_value_type(type_name: &str, value_kind: &str) -> Type {
    match value_kind {
        "any" => Type::WellKnown("any".to_owned()),
        "duration" => Type::WellKnown("duration".to_owned()),
        "timestamp" => Type::WellKnown("timestamp".to_owned()),
        "struct" => Type::Map(Box::new(Type::String), Box::new(Type::Dyn)),
        "value" => Type::Dyn,
        "list_value" => Type::List(Box::new(Type::Dyn)),
        "null_value" => Type::Null,
        "field_mask" => Type::List(Box::new(Type::String)),
        "empty" => Type::Message("google.protobuf.Empty".to_owned()),
        "nested_message" => {
            Type::Message(nested_message_type_name_for_test_all_types(type_name).to_owned())
        }
        "nested_enum" | "enum" => Type::Int,
        "nested_type" => {
            Type::Message(nested_test_all_types_type_name_for_test_all_types(type_name).to_owned())
        }
        "message" => {
            Type::Message(nested_message_type_name_for_test_all_types(type_name).to_owned())
        }
        _ => value_kind
            .strip_suffix("_wrapper")
            .and_then(conformance_test_all_types_scalar_type)
            .map(|wrapped| Type::Wrapper(Box::new(wrapped)))
            .or_else(|| conformance_test_all_types_scalar_type(value_kind))
            .unwrap_or(Type::Dyn),
    }
}

fn conformance_test_all_types_known_value_type(type_name: &str, value_kind: &str) -> Option<Type> {
    match value_kind {
        "any" | "duration" | "timestamp" | "struct" | "value" | "list_value" | "null_value"
        | "field_mask" | "empty" | "nested_message" | "nested_enum" | "enum" | "nested_type"
        | "message" => Some(conformance_test_all_types_value_type(type_name, value_kind)),
        _ => value_kind
            .strip_suffix("_wrapper")
            .and_then(conformance_test_all_types_scalar_type)
            .map(|wrapped| Type::Wrapper(Box::new(wrapped)))
            .or_else(|| conformance_test_all_types_scalar_type(value_kind)),
    }
}

fn conformance_test_all_types_map_field_type(type_name: &str, map_kind: &str) -> Type {
    for (key_kind, key_type) in [
        ("bool", Type::Bool),
        ("int32", Type::Int),
        ("int64", Type::Int),
        ("uint32", Type::Uint),
        ("uint64", Type::Uint),
        ("string", Type::String),
    ] {
        let Some(value_kind) = map_kind.strip_prefix(key_kind) else {
            continue;
        };
        let Some(value_kind) = value_kind.strip_prefix('_') else {
            continue;
        };
        return Type::Map(
            Box::new(key_type),
            Box::new(conformance_test_all_types_value_type(type_name, value_kind)),
        );
    }

    Type::Dyn
}

fn conformance_test_all_types_known_map_field_type(
    type_name: &str,
    map_kind: &str,
) -> Option<Type> {
    for (key_kind, key_type) in [
        ("bool", Type::Bool),
        ("int32", Type::Int),
        ("int64", Type::Int),
        ("uint32", Type::Uint),
        ("uint64", Type::Uint),
        ("string", Type::String),
    ] {
        let Some(value_kind) = map_kind.strip_prefix(key_kind) else {
            continue;
        };
        let Some(value_kind) = value_kind.strip_prefix('_') else {
            continue;
        };
        return conformance_test_all_types_known_value_type(type_name, value_kind)
            .map(|value_type| Type::Map(Box::new(key_type), Box::new(value_type)));
    }

    None
}

fn conformance_test_all_types_scalar_type(value_kind: &str) -> Option<Type> {
    match value_kind {
        "int32" | "int64" | "sint32" | "sint64" | "sfixed32" | "sfixed64" => Some(Type::Int),
        "uint32" | "uint64" | "fixed32" | "fixed64" => Some(Type::Uint),
        "float" | "double" => Some(Type::Double),
        "bool" => Some(Type::Bool),
        "string" | "string_piece" | "cord" => Some(Type::String),
        "bytes" => Some(Type::Bytes),
        _ => None,
    }
}

fn conformance_test_all_types_nested_message_field_type(field: &str) -> Type {
    match field {
        "bb" => Type::Int,
        _ => Type::Dyn,
    }
}

fn conformance_test_all_types_nested_message_known_field_type(field: &str) -> Option<Type> {
    (field == "bb").then(|| conformance_test_all_types_nested_message_field_type(field))
}

fn conformance_nested_test_all_types_field_type(type_name: &str, field: &str) -> Type {
    match field {
        "child" => Type::Message(type_name.to_owned()),
        "payload" => {
            Type::Message(test_all_types_name_for_nested_test_all_types(type_name).to_owned())
        }
        _ => Type::Dyn,
    }
}

fn conformance_nested_test_all_types_known_field_type(
    type_name: &str,
    field: &str,
) -> Option<Type> {
    matches!(field, "child" | "payload")
        .then(|| conformance_nested_test_all_types_field_type(type_name, field))
}

fn qualify_type_name(type_name: &str, container: &str) -> String {
    let container = container.trim_matches('.');
    if container.is_empty() || type_name.contains('.') {
        type_name.to_owned()
    } else {
        format!("{container}.{type_name}")
    }
}

fn optional_type(parameter: Type) -> Type {
    Type::Abstract {
        name: "optional_type".to_owned(),
        parameters: vec![parameter],
    }
}

fn optional_parameter(value: &Type) -> Option<&Type> {
    match value {
        Type::Abstract { name, parameters } if name == "optional_type" => parameters.first(),
        _ => None,
    }
}

fn network_ip_type() -> Type {
    // CEL's network extension exposes IP addresses as an opaque abstract type
    // named `net.IP`; keeping this out of dyn makes checked metadata useful
    // without committing to a protobuf descriptor-backed representation.
    Type::Abstract {
        name: "net.IP".to_owned(),
        parameters: Vec::new(),
    }
}

fn network_cidr_type() -> Type {
    // CEL's network extension exposes CIDR ranges as an opaque abstract type
    // named `net.CIDR`; the native value carries the parsed network data.
    Type::Abstract {
        name: "net.CIDR".to_owned(),
        parameters: Vec::new(),
    }
}

fn is_network_ip_type(value: &Type) -> bool {
    matches!(value, Type::Abstract { name, parameters } if name == "net.IP" && parameters.is_empty())
}

fn is_network_cidr_type(value: &Type) -> bool {
    matches!(value, Type::Abstract { name, parameters } if name == "net.CIDR" && parameters.is_empty())
}

fn is_nullable_type(value: &Type) -> bool {
    matches!(
        value,
        Type::Abstract { .. } | Type::Message(_) | Type::Wrapper(_) | Type::WellKnown(_)
    )
}

fn finalize_inferred_type(value: Type) -> Type {
    match value {
        Type::List(element) => Type::List(Box::new(finalize_inferred_type(*element))),
        Type::Map(key, value) => Type::Map(
            Box::new(finalize_inferred_type(*key)),
            Box::new(finalize_inferred_type(*value)),
        ),
        Type::Type(inner) => Type::Type(Box::new(finalize_inferred_type(*inner))),
        Type::Wrapper(inner) => Type::Wrapper(Box::new(finalize_inferred_type(*inner))),
        Type::Abstract { name, parameters } => Type::Abstract {
            name,
            parameters: parameters.into_iter().map(finalize_inferred_type).collect(),
        },
        Type::TypeParam(_) => Type::Dyn,
        other => other,
    }
}

/// Parsed CEL AST placeholder.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedAst {
    source: String,
    expr: Expr,
}

impl ParsedAst {
    /// Builds a parsed AST from source metadata and a native expression tree.
    ///
    /// The source text is retained only for diagnostics and compatibility
    /// metadata; evaluation uses the supplied expression tree.
    pub fn from_expr(source: impl Into<String>, expr: Expr) -> Self {
        Self {
            source: source.into(),
            expr,
        }
    }

    /// Returns the source text that produced this parsed AST.
    pub fn source(&self) -> &str {
        &self.source
    }

    /// Returns the parsed expression tree.
    ///
    /// The tree is exposed so compatibility layers can translate the native
    /// parse result into canonical CEL protobuf ASTs while the evaluator still
    /// uses the same Rust-native representation internally.
    pub fn expr(&self) -> &Expr {
        &self.expr
    }
}

/// Checked CEL AST placeholder.
#[derive(Debug, Clone)]
pub struct CheckedAst {
    parsed: ParsedAst,
    output_type: Type,
    container: String,
    /// Consolidated descriptor metadata shared from the `Env` that produced
    /// this checked AST, behind the [`DescriptorProvider`] trait object.  `Arc`
    /// makes cloning cheap.
    descriptor: Arc<dyn DescriptorProvider>,
    proto_enum_semantics: ProtoEnumSemantics,
}

/// Equality compares the checked expression, deduced type, container, and enum
/// semantics structurally; the descriptor provider is compared by `Arc`
/// **identity** (`Arc::ptr_eq`).
///
/// A trait-object [`DescriptorProvider`] is not required to implement
/// `PartialEq`, so the provider cannot be compared structurally. Two
/// `CheckedAst`s produced from the same [`Env`] share one provider `Arc` and so
/// compare equal on that field; two compiled from independently built
/// environments do not, even if those environments registered identical
/// descriptor metadata.
impl PartialEq for CheckedAst {
    fn eq(&self, other: &Self) -> bool {
        self.parsed == other.parsed
            && self.output_type == other.output_type
            && self.container == other.container
            && self.proto_enum_semantics == other.proto_enum_semantics
            && Arc::ptr_eq(&self.descriptor, &other.descriptor)
    }
}

impl CheckedAst {
    /// Returns the deduced type of the checked expression.
    pub fn output_type(&self) -> &Type {
        &self.output_type
    }

    /// Returns the parsed AST that was checked.
    pub fn parsed(&self) -> &ParsedAst {
        &self.parsed
    }

    /// Returns the CEL namespace container captured during checking.
    pub fn container(&self) -> &str {
        &self.container
    }

    /// Returns descriptor-derived protobuf message field metadata captured at
    /// check time.
    pub fn message_fields(&self) -> &BTreeMap<String, BTreeMap<String, Type>> {
        self.descriptor.all_message_fields()
    }

    /// Returns explicit descriptor defaults captured at check time.
    pub fn message_field_defaults(&self) -> &BTreeMap<String, BTreeMap<String, Value>> {
        self.descriptor.all_field_defaults()
    }

    /// Returns the protobuf enum runtime representation captured at check time.
    pub fn proto_enum_semantics(&self) -> ProtoEnumSemantics {
        self.proto_enum_semantics
    }

    /// Returns descriptor-derived protobuf enum constants captured at check
    /// time.
    pub fn proto_enum_constants(&self) -> &BTreeMap<String, ProtoEnumConstant> {
        self.descriptor.proto_enum_constants()
    }

    /// Returns the set of field names that belong to a `oneof` declaration,
    /// keyed by message type name, captured at check time.
    pub fn descriptor_oneof_fields(&self) -> &BTreeMap<String, BTreeSet<String>> {
        self.descriptor.all_oneof_fields()
    }

    /// Returns the set of singular field names from proto2 files, keyed by
    /// message type name, captured at check time.
    pub fn descriptor_proto2_fields(&self) -> &BTreeMap<String, BTreeSet<String>> {
        self.descriptor.all_proto2_fields()
    }

    /// Returns the consolidated descriptor provider captured at check time.
    ///
    /// This provides access to all descriptor metadata through the
    /// [`DescriptorProvider`] trait, whether the environment used the built-in
    /// flat-map registry or an embedder-supplied custom provider.
    pub fn descriptor(&self) -> &Arc<dyn DescriptorProvider> {
        &self.descriptor
    }
}

/// Executable CEL program.
#[derive(Debug, Clone)]
pub struct Program {
    ast: CheckedAst,
    host_functions: BTreeMap<String, HostFunctionDecl>,
}

impl Program {
    fn eval_deps(&self) -> eval::EvalDeps<'_> {
        eval::EvalDeps::new(
            self.ast.container(),
            self.ast.descriptor(),
            self.ast.proto_enum_semantics(),
            &self.host_functions,
        )
    }

    /// Returns the checker-deduced output type captured when the program was
    /// compiled.
    pub fn output_type(&self) -> &Type {
        self.ast.output_type()
    }

    /// Evaluates the program with the supplied activation.
    ///
    /// # Errors
    ///
    /// Returns an [`ErrorSet`] with [`CelErrorKind::Eval`] diagnostics when
    /// evaluation produces a CEL error (for example a type mismatch, missing
    /// binding, division by zero, or an out-of-range conversion). An unknown
    /// result is also surfaced as an error here because the `Result<Value>`
    /// channel cannot represent unknowns; use [`Program::eval_result`] to
    /// observe unknowns distinctly.
    pub fn eval(&self, activation: &Activation) -> Result<Value> {
        eval::eval_expr_with_container(&self.ast.parsed.expr, activation, self.eval_deps())
    }

    /// Evaluates the program with explicit runtime options.
    ///
    /// This is the public entry point for bounded native evaluation. The
    /// default `eval` method delegates here with unbounded options so existing
    /// callers keep the same behavior while embedders can opt into resource
    /// controls.
    ///
    /// # Errors
    ///
    /// Returns an [`ErrorSet`] with [`CelErrorKind::Eval`] diagnostics when
    /// evaluation produces a CEL error or exceeds one of the resource limits
    /// configured in `options` (recursion depth, evaluation steps, cost, or
    /// comprehension iterations). As with [`Program::eval`], an unknown result
    /// is surfaced as an error.
    pub fn eval_with_options(
        &self,
        activation: &Activation,
        options: EvalOptions,
    ) -> Result<Value> {
        eval::eval_expr_with_options(&self.ast.parsed.expr, activation, self.eval_deps(), options)
    }

    /// Evaluates the program with explicit runtime options and preserves CEL
    /// value, error, and unknown outcomes distinctly.
    pub fn eval_result_with_options(
        &self,
        activation: &Activation,
        options: EvalOptions,
    ) -> EvalResult {
        eval::eval_expr_result_with_options(
            &self.ast.parsed.expr,
            activation,
            self.eval_deps(),
            options,
        )
    }

    /// Evaluates the program and preserves CEL value, error, and unknown
    /// outcomes distinctly.
    pub fn eval_result(&self, activation: &Activation) -> EvalResult {
        eval::eval_expr_result_with_container(&self.ast.parsed.expr, activation, self.eval_deps())
    }

    /// Returns a residual expression together with an evaluation trace.
    ///
    /// Partial activations leave some variables unknown.  `eval_residual`
    /// constant-folds the sub-expressions that can be evaluated immediately and
    /// preserves the rest so the residual can be re-evaluated or inspected once
    /// additional bindings are supplied.
    ///
    /// The returned [`EvalTrace`] records each [`Expr`] node visited by the
    /// prune pass, keyed by the `Debug` representation of that node.  Because
    /// the prune pass stops descending into a node's children when the node
    /// folds to a scalar, not every leaf-level sub-expression is necessarily
    /// recorded.  Use [`EvalTrace::entries`] to inspect what was visited.
    ///
    /// # Folding behaviour
    ///
    /// Scalar values (`null`, `bool`, `int`, `uint`, `double`, `string`,
    /// `bytes`, timestamps, durations, enums, and extension types) are folded
    /// to `Expr::Literal` nodes.  Fully-known lists and maps whose elements are
    /// all scalar are also folded.  Partially-known aggregates and objects are
    /// recursed-into so that any fully-known sub-expressions within them are
    /// still folded.  Short-circuit logical operators (`&&`, `||`) are pruned
    /// to their absorbing element when one operand is a known boolean.
    pub fn eval_residual(&self, activation: &Activation) -> (ResidualExpr, EvalTrace) {
        let mut trace = EvalTrace::default();
        let expr = eval::prune_expr_traced(
            &self.ast.parsed.expr,
            activation,
            self.eval_deps(),
            &mut trace,
        );
        (ResidualExpr::new(expr), trace)
    }
}

/// CEL type model used by the public API.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Type {
    /// CEL dynamic type.
    Dyn,
    /// CEL boolean type.
    Bool,
    /// CEL signed integer type.
    Int,
    /// CEL unsigned integer type.
    Uint,
    /// CEL double-precision floating-point type.
    Double,
    /// CEL string type.
    String,
    /// CEL bytes type.
    Bytes,
    /// CEL list type.
    List(Box<Type>),
    /// CEL map type.
    Map(Box<Type>, Box<Type>),
    /// CEL null type.
    Null,
    /// CEL type value with the target type carried by checked AST metadata.
    Type(Box<Type>),
    /// CEL protobuf wrapper type, represented by its wrapped primitive type.
    Wrapper(Box<Type>),
    /// CEL well-known protobuf type, represented by CEL's canonical
    /// well-known type name such as `duration` or `timestamp`.
    WellKnown(String),
    /// CEL protobuf message type, represented by its fully-qualified type
    /// name until descriptor-backed type metadata is available.
    Message(String),
    /// CEL abstract type with type parameters, such as `optional_type<int>`.
    Abstract {
        /// Abstract type name.
        name: String,
        /// Concrete or flexible type parameters.
        parameters: Vec<Type>,
    },
    /// Checker-internal flexible type parameter. Public checked output
    /// finalizes unresolved parameters to `Dyn`.
    TypeParam(String),
}

/// Expression ids that evaluated to unknown.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct UnknownSet {
    expr_ids: Vec<i64>,
}

impl UnknownSet {
    /// Builds an unknown set from expression ids.
    pub fn new(mut expr_ids: Vec<i64>) -> Self {
        expr_ids.sort_unstable();
        expr_ids.dedup();
        Self { expr_ids }
    }

    /// Returns expression ids associated with the unknown result.
    pub fn expr_ids(&self) -> &[i64] {
        &self.expr_ids
    }
}

/// A CEL attribute pattern used to mark partial activation inputs unknown.
///
/// CEL reference implementations let embedders say that an attribute such as
/// `request.auth.claims.email` is unknown even when other request fields are
/// present. Patterns overlap an evaluated attribute when they have the same
/// root and every shared qualifier matches. Wildcard qualifiers match any
/// single select or index qualifier, and integer/unsigned integer qualifier
/// comparisons use CEL numeric equality.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttributePattern {
    root: String,
    qualifiers: Vec<AttributeQualifier>,
}

impl AttributePattern {
    /// Creates a pattern rooted at a CEL variable name.
    pub fn new(root: impl Into<String>) -> Self {
        Self {
            root: root.into(),
            qualifiers: Vec::new(),
        }
    }

    /// Adds a string field or string-key qualifier to the pattern.
    pub fn qual_string(mut self, qualifier: impl Into<String>) -> Self {
        self.qualifiers
            .push(AttributeQualifier::String(qualifier.into()));
        self
    }

    /// Adds a signed integer index qualifier to the pattern.
    pub fn qual_int(mut self, qualifier: i64) -> Self {
        self.qualifiers.push(AttributeQualifier::Int(qualifier));
        self
    }

    /// Adds an unsigned integer index qualifier to the pattern.
    pub fn qual_uint(mut self, qualifier: u64) -> Self {
        self.qualifiers.push(AttributeQualifier::Uint(qualifier));
        self
    }

    /// Adds a boolean index qualifier to the pattern.
    pub fn qual_bool(mut self, qualifier: bool) -> Self {
        self.qualifiers.push(AttributeQualifier::Bool(qualifier));
        self
    }

    /// Adds a single-qualifier wildcard to the pattern.
    pub fn wildcard(mut self) -> Self {
        self.qualifiers.push(AttributeQualifier::Wildcard);
        self
    }

    /// Returns the root variable name.
    pub fn root(&self) -> &str {
        &self.root
    }

    /// Returns the ordered attribute qualifiers after the root.
    pub fn qualifiers(&self) -> &[AttributeQualifier] {
        &self.qualifiers
    }

    /// Returns true when this pattern overlaps an evaluated attribute path.
    pub fn overlaps_attribute(&self, root: &str, qualifiers: &[AttributeQualifier]) -> bool {
        if self.root != root {
            return false;
        }
        self.qualifiers
            .iter()
            .zip(qualifiers)
            .all(attribute_qualifier_matches)
    }
}

fn attribute_qualifier_matches(pattern: (&AttributeQualifier, &AttributeQualifier)) -> bool {
    match pattern {
        (AttributeQualifier::Wildcard, _) => true,
        (AttributeQualifier::Int(left), AttributeQualifier::Uint(right)) => {
            *left >= 0 && *left as u64 == *right
        }
        (AttributeQualifier::Uint(left), AttributeQualifier::Int(right)) => {
            *right >= 0 && *left == *right as u64
        }
        (left, right) => left == right,
    }
}

/// One qualifier in an [`AttributePattern`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttributeQualifier {
    /// String field selection or string-key map/list index.
    String(String),
    /// Signed integer index.
    Int(i64),
    /// Unsigned integer index.
    Uint(u64),
    /// Boolean index.
    Bool(bool),
    /// Wildcard matching any single qualifier.
    Wildcard,
}
