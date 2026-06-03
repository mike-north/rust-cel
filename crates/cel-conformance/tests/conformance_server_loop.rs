//! Integration test for the persistent length-prefixed stdio conformance server.
//!
//! Two scenarios are exercised:
//!   1. Multiple requests of the same method handled by one long-lived process
//!      (proving the multi-request-per-process loop).
//!   2. A Parse → Check → Eval pipeline, where each phase spawns its own
//!      single-method process (each binary instance handles exactly one method
//!      type), threading the AST through the framed protocol.
//!
//! Protocol: each message is framed with a 4-byte big-endian u32 length prefix
//! followed by that many protobuf-encoded bytes. Responses follow the same
//! framing.

use std::io::{Read, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use cel_conformance::pb;
use protobuf::Message;

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[test]
fn server_handles_multiple_parse_requests_per_process() {
    let mut child = spawn_server("parse");
    let (stdin, stdout) = pipes(&mut child);
    let mut session = Session { stdin, stdout };

    // Round-trip 1: valid expression "1 + 2"
    let mut req1 = pb::conformance_service::ParseRequest::new();
    req1.cel_source = "1 + 2".to_owned();
    req1.source_location = "server_loop_parse_1".to_owned();
    let resp1 =
        pb::conformance_service::ParseResponse::parse_from_bytes(&session.round_trip(&req1))
            .expect("round-trip 1: ParseResponse decodes");
    assert!(
        resp1.issues.is_none(),
        "round-trip 1 should have no issues: {resp1:?}"
    );
    assert!(
        resp1.parsed_expr.is_some(),
        "round-trip 1 should have a parsed_expr"
    );

    // Round-trip 2: another valid expression "x > 0"
    let mut req2 = pb::conformance_service::ParseRequest::new();
    req2.cel_source = "x > 0".to_owned();
    req2.source_location = "server_loop_parse_2".to_owned();
    let resp2 =
        pb::conformance_service::ParseResponse::parse_from_bytes(&session.round_trip(&req2))
            .expect("round-trip 2: ParseResponse decodes");
    assert!(
        resp2.issues.is_none(),
        "round-trip 2 should have no issues: {resp2:?}"
    );
    assert!(
        resp2.parsed_expr.is_some(),
        "round-trip 2 should have a parsed_expr"
    );

    // Round-trip 3: expression with a syntax error — service returns issues,
    // not a process crash.
    let mut req3 = pb::conformance_service::ParseRequest::new();
    req3.cel_source = "!!!".to_owned();
    req3.source_location = "server_loop_parse_3".to_owned();
    let resp3 =
        pb::conformance_service::ParseResponse::parse_from_bytes(&session.round_trip(&req3))
            .expect("round-trip 3: ParseResponse decodes");
    assert!(
        resp3.issues.is_some(),
        "round-trip 3: parse error should produce issues, got: {resp3:?}"
    );

    // Close stdin and verify clean exit.
    drop(session);
    let status = child.wait().expect("server exits cleanly");
    assert!(
        status.success(),
        "server should exit 0 on stdin EOF: {status}"
    );
}

#[test]
fn server_threads_parse_check_eval_pipeline_across_processes() {
    // This test exercises three different method binaries (one parse process,
    // one check process, one eval process) in sequence — each binary instance
    // handles exactly one method type, and the AST is threaded between them.

    // --- Parse phase: build parsed_expr ---
    let parsed_expr = {
        let mut child = spawn_server("parse");
        let (stdin, stdout) = pipes(&mut child);
        let mut session = Session { stdin, stdout };

        let mut req = pb::conformance_service::ParseRequest::new();
        req.cel_source = "1 + 2".to_owned();
        req.source_location = "server_loop_pce_parse".to_owned();
        let resp =
            pb::conformance_service::ParseResponse::parse_from_bytes(&session.round_trip(&req))
                .expect("parse round-trip decodes");
        assert!(resp.issues.is_none(), "parse should succeed: {resp:?}");
        drop(session);
        let status = child.wait().expect("parse server exits");
        assert!(
            status.success(),
            "parse server should exit 0 on stdin EOF: {status}"
        );
        // MessageField<T> clones as-is; the check request accepts the full field.
        resp.parsed_expr
    };

    // --- Check phase: build checked_expr ---
    let checked_expr = {
        let mut child = spawn_server("check");
        let (stdin, stdout) = pipes(&mut child);
        let mut session = Session { stdin, stdout };

        let mut req = pb::conformance_service::CheckRequest::new();
        req.parsed_expr = parsed_expr;
        let resp =
            pb::conformance_service::CheckResponse::parse_from_bytes(&session.round_trip(&req))
                .expect("check round-trip decodes");
        assert!(resp.issues.is_none(), "check should succeed: {resp:?}");
        drop(session);
        let status = child.wait().expect("check server exits");
        assert!(
            status.success(),
            "check server should exit 0 on stdin EOF: {status}"
        );
        resp.checked_expr
            .as_ref()
            .expect("checked_expr present")
            .clone()
    };

    // --- Eval phase: verify the result ---
    {
        let mut child = spawn_server("eval");
        let (stdin, stdout) = pipes(&mut child);
        let mut session = Session { stdin, stdout };

        let mut req = pb::conformance_service::EvalRequest::new();
        req.set_checked_expr(checked_expr);
        let resp =
            pb::conformance_service::EvalResponse::parse_from_bytes(&session.round_trip(&req))
                .expect("eval round-trip decodes");
        assert!(resp.issues.is_none(), "eval should succeed: {resp:?}");
        assert_eq!(
            resp.result.value().int64_value(),
            3,
            "1 + 2 should evaluate to 3"
        );
        drop(session);
        let status = child.wait().expect("eval server exits");
        assert!(
            status.success(),
            "eval server should exit 0 on stdin EOF: {status}"
        );
    }
}

#[test]
fn server_rejects_oversized_frame_without_allocating() {
    // Regression guard: the 4-byte length prefix is untrusted. A frame length
    // larger than MAX_FRAME_BYTES (64 MiB) must be rejected before the server
    // allocates a buffer of that size, otherwise a single malicious prefix
    // (e.g. 0xFFFFFFFF ≈ 4 GiB) drives an out-of-memory denial of service.
    let mut child = spawn_server("parse");
    let mut stdin = child.stdin.take().expect("server stdin");

    // Advertise a frame far larger than the 64 MiB cap, then drop stdin. We do
    // NOT send a body — the server must bail out at the length check, never
    // blocking on (or allocating for) the promised payload.
    let oversized: u32 = 0xFFFF_FFFF; // ~4 GiB
    stdin
        .write_all(&oversized.to_be_bytes())
        .expect("write oversized length prefix");
    stdin.flush().expect("flush stdin");
    drop(stdin);

    let status = child.wait().expect("server exits");
    assert!(
        !status.success(),
        "server should reject an oversized frame with a nonzero exit, got: {status}"
    );
    assert_eq!(
        status.code(),
        Some(2),
        "oversized-frame rejection should use the protocol error exit code 2: {status}"
    );
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn spawn_server(method: &str) -> Child {
    let harness = std::env::var("CARGO_BIN_EXE_cel-conformance-server")
        .expect("cel-conformance-server binary target is built by cargo test");
    Command::new(harness)
        .arg(method)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn conformance server")
}

fn pipes(child: &mut Child) -> (ChildStdin, ChildStdout) {
    let stdin = child.stdin.take().expect("server stdin");
    let stdout = child.stdout.take().expect("server stdout");
    (stdin, stdout)
}

struct Session {
    stdin: ChildStdin,
    stdout: ChildStdout,
}

impl Session {
    /// Writes one framed request and reads one framed response.
    fn round_trip<M: Message>(&mut self, request: &M) -> Vec<u8> {
        let body = request.write_to_bytes().expect("request serializes");
        let len = u32::try_from(body.len()).expect("request fits in u32");
        self.stdin
            .write_all(&len.to_be_bytes())
            .expect("write length prefix");
        self.stdin.write_all(&body).expect("write request body");
        self.stdin.flush().expect("flush stdin");

        // Read the response length prefix.
        let mut len_buf = [0u8; 4];
        self.stdout
            .read_exact(&mut len_buf)
            .expect("read response length prefix");
        let resp_len = u32::from_be_bytes(len_buf) as usize;

        // Read the response body.
        let mut resp_buf = vec![0u8; resp_len];
        self.stdout
            .read_exact(&mut resp_buf)
            .expect("read response body");
        resp_buf
    }
}
