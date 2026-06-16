# PR 46 — proto-type-map

- **Branch:** `pr/46-proto-type-map`
- **Stacked on:** `pr/08-descriptor`
- **Phase:** P7
- **Stack depth:** 4
- **Additional dependencies:** -
- **Estimated reviewable lines:** 198
- **Conformance cluster lit:** protobuf

## Scope
src/proto/type_map.rs.

## Acceptance
- Builds green; `fmt`/`clippy -D warnings`/`test` pass.
- Reviewable diff (excl. generated/data/docs) within size budget (target 600, cap 1000).
- If a cluster is listed, this PR flips those `conformance/manifest.toml` entries from `unsupported` to `pass`, validated by `xtask conformance-audit`.
