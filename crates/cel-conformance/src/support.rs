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
        current_support: "Default stdlib metadata, disabled stdlib, macro disabling, invalid mixed include/exclude subsets, macro subsets, non-function declarations and empty overload IDs in function subsets, and function subsets for covered overload IDs are enforced for allowed and rejected outcomes, including string conversion, string/int addition, and global/receiver size overload splits.",
        remaining: "Complete checker-owned overload dispatch coverage beyond the covered overload IDs is not complete.",
    },
    SupportRow {
        proto: "cel.expr.conformance.Environment",
        field: "extensions",
        status: SupportStatus::Partial,
        current_support: "Promoted native extension libraries are accepted as metadata for empty, latest, or numeric versions: bindings, block, comprehensions, encoders, lists, math, network, optional, protos, and strings; CEL-Go canonical names and aliases for promoted libraries are normalized for bindings, encoders, lists, math, protos, strings, and two-var-comprehensions/comprev2 metadata; unsupported CEL-Go sets and regex aliases still fail closed; unknown extension libraries and invalid version strings fail closed; optional-library v1 metadata admits optFlatMap while rejecting covered v2 helpers first, last, unwrapOpt, and optional.unwrap; math-library v0/v1/v2 metadata admits greatest, the covered v1 scalar rounding, absolute/sign, floating-point classification, and bitwise helper families, and sqrt at their reference-introduced versions; strings-library v0/v1/v2/v3 metadata admits charAt, indexOf, lastIndexOf, lowerAscii, replace, split, substring, trim, upperAscii, strings.quote, format, list join, and reverse at their reference-introduced versions; lists-library v0/v1/v2 metadata admits slice, flatten, reverse, lists.range, distinct, sort, and sortBy at their reference-introduced versions.",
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
        current_support: "Supported ident, free-function, and instance-function declarations are installed in the native Env and service requests for check-only result typing and metadata.",
        remaining: "Unsupported Decl forms, complete overload resolution, and full checker-owned declaration metadata remain.",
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
        current_support: "FileDescriptorSet message fields and enum constants are extracted for checker field typing, map-entry fields, nested messages, declared message variables, suite textproto/binary Any value decoding for scalar, enum-label, repeated scalar, map including enum-label, signed/unsigned varint, fixed-width, zig-zag signed, signed fixed-width, bytes, floating-point values, nested fields, binary packed and unpacked repeated scalar fields, well-known time fields, well-known JSON fields, protobuf wrapper fields, google.protobuf.Any fields including bracketed packed scalar, scalar-map, and nested-message-map payloads, google.protobuf.FieldMask fields, google.protobuf.Empty fields, and descriptor-backed enum constant resolution.",
        remaining: "Full runtime descriptor provider, arbitrary enum type/value provider semantics, and transport-level provider configuration remain.",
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
        current_support: "Select type_map entries cover declared variables, descriptor-free TestAllTypes fields, descriptor-derived suite message fields, and has() test-only selects.",
        remaining: "General descriptor-backed field selects and checker-owned presence/nullability semantics remain.",
    },
    CheckedMetadataSupportRow {
        category: "type_map_calls",
        status: SupportStatus::Partial,
        current_support: "Call type_map entries cover native builtin calls, supported declared functions, and promoted extension subsets.",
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
        current_support: "Builtin arithmetic, relation, equality, logical, membership, index, ternary, size, conversion, string predicate, and time accessor overload IDs are emitted for covered native types.",
        remaining: "Complete standard overload tables and checker-owned overload resolution remain.",
    },
    CheckedMetadataSupportRow {
        category: "reference_map_extension_overload_ids",
        status: SupportStatus::Supported,
        current_support: "Promoted extension overload IDs are emitted for encoders, strings, lists, math, optional, block, network, and comprehensions-v2 map insertion and map-entry insertion subsets.",
        remaining: "",
    },
    CheckedMetadataSupportRow {
        category: "reference_map_declared_function_overload_ids",
        status: SupportStatus::Partial,
        current_support: "Supported service type_env free-function and instance-function declarations preserve supplied overload IDs and synthesize deterministic IDs from request declaration order when no overload ID is provided.",
        remaining: "Full checker-owned overload resolution, ambiguity diagnostics, and complete upstream overload identity coverage remain.",
    },
    CheckedMetadataSupportRow {
        category: "reference_map_descriptor_field_selects",
        status: SupportStatus::Supported,
        current_support: "Descriptor-derived field selections follow checked.proto reference placement: reference_map entries attach to the declared message base or qualified declaration prefix, while field selects are represented by type_map entries.",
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
        current_support: "The checker and service emit many builtin, declared, and extension overload IDs, while runtime dispatch still uses hard-coded call handling.",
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
        current_support: "Criterion workloads compile, a smoke test covers shared workloads, one accepted local baseline is archived, xtask performance-summary converts Criterion estimates into candidate TSVs, xtask performance-threshold-check compares summaries against the latest archive with a 20% mean-regression policy, and CI now exercises the checker against the archived baseline.",
        completion_signal: "Automated threshold enforcement protects parse, check, compile, eval, allocation, and protobuf-heavy workloads",
        next_measurement: "Run Criterion in CI to generate fresh candidate summaries and broaden allocation-sensitive and protobuf-heavy workloads.",
    },
    FullConformanceMilestoneRow {
        axis: "runtime_resource_controls",
        status: SupportStatus::Partial,
        current_support: "Program evaluation accepts EvalOptions with deterministic total expression-step and comprehension-iteration limits shared across nested source-level and canonical comprehension loops; default evaluation remains unbounded.",
        completion_signal: "Evaluation exposes cost, cancellation, and bounded-comprehension controls compatible with CEL safety expectations",
        next_measurement: "Add cost accounting, cancellation/deadline hooks, and service-level wiring for runtime limits.",
    },
    FullConformanceMilestoneRow {
        axis: "partial_eval_residual_tracing",
        status: SupportStatus::Partial,
        current_support: "UnknownSet propagation and logical unknown/error precedence are covered for bound unknown identifiers, and Activation now supports attribute-pattern unknown matching for root identifiers, qualified dotted roots, selects, has() presence paths, constant and dynamic index qualifiers with CEL int/uint equality, wildcard qualifiers, merged unknown IDs, sibling non-overlap, and comprehension-local shadowing.",
        completion_signal: "Partial activation, attribute-pattern unknowns, residual/prune support, and evaluation tracing are available over stable expression IDs",
        next_measurement: "Add residual/prune behavior, evaluation tracing, function-result unknowns, descriptor-backed attribute paths, and service-level stable-ID coverage.",
    },
];

/// Returns the tracked roadmap milestones that define broad full-conformance work.
pub fn full_conformance_milestone_rows() -> &'static [FullConformanceMilestoneRow] {
    FULL_CONFORMANCE_MILESTONE_ROWS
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
            declarations.remaining.contains("Unsupported Decl forms"),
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
                .contains("runtime descriptor provider"),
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
            overloads.current_support.contains("instance-function"),
            "declared overload row should describe receiver-style declaration coverage"
        );
        assert!(
            overloads
                .remaining
                .contains("checker-owned overload resolution"),
            "declared overload row should keep checker-owned overload gap visible"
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

        assert_eq!(supported, 1);
        assert_eq!(partial, 8);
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
        assert_eq!(resource_controls.status, SupportStatus::Partial);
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
}
