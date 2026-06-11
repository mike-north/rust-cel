# rust-cel Library Quality Review — 2026-06-11

Scope: security, architecture, performance, testability, Rust idioms, API ergonomics, and
capability parity with cel-go / cel-java. Conducted as six parallel specialist reviews over
the full workspace (`crates/cel`, `crates/cel-conformance`, CI, benches) at commit `5a2226f`.

Severity legend: **P0** = blocking for untrusted-input or publishable use · **P1** = high-value,
do before widening adoption · **P2** = structural investment / longer arc.

---

## Executive summary

The language core is genuinely strong: 2878/2878 conformance cases green, extension breadth at
or above cel-go (ahead of cel-java), exemplary checked integer/timestamp arithmetic, zero
`unsafe`, zero `unwrap`, clippy-clean under `-D warnings`. The gaps cluster in four places:

1. **Not yet safe for untrusted expressions** — three confirmed stack-overflow DoS vectors
   (no recursion-depth limits in parser, evaluator, or proto-AST conversion) plus a confirmed
   `string.format` precision panic. cel-go caps parse nesting at 32; rust-cel has no cap.
2. **The conformance corpus has colonized the library** — ~81 hardcoded
   `cel.expr.conformance.*TestAllTypes` references inside `eval.rs`/`lib.rs`, and the
   `DescriptorProvider` trait is never used dynamically, so users cannot evaluate against
   their own proto types. This is the #1 adoption blocker.
3. **The public skin is unfinished** — errors implement neither `Display` nor
   `std::error::Error` (thiserror is declared but unused), no source spans, no
   `From`/`TryFrom`/serde for `Value`, `Activation` is accidentally `!Send+!Sync`, no
   `#[non_exhaustive]`, bare crate metadata.
4. **Inverted test pyramid** — 0 unit tests in the 15k-line library crate; everything routes
   through one 7,201-line integration file; brittle hand-bumped count literals; no
   proptest/fuzz/doctests.

---

## 1. Security (P0 — blocking for untrusted input)

CEL's core promise is safe evaluation of attacker-controlled expressions. Verdict: **not yet
safe for untrusted input.** All four critical findings were *confirmed* (reproduced or traced).

| # | Finding | Evidence | Fix |
|---|---|---|---|
| S1 | **Parser stack overflow** — recursive descent with no depth limit; `((((…))))`, `[[[[…]]]]`, `----1`, `!!!!true` abort the process (~250–500 levels, 8 MiB stack). cel-go caps at 32. | `crates/cel/src/parser.rs:25-285` | Thread a depth counter; error past a configurable limit (default ~32). |
| S2 | **Evaluator stack overflow** — `eval_outcome` recurses per AST node; a `1+1+1+…` chain (parses iteratively, so S1's fix doesn't help) aborts at ~5000 terms. Step/cost budgets are `Option`-gated, default-off, and checked *after* the frame is pushed. | `crates/cel/src/eval.rs:750-788` | Depth counter in `EvalRuntime` checked at entry, or explicit work-stack. Non-optional default cap. |
| S3 | **Proto-AST conversion stack overflow** — `expr_from_proto` recurses unbounded on untrusted protobuf submitted to the conformance service check/eval handlers; bypasses the parser entirely. | `crates/cel/src/lib.rs:2684`; `service.rs` ~270/~356 | Depth-limit the conversion; verify the protobuf crate's own decode recursion limit. |
| S4 | **`string.format` precision DoS/panic** — `%.<N>f` parses N straight into `usize`; `'%.50000000f'.format([1.5])` panics (`Formatting argument out of range`), smaller N allocates tens of MB. | `eval.rs:5874-5889, 6044, 6056` | Cap precision (few thousand) and return a CEL error. Also cap `"0".repeat(precision)`. |
| S5 | **Limits are opt-in and default-off** — `EvalOptions::default()` is fully unbounded; the conformance server runs with it; interruption checks only enabled when a token/deadline is set. | `eval.rs:48-258`; `service.rs:87` | Ship a hardened profile for untrusted input; apply it in the server binaries; document that `default()` is unbounded. |
| S6 | (Low) Untrusted regex compiled without explicit `size_limit`/`dfa_size_limit` tuning. The non-backtracking `regex` crate already eliminates classic ReDoS — a genuine strength. | `eval.rs:6155, 6362` | `RegexBuilder` with explicit limits; cache compiled regexes (see Perf P1). |

**Strengths confirmed:** checked arithmetic throughout (incl. `i64::MIN / -1`, `checked_neg`,
div/mod-by-zero), careful UTF-8 boundary handling, the 64 MiB frame cap enforced *before*
allocation in `cel_conformance_server.rs:62-69`, non-backtracking regex engine.

## 2. Architecture (P1/P2)

| # | Finding | Evidence | Direction |
|---|---|---|---|
| A1 | **P1 — Conformance fixtures hardcoded in the production evaluator.** ~152 `conformance_*` functions and 81 `TestAllTypes` literals; `eval.rs:2560-2656` hardcodes the schema field-by-field. The library can only evaluate messages the test suite exercises. | `eval.rs`, `lib.rs` | Route all field types/defaults/presence/enum decoding through `DescriptorProvider`; move proto wire codecs out of `eval.rs`. |
| A2 | **P1 — `DescriptorProvider` is not a real seam.** `Env`/`CheckedAst` store the *concrete* `Arc<FlatMapDescriptorProvider>`; no `EnvBuilder::with_descriptor_provider`. The trait is well-shaped but illusory. | `lib.rs:678,918,4971`; `descriptor.rs:62` | Store `Arc<dyn DescriptorProvider>`; add the builder seam. This is the same "Step 2" the project's own plan defers — it is the enabler for A1 and parity gap #1. |
| A3 | **P2 — No planning step; `Program::eval` re-walks the raw parse tree** and re-resolves overloads/namespaces per evaluation; `CheckedAst` type info is largely discarded at runtime. | `lib.rs:5001` | Lower `CheckedAst` → resolved plan IR (cel-go `Interpretable` analogue) with overloads bound and constants folded. Highest-leverage perf+structure change. |
| A4 | **P2 — `lib.rs` fuses five subsystems** (Env/builder, checker as ~80 free functions with no `Checker` struct, decls, overload registry, phase IR). 28 hand-written `standard_*_accepts_call` predicates duplicate the registry's matching. | `lib.rs` | Extract `checker/`, `types/`, `decls/`, `stdlib/` modules; collapse predicates into `matching_overload_ids`. |
| A5 | **P1 — Host functions are bare `fn` pointers** — cannot capture state (config, handles, caches). Hard extensibility ceiling. | `lib.rs:565` | `Arc<dyn Fn(&[Value]) -> EvalResult + Send + Sync>`. |
| A6 | **P2 — Overload-id resolution duplicated** between the library registry and 59 `*overload_id` functions in the conformance service (drift risk). | `service.rs:1226-1830` | Expose id resolution for all registered functions from the library; delete the service tables. |
| A7 | P2 — `corpus.rs` has two field-type derivation paths (descriptor-backed + a hardcoded ~180-line TestAllTypes table). | `corpus.rs:1375` | Route through the descriptor path; delete the table. |
| A8 | P2 — File granularity: split `corpus.rs` (9.7k), `service.rs` (5k), `eval.rs` (7.7k) mechanically once A1–A3 land. A proposed target layout (cel-go-style `common/ parser/ checker/ decls/ stdlib/ types_provider/ proto/ plan/ interpreter/`) is in the architecture agent's notes. | — | Mechanical; do after the seam fixes, not before. |

Phase pipeline is *good news*: canonical `ParsedAst → CheckedAst → Program` types exist, macros
expand at parse time, and `corpus.rs` uses real protobuf codegen (not hand-decoding).

## 3. API ergonomics & Rust idioms (P0/P1 for publishability)

| # | Finding | Evidence | Fix |
|---|---|---|---|
| E1 | **P0 — `ErrorSet`/`CelError` implement neither `Display` nor `Error`.** `env.compile(src)?` into `Box<dyn Error>` fails to compile; `{}` fails. `thiserror` is a declared dependency but unused. | `lib.rs:30,77` | Derive via thiserror; `ErrorSet` Display joins member messages. |
| E2 | **P0 — No source locations on errors.** `CelError` is `{kind, message}`; parser reports byte offsets in prose; AST has no node IDs/spans. cel-go/java positioned diagnostics are table stakes for an expression language. | `lib.rs:78`; `ast.rs`; `parser.rs:31-34` | Add spans to AST + errors; render `1:5`-style messages. (Conformance crate already proves the ID scheme at `service.rs:2350-2360`.) |
| E3 | **P0 — `Activation` is `!Send + !Sync`** via leaked evaluator internal `ActivationBinding::LazyBlockSlot(Weak<BlockLazyScope>, …)`. (`Env`/`Program`/`Value` are correctly `Send+Sync`.) | `eval.rs:282-291` | Move block-slot thunks to an evaluator-private scope map. |
| E4 | **P1 — Zero `From`/`TryFrom`/serde for `Value`.** Every value in/out is hand-written surgery on a 17-variant enum; maps are `Vec<(Value,Value)>`. The #1 day-to-day friction. | `value.rs:20,76` | `From` family for primitives/collections, `TryFrom<Value>` extractors, optional `serde` feature, `Activation::insert(name, impl Into<Value>)`. |
| E5 | **P0 — No `#[non_exhaustive]` anywhere** (`Value`, `Type`, `CelErrorKind`, `EvalResult`, `ast::Expr`…) while docs explicitly promise variant growth. Every addition is a breaking change. | grep: zero matches | Add before any publish. |
| E6 | **P1 — `pub mod ast` contradicts its own "intentionally private" doc**; `ResidualExpr.expr: Expr` leaks it further. | `lib.rs:11`; `ast.rs:1-4`; `eval.rs:508` | Demote to `pub(crate)` or own the exposure (+ non_exhaustive). |
| E7 | **P1 — Crate not publishable**: missing `description`/`repository`/`readme`/`keywords`; README has no library quickstart; zero doctests; `chrono-tz` (full IANA db) unconditional. | `crates/cel/Cargo.toml`; `README.md` | Add metadata; quickstart doctest in `//!` + README; feature-gate `timezones` (default-on). |
| E8 | P2 — Misc idioms: `as_protobuf_wrapper_value` should be `to_` (C-CONV); public fields on `Cidr`/`ProtoEnumConstant`/`ResidualExpr` vs accessor style elsewhere; add `#![warn(missing_docs)]` (passes today); add `# Errors` sections; group the 6 proto-plumbing `EnvBuilder` methods behind a sub-builder or `with_descriptor_provider`. | `value.rs:107,11`; `lib.rs:902` | As listed. |

**Strength:** the happy path is excellent and cel-go-shaped — verified to compile:
`Env::default().compile("1 + 2")?.eval(&Activation::new())?` → `Value::Int(3)`. Three types,
two calls. Prose rustdoc coverage is 100% (0 `missing_docs` warnings).

## 4. Performance (P1/P2)

| # | Finding | Evidence | Fix |
|---|---|---|---|
| F1 | **P1 — Regex recompiled on every call** to `matches()`/`regex.extract/extractAll/replace`. | `eval.rs:6155,6282,6305,6329` | Cache keyed by pattern (`OnceLock` map) or pre-compile at check time into the program. |
| F2 | **P1 — Deep clones per comprehension iteration** — `iteration_bindings` clones each element (and whole keys/values for maps) per loop; `.map` over 1000 elements = 1000 deep clones. | `eval.rs:4673-4674,4962-5015` | Reference-based bindings (lifetime plumbing) or Arc-backed values (F6). |
| F3 | P1 — String ops via repeated `chars().nth()` scans: `s[i]` O(i); `substring` does `chars().count()` + two `nth` passes; `indexOf` allocates two `Vec<char>`. | `eval.rs:2240,5560-5618,6122` | Single-pass `char_indices` with byte positions. |
| F4 | P2 — Per-eval overload resolution by string matching + value-type inference (`matching_overloads_for_values`) instead of using checked overload IDs. | `eval.rs:2894-3025`; `lib.rs:594-619` | Bind overloads at plan time (A3). |
| F5 | P2 — `Value::Map` is `Vec<(Value,Value)>` → O(n) index/`in`/equality (`maps_equal` is O(n·m)); `distinct()` O(n²); `sort()` clones the list twice. | `value.rs:73,401-419`; `eval.rs:5713-5729` | Order-preserving hash map with a CEL-hashable key wrapper. |
| F6 | P2 — Value representation deep-clones: `String`/`Vec`-backed with 62 `.clone()` sites in eval; literal access clones the whole value. | `value.rs`; `eval.rs:756,996` | `Arc<str>` / `Arc<[Value]>` backing for O(1) structural sharing; pairs with A3. |

Bench/regression gating exists and is well-designed (relative-to-baseline, 20% threshold,
synthetic-input unit tests) — keep it; consider gating on the CI95 band already emitted.

## 5. Testability (P1)

| # | Finding | Evidence | Fix |
|---|---|---|---|
| T1 | **P1 — 0 unit tests in the library crate**; all modules private, so parser/checker/evaluator are untestable in isolation; sole coverage is the 7,201-line `core_eval.rs` (122 tests). (Conformance crate `src/` is well-unit-tested — 80+ inline tests.) | `lib.rs:11-16`; `tests/core_eval.rs` | `#[cfg(test)] mod tests` inside `parser.rs`/`eval.rs`/`value.rs`/`macro_expand.rs`. Highest-leverage change. |
| T2 | P1 — Split `core_eval.rs` along its already-evident seams (arithmetic, comprehensions, checker deduction, descriptors, extensions, unknowns/residuals, options/limits) with a shared `common` helper module. Same later for `conformance_service.rs` (first ~1,600 lines are reusable proto helpers → promote to `src/proto_fixtures.rs`). | — | As listed. |
| T3 | P1 — `progress.rs` pins manifest-*derived* counts as hardcoded literals (`2878` etc.) — tautological for correctness, maximally brittle (the documented 9-file touch-set per slice). | `tests/progress.rs:32-124` vs `src/progress.rs:79-93` | Replace with internal-consistency invariants (total = pass+xfail+unsupported), a committed monotonic floor, and a fresh manifest re-tally cross-check; assert TSV structure not numeric substrings. |
| T4 | P1 — No fuzzing: the parser consumes untrusted strings and has confirmed crash inputs (see S1) — textbook `cargo-fuzz` target; seed from the corpus; 60s CI smoke. | — | `fuzz/` crate with a `parse` target. |
| T5 | P2 — No property tests (parser re-parse stability, `Value` ordering laws, arithmetic never-panics), no doctests, no builder-misuse negative tests. | — | `proptest` dev-dep + `tests/properties.rs` + `tests/builder_misuse.rs`. |
| T6 | P2 — CI gaps: no doc build/test, no MSRV job (1.76 declared but ungated), no coverage, single OS/toolchain, default-level clippy only. | `.github/workflows/ci.yml` | Add `cargo test --doc`, MSRV job, `cargo llvm-cov` summary, optional non-blocking pedantic job. |

**Strengths:** error assertions are spec-faithfully loose (substring categories, not exact
strings — keep this); performance gating avoids wall-clock-absolute flakiness.

## 6. Capability parity vs cel-go / cel-java

At or near cel-go parity on **language semantics and extensions** (strings/math/lists/sets/
encoders/regex/proto-ext/two-var comprehensions/optionals/bind/block — ahead of cel-java);
**ahead of both** on conformance process rigor and CI perf gating; **equal to cel-go, ahead of
cel-java** on runtime resource controls (budget+steps+iterations+cancellation+deadline) and
unknowns/attribute patterns; residual eval is **ahead of cel-java** (which has none).

Top gaps, prioritized for a production Rust adopter (S/M/L effort):

1. **User-facing descriptor registration (L)** — no `with_descriptor_provider`, no
   FileDescriptorSet ingestion in the library; users can't evaluate against their own proto
   types. Same fix-chain as A1/A2. *The* adoption blocker.
2. **Source positions / line-col diagnostics (M/L)** — same as E2.
3. **Public AST ⇄ CheckedExpr proto serialization (M)** — code exists and is
   conformance-verified in `service.rs`; move behind a `proto` feature on `cel`. Cheap win.
4. **Full checker unification/generics (L)** — expression-local inference passes conformance
   but `TypeParam` finalizes to `Dyn`.
5. **Activation resolver trait (S/M)** — lazy/hierarchical variable resolution.
6. **First-class stdlib subsetting + per-extension opt-in (M)** — exists only via the
   conformance env proto; everything always-on for library users (security-relevant).
7. **Validators framework (S/M)** — homogeneous literals, ts/duration literal, regex compile.
8. **Static optimizers (M)** — const folding/CSE producing ASTs (runtime already executes
   `cel.block`; `eval_residual` already folds internally).
9. **Cost: static estimator + actual-cost reporting + per-overload weights (M).**
10. **Custom macro registration (S)** — replace the bool in `parse_with_macros` with a registry.

(Also absent, lower priority: gRPC conformance transport, REPL, CEL policy language.)

---

## Recommended sequencing

1. **P0 hardening sprint (small, urgent):** S1–S5 depth limits + format cap + hardened server
   defaults; E1 error traits; E3 Activation Send/Sync; E5 non_exhaustive; E7 metadata.
   Each is bounded; together they make the crate safe-by-default and idiomatic to consume.
2. **P1 embedding-API arc:** A2/A5 (dyn DescriptorProvider seam + closure host functions) →
   A1 (evict TestAllTypes from the library) → parity #1; E2 source spans; E4 Value
   conversions/serde; F1 regex cache; T1–T4 test restructure + fuzz.
3. **P2 structural arc:** A3 planning step (unlocks F4, helps F2/F6) → A4/A8 module
   decomposition → F5/F6 value representation → parity #4–#10.

Per-agent full findings are preserved in the session transcript (agents: rust-idioms,
security-review, arch-review, api-review, perf-review, test-review, parity-review).
