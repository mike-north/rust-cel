use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use thiserror::Error;

use crate::corpus::{load_corpus, CorpusError, SimpleTestCase, SimpleTestFile};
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

/// Result of comparing the manifest with the loaded conformance corpus.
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
    /// Non-upstream cases that duplicate an already loaded canonical case.
    pub duplicate_canonical_cases: Vec<String>,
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
            || !self.duplicate_canonical_cases.is_empty()
            || !self.unreasoned_entries.is_empty()
            || !self.missing_source_files.is_empty()
            || self.upstream_commit_mismatch
    }
}

/// Audits the loaded corpus and conformance manifest for drift.
pub fn audit_workspace(root: &Path) -> Result<AuditReport, AuditError> {
    let corpus = load_corpus(root)?;
    let manifest = load_manifest(root)?;

    let corpus_ids = corpus.case_ids().collect::<BTreeSet<_>>();
    let duplicate_canonical_cases = duplicate_canonical_cases(&corpus.test_files);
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
        duplicate_canonical_cases,
        unreasoned_entries,
        missing_source_files,
        upstream_commit_mismatch: upstream_commit.trim() != manifest.upstream_commit.trim(),
        status_counts,
    })
}

fn duplicate_canonical_cases(test_files: &[SimpleTestFile]) -> Vec<String> {
    let mut signatures = BTreeMap::<String, String>::new();
    let mut duplicates = Vec::new();

    for file in test_files {
        for section in &file.sections {
            for test in &section.tests {
                let signature = canonical_case_signature(test);
                if let Some(original) = signatures.get(&signature) {
                    if is_mined_source(&file.source) {
                        duplicates
                            .push(format!("{} duplicates canonical case {original}", test.id));
                    }
                } else {
                    signatures.insert(signature, test.id.clone());
                }
            }
        }
    }

    duplicates
}

fn canonical_case_signature(test: &SimpleTestCase) -> String {
    // Mined conformance cases should add language-neutral behavior, not copy an
    // existing fixture under a different file format. This signature compares
    // the executable behavior the runner observes while deliberately ignoring
    // ids, names, descriptions, and source paths.
    format!(
        "expr={:?};container={:?};expected={:?};bindings={:?};unknown_bindings={:?};unsupported_bindings={:?};disable_check={};check_only={};type_env={:?}",
        test.expr,
        test.container,
        test.expected,
        test.bindings,
        test.unknown_bindings,
        test.unsupported_bindings,
        test.disable_check,
        test.check_only,
        test.type_env,
    )
}

fn is_mined_source(source: &Path) -> bool {
    !source.starts_with("third_party/cel-spec/")
}

#[cfg(test)]
mod tests {
    use cel::Value;

    use super::*;
    use crate::corpus::{SimpleTestCase, SimpleTestFile, SimpleTestSection, TypeEnv};
    use crate::matcher::{ConformanceValue, ExpectedResult};

    #[test]
    fn duplicate_detection_rejects_mined_cases_that_repeat_upstream_behavior() {
        let upstream = duplicate_test_file(
            "third_party/cel-spec/tests/simple/testdata/basic.textproto",
            "basic/literals/true",
        );
        let mined = duplicate_test_file(
            "conformance/suite/testdata/mined_reference.textproto",
            "mined_reference/literals/true",
        );

        assert_eq!(
            duplicate_canonical_cases(&[upstream, mined]),
            vec![
                "mined_reference/literals/true duplicates canonical case basic/literals/true"
                    .to_owned()
            ]
        );
    }

    fn duplicate_test_file(source: &str, id: &str) -> SimpleTestFile {
        let (file, section, name) = {
            let mut parts = id.split('/');
            (
                parts.next().expect("file id").to_owned(),
                parts.next().expect("section id").to_owned(),
                parts.next().expect("test id").to_owned(),
            )
        };
        SimpleTestFile {
            name: file,
            source: PathBuf::from(source),
            sections: vec![SimpleTestSection {
                name: section,
                tests: vec![SimpleTestCase {
                    id: id.to_owned(),
                    name,
                    expr: Some("true".to_owned()),
                    container: None,
                    expected: Some(ExpectedResult::Value(ConformanceValue::Bool(true))),
                    bindings: [("x".to_owned(), Value::Bool(true))].into(),
                    unknown_bindings: BTreeMap::new(),
                    unsupported_bindings: Vec::new(),
                    disable_check: false,
                    check_only: false,
                    has_type_env: false,
                    type_env: TypeEnv::default(),
                }],
            }],
        }
    }
}
