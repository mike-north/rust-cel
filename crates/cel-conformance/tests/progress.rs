use cel_conformance::{conformance_progress, format_conformance_progress, workspace_root};

#[test]
fn progress_report_quantifies_loaded_corpus_and_gap_matrices() {
    let progress = conformance_progress(&workspace_root()).expect("progress report builds");

    assert_eq!(progress.loaded_manifest.pass, 2564);
    assert_eq!(progress.loaded_manifest.total, 2564);
    assert_eq!(progress.loaded_manifest.xfail, 0);
    assert_eq!(progress.loaded_manifest.unsupported, 0);
    assert_eq!(progress.upstream_simple_cases, 2454);
    assert_eq!(progress.mined_suite_cases, 110);
    assert_eq!(progress.empty_corpus_files, 1);
    assert_eq!(progress.duplicate_canonical_cases, 0);

    assert_eq!(progress.env_config.total, 13);
    assert_eq!(progress.env_config.supported, 6);
    assert_eq!(progress.env_config.partial, 5);
    assert_eq!(progress.env_config.metadata_only, 2);
    assert_eq!(progress.env_config.missing, 0);
    assert_eq!(progress.checked_metadata.total, 18);
    assert_eq!(progress.checked_metadata.supported, 11);
    assert_eq!(progress.checked_metadata.partial, 7);
    assert_eq!(progress.checked_metadata.missing, 0);
    assert_eq!(progress.performance_baselines_archived, 1);
}

#[test]
fn progress_report_format_is_stable_for_project_room_updates() {
    let progress = conformance_progress(&workspace_root()).expect("progress report builds");
    let report = format_conformance_progress(&progress);

    assert!(
        report.contains("loaded_manifest_pass\t2564\t2564\t100.0"),
        "report should expose the loaded manifest pass ratio"
    );
    assert!(
        report.contains("env_config_closed_fields\t8\t13\t61.5"),
        "report should quantify fully handled or non-semantic Environment fields"
    );
    assert!(
        report.contains("checked_metadata_supported_categories\t11\t18\t61.1"),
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
        report.contains("loaded_corpus_regression_gate\t2564\t2564\t100.0\tclosed"),
        "loaded corpus pass rate should be a regression gate, not the only progress signal"
    );
    assert!(
        report.contains("suite_environment_schema\t8\t13\t61.5\topen"),
        "report should expose remaining suite Environment schema work"
    );
    assert!(
        report.contains("checked_ast_metadata\t11\t18\t61.1\topen"),
        "report should expose remaining CheckedExpr metadata work"
    );
    assert!(
        report.contains("performance_baseline_archive_gate\t1\t1\t100.0\tclosed"),
        "report should expose that performance evidence has an archived baseline"
    );
}
