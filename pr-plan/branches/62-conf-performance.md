# PR 62 — conf-performance

- **Branch:** `pr/62-conf-performance`
- **Stacked on:** `pr/53-conf-runner-core`
- **Phase:** P10
- **Stack depth:** 6
- **Additional dependencies:** -
- **Estimated reviewable lines:** 524
- **Conformance cluster lit:** -

## Scope
performance.rs + perf baselines.

## Acceptance
- Builds green; `fmt`/`clippy -D warnings`/`test` pass.
- Reviewable diff (excl. generated/data/docs) within size budget (target 600, cap 1000).
- If a cluster is listed, this PR flips those `conformance/manifest.toml` entries from `unsupported` to `pass`, validated by `xtask conformance-audit`.
