# PR 15 — macros-registry

- **Branch:** `pr/15-macros-registry`
- **Stacked on:** `pr/14-macros-expand`
- **Phase:** P3
- **Stack depth:** 3
- **Additional dependencies:** -
- **Estimated reviewable lines:** ~480
- **Conformance cluster lit:** macros

## Scope
src/macro_registry.rs + custom_macros tests (closes macro cycle).

## Acceptance
- Builds green; `fmt`/`clippy -D warnings`/`test` pass.
- Reviewable diff (excl. generated/data/docs) within size budget (target 600, cap 1000).
- If a cluster is listed, this PR flips those `conformance/manifest.toml` entries from `unsupported` to `pass`, validated by `xtask conformance-audit`.
