use cel_conformance::{conformance_progress, format_conformance_progress, workspace_root};

#[test]
fn progress_report_quantifies_loaded_corpus_and_gap_matrices() {
    let progress = conformance_progress(&workspace_root()).expect("progress report builds");

    assert_eq!(progress.loaded_manifest.pass, 2517);
    assert_eq!(progress.loaded_manifest.total, 2517);
    assert_eq!(progress.loaded_manifest.xfail, 0);
    assert_eq!(progress.loaded_manifest.unsupported, 0);
    assert_eq!(progress.upstream_simple_cases, 2454);
    assert_eq!(progress.mined_suite_cases, 63);
    assert_eq!(progress.empty_corpus_files, 1);
    assert_eq!(progress.duplicate_canonical_cases, 0);

    assert_eq!(progress.env_config.total, 13);
    assert_eq!(progress.env_config.supported, 3);
    assert_eq!(progress.env_config.partial, 8);
    assert_eq!(progress.env_config.metadata_only, 2);
    assert_eq!(progress.env_config.missing, 0);
    assert_eq!(progress.checked_metadata.total, 18);
    assert_eq!(progress.checked_metadata.supported, 8);
    assert_eq!(progress.checked_metadata.partial, 10);
    assert_eq!(progress.checked_metadata.missing, 0);
}

#[test]
fn progress_report_format_is_stable_for_project_room_updates() {
    let progress = conformance_progress(&workspace_root()).expect("progress report builds");
    let report = format_conformance_progress(&progress);

    assert!(
        report.contains("loaded_manifest_pass\t2517\t2517\t100.0"),
        "report should expose the loaded manifest pass ratio"
    );
    assert!(
        report.contains("env_config_closed_fields\t5\t13\t38.5"),
        "report should quantify fully handled or non-semantic Environment fields"
    );
    assert!(
        report.contains("checked_metadata_supported_categories\t8\t18\t44.4"),
        "report should quantify checked metadata categories that are fully supported"
    );
    assert!(
        report.contains("performance_baselines_archived\t0"),
        "report should keep performance baseline readiness visible"
    );
}
