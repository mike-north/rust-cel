# Conflict Log

## Conflicts Found

| Conflict | Sources | Why it matters | Current handling | Human review needed |
|---|---|---|---|---|
| `rust-cel` README describes the workspace as focused on corpus/manifest/matcher/audit before parser/checker/evaluator implementation, but the current tree contains a parser and evaluator slices. | `/Users/mnorth/.codex/worktrees/c369/rust-cel/README.md`; `/Users/mnorth/.codex/worktrees/c369/rust-cel/crates/cel/src/parser.rs`; `/Users/mnorth/.codex/worktrees/c369/rust-cel/crates/cel/src/eval.rs` | Roadmap inputs should not understate current implementation progress. | Treat README as stale on this point; treat source and conformance audit as authoritative current state. | Confirm whether README should be updated later as a separate docs cleanup. |
| Reference implementations expose richer capability envelopes than current `rust-cel`. | `cel-go` `Program`/interpreter files; `cel-java` runtime API; `cel-cpp` evaluator/builder files; current `rust-cel` API and evaluator. | This is a gap, not necessarily a contradiction, but it affects architecture planning. | Record as capability gap and roadmap input. | Confirm desired compatibility priority: Go-like API first, C++ performance core first, or balanced. |

## Non-Conflicts Checked

| Item | Evidence | Result |
|---|---|---|
| Vendored `cel-spec` pin vs local `cel-spec` repo | `rust-cel` audit reports `upstream_commit_mismatch: false`; both roots are at `40e3bde`. | No conflict. |
| Current manifest coverage vs upstream corpus | Audit reports 0 missing, stale, duplicate, unreasoned, and missing-source entries. | No manifest drift conflict. |
| Project-room source-copy policy | User clarified they do not want literal source copies. | Room is pointer-only; `00_originals/README.md` documents this deviation. |
