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
use std::sync::Arc;

pub mod ast;
mod checker;
pub mod convert;
pub mod cost;
mod decls;
mod descriptor;
mod eval;
mod macro_expand;
mod macro_registry;
pub mod optimize;
mod parser;
mod plan;
#[cfg(feature = "proto")]
pub mod proto;
pub mod stdlib;
mod types;
pub mod validate;
mod value;

use ast::{Expr, ExprKind};

pub use checker::MAX_CHECKER_AST_DEPTH;
pub(crate) use checker::{
    canonical_json_field_name, canonical_json_select_field_name, finalize_inferred_type,
    infer_type, infer_value_type, match_declared_type, qualify_type_name,
    validate_checker_ast_depth, validate_declared_function_calls, validate_message_literal_fields,
    validate_static_cross_type_numeric_comparisons,
};

pub use convert::{IntoMapKey, ValueConversionError, ValueKind};
pub use cost::{CostEstimate, CostEstimator};
pub use decls::{
    standard_builtin_function_overloads, FunctionDecl, FunctionOverload, HostFunction,
    HostFunctionDecl, HostFunctionOverload, DEFAULT_OVERLOAD_COST_WEIGHT,
};
pub use descriptor::{
    DescriptorProvider, FieldPresenceRule, FlatMapDescriptorProvider, ProtoScalarKind,
};
pub use eval::{
    Activation, CancellationToken, EvalOptions, EvalResult, EvalTrace, ResidualExpr, ResolvedValue,
    VariableResolver, DEFAULT_MAX_EVALUATION_DEPTH,
};
pub use stdlib::{Extension, LibrarySelection, StdLibSubset};
/// Custom parse-time macro registration (cel-go `cel.Macros(...)` parity).
///
/// See [`Macro`](macros::Macro) and
/// [`EnvBuilder::with_macro`](crate::EnvBuilder::with_macro).
pub mod macros {
    pub use crate::macro_registry::{Macro, MacroArity, MacroExprFactory};
}

pub use types::{AttributePattern, AttributeQualifier, Type, UnknownSet};
pub use validate::{
    DurationLiteralValidator, HomogeneousAggregateLiteralValidator, RegexLiteralValidator,
    TimestampLiteralValidator, Validator, ValidatorIssues,
};
pub use value::{Cidr, MapValue, Value};

/// Result alias used by the CEL API.
pub type Result<T> = std::result::Result<T, ErrorSet>;

/// Stable categories for CEL diagnostics.
pub type ErrorKind = CelErrorKind;

/// A collection of CEL diagnostics or execution errors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErrorSet {
    errors: Vec<CelError>,
    /// Source text the diagnostics refer to, when known. Retained so
    /// [`ErrorSet`]'s `Display` can render cel-go-style positioned diagnostics
    /// (`ERROR: <source-label>:line:col: message`). Parse diagnostics carry a
    /// byte [`Span`] into this text; the line/col is computed lazily for
    /// display.
    source: Option<String>,
}

impl ErrorSet {
    /// Source label used in positioned diagnostics when the originating source
    /// text is known. Matches cel-go's default of `<input>`.
    pub const SOURCE_LABEL: &'static str = "<input>";

    /// Creates an error set from a single unsupported-operation diagnostic.
    pub fn unsupported(message: impl Into<String>) -> Self {
        Self::single(CelError::new(CelErrorKind::Unsupported, message))
    }

    /// Creates an error set from a single parse diagnostic.
    pub fn parse(message: impl Into<String>) -> Self {
        Self::single(CelError::new(CelErrorKind::Parse, message))
    }

    /// Creates an error set from a single parse diagnostic anchored at a source
    /// byte span.
    pub(crate) fn parse_at(message: impl Into<String>, span: ast::Span) -> Self {
        Self::single(CelError::new(CelErrorKind::Parse, message).with_span(span))
    }

    /// Creates an error set from a single static checking diagnostic.
    pub fn check(message: impl Into<String>) -> Self {
        Self::single(CelError::new(CelErrorKind::Check, message))
    }

    /// Creates an error set from a single evaluation diagnostic.
    pub fn eval(message: impl Into<String>) -> Self {
        Self::single(CelError::new(CelErrorKind::Eval, message))
    }

    fn single(error: CelError) -> Self {
        Self {
            errors: vec![error],
            source: None,
        }
    }

    /// Builds an error set from one or more static-checking diagnostics.
    ///
    /// Used by the post-check [`Validator`](crate::validate::Validator) framework
    /// to aggregate every diagnostic reported by the registered validators into a
    /// single set. The caller guarantees the vector is non-empty.
    pub(crate) fn from_check_errors(errors: Vec<CelError>) -> Self {
        debug_assert!(
            !errors.is_empty(),
            "from_check_errors requires at least one diagnostic"
        );
        Self {
            errors,
            source: None,
        }
    }

    /// Returns the contained diagnostics.
    pub fn errors(&self) -> &[CelError] {
        &self.errors
    }

    /// Returns the source text the diagnostics refer to, when known.
    ///
    /// Used to render positioned (`line:col`) diagnostics; the per-error byte
    /// [`CelError::span`] indexes into this text.
    pub fn source(&self) -> Option<&str> {
        self.source.as_deref()
    }

    /// Attaches source text so diagnostics can be rendered with `line:col`
    /// positions, returning the modified set.
    ///
    /// Each contained error's [`CelError::span`] indexes into this text. This
    /// is a no-op for diagnostics without a span.
    #[must_use]
    pub(crate) fn with_source(mut self, source: impl Into<String>) -> Self {
        self.source = Some(source.into());
        self
    }

    /// Returns true when the set contains no diagnostics.
    pub fn is_empty(&self) -> bool {
        self.errors.is_empty()
    }

    /// Renders one contained diagnostic, prefixing a cel-go-style position
    /// (`ERROR: <input>:line:col: `) when both source text and the diagnostic's
    /// byte span are available. The message text itself is rendered byte for
    /// byte as produced, so substring-based matchers that compare against
    /// [`CelError::message`] are unaffected.
    fn fmt_diagnostic(
        &self,
        error: &CelError,
        f: &mut std::fmt::Formatter<'_>,
    ) -> std::fmt::Result {
        match (self.source.as_deref(), error.span) {
            (Some(source), Some(span)) => {
                let position = span.start_position(source);
                write!(f, "ERROR: {}:{position}: {error}", Self::SOURCE_LABEL)
            }
            _ => std::fmt::Display::fmt(error, f),
        }
    }
}

impl std::fmt::Display for ErrorSet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.errors.as_slice() {
            [] => f.write_str("no CEL diagnostics"),
            [single] => self.fmt_diagnostic(single, f),
            [first, rest @ ..] => {
                // Render the first diagnostic in full and summarize the count of
                // the remaining ones so the message stays readable for large
                // sets while still surfacing the leading error.
                self.fmt_diagnostic(first, f)?;
                write!(f, " (and {} more error(s))", rest.len())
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
    /// Byte span in the originating source text, when the diagnostic can be
    /// anchored to a source location. The owning [`ErrorSet`] holds the source
    /// text and resolves this to a `line:col` position for display.
    span: Option<ast::Span>,
}

impl CelError {
    /// Builds a diagnostic with a stable category and human-readable message.
    pub fn new(kind: CelErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            span: None,
        }
    }

    /// Attaches a source byte span, returning the modified diagnostic.
    #[must_use]
    pub(crate) fn with_span(mut self, span: ast::Span) -> Self {
        self.span = Some(span);
        self
    }

    /// Returns the diagnostic category.
    pub fn kind(&self) -> CelErrorKind {
        self.kind
    }

    /// Returns the diagnostic message.
    ///
    /// This is the unpositioned message text. Positioned rendering
    /// (`ERROR: <input>:line:col: …`) is produced by the owning
    /// [`ErrorSet`]'s `Display`, so consumers that compare against this string
    /// (such as substring-based conformance matchers) see no position prefix.
    pub fn message(&self) -> &str {
        &self.message
    }

    /// Returns the source byte span this diagnostic is anchored to, when known.
    pub fn span(&self) -> Option<ast::Span> {
        self.span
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
    /// Standard-library and extension availability. Defaults to the full library
    /// (every standard function and every extension group), so an environment
    /// that never calls the subsetting builders behaves exactly as before.
    library: LibrarySelection,
    /// Post-check AST validators (cel-go `WithValidators`). Empty by default, so
    /// a default environment runs no extra validation; see
    /// [`with_validator`](EnvBuilder::with_validator).
    validators: Vec<Arc<dyn validate::Validator>>,
    /// Embedder-registered custom parse-time macros (cel-go `cel.Macros`). Empty
    /// by default, so a default environment expands only the standard macro set.
    macros: macro_registry::MacroRegistry,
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
            library: LibrarySelection::default(),
            validators: Vec::new(),
            macros: macro_registry::MacroRegistry::new(),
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
    /// Type imports abbreviate a fully qualified type name (for example
    /// `my.package.v1.Widget`) to its simple name (`Widget`). The checker
    /// resolves those aliases for message literals before evaluation.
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

    /// Registers a post-check AST [`Validator`]
    /// (cel-go `cel.NewEnv(cel.WithValidators(...))`).
    ///
    /// Registered validators run in [`Env::check`](Env::check) *after* type
    /// inference; any diagnostics they report are aggregated into the
    /// [`ErrorSet`] returned by `check`/`compile`. Validators are opt-in: a
    /// default environment registers none, so existing behavior is unchanged.
    ///
    /// The crate ships the standard cel-go validators in [`crate::validate`],
    /// for example [`HomogeneousAggregateLiteralValidator`] and
    /// [`TimestampLiteralValidator`].
    ///
    /// ```rust
    /// use cel::validate::HomogeneousAggregateLiteralValidator;
    /// use cel::Env;
    ///
    /// let env = Env::builder()
    ///     .with_validator(HomogeneousAggregateLiteralValidator::new())
    ///     .build();
    /// // A mixed-type list literal is now a check-time error.
    /// assert!(env.compile(r#"[1, "a"]"#).is_err());
    /// ```
    pub fn with_validator(mut self, validator: impl validate::Validator + 'static) -> Self {
        self.validators.push(Arc::new(validator));
        self
    }

    /// Registers a post-check AST [`Validator`] already wrapped in an [`Arc`],
    /// for callers that share one validator instance across multiple
    /// environments.
    ///
    /// See [`with_validator`](EnvBuilder::with_validator) for semantics.
    pub fn with_validator_arc(mut self, validator: Arc<dyn validate::Validator>) -> Self {
        self.validators.push(validator);
        self
    }

    /// Registers several post-check AST validators at once.
    ///
    /// Equivalent to calling [`with_validator_arc`](EnvBuilder::with_validator_arc)
    /// for each element. See [`with_validator`](EnvBuilder::with_validator) for
    /// semantics.
    pub fn with_validators(
        mut self,
        validators: impl IntoIterator<Item = Arc<dyn validate::Validator>>,
    ) -> Self {
        self.validators.extend(validators);
        self
    }

    /// Registers a custom parse-time [`Macro`](crate::macros::Macro) (cel-go
    /// `cel.Macros(...)`).
    ///
    /// During parsing (via [`Env::parse`](Env::parse) /
    /// [`Env::compile`](Env::compile)) a call matching the macro's name, call
    /// style, and arity is rewritten to the expression its expander produces,
    /// before type-checking. The standard macro set (`has`, `all`, `exists`,
    /// `exists_one`, `map`, `filter`, the two-variable comprehension macros, …)
    /// always remains available; custom macros are additive. A custom macro
    /// takes precedence over a standard macro with the same name, call style,
    /// and arity, allowing deliberate shadowing.
    ///
    /// Macros are opt-in: a default environment registers none, so the standard
    /// expansion pipeline (and the conformance corpus) is unchanged.
    ///
    /// See [`crate::macros`] for an example.
    pub fn with_macro(mut self, macro_def: impl macros::Macro + 'static) -> Self {
        self.macros.register(Arc::new(macro_def));
        self
    }

    /// Registers a custom parse-time macro already wrapped in an [`Arc`], for
    /// callers that share one macro instance across environments.
    ///
    /// See [`with_macro`](EnvBuilder::with_macro) for semantics.
    pub fn with_macro_arc(mut self, macro_def: Arc<dyn macros::Macro>) -> Self {
        self.macros.register(macro_def);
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

    /// Restricts the standard library to a [`StdLibSubset`].
    ///
    /// CEL is frequently embedded to evaluate untrusted expressions. Subsetting
    /// the standard library lets a deployment expose only the functions a given
    /// surface needs, so an untrusted expression cannot reach a builtin that was
    /// not allowed. An expression that calls a standard function outside the
    /// subset fails *static checking* with an
    /// "undeclared reference … (function is not available in this environment)"
    /// diagnostic before evaluation.
    ///
    /// This mirrors cel-go's `cel.StdLib(cel.IncludeFunctions(...))` /
    /// `cel.ExcludeFunctions(...)` `LibrarySubset` configuration. It governs the
    /// standard library only; extension groups are controlled separately by
    /// [`with_extension`](EnvBuilder::with_extension).
    ///
    /// The default environment imposes no subset (the full standard library is
    /// available).
    ///
    /// ```rust
    /// use cel::{Env, StdLibSubset, Type};
    ///
    /// // Expose only `size` and addition to untrusted expressions.
    /// let env = Env::builder()
    ///     .with_variable("xs", Type::List(Box::new(Type::Int)))
    ///     .with_stdlib_subset(StdLibSubset::including(["size", "_+_"]))
    ///     .build();
    /// assert!(env.compile("size(xs) + 1").is_ok());
    /// assert!(env.compile("size(xs) - 1").is_err()); // subtraction excluded
    /// ```
    pub fn with_stdlib_subset(mut self, subset: StdLibSubset) -> Self {
        self.library.set_stdlib_subset(subset);
        self
    }

    /// Enables a single built-in [`Extension`] group.
    ///
    /// By default **all** extension groups are available, matching cel-go's
    /// promoted extension libraries. The first call to this method switches the
    /// environment into explicit opt-in mode: from then on **only** the groups
    /// named by `with_extension` (plus the standard library) are exposed, so a
    /// deployment can present a minimal extension surface to untrusted
    /// expressions. Calling a function from a group that was not opted in fails
    /// static checking.
    ///
    /// This mirrors cel-go's per-extension enablement (`ext.Strings()`,
    /// `ext.Math()`, …): once you opt into any group explicitly you list every
    /// group you want.
    ///
    /// ```rust
    /// use cel::{Env, Extension, Type};
    ///
    /// // Enable only the strings extension; math helpers are now unavailable.
    /// let env = Env::builder()
    ///     .with_variable("s", Type::String)
    ///     .with_extension(Extension::Strings)
    ///     .build();
    /// assert!(env.compile("s.charAt(0)").is_ok());
    /// assert!(env.compile("math.abs(-1)").is_err()); // math not opted in
    /// ```
    pub fn with_extension(mut self, extension: Extension) -> Self {
        self.library.enable_extension(extension);
        self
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
            library: self.library,
            validators: self.validators,
            macros: self.macros,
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
    /// Standard-library and extension availability consulted by the checker to
    /// reject calls to functions the environment does not expose. Defaults to
    /// the full library.
    library: LibrarySelection,
    /// Post-check AST validators registered via
    /// [`EnvBuilder::with_validator`]. Run after type inference in
    /// [`check`](Env::check); empty for a default environment.
    validators: Vec<Arc<dyn validate::Validator>>,
    /// Custom parse-time macros registered via
    /// [`EnvBuilder::with_macro`]. Consulted during macro expansion in
    /// [`parse`](Env::parse); empty for a default environment.
    macros: macro_registry::MacroRegistry,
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
        // Attach the source text to any parse diagnostic so its byte span can be
        // rendered as a `line:col` position. The message text is unchanged, so
        // substring-based matchers comparing `CelError::message` are unaffected.
        let mut expr = parser::parse_with_max_depth(&source, self.max_parse_recursion_depth)
            .map_err(|error| error.with_source(source.clone()))?;
        if expand_macros {
            // The standard macro set is always expanded; the env's registry adds
            // any embedder-registered custom macros (empty for a default env, so
            // this matches the prior standard-only pipeline exactly).
            expr = macro_expand::expand_macros(expr, &self.macros);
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
        // Guard against adversarially deep ASTs (S3) FIRST, before any recursive
        // traversal. The rewrites and validations below (`resolve_type_imports`,
        // `resolve_json_field_names`, `validate_*`, `infer_type`) all recurse
        // once per node and would overflow the native stack on a deeply nested
        // AST before reaching a later guard. This walk is cheap and itself
        // short-circuits at the limit (it returns the error at depth
        // `MAX_CHECKER_AST_DEPTH + 1` without descending further), so running it
        // first costs at most ~201 stack frames. None of the in-place rewrites
        // change nesting depth, so validating the incoming AST is equivalent to
        // validating the rewritten one.
        validate_checker_ast_depth(&expr, 0)?;
        let mut expr = resolve_type_imports(expr, &self.type_imports);
        if self.json_field_names {
            expr = resolve_json_field_names(
                expr,
                &self.container,
                &self.variables,
                &self.functions,
                self.descriptor.as_ref(),
            );
        }
        let parsed = ParsedAst { source, expr };
        if !self.cross_type_numeric_comparisons {
            validate_static_cross_type_numeric_comparisons(
                &parsed.expr,
                &self.container,
                &self.variables,
                &self.functions,
                self.descriptor.as_ref(),
            )?;
        }
        // Descriptor-backed message literals should fail during checking when
        // a constructor names a field that does not exist on the descriptor.
        // Unknown arbitrary object types remain permissive until the full type
        // provider can distinguish them from protobuf messages.
        validate_message_literal_fields(&parsed.expr, &self.container, self.descriptor.as_ref())?;
        // Declared functions are checker-visible contracts; reject concrete
        // calls that cannot match any declared overload before producing a
        // CheckedAst that would otherwise carry a misleading dyn output type.
        validate_declared_function_calls(
            &parsed.expr,
            &self.container,
            &self.variables,
            &self.functions,
            self.descriptor.as_ref(),
            &self.library,
        )?;
        let output_type = finalize_inferred_type(infer_type(
            &parsed.expr,
            &self.container,
            &self.variables,
            &self.functions,
            self.descriptor.as_ref(),
        ));
        let checked = CheckedAst {
            parsed,
            output_type,
            container: self.container.clone(),
            descriptor: Arc::clone(&self.descriptor),
            proto_enum_semantics: self.proto_enum_semantics,
        };
        // Post-check validators (cel-go `WithValidators`) run last, after type
        // inference has produced the CheckedAst they inspect. They are opt-in:
        // a default environment registers none, so this is a no-op and the
        // checked AST is returned unchanged. When validators report diagnostics,
        // they are aggregated into a single Check-kind ErrorSet.
        if !self.validators.is_empty() {
            validate::run_validators(&checked, &self.validators)?;
        }
        Ok(checked)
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
        Ok(Program::from_checked(checked, self.host_functions.clone()))
    }

    /// Builds an executable program from an already checked AST.
    ///
    /// This is the construction step shared by [`compile_ast`](Env::compile_ast)
    /// and exposed so embedders can run the opt-in
    /// [`Optimizer`](crate::optimize::Optimizer) on a [`CheckedAst`] and then
    /// turn the optimized result into a [`Program`]:
    ///
    /// ```rust
    /// use cel::optimize::Optimizer;
    /// use cel::{Activation, Env, Value};
    ///
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let env = Env::default();
    /// let checked = env.check(env.parse("1 + 2 * 3")?)?;
    /// let optimized = Optimizer::new().optimize(checked);
    /// let program = env.program(optimized);
    /// assert_eq!(program.eval(&Activation::new())?, Value::Int(7));
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// The program is planned exactly as [`compile_ast`](Env::compile_ast)
    /// plans its result, so an optimized program's dispatch hot path is
    /// resolved identically to an unoptimized one.
    pub fn program(&self, checked: CheckedAst) -> Program {
        Program::from_checked(checked, self.host_functions.clone())
    }

    /// Builds a program from an already parsed AST without static validation.
    ///
    /// This exists for conformance-driver compatibility with fixtures marked
    /// `disable_check`: those cases intentionally exercise runtime dispatch
    /// errors that a checker would otherwise reject first. The method still
    /// applies environment-controlled AST rewrites such as imports and JSON
    /// field-name lowering so unchecked evaluation observes the same namespace
    /// and protobuf-field configuration as checked programs.
    ///
    /// # Errors
    ///
    /// Returns an [`ErrorSet`] with a [`CelErrorKind::Check`] diagnostic when the
    /// AST's nesting depth exceeds [`MAX_CHECKER_AST_DEPTH`]. This guard runs
    /// before the recursive import/JSON-field rewrites below (which are
    /// themselves unbounded), so an adversarially deep AST is rejected gracefully
    /// rather than overflowing the native stack during those rewrites.
    pub fn compile_unchecked_ast(&self, parsed: ParsedAst) -> Result<Program> {
        let ParsedAst { source, expr } = parsed;
        // Guard against adversarially deep ASTs (S3) FIRST, before the recursive
        // rewrites below. Unlike `check`, this path skips type-checking, but the
        // `resolve_type_imports` / `resolve_json_field_names` rewrites still
        // recurse once per node with no depth bound and would overflow the stack
        // on a deeply nested AST. The depth walk short-circuits at the limit, so
        // running it first costs at most ~201 stack frames.
        validate_checker_ast_depth(&expr, 0)?;
        let mut expr = resolve_type_imports(expr, &self.type_imports);
        if self.json_field_names {
            expr = resolve_json_field_names(
                expr,
                &self.container,
                &self.variables,
                &self.functions,
                self.descriptor.as_ref(),
            );
        }
        let parsed = ParsedAst { source, expr };
        let output_type = finalize_inferred_type(infer_type(
            &parsed.expr,
            &self.container,
            &self.variables,
            &self.functions,
            self.descriptor.as_ref(),
        ));
        Ok(Program::from_checked(
            CheckedAst {
                parsed,
                output_type,
                container: self.container.clone(),
                descriptor: Arc::clone(&self.descriptor),
                proto_enum_semantics: self.proto_enum_semantics,
            },
            self.host_functions.clone(),
        ))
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

    /// Returns a copy of this environment whose standard library is restricted to
    /// `subset`.
    ///
    /// This is the post-build counterpart to
    /// [`EnvBuilder::with_stdlib_subset`]; see that method for semantics and
    /// security framing. A later call replaces any previously installed subset.
    #[must_use]
    pub fn with_stdlib_subset(mut self, subset: StdLibSubset) -> Self {
        self.library.set_stdlib_subset(subset);
        self
    }

    /// Returns a copy of this environment with one additional built-in extension
    /// group enabled.
    ///
    /// This is the post-build counterpart to [`EnvBuilder::with_extension`]; see
    /// that method for the all-on default and opt-in semantics. The first call
    /// switches the environment into explicit extension opt-in mode.
    #[must_use]
    pub fn with_extension(mut self, extension: Extension) -> Self {
        self.library.enable_extension(extension);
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

    /// Returns a copy of this environment with its descriptor metadata replaced
    /// by a custom [`DescriptorProvider`].
    ///
    /// This is the post-build counterpart to
    /// [`EnvBuilder::with_descriptor_provider`]: it installs `provider` as the
    /// sole source of message/field/enum descriptor metadata, fully replacing any
    /// flat-map registry the environment previously held.  After this call the
    /// flat-map convenience mutators (`with_message_type_*`,
    /// `with_proto_enum_constant`) panic, since the environment is now backed by a
    /// custom provider; register all metadata through `provider` instead.
    #[must_use]
    pub fn with_descriptor_provider(mut self, provider: Arc<dyn DescriptorProvider>) -> Self {
        self.descriptor = provider;
        self.descriptor_is_custom = true;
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

fn resolve_type_imports(mut expr: Expr, type_imports: &BTreeMap<String, String>) -> Expr {
    if type_imports.is_empty() {
        return expr;
    }
    resolve_type_imports_in_place(&mut expr, type_imports);
    expr
}

/// Resolves type import aliases throughout `expr` in place to avoid moving out
/// of `Expr` (which is disallowed because `Expr: Drop`).
fn resolve_type_imports_in_place(expr: &mut Expr, type_imports: &BTreeMap<String, String>) {
    match &mut expr.kind {
        ExprKind::Literal(_) | ExprKind::Ident(_) | ExprKind::AbsoluteIdent(_) => {}
        ExprKind::List(values) => {
            for v in values.iter_mut() {
                resolve_type_imports_in_place(v, type_imports);
            }
        }
        ExprKind::OptionalListElement(value)
        | ExprKind::OptionalMapEntryKey(value)
        | ExprKind::OptionalMessageField(value)
        | ExprKind::OptionalIndexSelector(value) => {
            resolve_type_imports_in_place(value, type_imports);
        }
        ExprKind::Map(entries) => {
            for (k, v) in entries.iter_mut() {
                resolve_type_imports_in_place(k, type_imports);
                resolve_type_imports_in_place(v, type_imports);
            }
        }
        ExprKind::Message { type_name, fields } => {
            if let Some(resolved) = type_imports.get(type_name.as_str()) {
                *type_name = resolved.clone();
            }
            for (_, v) in fields.iter_mut() {
                resolve_type_imports_in_place(v, type_imports);
            }
        }
        ExprKind::Unary { expr: child, .. } => {
            resolve_type_imports_in_place(child, type_imports);
        }
        ExprKind::Binary { left, right, .. } => {
            resolve_type_imports_in_place(left, type_imports);
            resolve_type_imports_in_place(right, type_imports);
        }
        ExprKind::Conditional {
            condition,
            then_expr,
            else_expr,
        } => {
            resolve_type_imports_in_place(condition, type_imports);
            resolve_type_imports_in_place(then_expr, type_imports);
            resolve_type_imports_in_place(else_expr, type_imports);
        }
        ExprKind::Index { target, index } => {
            resolve_type_imports_in_place(target, type_imports);
            resolve_type_imports_in_place(index, type_imports);
        }
        ExprKind::Select { target, .. } | ExprKind::OptionalSelect { target, .. } => {
            resolve_type_imports_in_place(target, type_imports);
        }
        ExprKind::Call { args, .. } => {
            for a in args.iter_mut() {
                resolve_type_imports_in_place(a, type_imports);
            }
        }
        ExprKind::ReceiverCall { target, args, .. } => {
            resolve_type_imports_in_place(target, type_imports);
            for a in args.iter_mut() {
                resolve_type_imports_in_place(a, type_imports);
            }
        }
        ExprKind::Comprehension {
            iter_range,
            accu_init,
            loop_condition,
            loop_step,
            result,
            ..
        } => {
            resolve_type_imports_in_place(iter_range, type_imports);
            resolve_type_imports_in_place(accu_init, type_imports);
            resolve_type_imports_in_place(loop_condition, type_imports);
            resolve_type_imports_in_place(loop_step, type_imports);
            resolve_type_imports_in_place(result, type_imports);
        }
    }
}

fn resolve_json_field_names(
    mut expr: Expr,
    container: &str,
    variables: &BTreeMap<String, Type>,
    functions: &BTreeMap<String, FunctionDecl>,
    descriptor: &dyn DescriptorProvider,
) -> Expr {
    // JSON-name lookup is a checker option, not a parser grammar feature. Walk
    // the checked tree after imports are resolved and lower only protobuf
    // message fields whose target type can be identified by the current
    // descriptor-free or descriptor-derived field tables.
    resolve_json_field_names_in_place(&mut expr, container, variables, functions, descriptor);
    expr
}

/// Resolves JSON field names throughout `expr` in place to avoid moves out of
/// `Expr` (which are disallowed because `Expr: Drop`).
fn resolve_json_field_names_in_place(
    expr: &mut Expr,
    container: &str,
    variables: &BTreeMap<String, Type>,
    functions: &BTreeMap<String, FunctionDecl>,
    descriptor: &dyn DescriptorProvider,
) {
    match &mut expr.kind {
        ExprKind::Literal(_) | ExprKind::Ident(_) | ExprKind::AbsoluteIdent(_) => {}
        ExprKind::Message { type_name, fields } => {
            let qualified_type_name = qualify_type_name(type_name, container);
            for (field, value) in fields.iter_mut() {
                if let Some(canonical) =
                    canonical_json_field_name(&qualified_type_name, field, descriptor)
                {
                    *field = canonical;
                }
                resolve_json_field_names_in_place(
                    value, container, variables, functions, descriptor,
                );
            }
        }
        ExprKind::Select { target, field } => {
            resolve_json_field_names_in_place(target, container, variables, functions, descriptor);
            let target_type = infer_type(target, container, variables, functions, descriptor);
            if let Some(canonical) =
                canonical_json_select_field_name(&target_type, field, descriptor)
            {
                *field = canonical;
            }
        }
        ExprKind::OptionalSelect { target, field } => {
            resolve_json_field_names_in_place(target, container, variables, functions, descriptor);
            let target_type = infer_type(target, container, variables, functions, descriptor);
            if let Some(canonical) =
                canonical_json_select_field_name(&target_type, field, descriptor)
            {
                *field = canonical;
            }
        }
        ExprKind::List(values) => {
            for v in values.iter_mut() {
                resolve_json_field_names_in_place(v, container, variables, functions, descriptor);
            }
        }
        ExprKind::OptionalListElement(value)
        | ExprKind::OptionalMapEntryKey(value)
        | ExprKind::OptionalMessageField(value)
        | ExprKind::OptionalIndexSelector(value) => {
            resolve_json_field_names_in_place(value, container, variables, functions, descriptor);
        }
        ExprKind::Map(entries) => {
            for (k, v) in entries.iter_mut() {
                resolve_json_field_names_in_place(k, container, variables, functions, descriptor);
                resolve_json_field_names_in_place(v, container, variables, functions, descriptor);
            }
        }
        ExprKind::Unary { expr: child, .. } => {
            resolve_json_field_names_in_place(child, container, variables, functions, descriptor);
        }
        ExprKind::Binary { left, right, .. } => {
            resolve_json_field_names_in_place(left, container, variables, functions, descriptor);
            resolve_json_field_names_in_place(right, container, variables, functions, descriptor);
        }
        ExprKind::Conditional {
            condition,
            then_expr,
            else_expr,
        } => {
            resolve_json_field_names_in_place(
                condition, container, variables, functions, descriptor,
            );
            resolve_json_field_names_in_place(
                then_expr, container, variables, functions, descriptor,
            );
            resolve_json_field_names_in_place(
                else_expr, container, variables, functions, descriptor,
            );
        }
        ExprKind::Index { target, index } => {
            resolve_json_field_names_in_place(target, container, variables, functions, descriptor);
            resolve_json_field_names_in_place(index, container, variables, functions, descriptor);
        }
        ExprKind::Call { args, .. } => {
            for a in args.iter_mut() {
                resolve_json_field_names_in_place(a, container, variables, functions, descriptor);
            }
        }
        ExprKind::ReceiverCall { target, args, .. } => {
            resolve_json_field_names_in_place(target, container, variables, functions, descriptor);
            for a in args.iter_mut() {
                resolve_json_field_names_in_place(a, container, variables, functions, descriptor);
            }
        }
        ExprKind::Comprehension {
            iter_range,
            accu_init,
            loop_condition,
            loop_step,
            result,
            ..
        } => {
            resolve_json_field_names_in_place(
                iter_range, container, variables, functions, descriptor,
            );
            resolve_json_field_names_in_place(
                accu_init, container, variables, functions, descriptor,
            );
            resolve_json_field_names_in_place(
                loop_condition,
                container,
                variables,
                functions,
                descriptor,
            );
            resolve_json_field_names_in_place(
                loop_step, container, variables, functions, descriptor,
            );
            resolve_json_field_names_in_place(result, container, variables, functions, descriptor);
        }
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

    /// Returns the checked expression tree. Crate-internal helper for the
    /// optimizer, which folds this tree without going back through the source
    /// parser.
    pub(crate) fn expr(&self) -> &Expr {
        &self.parsed.expr
    }

    /// Returns a copy of this checked AST with its parsed expression replaced,
    /// preserving the deduced output type, container, descriptor provider, and
    /// enum semantics.
    ///
    /// Crate-internal helper for the optimizer: constant folding is
    /// type-preserving and changes only the expression tree, so every other
    /// field carries over unchanged.
    pub(crate) fn with_expr(self, parsed: ParsedAst) -> Self {
        CheckedAst {
            parsed,
            output_type: self.output_type,
            container: self.container,
            descriptor: self.descriptor,
            proto_enum_semantics: self.proto_enum_semantics,
        }
    }
}

/// Executable CEL program.
///
/// Compilation runs a *planning step* that pre-resolves free-function call
/// dispatch — the descriptor enum-constructor probe and host-function
/// classification that the evaluator would otherwise repeat on every `eval`.
/// The resolved plan is consulted by the evaluator's hot path; nodes the plan
/// does not cover are classified inline, so behavior is identical to the
/// unplanned path.
///
/// Cloning a `Program` deep-copies its expression tree, preserving each node's
/// [`NodeId`](crate::ast::NodeId). The dispatch plan is keyed by those ids, which
/// the clone carries verbatim, so the plan is simply cloned alongside the tree —
/// no rebuild is needed (and would only duplicate the construction-time work).
#[derive(Debug, Clone)]
pub struct Program {
    ast: CheckedAst,
    host_functions: BTreeMap<String, HostFunctionDecl>,
    /// Compile-time resolved dispatch plan for this program's expression tree.
    /// Keyed by each `Call` node's [`NodeId`](crate::ast::NodeId), which is data
    /// carried inside the node — stable across moves of the `Program` and
    /// preserved verbatim when the tree is cloned. Empty for trees whose ids are
    /// synthetic or non-unique (see [`plan::plan_expr`]), in which case every
    /// call is classified inline.
    plan: plan::Plan,
}

impl Program {
    /// Builds a program from a checked AST and host-function set, running the
    /// planning step over the checked expression tree. This is the single
    /// construction point so every `Program` (checked or unchecked) carries a
    /// plan derived from the same environment metadata the evaluator uses.
    fn from_checked(ast: CheckedAst, host_functions: BTreeMap<String, HostFunctionDecl>) -> Self {
        // The plan keys `Call` nodes by `NodeId`, which is data stored inside
        // each node rather than its heap address. Ids are therefore stable when
        // the program is later moved (returned, pushed into a `Vec`, stored in a
        // struct) and are copied verbatim when the tree is cloned, so the plan
        // built here stays valid for the whole lifetime of this `Program` and of
        // any clone — no rebuild on move or clone is required (the derived
        // `Clone` just copies the id-keyed map). `plan_expr` returns an empty
        // plan for trees whose ids are synthetic or non-unique, so populated
        // plans are always sound.
        let plan = plan::plan_expr(
            &ast.parsed.expr,
            &plan::PlanInputs {
                container: ast.container(),
                descriptor: ast.descriptor().as_ref(),
                host_functions: &host_functions,
            },
        );
        Self {
            ast,
            host_functions,
            plan,
        }
    }

    fn eval_deps(&self) -> eval::EvalDeps<'_> {
        eval::EvalDeps::new(
            self.ast.container(),
            self.ast.descriptor(),
            self.ast.proto_enum_semantics(),
            &self.host_functions,
        )
        .with_plan(&self.plan)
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

    /// Evaluates the program and reports the cost actually consumed.
    ///
    /// This is the analogue of cel-go's `ActualCostTracker`: the returned `u64`
    /// is the total cost the evaluation spent — the per-node step weight plus the
    /// per-call weight of each resolved call (a builtin's intrinsic weight, or a
    /// host overload's [`FunctionOverload::cost_weight`]). It increases with the
    /// work performed, so iterating a comprehension over a larger range or
    /// invoking a heavier overload (such as a regex `matches`) reports a larger
    /// cost.
    ///
    /// The cost is reported alongside the outcome whether evaluation succeeds,
    /// fails, or is interrupted by a [cost
    /// budget](EvalOptions::with_max_evaluation_cost), reflecting the work done
    /// up to that point. Use [`Program::eval_with_cost`] for the `Result<Value>`
    /// convenience form.
    pub fn eval_result_with_cost(
        &self,
        activation: &Activation,
        options: EvalOptions,
    ) -> (EvalResult, u64) {
        eval::eval_expr_result_with_cost(
            &self.ast.parsed.expr,
            activation,
            self.eval_deps(),
            options,
        )
    }

    /// Evaluates the program with the supplied activation and reports the cost
    /// actually consumed alongside the value.
    ///
    /// Convenience wrapper over [`Program::eval_result_with_cost`] that flattens
    /// the outcome into the same `Result<Value>` channel as [`Program::eval`]:
    /// an error or unknown outcome is surfaced as an [`ErrorSet`]. The reported
    /// cost reflects the work performed regardless of the outcome.
    ///
    /// # Errors
    ///
    /// Returns an [`ErrorSet`] when evaluation produces a CEL error, yields an
    /// unknown, or exceeds a configured resource limit.
    pub fn eval_with_cost(
        &self,
        activation: &Activation,
        options: EvalOptions,
    ) -> (Result<Value>, u64) {
        let (outcome, cost) = self.eval_result_with_cost(activation, options);
        (outcome.into_result(), cost)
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
    /// to `ExprKind::Literal` nodes.  Fully-known lists and maps whose elements are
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
