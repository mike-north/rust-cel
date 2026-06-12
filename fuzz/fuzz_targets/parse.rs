//! Fuzz target for the CEL parser.
//!
//! Feeds arbitrary UTF-8 input into the public parse entry point
//! (`cel::Env::parse`). The parser is expected to either return an `Ok(ast)` or
//! a recoverable `Err(_)` for *any* input — it must never panic, abort, or
//! overflow the stack. This target asserts nothing about the result; the
//! libFuzzer harness treats any crash as a finding.
//!
//! Deeply nested input (e.g. many `(` or `[`) is bounded: the parser caps
//! recursion depth (`DEFAULT_MAX_PARSE_RECURSION_DEPTH`) and returns a
//! recoverable parse error instead of recursing without limit. The target is
//! therefore expected to run cleanly; any stack overflow the fuzzer finds is a
//! real bug to report, not an expected limitation.

#![no_main]

use libfuzzer_sys::fuzz_target;
use std::sync::OnceLock;

use cel::Env;

/// A single default environment, built once and reused across iterations.
/// `Env::parse` takes `&self` and does not depend on per-call mutable state, so
/// sharing one environment keeps each iteration cheap.
fn env() -> &'static Env {
    static ENV: OnceLock<Env> = OnceLock::new();
    ENV.get_or_init(Env::default)
}

fuzz_target!(|data: &[u8]| {
    // The parser operates on text. Reject non-UTF-8 inputs rather than lossily
    // converting, so the corpus stays representative of real CEL source.
    if let Ok(source) = std::str::from_utf8(data) {
        // Discard the result: success and recoverable parse errors are both
        // acceptable. Only a panic/abort/stack-overflow is a finding.
        let _ = env().parse(source);
    }
});
