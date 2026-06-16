# PR 47 — proto-dynamic

- **Branch:** `pr/47-proto-dynamic`
- **Stacked on:** `pr/46-proto-type-map`
- **Phase:** P7
- **Stack depth:** 5
- **Additional dependencies:** -
- **Estimated reviewable lines:** 207
- **Conformance cluster lit:** protobuf,dynamic

## Scope
src/proto/dynamic.rs Any wire decode/encode.

## Acceptance
- Builds green; `fmt`/`clippy -D warnings`/`test` pass.
- Reviewable diff (excl. generated/data/docs) within size budget (target 600, cap 1000).
- If a cluster is listed, this PR flips those `conformance/manifest.toml` entries from `unsupported` to `pass`, validated by `xtask conformance-audit`.
