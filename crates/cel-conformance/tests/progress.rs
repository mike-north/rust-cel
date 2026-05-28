use cel_conformance::{conformance_progress, format_conformance_progress, workspace_root};

#[test]
fn ci_runs_performance_threshold_check() {
    let workflow = std::fs::read_to_string(workspace_root().join(".github/workflows/ci.yml"))
        .expect("CI workflow can be read");

    assert!(
        workflow.contains("cargo run -p xtask -- performance-threshold-check"),
        "CI should exercise the archived performance threshold policy"
    );
}

#[test]
fn progress_report_quantifies_loaded_corpus_and_gap_matrices() {
    let progress = conformance_progress(&workspace_root()).expect("progress report builds");

    assert_eq!(progress.loaded_manifest.pass, 2633);
    assert_eq!(progress.loaded_manifest.total, 2633);
    assert_eq!(progress.loaded_manifest.xfail, 0);
    assert_eq!(progress.loaded_manifest.unsupported, 0);
    assert_eq!(progress.upstream_simple_cases, 2454);
    assert_eq!(progress.mined_suite_cases, 179);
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
    assert_eq!(progress.performance_baselines_archived, 1);
    assert_eq!(progress.roadmap_milestones.total, 9);
    assert_eq!(progress.roadmap_milestones.supported, 1);
    assert_eq!(progress.roadmap_milestones.partial, 8);
    assert_eq!(progress.roadmap_milestones.missing, 0);
}

#[test]
fn progress_report_format_is_stable_for_project_room_updates() {
    let progress = conformance_progress(&workspace_root()).expect("progress report builds");
    let report = format_conformance_progress(&progress);

    assert!(
        report.contains("loaded_manifest_pass\t2633\t2633\t100.0"),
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
        report.contains("performance_baselines_archived\t1"),
        "report should keep performance baseline readiness visible"
    );
    assert!(
        report.contains("\nfull_conformance_axis\tcurrent\ttotal\tpct\tstate"),
        "report should separate full-conformance axes from admitted-case counts"
    );
    assert!(
        report.contains("loaded_corpus_regression_gate\t2633\t2633\t100.0\tclosed"),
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
        report.contains("roadmap_milestones_closed\t1\t9\t11.1"),
        "report should quantify the high-level completion milestone denominator"
    );
    assert!(
        report.contains("tracked_roadmap_milestones\t1\t9\t11.1\topen"),
        "report should keep broad full-conformance work visible as an open axis"
    );
    assert!(
        report.contains("roadmap_milestones\t1\t8\t0\t0\t9"),
        "report should summarize broad milestone support levels"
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
            "runtime_resource_controls\tpartial\tEvaluation exposes cost, cancellation, and bounded-comprehension controls compatible with CEL safety expectations"
        ),
        "report should show that resource controls have moved from missing to partial while keeping the remaining safety gap visible"
    );
}
