# Source Summary: Current rust-cel Implementation

Sources:

- `/Users/mnorth/.codex/worktrees/c369/rust-cel/README.md`
- `/Users/mnorth/.codex/worktrees/c369/rust-cel/crates/cel/src/lib.rs`
- `/Users/mnorth/.codex/worktrees/c369/rust-cel/crates/cel/src/parser.rs`
- `/Users/mnorth/.codex/worktrees/c369/rust-cel/crates/cel/src/eval.rs`
- `/Users/mnorth/.codex/worktrees/c369/rust-cel/crates/cel/src/value.rs`
- `/Users/mnorth/.codex/worktrees/c369/rust-cel/crates/cel/tests/core_eval.rs`

The current Rust implementation is no longer only scaffolding. It has a public `Env`/`Program` API, an `Activation`, a value/error/unknown outcome model, a recursive-descent parser for a meaningful CEL subset, and an evaluator for literals, lists, maps, identifiers, unary/binary operators, conditionals, indexing, selects, `in`, `size`, string methods, and unknown/logical-error precedence behavior. Unit tests are concentrated in `core_eval.rs` and cover the current conformance-driven semantics.

Important constraints: `Env::check` still returns `Type::Dyn`, so typed checking is not implemented. The AST is private and Rust-native rather than canonical `cel.expr.Expr`. The evaluator is direct recursive evaluation, not yet a high-performance planned/compiled execution form. There is no full function registry, overload resolution, protobuf object/value integration, macro expansion, comprehension execution, timestamp/duration support, or benchmark harness.

Use this source group as the current-state baseline. Roadmap slices should preserve the existing passing cases and expand from spec-derived tests rather than rewriting the implementation prematurely.
