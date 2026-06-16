# PR 02 — types

- **Branch:** `pr/02-types`
- **Stacked on:** `pr/01-bootstrap`
- **Phase:** P1
- **Stack depth:** 1
- **Additional dependencies:** -
- **Estimated reviewable lines:** 173
- **Conformance cluster lit:** -

## Scope
src/types.rs (Type, AttributePattern, UnknownSet) + unit tests.

## Acceptance
- Builds green; `fmt`/`clippy -D warnings`/`test` pass.
- Reviewable diff (excl. generated/data/docs) within size budget (target 600, cap 1000).
- If a cluster is listed, this PR flips those `conformance/manifest.toml` entries from `unsupported` to `pass`, validated by `xtask conformance-audit`.
