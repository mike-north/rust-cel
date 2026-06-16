# PR 56 — conf-corpus-wkt

- **Branch:** `pr/56-conf-corpus-wkt`
- **Stacked on:** `pr/55-conf-corpus-cases`
- **Phase:** P10
- **Stack depth:** 8
- **Additional dependencies:** 49
- **Estimated reviewable lines:** ~600
- **Conformance cluster lit:** protobuf,wrappers

## Scope
corpus/ wkt + enums case-building.

## Acceptance
- Builds green; `fmt`/`clippy -D warnings`/`test` pass.
- Reviewable diff (excl. generated/data/docs) within size budget (target 600, cap 1000).
- If a cluster is listed, this PR flips those `conformance/manifest.toml` entries from `unsupported` to `pass`, validated by `xtask conformance-audit`.
