# Duplicate And Version Log

## Summary

No literal source-tree copies are retained in this project room. The room is pointer-only.

## Version Families

| Family | Members | Proposed current / authoritative source | Reasoning | Review needed |
|---|---|---|---|---|
| CEL spec corpus and protos | `/Users/mnorth/Development/cel-spec`; `/Users/mnorth/.codex/worktrees/c369/rust-cel/third_party/cel-spec` | Treat `/Users/mnorth/Development/cel-spec` as the authoritative review source and `rust-cel/third_party/cel-spec` as the implementation pin. | Both are at commit `40e3bde`; `rust-cel` audit reports `upstream_commit_mismatch: false`. The user also stated the `cel-spec` folder matters most. | Confirm this hierarchy before drafting roadmap. |
| CEL language/API behavior across reference implementations | `/Users/mnorth/Development/cel-go`; `/Users/mnorth/Development/cel-java`; `/Users/mnorth/Development/cel-cpp` | No single replacement for `cel-spec`; use these as supporting reference implementations. | They represent implementation choices in different languages, not normative sources. `cel-go` appears most useful for API lifecycle; `cel-cpp` for performance architecture; `cel-java` for runtime/unknown/tracing capability checks. | Confirm whether Go should be the primary API model for Rust. |
| Generated protobuf and conformance data in reference repos | Various generated or vendored protobuf/test files in `cel-go`, `cel-java`, `cel-cpp`, and `cel-spec` | Treat `cel-spec/proto` and `cel-spec/tests/simple/testdata` as authoritative. | Reference repos carry generated or implementation-local projections of the same canonical schemas and test concepts. | Do not resolve schema questions from generated implementation code unless `cel-spec` is unclear. |

## Exact Duplicates

Not exhaustively byte-compared in this first pass. The main known duplicate family is the CEL spec snapshot above; its version relationship is intentional and currently aligned.

## Near Duplicates

The reference implementations contain analogous parser, checker, runtime, conformance, and benchmark structures. They should be treated as comparative sources, not as duplicates to deduplicate.
