# PR 14 — macros-expand

- **Branch:** `pr/14-macros-expand`
- **Stacked on:** `pr/05-ast`
- **Phase:** P3
- **Stack depth:** 2
- **Additional dependencies:** -
- **Estimated reviewable lines:** ~620
- **Conformance cluster lit:** macros

## Scope
src/macro_expand.rs with macro_registry stub seam.

## Acceptance
- Builds green; `fmt`/`clippy -D warnings`/`test` pass.
- Reviewable diff (excl. generated/data/docs) within size budget (target 600, cap 1000).
- If a cluster is listed, this PR flips those `conformance/manifest.toml` entries from `unsupported` to `pass`, validated by `xtask conformance-audit`.
