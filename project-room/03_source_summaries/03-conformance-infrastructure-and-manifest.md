# Source Summary: Conformance Infrastructure And Manifest

Sources:

- `/Users/mnorth/Development/rust-cel/conformance/manifest.toml`
- `/Users/mnorth/Development/rust-cel/crates/cel-conformance/src/corpus.rs`
- `/Users/mnorth/Development/rust-cel/crates/cel-conformance/src/manifest.rs`
- `/Users/mnorth/Development/rust-cel/crates/cel-conformance/src/runner.rs`
- `/Users/mnorth/Development/rust-cel/crates/cel-conformance/src/matcher.rs`
- `/Users/mnorth/Development/rust-cel/crates/cel-conformance/src/audit.rs`
- `/Users/mnorth/Development/rust-cel/crates/cel-conformance/tests/native_runner.rs`

The conformance package is already the strongest part of the project. It loads vendored upstream simple testdata, tracks every case in `conformance/manifest.toml`, maps expected values/errors/unknowns into a native matcher, runs the native executor according to manifest status, and audits the manifest for drift against the pinned CEL spec snapshot.

Current audit evidence: 2454 pass, 0 unsupported, 0 missing manifest entries, 0 stale entries, 0 duplicate entries, 0 unreasoned entries, 0 missing source files, and no upstream commit mismatch. There are no `xfail` entries and no manifest `issue =` mapping. The native runner currently asserts the aggregate pass count and named promoted slices including the complete `plumbing`, `math_ext`, `timestamps`, `string_ext`, `macros`, `namespace`, `dynamic`, `bindings_ext`, `optionals`, `block_ext`, `network_ext`, `enums`, `wrappers`, `protobuf`, `proto2`, `proto2_ext`, `proto3`, `checker`, and `type_deduction` corpora, plus the descriptor-free explicit message literal/object field slice and descriptor-free object expected-value/message-literal container slice, protobuf wrapper equality/unset-field slice, protobuf wrapper literal/binding adaptation slice, protobuf dynamic comparison slice, descriptor-free proto3 default-field slice, descriptor-free wrapper field-assignment slice, dynamic well-known JSON value/list/struct slice, remaining dynamic Any/WKT conversion slice, bindings extension macro slice, block extension macro slice, descriptor-free message binding slice, CEL optional extension slice, CEL network extension slice, legacy enum-as-int slice, protobuf presence slice, protobuf JSON/null adaptation slice, descriptor-free expected-object scalar decoding slice, descriptor-free well-known field decoding slice, descriptor-free proto2 extension accessor slice, first scoped type-deduction slice, check-only type-deduction slice, wrapper type-deduction slice, legacy nullable type-deduction slice, declared-function type-deduction slice, nested-message type-deduction slice, and plumbing synthetic error-result slice.

Limitations: unsupported entries are broad feature buckets rather than roadmap slices. Pass-count assertions alone can miss per-case demotion outside named slices. The runner depends on the current Rust native API and cannot exercise features that require a real checker, protobuf runtime adaptation, or unsupported expected-result forms.

Use this group as the source of truth for gap analysis and verification gates.
