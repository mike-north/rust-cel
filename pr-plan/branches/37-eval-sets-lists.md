# PR 37 — eval-sets-lists

- **Branch:** `pr/37-eval-sets-lists`
- **Stacked on:** `pr/26-eval-scaffold`
- **Phase:** P6
- **Stack depth:** 5
- **Additional dependencies:** -
- **Estimated reviewable lines:** 655
- **Conformance cluster lit:** lists

## Scope
eval/sets_lists.rs set/list builtins.

## Acceptance
- Builds green; `fmt`/`clippy -D warnings`/`test` pass.
- Reviewable diff (excl. generated/data/docs) within size budget (target 600, cap 1000).
- If a cluster is listed, this PR flips those `conformance/manifest.toml` entries from `unsupported` to `pass`, validated by `xtask conformance-audit`.
