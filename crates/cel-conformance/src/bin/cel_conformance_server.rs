//! Persistent length-prefixed stdio conformance server.
//!
//! This binary runs a multi-request loop over `NativeConformanceService`. Each
//! request is framed with a 4-byte big-endian length prefix. The method name
//! (`parse`, `check`, or `eval`) is passed as the first command-line argument
//! and applies to every request in the session.
//!
//! Protocol (per message):
//!   read 4-byte big-endian u32  → N bytes of request body
//!   write 4-byte big-endian u32 → N bytes of response body
//!   flush stdout
//!
//! On stdin EOF at the start of a length prefix the server exits cleanly (0).
//! Any other IO error or malformed message exits with code 2.

use std::io::{Read, Write};
use std::process::ExitCode;

use cel::EvalOptions;
use cel_conformance::{pb, NativeConformanceService};
use protobuf::Message;

/// Upper bound on a single request frame (64 MiB). The length prefix is
/// attacker-controlled, so we reject oversized frames before allocating to
/// avoid an out-of-memory denial of service. Conformance requests are tiny
/// (expressions plus small type-env/binding metadata), so this is generous.
const MAX_FRAME_BYTES: usize = 64 * 1024 * 1024;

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
        .ok_or_else(|| "usage: cel-conformance-server <parse|check|eval>".to_owned())?;
    // This server accepts framed requests from untrusted drivers, so apply the
    // fully bounded resource preset instead of the library's unbounded
    // `EvalOptions::default()`. The always-on parser and evaluator
    // recursion-depth limits guard the native stack regardless; the preset
    // additionally bounds evaluation steps, cost, and comprehension iterations.
    let service = NativeConformanceService::new().with_eval_options(EvalOptions::hardened());
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut stdin = stdin.lock();
    let mut stdout = stdout.lock();

    loop {
        // Read the 4-byte big-endian length prefix.
        let mut len_buf = [0u8; 4];
        match stdin.read(&mut len_buf[..1]) {
            Ok(0) => return Ok(()), // clean EOF
            Ok(_) => {}
            Err(error) => return Err(format!("failed to read length prefix byte 0: {error}")),
        }
        read_exact(&mut stdin, &mut len_buf[1..4])
            .map_err(|error| format!("failed to read length prefix bytes 1-3: {error}"))?;
        let body_len = u32::from_be_bytes(len_buf) as usize;

        // Reject oversized frames before allocating: the length prefix is
        // untrusted, so a huge value must not drive an unbounded allocation.
        if body_len > MAX_FRAME_BYTES {
            return Err(format!(
                "request frame too large: {body_len} bytes exceeds maximum {MAX_FRAME_BYTES}"
            ));
        }

        // Read the request body.
        let mut request_buf = vec![0u8; body_len];
        read_exact(&mut stdin, &mut request_buf)
            .map_err(|error| format!("failed to read request body ({body_len} bytes): {error}"))?;

        // Dispatch.
        let response = match method.as_str() {
            "parse" => handle_parse(&service, &request_buf)?,
            "check" => handle_check(&service, &request_buf)?,
            "eval" => handle_eval(&service, &request_buf)?,
            other => return Err(format!("unknown conformance server method {other:?}")),
        };

        // Write the 4-byte big-endian length prefix + response body.
        let response_len = u32::try_from(response.len())
            .map_err(|_| format!("response too large: {} bytes", response.len()))?;
        stdout
            .write_all(&response_len.to_be_bytes())
            .map_err(|error| format!("failed to write response length prefix: {error}"))?;
        stdout
            .write_all(&response)
            .map_err(|error| format!("failed to write response body: {error}"))?;
        stdout
            .flush()
            .map_err(|error| format!("failed to flush stdout: {error}"))?;
    }
}

/// Reads exactly `buf.len()` bytes from `reader`, returning an error on short
/// reads or IO errors.
fn read_exact<R: Read>(reader: &mut R, buf: &mut [u8]) -> Result<(), std::io::Error> {
    let mut offset = 0;
    while offset < buf.len() {
        let n = reader.read(&mut buf[offset..])?;
        if n == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "unexpected EOF while reading framed message",
            ));
        }
        offset += n;
    }
    Ok(())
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
