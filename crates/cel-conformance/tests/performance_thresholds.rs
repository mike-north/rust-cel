use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use cel_conformance::{
    check_performance_thresholds, criterion_summary_from_directory,
    format_performance_threshold_report, workspace_root,
};

#[test]
fn performance_threshold_check_accepts_archived_baseline_as_candidate() {
    let report = check_performance_thresholds(&workspace_root(), None)
        .expect("archived baseline should be a valid threshold candidate");

    assert_eq!(report.compared_workloads, 30);
    assert!(report.regressions.is_empty());

    let formatted = format_performance_threshold_report(&report);
    assert!(formatted.contains("performance threshold check"));
    assert!(formatted.contains("regressions\t0"));
}

#[test]
fn performance_threshold_check_rejects_workload_mean_regressions_above_policy() {
    let root = temp_workspace("rejects-regression");
    let baseline_dir = root.join("crates/cel/benches/baselines");
    fs::create_dir_all(&baseline_dir).unwrap();
    let baseline = baseline_dir.join("2026-05-27-conformance-baselines.tsv");
    let candidate = root.join("candidate.tsv");
    fs::write(&baseline, baseline_summary(100.0)).unwrap();
    fs::write(&candidate, baseline_summary(121.0)).unwrap();

    let report = check_performance_thresholds(&root, Some(&candidate))
        .expect("threshold check should parse matching summaries");

    assert_eq!(report.compared_workloads, 1);
    assert_eq!(report.regressions.len(), 1);
    assert_eq!(report.regressions[0].group, "cel_eval");
    assert_eq!(report.regressions[0].workload, "arithmetic_add_chain");
    assert!(report.regressions[0].delta_pct > 20.0);

    let formatted = format_performance_threshold_report(&report);
    assert!(formatted.contains("cel_eval\tarithmetic_add_chain"));

    let _ = fs::remove_dir_all(root);
}

#[test]
fn criterion_summary_formats_estimates_as_threshold_tsv() {
    let root = temp_workspace("criterion-summary");
    let estimates = root.join("target/criterion/cel_eval/arithmetic/add_chain/new/estimates.json");
    fs::create_dir_all(estimates.parent().unwrap()).unwrap();
    fs::write(
        &estimates,
        r#"{
          "mean": {
            "confidence_interval": {
              "confidence_level": 0.95,
              "lower_bound": 90.0,
              "upper_bound": 110.0
            },
            "point_estimate": 100.0,
            "standard_error": 1.0
          }
        }"#,
    )
    .unwrap();

    let summary = criterion_summary_from_directory(&root.join("target/criterion"))
        .expect("criterion estimates should summarize");

    assert!(summary.contains("group\tworkload\tmean_ns\tci95_low_ns\tci95_high_ns"));
    assert!(summary.contains("cel_eval\tarithmetic_add_chain\t100.000\t90.000\t110.000"));

    let _ = fs::remove_dir_all(root);
}

fn baseline_summary(mean_ns: f64) -> String {
    format!(
        "# accepted_at\t2026-05-27\n\
         # policy\tReview workload mean regressions above 20%.\n\
         group\tworkload\tmean_ns\tci95_low_ns\tci95_high_ns\n\
         cel_eval\tarithmetic_add_chain\t{mean_ns}\t{mean_ns}\t{mean_ns}\n"
    )
}

fn temp_workspace(label: &str) -> PathBuf {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system time should be after epoch")
        .as_nanos();
    std::env::temp_dir().join(format!(
        "rust-cel-performance-thresholds-{label}-{}-{nonce}",
        std::process::id()
    ))
}
