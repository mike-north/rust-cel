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

- The room indexed 3216 tracked source paths and intentionally copied no source trees.
- `cel-spec` is at `40e3bde`; the vendored `rust-cel/third_party/cel-spec` pin matches it.
- Current `rust-cel` audit is clean: 2758 pass, 0 unsupported, 0 xfail, no duplicate canonical mined cases, and no manifest drift errors. This includes 2454 upstream simple cases plus 304 mined suite-format cases covering optional-library behavior, deterministic expression inputs including dependency chains, supported `env.imports` for built-in and descriptor-backed qualified type names plus conflicting-import and bare-name rejection, supported `env.extensions` for optional, regex, sets, strings, lists, encoders, math, network, bindings, block, comprehensions, and protos libraries including CEL-Go canonical names and aliases for promoted extension metadata, supported CEL-Go `sets` metadata, expanded regex extract/extractAll/replace behavior and error cases, `hasExt` and typed `getExt` extension accessors plus latest/numeric extension-version metadata plus duplicate-version validation, bindings-library v0/v1 block-helper gating, optional-library v1/v2 helper gating, math-library v0/v1/v2 helper gating including covered v1 scalar rounding, absolute/sign, floating-point classification, and bitwise helper families, strings-library v0/v1/v2/v3 helper gating for `charAt`, `indexOf`, `lastIndexOf`, `lowerAscii`, `replace`, `split`, `substring`, `trim`, `upperAscii`, `strings.quote`, `format`, list `join`, and `reverse`, lists-library v0/v1/v2 helper gating for `slice`, `flatten`, list `reverse`, `lists.range`, `distinct`, `sort`, and `sortBy`, unknown-extension rejection, invalid-version rejection, duplicate same-version idempotence, and conflicting-version rejection, macro-call-tracking, cross-type numeric comparison, backtick escape syntax, and JSON field-name feature metadata, unknown enabled/disabled feature rejection, standard validator metadata plus unsupported-validator fail-closed coverage, default `env.stdlib`, `stdlib.disable_macros`, per-name macro subsets including `exists` and `all` with rejected unlisted/excluded and conflicting include/exclude macro coverage, name-level and overload-specific stdlib function subsets including string conversion, string/int addition, global/receiver size overload splits, and checker-time no-match diagnostics for size, string predicates, covered standard conversions, covered arithmetic and relation operators, and covered relation operators, invalid mixed include/exclude metadata, non-function declaration validation, and empty-overload-ID validation with rejected unlisted/excluded function and overload coverage, no-stdlib declaration metadata and missing-, duplicate-, overlapping-, and unmatched-overload declaration validation, explicit declared-function and instance-function overload IDs, missing, duplicate, overlapping, and unmatched declared-function overload rejection, result-expression fixture semantics, context-expression and context-message input contexts, context variables, descriptor-backed `message_type_extension` scalar, enum-label, textproto repeated-scalar, map-entry enum-label/varint/fixed-width/zig-zag/signed-fixed/bytes/floating-point scalar, nested-field, packed/unpacked repeated scalar, enum constant, enum type-constructor, declared-message field metadata including nested declared-message field typing, descriptor-backed suite textproto/binary value decoding for context messages and declared message inputs including binary zig-zag, double, float, signed varint, and unsigned varint map counterpart paths, proto3 default-scalar and empty-repeated presence edges, unset proto3 default selection, descriptor-backed explicit proto2 scalar and enum default selection with absent-field has() semantics, unknown-field rejection, and message literal field validation, well-known duration/timestamp descriptor fields, well-known JSON `Struct`/`ListValue`/`Value` descriptor fields, protobuf wrapper descriptor fields, and google.protobuf.Any descriptor fields including bracketed payloads with embedded duration/timestamp, JSON WKT, packed scalar, scalar-map, nested-message-map, wrapper, FieldMask, and Empty fields, google.protobuf.FieldMask and Empty descriptor fields, and textproto Duration/Timestamp, Struct/ListValue/Value, wrapper, Any including bracketed payloads with embedded time, JSON WKT, packed scalar, scalar-map, nested-message-map, wrapper, FieldMask, and Empty fields, and FieldMask/Empty context-message values, and CEL aggregate literal rejection for duplicate message field names.
- The `env_config_support_matrix.tsv` denominator now tracks all 13 generated
  `Environment` fields, separating supported, partial, and metadata-only
  surfaces with explicit remaining-gap notes. The generated
  `cargo run -p xtask -- conformance-progress` snapshot currently reports 8
  closed fields out of 13, or 61.5%, and marks the suite environment schema
  full-conformance axis open.
- The `checked_metadata_support_matrix.tsv` denominator now tracks 18
  checked-AST metadata categories: 12 supported, 6 partial, and 0 missing.
  Remaining checked-metadata work is in the partial categories, especially
  descriptor-provider-backed field types and overload resolution. The generated
  progress snapshot reports 12 supported categories out of 18, or 66.7%, and marks the checked AST metadata
  full-conformance axis open.
- The generated progress report now separates raw admitted-case counts from
  full-conformance axes: the loaded-corpus regression gate is closed at
  2758/2758 and the performance-baseline archive gate is closed at 1/1, while
  suite environment schema and checked AST metadata remain open.
- The generated progress report also tracks nine broad full-conformance
  milestones. Only the loaded-corpus regression milestone is closed today:
  `roadmap_milestones_closed` is 1/9, or 11.1%. The support split is now 1
  supported, 8 partial, and 0 missing after adding the cross-process stdio
  harness for Parse/Check/Eval protobuf requests and the first public
  comprehension-iteration and expression-step runtime limits. The partial-eval
  milestone has also narrowed with public `Activation` attribute-pattern
  unknown support for root identifiers, qualified dotted roots, select and
  `has()` presence paths, constant and dynamic index qualifiers with CEL int/uint
  equality, wildcard qualifiers, merged unknown IDs, sibling non-overlap, and
  comprehension-local shadowing, plus public host function-result unknown
  propagation over stable IDs. The open milestone rows cover
  suite environment schema, checked AST metadata, descriptor-backed protobuf
  provider work, typed overload dispatch, upstream-driver service compatibility,
  performance threshold enforcement, runtime resource controls, and
  partial-eval/residual/tracing support.
- Audit metadata now reports one zero-case upstream file,
  `third_party/cel-spec/tests/simple/testdata/unknowns.textproto`, so the
  complete vendored simple corpus is visible even when a file has no manifest
  entries.
- Fully passing manifest feature groups include `basic`, `logic`, `lists`,
  `string`, `integer_math`, `fp_math`, `math_ext`, `network_ext`, `fields`,
  `encoders_ext`, `conversions`, `timestamps`, `string_ext`, `macros`,
  `namespace`, `comparisons`, `parser`, `dynamic`, `bindings_ext`,
  `optionals`, `block_ext`, `enums`, `wrappers`, `protobuf`, `proto2`,
  `proto2_ext`, `proto3`, `checker`, `type_deduction`, `plumbing`, and
  `suite_format` and `lists_ext`.
- No manifest feature group is currently partially passing.
- There are no unsupported executable cases in the current vendored simple corpus.
- The conformance corpus code now includes an initial `TestSuite` importer that
  normalizes common suite-format cases into the existing simple runner model:
  literal inputs, deterministic expression-valued inputs including dependency
  chains resolved independent of protobuf map ordering, deterministic result
  expressions, deterministic `context_expr` input contexts that evaluate to
  messages, deterministic `context_message` input contexts backed by decoded
  `Any` messages, supported `env.imports` metadata for protobuf type-name
  abbreviation, supported `env.extensions` metadata for the promoted optional,
  strings, lists, encoders, math, network, bindings, block, comprehensions, and protos
  extension subset with latest/numeric version recognition, optional-library
  v1/v2 helper gating, lists-library v0/v1/v2 helper gating including `distinct`, `sort`, and `sortBy`, unknown-extension rejection, invalid-version rejection, duplicate same-version idempotence, and conflicting-version rejection, macro-call-tracking,
  cross-type numeric comparison, backtick escape syntax, and JSON field-name
  feature metadata, unknown enabled/disabled feature rejection, default `env.stdlib`
  metadata, `stdlib.disable_macros`, per-name macro-subset parser metadata with rejected unlisted/excluded and conflicting include/exclude macro cases, excluded-function metadata, name-level included-function metadata, overload-specific function subset metadata with rejected unlisted/excluded and conflicting include/exclude function and overload cases, no-stdlib declaration metadata and missing-, duplicate-, overlapping-, and unmatched-overload declaration validation, fail-closed mixed `context_variable`/`declarations` metadata, scoped `context_variable` checker metadata for conformance
  `TestAllTypes`, descriptor-backed `message_type_extension` field metadata
  including protobuf map-entry and nested fields for simple context variables
  plus descriptor-backed fields and runtime value decoding for declared message variables,
  environment declarations, containers, result values, eval errors, unknowns,
  and check-only deduced types. Some non-default stdlib subsets are covered
  for the promoted macro/function/overload forms; other advanced environment
  options remain unsupported/fail-closed. Mined suite cases are now part of the manifest audit
  and are checked for duplicate canonical behavior against existing cases.
- Current Rust implementation includes a parser and evaluator for a meaningful expression subset, including container and absolute namespace identifier resolution, explicit type imports for simple-name protobuf message literals, descriptor-free message literals/object field selection and protobuf presence semantics for conformance `TestAllTypes`, descriptor-free object expected-value parsing with scoped unsigned/fixed/bytes scalar decoding and well-known field decoding, descriptor-free proto2 extension bindings plus direct and `proto.hasExt`/`proto.getExt` accessors, descriptor-free wrapper field-assignment parsing, message literal container qualification, protobuf wrapper equality, protobuf wrapper literal/binding primitive adaptation, protobuf dynamic comparison, descriptor-free proto3 default fields, legacy protobuf enum-as-int constants/defaults/fields, dynamic well-known JSON value/list/struct/Any adaptation, scoped conformance Any packing/unpacking, unset wrapper-field null selection, parser-expanded standard receiver comprehension macros, `cel.bind` local-binding macros, lazy `cel.block` indexed slots for the CEL spec block-extension fixtures, timestamp/duration runtime support, optional values/chaining/aggregate entries, optional-library v2 list `first`/`last`/`unwrap` helpers, lists-library `slice`, `flatten`, list `reverse`, `lists.range`, `distinct`, `sort`, and macro-like `sortBy` helpers, network IP/CIDR extension values/functions, the currently promoted string extension corpus, public attribute-pattern unknowns for partial activation, and public host function-result unknown propagation over stable IDs. The checker now has scoped type-deduction slices for literals, homogeneous aggregates, descriptor-free `TestAllTypes` messages, representative proto2/proto3 scalar, repeated, map, wrapper, well-known, enum, and nested-message fields, descriptor-free conformance enum constants, indexing, `type()` conversion and CEL type-denotation output as `type<T>`, string receiver predicates plus strings-extension `charAt`, `reverse`, `strings.quote`, and string `format` result typing, list extension `slice`, `reverse`, `lists.range`, `distinct`, `sort`, and `sortBy` result typing, network `net.IP`/`net.CIDR` constructors and receiver results, optional receiver result typing for `hasValue`, `value`, `or`, `orValue`, `optMap`, `optFlatMap`, `first`, `last`, `optional.unwrap`, and `unwrapOpt`, check-only type-only results, flexible empty-list unification, optional abstract type unification, supported `type_env` ident and function declarations with no-match overload diagnostics, descriptor-derived message field metadata and explicit defaults, declared-function overload result instantiation, declared-call no-match diagnostics, receiver map element typing, list-add element propagation, scoped nested-message field metadata, wrapper promotion/null assignability, and legacy nullable message/well-known type unification; it still lacks complete checked-AST output and a full descriptor-backed provider.
- The compatibility bridge has started with a source-backed in-process
  `NativeConformanceService` over the generated `ParseRequest`,
  `CheckRequest`, and `EvalRequest` protobufs. It now exercises all 2758
  loaded corpus cases through upstream-shaped messages,
  including supported service `type_env` identifier/function declarations with explicit declared function and instance-function overload IDs,
  typed-result comparison, the plumbing synthetic error result, CEL optional
  and network extension cases, suite import/extension/feature fail-closed metadata,
  suite default `env.stdlib`,
  `stdlib.disable_macros`, per-name macro subsets including rejection outcomes and conflicting include/exclude metadata, name-level and overload-specific function subsets including rejection outcomes, and no-stdlib declaration
  metadata, cross-type numeric feature metadata, standard validator metadata with unsupported-validator fail-closed coverage,
  and descriptor-free `TestAllTypes` object
  results for the scalar, enum, wrapper, nested message, proto2 extension, map,
  timestamp/duration, Any, Struct, Value, and ListValue field subset covered by
  the pinned service runner. Parse responses now include a canonical
  `ParsedExpr` tree for the native AST subset, including core operators,
  selects, calls, list/map/message creation, optional aggregate markers, source
  line offsets, `has()` presence selects, protos extension macro expansion to
  selects, and canonical comprehension expansion for `exists`, `all`,
  `existsOne`/`exists_one`, `filter`, `map`, `transformList`, `transformMap`,
  and `transformMapEntry`, with `SourceInfo.macro_calls` entries for expanded `has()`,
  protos extension macros, and standard receiver macros that retain the
  replacement expression IDs. The core parser now expands those
  standard receiver macros into native comprehension nodes by default, while
  `ParseRequest.disable_macros` uses raw parsing to keep those macro surfaces
  as calls and report no macro replacements. Eval can also execute inbound
  `ParsedExpr`/`CheckedExpr` expression trees, including canonical
  comprehension loop nodes and internal `cel.@mapInsert` transform-map and
  transform-map-entry steps,
  when no source-cache entry exists. Check can now
  validate inbound `ParsedExpr` expression trees for that same native AST
  subset without requiring a prior parse cache entry. Check responses now
  include native-subset type-map entries
  plus basic references for calls, declared identifiers, container-qualified
  message creation, descriptor-free conformance enum constants, and descriptor-derived suite enum constants, including overload IDs for
  declared function calls and select references for qualified declaration
  prefixes, CEL type-denotation references,
  `has()` test-only presence-select types,
  comprehension-local type metadata for parser-expanded standard receiver
  macros, plus built-in overload IDs for the native arithmetic, relation,
  equality, logical, membership, index, and ternary operator subset, including
  declared timestamp/duration operator forms and generated comprehension loop
  predicates, and core standard functions covering size, conversions including
  `type()` and CEL type-denotation output as `type<T>`, string receiver
  predicates, timestamp/duration accessors, and network extension abstract
  types and receiver result types, plus descriptor-free
  `TestAllTypes` field-select type entries for representative proto2/proto3
  scalar, repeated, map, wrapper, well-known, and nested-message fields. The
  service bridge also maps
  CEL-Go-declared overload IDs for the supported native extension subset:
  encoders, strings, lists, math unary/binary/list extrema, optionals, optional
  select/index operators, and `cel.block`, plus deterministic rust-cel
  compatibility overload IDs for supported network extension calls and
  comprehensions-v2 map/map insertion. Full checked-AST conversion,
  descriptor-backed field metadata, and checker-owned overload resolution are
  not implemented. The next service-bridge gaps are complete checked metadata,
  descriptor-backed protobuf support, and network transport.
- An initial Criterion benchmark harness exists for parse, compile, and eval
  baselines over conformance-derived workloads covering arithmetic,
  aggregates, strings/regex, macros, unknowns, optionals, network values,
  protobuf-shaped objects, and eval errors. It has a smoke test, compiles with
  `cargo bench -p cel --bench conformance_baselines --no-run`, and now has two
  accepted local baseline artifacts plus a review threshold policy. `cargo run
  -p xtask -- performance-summary [target/criterion]` converts Criterion
  estimates into candidate TSV summaries, and `cargo run -p xtask --
  performance-threshold-check [candidate.tsv]` compares those summaries to the
  latest archived baseline with a 20% mean-regression policy. CI now runs
  Criterion and validates that `target/performance-candidate.tsv` is generated.
  Host-matched CI threshold enforcement and broader protobuf/allocation
  workloads still do not exist.

## Preliminary Roadmap Shape

This is a working outline, not the final deliverable.

1. Preserve the conformance-first workflow.
   - Keep every promoted case tied to spec-derived Rust unit tests and manifest updates.
   - Add per-case runner assertions for promoted slices.

2. Establish performance testing early.
   - Keep benchmark workloads compiling before major architecture changes.
   - Maintain baseline measurements, keep the CI Criterion candidate-generation gate green, and broaden benchmark coverage before evaluator rewrites.
   - Use Go and C++ benchmark workload categories for parse, compile, eval, allocations, maps/lists, string/regex, unknowns, and protobuf-heavy evaluation.

3. Preserve the all-pass conformance baseline while broadening real capability.
   - Treat the all-pass manifest as a regression gate, not proof of a complete CEL implementation.
   - Continue with architecture slices that replace fixture-scoped behavior with general checker, protobuf, and runtime provider support.
   - Keep slices small and fully verified.

4. Design the full checker and canonical AST compatibility.
   - Align Rust AST/checker output with `ParsedExpr` and `CheckedExpr`.
   - Implement declarations, type map, reference map, overload resolution, and typed function dispatch.
   - Extend the conformance-service inbound canonical AST checker beyond the
     native AST subset, then add full checked-AST conversion.
   - Keep the service-backed corpus runner as a full-pinned-corpus regression
     gate as each canonical AST or protobuf value bridge slice lands.

5. Design high-performance execution plan.
   - Move from direct recursive evaluation toward a reusable planned representation once benchmarks exist.
   - Include constant folding, regex precompilation, bounded comprehension execution, reusable evaluation state, unknown/error propagation, and cost/iteration limits.

6. Add real protobuf and host data integration.
   - The current conformance pass is descriptor-free and fixture-scoped; define descriptor/type-provider strategy, message value representation, enum/object/type values, field selection, wrappers, well-known types, extensions, and dynamic JSON/protobuf adaptation.
   - Continue replacing fixture-scoped service wire helpers with real
     descriptor-backed conversion now that the service runner covers the pinned
     simple corpus end to end.

7. Generalize extensions and advanced libraries beyond the pinned corpus.
   - Canonical macro handling should still be revisited with the checker/AST architecture even though core parsing and service parse output now expand the standard receiver macros through `transformMapEntry`.

## Preliminary Testing Plan Shape

- Unit tests first for each slice, derived from `cel-spec` behavior or specific intended outcomes.
- Native conformance runner tests for promoted case IDs and aggregate count.
- `cargo run -p xtask -- conformance-audit` as the manifest drift gate.
- Full workspace test, clippy, fmt, and diff checks before each checkpoint.
- Keep measured performance baselines current before claiming high-performance progress.
- Add automated benchmark regression thresholds once Rust baselines stabilize.

## Preliminary Architecture Shape

- Public API should likely remain `Env` -> parse/check/compile -> reusable `Program`, with Rust-first builder and provider traits.
- Internal architecture should separate source parsing, canonical AST conversion, checking, planning, and evaluation.
- Checker output should feed evaluation performance through resolved references, typed overloads, and field access metadata.
- Runtime should model CEL value, error, and unknown outcomes explicitly and preserve logical unknown/error precedence.
- High-performance evaluator should eventually use planned steps and reusable state, informed by `cel-cpp`, but expressed with Rust ownership and trait boundaries.
- Protobuf integration should be designed as an explicit layer rather than folded into primitive `Value` handling.

## Unsupported Or Conflicting Claims

- "High-performance" has an initial Rust benchmark baseline and local threshold
  checker, but no CI regression gate or final quantitative target.
- `rust-cel` README appears stale where it implies parser/evaluator work has not begun.
- The final public API compatibility target is not selected: Go-like, C++-style builder/runtime, Java-style runtime API, or a Rust-first hybrid.

## Review Items Before Drafting

1. Confirm the source hierarchy, especially `cel-spec` as highest authority.
2. Confirm whether `cel-go` should be the primary API reference.
3. Confirm the roadmap should set up benchmarks early.
4. Confirm whether to treat README staleness as in-scope later.
5. Confirm whether the generated project-room artifacts should remain local or be committed.

Stop here for review. Do not draft the final roadmap, gap analysis, testing plan, or architecture plan until the inventory and working brief are accepted.
