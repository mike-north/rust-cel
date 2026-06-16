# PR 51 — benches

- **Branch:** `pr/51-benches`
- **Stacked on:** `pr/26-eval-scaffold`
- **Phase:** P8
- **Stack depth:** 5
- **Additional dependencies:** -
- **Estimated reviewable lines:** 167
- **Conformance cluster lit:** -

## Scope
criterion conformance_baselines benches + archived baselines.

## Acceptance
- Builds green; `fmt`/`clippy -D warnings`/`test` pass.
- Reviewable diff (excl. generated/data/docs) within size budget (target 600, cap 1000).
- If a cluster is listed, this PR flips those `conformance/manifest.toml` entries from `unsupported` to `pass`, validated by `xtask conformance-audit`.
