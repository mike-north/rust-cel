# rust-cel → new repo: acceptance-test-driven migration plan

This document is the locked plan for porting this codebase into a fresh Git
repository, one human-reviewed pull request at a time.

## Locked decisions

| Decision | Choice |
|---|---|
| Migration mode | **Fresh logical slices** — re-slice the final state into clean, dependency-ordered PRs. Original history is preserved out-of-band (see [History preservation](#history-preservation)), not replayed. |
| Green gate | **Strict — every merged PR leaves the target repo compiling and CI-green.** |
| Tests | **Travel with the code they exercise.** |
| Conformance suite | **Acceptance-test-driven.** The full conformance corpus + manifest lands up front with every case `unsupported` (skipped); each library PR flips its cluster of cases to `pass`. |

### PR size budget

- **Target ≤ 600** net reviewable lines, **hard cap 1000**.
- **Does not count:** generated code, vendored sources, test data, and docs.
  Enforced mechanically by `scripts/pr-size.sh` over these globs:
  `third_party/**`, `conformance/**` (testdata + manifest), `api-baseline/**`,
  `**/*.md`, `project-room/**`, and build-time protobuf output.

## Operating model: additive crate growth

The core is a single crate, so "green at every PR" means the new `cel` crate is
**built up additively, one module at a time, in dependency order**:

- `lib.rs` declares only the modules ported so far; each PR adds a module,
  wires it in, grows the public re-export surface, and brings that module's
  tests.
- Where an evaluation arm isn't ported yet, the dispatcher returns a CEL
  *unsupported* error rather than referencing missing code. The crate still
  compiles and the supported-subset tests still pass, so `eval` can grow
  feature by feature while staying green.
- Two coupling cycles must land together (or with one side stubbed):
  `macro_expand ↔ macro_registry` and `validate ↔ eval`.

### Internal dependency order (bottom-up)

```
types, value, ast, decls, stdlib            (leaves — no intra-crate deps)
  → parser, convert, descriptor, macro_*, cost
    → checker, plan, eval, validate, optimize, proto
      → lib (public surface)
        → cel-conformance harness
          → xtask (differential tooling)
```

## Acceptance-test-driven mechanic

The repo already ships the skip-list we need: `conformance/manifest.toml` is a
flat list of ~2,878 `[[case]]` entries, each with a `status` of `pass`,
`xfail`, or `unsupported`, audited against the corpus by
`xtask conformance-audit` and scored by `xtask conformance-progress`.

The migration replays, in reverse-built order, the exact process that produced
today's `2878/2878 pass`:

1. **PR #1 seeds the acceptance target** — vendor `third_party/cel-spec`,
   `conformance/suite/testdata`, and a manifest with **every case
   `unsupported`** (a mechanical seed transform; see
   [Appendix](#appendix-manifest-inversion)), plus a thin loader/runner that
   reports "N skipped." This is almost entirely non-counting data, so it is a
   cheap, high-value first PR that compiles green against a near-empty `cel`.
2. **Every later library PR flips its cluster** of manifest entries
   `unsupported → pass` and updates each entry's `reason`. The `conformance-audit`
   gate mechanically refuses to let a case be marked `pass` unless it actually
   passes, so the manifest diff is trustworthy, human-meaningful review signal
   ("this PR turns on 64 integer-math cases").
3. **The harness *code* grows with the library**, not all at once. The large
   harness files (`corpus.rs` ~9.8k, `service.rs` ~5.2k, `runner.rs` ~2.8k) are
   distributed across the phases that bring the API they call, and decomposed
   into submodules as they go so each slice fits the size budget.

> **Gate inversion note:** in this repo the regression gate is "zero
> `unsupported`." In the *new* repo that invariant starts false and is the thing
> being driven to zero. Seed the new repo's CI with the inverted gate: "every
> case marked `pass` must pass" (no `unsupported`-count assertion until the
> migration completes).

## PR conventions (establish in PR #1)

| Concern | Rule |
|---|---|
| Green gate | `fmt`, `clippy -D warnings`, `build --all-features`, `test` pass on every PR; branch protection requires them + 1 human approval. |
| Size | `scripts/pr-size.sh` fails the PR above 1000 counting lines; warns above 600. |
| Tests with code | Each module PR includes its unit tests + matching `crates/cel/tests/*` integration file(s). |
| Conformance proof | Each PR that lands behavior flips the relevant manifest cluster to `pass` and includes the `conformance-audit` run in CI. |
| Reviewer checklist | Faithful vs. original (link source commit); no silent behavior change; intentional public-API additions; `// TODO(port):` markers for any deferred dispatch arm. |
| Labels | `port:core`, `port:checker`, `port:eval`, `port:proto`, `port:conformance`, `port:tooling`, `oversize-waiver`. |

## Phase sequence

PRs are dependency-ordered. The **Lights up** column lists the conformance
clusters (by `features` tag) whose cases flip to `pass` in that phase.

| Phase | Scope | Est. PRs | Lights up (manifest clusters) |
|---|---|---:|---|
| **0** Bootstrap | Workspace `Cargo.toml`, toolchain, `.gitignore`, `deny.toml`, LICENSE, README, 4 CI workflows, `pr-size.sh`, empty `cel` crate. **Plus the conformance seed**: vendor `third_party/cel-spec` + `conformance/**` + all-`unsupported` manifest + thin runner. | 1–2 | — (all seeded as skipped) |
| **1** Core data model | `types` → `value` (×2) → `ast` → `decls` → `stdlib` → `descriptor` → `convert` (×2). Brings `value_conversions`. | 8–9 | `basic`, `lists` (literals), `logic` |
| **2** Parser | `parser.rs` (1610) → lexer/tokens, expr parsing, error-recovery. Brings `diagnostics`. | 3–4 | `parser`/`parse` (219) |
| **3** Macros | `macro_expand` (×2) + `macro_registry` (cycle, together). Brings `custom_macros`. | 4 | `macros`, `macros2` |
| **4** Checker | `depth` → `unify` → `overloads` (×2) → `infer` (×2–3) → `checker/validate`. Brings `checker_type_deduction` (×2), `checker_unification`. | 8–10 | `checker`, `type_deduction` |
| **5** Plan + Cost | `plan/{ir,planner}`; `cost.rs`. Brings `plan_dispatch`, `cost`. | 3–4 | (enables dispatch perf paths; `plumbing`) |
| **6** Eval | `eval.rs` + `eval/**` grown feature-by-feature: context/options/Activation → identifiers/namespacing → literals/lists/maps → unary/binary/logical → equality/ordering → comprehensions → message construction → WKT/enum adaptation → unknowns/residuals → submodules `strings`/`time`/`network`/`sets_lists`/`math_ext`/`conversions` → `validate` → security limits. | 16–22 | `comparisons` (406), `integer_math`, `fp_math`, `math_ext`, `conversions`, `string`, `string_ext`, `timestamps`, `network_ext`, `optionals`, `block_ext`, `bindings_ext`, `namespace` |
| **7** Optimize + Proto | `optimize/mod` + tests; `proto/{type_map,dynamic,provider×2}`. Brings `proto_provider`, `descriptors_protobuf`, `descriptor_provider_gaps`. | 7–8 | `protobuf` (`proto2`/`proto3`/`dynamic`/`wrappers`/`enums`/`fields`) |
| **8** Public API lock | `public_api` test + regenerate `api-baseline` + CI gate; benches; fuzz. | 1–2 | `suite_format` residual |
| **9** Differential tooling | `xtask/src/diff/**`. Parallelizable with Phase 8. | 6–7 | — |

**Rough total: ~55–70 PRs.** The library is fully usable and green after
Phase 8; the conformance manifest reaches `2878/2878 pass` as Phase 7 closes.
At 3–5 rigorous reviews/week, **~3–5 months**.

## Oversized files

A few harness files exceed the 1000-line hard cap as single files
(`corpus.rs` ~9.8k, `service.rs` ~5.2k, `runner.rs` ~2.8k, `native_runner.rs`
~2.1k, `native_descriptor_semantics.rs` ~1.5k, `support.rs` ~1.0k, and the
`conformance_service.rs` test ~7.6k).

**Decision: decompose into submodules as we port.** Each oversized file is
split into a module folder whose parts land across the phases that bring the
API they call — never as a single atomic drop. Most of `corpus.rs`/`service.rs`
is repetitive case wiring that submodularizes cleanly along existing seams.
Indicative target shapes:

- `corpus.rs` → `corpus/{loader,cases,bindings,wkt,enums,extensions}.rs`
- `service.rs` → `service/{conformance,parse,eval,adapt,wire}.rs`
- `runner.rs` → `runner/{executor,expected,match}.rs`
- `conformance_service.rs` (test) → split by surface (`parse`, `eval`,
  `adapt`, `wkt`) into sibling test files

Constraints on the decomposition:

- **Behavior-preserving only** — module boundaries, not logic changes; a
  reviewer can diff each part against the original file region.
- Each part stays within the size budget on its own.
- The split is introduced *as the code is ported*, not as a separate
  refactor PR on already-ported code.
- The `oversize-waiver` label remains available as a rare escape hatch for a
  genuinely atomic file, but is not the default.

## History preservation

Fresh slices discard commit-by-commit history, so archive it losslessly:

```sh
git bundle create rust-cel-archive.bundle --all
```

Attach the bundle to the new repo's first release (or keep the old repo
read-only). The new repo's history is then clean and bisectable while the
original record stays recoverable.

## Risks

- **Public-surface churn:** re-exports are in flux until Phase 8. Mitigate by
  shipping the crate as `0.0.x` with unstable/`#[doc(hidden)]` items until the
  API-lock PR.
- **Manifest honesty:** the plan depends on `conformance-audit` rejecting any
  `pass` that doesn't pass. Keep that gate required in CI from PR #1.
- **Cycle PRs:** `macro_expand ↔ macro_registry` and `validate ↔ eval` are the
  only two PRs that must land multiple files at once; budget them toward the
  600–1000 band.

## Appendix: manifest inversion

The seed PR needs `conformance/manifest.toml` rewritten so every `[[case]]`
starts `unsupported`; later PRs walk entries back to `pass` cluster by cluster.
This is a small, line-oriented transform to specify and build during execution
(not part of this plan):

- **Seed:** for every case, set `status = "unsupported"` and replace `reason`
  with a migration placeholder. Touch only the `status`/`reason` lines so the
  diff stays reviewable.
- **Enable a cluster:** given a `features` tag (e.g. `integer_math`), set
  `status = "pass"` and a covering `reason` on just the matching cases.
- **Guard:** the existing `xtask conformance-audit` already refuses a `pass`
  entry that does not actually pass, so the transform needs no correctness
  logic of its own — it only moves statuses.

Manifest cluster sizes (from `manifest_cases.tsv`) for sequencing the
walk-up are reflected in the [phase table](#phase-sequence)'s "Lights up"
column.
