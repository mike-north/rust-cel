//! Builds, spawns, and drives the cel-go shim (`tools/diffharness/go`).
//!
//! The shim speaks newline-delimited JSON over stdio: one request object per
//! line in, one response object per line out (see its package comment and
//! `tools/diffharness/README.md`). This module owns its lifecycle: it locates
//! `go`, builds the binary on demand into `target/diffharness/`, caches the
//! build for the process lifetime, spawns it, and exposes a blocking
//! request/response call used once per expression.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use serde::{Deserialize, Serialize};
use serde_json::Value as Json;

/// One request line sent to the shim.
#[derive(Debug, Serialize)]
struct Request<'a> {
    /// Control op (`"shutdown"`), when present.
    #[serde(skip_serializing_if = "Option::is_none")]
    op: Option<&'a str>,
    /// The CEL expression to evaluate.
    expr: &'a str,
}

/// One response line received from the shim. Exactly one of `value` / `message`
/// is meaningful depending on `outcome`.
#[derive(Debug, Deserialize)]
pub struct CelGoResponse {
    /// One of `result`, `parse_error`, `check_error`, `eval_error`.
    pub outcome: String,
    /// Tagged-JSON value, present when `outcome == "result"`.
    #[serde(default)]
    pub value: Option<Json>,
    /// Human-readable diagnostic, present for the error outcomes.
    #[serde(default)]
    pub message: Option<String>,
}

/// Errors from building or driving the cel-go shim.
#[derive(Debug)]
pub enum CelGoError {
    /// The `go` toolchain could not be located or executed.
    GoUnavailable(String),
    /// `go build` failed.
    Build(String),
    /// Spawning the built binary failed.
    Spawn(String),
    /// An I/O error while exchanging NDJSON with the shim.
    Io(String),
    /// The shim emitted a line that was not a valid response object.
    Protocol(String),
}

impl std::fmt::Display for CelGoError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CelGoError::GoUnavailable(m) => write!(
                f,
                "the Go toolchain is required to run the diff harness but was not usable: {m}\n\
                 install Go (https://go.dev/dl/) or set GO to its path, then re-run"
            ),
            CelGoError::Build(m) => write!(f, "failed to build the cel-go shim: {m}"),
            CelGoError::Spawn(m) => write!(f, "failed to spawn the cel-go shim: {m}"),
            CelGoError::Io(m) => write!(f, "cel-go shim I/O error: {m}"),
            CelGoError::Protocol(m) => write!(f, "cel-go shim protocol error: {m}"),
        }
    }
}

impl std::error::Error for CelGoError {}

/// A live cel-go shim subprocess that evaluates one expression per call.
pub struct CelGoShim {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    line_buf: String,
}

impl CelGoShim {
    /// Builds the shim on demand and spawns it.
    ///
    /// `workspace_root` is the repository root; the Go module lives at
    /// `tools/diffharness/go` and the binary is cached at
    /// `target/diffharness/celgo-diff`.
    pub fn build_and_spawn(workspace_root: &Path) -> Result<Self, CelGoError> {
        let binary = build_shim(workspace_root)?;
        let mut child = Command::new(&binary)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|e| CelGoError::Spawn(format!("{}: {e}", binary.display())))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| CelGoError::Spawn("child stdin was not piped".to_owned()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| CelGoError::Spawn("child stdout was not piped".to_owned()))?;
        Ok(Self {
            child,
            stdin,
            stdout: BufReader::new(stdout),
            line_buf: String::new(),
        })
    }

    /// Evaluates a single expression, returning the shim's structured response.
    pub fn eval(&mut self, expr: &str) -> Result<CelGoResponse, CelGoError> {
        let request = Request { op: None, expr };
        let mut line = serde_json::to_string(&request)
            .map_err(|e| CelGoError::Protocol(format!("serialize request: {e}")))?;
        line.push('\n');
        self.stdin
            .write_all(line.as_bytes())
            .map_err(|e| CelGoError::Io(format!("write request: {e}")))?;
        self.stdin
            .flush()
            .map_err(|e| CelGoError::Io(format!("flush request: {e}")))?;

        self.line_buf.clear();
        let read = self
            .stdout
            .read_line(&mut self.line_buf)
            .map_err(|e| CelGoError::Io(format!("read response: {e}")))?;
        if read == 0 {
            return Err(CelGoError::Protocol(
                "cel-go shim closed stdout before responding (it may have crashed)".to_owned(),
            ));
        }
        serde_json::from_str::<CelGoResponse>(self.line_buf.trim_end())
            .map_err(|e| CelGoError::Protocol(format!("parse response {:?}: {e}", self.line_buf)))
    }

    /// Sends the cooperative shutdown op and waits for the child to exit.
    pub fn shutdown(mut self) -> Result<(), CelGoError> {
        let request = Request {
            op: Some("shutdown"),
            expr: "",
        };
        if let Ok(mut line) = serde_json::to_string(&request) {
            line.push('\n');
            // Best-effort: if the child already exited, ignore the broken pipe.
            let _ = self.stdin.write_all(line.as_bytes());
            let _ = self.stdin.flush();
        }
        // Dropping stdin signals EOF, which also terminates the shim's loop.
        drop(self.stdin);
        self.child
            .wait()
            .map_err(|e| CelGoError::Io(format!("wait for shim exit: {e}")))?;
        Ok(())
    }
}

/// Resolves the `go` executable, honoring a `GO` env override and falling back
/// to the homebrew path used by this environment, then `PATH`.
fn resolve_go() -> Result<PathBuf, CelGoError> {
    if let Ok(explicit) = std::env::var("GO") {
        let path = PathBuf::from(explicit);
        if path.exists() {
            return Ok(path);
        }
    }
    // Common macOS homebrew location, then bare `go` resolved via PATH.
    let homebrew = PathBuf::from("/opt/homebrew/bin/go");
    if homebrew.exists() {
        return Ok(homebrew);
    }
    // Probe a bare `go` to confirm it is on PATH before committing to it.
    match Command::new("go").arg("version").output() {
        Ok(output) if output.status.success() => Ok(PathBuf::from("go")),
        Ok(output) => Err(CelGoError::GoUnavailable(format!(
            "`go version` exited with {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        ))),
        Err(e) => Err(CelGoError::GoUnavailable(format!(
            "could not execute `go`: {e}"
        ))),
    }
}

/// Builds the shim binary into `target/diffharness/` and returns its path.
fn build_shim(workspace_root: &Path) -> Result<PathBuf, CelGoError> {
    let go = resolve_go()?;
    let module_dir = workspace_root.join("tools/diffharness/go");
    if !module_dir.join("main.go").exists() {
        return Err(CelGoError::Build(format!(
            "cel-go shim source not found at {}",
            module_dir.display()
        )));
    }
    let out_dir = workspace_root.join("target/diffharness");
    std::fs::create_dir_all(&out_dir)
        .map_err(|e| CelGoError::Build(format!("create {}: {e}", out_dir.display())))?;
    let binary = out_dir.join("celgo-diff");

    let output = Command::new(&go)
        .current_dir(&module_dir)
        .arg("build")
        .arg("-o")
        .arg(&binary)
        .arg(".")
        .output()
        .map_err(|e| CelGoError::Build(format!("invoke `go build`: {e}")))?;
    if !output.status.success() {
        return Err(CelGoError::Build(format!(
            "`go build` exited with {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(binary)
}
