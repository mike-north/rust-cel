use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use thiserror::Error;

/// Relative path to the conformance status manifest.
pub const MANIFEST_PATH: &str = "conformance/manifest.toml";

/// Errors produced while loading the conformance manifest.
#[derive(Debug, Error)]
pub enum ManifestError {
    /// The manifest file could not be read.
    #[error("failed to read {path}: {source}")]
    Io {
        /// Path that failed.
        path: PathBuf,
        /// Underlying I/O error.
        source: std::io::Error,
    },
    /// The manifest file was not valid TOML.
    #[error("failed to parse {path}: {source}")]
    Toml {
        /// Path that failed.
        path: PathBuf,
        /// Underlying TOML error.
        source: toml::de::Error,
    },
}

/// Status manifest for every upstream conformance case.
#[derive(Debug, Clone, Deserialize)]
pub struct Manifest {
    /// Manifest schema version.
    pub schema_version: u32,
    /// Pinned upstream `google/cel-spec` commit.
    pub upstream_commit: String,
    /// Case entries keyed by `file/section/test`.
    #[serde(rename = "case")]
    pub entries: Vec<ManifestEntry>,
}

/// Per-case conformance status metadata.
#[derive(Debug, Clone, Deserialize)]
pub struct ManifestEntry {
    /// Stable `file/section/test` identifier.
    pub id: String,
    /// Vendored source file path relative to the workspace root.
    pub source: String,
    /// Current implementation status for this case.
    pub status: CaseStatus,
    /// Feature gates associated with the case.
    pub features: Vec<String>,
    /// Required explanation for non-passing status.
    pub reason: String,
    /// Optional tracking issue for feature work or known divergence.
    pub issue: Option<String>,
}

/// Status for a single upstream conformance case.
#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum CaseStatus {
    /// The case is expected to pass and should run normally.
    Pass,
    /// The case is expected to fail until tracked implementation work lands.
    Xfail,
    /// The case belongs to a feature gate that is not implemented yet.
    Unsupported,
}

/// Loads the workspace conformance manifest.
pub fn load_manifest(root: &Path) -> Result<Manifest, ManifestError> {
    let path = root.join(MANIFEST_PATH);
    let text = fs::read_to_string(&path).map_err(|source| ManifestError::Io {
        path: path.clone(),
        source,
    })?;
    toml::from_str(&text).map_err(|source| ManifestError::Toml { path, source })
}
