# cel

A native Rust implementation of Google's [Common Expression Language
(CEL)](https://github.com/google/cel-spec): parsing, static type checking, and
evaluation.

CEL is a non-Turing-complete expression language designed for safe evaluation of
user-authored expressions in policies, configuration, and filtering.

## Quickstart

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

The core types are:

- [`Env`] — the parsing, checking, and program-construction context. Declare any
  variables the expression refers to before compiling.
- [`Program`] — a compiled, reusable expression produced by `Env::compile`.
- [`Activation`] — the variable bindings supplied at evaluation time.

Errors are reported through `ErrorSet`, which implements `std::error::Error`, so
the `?` operator composes with `Box<dyn std::error::Error>`.

## Feature flags

- `timezones` (enabled by default) — IANA timezone-database support for
  timestamp methods that take a named zone such as `"America/New_York"`. With the
  feature disabled, fixed-offset zones (e.g. `"+01:00"`) and `"UTC"` still work;
  other named zones produce a CEL evaluation error.

## License

Licensed under the Apache License, Version 2.0.

[`Env`]: https://docs.rs/cel/latest/cel/struct.Env.html
[`Program`]: https://docs.rs/cel/latest/cel/struct.Program.html
[`Activation`]: https://docs.rs/cel/latest/cel/struct.Activation.html
