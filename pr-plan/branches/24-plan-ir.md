# PR 24 — plan-ir

- **Branch:** `pr/24-plan-ir`
- **Stacked on:** `pr/05-ast`
- **Phase:** P5
- **Stack depth:** 2
- **Additional dependencies:** 06
- **Estimated reviewable lines:** 94
- **Conformance cluster lit:** -

## Scope
src/plan/ir.rs.

## Acceptance
- Builds green; `fmt`/`clippy -D warnings`/`test` pass.
- Reviewable diff (excl. generated/data/docs) within size budget (target 600, cap 1000).
- If a cluster is listed, this PR flips those `conformance/manifest.toml` entries from `unsupported` to `pass`, validated by `xtask conformance-audit`.
