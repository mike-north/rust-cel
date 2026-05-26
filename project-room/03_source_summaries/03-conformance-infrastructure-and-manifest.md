# Source Summary: Conformance Infrastructure And Manifest

Sources:

- `/Users/mnorth/.codex/worktrees/c369/rust-cel/conformance/manifest.toml`
- `/Users/mnorth/.codex/worktrees/c369/rust-cel/crates/cel-conformance/src/corpus.rs`
- `/Users/mnorth/.codex/worktrees/c369/rust-cel/crates/cel-conformance/src/manifest.rs`
- `/Users/mnorth/.codex/worktrees/c369/rust-cel/crates/cel-conformance/src/runner.rs`
- `/Users/mnorth/.codex/worktrees/c369/rust-cel/crates/cel-conformance/src/matcher.rs`
- `/Users/mnorth/.codex/worktrees/c369/rust-cel/crates/cel-conformance/src/audit.rs`
- `/Users/mnorth/.codex/worktrees/c369/rust-cel/crates/cel-conformance/tests/native_runner.rs`

The conformance package is already the strongest part of the project. It loads vendored upstream simple testdata, tracks every case in `conformance/manifest.toml`, maps expected values/errors/unknowns into a native matcher, runs the native executor according to manifest status, and audits the manifest for drift against the pinned CEL spec snapshot.

Current audit evidence: 1047 pass, 1407 unsupported, 0 missing manifest entries, 0 stale entries, 0 duplicate entries, 0 unreasoned entries, 0 missing source files, and no upstream commit mismatch. There are no `xfail` entries and no manifest `issue =` mapping. The native runner currently asserts the aggregate pass count and some named promoted slices.

Limitations: unsupported entries are broad feature buckets rather than roadmap slices. Pass-count assertions alone can miss per-case demotion outside named slices. The runner depends on the current Rust native API and cannot exercise features that require a real checker, protobuf runtime adaptation, or unsupported expected-result forms.

Use this group as the source of truth for gap analysis and verification gates.
