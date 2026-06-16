# PR 25 — plan-planner

- **Branch:** `pr/25-plan-planner`
- **Stacked on:** `pr/24-plan-ir`
- **Phase:** P5
- **Stack depth:** 3
- **Additional dependencies:** 23
- **Estimated reviewable lines:** ~340
- **Conformance cluster lit:** -

## Scope
src/plan/planner.rs dispatch pre-resolution + plan_dispatch tests.

## Acceptance
- Builds green; `fmt`/`clippy -D warnings`/`test` pass.
- Reviewable diff (excl. generated/data/docs) within size budget (target 600, cap 1000).
- If a cluster is listed, this PR flips those `conformance/manifest.toml` entries from `unsupported` to `pass`, validated by `xtask conformance-audit`.
