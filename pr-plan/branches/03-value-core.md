# PR 03 — value-core

- **Branch:** `pr/03-value-core`
- **Stacked on:** `pr/01-bootstrap`
- **Phase:** P1
- **Stack depth:** 1
- **Additional dependencies:** -
- **Estimated reviewable lines:** ~600
- **Conformance cluster lit:** basic

## Scope
src/value.rs scalar Value core (int/uint/double/bool/string/bytes/null) + tests.

## Acceptance
- Builds green; `fmt`/`clippy -D warnings`/`test` pass.
- Reviewable diff (excl. generated/data/docs) within size budget (target 600, cap 1000).
- If a cluster is listed, this PR flips those `conformance/manifest.toml` entries from `unsupported` to `pass`, validated by `xtask conformance-audit`.
