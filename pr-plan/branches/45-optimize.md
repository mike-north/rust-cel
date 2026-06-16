# PR 45 — optimize

- **Branch:** `pr/45-optimize`
- **Stacked on:** `pr/26-eval-scaffold`
- **Phase:** P7
- **Stack depth:** 5
- **Additional dependencies:** 05
- **Estimated reviewable lines:** 434
- **Conformance cluster lit:** -

## Scope
src/optimize/ constant folding + optimizer tests.

## Acceptance
- Builds green; `fmt`/`clippy -D warnings`/`test` pass.
- Reviewable diff (excl. generated/data/docs) within size budget (target 600, cap 1000).
- If a cluster is listed, this PR flips those `conformance/manifest.toml` entries from `unsupported` to `pass`, validated by `xtask conformance-audit`.
