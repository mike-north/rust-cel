use cel_conformance::runner::{run_corpus, CaseRunStatus, NativeCelExecutor};
use cel_conformance::{load_corpus, load_manifest, workspace_root};

#[test]
fn native_runner_passes_promoted_core_expression_slice() {
    let root = workspace_root();
    let corpus = load_corpus(&root).expect("corpus loads");
    let manifest = load_manifest(&root).expect("manifest loads");

    let report =
        run_corpus(&corpus, &manifest, &NativeCelExecutor::new()).expect("runner dispatches");

    assert!(
        !report.has_unexpected_results(),
        "unexpected conformance results: {:?}",
        report
            .cases
            .iter()
            .filter(|(_, status)| matches!(
                status,
                CaseRunStatus::UnexpectedPass | CaseRunStatus::UnexpectedFailure(_)
            ))
            .collect::<Vec<_>>()
    );
    assert_eq!(
        report
            .cases
            .values()
            .filter(|status| matches!(status, CaseRunStatus::Passed))
            .count(),
        812
    );

    for case_id in [
        "lists/size/list_empty",
        "lists/size/list",
        "lists/size/map_empty",
        "lists/size/map",
        "comparisons/in_list_literal/elem_not_in_empty_list",
        "comparisons/in_list_literal/elem_in_list",
        "comparisons/in_list_literal/elem_not_in_list",
        "comparisons/in_list_literal/elem_in_mixed_type_list",
        "comparisons/in_list_literal/elem_in_mixed_type_list_cross_type",
        "comparisons/in_map_literal/key_not_in_empty_map",
        "comparisons/in_map_literal/key_in_map",
        "comparisons/in_map_literal/key_not_in_map",
        "comparisons/in_map_literal/key_in_mixed_key_type_map",
        "comparisons/in_map_literal/key_in_mixed_key_type_map_cross_type",
        "comparisons/bound/bytes_gt_left_false",
        "comparisons/bound/int_lte_right_true",
        "comparisons/bound/bool_lt_right_true",
        "comparisons/bound/double_ne_left_false",
        "comparisons/bound/map_ne_right_false",
        "comparisons/bound/null_eq_left_true",
        "comparisons/bound/list_eq_right_false",
        "comparisons/bound/string_gte_right_true",
        "comparisons/bound/uint_eq_right_false",
        "comparisons/bound/null_lt_right_no_such_overload",
        "comparisons/gt_literal/gt_dyn_int_uint",
        "comparisons/gt_literal/gt_dyn_int_double",
        "comparisons/gt_literal/gt_dyn_uint_int",
        "comparisons/gt_literal/gt_dyn_uint_double",
        "comparisons/gt_literal/gt_dyn_double_int",
        "comparisons/gt_literal/gt_dyn_double_uint",
        "comparisons/gt_literal/not_gt_dyn_int_uint",
        "comparisons/gt_literal/not_gt_dyn_int_double",
        "comparisons/gt_literal/not_gt_dyn_uint_int",
        "comparisons/gt_literal/not_gt_dyn_uint_double",
        "comparisons/gt_literal/not_gt_dyn_double_int",
        "comparisons/gt_literal/not_gt_dyn_double_uint",
        "comparisons/gt_literal/not_gt_dyn_int_big_uint",
        "comparisons/gt_literal/not_gt_dyn_small_int_uint",
        "comparisons/gt_literal/not_gt_dyn_int_big_double",
        "comparisons/gt_literal/not_gt_dyn_int_small_lossy_double",
        "comparisons/gt_literal/gt_dyn_int_small_lossy_double_greater",
        "comparisons/gt_literal/gt_dyn_uint_small_int",
        "comparisons/gt_literal/gt_dyn_big_uint_int",
        "comparisons/gt_literal/gt_dyn_uint_small_double",
        "comparisons/gt_literal/not_gt_dyn_uint_big_double",
        "comparisons/gt_literal/gt_dyn_big_double_uint",
        "comparisons/gt_literal/not_gt_dyn_big_double_int",
        "comparisons/gt_literal/not_gt_dyn_small_double_int",
        "comparisons/gte_literal/gte_dyn_int_uint",
        "comparisons/gte_literal/gte_dyn_int_double",
        "comparisons/gte_literal/gte_dyn_uint_int",
        "comparisons/gte_literal/gte_dyn_uint_double",
        "comparisons/gte_literal/gte_dyn_double_int",
        "comparisons/gte_literal/gte_dyn_double_uint",
        "comparisons/gte_literal/not_gte_dyn_int_uint",
        "comparisons/gte_literal/not_gte_dyn_int_double",
        "comparisons/gte_literal/not_gte_dyn_uint_int",
        "comparisons/gte_literal/not_gte_dyn_uint_double",
        "comparisons/gte_literal/not_gte_dyn_double_int",
        "comparisons/gte_literal/not_gte_dyn_double_uint",
        "comparisons/gte_literal/not_gte_dyn_int_big_uint",
        "comparisons/gte_literal/not_gte_dyn_small_int_uint",
        "comparisons/gte_literal/gte_dyn_int_big_lossy_double",
        "comparisons/gte_literal/not_gte_dyn_int_big_double",
        "comparisons/gte_literal/gte_dyn_int_small_lossy_double_equal",
        "comparisons/gte_literal/gte_dyn_int_small_lossy_double_greater",
        "comparisons/gte_literal/gte_dyn_uint_small_int",
        "comparisons/gte_literal/gte_dyn_big_uint_int",
        "comparisons/gte_literal/gte_dyn_uint_small_double",
        "comparisons/gte_literal/not_gte_dyn_uint_big_double",
        "comparisons/gte_literal/gte_dyn_big_double_uint",
        "comparisons/gte_literal/gte_dyn_big_double_int",
        "comparisons/gte_literal/gte_dyn_small_double_int",
        "comparisons/lt_literal/lt_dyn_int_uint",
        "comparisons/lt_literal/lt_dyn_int_double",
        "comparisons/lt_literal/lt_dyn_uint_int",
        "comparisons/lt_literal/lt_dyn_uint_double",
        "comparisons/lt_literal/lt_dyn_double_int",
        "comparisons/lt_literal/lt_dyn_double_uint",
        "comparisons/lt_literal/not_lt_dyn_int_uint",
        "comparisons/lt_literal/not_lt_dyn_int_double",
        "comparisons/lt_literal/not_lt_dyn_uint_int",
        "comparisons/lt_literal/not_lt_dyn_uint_double",
        "comparisons/lt_literal/not_lt_dyn_double_int",
        "comparisons/lt_literal/not_lt_dyn_double_uint",
        "comparisons/lt_literal/lt_dyn_int_big_uint",
        "comparisons/lt_literal/lt_dyn_small_int_uint",
        "comparisons/lt_literal/not_lt_dyn_int_big_lossy_double",
        "comparisons/lt_literal/lt_dyn_int_big_lossy_double",
        "comparisons/lt_literal/not_lt_dyn_int_small_double",
        "comparisons/lt_literal/not_lt_dyn_int_small_lossy_double",
        "comparisons/lt_literal/not_lt_dyn_uint_small_int",
        "comparisons/lt_literal/not_lt_dyn_big_uint_int",
        "comparisons/lt_literal/not_lt_dyn_uint_small_double",
        "comparisons/lt_literal/lt_dyn_uint_big_double",
        "comparisons/lt_literal/not_lt_dyn_big_double_uint",
        "comparisons/lt_literal/not_lt_dyn_big_double_int",
        "comparisons/lt_literal/not_lt_dyn_small_double_int",
        "comparisons/lte_literal/lte_dyn_int_uint",
        "comparisons/lte_literal/lte_dyn_int_double",
        "comparisons/lte_literal/lte_dyn_uint_int",
        "comparisons/lte_literal/lte_dyn_uint_double",
        "comparisons/lte_literal/lte_dyn_double_int",
        "comparisons/lte_literal/lte_dyn_double_uint",
        "comparisons/lte_literal/not_lte_dyn_int_uint",
        "comparisons/lte_literal/not_lte_dyn_int_double",
        "comparisons/lte_literal/not_lte_dyn_uint_int",
        "comparisons/lte_literal/not_lte_dyn_uint_double",
        "comparisons/lte_literal/not_lte_dyn_double_int",
        "comparisons/lte_literal/not_lte_dyn_double_uint",
        "comparisons/lte_literal/lte_dyn_int_big_uint",
        "comparisons/lte_literal/lte_dyn_small_int_uint",
        "comparisons/lte_literal/lte_dyn_int_big_double",
        "comparisons/lte_literal/lte_dyn_int_small_lossy_double",
        "comparisons/lte_literal/not_lte_dyn_int_small_lossy_double_less",
        "comparisons/lte_literal/not_lte_dyn_uint_small_int",
        "comparisons/lte_literal/not_lte_dyn_big_uint_int",
        "comparisons/lte_literal/not_lte_dyn_uint_small_double",
        "comparisons/lte_literal/lte_dyn_uint_big_double",
        "comparisons/lte_literal/not_lte_dyn_big_double_uint",
        "comparisons/lte_literal/lte_dyn_big_double_int",
        "comparisons/lte_literal/lte_dyn_small_double_int",
        "conversions/identity/int",
        "conversions/identity/uint",
        "conversions/int/uint",
        "conversions/int/uint_zero",
        "conversions/int/uint_max_exact",
        "conversions/int/double_round_neg",
        "conversions/int/double_truncate",
        "conversions/int/double_truncate_neg",
        "conversions/int/double_half_pos",
        "conversions/int/double_half_neg",
        "conversions/uint/int",
        "conversions/uint/int_max",
        "conversions/uint/double",
        "conversions/uint/double_truncate",
        "conversions/uint/double_half",
    ] {
        assert_eq!(
            report.cases.get(case_id),
            Some(&CaseRunStatus::Passed),
            "{case_id} should remain promoted and passing"
        );
    }
}
