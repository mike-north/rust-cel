# PR 53 — conf-runner-core

- **Branch:** `pr/53-conf-runner-core`
- **Stacked on:** `pr/26-eval-scaffold`
- **Phase:** P10
- **Stack depth:** 5
- **Additional dependencies:** -
- **Estimated reviewable lines:** ~600
- **Conformance cluster lit:** -

## Scope
runner.rs decomposed: executor/expected/match.

## Acceptance
- Builds green; `fmt`/`clippy -D warnings`/`test` pass.
- Reviewable diff (excl. generated/data/docs) within size budget (target 600, cap 1000).
- If a cluster is listed, this PR flips those `conformance/manifest.toml` entries from `unsupported` to `pass`, validated by `xtask conformance-audit`.
