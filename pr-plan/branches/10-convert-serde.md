# PR 10 — convert-serde

- **Branch:** `pr/10-convert-serde`
- **Stacked on:** `pr/09-convert-core`
- **Phase:** P1
- **Stack depth:** 4
- **Additional dependencies:** -
- **Estimated reviewable lines:** 308
- **Conformance cluster lit:** -

## Scope
src/convert/serde_impls.rs (serde feature) + value_conversions tests.

## Acceptance
- Builds green; `fmt`/`clippy -D warnings`/`test` pass.
- Reviewable diff (excl. generated/data/docs) within size budget (target 600, cap 1000).
- If a cluster is listed, this PR flips those `conformance/manifest.toml` entries from `unsupported` to `pass`, validated by `xtask conformance-audit`.
