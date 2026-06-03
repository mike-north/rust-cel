/// Support level for one conformance proto surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SupportStatus {
    /// The field is accepted and applied for the native conformance runner.
    Supported,
    /// The field is accepted only for a documented subset.
    Partial,
    /// The field is non-semantic metadata for runner behavior.
    MetadataOnly,
    /// The category is tracked but not implemented yet.
    Missing,
}

impl SupportStatus {
    /// Stable lowercase label used by project-room TSV artifacts.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Supported => "supported",
            Self::Partial => "partial",
            Self::MetadataOnly => "metadata_only",
            Self::Missing => "missing",
        }
    }
}

/// One row in the `env_config.proto` support matrix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SupportRow {
    /// Fully-qualified proto message being tracked.
    pub proto: &'static str,
    /// Field name from the generated protobuf descriptor.
    pub field: &'static str,
    /// Current implementation status for the field.
    pub status: SupportStatus,
    /// Current behavior that is covered by tests or conformance cases.
    pub current_support: &'static str,
    /// Remaining gap before this field can be called complete.
    pub remaining: &'static str,
}

const ENV_CONFIG_SUPPORT_ROWS: &[SupportRow] = &[
    SupportRow {
        proto: "cel.expr.conformance.Environment",
        field: "name",
        status: SupportStatus::MetadataOnly,
        current_support: "Accepted as non-semantic environment metadata.",
        remaining: "Not surfaced in SimpleTestCase because it does not affect execution.",
    },
    SupportRow {
        proto: "cel.expr.conformance.Environment",
        field: "description",
        status: SupportStatus::MetadataOnly,
        current_support: "Accepted as non-semantic environment metadata.",
        remaining: "Not surfaced in SimpleTestCase because it does not affect execution.",
    },
    SupportRow {
        proto: "cel.expr.conformance.Environment",
        field: "container",
        status: SupportStatus::Supported,
        current_support: "Mapped to SimpleTestCase.container and installed on the native Env.",
        remaining: "",
    },
    SupportRow {
        proto: "cel.expr.conformance.Environment",
        field: "imports",
        status: SupportStatus::Supported,
        current_support: "Qualified protobuf type-name abbreviations are preserved and installed as type imports for built-in and descriptor-backed message types; conflicting aliases and non-qualified bare names fail closed.",
        remaining: "",
    },
    SupportRow {
        proto: "cel.expr.conformance.Environment",
        field: "stdlib",
        status: SupportStatus::Partial,
        current_support: "Default stdlib metadata, disabled stdlib, macro disabling, invalid mixed include/exclude subsets, macro subsets, non-function declarations and empty overload IDs in function subsets, and function subsets for covered overload IDs are enforced for allowed and rejected outcomes, including string conversion, string/int addition, global/receiver size overload splits, checker-time no-match diagnostics for size, string predicates, and covered standard conversions, and overload-subset include validation for all scalar arithmetic families (multiply_int64/multiply_double, subtract_int64/subtract_double, modulo_int64/modulo_uint64, divide_int64/divide_double, negate_int64/negate_double), all comparison families (less_int64/less_string, less_equals_int64/less_equals_string, greater_int64/greater_string, greater_equals_int64/greater_equals_string), and conversion families (int64_to_int64/string_to_int64, bool_to_bool/string_to_bool).",
        remaining: "Complete checker-owned overload dispatch coverage beyond the covered overload IDs is not complete.",
    },
    SupportRow {
        proto: "cel.expr.conformance.Environment",
        field: "extensions",
        status: SupportStatus::Partial,
        current_support: "Promoted native extension libraries are accepted as metadata for empty, latest, or numeric versions: bindings, block, comprehensions, encoders, lists, math, network, optional, protos, regex, sets, and strings; CEL-Go canonical names and aliases for promoted libraries are normalized for bindings, encoders, lists, math, protos, regex, sets, strings, two-var-comprehensions/comprev2, and optional (cel.lib.ext.optional) metadata; unknown extension libraries and invalid version strings fail closed; duplicate same-version extension entries are idempotent while conflicting versions for one extension fail closed; bindings-library v0 metadata admits cel.bind while v1 admits cel.block/cel.@block and v0 rejects block helpers; optional-library v1 metadata admits optFlatMap and optMap while rejecting covered v2 helpers first, last, unwrapOpt, and optional.unwrap; math-library v0/v1/v2 metadata admits greatest, the covered v1 scalar rounding, absolute/sign, floating-point classification, and bitwise helper families, and sqrt at their reference-introduced versions; strings-library v0/v1/v2/v3 metadata admits charAt, indexOf, lastIndexOf, lowerAscii, replace, split, substring, trim, upperAscii, strings.quote, format, list join, and reverse at their reference-introduced versions; lists-library v0/v1/v2 metadata admits slice, flatten, reverse, lists.range, distinct, sort, and sortBy at their reference-introduced versions; sets-library metadata admits sets.contains, sets.equivalent, and sets.intersects; regex-library metadata admits regex.extract, regex.extractAll, and regex.replace.",
        remaining: "Version-specific extension availability for other promoted-library functions remains incomplete.",
    },
    SupportRow {
        proto: "cel.expr.conformance.Environment",
        field: "context_variable",
        status: SupportStatus::Partial,
        current_support: "Conformance TestAllTypes context variables and descriptor-derived message fields are lowered into checker variables, mutually exclusive context_variable plus declarations metadata fails closed, and descriptor-backed suite context messages can decode scalar, enum-label, repeated scalar, map including enum-label, signed/unsigned varint, fixed-width, zig-zag signed, signed fixed-width, bytes, floating-point values, well-known Duration, Timestamp, Struct, ListValue, Value, wrapper, Any including bracketed payloads with embedded time, JSON WKT, packed scalar, scalar-map, nested-message-map, wrapper, FieldMask, and Empty fields, plus FieldMask and Empty textproto values, nested textproto/binary values, plus binary packed and unpacked repeated scalar values.",
        remaining: "General context message activation and runtime descriptor-backed context providers are not complete.",
    },
    SupportRow {
        proto: "cel.expr.conformance.Environment",
        field: "declarations",
        status: SupportStatus::Partial,
        current_support: "Supported ident, free-function, and instance-function declarations are installed in the native Env and service requests for check-only result typing and metadata; declared calls with no matching overload fail checking; suite and service function declarations that omit or duplicate checked.proto overload IDs, or whose parameter types overlap after type-parameter erasure, fail closed; ident declarations with function types, decls with missing kinds, and overloads with unsupported parameter or result types all fail closed with deterministic diagnostics.",
        remaining: "Complete overload resolution and full checker-owned declaration metadata remain.",
    },
    SupportRow {
        proto: "cel.expr.conformance.Environment",
        field: "validators",
        status: SupportStatus::Supported,
        current_support: "Timestamp, duration, matches, homogeneous-literal, and comprehension-nesting validators are enforced as AST preflight checks; unsupported validator names and malformed configs fail closed.",
        remaining: "",
    },
    SupportRow {
        proto: "cel.expr.conformance.Environment",
        field: "features",
        status: SupportStatus::Supported,
        current_support: "Macro-call-tracking, cross-type numeric comparisons, backtick escape syntax, and JSON field-name feature metadata are recognized; disabled known feature metadata preserves the default native behavior, disabled cross-type metadata rejects static heterogeneous numeric relations while preserving dynamic numeric comparison behavior, and unknown feature flags fail closed.",
        remaining: "",
    },
    SupportRow {
        proto: "cel.expr.conformance.Environment",
        field: "disable_standard_cel_declarations",
        status: SupportStatus::Supported,
        current_support: "Deprecated spelling maps to the same no_std_env behavior as stdlib.disabled.",
        remaining: "",
    },
    SupportRow {
        proto: "cel.expr.conformance.Environment",
        field: "message_type_extension",
        status: SupportStatus::Partial,
        current_support: "FileDescriptorSet message fields and enum constants are extracted for checker field typing, map-entry fields, nested messages, declared message variables, suite textproto/binary Any value decoding for scalar, enum-label, repeated scalar, map including enum-label, signed/unsigned varint, fixed-width, zig-zag signed, signed fixed-width, bytes, floating-point values, nested fields, binary packed and unpacked repeated scalar fields, well-known time fields, well-known JSON fields, protobuf wrapper fields, google.protobuf.Any fields including bracketed packed scalar, scalar-map, and nested-message-map payloads, google.protobuf.FieldMask fields, google.protobuf.Empty fields, descriptor-backed enum constant resolution, descriptor-backed enum constructors from int values and string labels, descriptor-backed runtime default selection for unset proto3 scalar, repeated, map, and message fields, descriptor-backed explicit proto2 scalar and enum default selection while preserving absent-field has() semantics for suite values, and descriptor-backed message literal field validation.",
        remaining: "Full runtime descriptor-provider architecture, broader proto2/default/presence fidelity beyond the covered explicit default subset, arbitrary enum type/value provider semantics, and transport-level provider configuration remain.",
    },
    SupportRow {
        proto: "cel.expr.conformance.Environment",
        field: "enable_macro_call_tracking",
        status: SupportStatus::Supported,
        current_support: "Deprecated spelling maps to enabled cel.feature.macro_call_tracking metadata.",
        remaining: "",
    },
];

/// Returns the maintained support matrix for `env_config.proto` Environment fields.
pub fn env_config_support_rows() -> &'static [SupportRow] {
    ENV_CONFIG_SUPPORT_ROWS
}

/// One row in the checked-expression metadata coverage matrix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CheckedMetadataSupportRow {
    /// Stable category identifier used by TSV outputs and project-room notes.
    pub category: &'static str,
    /// Current implementation status for this checked metadata category.
    pub status: SupportStatus,
    /// Current behavior that is covered by tests or conformance cases.
    pub current_support: &'static str,
    /// Remaining gap before this category can be called complete.
    pub remaining: &'static str,
}

const CHECKED_METADATA_SUPPORT_ROWS: &[CheckedMetadataSupportRow] = &[
    CheckedMetadataSupportRow {
        category: "checked_expr_envelope",
        status: SupportStatus::Supported,
        current_support: "CheckResponse returns a CheckedExpr envelope with parsed expr, source_info, and expr_version for source-backed and proto-backed native subsets.",
        remaining: "",
    },
    CheckedMetadataSupportRow {
        category: "source_info_line_offsets",
        status: SupportStatus::Supported,
        current_support: "Parse and check responses preserve SourceInfo location, line offsets, and expression positions for the native parser subset.",
        remaining: "",
    },
    CheckedMetadataSupportRow {
        category: "source_info_macro_calls",
        status: SupportStatus::Supported,
        current_support: "Parse responses and checked source_info include macro_calls for expanded has(), standard receiver macro forms, and protos extension macros; macro-call values retain the replaced expression ID.",
        remaining: "",
    },
    CheckedMetadataSupportRow {
        category: "type_map_root",
        status: SupportStatus::Supported,
        current_support: "Root expression type is populated from the native checked AST output type.",
        remaining: "",
    },
    CheckedMetadataSupportRow {
        category: "type_map_constants",
        status: SupportStatus::Supported,
        current_support: "Primitive, null, bytes, string, type, timestamp, duration, enum, and native abstract literal types are encoded for typed protobuf expressions.",
        remaining: "",
    },
    CheckedMetadataSupportRow {
        category: "type_map_aggregate_literals",
        status: SupportStatus::Supported,
        current_support: "List, map, optional aggregate marker, and message literal type_map entries are emitted for the native AST subset, including non-root aggregate literals and optional aggregate entries typed by their present value type.",
        remaining: "",
    },
    CheckedMetadataSupportRow {
        category: "type_map_selects",
        status: SupportStatus::Partial,
        current_support: "Select type_map entries cover declared variables, descriptor-free TestAllTypes fields, descriptor-derived suite message fields including nested dotted ConformanceService descriptor-field declarations, and has() test-only selects.",
        remaining: "General descriptor-backed field selects and checker-owned presence/nullability semantics remain.",
    },
    CheckedMetadataSupportRow {
        category: "type_map_calls",
        status: SupportStatus::Partial,
        current_support: "Call type_map entries cover native builtin calls, dyn-producing call nodes, supported declared functions, and promoted extension subsets.",
        remaining: "Complete standard-library and extension overload resolution remains checker-owned future work.",
    },
    CheckedMetadataSupportRow {
        category: "type_map_comprehension_locals",
        status: SupportStatus::Supported,
        current_support: "Comprehension iteration and accumulator local types are inferred for parser-expanded exists, all, existsOne, filter, map, transformList, transformMap, transformMapEntry, and inbound canonical comprehension loops; comprehension locals do not receive global reference_map entries.",
        remaining: "No remaining gap for this category.",
    },
    CheckedMetadataSupportRow {
        category: "reference_map_declared_identifiers",
        status: SupportStatus::Supported,
        current_support: "Declared identifiers from service type_env are recorded in reference_map unless shadowed by comprehension locals.",
        remaining: "",
    },
    CheckedMetadataSupportRow {
        category: "reference_map_qualified_select_declarations",
        status: SupportStatus::Supported,
        current_support: "Qualified dotted variable declarations are resolved on the select expression that names the declared symbol.",
        remaining: "",
    },
    CheckedMetadataSupportRow {
        category: "reference_map_type_denotations",
        status: SupportStatus::Supported,
        current_support: "CEL type denotations such as int, type, optional_type, net.IP, net.CIDR, and well-known time types receive reference entries.",
        remaining: "",
    },
    CheckedMetadataSupportRow {
        category: "reference_map_message_constructors",
        status: SupportStatus::Partial,
        current_support: "Message literal constructors receive container-qualified references for the native descriptor-free and imported-type subset.",
        remaining: "Constructor references should come from a real descriptor/type provider rather than fixture-scoped qualification.",
    },
    CheckedMetadataSupportRow {
        category: "reference_map_enum_constants",
        status: SupportStatus::Partial,
        current_support: "Conformance proto2/proto3 enum constants and descriptor-derived suite enum constants receive reference_map entries in the loaded corpus.",
        remaining: "General descriptor-backed enum constant references for upstream service descriptor providers remain.",
    },
    CheckedMetadataSupportRow {
        category: "reference_map_builtin_overload_ids",
        status: SupportStatus::Partial,
        current_support: "Builtin arithmetic, relation, equality, logical, membership, index, ternary, size, conversion, string predicate, and time accessor overload IDs are emitted for covered native types; standard size, string predicate, covered conversion calls, covered arithmetic operators including modulo, covered relation operators, covered logical operators, unary negation, time accessor receivers/timezone arguments, covered equality operators, covered membership operators, covered index operators, the ternary conditional, strings extension integer-argument methods (charAt/substring/indexOf/lastIndexOf), strings extension string-argument methods (replace/split), strings extension format/join methods, lists extension receiver methods (slice/distinct/sort/flatten), math extension bit operations (bitAnd/bitOr/bitXor/bitNot/bitShiftLeft/bitShiftRight), math extension scalar functions (abs/sign/ceil/floor/round/trunc/sqrt/isInf/isNaN/isFinite), qualified extension functions for regex (extract/extractAll/replace), sets (contains/equivalent/intersects), base64 (encode/decode), strings.quote, lists.range, proto.hasExt/getExt, and ip.isCanonical, and optional constructors (optional.of, optional.ofNonZeroValue, optional.none) now reject static arguments with no matching overload before checked metadata is emitted.",
        remaining: "Complete standard overload tables and checker-owned overload resolution remain.",
    },
    CheckedMetadataSupportRow {
        category: "reference_map_extension_overload_ids",
        status: SupportStatus::Supported,
        current_support: "Promoted extension overload IDs are emitted for encoders, strings, lists, math, optional, block, network, regex, sets, and comprehensions-v2 map insertion and map-entry insertion subsets.",
        remaining: "",
    },
    CheckedMetadataSupportRow {
        category: "reference_map_declared_function_overload_ids",
        status: SupportStatus::Partial,
        current_support: "Supported service type_env free-function and instance-function declarations preserve supplied overload IDs and reject calls with no matching declared overload; suite and service type_env imports reject missing or duplicate checked.proto overload IDs and overlapping overload parameter sets before producing checked references.",
        remaining: "Full checker-owned overload resolution, ambiguity diagnostics, and complete upstream overload identity coverage remain.",
    },
    CheckedMetadataSupportRow {
        category: "reference_map_descriptor_field_selects",
        status: SupportStatus::Supported,
        current_support: "Descriptor-derived field selections follow checked.proto reference placement: reference_map entries attach to the declared message base or qualified declaration prefix, including nested dotted ConformanceService descriptor-field declarations, while field selects are represented by type_map entries.",
        remaining: "No remaining reference-map placement gap for this subset.",
    },
];

/// Returns the maintained support matrix for checked-expression metadata categories.
pub fn checked_metadata_support_rows() -> &'static [CheckedMetadataSupportRow] {
    CHECKED_METADATA_SUPPORT_ROWS
}

/// One high-level milestone toward native full CEL conformance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FullConformanceMilestoneRow {
    /// Stable axis identifier emitted by `xtask conformance-progress`.
    pub axis: &'static str,
    /// Current implementation status for the milestone.
    pub status: SupportStatus,
    /// Current behavior that is already covered by tests, audits, or docs.
    pub current_support: &'static str,
    /// Evidence that would let this milestone be called complete.
    pub completion_signal: &'static str,
    /// Next measurable movement for this milestone.
    pub next_measurement: &'static str,
}

const FULL_CONFORMANCE_MILESTONE_ROWS: &[FullConformanceMilestoneRow] = &[
    FullConformanceMilestoneRow {
        axis: "loaded_corpus_regression",
        status: SupportStatus::Supported,
        current_support: "All loaded manifest cases pass, with zero xfail, unsupported, stale, unreasoned, or duplicate canonical cases.",
        completion_signal: "Every admitted conformance case passes with a clean manifest and duplicate-canonical audit",
        next_measurement: "Keep the gate closed while importing broader cel-spec and mined reference cases.",
    },
    FullConformanceMilestoneRow {
        axis: "suite_environment_schema",
        status: SupportStatus::Partial,
        current_support: "All Environment fields are tracked; 8 of 13 are closed as supported or non-semantic metadata.",
        completion_signal: "Every Environment field is supported, fail-closed with complete validation, or documented as non-semantic metadata",
        next_measurement: "Move partial env_config rows to supported or metadata_only through suite-format tests.",
    },
    FullConformanceMilestoneRow {
        axis: "checked_ast_metadata",
        status: SupportStatus::Partial,
        current_support: "The checked metadata matrix tracks 18 categories; 12 are supported and 6 remain partial.",
        completion_signal: "CheckedExpr type_map, reference_map, overload IDs, macro metadata, and source info match CEL proto expectations for the supported language surface",
        next_measurement: "Promote one partial checked_metadata row at a time with service-level assertions.",
    },
    FullConformanceMilestoneRow {
        axis: "descriptor_backed_protobuf_provider",
        status: SupportStatus::Partial,
        current_support: "Descriptor-free conformance objects and suite FileDescriptorSet decoding cover selected message, enum, map, repeated, Any, and field metadata cases.",
        completion_signal: "General descriptor/type provider supports protobuf messages, enums, field presence, wrappers, Any, Struct/ListValue, extensions, and host objects",
        next_measurement: "Add descriptor-provider cases that do not depend on TestAllTypes fixture shortcuts.",
    },
    FullConformanceMilestoneRow {
        axis: "typed_overload_dispatch",
        status: SupportStatus::Partial,
        current_support: "The checker and service emit many builtin, declared, and extension overload IDs; public host functions now dispatch through declared free-function and receiver overload signatures, while builtin and extension runtime dispatch still use hard-coded call handling.",
        completion_signal: "Checker-owned overload resolution feeds deterministic typed builtin, extension, and host-function dispatch",
        next_measurement: "Replace one hard-coded function family with a typed overload registry slice.",
    },
    FullConformanceMilestoneRow {
        axis: "upstream_driver_conformance_service",
        status: SupportStatus::Partial,
        current_support: "The in-process NativeConformanceService covers every loaded corpus case through upstream-shaped protobuf request and response messages, and the cel-conformance-stdio binary exercises Parse, Check, and Eval across a process boundary with protobuf request/response bytes.",
        completion_signal: "A cross-process ConformanceService target can be exercised by upstream-style drivers",
        next_measurement: "Replace the stdio smoke harness with an upstream-driver-compatible network transport or driver adapter.",
    },
    FullConformanceMilestoneRow {
        axis: "performance_regression_gate",
        status: SupportStatus::Partial,
        current_support: "Criterion workloads compile, a smoke test covers shared workloads, two accepted local baselines are archived, xtask performance-summary converts Criterion estimates into candidate TSVs, xtask performance-threshold-check compares summaries against the latest archive with a 20% mean-regression policy, and CI now runs Criterion and validates that a fresh candidate TSV is generated.",
        completion_signal: "Automated threshold enforcement protects parse, check, compile, eval, allocation, and protobuf-heavy workloads",
        next_measurement: "Add host-matched CI threshold enforcement and broaden the benchmark workload set with allocation-sensitive and protobuf-heavy cases.",
    },
    FullConformanceMilestoneRow {
        axis: "runtime_resource_controls",
        status: SupportStatus::Supported,
        current_support: "Program evaluation accepts EvalOptions with deterministic total expression-step and comprehension-iteration limits shared across nested source-level and canonical comprehension loops, an accumulated evaluation-cost budget with overflow-safe charge logic, plus cancellation tokens and wall-clock deadlines checked at evaluation-step boundaries; NativeConformanceService now accepts an EvalOptions builder so every Eval request can apply the same controls without changing the EvalRequest protobuf surface; default evaluation remains unbounded.",
        completion_signal: "Evaluation exposes cost, cancellation, and bounded-comprehension controls compatible with CEL safety expectations",
        next_measurement: "Keep cost/cancellation/deadline coverage stable as evaluator weights and overload metadata evolve.",
    },
    FullConformanceMilestoneRow {
        axis: "partial_eval_residual_tracing",
        status: SupportStatus::Partial,
        current_support: "UnknownSet propagation and logical unknown/error precedence are covered for bound unknown identifiers and public host function results, and Activation now supports attribute-pattern unknown matching for root identifiers, qualified dotted roots, selects, has() presence paths, constant and dynamic index qualifiers with CEL int/uint equality, wildcard qualifiers, merged unknown IDs, sibling non-overlap, and comprehension-local shadowing.",
        completion_signal: "Partial activation, attribute-pattern unknowns, residual/prune support, and evaluation tracing are available over stable expression IDs",
        next_measurement: "Add residual/prune behavior, evaluation tracing, descriptor-backed attribute paths, and service-level stable-ID coverage.",
    },
];

/// Returns the tracked roadmap milestones that define broad full-conformance work.
pub fn full_conformance_milestone_rows() -> &'static [FullConformanceMilestoneRow] {
    FULL_CONFORMANCE_MILESTONE_ROWS
}

/// One smaller, measurable slice inside a broad full-conformance milestone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FullConformanceSliceRow {
    /// Broad milestone axis that owns this slice.
    pub axis: &'static str,
    /// Stable slice identifier emitted by `xtask conformance-progress`.
    pub slice: &'static str,
    /// Current implementation status for the slice.
    pub status: SupportStatus,
    /// Evidence that would let this slice be called complete.
    pub completion_signal: &'static str,
    /// Next measurable movement toward closing this slice.
    pub next_measurement: &'static str,
}

const FULL_CONFORMANCE_SLICE_ROWS: &[FullConformanceSliceRow] = &[
    FullConformanceSliceRow {
        axis: "loaded_corpus_regression",
        slice: "manifest_clean_gate",
        status: SupportStatus::Supported,
        completion_signal: "The manifest has no xfail, unsupported, stale, unreasoned, or duplicate canonical entries.",
        next_measurement: "Keep the gate closed while importing additional cases.",
    },
    FullConformanceSliceRow {
        axis: "loaded_corpus_regression",
        slice: "upstream_simple_corpus",
        status: SupportStatus::Supported,
        completion_signal: "Every executable vendored cel-spec simple textproto case is loaded and passing.",
        next_measurement: "Track upstream refresh deltas against the pinned cel-spec commit.",
    },
    FullConformanceSliceRow {
        axis: "loaded_corpus_regression",
        slice: "mined_suite_deduped_corpus",
        status: SupportStatus::Supported,
        completion_signal: "Imported suite-format cases are source-backed, deduplicated, manifest-tracked, and passing.",
        next_measurement: "Mine additional language-neutral Go, Java, and C++ cases without duplicating canonical behavior.",
    },
    FullConformanceSliceRow {
        axis: "loaded_corpus_regression",
        slice: "in_process_service_loaded_corpus",
        status: SupportStatus::Supported,
        completion_signal: "The in-process ConformanceService-shaped runner covers every loaded corpus case.",
        next_measurement: "Keep service coverage at parity with every admitted manifest case.",
    },
    FullConformanceSliceRow {
        axis: "suite_environment_schema",
        slice: "environment_field_matrix",
        status: SupportStatus::Supported,
        completion_signal: "Every Environment proto field is tracked in the support matrix.",
        next_measurement: "Keep the matrix synchronized with env_config.proto descriptor fields.",
    },
    FullConformanceSliceRow {
        axis: "suite_environment_schema",
        slice: "stdlib_subsets_and_declarations",
        status: SupportStatus::Partial,
        completion_signal: "Stdlib enable/disable, macro subsets, function subsets, overload subsets, and declaration interactions are fully validated.",
        next_measurement: "Overload-subset validation now covered for all scalar arithmetic families (multiply, subtract, modulo, divide, negate), all comparison families (less, less_equals, greater, greater_equals), and conversion families (int, bool); close the remaining declaration validation gaps.",
    },
    FullConformanceSliceRow {
        axis: "suite_environment_schema",
        slice: "extension_versions_and_aliases",
        status: SupportStatus::Partial,
        completion_signal: "All promoted extension libraries enforce version-specific function availability and recognized aliases.",
        next_measurement: "optMap v1 gating and cel.lib.ext.optional alias now covered; add version gates for any remaining promoted-library functions.",
    },
    FullConformanceSliceRow {
        axis: "suite_environment_schema",
        slice: "context_variable_activation",
        status: SupportStatus::Partial,
        completion_signal: "Context variables activate arbitrary descriptor-backed messages without fixture-specific shortcuts.",
        next_measurement: "Checker field promotion now works for arbitrary descriptor-backed types (including dot-prefixed names) via the message_fields recheck path; complete the slice by replacing fixture-scoped context-message runtime activation with a general descriptor-backed provider.",
    },
    FullConformanceSliceRow {
        axis: "suite_environment_schema",
        slice: "type_env_declarations",
        status: SupportStatus::Partial,
        completion_signal: "All supported Decl forms are installed with complete checker metadata, validation, and overload identity.",
        next_measurement: "Complete checker-owned declaration metadata.",
    },
    FullConformanceSliceRow {
        axis: "suite_environment_schema",
        slice: "message_type_extension_provider",
        status: SupportStatus::Partial,
        completion_signal: "FileDescriptorSet-backed message types, enum constants, field metadata, and runtime values are provided through a general provider.",
        next_measurement: "Extend message_type_extension beyond decoding and fixture-scoped metadata into runtime provider semantics.",
    },
    FullConformanceSliceRow {
        axis: "checked_ast_metadata",
        slice: "checked_envelope_source_and_macros",
        status: SupportStatus::Supported,
        completion_signal: "CheckedExpr envelopes preserve parsed expr, source_info, line offsets, positions, macro_calls, and expr_version for the native subset.",
        next_measurement: "Keep metadata stable as new parser and macro surfaces are admitted.",
    },
    FullConformanceSliceRow {
        axis: "checked_ast_metadata",
        slice: "type_map_literals_aggregates_comprehensions",
        status: SupportStatus::Supported,
        completion_signal: "Primitive constants, aggregate literals, optional aggregates, and comprehension locals receive checked type_map entries.",
        next_measurement: "Keep type_map coverage stable as new aggregate and macro cases land.",
    },
    FullConformanceSliceRow {
        axis: "checked_ast_metadata",
        slice: "type_map_selects_and_calls",
        status: SupportStatus::Partial,
        completion_signal: "Select and call type_map entries are produced from general descriptor-backed field typing and checker-owned overload resolution.",
        next_measurement: "Arithmetic (_+_, _*_, _%_) and comparison (_<_, _==_) call-result type_map assertions added; remaining: overload-ID verification in type_map / reference_map already covered separately.",
    },
    FullConformanceSliceRow {
        axis: "checked_ast_metadata",
        slice: "reference_map_identifiers_types_and_fields",
        status: SupportStatus::Supported,
        completion_signal: "Declared identifiers, qualified declarations, type denotations, and descriptor field-select reference placement match checked.proto expectations.",
        next_measurement: "Keep reference placement stable as descriptor-provider scope expands.",
    },
    FullConformanceSliceRow {
        axis: "checked_ast_metadata",
        slice: "reference_map_constructors_and_enums",
        status: SupportStatus::Partial,
        completion_signal: "Message constructor and enum constant references come from general descriptor/type providers.",
        next_measurement: "Move constructor and enum references away from fixture-scoped qualification.",
    },
    FullConformanceSliceRow {
        axis: "checked_ast_metadata",
        slice: "reference_map_overload_ids",
        status: SupportStatus::Supported,
        completion_signal: "All seven standard builtin families, all promoted extension libraries (strings, lists, math, optional, encoder, regex, block, comprehension, network), and declared host-function overloads are resolved through the typed registry and their overload IDs are verified end-to-end in service tests.",
        next_measurement: "Regression: any new builtin or extension family that bypasses the typed registry and hard-codes an overload ID outside of it.",
    },
    FullConformanceSliceRow {
        axis: "descriptor_backed_protobuf_provider",
        slice: "descriptor_metadata_extraction",
        status: SupportStatus::Partial,
        completion_signal: "FileDescriptorSet metadata supports arbitrary protobuf message fields, enum constants, map entries, nested messages, cross-file imports (dependency: field), oneof_decl field grouping, DescriptorField.in_oneof presence tracking for zero-value proto3 oneof scalars, and DescriptorField.is_proto2 presence tracking for zero-value proto2 singular scalars. Field presence edge cases covered: proto3 message-typed field explicit presence (present/absent), repeated field non-empty presence, proto3 oneof member at zero (explicit presence), proto2 singular scalar at zero (explicit presence), proto2 singular scalar at non-zero (explicit presence), proto2 singular scalar absent (explicit absence), proto2 singular enum at zero (explicit presence), proto3 oneof member-switch (absent member has() false, active member has() true), proto3 optional-keyword field at zero (explicit presence via synthetic oneof — in_oneof=true from oneof_index, same path as real oneof members), proto2 LABEL_REQUIRED field at non-zero (existence-based presence), proto2 LABEL_REQUIRED field at zero (existence-based presence — same path as LABEL_OPTIONAL proto2 singular fields), map<string,int32> field non-empty (has() true), map<string,int32> field absent (has() false — non-empty-collection semantics).",
        next_measurement: "Regression: any new descriptor-backed field presence edge case not exercised by the current suite (e.g., map fields in proto2 syntax, required fields of non-scalar types).",
    },
    FullConformanceSliceRow {
        axis: "descriptor_backed_protobuf_provider",
        slice: "descriptor_textproto_binary_decoding",
        status: SupportStatus::Partial,
        completion_signal: "Descriptor-guided textproto and binary decoding covers protobuf scalar, enum, repeated, map, WKT, Any, textproto extension, binary-wire extension, and nested values. WKT edges newly covered: Value(bool_value, null_value, string_value, struct_value→map key access, list_value→element index), standalone Struct and ListValue fields (map key access, list element index), repeated Timestamp (size/index), map<string, Duration> (key index), DoubleValue wrapper arithmetic, UInt64Value wrapper arithmetic, textproto repeated WKT message fields (repeated google.protobuf.Timestamp via context_message), size() on WellKnown(list_value)/WellKnown(value)/WellKnown(struct) descriptor field types (dedicated size_on_value_listvalue_fields case), and non-string-keyed maps with WKT values: map<int32, Duration>, map<int64, Timestamp>, map<bool, Duration>, map<uint32, Duration> (all index correctly from textproto context_message). Repeated non-Timestamp WKT message fields via textproto context_message now confirmed: repeated Duration (WellKnown arm), repeated Int64Value (Wrapper arm), repeated StringValue (Wrapper arm) — all decode correctly. The last documented textproto decoding edge is closed.",
        next_measurement: "Step 2 of the descriptor provider refactor: add FileDescriptorSet-backed ProtobufDescriptorProvider in cel-conformance and wire via EnvBuilder::with_descriptor_provider to replace the flat-map encoding path.",
    },
    FullConformanceSliceRow {
        axis: "descriptor_backed_protobuf_provider",
        slice: "general_runtime_descriptor_provider",
        status: SupportStatus::Partial,
        completion_signal: "Descriptor-backed activation and value access work for arbitrary protobuf messages, including cross-file type references, oneof member selection, proto3 default fallback, explicit presence for zero-value proto3 oneof scalar members, explicit presence for zero-value proto2 singular scalar fields via descriptor_backed_object_field_presence, and explicit presence for proto3 optional-keyword fields (synthetic-oneof path: in_oneof=true from oneof_index covers proto3_optional fields automatically). Step 1 of the DescriptorProvider refactor is complete: the five parallel flat maps are consolidated into a single Arc<FlatMapDescriptorProvider> through EnvBuilder, Env, CheckedAst, EvalDeps, EvalContext, and BlockLazyScope; the DescriptorProvider trait and FieldPresenceRule enum are public.",
        next_measurement: "Step 2: add FileDescriptorSet-backed ProtobufDescriptorProvider in cel-conformance; wire via EnvBuilder::with_descriptor_provider to replace the flat-map encoding path. Advance to descriptor-pool semantics by covering remaining WKT/provider edge cases and runtime provider activation paths.",
    },
    FullConformanceSliceRow {
        axis: "descriptor_backed_protobuf_provider",
        slice: "arbitrary_enum_type_value_provider",
        status: SupportStatus::Partial,
        completion_signal: "Enum type names and numeric/string constants are resolved through the general descriptor provider.",
        next_measurement: "Cover remaining provider activation paths: enum-typed map values, repeated enum fields, and runtime provider vs. checker-only paths for non-TestAllTypes enums.",
    },
    FullConformanceSliceRow {
        axis: "typed_overload_dispatch",
        slice: "standard_builtin_overload_registry",
        status: SupportStatus::Supported,
        completion_signal: "Every standard builtin family resolves through the typed standard_builtin_function_overloads registry: logical (_&&_, _||_, !_), scalar arithmetic (_+_, _-_, _*_, _/_, _%_, -_), comparison (_<_, _<=_, _>_, _>=_), concrete-type conversion (bool, bytes, double, duration, int, string, timestamp, uint), membership (@in), index (_[_]), well-known timestamp/duration arithmetic, comparison, and conversion, and equality (_==_, _!=_). All timestamp/duration families use WKT-aware matching in match_declared_type. Equality uses a single [Dyn, Dyn] wildcard overload per operator (one overload id for all types) since CEL defines equals/not_equals as non-type-discriminated; type-pair acceptance is validated separately by standard_equality_operator_accepts_call.",
        next_measurement: "Registry is complete for all standard builtin families. Keep stable; revisit only if new CEL standard families are added or the equality wildcard design changes.",
    },
    FullConformanceSliceRow {
        axis: "typed_overload_dispatch",
        slice: "host_function_overload_dispatch",
        status: SupportStatus::Partial,
        completion_signal: "Host functions are resolved and dispatched through the same checker-owned overload registry as CEL builtins.",
        next_measurement: "Ambiguity diagnostics added (overlapping overloads rejected via with_host_function returning Result) and parse→check→eval integration test added; next: upstream ConformanceService protocol host-function invocation.",
    },
    FullConformanceSliceRow {
        axis: "typed_overload_dispatch",
        slice: "extension_overload_registry",
        status: SupportStatus::Partial,
        completion_signal: "Promoted extension overloads use a complete version-gated typed registry for metadata and runtime dispatch.",
        next_measurement: "Service-level overload-id assertions now cover: strings (charAt, indexOf, lastIndexOf, lowerAscii, upperAscii, replace, split, substring, trim, reverse, format, join, strings.quote), lists (slice, flatten, distinct, sort-int, sortBy-int, reverse, lists.range), sort type variants (uint, double, bool, string for sort and sortBy), sets (sets.contains, sets.equivalent, sets.intersects), math (ceil, floor, round, trunc, isInf, isNaN, isFinite, abs, sign, sqrt, bitAnd/Or/Xor/Not/ShiftLeft/ShiftRight, greatest/least), optional (none, of, ofNonZeroValue, hasValue, value, or, orValue, unwrap, first, last, unwrapOpt, optindex, optional-index), encoder (base64.decode, base64.encode), regex (extract, extractAll, replace), network (ip, cidr, isIP, ip.isCanonical, family, isUnspecified, isLoopback, isGlobalUnicast, isLinkLocalMulticast, isLinkLocalUnicast, containsIP, containsCIDR, masked, prefixLength), block (cel.block), comprehension (@mapInsert key-value and map-map). Gaps remaining: duration/timestamp/bytes sort variants; cel.index overload id; any new extension families added after this measurement.",
    },
    FullConformanceSliceRow {
        axis: "upstream_driver_conformance_service",
        slice: "stdio_protobuf_smoke",
        status: SupportStatus::Supported,
        completion_signal: "Parse, Check, and Eval requests cross a process boundary as protobuf bytes.",
        next_measurement: "Keep stdio smoke coverage as the service message surface grows.",
    },
    FullConformanceSliceRow {
        axis: "upstream_driver_conformance_service",
        slice: "upstream_driver_transport",
        status: SupportStatus::Partial,
        completion_signal: "An upstream-style conformance driver can invoke the Rust service over a compatible transport.",
        next_measurement: "A persistent length-prefixed stdin/stdout request-loop server (cel-conformance-server) now handles multi-request sessions over NativeConformanceService; a full gRPC or network adapter compatible with upstream driver expectations remains for supported.",
    },
    FullConformanceSliceRow {
        axis: "performance_regression_gate",
        slice: "archived_baseline_and_threshold_checker",
        status: SupportStatus::Supported,
        completion_signal: "Accepted Criterion summaries are archived and threshold checks can reject regressions against them.",
        next_measurement: "Keep the archive schema and threshold policy exercised in CI.",
    },
    FullConformanceSliceRow {
        axis: "performance_regression_gate",
        slice: "criterion_candidate_generation_in_ci",
        status: SupportStatus::Supported,
        completion_signal: "CI generates fresh Criterion candidate summaries for regression comparison.",
        next_measurement: "Keep CI candidate generation stable while adding host-matched threshold enforcement and allocation-sensitive/protobuf-heavy workloads.",
    },
    FullConformanceSliceRow {
        axis: "runtime_resource_controls",
        slice: "step_and_comprehension_limits",
        status: SupportStatus::Supported,
        completion_signal: "Program evaluation exposes deterministic expression-step and comprehension-iteration limits.",
        next_measurement: "Keep limit behavior covered as evaluator internals change.",
    },
    FullConformanceSliceRow {
        axis: "runtime_resource_controls",
        slice: "cost_cancellation_deadline_limits",
        status: SupportStatus::Supported,
        completion_signal: "Evaluation exposes cost accounting, cancellation, and deadline hooks through public API and service paths.",
        next_measurement: "Keep cost, cancellation, and deadline coverage stable as evaluator weights and overload metadata evolve.",
    },
    FullConformanceSliceRow {
        axis: "partial_eval_residual_tracing",
        slice: "attribute_pattern_unknowns",
        status: SupportStatus::Supported,
        completion_signal: "Partial activation unknowns cover root, qualified, select, has(), index, wildcard, and shadowing behavior.",
        next_measurement: "Keep attribute-pattern matching stable while residual support lands.",
    },
    FullConformanceSliceRow {
        axis: "partial_eval_residual_tracing",
        slice: "residual_prune_and_trace_outputs",
        status: SupportStatus::Partial,
        completion_signal: "Partial evaluation can return residual/pruned expressions and evaluation traces over stable expression IDs.",
        next_measurement: "Evaluation traces (EvalTrace) now returned alongside ResidualExpr from eval_residual; trace records each visited Expr node's EvalResult keyed by Debug representation (the prune pass stops descending once a node folds, so not every leaf is recorded). Aggregate folding and short-circuit pruning also work. Remaining: service wiring for the trace output.",
    },
    FullConformanceSliceRow {
        axis: "partial_eval_residual_tracing",
        slice: "function_result_unknowns_and_stable_ids",
        status: SupportStatus::Partial,
        completion_signal: "Function-result unknowns and descriptor-backed attribute paths propagate over stable expression IDs.",
        next_measurement: "Descriptor-backed attribute path unknown tests added (descriptor_backed_attribute_path_unknown_propagates_through_field_select, descriptor_backed_attribute_path_unknown_propagates_through_nested_select). Remaining: service-level stable-ID assertions for attribute-path unknowns.",
    },
];

/// Returns the smaller completion slices used for incremental full-conformance planning.
pub fn full_conformance_slice_rows() -> &'static [FullConformanceSliceRow] {
    FULL_CONFORMANCE_SLICE_ROWS
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use protobuf::MessageFull;

    use super::*;
    use crate::pb;

    #[test]
    fn env_config_support_matrix_covers_every_environment_field() {
        let descriptor = <pb::env_config::Environment as MessageFull>::descriptor();
        let proto_fields = descriptor
            .fields()
            .map(|field| field.name().to_owned())
            .collect::<BTreeSet<_>>();
        let matrix_fields = env_config_support_rows()
            .iter()
            .map(|row| row.field.to_owned())
            .collect::<BTreeSet<_>>();

        assert_eq!(
            matrix_fields, proto_fields,
            "support matrix must stay in sync with env_config.proto"
        );
    }

    #[test]
    fn env_config_support_matrix_tracks_current_partial_gaps() {
        let rows = env_config_support_rows();

        let stdlib = rows
            .iter()
            .find(|row| row.field == "stdlib")
            .expect("stdlib row");
        assert_eq!(stdlib.status, SupportStatus::Partial);
        assert!(
            stdlib
                .current_support
                .contains("checker-time no-match diagnostics for size, string predicates, and covered standard conversions"),
            "stdlib row should describe checker-owned standard overload validation slices"
        );

        let declarations = rows
            .iter()
            .find(|row| row.field == "declarations")
            .expect("declarations row");
        assert_eq!(declarations.status, SupportStatus::Partial);
        assert!(
            declarations.current_support.contains("instance-function"),
            "declarations row should describe supported receiver-style function declarations"
        );
        assert!(
            declarations
                .current_support
                .contains("parameter types overlap after type-parameter erasure"),
            "declarations row should describe fail-closed overload overlap validation"
        );
        assert!(
            declarations
                .current_support
                .contains("declared calls with no matching overload fail checking"),
            "declarations row should describe declared-call overload checking"
        );
        assert!(
            declarations
                .remaining
                .contains("checker-owned declaration metadata"),
            "declarations row should expose remaining checker declaration gaps"
        );

        let message_type_extension = rows
            .iter()
            .find(|row| row.field == "message_type_extension")
            .expect("message_type_extension row");
        assert_eq!(message_type_extension.status, SupportStatus::Partial);
        assert!(
            message_type_extension
                .remaining
                .contains("runtime descriptor-provider architecture"),
            "message_type_extension row should expose descriptor-provider gap"
        );
    }

    #[test]
    fn checked_metadata_support_matrix_tracks_required_categories() {
        let categories = checked_metadata_support_rows()
            .iter()
            .map(|row| row.category.to_owned())
            .collect::<BTreeSet<_>>();

        for category in [
            "checked_expr_envelope",
            "source_info_macro_calls",
            "type_map_root",
            "type_map_comprehension_locals",
            "reference_map_declared_identifiers",
            "reference_map_builtin_overload_ids",
            "reference_map_descriptor_field_selects",
        ] {
            assert!(
                categories.contains(category),
                "checked metadata matrix missing category {category}"
            );
        }
    }

    #[test]
    fn checked_metadata_support_matrix_exposes_current_partial_gaps() {
        let rows = checked_metadata_support_rows();

        let descriptor_fields = rows
            .iter()
            .find(|row| row.category == "reference_map_descriptor_field_selects")
            .expect("descriptor field select row");
        assert_eq!(descriptor_fields.status, SupportStatus::Supported);
        assert!(
            descriptor_fields
                .current_support
                .contains("declared message base"),
            "descriptor field row should describe checked.proto reference placement"
        );

        let aggregates = rows
            .iter()
            .find(|row| row.category == "type_map_aggregate_literals")
            .expect("aggregate literal row");
        assert_eq!(aggregates.status, SupportStatus::Supported);
        assert!(
            aggregates
                .current_support
                .contains("optional aggregate entries"),
            "aggregate literal row should include optional aggregate type coverage"
        );

        let overloads = rows
            .iter()
            .find(|row| row.category == "reference_map_declared_function_overload_ids")
            .expect("declared function overload row");
        assert_eq!(overloads.status, SupportStatus::Partial);
        assert!(
            overloads
                .current_support
                .contains(
                    "reject missing or duplicate checked.proto overload IDs and overlapping overload parameter sets",
                ),
            "declared overload row should describe overload identity validation coverage"
        );
        assert!(
            overloads
                .current_support
                .contains("reject calls with no matching declared overload"),
            "declared overload row should describe no-match diagnostics"
        );
        assert!(
            overloads
                .remaining
                .contains("checker-owned overload resolution"),
            "declared overload row should keep checker-owned overload gap visible"
        );

        let builtin_overloads = rows
            .iter()
            .find(|row| row.category == "reference_map_builtin_overload_ids")
            .expect("builtin overload row");
        assert_eq!(builtin_overloads.status, SupportStatus::Partial);
        assert!(
            builtin_overloads
                .current_support
                .contains("optional constructors (optional.of, optional.ofNonZeroValue, optional.none) now reject static arguments"),
            "builtin overload row should describe static standard no-match validation"
        );

        let comprehension_locals = rows
            .iter()
            .find(|row| row.category == "type_map_comprehension_locals")
            .expect("comprehension locals row");
        assert_eq!(comprehension_locals.status, SupportStatus::Supported);
        assert!(
            comprehension_locals
                .current_support
                .contains("transformMapEntry"),
            "comprehension locals row should include collection macro coverage"
        );

        let extension_overloads = rows
            .iter()
            .find(|row| row.category == "reference_map_extension_overload_ids")
            .expect("extension overload row");
        assert_eq!(extension_overloads.status, SupportStatus::Supported);
        assert!(
            extension_overloads
                .current_support
                .contains("map-entry insertion"),
            "extension overload row should include the promoted transformMapEntry lowering"
        );
    }

    #[test]
    fn full_conformance_milestone_matrix_tracks_broad_remaining_work() {
        let rows = full_conformance_milestone_rows();
        let axes = rows
            .iter()
            .map(|row| row.axis.to_owned())
            .collect::<BTreeSet<_>>();

        assert_eq!(rows.len(), 9, "roadmap milestone denominator changed");
        for axis in [
            "loaded_corpus_regression",
            "suite_environment_schema",
            "checked_ast_metadata",
            "descriptor_backed_protobuf_provider",
            "typed_overload_dispatch",
            "upstream_driver_conformance_service",
            "performance_regression_gate",
            "runtime_resource_controls",
            "partial_eval_residual_tracing",
        ] {
            assert!(axes.contains(axis), "roadmap matrix missing axis {axis}");
        }

        let supported = rows
            .iter()
            .filter(|row| row.status == SupportStatus::Supported)
            .count();
        let partial = rows
            .iter()
            .filter(|row| row.status == SupportStatus::Partial)
            .count();
        let missing = rows
            .iter()
            .filter(|row| row.status == SupportStatus::Missing)
            .count();

        assert_eq!(supported, 2);
        assert_eq!(partial, 7);
        assert_eq!(missing, 0);

        let protobuf = rows
            .iter()
            .find(|row| row.axis == "descriptor_backed_protobuf_provider")
            .expect("protobuf provider milestone");
        assert_eq!(protobuf.status, SupportStatus::Partial);
        assert!(
            protobuf
                .completion_signal
                .contains("General descriptor/type provider"),
            "protobuf milestone should name the descriptor-provider completion signal"
        );

        let service = rows
            .iter()
            .find(|row| row.axis == "upstream_driver_conformance_service")
            .expect("service milestone");
        assert_eq!(service.status, SupportStatus::Partial);
        assert!(
            service
                .completion_signal
                .contains("cross-process ConformanceService"),
            "service milestone should expose upstream-driver compatibility"
        );

        let performance = rows
            .iter()
            .find(|row| row.axis == "performance_regression_gate")
            .expect("performance milestone");
        assert_eq!(performance.status, SupportStatus::Partial);
        assert!(
            performance
                .current_support
                .contains("performance-threshold-check"),
            "performance milestone should describe automated threshold-check coverage"
        );

        let resource_controls = rows
            .iter()
            .find(|row| row.axis == "runtime_resource_controls")
            .expect("runtime resource controls milestone");
        assert_eq!(resource_controls.status, SupportStatus::Supported);
        assert!(
            resource_controls
                .current_support
                .contains("comprehension-iteration limit"),
            "resource-control milestone should describe the implemented bounded-comprehension slice"
        );
        assert!(
            resource_controls
                .current_support
                .contains("expression-step"),
            "resource-control milestone should describe the implemented evaluation step budget"
        );
        assert!(
            resource_controls
                .current_support
                .contains("evaluation-cost budget"),
            "resource-control milestone should describe the implemented cost-accounting slice"
        );
        assert!(
            resource_controls
                .current_support
                .contains("NativeConformanceService"),
            "resource-control milestone should describe service-level wiring"
        );

        let partial_eval = rows
            .iter()
            .find(|row| row.axis == "partial_eval_residual_tracing")
            .expect("partial eval milestone");
        assert_eq!(partial_eval.status, SupportStatus::Partial);
        assert!(
            partial_eval
                .current_support
                .contains("attribute-pattern unknown"),
            "partial-eval milestone should describe the implemented attribute-pattern slice"
        );
    }

    #[test]
    fn full_conformance_slice_matrix_tracks_incremental_work() {
        let rows = full_conformance_slice_rows();
        let slices = rows
            .iter()
            .map(|row| row.slice.to_owned())
            .collect::<BTreeSet<_>>();

        assert_eq!(rows.len(), 32, "completion-slice denominator changed");
        for slice in [
            "manifest_clean_gate",
            "environment_field_matrix",
            "type_map_selects_and_calls",
            "general_runtime_descriptor_provider",
            "host_function_overload_dispatch",
            "upstream_driver_transport",
            "criterion_candidate_generation_in_ci",
            "residual_prune_and_trace_outputs",
        ] {
            assert!(
                slices.contains(slice),
                "completion-slice matrix missing slice {slice}"
            );
        }

        let supported = rows
            .iter()
            .filter(|row| row.status == SupportStatus::Supported)
            .count();
        let partial = rows
            .iter()
            .filter(|row| row.status == SupportStatus::Partial)
            .count();
        let missing = rows
            .iter()
            .filter(|row| row.status == SupportStatus::Missing)
            .count();

        assert_eq!(supported, 16);
        assert_eq!(partial, 16);
        assert_eq!(missing, 0);

        let descriptor_provider = rows
            .iter()
            .find(|row| row.slice == "general_runtime_descriptor_provider")
            .expect("runtime descriptor provider slice");
        assert_eq!(descriptor_provider.status, SupportStatus::Partial);
        assert!(
            descriptor_provider
                .next_measurement
                .contains("descriptor-pool semantics"),
            "descriptor-provider slice should describe the remaining provider gap"
        );

        let enum_provider = rows
            .iter()
            .find(|row| row.slice == "arbitrary_enum_type_value_provider")
            .expect("enum provider slice");
        assert_eq!(enum_provider.status, SupportStatus::Partial);
        assert!(
            enum_provider
                .next_measurement
                .contains("non-TestAllTypes enums"),
            "enum provider slice should narrow the next measurement to remaining non-TestAllTypes paths"
        );

        let overload_dispatch = rows
            .iter()
            .find(|row| row.slice == "host_function_overload_dispatch")
            .expect("host function dispatch slice");
        assert_eq!(overload_dispatch.status, SupportStatus::Partial);
        assert!(
            overload_dispatch
                .completion_signal
                .contains("checker-owned overload registry"),
            "host-function slice should name typed overload dispatch"
        );

        let criterion_ci = rows
            .iter()
            .find(|row| row.slice == "criterion_candidate_generation_in_ci")
            .expect("criterion CI slice");
        assert_eq!(criterion_ci.status, SupportStatus::Supported);
        assert!(
            criterion_ci
                .next_measurement
                .contains("host-matched threshold"),
            "criterion CI slice should keep benchmark breadth work visible after candidate generation closes"
        );

        let runtime_limits = rows
            .iter()
            .find(|row| row.slice == "cost_cancellation_deadline_limits")
            .expect("runtime limits slice");
        assert_eq!(runtime_limits.status, SupportStatus::Supported);
        assert!(
            runtime_limits
                .completion_signal
                .contains("cost accounting, cancellation, and deadline"),
            "runtime limits slice should still name the cost/cancellation/deadline completion signal"
        );

        let residuals = rows
            .iter()
            .find(|row| row.slice == "residual_prune_and_trace_outputs")
            .expect("residual and trace slice");
        assert_eq!(residuals.status, SupportStatus::Partial);
        assert!(
            residuals
                .completion_signal
                .contains("stable expression IDs"),
            "residual slice should keep stable expression IDs visible"
        );

        let function_unknowns = rows
            .iter()
            .find(|row| row.slice == "function_result_unknowns_and_stable_ids")
            .expect("function-result unknowns slice");
        assert_eq!(function_unknowns.status, SupportStatus::Partial);
        assert!(
            function_unknowns
                .next_measurement
                .contains("service-level stable-ID"),
            "function-result unknowns slice should keep service stable-ID coverage visible"
        );
    }
}
