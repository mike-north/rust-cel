# PR 63 — conf-service-tests

- **Branch:** `pr/63-conf-service-tests`
- **Stacked on:** `pr/58-conf-service-adapt`
- **Phase:** P10
- **Stack depth:** 8
- **Additional dependencies:** -
- **Estimated reviewable lines:** ~600
- **Conformance cluster lit:** suite_format

## Scope
conformance_service.rs test split by surface.

## Acceptance
- Builds green; `fmt`/`clippy -D warnings`/`test` pass.
- Reviewable diff (excl. generated/data/docs) within size budget (target 600, cap 1000).
- If a cluster is listed, this PR flips those `conformance/manifest.toml` entries from `unsupported` to `pass`, validated by `xtask conformance-audit`.
