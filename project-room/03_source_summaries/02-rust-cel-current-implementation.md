# Source Summary: Current rust-cel Implementation

Sources:

- `/Users/mnorth/Development/rust-cel/README.md`
- `/Users/mnorth/Development/rust-cel/crates/cel/src/lib.rs`
- `/Users/mnorth/Development/rust-cel/crates/cel/src/parser.rs`
- `/Users/mnorth/Development/rust-cel/crates/cel/src/eval.rs`
- `/Users/mnorth/Development/rust-cel/crates/cel/src/value.rs`
- `/Users/mnorth/Development/rust-cel/crates/cel/tests/core_eval.rs`

The current Rust implementation is no longer only scaffolding. It has a public `Env`/`Program` API, an `Activation`, a value/error/unknown outcome model, a recursive-descent parser for a meaningful CEL subset, and an evaluator for literals, lists, maps, identifiers, unary/binary operators, conditionals, indexing, selects, `in`, `size`, string methods, timestamp/duration functions, and unknown/logical-error precedence behavior. Unit tests are concentrated in `core_eval.rs` and cover the current conformance-driven semantics.

Important constraints: `Env::check` has only scoped expression-local and check-only type-deduction slices, not a full checker. The AST is private and Rust-native rather than canonical `cel.expr.Expr`. The evaluator is direct recursive evaluation, not yet a high-performance planned/compiled execution form. There is no full function registry, overload resolution, protobuf descriptor-backed object/value integration, canonical macro expansion, comprehension AST support, or benchmark harness.

Use this source group as the current-state baseline. Roadmap slices should preserve the existing passing cases and expand from spec-derived tests rather than rewriting the implementation prematurely.
