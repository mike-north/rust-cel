# PR 16 — cost

- **Branch:** `pr/16-cost`
- **Stacked on:** `pr/05-ast`
- **Phase:** P5
- **Stack depth:** 2
- **Additional dependencies:** 06
- **Estimated reviewable lines:** 307
- **Conformance cluster lit:** -

## Scope
src/cost.rs static cost estimator + cost tests.

## Acceptance
- Builds green; `fmt`/`clippy -D warnings`/`test` pass.
- Reviewable diff (excl. generated/data/docs) within size budget (target 600, cap 1000).
- If a cluster is listed, this PR flips those `conformance/manifest.toml` entries from `unsupported` to `pass`, validated by `xtask conformance-audit`.
