# Missing Context And Open Questions

## Missing Context

| Gap | Why it matters | Evidence | Suggested follow-up |
|---|---|---|---|
| No Rust performance benchmark harness exists yet. | The requested end state includes high performance, and `cel-spec/tests/README.md` says implementations should have benchmarks in addition to conformance tests. | Search of `rust-cel` found no `criterion`, `divan`, `bench`, or Rust benchmark files. | Add Criterion or divan benchmarks for parse, compile, eval, unknowns, maps/lists, strings/regex, and protobuf-heavy workloads. |
| Unsupported manifest entries have no issue/slice mapping. | The roadmap needs implementation order and ownership, not only unsupported counts. | `conformance/manifest.toml` has 1765 unsupported entries and no `issue =` or `xfail` entries found. | Build a slice map from feature counts and dependencies after room review. |
| Checker architecture is not designed in current source. | Fully matching CEL libraries requires typed `CheckedExpr`, declarations, reference maps, overload resolution, and type inference. | `Env::check` currently returns `Type::Dyn`; `checked.proto` defines much richer data. | Draft checker design after reviewing source hierarchy. |
| Protobuf integration strategy is missing. | Largest unsupported groups are `protobuf`, `dynamic`, `proto2`, `proto3`, `wrappers`, enums, and fields. | Manifest counts show `protobuf` 483 unsupported plus large proto/dynamic groups. | Decide crate strategy for protobuf reflection, generated bindings, descriptor pools, well-known types, and Rust host object adaptation. |
| Macro/comprehension execution plan is missing. | Macros are a core capability in Go/Java/C++ and drive comprehensions. | Manifest has `macros` 90 unsupported; `syntax.proto` defines comprehensions; current parser/evaluator lacks macro expansion and comprehension execution. | Plan parser macro expansion and bounded evaluator support before promoting macro slices. |
| Performance target definition is missing. | "High-performance" needs measurable gates. | Reference repos contain benchmarks, but no Rust baseline or threshold exists. | Define benchmark suites and regression thresholds before performance claims. |
| Public API compatibility target is not selected. | The roadmap should know whether to optimize for Go-like API, Java runtime style, C++ builder/runtime style, or a Rust-first hybrid. | User requested capability envelope like Google's libraries, not exact API cloning. | Review working brief source hierarchy and pick API priority before drafting architecture plan. |

## Unsupported Feature Groups Requiring Design Before Broad Promotion

- `protobuf`, `dynamic`, `proto2`, `proto3`, `wrappers`, `enums`, and `fields`
- `checker` and `type_deduction`
- `macros`, comprehensions, and `optionals`
- `conversions`, `timestamps`, `fp_math`, and `math_ext`
- `string_ext`, `network_ext`, `bindings_ext`, `block_ext`, and `encoders_ext`

## Items Requiring Human Review

1. Confirm `cel-spec` local checkout should outrank all implementation code for semantic decisions.
2. Confirm whether `cel-go` should be the primary public API reference.
3. Confirm that the first roadmap should remain conformance-first, with performance harness setup as an early enabling slice rather than a later cleanup.
4. Confirm whether project-room artifacts should be committed or remain local planning files.
