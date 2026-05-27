use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use thiserror::Error;

use crate::corpus::{load_corpus, CorpusError};
use crate::manifest::{load_manifest, CaseStatus, ManifestError};

/// Errors produced while auditing the conformance workspace.
#[derive(Debug, Error)]
pub enum AuditError {
    /// The upstream corpus could not be loaded.
    #[error(transparent)]
    Corpus(#[from] CorpusError),
    /// The manifest could not be loaded.
    #[error(transparent)]
    Manifest(#[from] ManifestError),
    /// Vendored upstream metadata could not be read.
    #[error("failed to read {path}: {source}")]
    Io {
        /// Path that failed.
        path: PathBuf,
        /// Underlying I/O error.
        source: std::io::Error,
    },
}

/// Result of comparing the manifest with the vendored upstream corpus.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditReport {
    /// Vendored upstream test files that currently define no cases.
    pub empty_corpus_files: Vec<String>,
    /// Cases present upstream but absent from the manifest.
    pub missing_manifest_entries: Vec<String>,
    /// Cases present in the manifest but absent upstream.
    pub stale_manifest_entries: Vec<String>,
    /// Manifest ids that appear more than once.
    pub duplicate_manifest_entries: Vec<String>,
    /// Manifest entries without a source path, feature gate, or status reason.
    pub unreasoned_entries: Vec<String>,
    /// Manifest entries whose source file does not exist.
    pub missing_source_files: Vec<String>,
    /// Whether manifest upstream commit differs from the vendored pin.
    pub upstream_commit_mismatch: bool,
    /// Counts by current status.
    pub status_counts: BTreeMap<CaseStatus, usize>,
}

impl AuditReport {
    /// Returns true when the audit found a problem that should fail CI.
    pub fn has_errors(&self) -> bool {
        !self.missing_manifest_entries.is_empty()
            || !self.stale_manifest_entries.is_empty()
            || !self.duplicate_manifest_entries.is_empty()
            || !self.unreasoned_entries.is_empty()
            || !self.missing_source_files.is_empty()
            || self.upstream_commit_mismatch
    }
}

/// Audits the vendored corpus and conformance manifest for drift.
pub fn audit_workspace(root: &Path) -> Result<AuditReport, AuditError> {
    let corpus = load_corpus(root)?;
    let manifest = load_manifest(root)?;

    let corpus_ids = corpus.case_ids().collect::<BTreeSet<_>>();
    let empty_corpus_files = corpus
        .test_files
        .iter()
        .filter(|file| file.sections.iter().all(|section| section.tests.is_empty()))
        .map(|file| file.source.to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    let mut manifest_ids = BTreeSet::new();
    let mut duplicate_manifest_entries = Vec::new();
    let mut unreasoned_entries = Vec::new();
    let mut missing_source_files = Vec::new();
    let mut status_counts = BTreeMap::new();

    for entry in &manifest.entries {
        if !manifest_ids.insert(entry.id.clone()) {
            duplicate_manifest_entries.push(entry.id.clone());
        }
        if entry.source.trim().is_empty()
            || entry.features.is_empty()
            || (entry.status != CaseStatus::Pass && entry.reason.trim().is_empty())
        {
            unreasoned_entries.push(entry.id.clone());
        }
        if !entry.source.trim().is_empty() && !root.join(&entry.source).exists() {
            missing_source_files.push(entry.id.clone());
        }
        *status_counts.entry(entry.status).or_insert(0) += 1;
    }

    let missing_manifest_entries = corpus_ids
        .difference(&manifest_ids)
        .cloned()
        .collect::<Vec<_>>();
    let stale_manifest_entries = manifest_ids
        .difference(&corpus_ids)
        .cloned()
        .collect::<Vec<_>>();

    let upstream_commit_path = root.join("third_party/cel-spec/UPSTREAM_COMMIT");
    let upstream_commit =
        fs::read_to_string(&upstream_commit_path).map_err(|source| AuditError::Io {
            path: upstream_commit_path,
            source,
        })?;

    Ok(AuditReport {
        empty_corpus_files,
        missing_manifest_entries,
        stale_manifest_entries,
        duplicate_manifest_entries,
        unreasoned_entries,
        missing_source_files,
        upstream_commit_mismatch: upstream_commit.trim() != manifest.upstream_commit.trim(),
        status_counts,
    })
}
