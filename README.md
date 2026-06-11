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

## Using the library

The `cel` crate exposes a small, idiomatic API: build an [`Env`], declare any
variables the expression refers to, compile a CEL source string into a
[`Program`], then evaluate it against an [`Activation`].

```rust
use cel::{Activation, Env, Type, Value};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Build an environment that declares a single `int` variable.
    let env = Env::builder().with_variable("x", Type::Int).build();

    // Compile a CEL expression into a reusable program.
    let program = env.compile("x + 1 > 10")?;

    // Bind `x` and evaluate.
    let mut activation = Activation::new();
    activation.insert("x", Value::Int(11));

    match program.eval(&activation)? {
        Value::Bool(result) => assert!(result),
        other => panic!("expected a boolean result, got {other:?}"),
    }
    Ok(())
}
```

`ErrorSet` (the crate's error type) implements `std::error::Error`, so the `?`
operator composes with `Box<dyn std::error::Error>` as shown above.

### Feature flags

- `timezones` (enabled by default): IANA timezone-database support for timestamp
  methods that take a named zone such as `"America/New_York"`. With the feature
  disabled, fixed-offset zones (e.g. `"+01:00"`) and `"UTC"` still work; other
  named zones produce a CEL evaluation error.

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

