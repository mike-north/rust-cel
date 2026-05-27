use std::env;
use std::process::ExitCode;

use cel_conformance::{
    audit_workspace, checked_metadata_support_rows, conformance_progress, env_config_support_rows,
    format_conformance_progress, workspace_root,
};

fn main() -> ExitCode {
    let mut args = env::args().skip(1);
    match args.next().as_deref() {
        Some("conformance-audit") => conformance_audit(),
        Some("conformance-progress") => conformance_progress_command(),
        Some("env-config-support") => env_config_support(),
        Some("checked-metadata-support") => checked_metadata_support(),
        Some(command) => {
            eprintln!("unknown xtask command: {command}");
            ExitCode::from(2)
        }
        None => {
            eprintln!(
                "usage: cargo run -p xtask -- <conformance-audit|conformance-progress|env-config-support|checked-metadata-support>"
            );
            ExitCode::from(2)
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
