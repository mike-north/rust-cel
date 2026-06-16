# PR 12 — parser-expr

- **Branch:** `pr/12-parser-expr`
- **Stacked on:** `pr/11-parser-lexer`
- **Phase:** P2
- **Stack depth:** 3
- **Additional dependencies:** -
- **Estimated reviewable lines:** ~600
- **Conformance cluster lit:** parser

## Scope
src/parser.rs expression grammar.

## Acceptance
- Builds green; `fmt`/`clippy -D warnings`/`test` pass.
- Reviewable diff (excl. generated/data/docs) within size budget (target 600, cap 1000).
- If a cluster is listed, this PR flips those `conformance/manifest.toml` entries from `unsupported` to `pass`, validated by `xtask conformance-audit`.
