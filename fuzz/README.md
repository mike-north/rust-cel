# CEL fuzzing

[`cargo-fuzz`](https://github.com/rust-fuzz/cargo-fuzz) targets for the `cel`
crate. This is a standalone cargo-fuzz workspace (its own `Cargo.toml` declares
an empty `[workspace]`) and is intentionally excluded from the top-level Cargo
workspace so it never participates in `cargo build`/`cargo test --workspace`.

## Targets

| Target  | Entry point        | What it exercises                                  |
| ------- | ------------------ | -------------------------------------------------- |
| `parse` | `cel::Env::parse`  | Arbitrary UTF-8 fed into the public parser.        |

The `parse` target asserts nothing. It only requires that the parser never
panics, aborts, or overflows the stack: every input must yield either an
`Ok(ast)` or a recoverable `Err(_)`.

## Requirements

Fuzzing needs the **nightly** toolchain (libFuzzer relies on
`-Z sanitizer`-style instrumentation) and the `cargo-fuzz` subcommand:

```sh
rustup toolchain install nightly
cargo install cargo-fuzz
```

## Running

From this `fuzz/` directory (or pass `--fuzz-dir fuzz` from the repo root):

```sh
# List available targets.
cargo +nightly fuzz list

# Run the parser fuzzer (Ctrl-C to stop).
cargo +nightly fuzz run parse

# Time-boxed run, e.g. 60 seconds.
cargo +nightly fuzz run parse -- -max_total_time=60
```

Seed inputs live in `corpus/parse/`; libFuzzer expands that corpus as it
discovers new coverage. Crash reproducers are written to `artifacts/parse/`.

## Deep nesting is bounded

The parser caps recursion depth (`DEFAULT_MAX_PARSE_RECURSION_DEPTH`, 32 by
default), so deeply nested input (many `(`, `[`, `{`, or unary operators) now
returns a recoverable parse error rather than overflowing the stack. The target
is therefore expected to run cleanly. Any stack overflow the fuzzer does surface
is a **real bug** to report — the depth guard is meant to make that impossible.

## CI

These targets are **not** run in CI: they require nightly plus `cargo-fuzz`, and
fuzzing is open-ended rather than a pass/fail gate. CI's MSRV `cargo check`
covers the rest of the tree; the fuzz crate is checked manually with a nightly
toolchain.
