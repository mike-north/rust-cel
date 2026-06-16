# PR 23 — checker-validate

- **Branch:** `pr/23-checker-validate`
- **Stacked on:** `pr/21-checker-infer-a`
- **Phase:** P4
- **Stack depth:** 4
- **Additional dependencies:** -
- **Estimated reviewable lines:** 562
- **Conformance cluster lit:** checker

## Scope
src/checker/validate.rs + checker_unification tests.

## Acceptance
- Builds green; `fmt`/`clippy -D warnings`/`test` pass.
- Reviewable diff (excl. generated/data/docs) within size budget (target 600, cap 1000).
- If a cluster is listed, this PR flips those `conformance/manifest.toml` entries from `unsupported` to `pass`, validated by `xtask conformance-audit`.
