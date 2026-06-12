//! Native conformance infrastructure for the Rust CEL port.
//!
//! This crate owns the deterministic corpus import, manifest audit, expected
//! result matching, and runner scaffolding. It deliberately does not contain the
//! CEL evaluator; it calls into `cel` once implementation slices are ready.

pub mod audit;
pub mod corpus;
pub mod descriptor_set;
pub mod manifest;
pub mod matcher;
pub mod performance;
pub mod progress;
pub mod runner;
pub mod service;
pub mod support;

/// Generated Rust protobuf bindings for the CEL conformance protos.
pub mod pb {
    include!(concat!(env!("OUT_DIR"), "/cel_proto/mod.rs"));
}

pub use audit::{audit_workspace, AuditReport};
pub use corpus::{
    load_corpus, load_test_suite_file, workspace_root, Corpus, SimpleTestCase, SimpleTestFile,
};
pub use manifest::{load_manifest, CaseStatus, Manifest, ManifestEntry};
pub use performance::{
    check_performance_thresholds, criterion_summary_from_directory,
    format_performance_threshold_report, PerformanceRegression, PerformanceThresholdError,
    PerformanceThresholdReport,
};
pub use progress::{conformance_progress, format_conformance_progress, ConformanceProgress};
pub use service::NativeConformanceService;
pub use support::{
    checked_metadata_support_rows, env_config_support_rows, full_conformance_milestone_rows,
    full_conformance_slice_rows, CheckedMetadataSupportRow, FullConformanceMilestoneRow,
    FullConformanceSliceRow, SupportRow, SupportStatus,
};
