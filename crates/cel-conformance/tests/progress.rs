//! Progress-report regression tests.
//!
//! These tests deliberately avoid pinning the manifest-derived counts to
//! hand-maintained literals. Re-asserting a value the report *derives* from the
//! same manifest is tautological: it mirrors the input, so it can never catch a
//! logic bug, yet it forces a hand-bump of this file on every corpus addition.
//!
//! Instead we protect three things that literals never could:
//!   1. Internal-consistency invariants of the progress model (totals equal the
//!      sum of their parts, derived gates agree, percentages stay in range).
//!   2. A monotonic regression floor that catches corpus *shrinkage* without
//!      churning on growth.
//!   3. A fresh, independent re-tally of `conformance/manifest.toml`, so the
//!      *relationship* between the manifest and the model is the assertion.
//!   4. Format stability of the emitted TSV — asserted structurally (row keys,
//!      column counts, headers) with numeric cells cross-checked against the
//!      live model rather than against frozen numbers.
//!
//! @see conformance/manifest.toml — the authoritative status manifest.

use std::collections::BTreeMap;

use cel_conformance::{
    conformance_progress, format_conformance_progress, full_conformance_slice_rows, workspace_root,
    CaseStatus,
};
use serde::Deserialize;

/// Monotonic regression floor for the loaded conformance corpus.
///
/// This value only ever moves *up*, intentionally: it guards against silent
/// corpus shrinkage (a case being dropped or a manifest being truncated) while
/// staying out of the way of normal growth. Adding cases never requires editing
/// this constant; removing the gate's worth of cases is what it is meant to
/// catch.
const LOADED_CORPUS_FLOOR: usize = 2878;

/// Formats a `current/total` ratio exactly the way the progress report does.
///
/// The report uses Rust's `{:.1}` formatting (round-half-to-even). We reuse the
/// same formatting here rather than reimplementing rounding so cross-checks
/// stay faithful to the real output.
fn formatted_percent(current: usize, total: usize) -> String {
    let pct = if total == 0 {
        0.0
    } else {
        current as f64 * 100.0 / total as f64
    };
    format!("{pct:.1}")
}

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
        workflow.contains("cargo run -p xtask -- performance-summary target/criterion"),
        "CI should convert fresh Criterion estimates into a candidate threshold summary"
    );
    assert!(
        workflow.contains("test -s target/performance-candidate.tsv"),
        "CI should fail if Criterion does not produce a candidate summary"
    );
}

#[test]
fn progress_model_is_internally_consistent() {
    let progress = conformance_progress(&workspace_root()).expect("progress report builds");

    // Manifest categories must partition the total. If a new status variant is
    // ever introduced, this catches a model that forgets to account for it.
    assert_eq!(
        progress.loaded_manifest.total,
        progress.loaded_manifest.pass
            + progress.loaded_manifest.xfail
            + progress.loaded_manifest.unsupported,
        "loaded manifest total must equal pass + xfail + unsupported"
    );

    // The service gate is the same loaded-corpus denominator; the report relies
    // on these staying identical.
    assert_eq!(
        progress.service_loaded_corpus_cases, progress.loaded_manifest.total,
        "service-loaded corpus gate must track the loaded manifest total"
    );

    // The corpus is partitioned by provenance into upstream + mined cases.
    assert_eq!(
        progress.upstream_simple_cases + progress.mined_suite_cases,
        progress.loaded_manifest.total,
        "upstream + mined cases must sum to the loaded corpus total"
    );

    // Each support matrix's category counts must sum to its declared total.
    for (name, matrix) in [
        ("env_config", progress.env_config),
        ("checked_metadata", progress.checked_metadata),
        ("roadmap_milestones", progress.roadmap_milestones),
        ("completion_slices", progress.completion_slices),
    ] {
        assert_eq!(
            matrix.total,
            matrix.supported + matrix.partial + matrix.metadata_only + matrix.missing,
            "{name} matrix total must equal the sum of its category counts"
        );
        assert!(
            matrix.closed() <= matrix.total,
            "{name} closed rows cannot exceed total rows"
        );
    }
}

#[test]
fn loaded_corpus_stays_at_or_above_regression_floor() {
    let progress = conformance_progress(&workspace_root()).expect("progress report builds");

    // Monotonic gate: the corpus may only grow. Shrinkage below the floor is a
    // regression (dropped cases, truncated manifest). Bump the floor up when a
    // larger milestone is reached; never down.
    assert!(
        progress.loaded_manifest.pass >= LOADED_CORPUS_FLOOR,
        "loaded corpus pass count {} dropped below the regression floor {LOADED_CORPUS_FLOOR}",
        progress.loaded_manifest.pass
    );
    assert!(
        progress.loaded_manifest.total >= LOADED_CORPUS_FLOOR,
        "loaded corpus total {} dropped below the regression floor {LOADED_CORPUS_FLOOR}",
        progress.loaded_manifest.total
    );
}

/// Minimal independent view of the manifest used to re-tally status counts
/// without going through the production loader. Decoupling the parse makes the
/// manifest-to-model *relationship* the assertion, so adding cases never
/// requires editing this test.
#[derive(Deserialize)]
struct FreshManifest {
    #[serde(rename = "case")]
    cases: Vec<FreshManifestCase>,
}

#[derive(Deserialize)]
struct FreshManifestCase {
    status: CaseStatus,
}

#[test]
fn progress_counts_match_a_fresh_manifest_tally() {
    let root = workspace_root();
    let progress = conformance_progress(&root).expect("progress report builds");

    let manifest_text = std::fs::read_to_string(root.join("conformance/manifest.toml"))
        .expect("conformance manifest can be read");
    let manifest: FreshManifest =
        toml::from_str(&manifest_text).expect("conformance manifest is valid TOML");

    let mut tally: BTreeMap<CaseStatus, usize> = BTreeMap::new();
    for case in &manifest.cases {
        *tally.entry(case.status).or_insert(0) += 1;
    }

    let fresh_pass = tally.get(&CaseStatus::Pass).copied().unwrap_or(0);
    let fresh_xfail = tally.get(&CaseStatus::Xfail).copied().unwrap_or(0);
    let fresh_unsupported = tally.get(&CaseStatus::Unsupported).copied().unwrap_or(0);

    assert_eq!(
        progress.loaded_manifest.pass, fresh_pass,
        "progress pass count must match a fresh manifest tally"
    );
    assert_eq!(
        progress.loaded_manifest.xfail, fresh_xfail,
        "progress xfail count must match a fresh manifest tally"
    );
    assert_eq!(
        progress.loaded_manifest.unsupported, fresh_unsupported,
        "progress unsupported count must match a fresh manifest tally"
    );
    assert_eq!(
        progress.loaded_manifest.total,
        manifest.cases.len(),
        "progress total must match the number of manifest entries"
    );
}

#[test]
fn progress_report_format_is_stable_for_project_room_updates() {
    let progress = conformance_progress(&workspace_root()).expect("progress report builds");
    let report = format_conformance_progress(&progress);

    // Section headers anchor the format contract that the project-room
    // scorecard and downstream automation parse.
    assert!(
        report.contains("metric\tcurrent\ttotal\tpct"),
        "report should keep the metric section header"
    );
    assert!(
        report.contains("\nfull_conformance_axis\tcurrent\ttotal\tpct\tstate"),
        "report should separate full-conformance axes from admitted-case counts"
    );
    assert!(
        report.contains("\nmanifest_status\tcount"),
        "report should keep the manifest-status section header"
    );
    assert!(
        report.contains("\nsupport_matrix\tsupported\tpartial\tmetadata_only\tmissing\ttotal"),
        "report should keep the support-matrix section header"
    );
    assert!(
        report.contains(
            "\nfull_conformance_slice\taxis\tslice\tstatus\tcompletion_signal\tnext_measurement"
        ),
        "report should include the actionable submilestone rows"
    );

    // Numeric metric rows are cross-checked against the live model rather than
    // pinned to literals, so the format stays protected while the counts are
    // free to grow.
    assert_metric_row(
        &report,
        "loaded_manifest_pass",
        progress.loaded_manifest.pass,
        progress.loaded_manifest.total,
    );
    assert_metric_row(
        &report,
        "env_config_closed_fields",
        progress.env_config.closed(),
        progress.env_config.total,
    );
    assert_metric_row(
        &report,
        "checked_metadata_supported_categories",
        progress.checked_metadata.supported,
        progress.checked_metadata.total,
    );
    assert_metric_row(
        &report,
        "roadmap_milestones_closed",
        progress.roadmap_milestones.closed(),
        progress.roadmap_milestones.total,
    );
    assert_metric_row(
        &report,
        "completion_slices_closed",
        progress.completion_slices.closed(),
        progress.completion_slices.total,
    );
    assert!(
        report.contains(&format!(
            "performance_baselines_archived\t{}",
            progress.performance_baselines_archived
        )),
        "report should keep performance baseline readiness visible"
    );

    // Axis rows carry an extra `state` column derived from current >= total.
    assert_axis_row(
        &report,
        "loaded_corpus_regression_gate",
        progress.loaded_manifest.pass,
        progress.loaded_manifest.total,
    );
    assert_axis_row(
        &report,
        "suite_environment_schema",
        progress.env_config.closed(),
        progress.env_config.total,
    );
    assert_axis_row(
        &report,
        "checked_ast_metadata",
        progress.checked_metadata.supported,
        progress.checked_metadata.total,
    );
    assert_axis_row(
        &report,
        "performance_baseline_archive_gate",
        usize::from(progress.performance_baselines_archived > 0),
        1,
    );
    assert_axis_row(
        &report,
        "tracked_roadmap_milestones",
        progress.roadmap_milestones.closed(),
        progress.roadmap_milestones.total,
    );

    // Manifest-status section: two-column `status\tcount` rows cross-checked
    // against the model rather than pinned to literals.
    assert_count_row(&report, "pass", progress.loaded_manifest.pass);
    assert_count_row(&report, "xfail", progress.loaded_manifest.xfail);
    assert_count_row(&report, "unsupported", progress.loaded_manifest.unsupported);

    // Support-matrix summary rows: six-column count breakdowns cross-checked
    // against the model.
    assert_support_row(&report, "roadmap_milestones", progress.roadmap_milestones);
    assert_support_row(&report, "completion_slices", progress.completion_slices);

    // The slice rows are sourced from the same support table the slice-matrix
    // consistency test cross-checks against project-room; assert a couple of
    // representative rows are present verbatim so the status/signal columns stay
    // protected (these are descriptive text, not derived counts, so pinning them
    // is meaningful rather than tautological).
    assert!(
        report.contains(
            "runtime_resource_controls\tcost_cancellation_deadline_limits\tsupported\tEvaluation exposes cost accounting, cancellation, and deadline hooks through public API and service paths"
        ),
        "report should expose cancellation/deadline runtime controls as a supported completion slice"
    );
    assert!(
        report.contains(
            "descriptor_backed_protobuf_provider\tgeneral_runtime_descriptor_provider\tpartial\tDescriptor-backed activation and value access work for arbitrary protobuf messages"
        ),
        "report should expose general runtime descriptor-provider progress as a partial completion slice"
    );
}

/// Asserts a four-column `name\tcurrent\ttotal\tpct` metric row is present with
/// the percentage formatted exactly as the report formats it.
fn assert_metric_row(report: &str, name: &str, current: usize, total: usize) {
    let expected = format!(
        "{name}\t{current}\t{total}\t{}",
        formatted_percent(current, total)
    );
    let line = find_row(report, name);
    assert_eq!(
        line, &expected,
        "metric row '{name}' should match the live model"
    );
    assert_eq!(
        line.split('\t').count(),
        4,
        "metric row '{name}' should have four tab-separated columns"
    );
}

/// Asserts a five-column `name\tcurrent\ttotal\tpct\tstate` axis row is present,
/// with `state` derived from `current >= total`.
fn assert_axis_row(report: &str, name: &str, current: usize, total: usize) {
    let state = if total != 0 && current >= total {
        "closed"
    } else {
        "open"
    };
    let expected = format!(
        "{name}\t{current}\t{total}\t{}\t{state}",
        formatted_percent(current, total)
    );
    let line = find_row(report, name);
    assert_eq!(
        line, &expected,
        "axis row '{name}' should match the live model"
    );
    assert_eq!(
        line.split('\t').count(),
        5,
        "axis row '{name}' should have five tab-separated columns"
    );
}

/// Asserts a six-column support-matrix summary row matches the model counts.
fn assert_support_row(
    report: &str,
    name: &str,
    matrix: cel_conformance::progress::SupportProgress,
) {
    let expected = format!(
        "{name}\t{}\t{}\t{}\t{}\t{}",
        matrix.supported, matrix.partial, matrix.metadata_only, matrix.missing, matrix.total
    );
    let line = find_row(report, name);
    assert_eq!(
        line, &expected,
        "support-matrix row '{name}' should match the live model"
    );
    assert_eq!(
        line.split('\t').count(),
        6,
        "support-matrix row '{name}' should have six tab-separated columns"
    );
}

/// Asserts a two-column `name\tcount` row matches the model value.
fn assert_count_row(report: &str, name: &str, count: usize) {
    let expected = format!("{name}\t{count}");
    let line = find_row(report, name);
    assert_eq!(
        line, &expected,
        "count row '{name}' should match the live model"
    );
    assert_eq!(
        line.split('\t').count(),
        2,
        "count row '{name}' should have two tab-separated columns"
    );
}

/// Returns the first report line whose first tab-separated column equals `name`.
fn find_row<'a>(report: &'a str, name: &str) -> &'a str {
    report
        .lines()
        .find(|line| line.split('\t').next() == Some(name))
        .unwrap_or_else(|| panic!("report should contain a row named '{name}'"))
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
