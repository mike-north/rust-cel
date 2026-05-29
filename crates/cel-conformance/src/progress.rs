use std::fmt::Write;
use std::fs;
use std::path::Path;

use crate::audit::{audit_workspace, AuditError};
use crate::corpus::{load_corpus, SimpleTestFile};
use crate::manifest::CaseStatus;
use crate::support::{
    checked_metadata_support_rows, env_config_support_rows, full_conformance_milestone_rows,
    full_conformance_slice_rows, SupportStatus,
};

/// Manifest status counts used as the loaded-corpus progress denominator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestProgress {
    /// Cases whose manifest status is `pass`.
    pub pass: usize,
    /// Cases whose manifest status is `xfail`.
    pub xfail: usize,
    /// Cases whose manifest status is `unsupported`.
    pub unsupported: usize,
    /// Total loaded manifest entries.
    pub total: usize,
}

/// Counts for one maintained conformance support matrix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SupportProgress {
    /// Rows that are fully implemented for the tracked surface.
    pub supported: usize,
    /// Rows with implemented subsets and documented remaining gaps.
    pub partial: usize,
    /// Rows that are non-semantic metadata rather than behavior.
    pub metadata_only: usize,
    /// Rows that are tracked but not implemented yet.
    pub missing: usize,
    /// Total tracked rows.
    pub total: usize,
}

impl SupportProgress {
    /// Fully closed rows, counting non-semantic metadata as closed.
    pub fn closed(self) -> usize {
        self.supported + self.metadata_only
    }
}

/// Generated snapshot of the current measurable conformance state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConformanceProgress {
    /// Manifest pass/xfail/unsupported counts for the loaded corpus.
    pub loaded_manifest: ManifestProgress,
    /// Executable cases loaded from the vendored upstream simple corpus.
    pub upstream_simple_cases: usize,
    /// Mined suite-format cases loaded into the simple runner model.
    pub mined_suite_cases: usize,
    /// Vendored corpus files that intentionally contain no executable cases.
    pub empty_corpus_files: usize,
    /// Mined cases that duplicate another canonical executable behavior.
    pub duplicate_canonical_cases: usize,
    /// Support counts for tracked `Environment` fields.
    pub env_config: SupportProgress,
    /// Support counts for checked-expression metadata categories.
    pub checked_metadata: SupportProgress,
    /// Loaded-case count guarded by `conformance_service_runs_full_loaded_corpus`.
    pub service_loaded_corpus_cases: usize,
    /// Archived Criterion baseline result sets accepted as performance evidence.
    pub performance_baselines_archived: usize,
    /// Broad milestones that define remaining work toward native full conformance.
    pub roadmap_milestones: SupportProgress,
    /// Smaller slices that make the broad milestones incrementally measurable.
    pub completion_slices: SupportProgress,
}

/// Builds the current progress snapshot from the same audited inputs used by CI.
pub fn conformance_progress(root: &Path) -> Result<ConformanceProgress, AuditError> {
    let corpus = load_corpus(root)?;
    let audit = audit_workspace(root)?;
    let loaded_manifest = ManifestProgress {
        pass: status_count(&audit, CaseStatus::Pass),
        xfail: status_count(&audit, CaseStatus::Xfail),
        unsupported: status_count(&audit, CaseStatus::Unsupported),
        total: audit.status_counts.values().sum(),
    };
    let upstream_simple_cases = count_cases_from_sources(
        &corpus.test_files,
        "third_party/cel-spec/tests/simple/testdata",
    );
    let mined_suite_cases =
        count_cases_from_sources(&corpus.test_files, "conformance/suite/testdata");

    Ok(ConformanceProgress {
        service_loaded_corpus_cases: loaded_manifest.total,
        loaded_manifest,
        upstream_simple_cases,
        mined_suite_cases,
        empty_corpus_files: audit.empty_corpus_files.len(),
        duplicate_canonical_cases: audit.duplicate_canonical_cases.len(),
        env_config: support_progress(env_config_support_rows().iter().map(|row| row.status)),
        checked_metadata: support_progress(
            checked_metadata_support_rows().iter().map(|row| row.status),
        ),
        performance_baselines_archived: count_archived_performance_baselines(root),
        roadmap_milestones: support_progress(
            full_conformance_milestone_rows()
                .iter()
                .map(|row| row.status),
        ),
        completion_slices: support_progress(
            full_conformance_slice_rows().iter().map(|row| row.status),
        ),
    })
}

/// Formats the progress snapshot as stable TSV-like sections for automation.
pub fn format_conformance_progress(progress: &ConformanceProgress) -> String {
    let mut output = String::new();
    writeln!(&mut output, "conformance progress").expect("write to string");
    writeln!(&mut output, "metric\tcurrent\ttotal\tpct").expect("write to string");
    write_metric(
        &mut output,
        "loaded_manifest_pass",
        progress.loaded_manifest.pass,
        progress.loaded_manifest.total,
    );
    write_metric(
        &mut output,
        "upstream_simple_pass",
        progress.upstream_simple_cases,
        progress.upstream_simple_cases,
    );
    write_metric(
        &mut output,
        "mined_suite_pass",
        progress.mined_suite_cases,
        progress.mined_suite_cases,
    );
    write_metric(
        &mut output,
        "service_loaded_corpus_gate",
        progress.service_loaded_corpus_cases,
        progress.loaded_manifest.total,
    );
    write_metric(
        &mut output,
        "env_config_closed_fields",
        progress.env_config.closed(),
        progress.env_config.total,
    );
    write_metric(
        &mut output,
        "checked_metadata_supported_categories",
        progress.checked_metadata.supported,
        progress.checked_metadata.total,
    );
    writeln!(
        &mut output,
        "performance_baselines_archived\t{}",
        progress.performance_baselines_archived
    )
    .expect("write to string");
    write_metric(
        &mut output,
        "roadmap_milestones_closed",
        progress.roadmap_milestones.closed(),
        progress.roadmap_milestones.total,
    );
    write_metric(
        &mut output,
        "completion_slices_closed",
        progress.completion_slices.closed(),
        progress.completion_slices.total,
    );

    writeln!(
        &mut output,
        "\nfull_conformance_axis\tcurrent\ttotal\tpct\tstate"
    )
    .expect("write to string");
    write_axis(
        &mut output,
        "loaded_corpus_regression_gate",
        progress.loaded_manifest.pass,
        progress.loaded_manifest.total,
    );
    write_axis(
        &mut output,
        "suite_environment_schema",
        progress.env_config.closed(),
        progress.env_config.total,
    );
    write_axis(
        &mut output,
        "checked_ast_metadata",
        progress.checked_metadata.supported,
        progress.checked_metadata.total,
    );
    // A benchmark target compiling is useful, but full-conformance planning
    // needs at least one archived baseline result set before performance has
    // measurable regression evidence.
    write_axis(
        &mut output,
        "performance_baseline_archive_gate",
        usize::from(progress.performance_baselines_archived > 0),
        1,
    );
    // These milestones make the broad architecture backlog visible without
    // pretending that unrelated denominators can be averaged into one true
    // "percent conformant" score.
    write_axis(
        &mut output,
        "tracked_roadmap_milestones",
        progress.roadmap_milestones.closed(),
        progress.roadmap_milestones.total,
    );

    writeln!(&mut output, "\nmanifest_status\tcount").expect("write to string");
    writeln!(&mut output, "pass\t{}", progress.loaded_manifest.pass).expect("write to string");
    writeln!(&mut output, "xfail\t{}", progress.loaded_manifest.xfail).expect("write to string");
    writeln!(
        &mut output,
        "unsupported\t{}",
        progress.loaded_manifest.unsupported
    )
    .expect("write to string");

    writeln!(
        &mut output,
        "\nsupport_matrix\tsupported\tpartial\tmetadata_only\tmissing\ttotal"
    )
    .expect("write to string");
    write_support_counts(&mut output, "env_config", progress.env_config);
    write_support_counts(&mut output, "checked_metadata", progress.checked_metadata);
    write_support_counts(
        &mut output,
        "roadmap_milestones",
        progress.roadmap_milestones,
    );
    write_support_counts(&mut output, "completion_slices", progress.completion_slices);

    writeln!(&mut output, "\naudit_signal\tcount").expect("write to string");
    writeln!(
        &mut output,
        "empty_corpus_files\t{}",
        progress.empty_corpus_files
    )
    .expect("write to string");
    writeln!(
        &mut output,
        "duplicate_canonical_cases\t{}",
        progress.duplicate_canonical_cases
    )
    .expect("write to string");

    writeln!(
        &mut output,
        "\nfull_conformance_gap\taxis\tstatus\tcompletion_signal\tnext_measurement"
    )
    .expect("write to string");
    for row in full_conformance_milestone_rows() {
        if matches!(row.status, SupportStatus::Partial | SupportStatus::Missing) {
            writeln!(
                &mut output,
                "{}\t{}\t{}\t{}",
                row.axis,
                row.status.as_str(),
                row.completion_signal,
                row.next_measurement
            )
            .expect("write to string");
        }
    }

    // Every completion slice is listed here, including closed ones, so that
    // promoted work stays visible as a regression signal rather than vanishing
    // from the report once it is supported.
    writeln!(
        &mut output,
        "\nfull_conformance_slice\taxis\tslice\tstatus\tcompletion_signal\tnext_measurement"
    )
    .expect("write to string");
    for row in full_conformance_slice_rows() {
        writeln!(
            &mut output,
            "{}\t{}\t{}\t{}\t{}",
            row.axis,
            row.slice,
            row.status.as_str(),
            row.completion_signal,
            row.next_measurement
        )
        .expect("write to string");
    }

    output
}

fn status_count(progress: &crate::audit::AuditReport, status: CaseStatus) -> usize {
    progress.status_counts.get(&status).copied().unwrap_or(0)
}

fn count_cases_from_sources(test_files: &[SimpleTestFile], source_prefix: &str) -> usize {
    test_files
        .iter()
        .filter(|file| file.source.starts_with(source_prefix))
        .flat_map(|file| &file.sections)
        .map(|section| section.tests.len())
        .sum()
}

fn support_progress(statuses: impl Iterator<Item = SupportStatus>) -> SupportProgress {
    let mut progress = SupportProgress {
        supported: 0,
        partial: 0,
        metadata_only: 0,
        missing: 0,
        total: 0,
    };
    for status in statuses {
        progress.total += 1;
        match status {
            SupportStatus::Supported => progress.supported += 1,
            SupportStatus::Partial => progress.partial += 1,
            SupportStatus::MetadataOnly => progress.metadata_only += 1,
            SupportStatus::Missing => progress.missing += 1,
        }
    }
    progress
}

fn count_archived_performance_baselines(root: &Path) -> usize {
    let baseline_dir = root.join("crates/cel/benches/baselines");
    let Ok(entries) = fs::read_dir(baseline_dir) else {
        return 0;
    };

    entries
        .filter_map(Result::ok)
        .filter(|entry| {
            let path = entry.path();
            path.extension().and_then(|extension| extension.to_str()) == Some("tsv")
        })
        .filter(|entry| {
            // Count only accepted Criterion summaries with the stable schema
            // expected by the progress report and project-room scorecard.
            fs::read_to_string(entry.path()).is_ok_and(|contents| {
                contents
                    .lines()
                    .any(|line| line == "group\tworkload\tmean_ns\tci95_low_ns\tci95_high_ns")
            })
        })
        .count()
}

fn write_metric(output: &mut String, name: &str, current: usize, total: usize) {
    writeln!(
        output,
        "{name}\t{current}\t{total}\t{:.1}",
        percent(current, total)
    )
    .expect("write to string");
}

fn write_axis(output: &mut String, name: &str, current: usize, total: usize) {
    writeln!(
        output,
        "{name}\t{current}\t{total}\t{:.1}\t{}",
        percent(current, total),
        axis_state(current, total)
    )
    .expect("write to string");
}

fn axis_state(current: usize, total: usize) -> &'static str {
    if total != 0 && current >= total {
        "closed"
    } else {
        "open"
    }
}

fn write_support_counts(output: &mut String, name: &str, progress: SupportProgress) {
    writeln!(
        output,
        "{name}\t{}\t{}\t{}\t{}\t{}",
        progress.supported,
        progress.partial,
        progress.metadata_only,
        progress.missing,
        progress.total
    )
    .expect("write to string");
}

fn percent(current: usize, total: usize) -> f64 {
    if total == 0 {
        0.0
    } else {
        current as f64 * 100.0 / total as f64
    }
}
