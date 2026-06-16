# PR 09 — convert-core

- **Branch:** `pr/09-convert-core`
- **Stacked on:** `pr/04-value-collections`
- **Phase:** P1
- **Stack depth:** 3
- **Additional dependencies:** -
- **Estimated reviewable lines:** ~470
- **Conformance cluster lit:** -

## Scope
src/convert.rs ValueKind/IntoMapKey conversions.

## Acceptance
- Builds green; `fmt`/`clippy -D warnings`/`test` pass.
- Reviewable diff (excl. generated/data/docs) within size budget (target 600, cap 1000).
- If a cluster is listed, this PR flips those `conformance/manifest.toml` entries from `unsupported` to `pass`, validated by `xtask conformance-audit`.
