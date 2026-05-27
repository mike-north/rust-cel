# Working Brief

## Project And Deliverables

Project: a native Rust CEL evaluation library that reaches conformance-test compliance and a high-performance capability envelope comparable to Google's CEL libraries in Go, Java, and C++.

Requested deliverables after room review:

1. Implementation roadmap that accounts for work already completed.
2. Conformance gap analysis feeding the roadmap.
3. Testing plan including performance testing.
4. Rust-idiomatic architecture plan capable of reaching the same broad capability envelope as Google's Go CEL library.

This is not the final roadmap. It is the room-preparation brief for review.

## Source Hierarchy

| Priority | Source group | Use |
|---:|---|---|
| 1 | `/Users/mnorth/Development/cel-spec` | Authoritative semantics, canonical protos, conformance corpus |
| 2 | `/Users/mnorth/Development/rust-cel/conformance/manifest.toml` and conformance tooling | Current implementation status and verification gates |
| 3 | `/Users/mnorth/Development/rust-cel/crates/cel/src/*` and tests | Current Rust API, parser, evaluator, value model, and behavior |
| 4 | `/Users/mnorth/Development/cel-go` | Primary API and lifecycle reference |
| 5 | `/Users/mnorth/Development/cel-cpp` | High-performance evaluator/builder reference |
| 6 | `/Users/mnorth/Development/cel-java` | Runtime, tracing, unknown, and capability-envelope cross-check |

## Key Facts

- The room indexed 3210 tracked source paths and intentionally copied no source trees.
- `cel-spec` is at `40e3bde`; the vendored `rust-cel/third_party/cel-spec` pin matches it.
- Current `rust-cel` audit is clean: 2454 pass, 0 unsupported, 0 xfail, and no manifest drift errors.
- Fully passing manifest feature groups include `basic`, `logic`, `lists`,
  `string`, `integer_math`, `fp_math`, `math_ext`, `network_ext`, `fields`,
  `encoders_ext`, `conversions`, `timestamps`, `string_ext`, `macros`,
  `namespace`, `comparisons`, `parser`, `dynamic`, `bindings_ext`,
  `optionals`, `block_ext`, `enums`, `wrappers`, `protobuf`, `proto2`,
  `proto2_ext`, `proto3`, `checker`, `type_deduction`, and `plumbing`.
- No manifest feature group is currently partially passing.
- There are no unsupported cases in the current vendored simple corpus.
- Current Rust implementation includes a parser and evaluator for a meaningful expression subset, including container and absolute namespace identifier resolution, descriptor-free message literals/object field selection and protobuf presence semantics for conformance `TestAllTypes`, descriptor-free object expected-value parsing with scoped unsigned/fixed/bytes scalar decoding and well-known field decoding, descriptor-free proto2 extension bindings plus direct and `proto.hasExt`/`proto.getExt` accessors, descriptor-free wrapper field-assignment parsing, message literal container qualification, protobuf wrapper equality, protobuf wrapper literal/binding primitive adaptation, protobuf dynamic comparison, descriptor-free proto3 default fields, legacy protobuf enum-as-int constants/defaults/fields, dynamic well-known JSON value/list/struct/Any adaptation, scoped conformance Any packing/unpacking, unset wrapper-field null selection, receiver-style comprehension macros, `cel.bind` local-binding macros, lazy `cel.block` indexed slots for the CEL spec block-extension fixtures, timestamp/duration runtime support, optional values/chaining/aggregate entries, network IP/CIDR extension values/functions, and the currently promoted string extension corpus. The checker now has scoped type-deduction slices for literals, homogeneous aggregates, descriptor-free `TestAllTypes` messages, selected stable fields, indexing, string receiver predicates, check-only type-only results, flexible empty-list unification, optional abstract type unification, supported `type_env` ident and function declarations, declared-function overload result instantiation, receiver map element typing, list-add element propagation, scoped nested-message field metadata, wrapper promotion/null assignability, and legacy nullable message/well-known type unification; it still lacks canonical AST and descriptor-backed checking.
- No Rust benchmark harness or performance gate exists yet.

## Preliminary Roadmap Shape

This is a working outline, not the final deliverable.

1. Preserve the conformance-first workflow.
   - Keep every promoted case tied to spec-derived Rust unit tests and manifest updates.
   - Add per-case runner assertions for promoted slices.

2. Establish performance testing early.
   - Add benchmark harness and baseline workloads before major architecture changes.
   - Use Go and C++ benchmark workload categories for parse, compile, eval, allocations, maps/lists, string/regex, unknowns, and protobuf-heavy evaluation.

3. Preserve the all-pass conformance baseline while broadening real capability.
   - Treat the all-pass manifest as a regression gate, not proof of a complete CEL implementation.
   - Continue with architecture slices that replace fixture-scoped behavior with general checker, protobuf, and runtime provider support.
   - Keep slices small and fully verified.

4. Design the full checker and canonical AST compatibility.
   - Align Rust AST/checker output with `ParsedExpr` and `CheckedExpr`.
   - Implement declarations, type map, reference map, overload resolution, and typed function dispatch.

5. Design high-performance execution plan.
   - Move from direct recursive evaluation toward a reusable planned representation once benchmarks exist.
   - Include constant folding, regex precompilation, bounded comprehension execution, reusable evaluation state, unknown/error propagation, and cost/iteration limits.

6. Add real protobuf and host data integration.
   - The current conformance pass is descriptor-free and fixture-scoped; define descriptor/type-provider strategy, message value representation, enum/object/type values, field selection, wrappers, well-known types, extensions, and dynamic JSON/protobuf adaptation.

7. Add remaining extensions and advanced libraries.
   - Canonical macro expansion should still be revisited with the checker/AST architecture even though the native runner now covers the current macro corpus through receiver-style runtime evaluation.

## Preliminary Testing Plan Shape

- Unit tests first for each slice, derived from `cel-spec` behavior or specific intended outcomes.
- Native conformance runner tests for promoted case IDs and aggregate count.
- `cargo run -p xtask -- conformance-audit` as the manifest drift gate.
- Full workspace test, clippy, fmt, and diff checks before each checkpoint.
- Add performance benchmarks before claiming high-performance progress.
- Add benchmark regression thresholds once Rust baselines stabilize.

## Preliminary Architecture Shape

- Public API should likely remain `Env` -> parse/check/compile -> reusable `Program`, with Rust-first builder and provider traits.
- Internal architecture should separate source parsing, canonical AST conversion, checking, planning, and evaluation.
- Checker output should feed evaluation performance through resolved references, typed overloads, and field access metadata.
- Runtime should model CEL value, error, and unknown outcomes explicitly and preserve logical unknown/error precedence.
- High-performance evaluator should eventually use planned steps and reusable state, informed by `cel-cpp`, but expressed with Rust ownership and trait boundaries.
- Protobuf integration should be designed as an explicit layer rather than folded into primitive `Value` handling.

## Unsupported Or Conflicting Claims

- "High-performance" has no current quantitative target or Rust benchmark baseline.
- `rust-cel` README appears stale where it implies parser/evaluator work has not begun.
- The final public API compatibility target is not selected: Go-like, C++-style builder/runtime, Java-style runtime API, or a Rust-first hybrid.

## Review Items Before Drafting

1. Confirm the source hierarchy, especially `cel-spec` as highest authority.
2. Confirm whether `cel-go` should be the primary API reference.
3. Confirm the roadmap should set up benchmarks early.
4. Confirm whether to treat README staleness as in-scope later.
5. Confirm whether the generated project-room artifacts should remain local or be committed.

Stop here for review. Do not draft the final roadmap, gap analysis, testing plan, or architecture plan until the inventory and working brief are accepted.
