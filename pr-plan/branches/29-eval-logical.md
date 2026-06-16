# PR 29 — eval-logical

- **Branch:** `pr/29-eval-logical`
- **Stacked on:** `pr/26-eval-scaffold`
- **Phase:** P6
- **Stack depth:** 5
- **Additional dependencies:** -
- **Estimated reviewable lines:** ~260
- **Conformance cluster lit:** logic

## Scope
logical and/or/not short-circuit + errors-as-values.

## Acceptance
- Builds green; `fmt`/`clippy -D warnings`/`test` pass.
- Reviewable diff (excl. generated/data/docs) within size budget (target 600, cap 1000).
- If a cluster is listed, this PR flips those `conformance/manifest.toml` entries from `unsupported` to `pass`, validated by `xtask conformance-audit`.
