use std::io::Write;
use std::process::{Command, Stdio};

use cel_conformance::pb;
use protobuf::Message;

#[test]
fn conformance_stdio_runs_parse_check_eval_across_processes() {
    let mut parse_request = pb::conformance_service::ParseRequest::new();
    parse_request.cel_source = "1 + 2".to_owned();
    parse_request.source_location = "stdio_smoke".to_owned();

    let parse_response = pb::conformance_service::ParseResponse::parse_from_bytes(
        &run_stdio_method("parse", &parse_request),
    )
    .expect("parse response decodes");
    assert!(parse_response.issues.is_none(), "{parse_response:?}");

    let mut check_request = pb::conformance_service::CheckRequest::new();
    check_request.parsed_expr = parse_response.parsed_expr.clone();
    let check_response = pb::conformance_service::CheckResponse::parse_from_bytes(
        &run_stdio_method("check", &check_request),
    )
    .expect("check response decodes");
    assert!(check_response.issues.is_none(), "{check_response:?}");

    let mut eval_request = pb::conformance_service::EvalRequest::new();
    eval_request.set_checked_expr(
        check_response
            .checked_expr
            .as_ref()
            .expect("checked expression")
            .clone(),
    );
    let eval_response = pb::conformance_service::EvalResponse::parse_from_bytes(&run_stdio_method(
        "eval",
        &eval_request,
    ))
    .expect("eval response decodes");
    assert!(eval_response.issues.is_none(), "{eval_response:?}");
    assert_eq!(eval_response.result.value().int64_value(), 3);
}

fn run_stdio_method<M: Message>(method: &str, request: &M) -> Vec<u8> {
    let harness = std::env::var("CARGO_BIN_EXE_cel-conformance-stdio")
        .expect("cel-conformance-stdio binary target is built by cargo test");
    let mut child = Command::new(harness)
        .arg(method)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn conformance stdio harness");

    let mut stdin = child.stdin.take().expect("stdio harness stdin");
    stdin
        .write_all(&request.write_to_bytes().expect("request encodes"))
        .expect("write request to stdio harness");
    drop(stdin);

    let output = child.wait_with_output().expect("wait for stdio harness");
    assert!(
        output.status.success(),
        "stdio harness failed for {method}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}
