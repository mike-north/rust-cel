# PR 49 — proto-provider-b

- **Branch:** `pr/49-proto-provider-b`
- **Stacked on:** `pr/48-proto-provider-a`
- **Phase:** P7
- **Stack depth:** 6
- **Additional dependencies:** -
- **Estimated reviewable lines:** ~360
- **Conformance cluster lit:** protobuf,proto2,proto3

## Scope
src/proto/provider.rs part 2 + proto_provider/descriptors_protobuf/descriptor_provider_gaps tests.

## Acceptance
- Builds green; `fmt`/`clippy -D warnings`/`test` pass.
- Reviewable diff (excl. generated/data/docs) within size budget (target 600, cap 1000).
- If a cluster is listed, this PR flips those `conformance/manifest.toml` entries from `unsupported` to `pass`, validated by `xtask conformance-audit`.
