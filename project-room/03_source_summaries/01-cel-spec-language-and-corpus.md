# Source Summary: CEL Spec Language And Corpus

Sources:

- `/Users/mnorth/Development/cel-spec/README.md`
- `/Users/mnorth/Development/cel-spec/doc/langdef.md`
- `/Users/mnorth/Development/cel-spec/tests/README.md`
- `/Users/mnorth/Development/cel-spec/tests/simple/testdata/*.textproto`
- `/Users/mnorth/Development/cel-spec/proto/cel/expr/*.proto`

These are the authoritative sources for the room. The README sets CEL's core product constraints: small, fast, extensible, safe, portable, side-effect-free expression evaluation. `doc/langdef.md` is the prose reference for syntax, values, name resolution, typing, operator precedence, and required minimum nesting/repetition limits. The `proto/cel/expr` schemas define the canonical parsed AST, checked AST, declarations, types, values, and evaluation-related data model that a full implementation must eventually understand or interoperate with.

The simple test corpus is the executable source of truth for conformance. It provides current concrete behavior for parse, check, and evaluation cases. The `tests/README.md` explicitly frames these tests as a complementary specification and says implementations should also maintain unit tests and benchmarks. For roadmap purposes, this means every implementation slice should start from CEL spec or conformance cases, then add Rust unit tests and manifest promotion only when intended behavior is proven.

Limitations: the spec does not dictate Rust API shape, memory model, crate decomposition, or performance targets. Those must be inferred from Rust constraints and reference implementation designs.
