# Source Summary: Current rust-cel Implementation

Sources:

- `/Users/mnorth/Development/rust-cel/README.md`
- `/Users/mnorth/Development/rust-cel/crates/cel/src/ast.rs`
- `/Users/mnorth/Development/rust-cel/crates/cel/src/lib.rs`
- `/Users/mnorth/Development/rust-cel/crates/cel/src/parser.rs`
- `/Users/mnorth/Development/rust-cel/crates/cel/src/eval.rs`
- `/Users/mnorth/Development/rust-cel/crates/cel/src/value.rs`
- `/Users/mnorth/Development/rust-cel/crates/cel/tests/core_eval.rs`

The current Rust implementation is no longer only scaffolding. It has a public `Env`/`Program` API, an `Activation`, a value/error/unknown outcome model, a recursive-descent parser for a meaningful CEL subset, and an evaluator for literals, lists, maps, identifiers, unary/binary operators, conditionals, indexing, selects, `in`, `size`, string methods, timestamp/duration functions, and unknown/logical-error precedence behavior. Unit tests are concentrated in `core_eval.rs` and cover the current conformance-driven semantics.

Important constraints: `Env::check` has only scoped expression-local and check-only type-deduction slices, not a full checker. Its descriptor-free `TestAllTypes` table now covers representative proto2/proto3 scalar, repeated, map, wrapper, well-known, enum, and nested-message field-select types for conformance metadata, descriptor-free conformance enum constants as ints, plus `has()` presence tests as bool and `type(...)`/type-denotation output as `type<T>`, but it is still a fixture table rather than descriptor-backed protobuf checking. The AST is Rust-native and now exposed enough for compatibility conversion and `compile_ast`, but the core crate still does not directly own canonical `cel.expr.Expr` protobufs. `Env::parse` now expands the standard receiver macros through `transformMap` into native comprehension nodes, while `parse_with_macros(..., false)` preserves raw source-level macro calls for service `disable_macros` behavior; `has()` remains a service-side presence-select canonicalization and a native call form. The conformance-service layer can derive native-subset checked protobuf type and reference metadata, including `type<T>` type-value output and reference-map entries for conversions, unshadowed CEL type denotations, and descriptor-free conformance enum constants, `has()` test-only presence-select types, comprehension-local type/overload metadata for parser-expanded standard receiver macros, and CEL-Go-declared overload IDs for the supported native extension functions, and can emit canonical protobuf comprehension nodes with parse-time `SourceInfo.macro_calls` for expanded `has()` and standard receiver macros, but complete `CheckedExpr` output is not yet a core checker product. The evaluator is direct recursive evaluation, not yet a high-performance planned/compiled execution form. An initial Criterion harness now compiles parse, compile, and eval baselines for conformance-derived workloads, but there is no accepted performance baseline or threshold policy. There is no full function registry, overload resolution, protobuf descriptor-backed object/value integration, or checker-owned macro metadata.

Use this source group as the current-state baseline. Roadmap slices should preserve the existing passing cases and expand from spec-derived tests rather than rewriting the implementation prematurely.
