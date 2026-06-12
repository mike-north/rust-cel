//! Cross-process stdio harness for the CEL conformance service.
//!
//! This binary is intentionally small: it accepts a single method name
//! (`parse`, `check`, or `eval`), reads the corresponding protobuf request
//! bytes from stdin, and writes the protobuf response bytes to stdout. It gives
//! upstream-style drivers a process boundary before the project commits to a
//! network transport.

use std::io::{Read, Write};
use std::process::ExitCode;

use cel::EvalOptions;
use cel_conformance::{pb, NativeConformanceService};
use protobuf::Message;

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::from(2)
        }
    }
}

fn run() -> Result<(), String> {
    let method = std::env::args()
        .nth(1)
        .ok_or_else(|| "usage: cel-conformance-stdio <parse|check|eval>".to_owned())?;
    let mut request = Vec::new();
    std::io::stdin()
        .read_to_end(&mut request)
        .map_err(|error| format!("failed to read protobuf request from stdin: {error}"))?;

    // This binary handles requests from untrusted drivers across a process
    // boundary, so apply the fully bounded resource preset rather than the
    // library's unbounded `EvalOptions::default()`. The always-on parser and
    // evaluator recursion-depth limits guard the stack regardless; the preset
    // additionally bounds steps, cost, and comprehension iterations.
    let service = NativeConformanceService::new().with_eval_options(EvalOptions::hardened());
    let response = match method.as_str() {
        "parse" => handle_parse(&service, &request)?,
        "check" => handle_check(&service, &request)?,
        "eval" => handle_eval(&service, &request)?,
        other => return Err(format!("unknown conformance stdio method {other:?}")),
    };
    std::io::stdout()
        .write_all(&response)
        .map_err(|error| format!("failed to write protobuf response to stdout: {error}"))
}

fn handle_parse(service: &NativeConformanceService, request: &[u8]) -> Result<Vec<u8>, String> {
    let request = pb::conformance_service::ParseRequest::parse_from_bytes(request)
        .map_err(|error| format!("invalid ParseRequest protobuf: {error}"))?;
    service
        .parse(request)
        .write_to_bytes()
        .map_err(|error| format!("failed to encode ParseResponse protobuf: {error}"))
}

fn handle_check(service: &NativeConformanceService, request: &[u8]) -> Result<Vec<u8>, String> {
    let request = pb::conformance_service::CheckRequest::parse_from_bytes(request)
        .map_err(|error| format!("invalid CheckRequest protobuf: {error}"))?;
    service
        .check(request)
        .write_to_bytes()
        .map_err(|error| format!("failed to encode CheckResponse protobuf: {error}"))
}

fn handle_eval(service: &NativeConformanceService, request: &[u8]) -> Result<Vec<u8>, String> {
    let request = pb::conformance_service::EvalRequest::parse_from_bytes(request)
        .map_err(|error| format!("invalid EvalRequest protobuf: {error}"))?;
    service
        .eval(request)
        .write_to_bytes()
        .map_err(|error| format!("failed to encode EvalResponse protobuf: {error}"))
}
