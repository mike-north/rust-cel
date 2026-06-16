# PR arrangement: branch DAG for the staged migration

Each branch `pr/NN-slug` is one future PR. A branch is parented on its **primary
dependency**; additional true deps are recorded in `extra_deps` (merge order must
respect them, but they don't deepen the stack). Siblings sharing a parent are
**independent review lanes** that can be developed and reviewed in parallel.

- Total PRs: **67**
- Max stack depth: **8**
- Lane width by depth (parallel branches available at each level):

  | Depth | Parallel branches |
  |---:|---:|
  | 0 | 1 |
  | 1 | 5 |
  | 2 | 8 |
  | 3 | 7 |
  | 4 | 6 |
  | 5 | 23 |
  | 6 | 11 |
  | 7 | 4 |
  | 8 | 2 |

## Design rule

Stack only on a *true* dependency (a symbol the child imports or a dispatch arm it
fills). The widest layer is the eval fan: a single `eval-scaffold` PR, then ~18
independent feature lanes that each fill one dispatch arm and light one conformance
cluster. Checker, proto, and conformance-harness pieces fan similarly.

## Lanes (children grouped by primary base)

**ROOT (planning base)** → pr/01-bootstrap

**pr/01-bootstrap** (depth 0) → pr/02-types, pr/03-value-core, pr/05-ast, pr/06-decls, pr/07-stdlib

**pr/02-types** (depth 1) → pr/18-checker-unify

**pr/03-value-core** (depth 1) → pr/04-value-collections

**pr/04-value-collections** (depth 2) → pr/08-descriptor, pr/09-convert-core

**pr/05-ast** (depth 1) → pr/11-parser-lexer, pr/14-macros-expand, pr/16-cost, pr/17-checker-depth, pr/24-plan-ir

**pr/06-decls** (depth 1) → pr/19-checker-overloads-a

**pr/08-descriptor** (depth 3) → pr/46-proto-type-map

**pr/09-convert-core** (depth 3) → pr/10-convert-serde

**pr/11-parser-lexer** (depth 2) → pr/12-parser-expr

**pr/12-parser-expr** (depth 3) → pr/13-parser-recovery

**pr/13-parser-recovery** (depth 4) → pr/52-fuzz

**pr/14-macros-expand** (depth 2) → pr/15-macros-registry

**pr/19-checker-overloads-a** (depth 2) → pr/20-checker-overloads-b, pr/21-checker-infer-a

**pr/21-checker-infer-a** (depth 3) → pr/22-checker-infer-b, pr/23-checker-validate

**pr/24-plan-ir** (depth 2) → pr/25-plan-planner

**pr/25-plan-planner** (depth 3) → pr/26-eval-scaffold

**pr/26-eval-scaffold** (depth 4) → pr/27-eval-identifiers, pr/28-eval-literals, pr/29-eval-logical, pr/30-eval-comparisons, pr/31-eval-arithmetic, pr/32-eval-conversions, pr/33-eval-strings, pr/34-eval-math-ext, pr/35-eval-time, pr/36-eval-network, pr/37-eval-sets-lists, pr/38-eval-comprehensions, pr/39-eval-message, pr/42-eval-unknowns, pr/43-eval-validate, pr/44-eval-security, pr/45-optimize, pr/51-benches, pr/53-conf-runner-core, pr/64-xtask-main

**pr/39-eval-message** (depth 5) → pr/40-eval-wkt, pr/41-eval-enums

**pr/44-eval-security** (depth 5) → pr/50-lib-api-lock

**pr/46-proto-type-map** (depth 4) → pr/47-proto-dynamic, pr/48-proto-provider-a

**pr/48-proto-provider-a** (depth 5) → pr/49-proto-provider-b

**pr/53-conf-runner-core** (depth 5) → pr/54-conf-corpus-loader, pr/57-conf-service-parse, pr/59-conf-native-runner, pr/62-conf-performance

**pr/54-conf-corpus-loader** (depth 6) → pr/55-conf-corpus-cases, pr/61-conf-progress-audit

**pr/55-conf-corpus-cases** (depth 7) → pr/56-conf-corpus-wkt

**pr/57-conf-service-parse** (depth 6) → pr/58-conf-service-adapt

**pr/58-conf-service-adapt** (depth 7) → pr/63-conf-service-tests

**pr/59-conf-native-runner** (depth 6) → pr/60-conf-native-descsem

**pr/64-xtask-main** (depth 5) → pr/65-xtask-diff-mod, pr/66-xtask-diff-seeds, pr/67-xtask-diff-tagged

## Index

| Branch | Depth | Phase | Lines | Cluster | Extra deps |
|---|---:|---|---|---|---|
| pr/01-bootstrap | 0 | P0 | ~120 | seed | - |
| pr/02-types | 1 | P1 | 173 | - | - |
| pr/03-value-core | 1 | P1 | ~600 | basic | - |
| pr/04-value-collections | 2 | P1 | ~460 | - | - |
| pr/05-ast | 1 | P1 | 572 | - | - |
| pr/06-decls | 1 | P1 | ~600 | - | - |
| pr/07-stdlib | 1 | P1 | 308 | - | - |
| pr/08-descriptor | 3 | P1 | 596 | - | - |
| pr/09-convert-core | 3 | P1 | ~470 | - | - |
| pr/10-convert-serde | 4 | P1 | 308 | - | - |
| pr/11-parser-lexer | 2 | P2 | ~540 | parser | - |
| pr/12-parser-expr | 3 | P2 | ~600 | parser | - |
| pr/13-parser-recovery | 4 | P2 | ~470 | parser | - |
| pr/14-macros-expand | 2 | P3 | ~620 | macros | - |
| pr/15-macros-registry | 3 | P3 | ~480 | macros | - |
| pr/16-cost | 2 | P5 | 307 | - | 06 |
| pr/17-checker-depth | 2 | P4 | 152 | - | - |
| pr/18-checker-unify | 2 | P4 | 331 | - | - |
| pr/19-checker-overloads-a | 2 | P4 | ~530 | - | 18 |
| pr/20-checker-overloads-b | 3 | P4 | ~530 | - | - |
| pr/21-checker-infer-a | 3 | P4 | ~600 | type_deduction | 18 |
| pr/22-checker-infer-b | 4 | P4 | ~600 | type_deduction | - |
| pr/23-checker-validate | 4 | P4 | 562 | checker | - |
| pr/24-plan-ir | 2 | P5 | 94 | - | 06 |
| pr/25-plan-planner | 3 | P5 | ~340 | - | 23 |
| pr/26-eval-scaffold | 4 | P6 | ~520 | - | 08,04,06 |
| pr/27-eval-identifiers | 5 | P6 | ~300 | namespace | - |
| pr/28-eval-literals | 5 | P6 | ~360 | basic | - |
| pr/29-eval-logical | 5 | P6 | ~260 | logic | - |
| pr/30-eval-comparisons | 5 | P6 | ~500 | comparisons | - |
| pr/31-eval-arithmetic | 5 | P6 | ~520 | integer_math,fp_math | - |
| pr/32-eval-conversions | 5 | P6 | 198 | conversions | - |
| pr/33-eval-strings | 5 | P6 | 195 | string,string_ext | - |
| pr/34-eval-math-ext | 5 | P6 | 169 | math_ext | - |
| pr/35-eval-time | 5 | P6 | 414 | timestamps | - |
| pr/36-eval-network | 5 | P6 | 334 | network_ext | - |
| pr/37-eval-sets-lists | 5 | P6 | 655 | lists | - |
| pr/38-eval-comprehensions | 5 | P6 | 464 | macros | 15 |
| pr/39-eval-message | 5 | P6 | ~520 | fields | 08 |
| pr/40-eval-wkt | 6 | P6 | ~520 | wrappers | - |
| pr/41-eval-enums | 6 | P6 | ~360 | enums | - |
| pr/42-eval-unknowns | 5 | P6 | ~600 | - | - |
| pr/43-eval-validate | 5 | P6 | 494 | - | - |
| pr/44-eval-security | 5 | P6 | ~600 | security | - |
| pr/45-optimize | 5 | P7 | 434 | - | 05 |
| pr/46-proto-type-map | 4 | P7 | 198 | protobuf | - |
| pr/47-proto-dynamic | 5 | P7 | 207 | protobuf,dynamic | - |
| pr/48-proto-provider-a | 5 | P7 | ~360 | protobuf | 08 |
| pr/49-proto-provider-b | 6 | P7 | ~360 | protobuf,proto2,proto3 | - |
| pr/50-lib-api-lock | 6 | P8 | 147 | - | 45,49,38,23,25 |
| pr/51-benches | 5 | P8 | 167 | - | - |
| pr/52-fuzz | 5 | P8 | 38 | - | - |
| pr/53-conf-runner-core | 5 | P10 | ~600 | - | - |
| pr/54-conf-corpus-loader | 6 | P10 | ~600 | - | - |
| pr/55-conf-corpus-cases | 7 | P10 | ~600 | - | - |
| pr/56-conf-corpus-wkt | 8 | P10 | ~600 | protobuf,wrappers | 49 |
| pr/57-conf-service-parse | 6 | P10 | ~600 | suite_format | - |
| pr/58-conf-service-adapt | 7 | P10 | ~600 | suite_format,protobuf | 49 |
| pr/59-conf-native-runner | 6 | P10 | ~600 | - | - |
| pr/60-conf-native-descsem | 7 | P10 | ~600 | protobuf,dynamic | 49 |
| pr/61-conf-progress-audit | 7 | P10 | ~600 | - | - |
| pr/62-conf-performance | 6 | P10 | 524 | - | - |
| pr/63-conf-service-tests | 8 | P10 | ~600 | suite_format | - |
| pr/64-xtask-main | 5 | P9 | ~460 | - | - |
| pr/65-xtask-diff-mod | 6 | P9 | ~600 | - | - |
| pr/66-xtask-diff-seeds | 6 | P9 | ~600 | - | - |
| pr/67-xtask-diff-tagged | 6 | P9 | ~600 | - | - |
