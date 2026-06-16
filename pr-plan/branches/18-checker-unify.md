# PR 18 — checker-unify

- **Branch:** `pr/18-checker-unify`
- **Stacked on:** `pr/02-types`
- **Phase:** P4
- **Stack depth:** 2
- **Additional dependencies:** -
- **Estimated reviewable lines:** 331
- **Conformance cluster lit:** -

## Scope
src/checker/unify.rs type unification.

## Acceptance
- Builds green; `fmt`/`clippy -D warnings`/`test` pass.
- Reviewable diff (excl. generated/data/docs) within size budget (target 600, cap 1000).
- If a cluster is listed, this PR flips those `conformance/manifest.toml` entries from `unsupported` to `pass`, validated by `xtask conformance-audit`.
