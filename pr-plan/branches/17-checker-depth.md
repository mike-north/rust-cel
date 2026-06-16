# PR 17 — checker-depth

- **Branch:** `pr/17-checker-depth`
- **Stacked on:** `pr/05-ast`
- **Phase:** P4
- **Stack depth:** 2
- **Additional dependencies:** -
- **Estimated reviewable lines:** 152
- **Conformance cluster lit:** -

## Scope
src/checker/depth.rs AST depth guard.

## Acceptance
- Builds green; `fmt`/`clippy -D warnings`/`test` pass.
- Reviewable diff (excl. generated/data/docs) within size budget (target 600, cap 1000).
- If a cluster is listed, this PR flips those `conformance/manifest.toml` entries from `unsupported` to `pass`, validated by `xtask conformance-audit`.
