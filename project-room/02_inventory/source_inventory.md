# Source Inventory

Project: Rust CEL evaluation library targeting native Rust evaluation with semantics as close as possible to Google's CEL libraries in Go, Java, and C++.

Target deliverables after review: implementation roadmap, conformance gap analysis, testing plan including performance testing, and Rust-idiomatic architecture plan.

This room is pointer-only. Original source trees are not copied. A complete generated path index is available at `project-room/02_inventory/full_file_index.tsv`.

## Search Roots

| Root | Role | Git head | Dirty entries | Notes |
|---|---:|---:|---:|---|
| `/Users/mnorth/Development/rust-cel` | target implementation | current checkout | 0 | Active conformance implementation checkout after the current slice is committed. |
| `/Users/mnorth/Development/cel-spec` | authoritative CEL spec and conformance corpus | `40e3bde` | 0 | User said this matters most |
| `/Users/mnorth/Development/cel-go` | primary reference implementation | `7b03f12` | 0 | Richest API/runtime reference |
| `/Users/mnorth/Development/cel-java` | reference implementation | `919ae0bc` | 0 | Useful for Java-style runtime/compiler surfaces |
| `/Users/mnorth/Development/cel-cpp` | reference implementation | `833bb0c8` | 0 | Useful for high-performance runtime architecture |

## Complete File Index Summary

| Repo | Tracked files indexed | High relevance | Medium relevance | Low relevance |
|---|---:|---:|---:|---:|
| `rust-cel` | 125 | 50 | 75 | 0 |
| `cel-spec` | 96 | 56 | 40 | 0 |
| `cel-go` | 796 | 0 | 232 | 564 |
| `cel-java` | 1073 | 0 | 894 | 179 |
| `cel-cpp` | 1120 | 0 | 906 | 214 |
| **Total** | **3210** | **106** | **2147** | **957** |

## Curated Source Inventory

| Source | Type | Date / currentness | Owner | Relevance | Authority | Key claims / content | Limitations | Intended use | Human-review notes |
|---|---|---|---|---|---|---|---|---|---|
| `/Users/mnorth/Development/cel-spec/README.md` | Spec overview | HEAD `40e3bde`, 2026-05-11 | Google CEL | High | Authoritative | CEL is small, fast, extensible, side-effect-free, and intended for interoperable expression evaluation. | Overview only, not enough for edge semantics. | Scope and non-goals for the roadmap. | Treat as north-star product constraints. |
| `/Users/mnorth/Development/cel-spec/doc/langdef.md` | Language definition | HEAD `40e3bde`, 2026-05-11 | Google CEL | High | Authoritative | Defines syntax, typing model, values, name resolution, operator precedence, and required minimum nesting/repetition support. | Long-form prose; conformance tests still decide executable details. | Architecture requirements for parser, checker, evaluator, and limits. | Highest-priority spec document after conformance data. |
| `/Users/mnorth/Development/cel-spec/tests/README.md` | Conformance guidance | HEAD `40e3bde`, 2026-05-11 | Google CEL | High | Authoritative | Conformance files are executable complementary spec; implementations should also have unit tests and benchmarks. | Does not prescribe Rust harness details. | Testing plan foundation. | Explicitly supports adding Rust unit tests and benchmarks beyond corpus tests. |
| `/Users/mnorth/Development/cel-spec/tests/simple/testdata/*.textproto` | Conformance corpus | HEAD `40e3bde`, 2026-05-11 | Google CEL | High | Authoritative | Defines simple parse, check, and eval behavior across 2454 current cases mirrored by `rust-cel` manifest. | Some extension files have no section/test counts from simple regex because they may use alternate structure or no cases. | Primary source for conformance gap analysis and slice ordering. | Use case IDs, not aggregate counts alone, when promoting slices. |
| `/Users/mnorth/Development/cel-spec/proto/cel/expr/syntax.proto` | Canonical AST schema | HEAD `40e3bde`, 2026-05-11 | Google CEL | High | Authoritative | Defines `ParsedExpr`, `Expr`, calls, selects, list/map/message creation, comprehensions, and source info. | Schema alone does not define all runtime semantics. | AST compatibility and parser/checker architecture. | Rust AST should eventually round-trip through this model. |
| `/Users/mnorth/Development/cel-spec/proto/cel/expr/checked.proto` | Checked AST and type schema | HEAD `40e3bde`, 2026-05-11 | Google CEL | High | Authoritative | Defines `CheckedExpr`, reference map, type map, declarations, primitive/list/map/function/message/type forms. | Does not implement inference. | Checker architecture, type model, and capability envelope. | Major current gap in `rust-cel`. |
| `/Users/mnorth/Development/cel-spec/proto/cel/expr/value.proto` | Runtime value schema | HEAD `40e3bde`, 2026-05-11 | Google CEL | High | Authoritative | Defines CEL value envelope including primitive, enum, object, map, list, and type values. | No Rust memory model guidance. | Runtime `Value` expansion and protobuf interop plan. | Current Rust value model has descriptor-free object literals and scoped enum values but still lacks protobuf-backed object values. |
| `/Users/mnorth/Development/rust-cel/README.md` | Project overview | current checkout, 2026-05-26 | rust-cel | High | Supporting | States conformance-first workflow and manifest discipline. | Some wording appears stale because parser/evaluator slices now exist. | Project constraints and workflow invariants. | Flagged in conflict log as stale wording. |
| `/Users/mnorth/Development/rust-cel/conformance/manifest.toml` | Status manifest | current checkout, 2026-05-26 | rust-cel | High | Supporting | Mirrors all upstream simple corpus cases with status, feature, source, reason. Current audit: 2454 pass, 0 unsupported, no xfail. | No issue tracking metadata; pass status still includes fixture-scoped implementation bridges. | Gap analysis source of truth for current implementation status. | Needs roadmap grouping by feature and dependency beyond pass counts. |
| `/Users/mnorth/Development/rust-cel/crates/cel/src/lib.rs` | Public Rust API | current checkout, 2026-05-26 | rust-cel | High | Supporting | Defines `Env`, `Program`, `Activation`, `EvalResult`, `Value`, `Type`, `FunctionDecl`, `FunctionOverload`, error categories, `Program::output_type`, scoped expression-local type deduction, check-only optional/flexible-list type deduction, declared-function result type instantiation, receiver map element typing, list-add element propagation, and scoped nested-message type metadata. | No full provider story, canonical AST output, complete overload resolution, or descriptor-backed checker yet. | Architecture plan baseline. | API needs compatibility direction before large feature expansion. |
| `/Users/mnorth/Development/rust-cel/crates/cel/src/parser.rs` | Current parser | current checkout, 2026-05-26 | rust-cel | High | Supporting | Recursive-descent parser for current conformance subset: literals, lists, maps, optional aggregate entries, descriptor-free message literals, calls, receiver calls including macro-shaped calls, indexing, optional indexing, selects, optional selects, conditionals, arithmetic/logical operators, absolute namespace roots, whitespace, and line comments. | No canonical protobuf AST output, macro expansion into comprehension nodes, or full checker-backed name resolution. | Parser gap roadmap. | Must preserve current passing parse cases while adding macro/canonical AST support. |
| `/Users/mnorth/Development/rust-cel/crates/cel/src/eval.rs` | Current evaluator | current checkout, 2026-05-26 | rust-cel | High | Supporting | Evaluates current subset with value/error/unknown outcomes, logical short-circuiting, arithmetic, primitive conversions, optional values/chaining/aggregate entries, descriptor-free object literals and field selection, descriptor-free conformance protobuf presence semantics, scoped proto2 extension accessors, legacy and strong conformance enum constants/defaults/fields, dynamic well-known JSON value/list/struct/Any adaptation, scoped conformance Any packing/unpacking, CEL type values, base64, `cel.bind`, lazy `cel.block` slots, strings.quote, strings.format core clauses, timestamp/duration functions, math extension functions, network IP/CIDR extension functions, equality, indexing, selects, map/object field presence, membership, size, string receiver methods, and list/map receiver comprehension macros. | No checker-driven dispatch, protobuf descriptor-backed values, functions registry, canonical comprehension AST, or cost limits. | Runtime implementation roadmap. | Keep tests spec-derived before promoting manifest cases. |
| `/Users/mnorth/Development/rust-cel/crates/cel-conformance/src/runner.rs` | Native conformance runner | current checkout, 2026-05-26 | rust-cel | High | Supporting | Runs corpus according to manifest status and classifies pass, unsupported, xfail, unexpected pass/failure, including check-only type-only outcomes and supported `type_env` ident/function declarations. | Executes current native API only; unsupported bindings and unsupported `type_env` declaration forms still fail closed for pass cases. | Conformance verification harness. | Add per-case assertions for each slice, not only aggregate counts. |
| `/Users/mnorth/Development/rust-cel/crates/cel-conformance/src/corpus.rs` | Corpus loader | current checkout, 2026-05-26 | rust-cel | High | Supporting | Loads vendored textproto corpus and converts expected values, errors, unknowns, bindings, metadata, typed-result type keys, type-only expected results, supported ident/function `type_env` declarations, wrapper `Any` payloads, well-known JSON value/list/struct payloads, scoped descriptor-free Any payloads, and bracketed proto2 extension fields into native structures. | Falls back to metadata parsing when full textproto parse fails; the type-deduction fallback is intentionally scoped to the upstream file that needs it. | Harness robustness and feature-unlock planning. | Needs expansion as expected result forms broaden. |
| `/Users/mnorth/Development/rust-cel/crates/cel-conformance/tests/native_runner.rs` | Native runner regression test | current checkout, 2026-05-26 | rust-cel | High | Supporting | Asserts clean promoted core expression slice and current pass count of 2454, plus specific promoted IDs for size, membership, map/object presence, quoted map fields, qualified identifier resolution, bound, dynamic ordering, numeric and primitive conversion, CEL type reflection, namespace qualified lookup, namespace container resolution, absolute namespace disambiguation, base64 encoder extension, the complete plumbing, string extension, macros, namespace, dynamic, bindings_ext, optionals, block_ext, network_ext, enums, wrappers, protobuf, proto2, proto2_ext, proto3, checker, and type_deduction corpora, timestamp/duration runtime, floating-point math, math extension, explicit message literal/object field, descriptor-free object expected-value/message-literal container, protobuf wrapper equality/unset-field, wrapper literal/binding adaptation, protobuf dynamic comparison, descriptor-free proto3 default-field, descriptor-free wrapper field-assignment, dynamic well-known JSON value/list/struct, remaining dynamic Any/WKT conversion, bindings extension macro, block extension macro, descriptor-free message binding, CEL optional extension, CEL network extension, legacy enum-as-int, protobuf presence, protobuf JSON/null adaptation, descriptor-free expected-object scalar decoding, descriptor-free well-known field decoding, descriptor-free proto2 extension accessor, first scoped type-deduction, check-only type-deduction, wrapper type-deduction, legacy nullable type-deduction, declared-function type-deduction, nested-message type-deduction, and plumbing synthetic error-result slices. | Aggregate count can still mask unrelated per-case drift outside named slices. | Test plan baseline. | Future promotions should add per-ID assertions. |
| `/Users/mnorth/Development/cel-go/README.md` | Reference implementation overview | HEAD `7b03f12`, 2026-05-21 | Google CEL Go | Medium | Supporting | Describes compile/evaluate flow, optional but encouraged checking, macro expansion, stateless thread-safe cached programs, partial state, and performance metadata. | Go-specific API and type system. | North-star API and product behavior. | Strong reference for Rust public API shape and evaluation lifecycle. |
| `/Users/mnorth/Development/cel-go/cel/program.go` | Go program API/runtime assembly | HEAD `7b03f12`, 2026-05-21 | Google CEL Go | Medium | Supporting | Defines `Program`, `Eval`, `ContextEval`, activations, partial activations, eval details, cost tracking, dispatcher, interpretable construction, and program options. | Go-specific interfaces and reflection/adaptation. | Rust runtime API and performance/cost feature planning. | Useful model for thread-safe compiled programs. |
| `/Users/mnorth/Development/cel-go/interpreter/interpreter.go` | Go interpreter core | HEAD `7b03f12`, 2026-05-21 | Google CEL Go | Medium | Supporting | Defines interpreter planning, evaluation observers, eval state, cancellation, exhaustive eval, and interruptable eval. | Implementation idioms do not directly map to Rust ownership. | Runtime architecture and observability plan. | Use behavior and layering, not Go object model, as guidance. |
| `/Users/mnorth/Development/cel-go/test/bench/bench_test.go` and related Go benchmark files | Benchmarks | HEAD `7b03f12`, 2026-05-21 | Google CEL Go | Medium | Supporting | Provides performance reference categories and benchmark style. | Go benchmark numbers are not directly comparable to Rust. | Performance testing plan inputs. | Use workload shapes, not raw Go numbers, as Rust gates. |
| `/Users/mnorth/Development/cel-java/runtime/src/main/java/dev/cel/runtime/CelRuntime.java` | Java runtime API | HEAD `919ae0bc`, 2026-05-20 | Google CEL Java | Medium | Supporting | Defines thread-safe runtime, immutable programs, map/message/custom resolver evaluation, tracing, unknown context, and incremental evaluation. | Java-specific object and exception model. | Capability envelope and API completeness checks. | Helpful for unknown tracking and tracing roadmap. |
| `/Users/mnorth/Development/cel-cpp/eval/public/cel_expr_builder_factory.cc` | C++ expression builder | HEAD `833bb0c8`, 2026-05-21 | Google CEL C++ | Medium | Supporting | Shows runtime environment initialization, descriptor/message factory wiring, AST transforms, constant folding, regex precompilation, select optimization, and comprehension vulnerability checks. | C++-specific memory and protobuf APIs. | High-performance architecture and optimizer roadmap. | Strong reference for staged builder/runtime options. |
| `/Users/mnorth/Development/cel-cpp/eval/eval/evaluator_core.h` | C++ evaluator core | HEAD `833bb0c8`, 2026-05-21 | Google CEL C++ | Medium | Supporting | Defines flat execution steps, reusable evaluator state, stack, iterator stack, comprehension slots, type provider, arena, descriptor pool, unknown/missing attribute handling, and iteration limits. | C++ stack-machine shape requires Rust adaptation. | High-performance evaluator architecture target. | Most relevant source for Rust performance-oriented runtime design. |
| `/Users/mnorth/Development/cel-cpp/eval/tests/*benchmark*` | C++ benchmarks | HEAD `833bb0c8`, 2026-05-21 | Google CEL C++ | Medium | Supporting | Provides evaluator, allocation, expression builder, and modern benchmark workloads. | Build/run details are Bazel/C++ specific. | Rust benchmark workload selection. | Use to design Criterion or divan benchmark groups. |

## Current Conformance Status

`cargo run -p xtask -- conformance-audit` currently reports:

| Status | Count |
|---|---:|
| Pass | 2454 |
| Unsupported | 0 |
| Xfail | 0 |

Audit errors: missing manifest entries 0, stale manifest entries 0, duplicate manifest entries 0, unreasoned entries 0, missing source files 0, upstream commit mismatch false.

## Feature-Level Manifest Counts

| Feature | Pass | Unsupported | Notes |
|---|---:|---:|---|
| `checker` | 47 | 0 | Complete in manifest |
| `type_deduction` | 47 | 0 | Complete in manifest |
| `protobuf` | 483 | 0 | Complete in manifest |
| `proto2` | 136 | 0 | Complete in manifest |
| `proto2_ext` | 18 | 0 | Complete in manifest |
| `plumbing` | 5 | 0 | Complete in manifest |
| `basic` | 43 | 0 | Complete in manifest |
| `bindings_ext` | 8 | 0 | Complete in manifest |
| `comparisons` | 406 | 0 | Complete in manifest |
| `conversions` | 109 | 0 | Complete in manifest |
| `dynamic` | 226 | 0 | Complete in manifest |
| `enums` | 85 | 0 | Complete in manifest |
| `proto3` | 85 | 0 | Complete in manifest |
| `network_ext` | 69 | 0 | Complete in manifest |
| `optionals` | 70 | 0 | Complete in manifest |
| `block_ext` | 37 | 0 | Complete in manifest |
| `wrappers` | 36 | 0 | Complete in manifest |
| `encoders_ext` | 4 | 0 | Complete in manifest |
| `fields` | 60 | 0 | Complete in manifest |
| `fp_math` | 30 | 0 | Complete in manifest |
| `integer_math` | 64 | 0 | Complete in manifest |
| `lists` | 39 | 0 | Complete in manifest |
| `logic` | 30 | 0 | Complete in manifest |
| `macros` | 90 | 0 | Complete in manifest |
| `math_ext` | 199 | 0 | Complete in manifest |
| `namespace` | 14 | 0 | Complete in manifest |
| `parser` | 219 | 0 | Complete in manifest |
| `string` | 51 | 0 | Complete in manifest |
| `string_ext` | 216 | 0 | Complete in manifest |
| `timestamps` | 76 | 0 | Complete in manifest |
