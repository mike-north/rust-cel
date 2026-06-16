# PR 50 — lib-api-lock

- **Branch:** `pr/50-lib-api-lock`
- **Stacked on:** `pr/44-eval-security`
- **Phase:** P8
- **Stack depth:** 6
- **Additional dependencies:** 45,49,38,23,25
- **Estimated reviewable lines:** 147
- **Conformance cluster lit:** -

## Scope
public_api test + regenerate api-baseline + CI gate; doc finalize.

## Acceptance
- Builds green; `fmt`/`clippy -D warnings`/`test` pass.
- Reviewable diff (excl. generated/data/docs) within size budget (target 600, cap 1000).
- If a cluster is listed, this PR flips those `conformance/manifest.toml` entries from `unsupported` to `pass`, validated by `xtask conformance-audit`.
