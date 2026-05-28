use std::collections::BTreeMap;
use std::fmt::Write;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::Value as JsonValue;
use thiserror::Error;
use walkdir::WalkDir;

const BASELINE_RELATIVE_DIR: &str = "crates/cel/benches/baselines";
const PERFORMANCE_SUMMARY_HEADER: &str = "group\tworkload\tmean_ns\tci95_low_ns\tci95_high_ns";
const DEFAULT_MAX_REGRESSION_PCT: f64 = 20.0;

/// Result of comparing a candidate Criterion summary with the accepted baseline.
#[derive(Debug, Clone, PartialEq)]
pub struct PerformanceThresholdReport {
    /// Archived baseline used as the comparison source.
    pub baseline_path: PathBuf,
    /// Candidate summary checked against the baseline.
    pub candidate_path: PathBuf,
    /// Maximum allowed mean increase before the row requires review.
    pub max_regression_pct: f64,
    /// Number of workload rows compared.
    pub compared_workloads: usize,
    /// Workloads whose mean increased beyond the configured threshold.
    pub regressions: Vec<PerformanceRegression>,
}

/// One workload whose candidate mean exceeded the accepted threshold.
#[derive(Debug, Clone, PartialEq)]
pub struct PerformanceRegression {
    /// Criterion benchmark group, for example `cel_eval`.
    pub group: String,
    /// Stable workload name from `crates/cel/benches/workloads.rs`.
    pub workload: String,
    /// Baseline mean in nanoseconds.
    pub baseline_mean_ns: f64,
    /// Candidate mean in nanoseconds.
    pub candidate_mean_ns: f64,
    /// Candidate increase over the baseline mean.
    pub delta_pct: f64,
}

/// Errors that prevent a threshold comparison from producing a report.
#[derive(Debug, Error)]
pub enum PerformanceThresholdError {
    /// The baseline directory does not exist or could not be read.
    #[error("failed to read performance baseline directory {path}: {source}")]
    ReadBaselineDir {
        /// Directory that should contain archived `.tsv` summaries.
        path: PathBuf,
        /// Underlying I/O error.
        source: io::Error,
    },
    /// No archived baseline summary was available for comparison.
    #[error("no archived performance baseline TSV files found in {0}")]
    NoArchivedBaselines(PathBuf),
    /// A summary file could not be read.
    #[error("failed to read performance summary {path}: {source}")]
    ReadSummary {
        /// Summary path that failed to read.
        path: PathBuf,
        /// Underlying I/O error.
        source: io::Error,
    },
    /// A summary file had an invalid schema or row.
    #[error("invalid performance summary {path}: {message}")]
    InvalidSummary {
        /// Summary path with invalid data.
        path: PathBuf,
        /// Human-readable validation failure.
        message: String,
    },
    /// Baseline and candidate summaries do not describe the same workload set.
    #[error("performance summary workload mismatch: {0}")]
    WorkloadMismatch(String),
    /// The Criterion output directory does not exist or could not be traversed.
    #[error("failed to read Criterion output directory {path}: {source}")]
    ReadCriterionDir {
        /// Directory that should contain Criterion `estimates.json` files.
        path: PathBuf,
        /// Underlying I/O error.
        source: io::Error,
    },
    /// No Criterion estimate files were available for summary generation.
    #[error("no Criterion estimates.json files found in {0}")]
    NoCriterionEstimates(PathBuf),
    /// A Criterion estimate file could not be parsed.
    #[error("invalid Criterion estimate {path}: {message}")]
    InvalidCriterionEstimate {
        /// Estimate file path.
        path: PathBuf,
        /// Human-readable validation failure.
        message: String,
    },
}

/// Compares a candidate summary against the latest archived performance baseline.
///
/// When `candidate_path` is `None`, the latest archived baseline is compared to
/// itself. That mode keeps CI exercising the parser and threshold logic even
/// before a fresh benchmark summary is generated.
pub fn check_performance_thresholds(
    root: &Path,
    candidate_path: Option<&Path>,
) -> Result<PerformanceThresholdReport, PerformanceThresholdError> {
    let baseline_path = latest_archived_baseline(root)?;
    let candidate_path = candidate_path
        .map(Path::to_path_buf)
        .unwrap_or_else(|| baseline_path.clone());
    compare_performance_summaries(&baseline_path, &candidate_path, DEFAULT_MAX_REGRESSION_PCT)
}

/// Formats a threshold report as stable TSV-like output for xtask and CI logs.
pub fn format_performance_threshold_report(report: &PerformanceThresholdReport) -> String {
    let mut output = String::new();
    writeln!(&mut output, "performance threshold check").expect("write to string");
    writeln!(&mut output, "baseline\t{}", report.baseline_path.display()).expect("write to string");
    writeln!(
        &mut output,
        "candidate\t{}",
        report.candidate_path.display()
    )
    .expect("write to string");
    writeln!(
        &mut output,
        "max_regression_pct\t{:.1}",
        report.max_regression_pct
    )
    .expect("write to string");
    writeln!(
        &mut output,
        "compared_workloads\t{}",
        report.compared_workloads
    )
    .expect("write to string");
    writeln!(&mut output, "regressions\t{}", report.regressions.len()).expect("write to string");

    if !report.regressions.is_empty() {
        writeln!(
            &mut output,
            "\nperformance_regressions\tgroup\tworkload\tbaseline_mean_ns\tcandidate_mean_ns\tdelta_pct"
        )
        .expect("write to string");
        for regression in &report.regressions {
            writeln!(
                &mut output,
                "{}\t{}\t{:.3}\t{:.3}\t{:.1}",
                regression.group,
                regression.workload,
                regression.baseline_mean_ns,
                regression.candidate_mean_ns,
                regression.delta_pct
            )
            .expect("write to string");
        }
    }

    output
}

/// Summarizes Criterion `new/estimates.json` files into threshold-check TSV.
///
/// The benchmark names in `workloads.rs` intentionally contain categories such
/// as `arithmetic/add_chain`. Criterion stores those components as path
/// segments, while the accepted TSV uses stable underscore-delimited workload
/// keys. This helper is the single translation point between Criterion output
/// and the threshold checker.
pub fn criterion_summary_from_directory(
    criterion_dir: &Path,
) -> Result<String, PerformanceThresholdError> {
    if !criterion_dir.is_dir() {
        return Err(PerformanceThresholdError::ReadCriterionDir {
            path: criterion_dir.to_path_buf(),
            source: io::Error::new(io::ErrorKind::NotFound, "directory does not exist"),
        });
    }

    let mut rows = BTreeMap::new();
    for entry in WalkDir::new(criterion_dir) {
        let entry = entry.map_err(|error| PerformanceThresholdError::ReadCriterionDir {
            path: criterion_dir.to_path_buf(),
            source: io::Error::other(error),
        })?;
        if !entry.file_type().is_file() || entry.file_name() != "estimates.json" {
            continue;
        }
        if entry
            .path()
            .parent()
            .and_then(Path::file_name)
            .and_then(|name| name.to_str())
            != Some("new")
        {
            continue;
        }

        let key = criterion_workload_key(criterion_dir, entry.path())?;
        let measurement = parse_criterion_estimate(entry.path())?;
        if rows.insert(key, measurement).is_some() {
            return Err(PerformanceThresholdError::InvalidCriterionEstimate {
                path: entry.path().to_path_buf(),
                message: "duplicate Criterion workload estimate".to_owned(),
            });
        }
    }

    if rows.is_empty() {
        return Err(PerformanceThresholdError::NoCriterionEstimates(
            criterion_dir.to_path_buf(),
        ));
    }

    let mut output = String::new();
    writeln!(&mut output, "{PERFORMANCE_SUMMARY_HEADER}").expect("write to string");
    for (key, measurement) in rows {
        writeln!(
            &mut output,
            "{}\t{}\t{:.3}\t{:.3}\t{:.3}",
            key.group,
            key.workload,
            measurement.mean_ns,
            measurement.ci95_low_ns,
            measurement.ci95_high_ns
        )
        .expect("write to string");
    }
    Ok(output)
}

fn latest_archived_baseline(root: &Path) -> Result<PathBuf, PerformanceThresholdError> {
    let baseline_dir = root.join(BASELINE_RELATIVE_DIR);
    let entries = fs::read_dir(&baseline_dir).map_err(|source| {
        PerformanceThresholdError::ReadBaselineDir {
            path: baseline_dir.clone(),
            source,
        }
    })?;
    let mut candidates = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().and_then(|extension| extension.to_str()) == Some("tsv"))
        .collect::<Vec<_>>();
    candidates.sort();
    candidates
        .pop()
        .ok_or(PerformanceThresholdError::NoArchivedBaselines(baseline_dir))
}

fn compare_performance_summaries(
    baseline_path: &Path,
    candidate_path: &Path,
    max_regression_pct: f64,
) -> Result<PerformanceThresholdReport, PerformanceThresholdError> {
    let baseline = parse_performance_summary(baseline_path)?;
    let candidate = parse_performance_summary(candidate_path)?;
    validate_matching_workloads(&baseline, &candidate)?;

    let mut regressions = Vec::new();
    for (key, baseline_measurement) in &baseline.workloads {
        let candidate_measurement = &candidate.workloads[key];
        let delta_pct = ((candidate_measurement.mean_ns - baseline_measurement.mean_ns)
            / baseline_measurement.mean_ns)
            * 100.0;
        if delta_pct > max_regression_pct {
            regressions.push(PerformanceRegression {
                group: key.group.clone(),
                workload: key.workload.clone(),
                baseline_mean_ns: baseline_measurement.mean_ns,
                candidate_mean_ns: candidate_measurement.mean_ns,
                delta_pct,
            });
        }
    }

    Ok(PerformanceThresholdReport {
        baseline_path: baseline.path,
        candidate_path: candidate.path,
        max_regression_pct,
        compared_workloads: baseline.workloads.len(),
        regressions,
    })
}

fn validate_matching_workloads(
    baseline: &PerformanceSummary,
    candidate: &PerformanceSummary,
) -> Result<(), PerformanceThresholdError> {
    for key in baseline.workloads.keys() {
        if !candidate.workloads.contains_key(key) {
            return Err(PerformanceThresholdError::WorkloadMismatch(format!(
                "candidate is missing workload {}/{}",
                key.group, key.workload
            )));
        }
    }
    for key in candidate.workloads.keys() {
        if !baseline.workloads.contains_key(key) {
            return Err(PerformanceThresholdError::WorkloadMismatch(format!(
                "candidate has extra workload {}/{}",
                key.group, key.workload
            )));
        }
    }
    Ok(())
}

#[derive(Debug, Clone)]
struct PerformanceSummary {
    path: PathBuf,
    workloads: BTreeMap<WorkloadKey, WorkloadMeasurement>,
}

#[derive(Debug, Clone, PartialEq)]
struct WorkloadMeasurement {
    mean_ns: f64,
    ci95_low_ns: f64,
    ci95_high_ns: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct WorkloadKey {
    group: String,
    workload: String,
}

fn parse_performance_summary(path: &Path) -> Result<PerformanceSummary, PerformanceThresholdError> {
    let contents =
        fs::read_to_string(path).map_err(|source| PerformanceThresholdError::ReadSummary {
            path: path.to_path_buf(),
            source,
        })?;
    let mut saw_header = false;
    let mut workloads = BTreeMap::new();

    for (index, line) in contents.lines().enumerate() {
        let line_number = index + 1;
        let line = line.trim_end();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if !saw_header {
            if line != PERFORMANCE_SUMMARY_HEADER {
                return invalid_summary(
                    path,
                    format!("line {line_number}: expected header {PERFORMANCE_SUMMARY_HEADER:?}"),
                );
            }
            saw_header = true;
            continue;
        }

        let fields = line.split('\t').collect::<Vec<_>>();
        if fields.len() != 5 {
            return invalid_summary(
                path,
                format!("line {line_number}: expected 5 tab-separated fields"),
            );
        }
        let mean_ns = parse_positive_f64(path, line_number, "mean_ns", fields[2])?;
        let ci95_low_ns = parse_positive_f64(path, line_number, "ci95_low_ns", fields[3])?;
        let ci95_high_ns = parse_positive_f64(path, line_number, "ci95_high_ns", fields[4])?;
        let key = WorkloadKey {
            group: fields[0].to_owned(),
            workload: fields[1].to_owned(),
        };
        if workloads
            .insert(
                key,
                WorkloadMeasurement {
                    mean_ns,
                    ci95_low_ns,
                    ci95_high_ns,
                },
            )
            .is_some()
        {
            return invalid_summary(path, format!("line {line_number}: duplicate workload row"));
        }
    }

    if !saw_header {
        return invalid_summary(path, "missing performance summary header");
    }
    if workloads.is_empty() {
        return invalid_summary(path, "performance summary has no workload rows");
    }

    Ok(PerformanceSummary {
        path: path.to_path_buf(),
        workloads,
    })
}

fn criterion_workload_key(
    criterion_dir: &Path,
    estimate_path: &Path,
) -> Result<WorkloadKey, PerformanceThresholdError> {
    let relative = estimate_path.strip_prefix(criterion_dir).map_err(|_| {
        PerformanceThresholdError::InvalidCriterionEstimate {
            path: estimate_path.to_path_buf(),
            message: "estimate is not below Criterion directory".to_owned(),
        }
    })?;
    let components = relative
        .components()
        .map(|component| component.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    if components.len() < 4
        || components[components.len() - 2] != "new"
        || components[components.len() - 1] != "estimates.json"
    {
        return Err(PerformanceThresholdError::InvalidCriterionEstimate {
            path: estimate_path.to_path_buf(),
            message: "expected <group>/<workload>/new/estimates.json".to_owned(),
        });
    }
    let group = components[0].clone();
    let workload = normalize_workload_key(&components[1..components.len() - 2].join("_"));
    if group.is_empty() || workload.is_empty() {
        return Err(PerformanceThresholdError::InvalidCriterionEstimate {
            path: estimate_path.to_path_buf(),
            message: "empty Criterion group or workload".to_owned(),
        });
    }
    Ok(WorkloadKey { group, workload })
}

fn normalize_workload_key(raw: &str) -> String {
    raw.chars()
        .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '_' })
        .collect::<String>()
        .split('_')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("_")
}

fn parse_criterion_estimate(path: &Path) -> Result<WorkloadMeasurement, PerformanceThresholdError> {
    let contents =
        fs::read_to_string(path).map_err(|source| PerformanceThresholdError::ReadSummary {
            path: path.to_path_buf(),
            source,
        })?;
    let json = serde_json::from_str::<JsonValue>(&contents).map_err(|error| {
        PerformanceThresholdError::InvalidCriterionEstimate {
            path: path.to_path_buf(),
            message: error.to_string(),
        }
    })?;
    let mean = json
        .get("mean")
        .ok_or_else(|| invalid_criterion_estimate_error(path, "missing mean estimate"))?;
    let interval = mean
        .get("confidence_interval")
        .ok_or_else(|| invalid_criterion_estimate_error(path, "missing confidence interval"))?;
    Ok(WorkloadMeasurement {
        mean_ns: json_positive_f64(path, mean, "point_estimate")?,
        ci95_low_ns: json_positive_f64(path, interval, "lower_bound")?,
        ci95_high_ns: json_positive_f64(path, interval, "upper_bound")?,
    })
}

fn json_positive_f64(
    path: &Path,
    object: &JsonValue,
    field: &str,
) -> Result<f64, PerformanceThresholdError> {
    let value = object
        .get(field)
        .and_then(JsonValue::as_f64)
        .ok_or_else(|| {
            invalid_criterion_estimate_error(path, format!("missing numeric {field}"))
        })?;
    if value <= 0.0 || !value.is_finite() {
        return Err(invalid_criterion_estimate_error(
            path,
            format!("{field} must be finite and positive"),
        ));
    }
    Ok(value)
}

fn invalid_criterion_estimate_error(
    path: &Path,
    message: impl Into<String>,
) -> PerformanceThresholdError {
    PerformanceThresholdError::InvalidCriterionEstimate {
        path: path.to_path_buf(),
        message: message.into(),
    }
}

fn parse_positive_f64(
    path: &Path,
    line_number: usize,
    field: &str,
    raw: &str,
) -> Result<f64, PerformanceThresholdError> {
    let value = raw
        .parse::<f64>()
        .map_err(|_| PerformanceThresholdError::InvalidSummary {
            path: path.to_path_buf(),
            message: format!("line {line_number}: {field} is not a number"),
        })?;
    if value <= 0.0 || !value.is_finite() {
        return invalid_summary(
            path,
            format!("line {line_number}: {field} must be finite and positive"),
        );
    }
    Ok(value)
}

fn invalid_summary<T>(
    path: &Path,
    message: impl Into<String>,
) -> Result<T, PerformanceThresholdError> {
    Err(PerformanceThresholdError::InvalidSummary {
        path: path.to_path_buf(),
        message: message.into(),
    })
}
