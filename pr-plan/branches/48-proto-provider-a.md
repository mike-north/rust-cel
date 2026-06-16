# PR 48 — proto-provider-a

- **Branch:** `pr/48-proto-provider-a`
- **Stacked on:** `pr/46-proto-type-map`
- **Phase:** P7
- **Stack depth:** 5
- **Additional dependencies:** 08
- **Estimated reviewable lines:** ~360
- **Conformance cluster lit:** protobuf

## Scope
src/proto/provider.rs part 1.

## Acceptance
- Builds green; `fmt`/`clippy -D warnings`/`test` pass.
- Reviewable diff (excl. generated/data/docs) within size budget (target 600, cap 1000).
- If a cluster is listed, this PR flips those `conformance/manifest.toml` entries from `unsupported` to `pass`, validated by `xtask conformance-audit`.
