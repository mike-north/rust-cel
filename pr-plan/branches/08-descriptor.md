# PR 08 — descriptor

- **Branch:** `pr/08-descriptor`
- **Stacked on:** `pr/04-value-collections`
- **Phase:** P1
- **Stack depth:** 3
- **Additional dependencies:** -
- **Estimated reviewable lines:** 596
- **Conformance cluster lit:** -

## Scope
src/descriptor.rs DescriptorProvider trait + FlatMapDescriptorProvider.

## Acceptance
- Builds green; `fmt`/`clippy -D warnings`/`test` pass.
- Reviewable diff (excl. generated/data/docs) within size budget (target 600, cap 1000).
- If a cluster is listed, this PR flips those `conformance/manifest.toml` entries from `unsupported` to `pass`, validated by `xtask conformance-audit`.
