# Missing Context And Open Questions

## Missing Context

| Gap | Why it matters | Evidence | Suggested follow-up |
|---|---|---|---|
| No Rust performance benchmark harness exists yet. | The requested end state includes high performance, and `cel-spec/tests/README.md` says implementations should have benchmarks in addition to conformance tests. | Search of `rust-cel` found no `criterion`, `divan`, `bench`, or Rust benchmark files. | Add Criterion or divan benchmarks for parse, compile, eval, unknowns, maps/lists, strings/regex, and protobuf-heavy workloads. |
| No manifest gaps remain, but fixture-scoped implementation debt remains. | The all-pass manifest is a regression gate, not proof of general descriptor-backed CEL support. | `conformance/manifest.toml` has no unsupported entries, while source summaries still identify fixture-scoped checker/protobuf/runtime bridges. | Build the next roadmap around replacing fixture-scoped behavior with general checker, protobuf, and provider architecture. |
| Checker architecture is not designed in current source. | Fully matching CEL libraries requires typed `CheckedExpr`, declarations, reference maps, overload resolution, and full type inference. | `Env::check` now has only a scoped expression-local inference slice; `checked.proto` defines much richer data. | Draft checker design after reviewing source hierarchy. |
| Protobuf integration strategy is missing. | The protobuf conformance tags now pass through descriptor-free, fixture-scoped bridges, but a robust library still needs real descriptor and host-object integration. | Manifest counts show `protobuf`, `proto2`, `proto2_ext`, and `proto3` at 100%, while source summaries note the current implementation is not descriptor-backed. | Decide crate strategy for protobuf reflection, generated bindings, descriptor pools, well-known types, extensions, and Rust host object adaptation. |
| Canonical macro/comprehension AST plan is missing. | The native runner now covers the macro corpus, but Go/Java/C++ expose macro expansion through canonical parsed/checked AST shapes. | Manifest has `macros` complete; `syntax.proto` defines comprehensions; current parser/evaluator handles macros at runtime rather than producing comprehension AST nodes. | Plan parser macro expansion and bounded evaluator support before broad checker/AST compatibility work. |
| Performance target definition is missing. | "High-performance" needs measurable gates. | Reference repos contain benchmarks, but no Rust baseline or threshold exists. | Define benchmark suites and regression thresholds before performance claims. |
| Public API compatibility target is not selected. | The roadmap should know whether to optimize for Go-like API, Java runtime style, C++ builder/runtime style, or a Rust-first hybrid. | User requested capability envelope like Google's libraries, not exact API cloning. | Review working brief source hierarchy and pick API priority before drafting architecture plan. |

## Unsupported Feature Groups Requiring Design Before Broad Promotion

- `checker` and `type_deduction`
- `plumbing` synthetic eval-error compatibility, if kept in scope

## Items Requiring Human Review

1. Confirm `cel-spec` local checkout should outrank all implementation code for semantic decisions.
2. Confirm whether `cel-go` should be the primary public API reference.
3. Confirm that the first roadmap should remain conformance-first, with performance harness setup as an early enabling slice rather than a later cleanup.
4. Confirm whether project-room artifacts should be committed or remain local planning files.
