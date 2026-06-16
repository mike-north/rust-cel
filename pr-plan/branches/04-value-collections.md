# PR 04 — value-collections

- **Branch:** `pr/04-value-collections`
- **Stacked on:** `pr/03-value-core`
- **Phase:** P1
- **Stack depth:** 2
- **Additional dependencies:** -
- **Estimated reviewable lines:** ~460
- **Conformance cluster lit:** -

## Scope
MapValue, Cidr, equality/ordering on top of value-core + value_conversions tests.

## Acceptance
- Builds green; `fmt`/`clippy -D warnings`/`test` pass.
- Reviewable diff (excl. generated/data/docs) within size budget (target 600, cap 1000).
- If a cluster is listed, this PR flips those `conformance/manifest.toml` entries from `unsupported` to `pass`, validated by `xtask conformance-audit`.
