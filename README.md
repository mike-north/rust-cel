# rust-cel

`rust-cel` is a conformance-first Rust port of Google's Common Expression
Language implementations. The initial workspace intentionally focuses on the
test corpus, manifest, matcher, and audit tooling before implementing a parser,
checker, or evaluator.

## Workspace

- `crates/cel`: public API surface for the Rust CEL implementation.
- `crates/cel-conformance`: native conformance corpus loader, manifest audit,
  matcher semantics, runner scaffolding, and generated CEL protobuf bindings.
- `xtask`: repository maintenance commands.
- `third_party/cel-spec`: pinned upstream `google/cel-spec` snapshot.

## Conformance Workflow

The vendored corpus is pinned by
`third_party/cel-spec/UPSTREAM_COMMIT`. Every upstream
`tests/simple/testdata/*.textproto` case must appear in
`conformance/manifest.toml` with a status, feature gates, source path, and
reason. New implementation slices should move cases from `unsupported` to
`xfail` or `pass` only when tests prove the intended CEL behavior.

```sh
cargo test -p cel-conformance -- manifest_loads_all_upstream_cases
cargo test -p cel-conformance -- matcher_
cargo run -p xtask -- conformance-audit
```

