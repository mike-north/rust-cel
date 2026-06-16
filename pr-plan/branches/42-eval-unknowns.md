# PR 42 — eval-unknowns

- **Branch:** `pr/42-eval-unknowns`
- **Stacked on:** `pr/26-eval-scaffold`
- **Phase:** P6
- **Stack depth:** 5
- **Additional dependencies:** -
- **Estimated reviewable lines:** ~600
- **Conformance cluster lit:** -

## Scope
unknowns/residuals + unknowns_residuals tests.

## Acceptance
- Builds green; `fmt`/`clippy -D warnings`/`test` pass.
- Reviewable diff (excl. generated/data/docs) within size budget (target 600, cap 1000).
- If a cluster is listed, this PR flips those `conformance/manifest.toml` entries from `unsupported` to `pass`, validated by `xtask conformance-audit`.
