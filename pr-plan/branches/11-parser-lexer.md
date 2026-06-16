# PR 11 — parser-lexer

- **Branch:** `pr/11-parser-lexer`
- **Stacked on:** `pr/05-ast`
- **Phase:** P2
- **Stack depth:** 2
- **Additional dependencies:** -
- **Estimated reviewable lines:** ~540
- **Conformance cluster lit:** parser

## Scope
src/parser.rs lexer/token layer.

## Acceptance
- Builds green; `fmt`/`clippy -D warnings`/`test` pass.
- Reviewable diff (excl. generated/data/docs) within size budget (target 600, cap 1000).
- If a cluster is listed, this PR flips those `conformance/manifest.toml` entries from `unsupported` to `pass`, validated by `xtask conformance-audit`.
