# PR 58 — conf-service-adapt

- **Branch:** `pr/58-conf-service-adapt`
- **Stacked on:** `pr/57-conf-service-parse`
- **Phase:** P10
- **Stack depth:** 7
- **Additional dependencies:** 49
- **Estimated reviewable lines:** ~600
- **Conformance cluster lit:** suite_format,protobuf

## Scope
service/ adapt + wire surfaces.

## Acceptance
- Builds green; `fmt`/`clippy -D warnings`/`test` pass.
- Reviewable diff (excl. generated/data/docs) within size budget (target 600, cap 1000).
- If a cluster is listed, this PR flips those `conformance/manifest.toml` entries from `unsupported` to `pass`, validated by `xtask conformance-audit`.
