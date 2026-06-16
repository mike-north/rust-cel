# PR 60 — conf-native-descsem

- **Branch:** `pr/60-conf-native-descsem`
- **Stacked on:** `pr/59-conf-native-runner`
- **Phase:** P10
- **Stack depth:** 7
- **Additional dependencies:** 49
- **Estimated reviewable lines:** ~600
- **Conformance cluster lit:** protobuf,dynamic

## Scope
native_descriptor_semantics.rs decomposition.

## Acceptance
- Builds green; `fmt`/`clippy -D warnings`/`test` pass.
- Reviewable diff (excl. generated/data/docs) within size budget (target 600, cap 1000).
- If a cluster is listed, this PR flips those `conformance/manifest.toml` entries from `unsupported` to `pass`, validated by `xtask conformance-audit`.
