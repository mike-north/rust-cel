use cel_conformance::{
    conformance_progress, format_conformance_progress, full_conformance_slice_rows, workspace_root,
};

#[test]
fn ci_runs_performance_threshold_check() {
    let workflow = std::fs::read_to_string(workspace_root().join(".github/workflows/ci.yml"))
        .expect("CI workflow can be read");

    assert!(
        workflow.contains("cargo run -p xtask -- performance-threshold-check"),
        "CI should exercise the archived performance threshold policy"
    );
    assert!(
        workflow.contains("cargo bench -p cel --bench conformance_baselines"),
        "CI should generate fresh Criterion estimates for the conformance baseline workload"
    );
    assert!(
        workflow.contains("cargo run -p xtask -- performance-summary crates/cel/target/criterion"),
        "CI should convert fresh Criterion estimates into a candidate threshold summary"
    );
    assert!(
        workflow.contains("test -s target/performance-candidate.tsv"),
        "CI should fail if Criterion does not produce a candidate summary"
    );
}

#[test]
fn progress_report_quantifies_loaded_corpus_and_gap_matrices() {
    let progress = conformance_progress(&workspace_root()).expect("progress report builds");

    assert_eq!(progress.loaded_manifest.pass, 2801);
    assert_eq!(progress.loaded_manifest.total, 2801);
    assert_eq!(progress.loaded_manifest.xfail, 0);
    assert_eq!(progress.loaded_manifest.unsupported, 0);
    assert_eq!(progress.upstream_simple_cases, 2454);
    assert_eq!(progress.mined_suite_cases, 347);
    assert_eq!(progress.empty_corpus_files, 1);
    assert_eq!(progress.duplicate_canonical_cases, 0);

    assert_eq!(progress.env_config.total, 13);
    assert_eq!(progress.env_config.supported, 6);
    assert_eq!(progress.env_config.partial, 5);
    assert_eq!(progress.env_config.metadata_only, 2);
    assert_eq!(progress.env_config.missing, 0);
    assert_eq!(progress.checked_metadata.total, 18);
    assert_eq!(progress.checked_metadata.supported, 12);
    assert_eq!(progress.checked_metadata.partial, 6);
    assert_eq!(progress.checked_metadata.missing, 0);
    assert_eq!(progress.performance_baselines_archived, 2);
    assert_eq!(progress.roadmap_milestones.total, 9);
    assert_eq!(progress.roadmap_milestones.supported, 2);
    assert_eq!(progress.roadmap_milestones.partial, 7);
    assert_eq!(progress.roadmap_milestones.missing, 0);
    assert_eq!(progress.completion_slices.total, 32);
    assert_eq!(progress.completion_slices.supported, 14);
    assert_eq!(progress.completion_slices.partial, 16);
    assert_eq!(progress.completion_slices.missing, 2);
}

#[test]
fn progress_report_format_is_stable_for_project_room_updates() {
    let progress = conformance_progress(&workspace_root()).expect("progress report builds");
    let report = format_conformance_progress(&progress);

    assert!(
        report.contains("loaded_manifest_pass\t2801\t2801\t100.0"),
        "report should expose the loaded manifest pass ratio"
    );
    assert!(
        report.contains("env_config_closed_fields\t8\t13\t61.5"),
        "report should quantify fully handled or non-semantic Environment fields"
    );
    assert!(
        report.contains("checked_metadata_supported_categories\t12\t18\t66.7"),
        "report should quantify checked metadata categories that are fully supported"
    );
    assert!(
        report.contains("performance_baselines_archived\t2"),
        "report should keep performance baseline readiness visible"
    );
    assert!(
        report.contains("\nfull_conformance_axis\tcurrent\ttotal\tpct\tstate"),
        "report should separate full-conformance axes from admitted-case counts"
    );
    assert!(
        report.contains("loaded_corpus_regression_gate\t2801\t2801\t100.0\tclosed"),
        "loaded corpus pass rate should be a regression gate, not the only progress signal"
    );
    assert!(
        report.contains("suite_environment_schema\t8\t13\t61.5\topen"),
        "report should expose remaining suite Environment schema work"
    );
    assert!(
        report.contains("checked_ast_metadata\t12\t18\t66.7\topen"),
        "report should expose remaining CheckedExpr metadata work"
    );
    assert!(
        report.contains("performance_baseline_archive_gate\t1\t1\t100.0\tclosed"),
        "report should expose that performance evidence has an archived baseline"
    );
    assert!(
        report.contains("roadmap_milestones_closed\t2\t9\t22.2"),
        "report should quantify the high-level completion milestone denominator"
    );
    assert!(
        report.contains("completion_slices_closed\t14\t32\t43.8"),
        "report should expose a finer-grained completion-slice denominator"
    );
    assert!(
        report.contains("tracked_roadmap_milestones\t2\t9\t22.2\topen"),
        "report should keep broad full-conformance work visible as an open axis"
    );
    assert!(
        report.contains("roadmap_milestones\t2\t7\t0\t0\t9"),
        "report should summarize broad milestone support levels"
    );
    assert!(
        report.contains("completion_slices\t14\t16\t0\t2\t32"),
        "report should summarize finer-grained completion slice support levels"
    );
    assert!(
        report.contains(
            "\nfull_conformance_slice\taxis\tslice\tstatus\tcompletion_signal\tnext_measurement"
        ),
        "report should include the actionable submilestone rows"
    );
    assert!(
        report.contains(
            "descriptor_backed_protobuf_provider\tgeneral_runtime_descriptor_provider\tpartial\tDescriptor-backed activation and value access work for arbitrary protobuf messages"
        ),
        "report should expose general runtime descriptor-provider progress as a partial completion slice"
    );
    assert!(
        report.contains(
            "descriptor_backed_protobuf_provider\tarbitrary_enum_type_value_provider\tpartial\tEnum type names and numeric/string constants are resolved through the general descriptor provider"
        ),
        "report should expose arbitrary enum provider progress as a partial completion slice"
    );
    assert!(
        report.contains(
            "typed_overload_dispatch\thost_function_overload_dispatch\tpartial\tHost functions are resolved and dispatched through the same checker-owned overload registry as CEL builtins"
        ),
        "report should expose host-function overload dispatch as a partial completion slice"
    );
    assert!(
        report.contains(
            "partial_eval_residual_tracing\tresidual_prune_and_trace_outputs\tmissing\tPartial evaluation can return residual/pruned expressions and evaluation traces over stable expression IDs"
        ),
        "report should expose residual and tracing work as a missing completion slice"
    );
    assert!(
        report.contains(
            "partial_eval_residual_tracing\tfunction_result_unknowns_and_stable_ids\tpartial\tFunction-result unknowns and descriptor-backed attribute paths propagate over stable expression IDs"
        ),
        "report should expose function-result unknowns as a partial completion slice"
    );
    assert!(
        report.contains(
            "descriptor_backed_protobuf_provider\tpartial\tGeneral descriptor/type provider supports protobuf messages, enums, field presence, wrappers, Any, Struct/ListValue, extensions, and host objects"
        ),
        "report should list descriptor-provider completion criteria as an open gap"
    );
    assert!(
        report.contains(
            "upstream_driver_conformance_service\tpartial\tA cross-process ConformanceService target can be exercised by upstream-style drivers"
        ),
        "report should list upstream-driver compatibility as an open gap"
    );
    assert!(
        report.contains(
            "runtime_resource_controls\tcost_cancellation_deadline_limits\tsupported\tEvaluation exposes cost accounting, cancellation, and deadline hooks through public API and service paths"
        ),
        "report should now show cancellation/deadline runtime controls as a supported completion slice"
    );
    assert!(
        report.contains(
            "performance_regression_gate\tpartial\tAutomated threshold enforcement protects parse, check, compile, eval, allocation, and protobuf-heavy workloads\tAdd host-matched CI threshold enforcement and broaden the benchmark workload set with allocation-sensitive and protobuf-heavy cases"
        ),
        "report should keep the remaining performance workload-breadth gap visible after CI candidate generation closes"
    );
}

#[test]
fn project_room_slice_matrix_matches_progress_model() {
    let root = workspace_root();
    let matrix = std::fs::read_to_string(
        root.join("project-room/02_inventory/full_conformance_slice_matrix.tsv"),
    )
    .expect("project-room completion-slice matrix can be read");
    let lines = matrix.lines().collect::<Vec<_>>();
    assert_eq!(
        lines.first(),
        Some(&"axis\tslice\tstatus\tcompletion_signal\tnext_measurement"),
        "project-room slice matrix should keep the generated schema"
    );
    assert_eq!(
        lines.len() - 1,
        full_conformance_slice_rows().len(),
        "project-room slice matrix should track every completion slice"
    );

    for row in full_conformance_slice_rows() {
        let expected = format!(
            "{}\t{}\t{}\t{}\t{}",
            row.axis,
            row.slice,
            row.status.as_str(),
            row.completion_signal,
            row.next_measurement
        );
        assert!(
            lines.contains(&expected.as_str()),
            "project-room slice matrix missing row: {expected}"
        );
    }
}
