# Capability Envelope Inputs

This is a preparation artifact for the later Rust-idiomatic architecture plan.
It compares current `rust-cel` surfaces with authoritative CEL semantics and
the Go, Java, and C++ reference implementation surfaces. It is not the final
architecture plan.

## Capability Matrix

| Capability | Current rust-cel status | Spec / reference evidence | Planning implication |
|---|---|---|---|
| Parse/check/evaluate lifecycle | Partial. `Env` exposes parse, check, compile, reusable `Program`, and `Program::output_type`, but checking is still scoped and descriptor-free. | `cel-go` treats parse/check as more expensive than evaluation and recommends ahead-of-time compile. | Preserve the lifecycle shape, but replace scoped checking with real checked AST and metadata. |
| Canonical parsed AST | Partial. `Env::parse` now expands the standard receiver macros `exists`, `all`, `existsOne`/`exists_one`, `filter`, `map`, `transformList`, and `transformMap` into Rust-native canonical comprehension nodes; `Env::parse_with_macros(..., false)` preserves raw source-level calls for compatibility paths. `NativeConformanceService` emits canonical `ParsedExpr` trees for the native AST subset, including operators, selects, calls, list/map/message creation, optional aggregate markers, source line offsets, `has()` presence selects, the same canonical comprehension expansion, and `SourceInfo.macro_calls` entries for expanded `has()` and standard receiver macros. `ParseRequest.disable_macros` keeps `has()` and receiver-macro surfaces as ordinary calls with no macro-call metadata. Eval and check can consume inbound protobuf expression trees for that subset, including canonical comprehension loop nodes. | `cel-spec/proto/cel/expr/syntax.proto` defines canonical `ParsedExpr`, `Expr`, source info, calls, selects, list/map/message creation, comprehensions, and macro-call metadata. | Add fuller checked AST metadata and descriptor-backed conversion so CEL protos become a complete interchange format, not only a native-subset bridge. |
| Static checking | Partial. Current `Env::check` infers output types for literals, homogeneous aggregates, descriptor-free message literals, representative proto2/proto3 `TestAllTypes` scalar, repeated, map, wrapper, well-known, enum, and nested-message fields, descriptor-free conformance enum constants, indexing, simple operators, `has()` presence tests, `type(...)` conversion results and unshadowed CEL type denotations as `type<T>`, string receiver predicates, network extension `net.IP`/`net.CIDR` constructors and receivers, flexible empty lists, optional abstract types, nullable optional candidates, supported `type_env` ident and function declarations, declared overload result instantiation, receiver map element typing, list-add element propagation, and scoped nested-message field metadata, but it still lacks full overload resolution and general descriptor metadata. | `cel-spec` defines gradual typing and `CheckedExpr`; `cel-go` says checking can reject invalid expressions and improve evaluation performance. | Checker must become a core subsystem, not an optional wrapper. |
| Reference/type metadata | Partial. Current `CheckedAst` stores only an output type, while the conformance-service adapter now fills native-subset protobuf type-map entries and basic references for calls, declared identifiers, container-qualified message creation, descriptor-free `TestAllTypes` field selects and enum constants, `has()` test-only presence selects, declared function overload IDs, qualified select prefixes that resolve to declarations, CEL type-denotation references including `net.IP`/`net.CIDR`, comprehension-local type metadata for parser-expanded standard receiver macros, and built-in overload IDs for the native arithmetic, relation, equality, logical, membership, index, and ternary operator subset, including declared timestamp/duration operator forms and generated comprehension loop predicates. It also covers core standard functions for size, conversions including `type()` and CEL type-denotation output encoded as `type<T>`, string receiver predicates, timestamp/duration accessors, plus CEL-Go-declared overload IDs for encoders, strings, math, optionals, optional select/index operators, and `cel.block`, and deterministic rust-cel compatibility overload IDs for the supported `network_ext` subset. It still lacks complete reference maps, descriptor-backed field metadata, full canonical macro/comprehension metadata, and checker-owned metadata. | `checked.proto` defines reference maps, type maps, declarations, primitive/list/map/function/message/type forms. | Runtime planning should consume checker metadata for function dispatch and field access. |
| Standard primitive values | Partial. Current `Value` supports null, bool, int, uint, double, string, bytes, timestamp, duration, list, map, descriptor-free object literals, optional values, type values, and scoped protobuf enum values. Legacy protobuf enum conformance maps enum constants and fields to ints. | `langdef.md` maps protobuf enum values to int; `timestamps.textproto`, `optionals.textproto`, and `enums.textproto` cover well-known time, optional, and enum behavior. | Current primitive, optional, well-known time, legacy enum, and strong enum baselines are useful, but protobuf-backed object semantics remain open. |
| Protobuf/object values | Partial. Message literals can preserve explicit fields and support field reads, equality, type reflection, scoped `has()` presence semantics for conformance `TestAllTypes`, wrapper equality unboxing, wrapper literal/binding primitive adaptation, descriptor-free wrapper field assignment for conformance `TestAllTypes`, scoped legacy and strong enum field/default adaptation, descriptor-free unsigned/fixed/bytes expected-object scalar decoding, descriptor-free well-known field expected-object decoding, dynamic well-known JSON value/list/struct/Any adaptation, scoped conformance Any packing/unpacking, and unset wrapper-field null selection, but there is no general descriptor or field-provider layer. | `value.proto` includes enum, object, map, list, and type values; `cel-go` README calls out first-class JSON and Protocol Buffers. | Needs an explicit protobuf/host-data layer before broad proto conformance groups can move. |
| Function registry and overload dispatch | Partial. Current checker can load simple `type_env` function declarations and instantiate declared call result types; the evaluator still has hard-coded calls, receiver methods, and qualified extension functions including `base64`, `strings`, `math`, and `optional`; `cel.bind` and `cel.block` are handled as macro-style qualified calls. | `cel-go` program construction uses function bindings/dispatchers; CEL is extensible through host-provided functions. | Replace hard-coded dispatch with typed overload registry while keeping fast built-ins. |
| Macros and comprehensions | Partial. Current runtime evaluates parser-expanded standard receiver macros, `cel.bind`, and non-protobuf `cel.block` fixture cases over lists and maps, including two-variable comprehensions and lexical shadowing. The native AST has a generic comprehension loop for parser output and inbound protobuf ASTs, service parse output expands the standard receiver macros through `transformMap` into canonical protobuf comprehensions, records original expanded calls in `SourceInfo.macro_calls`, and inbound `transformMap` comprehensions execute through the internal `cel.@mapInsert` helper. `has()` still lowers to a service-side presence select rather than a native canonical AST node, but checked metadata now types that presence select as bool. | `syntax.proto` defines comprehensions and macro-call metadata; `cel-go` expands macros at parse time; `langdef.md` documents comprehension name-resolution behavior. | Keep the promoted runtime behavior, then add checker-owned macro metadata, cost/iteration limits, and broader canonical AST compatibility. |
| Partial evaluation and unknowns | Partial. Current `EvalResult` preserves unknowns and logical unknown/error precedence for bound unknown identifiers. | `cel-go` README documents partial state and residual evaluation; `cel-java` exposes partial vars and unknown-context advancement. | Keep explicit unknown outcome, then add attribute patterns, residual/prune support, and incremental evaluation later. |
| Evaluation tracing | Missing. No listener/eval-state API. | `cel-java` runtime exposes trace methods with evaluation listeners; `cel-go` exposes eval details and state tracking. | Add tracing only after stable expression ids and planned/canonical AST exist. |
| Cost limits and cancellation | Missing. No cost tracker, context cancellation, or iteration guard API. | `cel-go` program options include cost/cancellation surfaces; `cel-cpp` runtime options include comprehension max iterations. | Performance plan should include cost accounting and bounded execution as first-class runtime options. |
| High-performance execution plan | Missing. Current evaluator recursively walks AST. | `cel-cpp` uses expression steps, execution paths, reusable evaluator state, value stack, iterator stack, comprehension slots, and type providers. | Introduce planned executable representation after benchmarks exist, not before measuring. |
| Reusable evaluation state | Missing. Current evaluation allocates through recursive value construction. | `cel-cpp` has `FlatExpressionEvaluatorState` with reusable stacks and slots. | Candidate optimization layer once benchmark harness reveals allocation hot spots. |
| Regex/string optimization | Partial. Current evaluator uses `regex::Regex` in evaluation paths. | `cel-cpp` builder has regex precompilation optimization; `cel-go` has program construction and optimizer surfaces. | Precompile regexes during program planning/checking where expressions are static. |
| Constant folding/select optimization | Missing. | `cel-cpp` builder wires constant folding, qualified-reference resolution, select optimization, and AST transforms. | Add as optimizer passes after canonical AST and checker metadata are available. |
| Benchmark harness | Missing. No Rust benchmark crate or configured benchmark suite found. | `cel-spec/tests/README.md` says implementations should have benchmarks; Go and C++ repos include benchmark workloads. | Add benchmark harness early, before evaluator architecture rewrites. |
| Conformance infrastructure | Strong. Manifest, corpus loader, matcher, runner, audit, and probe artifacts exist. | Current audit reports 2454 pass, 0 unsupported, no manifest drift. | Preserve the all-pass gate while using future slices to replace fixture-scoped behavior with general implementation architecture. |

## Current Implementation Strengths To Preserve

- Explicit value/error/unknown outcome modeling.
- Conformance manifest discipline and drift audit.
- Spec-derived unit tests for promoted behavior.
- Small slice workflow with per-case assertions for promoted groups.
- Simple public `Env` -> `Program` shape that can evolve toward Go-style lifecycle.

## Capability Groups That Block Full Compliance

1. Checker and canonical AST compatibility.
2. Protobuf/host object integration.
3. Macro metadata, bounded comprehension execution, and advanced macro compatibility.
4. Function registry and overload resolution.
5. Planned high-performance evaluator with reusable state and optimizer passes.
6. Performance benchmark harness and regression gates.
7. Tracing, residual/partial evaluation, cost accounting, and cancellation.

## Review Questions

1. Should the final architecture plan target a Go-like public API first, while
   borrowing evaluator internals from C++?
2. Should canonical CEL proto compatibility be an explicit milestone before
   broad protobuf conformance work?
3. Should the benchmark harness be created before any evaluator rewrite, even
   if early numbers are not yet optimized?
4. Should tracing/residual evaluation be deferred until expression ids and
   planned execution are stable?

## Drafting Use

Use this artifact to ensure the final architecture plan covers the same broad
capability envelope as the Google libraries without turning implementation
details from Go, Java, or C++ into direct Rust design constraints.
