use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

use cel_conformance::{
    audit_workspace, check_performance_thresholds, checked_metadata_support_rows,
    conformance_progress, criterion_summary_from_directory, env_config_support_rows,
    format_conformance_progress, format_performance_threshold_report, full_conformance_slice_rows,
    workspace_root,
};

mod diff;

fn main() -> ExitCode {
    let mut args = env::args().skip(1);
    match args.next().as_deref() {
        Some("conformance-audit") => conformance_audit(),
        Some("conformance-progress") => conformance_progress_command(),
        Some("performance-threshold-check") => {
            performance_threshold_check(args.next(), args.next())
        }
        Some("performance-summary") => performance_summary(args.next(), args.next()),
        Some("env-config-support") => env_config_support(),
        Some("checked-metadata-support") => checked_metadata_support(),
        Some("full-conformance-slices") => full_conformance_slices(),
        Some("diff-conformance") => diff::run(&args.collect::<Vec<_>>()),
        Some(command) => {
            eprintln!("unknown xtask command: {command}");
            ExitCode::from(2)
        }
        None => {
            eprintln!(
                "usage: cargo run -p xtask -- <conformance-audit|conformance-progress|performance-summary [target/criterion]|performance-threshold-check [candidate.tsv]|env-config-support|checked-metadata-support|full-conformance-slices|diff-conformance [--seeds-only]>"
            );
            ExitCode::from(2)
        }
    }
}

fn performance_summary(criterion_dir: Option<String>, extra: Option<String>) -> ExitCode {
    if let Some(extra) = extra {
        eprintln!("unexpected extra performance-summary argument: {extra}");
        return ExitCode::from(2);
    }

    let root = workspace_root();
    let criterion_dir = criterion_dir
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("target/criterion"));
    match criterion_summary_from_directory(&criterion_dir) {
        Ok(summary) => {
            print!("{summary}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::from(1)
        }
    }
}

fn performance_threshold_check(candidate: Option<String>, extra: Option<String>) -> ExitCode {
    if let Some(extra) = extra {
        eprintln!("unexpected extra performance-threshold-check argument: {extra}");
        return ExitCode::from(2);
    }

    let root = workspace_root();
    let candidate = candidate.map(PathBuf::from);
    match check_performance_thresholds(&root, candidate.as_deref()) {
        Ok(report) => {
            print!("{}", format_performance_threshold_report(&report));
            if report.regressions.is_empty() {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::from(1)
        }
    }
}

fn conformance_progress_command() -> ExitCode {
    let root = workspace_root();
    match conformance_progress(&root) {
        Ok(progress) => {
            print!("{}", format_conformance_progress(&progress));
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::from(1)
        }
    }
}

fn checked_metadata_support() -> ExitCode {
    println!("category\tstatus\tcurrent_support\tremaining");
    for row in checked_metadata_support_rows() {
        println!(
            "{}\t{}\t{}\t{}",
            row.category,
            row.status.as_str(),
            row.current_support,
            row.remaining
        );
    }
    ExitCode::SUCCESS
}

fn env_config_support() -> ExitCode {
    println!("proto\tfield\tstatus\tcurrent_support\tremaining");
    for row in env_config_support_rows() {
        println!(
            "{}\t{}\t{}\t{}\t{}",
            row.proto,
            row.field,
            row.status.as_str(),
            row.current_support,
            row.remaining
        );
    }
    ExitCode::SUCCESS
}

fn full_conformance_slices() -> ExitCode {
    println!("axis\tslice\tstatus\tcompletion_signal\tnext_measurement");
    for row in full_conformance_slice_rows() {
        println!(
            "{}\t{}\t{}\t{}\t{}",
            row.axis,
            row.slice,
            row.status.as_str(),
            row.completion_signal,
            row.next_measurement
        );
    }
    ExitCode::SUCCESS
}

fn conformance_audit() -> ExitCode {
    let root = workspace_root();
    match audit_workspace(&root) {
        Ok(report) => {
            println!("conformance manifest audit");
            for (status, count) in &report.status_counts {
                println!("  {status:?}: {count}");
            }
            println!("  empty_corpus_files: {}", report.empty_corpus_files.len());
            println!(
                "  missing_manifest_entries: {}",
                report.missing_manifest_entries.len()
            );
            println!(
                "  stale_manifest_entries: {}",
                report.stale_manifest_entries.len()
            );
            println!(
                "  duplicate_manifest_entries: {}",
                report.duplicate_manifest_entries.len()
            );
            println!(
                "  duplicate_canonical_cases: {}",
                report.duplicate_canonical_cases.len()
            );
            println!("  unreasoned_entries: {}", report.unreasoned_entries.len());
            println!(
                "  missing_source_files: {}",
                report.missing_source_files.len()
            );
            println!(
                "  upstream_commit_mismatch: {}",
                report.upstream_commit_mismatch
            );
            if report.has_errors() {
                ExitCode::from(1)
            } else {
                ExitCode::SUCCESS
            }
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::from(1)
        }
    }
}
