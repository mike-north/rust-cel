use cel_conformance::{audit_workspace, load_corpus, load_manifest, workspace_root};

#[test]
fn manifest_loads_all_upstream_cases() {
    let root = workspace_root();
    let corpus = load_corpus(&root).expect("corpus loads");
    let manifest = load_manifest(&root).expect("manifest loads");

    assert!(
        corpus.test_files.len() >= 30,
        "expected the complete cel-spec simple corpus"
    );
    assert!(
        corpus.case_ids().count() > 700,
        "expected hundreds of upstream conformance cases"
    );

    let audit = audit_workspace(&root).expect("audit runs");
    assert!(
        audit.missing_manifest_entries.is_empty(),
        "manifest is missing entries: {:?}",
        audit.missing_manifest_entries
    );
    assert!(
        audit.stale_manifest_entries.is_empty(),
        "manifest contains stale entries: {:?}",
        audit.stale_manifest_entries
    );
    assert_eq!(corpus.case_ids().count(), manifest.entries.len());
}

#[test]
fn suite_format_cases_are_manifest_audited() {
    let root = workspace_root();
    let corpus = load_corpus(&root).expect("corpus loads");
    let case_ids = corpus.case_ids().collect::<Vec<_>>();

    assert!(
        case_ids
            .iter()
            .any(|id| id == "mined_reference/optionals/of_non_zero_int_zero_has_value"),
        "mined suite-format cases should be part of the loaded conformance corpus"
    );
    assert!(
        case_ids
            .iter()
            .any(|id| id == "mined_reference/optionals/of_non_zero_int_nonzero_has_value"),
        "mined suite-format cases should be part of the loaded conformance corpus"
    );
    assert!(
        case_ids
            .iter()
            .any(|id| id == "mined_reference/optionals/list_unwrap_opt_mixed_present"),
        "mined suite-format cases should include optional library v2 list helpers"
    );
    assert!(
        case_ids
            .iter()
            .any(|id| id == "mined_reference/optionals/expression_input_uses_literal_binding"),
        "mined suite-format cases should include expression-valued input coverage"
    );
    assert!(
        case_ids
            .iter()
            .any(|id| id == "mined_reference/optionals/env_extension_optional_list_first"),
        "mined suite-format cases should include supported optional extension environment metadata"
    );
    assert!(
        case_ids
            .iter()
            .any(|id| id == "mined_reference/optionals/env_extension_optional_v1_opt_flat_map"),
        "mined suite-format cases should include versioned optional extension environment metadata"
    );
    assert!(
        case_ids
            .iter()
            .any(|id| id == "mined_reference/optionals/env_extension_optional_v1_rejects_first"),
        "mined suite-format cases should reject optional helpers outside the requested extension version"
    );
    assert!(
        case_ids
            .iter()
            .any(|id| id == "mined_reference/optionals/env_extension_strings_quote"),
        "mined suite-format cases should include supported strings extension environment metadata"
    );
    for case_id in [
        "mined_reference/optionals/env_extension_strings_v0_char_at",
        "mined_reference/optionals/env_extension_strings_v0_index_of",
        "mined_reference/optionals/env_extension_strings_v0_last_index_of",
        "mined_reference/optionals/env_extension_strings_v0_lower_ascii",
        "mined_reference/optionals/env_extension_strings_v0_replace",
        "mined_reference/optionals/env_extension_strings_v0_split",
        "mined_reference/optionals/env_extension_strings_v0_substring",
        "mined_reference/optionals/env_extension_strings_v0_trim",
        "mined_reference/optionals/env_extension_strings_v0_upper_ascii",
        "mined_reference/optionals/env_extension_strings_v1_quote",
        "mined_reference/optionals/env_extension_strings_v0_rejects_quote",
        "mined_reference/optionals/env_extension_strings_v1_format",
        "mined_reference/optionals/env_extension_strings_v0_rejects_format",
        "mined_reference/optionals/env_extension_strings_v2_join",
        "mined_reference/optionals/env_extension_strings_v1_rejects_join",
        "mined_reference/optionals/env_extension_strings_v3_reverse",
        "mined_reference/optionals/env_extension_strings_v1_rejects_reverse",
        "mined_reference/optionals/env_extension_lists_v0_slice",
        "mined_reference/optionals/env_extension_lists_v1_flatten",
        "mined_reference/optionals/env_extension_lists_v0_rejects_flatten",
        "mined_reference/optionals/env_extension_lists_v2_reverse",
        "mined_reference/optionals/env_extension_lists_v1_rejects_reverse",
        "mined_reference/optionals/env_extension_lists_v2_range",
        "mined_reference/optionals/env_extension_lists_v1_rejects_range",
        "mined_reference/optionals/env_extension_lists_v2_distinct",
        "mined_reference/optionals/env_extension_lists_v1_rejects_distinct",
        "mined_reference/optionals/env_extension_lists_v2_sort",
        "mined_reference/optionals/env_extension_lists_v1_rejects_sort",
        "mined_reference/optionals/env_extension_lists_v2_sort_by",
        "mined_reference/optionals/env_extension_lists_v1_rejects_sort_by",
        "mined_reference/optionals/env_extension_encoders_base64_round_trip",
        "mined_reference/optionals/env_extension_full_name_bindings_bind_add",
        "mined_reference/optionals/env_extension_full_name_encoders_base64_round_trip",
        "mined_reference/optionals/env_extension_math_greatest",
        "mined_reference/optionals/env_extension_math_v0_greatest",
        "mined_reference/optionals/env_extension_math_v1_bit_and",
        "mined_reference/optionals/env_extension_full_name_math_v1_ceil",
        "mined_reference/optionals/env_extension_full_name_math_v0_rejects_ceil",
        "mined_reference/optionals/env_extension_math_v0_rejects_bit_and",
        "mined_reference/optionals/env_extension_math_v1_ceil",
        "mined_reference/optionals/env_extension_math_v0_rejects_ceil",
        "mined_reference/optionals/env_extension_math_v1_abs",
        "mined_reference/optionals/env_extension_math_v0_rejects_abs",
        "mined_reference/optionals/env_extension_math_v1_is_finite",
        "mined_reference/optionals/env_extension_math_v0_rejects_is_finite",
        "mined_reference/optionals/env_extension_math_v1_bit_or",
        "mined_reference/optionals/env_extension_math_v0_rejects_bit_or",
        "mined_reference/optionals/env_extension_math_v1_floor",
        "mined_reference/optionals/env_extension_math_v0_rejects_floor",
        "mined_reference/optionals/env_extension_math_v1_round",
        "mined_reference/optionals/env_extension_math_v0_rejects_round",
        "mined_reference/optionals/env_extension_math_v1_trunc",
        "mined_reference/optionals/env_extension_math_v0_rejects_trunc",
        "mined_reference/optionals/env_extension_math_v1_is_inf",
        "mined_reference/optionals/env_extension_math_v0_rejects_is_inf",
        "mined_reference/optionals/env_extension_math_v1_is_nan",
        "mined_reference/optionals/env_extension_math_v0_rejects_is_nan",
        "mined_reference/optionals/env_extension_math_v1_sign",
        "mined_reference/optionals/env_extension_math_v0_rejects_sign",
        "mined_reference/optionals/env_extension_math_v1_bit_xor",
        "mined_reference/optionals/env_extension_math_v0_rejects_bit_xor",
        "mined_reference/optionals/env_extension_math_v1_bit_not",
        "mined_reference/optionals/env_extension_math_v0_rejects_bit_not",
        "mined_reference/optionals/env_extension_math_v1_bit_shift_left",
        "mined_reference/optionals/env_extension_math_v0_rejects_bit_shift_left",
        "mined_reference/optionals/env_extension_math_v1_bit_shift_right",
        "mined_reference/optionals/env_extension_math_v0_rejects_bit_shift_right",
        "mined_reference/optionals/env_extension_math_v2_sqrt",
        "mined_reference/optionals/env_extension_math_v1_rejects_sqrt",
        "mined_reference/optionals/env_extension_network_ip_family",
        "mined_reference/optionals/env_extension_bindings_bind_add",
        "mined_reference/optionals/env_extension_block_index",
        "mined_reference/optionals/env_extension_comprehensions_transform_list",
        "mined_reference/optionals/env_extension_comprehensions_transform_map_entry_list",
        "mined_reference/optionals/env_extension_comprehensions_transform_map_entry_filter",
        "mined_reference/optionals/env_extension_comprehensions_transform_map_entry_duplicate_rejects",
        "mined_reference/optionals/env_extension_protos_has_ext",
        "mined_reference/optionals/env_extension_protos_get_ext",
        "mined_reference/optionals/env_extension_two_var_comprehensions_alias_transform_map_entry",
        "mined_reference/optionals/env_extension_full_name_comprev2_transform_map_entry",
        "mined_reference/optionals/env_extension_full_name_protos_has_ext",
        "mined_reference/optionals/env_extension_sets_contains",
        "mined_reference/optionals/env_extension_sets_v0_equivalent",
        "mined_reference/optionals/env_extension_full_name_sets_intersects",
        "mined_reference/optionals/env_extension_regex_extract_value",
        "mined_reference/optionals/env_extension_regex_extract_none",
        "mined_reference/optionals/env_extension_regex_v0_extract_all",
        "mined_reference/optionals/env_extension_full_name_regex_replace_count",
        "mined_reference/optionals/regex_extract_full_match_without_capture",
        "mined_reference/optionals/regex_extract_empty_optional_capture_is_none",
        "mined_reference/optionals/regex_extract_multiple_capture_groups_error",
        "mined_reference/optionals/regex_extract_invalid_pattern_error",
        "mined_reference/optionals/regex_extract_all_no_match_empty_list",
        "mined_reference/optionals/regex_extract_all_single_capture_values",
        "mined_reference/optionals/regex_extract_all_named_capture_values",
        "mined_reference/optionals/regex_extract_all_skips_empty_capture_values",
        "mined_reference/optionals/regex_extract_all_zero_width_edges_skip_empty_values",
        "mined_reference/optionals/regex_extract_all_multiple_capture_groups_error",
        "mined_reference/optionals/regex_replace_start_anchor",
        "mined_reference/optionals/regex_replace_word_boundaries",
        "mined_reference/optionals/regex_replace_capture_reordering",
        "mined_reference/optionals/regex_replace_full_match_capture",
        "mined_reference/optionals/regex_replace_empty_optional_capture",
        "mined_reference/optionals/regex_replace_named_capture_numeric_reference",
        "mined_reference/optionals/regex_replace_count_zero",
        "mined_reference/optionals/regex_replace_count_one",
        "mined_reference/optionals/regex_replace_count_above_matches",
        "mined_reference/optionals/regex_replace_count_negative_replaces_all",
        "mined_reference/optionals/regex_replace_counted_capture_reordering",
        "mined_reference/optionals/regex_replace_invalid_replacement_non_digit_error",
        "mined_reference/optionals/regex_replace_invalid_replacement_group_error",
    ] {
        assert!(
            case_ids.iter().any(|id| id == case_id),
            "mined suite-format cases should cover promoted env.extensions metadata with {case_id}"
        );
    }
    assert!(
        case_ids
            .iter()
            .any(|id| id == "mined_reference/suite_semantics/env_import_abbreviates_message_type"),
        "mined suite-format cases should include environment import metadata"
    );
    assert!(
        case_ids
            .iter()
            .any(|id| id == "mined_reference/suite_semantics/env_default_stdlib_metadata"),
        "mined suite-format cases should include default stdlib environment metadata"
    );
    assert!(
        case_ids
            .iter()
            .any(|id| id == "mined_reference/suite_semantics/env_stdlib_disabled_declared_ident"),
        "mined suite-format cases should include no-stdlib environment metadata"
    );
    assert!(
        case_ids.iter().any(|id| {
            id == "mined_reference/suite_semantics/env_disable_standard_declarations_declared_ident"
        }),
        "mined suite-format cases should include deprecated no-stdlib environment metadata"
    );
    assert!(
        case_ids
            .iter()
            .any(|id| id == "mined_reference/suite_semantics/expression_input_dependency_chain"),
        "mined suite-format cases should include expression-valued input dependency chains"
    );
    assert!(
        case_ids
            .iter()
            .any(|id| id == "mined_reference/suite_semantics/env_feature_macro_call_tracking"),
        "mined suite-format cases should include enabled macro-call-tracking feature metadata"
    );
    assert!(
        case_ids.iter().any(|id| {
            id == "mined_reference/suite_semantics/env_feature_macro_call_tracking_disabled"
        }),
        "mined suite-format cases should include disabled macro-call-tracking feature metadata"
    );
    assert!(
        case_ids.iter().any(|id| {
            id == "mined_reference/suite_semantics/env_enable_macro_call_tracking_legacy"
        }),
        "mined suite-format cases should include deprecated macro-call-tracking metadata"
    );
    assert!(
        case_ids.iter().any(|id| {
            id == "mined_reference/suite_semantics/env_feature_cross_type_numeric_comparisons"
        }),
        "mined suite-format cases should include cross-type numeric comparison feature metadata"
    );
    assert!(
        case_ids.iter().any(|id| {
            id == "mined_reference/suite_semantics/env_feature_cross_type_numeric_comparisons_disabled_dynamic"
        }),
        "mined suite-format cases should include disabled cross-type numeric comparison feature metadata for dynamic operands"
    );
    assert!(
        case_ids.iter().any(|id| {
            id == "mined_reference/suite_semantics/env_feature_cross_type_numeric_comparisons_disabled_static_error"
        }),
        "mined suite-format cases should include disabled cross-type numeric comparison feature metadata for static checker errors"
    );
    for case_id in [
        "mined_reference/suite_semantics/env_feature_json_field_names",
        "mined_reference/suite_semantics/env_feature_backtick_escape_syntax",
    ] {
        assert!(
            case_ids.iter().any(|id| id == case_id),
            "mined suite-format cases should include known feature metadata case {case_id}"
        );
    }
    for case_id in [
        "mined_reference/suite_semantics/env_validator_timestamp_literal",
        "mined_reference/suite_semantics/env_validator_duration_literal",
        "mined_reference/suite_semantics/env_validator_matches_literal",
        "mined_reference/suite_semantics/env_validator_homogeneous_literals",
        "mined_reference/suite_semantics/env_validator_comprehension_nesting_limit",
        "mined_reference/suite_semantics/env_validator_unknown_rejects",
    ] {
        assert!(
            case_ids.iter().any(|id| id == case_id),
            "mined suite-format cases should include validator metadata case {case_id}"
        );
    }
    assert!(
        case_ids.iter().any(|id| {
            id == "mined_reference/suite_semantics/env_stdlib_disable_macros_keeps_operators"
        }),
        "mined suite-format cases should include stdlib.disable_macros metadata"
    );
    assert!(
        case_ids
            .iter()
            .any(|id| id == "mined_reference/suite_semantics/env_stdlib_include_macro_exists"),
        "mined suite-format cases should include stdlib.include_macros metadata"
    );
    assert!(
        case_ids.iter().any(|id| {
            id == "mined_reference/suite_semantics/env_stdlib_exclude_macro_keeps_operators"
        }),
        "mined suite-format cases should include stdlib.exclude_macros metadata"
    );
    assert!(
        case_ids.iter().any(|id| {
            id == "mined_reference/suite_semantics/env_stdlib_exclude_function_keeps_operators"
        }),
        "mined suite-format cases should include stdlib.exclude_functions metadata"
    );
    assert!(
        case_ids
            .iter()
            .any(|id| id == "mined_reference/suite_semantics/env_stdlib_include_function_size"),
        "mined suite-format cases should include stdlib.include_functions metadata"
    );
    assert!(
        case_ids.iter().any(|id| {
            id == "mined_reference/suite_semantics/env_stdlib_include_operator_equals"
        }),
        "mined suite-format cases should include operator stdlib.include_functions metadata"
    );
    assert!(
        case_ids.iter().any(|id| {
            id == "mined_reference/suite_semantics/env_stdlib_include_overload_add_int"
        }),
        "mined suite-format cases should include overload-specific stdlib.include_functions metadata"
    );
    assert!(
        case_ids.iter().any(|id| {
            id == "mined_reference/suite_semantics/env_stdlib_exclude_overload_add_string_keeps_int_add"
        }),
        "mined suite-format cases should include overload-specific stdlib.exclude_functions metadata"
    );
    for case_id in [
        "mined_reference/suite_semantics/env_stdlib_include_macro_all",
        "mined_reference/suite_semantics/env_stdlib_exclude_macro_exists_allows_all",
        "mined_reference/suite_semantics/env_stdlib_include_function_string",
        "mined_reference/suite_semantics/env_stdlib_exclude_function_string_allows_size",
        "mined_reference/suite_semantics/env_stdlib_include_overload_add_string",
        "mined_reference/suite_semantics/env_stdlib_exclude_overload_add_int_allows_string_add",
        "mined_reference/suite_semantics/env_stdlib_include_overload_size_bytes",
        "mined_reference/suite_semantics/env_stdlib_include_overload_receiver_string_size",
        "mined_reference/suite_semantics/env_stdlib_include_overload_rejects_size_string",
        "mined_reference/suite_semantics/env_stdlib_include_overload_rejects_receiver_string_size",
        "mined_reference/suite_semantics/env_stdlib_rejects_conflicting_macro_subset",
        "mined_reference/suite_semantics/env_stdlib_rejects_conflicting_function_subset",
        "mined_reference/suite_semantics/env_stdlib_include_function_rejects_non_function_decl",
        "mined_reference/suite_semantics/env_stdlib_exclude_function_rejects_non_function_decl",
        "mined_reference/suite_semantics/env_stdlib_include_function_rejects_empty_overload_id",
        "mined_reference/suite_semantics/env_stdlib_exclude_function_rejects_empty_overload_id",
    ] {
        assert!(
            case_ids.iter().any(|id| id == case_id),
            "mined suite-format cases should broaden stdlib subset coverage with {case_id}"
        );
    }
    assert!(
        case_ids
            .iter()
            .any(|id| id == "mined_reference/suite_semantics/result_expr_uses_literal_binding"),
        "mined suite-format cases should include result expression coverage"
    );
    assert!(
        case_ids
            .iter()
            .any(|id| id == "mined_reference/suite_semantics/context_expr_exposes_message_fields"),
        "mined suite-format cases should include context expression coverage"
    );
    assert!(
        case_ids.iter().any(
            |id| id == "mined_reference/suite_semantics/context_message_exposes_message_fields"
        ),
        "mined suite-format cases should include context message coverage"
    );
    assert!(
        case_ids
            .iter()
            .any(|id| id
                == "mined_reference/suite_semantics/context_variable_declares_message_fields"),
        "mined suite-format cases should include context variable coverage"
    );
    assert!(
        case_ids.iter().any(|id| id
            == "mined_reference/suite_semantics/context_variable_uses_message_type_extension"),
        "mined suite-format cases should include descriptor-backed context variable coverage"
    );
    assert!(
        case_ids.iter().any(|id| id
            == "mined_reference/suite_semantics/context_variable_message_type_extension_map_field"),
        "mined suite-format cases should include descriptor-backed map-entry context variable coverage"
    );
    assert!(
        case_ids.iter().any(|id| id
            == "mined_reference/suite_semantics/context_variable_message_type_extension_nested_field"),
        "mined suite-format cases should include descriptor-backed nested-field context variable coverage"
    );
    assert!(
        case_ids.iter().any(|id| {
            id
            == "mined_reference/suite_semantics/message_type_extension_declares_message_field_types"
        }),
        "mined suite-format cases should include descriptor-backed declared message field coverage"
    );
    for case_id in [
        "mined_reference/suite_semantics/context_message_uses_message_type_extension_values",
        "mined_reference/suite_semantics/message_type_extension_decodes_declared_message_input",
        "mined_reference/suite_semantics/context_message_decodes_binary_message_type_extension",
        "mined_reference/suite_semantics/message_type_extension_decodes_binary_declared_input",
        "mined_reference/suite_semantics/message_type_extension_has_proto3_default_scalars",
        "mined_reference/suite_semantics/message_type_extension_has_empty_repeated_field",
        "mined_reference/suite_semantics/message_type_extension_selects_unset_proto2_explicit_defaults",
        "mined_reference/suite_semantics/message_type_extension_selects_unset_proto2_enum_default",
        "mined_reference/suite_semantics/message_type_extension_decodes_well_known_time_fields",
        "mined_reference/suite_semantics/message_type_extension_decodes_well_known_json_fields",
        "mined_reference/suite_semantics/message_type_extension_decodes_wrapper_fields",
        "mined_reference/suite_semantics/message_type_extension_decodes_any_fields",
        "mined_reference/suite_semantics/message_type_extension_decodes_field_mask_and_empty_fields",
        "mined_reference/suite_semantics/context_message_decodes_packed_repeated_fields",
        "mined_reference/suite_semantics/message_type_extension_decodes_packed_repeated_input",
        "mined_reference/suite_semantics/context_message_decodes_fixed_width_packed_repeated_fields",
        "mined_reference/suite_semantics/message_type_extension_decodes_fixed_width_packed_repeated_input",
        "mined_reference/suite_semantics/context_message_resolves_message_type_extension_enum_constants",
        "mined_reference/suite_semantics/message_type_extension_resolves_enum_constant_input",
        "mined_reference/suite_semantics/context_message_decodes_textproto_enum_label",
        "mined_reference/suite_semantics/message_type_extension_decodes_textproto_enum_label_input",
        "mined_reference/suite_semantics/context_message_decodes_textproto_repeated_scalar_fields",
        "mined_reference/suite_semantics/message_type_extension_decodes_textproto_repeated_scalar_input",
        "mined_reference/suite_semantics/context_message_decodes_textproto_map_enum_labels",
        "mined_reference/suite_semantics/message_type_extension_decodes_textproto_map_enum_label_input",
        "mined_reference/suite_semantics/context_message_decodes_binary_map_fixed_width_values",
        "mined_reference/suite_semantics/message_type_extension_decodes_binary_map_fixed_width_input",
        "mined_reference/suite_semantics/context_message_decodes_binary_map_zigzag_values",
        "mined_reference/suite_semantics/message_type_extension_decodes_binary_map_zigzag_input",
        "mined_reference/suite_semantics/context_message_decodes_binary_map_signed_fixed_values",
        "mined_reference/suite_semantics/message_type_extension_decodes_binary_map_signed_fixed_input",
        "mined_reference/suite_semantics/context_message_decodes_binary_map_bytes_values",
        "mined_reference/suite_semantics/message_type_extension_decodes_binary_map_bytes_input",
        "mined_reference/suite_semantics/context_message_decodes_binary_map_double_values",
        "mined_reference/suite_semantics/message_type_extension_decodes_binary_map_double_input",
        "mined_reference/suite_semantics/context_message_decodes_binary_map_float_values",
        "mined_reference/suite_semantics/message_type_extension_decodes_binary_map_float_input",
        "mined_reference/suite_semantics/context_message_decodes_binary_map_int_values",
        "mined_reference/suite_semantics/message_type_extension_decodes_binary_map_int_input",
        "mined_reference/suite_semantics/context_message_decodes_binary_map_uint_values",
        "mined_reference/suite_semantics/message_type_extension_decodes_binary_map_uint_input",
    ] {
        assert!(
            case_ids.iter().any(|id| id == case_id),
            "mined suite-format cases should cover descriptor-backed runtime message values with {case_id}"
        );
    }
    assert!(
        case_ids.iter().any(|id| {
            id == "mined_reference/suite_semantics/message_literal_rejects_duplicate_field_names"
        }),
        "mined suite-format cases should include aggregate literal duplicate-field rejection"
    );

    let audit = audit_workspace(&root).expect("audit runs");
    assert!(
        audit.duplicate_canonical_cases.is_empty(),
        "mined conformance cases must not duplicate existing canonical cases: {:?}",
        audit.duplicate_canonical_cases
    );
    assert!(
        !audit.has_errors(),
        "suite-format corpus cases should be manifest-audited without errors"
    );
}

#[test]
fn corpus_tracks_zero_case_upstream_files() {
    let root = workspace_root();
    let corpus = load_corpus(&root).expect("corpus loads");
    let unknowns = corpus
        .test_files
        .iter()
        .find(|file| file.name == "unknowns")
        .expect("unknowns.textproto remains part of the upstream simple corpus");

    assert_eq!(
        unknowns.source.to_string_lossy(),
        "third_party/cel-spec/tests/simple/testdata/unknowns.textproto"
    );
    assert!(
        unknowns.sections.is_empty(),
        "the current cel-spec unknowns file is intentionally a zero-case file"
    );

    let audit = audit_workspace(&root).expect("audit runs");
    assert_eq!(
        audit.empty_corpus_files,
        vec!["third_party/cel-spec/tests/simple/testdata/unknowns.textproto"]
    );
    assert!(
        !audit.has_errors(),
        "zero-case upstream files should be reported without failing the manifest audit"
    );
}

#[test]
fn manifest_entries_are_reasoned_and_sourced() {
    let root = workspace_root();
    let manifest = load_manifest(&root).expect("manifest loads");

    for entry in &manifest.entries {
        assert!(!entry.id.trim().is_empty(), "entry id is required");
        assert!(
            !entry.source.trim().is_empty(),
            "{} must point at its upstream source file",
            entry.id
        );
        assert!(
            !entry.reason.trim().is_empty(),
            "{} must explain its current status",
            entry.id
        );
        assert!(
            !entry.features.is_empty(),
            "{} must declare at least one feature gate",
            entry.id
        );
    }
}
