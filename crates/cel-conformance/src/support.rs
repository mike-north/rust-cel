/// Support level for one conformance proto surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SupportStatus {
    /// The field is accepted and applied for the native conformance runner.
    Supported,
    /// The field is accepted only for a documented subset.
    Partial,
    /// The field is non-semantic metadata for runner behavior.
    MetadataOnly,
}

impl SupportStatus {
    /// Stable lowercase label used by project-room TSV artifacts.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Supported => "supported",
            Self::Partial => "partial",
            Self::MetadataOnly => "metadata_only",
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
        status: SupportStatus::Partial,
        current_support: "Simple protobuf type-name abbreviations are preserved and installed as type imports.",
        remaining: "Import conflicts and malformed names fail closed; broader type-provider import behavior waits for descriptor-backed providers.",
    },
    SupportRow {
        proto: "cel.expr.conformance.Environment",
        field: "stdlib",
        status: SupportStatus::Partial,
        current_support: "Default stdlib metadata, disabled stdlib, macro disabling, macro subsets, and function subsets for covered overload IDs are enforced.",
        remaining: "Full overload-aware dispatch filtering and unsupported declaration forms are not complete.",
    },
    SupportRow {
        proto: "cel.expr.conformance.Environment",
        field: "extensions",
        status: SupportStatus::Partial,
        current_support: "Promoted native extension libraries are accepted as metadata: bindings, block, comprehensions, encoders, math, network, optional, protos, and strings.",
        remaining: "Version-specific extension semantics and unpromoted extension libraries fail closed.",
    },
    SupportRow {
        proto: "cel.expr.conformance.Environment",
        field: "context_variable",
        status: SupportStatus::Partial,
        current_support: "Conformance TestAllTypes context variables and descriptor-derived message fields are lowered into checker variables.",
        remaining: "General context message activation and runtime descriptor-backed context providers are not complete.",
    },
    SupportRow {
        proto: "cel.expr.conformance.Environment",
        field: "declarations",
        status: SupportStatus::Partial,
        current_support: "Supported ident and function declarations are installed in the native Env and service requests.",
        remaining: "Unsupported Decl forms, complete overload resolution, and full checker-owned declaration metadata remain.",
    },
    SupportRow {
        proto: "cel.expr.conformance.Environment",
        field: "validators",
        status: SupportStatus::Partial,
        current_support: "Timestamp, duration, matches, homogeneous-literal, and comprehension-nesting validators are enforced as AST preflight checks.",
        remaining: "Validator-specific typed analysis beyond the current static literal and macro-depth checks remains.",
    },
    SupportRow {
        proto: "cel.expr.conformance.Environment",
        field: "features",
        status: SupportStatus::Partial,
        current_support: "Enabled macro-call-tracking and cross-type numeric comparison feature metadata is accepted.",
        remaining: "Other feature flags and disabled-feature semantics fail closed.",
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
        current_support: "FileDescriptorSet message fields are extracted for checker field typing, map-entry fields, nested messages, and declared message variables.",
        remaining: "Full runtime descriptor provider, descriptor-backed object conversion, enum resolution, and transport-level provider configuration remain.",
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
}
