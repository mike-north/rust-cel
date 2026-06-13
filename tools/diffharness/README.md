# Differential testing harness: rust-cel vs cel-go

This harness evaluates the **same CEL expressions** through this repository's
native Rust `cel` crate and through Google's reference implementation
[`cel-go`](https://github.com/google/cel-go), normalizes both outcomes into one
shared tagged-JSON value form, and diffs them. Disagreements are the product:
they either reveal a bug in `rust-cel`, surface a deviation in `cel-go`, or pin
down an environment/feature gap that needs documenting.

## How to run

```sh
# Full surface: vendored conformance corpus + curated seeds (slower; manual).
cargo run -p xtask -- diff-conformance

# Curated seeds only: deterministic and fast — this is what CI gates on.
cargo run -p xtask -- diff-conformance --seeds-only
```

The `--seeds-only` flag restricts the run to the curated seed set
(`xtask/src/diff/seeds.rs`). It does not load the vendored corpus at all, so it
is fast and has no dependency on the corpus being present. Any other argument is
a hard error so a CI invocation cannot silently fall back to the slower
corpus mode.

Requirements:

- The **Go toolchain** (`go`) must be installed. The driver locates it via the
  `GO` environment variable, then `/opt/homebrew/bin/go`, then `PATH`. If `go`
  is missing the command fails fast with an actionable error.
- The cel-go shim is **built on demand** into `target/diffharness/celgo-diff`
  and reused for the process lifetime. Its Go module
  (`tools/diffharness/go`) vendors `cel-go` v0.28.1 with resolved deps.

Output:

- A per-class summary, every gating DIFFER, and the SKIP breakdown go to
  **stdout**.
- A full machine-readable report is written to
  **`target/diffharness-report.json`**.
- The command **exits non-zero** if any gating DIFFER is found, so it can act as
  a CI gate.

## Architecture

```
  xtask diff-conformance (Rust driver)
        │  for each expression:
        │   ├─ evaluate via cel::Env::default()  ──► EngineOutcome
        │   └─ send NDJSON request ──► celgo-diff shim ──► EngineOutcome
        │        (one expression per line over stdio)
        ▼
   normalize both into TaggedValue ──► classify ──► report
```

The Go side (`tools/diffharness/go/main.go`) is a long-lived subprocess speaking
**newline-delimited JSON** over stdio: one request object per line in, one
response object per line out. The Rust driver
(`xtask/src/diff/`) owns its lifecycle.

## Protocol (NDJSON over stdio)

Request (one JSON object per line):

```json
{"expr": "1 + 1"}
```

`{"op": "shutdown"}` terminates the shim cleanly; closing stdin also ends it.

Response (one JSON object per line); exactly one outcome field is meaningful:

```json
{"outcome": "result",      "value": {"int": "2"}}
{"outcome": "parse_error", "message": "..."}
{"outcome": "check_error", "message": "..."}
{"outcome": "eval_error",  "message": "..."}
```

cel-go's parse and check are separate steps, so `parse_error` vs `check_error`
is reported precisely. A returned `*types.Err` value is surfaced as
`eval_error`. Error **messages are never compared** — only the class is.

## Value normalization (tagged JSON)

Both engines encode CEL values into a **single-key tagged JSON object** so that
types JSON cannot distinguish (int vs uint vs double, list vs map ordering)
round-trip losslessly and compare structurally. The Rust side mirrors this in
`xtask/src/diff/tagged.rs`; the Go side in `normalize()`.

| CEL type  | Tagged form |
|-----------|-------------|
| null      | `{"null": null}` |
| bool      | `{"bool": true}` |
| int       | `{"int": "42"}` (decimal string, int64 range) |
| uint      | `{"uint": "7"}` (decimal string, uint64 range) |
| double    | `{"double": 1.5}` or `"NaN"` / `"Inf"` / `"-Inf"` |
| string    | `{"string": "hi"}` |
| bytes     | `{"bytes": "aGk="}` (standard base64) |
| list      | `{"list": [<tagged>, ...]}` (order significant) |
| map       | `{"map": [[<k>,<v>], ...]}` (sorted by canonical key JSON) |
| type      | `{"type": "int"}` |
| timestamp | `{"timestamp": "1970-01-01T00:00:01Z"}` (RFC3339 UTC) |
| duration  | `{"duration": "3600s"}` (canonical `<seconds>s`) |

Comparison rules that matter:

- **Doubles** are compared by IEEE-754 **bit pattern**, not text. So `NaN`
  equals `NaN`, `+0.0` differs from `-0.0`, and the Go side's integral-double
  text (`1`) compares equal to Rust's (`1.0`). The textual encodings need only
  be internally consistent.
- **Maps** are sorted by the canonical JSON of the key on both sides, so map
  entry ordering (which CEL leaves unspecified) never causes a false DIFFER.
- **Lists** preserve order — order *is* significant for lists.
- Values with no comparable cel-go encoding (rust-only `net.IP`/`net.CIDR`,
  constructed protobuf messages, strong enums, optionals) normalize to an
  internal *unrepresentable* marker, which makes the case a SKIP rather than a
  spurious DIFFER. The check is recursive, so a list containing an optional is
  also skipped.

## Outcome classes

| Class | Meaning | Gates? |
|-------|---------|--------|
| **AGREE** | Same normalized value, or both errored in the same class | no |
| **DIFFER(value)** | Both produced a value; the values differ | **yes** |
| **DIFFER(error-vs-value)** | One produced a value, the other an error | **yes** |
| **BOTH_ERROR** | Both errored; detail notes if the *class* differed | no |
| **SKIP** | Not faithfully comparable (feature gap, unrepresentable, spec-attributed cel-go deviation) | no |

`BOTH_ERROR` with a differing class (e.g. rust rejects at *check* time, cel-go
at *eval* time) is an error-timing implementation difference, not a correctness
divergence, so it does not gate.

### Spec attribution

The harness is **spec-aware**. For corpus cases it reads the CEL-spec-expected
outcome (`SimpleTestCase::expected`). When the raw comparison would be a DIFFER
but **rust-cel matches the spec and cel-go does not**, the case is re-classified
as a SKIP whose reason names it a *documented cel-go deviation*. This keeps the
DIFFER gate focused on cases where rust-cel is (or may be) at fault, while still
surfacing cel-go deviations in the SKIP tally. Two levels apply:

1. **Exact value** — spec expects a specific value, rust produces exactly it,
   cel-go produces something else.
2. **Value-vs-error class** — spec expects a value (resp. error), rust's outcome
   is in that class, cel-go's is not.

A rust-cel deviation from the spec always keeps gating.

## Expression sources

1. **Vendored conformance corpus** — every expression from
   `third_party/cel-spec/tests/simple/testdata/*.textproto` and
   `conformance/suite/testdata/*.textproto`, loaded through the existing
   `cel_conformance::load_corpus` (no new corpus parsing). Only **self-contained**
   expressions are compared (see SKIP filter below); the cel-go shim evaluates
   against a fixed, binding-free environment, so cases needing bindings, a
   checker type-env, a namespace container, or unchecked evaluation cannot be
   reproduced faithfully and are skipped with a reason. **Only present in the
   default (non-`--seeds-only`) run.**
2. **Curated seed corpus** — `xtask/src/diff/seeds.rs`: a curated set of
   language-neutral CEL expressions (several hundred) organized by
   `SeedCategory` so the report can show a thematic breakdown. Each seed carries
   its category and a one-line rationale. Themes covered:

   | Category | Coverage |
   |---|---|
   | `arithmetic` | int/uint/double boundaries, overflow/underflow, div/mod by zero, truncation, precedence |
   | `comparison` | equality and ordering within and across the numeric domains, list/map/bytes/null equality |
   | `conversion` | int/uint/double/string/bool/bytes conversions and their error paths |
   | `strings` | unicode size, the `strings` ext (split/format/substring/replace/join/indexOf/...), regex `matches` |
   | `bytes` | bytes size/concat/literals and the `encoders` base64 ext |
   | `collections` | list/map literals, indexing (incl. out-of-range), membership, `has()`, nesting |
   | `comprehensions` | map/filter/all/exists/exists_one, chained and nested comprehensions, over maps |
   | `time_and_duration` | timestamp/duration construction, arithmetic, accessors, named + fixed-offset time zones, range limits |
   | `optionals` | `optional.of`/`none`/`ofNonZeroValue`, `.?`/`[?i]`, `orValue`/`optMap` |
   | `math_ext` | `math` greatest/least/abs/ceil/floor/round/sign/isNaN/isInf/bit ops |
   | `lists_ext` | `lists` range/sort/sortBy/distinct/reverse/flatten |
   | `sets_ext` | `sets` contains/equivalent/intersects |
   | `types_and_dyn` | `type()` over every type, type identity, `dyn`-wrapped operations |
   | `logic_and_ternary` | ternary branch selection, `&&`/`||` short-circuit, CEL error-absorption |

### Integrity boundary (differential ≠ spec-conformance corpus)

The curated seeds are a **differential** artifact: their oracle is cel-go
agreement, **not** a hand-authored spec-expected value. They are deliberately
NOT part of the vendored `conformance/` corpus or its `manifest.toml`, whose
`Pass` count signals Google-spec conformance. Adding machine-generated or
differential-agreement cases to that corpus would dilute its spec authority and
is out of scope. The seeds therefore live **only** in `seeds.rs` and must never
be migrated into the conformance corpus.

A consequence of having no governing spec entry: seeds gate directly. There is
no spec-attribution to excuse a cel-go deviation on a seed (corpus cases get
that; see "Spec attribution"). So a seed that produces a gating DIFFER is either
a **rust-cel bug** (the most valuable possible finding — investigate, do not
paper over) or an undocumented cel-go deviation. Such an expression must not be
added as a plain seed.

### How to add a seed

1. Pick the right `SeedCategory` (or add one if a genuinely new theme appears,
   updating `SeedCategory::label` and the table above).
2. Add a `seed(Category, "<expr>", "<one-line rationale>")` entry to the `SEEDS`
   table in `seeds.rs`.
3. Run `cargo run -p xtask -- diff-conformance --seeds-only`. The new seed MUST
   classify **AGREE** or as a documented **SKIP** (an extension cel-go's shim
   lacks, or an unrepresentable value). A gating DIFFER means the expression is
   not a valid seed — see the integrity boundary above: triage it as a finding,
   do not add it.

### Corpus SKIP filter

A corpus case is skipped (with the reason recorded) when it:

- requires activation bindings, a checker type-env, or a namespace container;
- is check-only (no runtime value to compare);
- requires unchecked evaluation (`disable_check`): these intentionally exercise
  parse-plus-eval where the spec wants a runtime error (e.g. unbound-variable
  lookup, google/cel-go#154). rust-cel's permissive `Env::default()` reproduces
  that, but the shim always runs the checker, so it rejects the same expression
  at check time — a fixed property of the shim, not a disagreement;
- uses an extension absent from the cel-go shim (see parity table).

## Environment / extension parity

The cel-go shim env (`newEnv()` in `main.go`) is configured to track
rust-cel's `Env::default()` as closely as cel-go allows:

| Capability | rust-cel default | cel-go shim | Diffed or skipped |
|---|---|---|---|
| Core stdlib (arithmetic, strings, comparisons, macros) | yes | yes | **diffed** |
| Cross-type numeric comparisons (`double < int`, ...) | on | `cel.CrossTypeNumericComparisons(true)` (added to match) | **diffed** |
| Optional types (`optional.of`, `.?`, `[?i]`) | yes | `cel.OptionalTypes()` | **diffed** |
| `strings` ext (split, format, substring, ...) | yes | `ext.Strings()` | **diffed** |
| `math` ext (greatest/least, ...) | yes | `ext.Math()` | **diffed** |
| `lists` ext (range, sort, ...) | yes | `ext.Lists()` | **diffed** |
| `sets` ext (contains, ...) | yes | `ext.Sets()` | **diffed** |
| `encoders` ext (base64) | yes | `ext.Encoders()` | **diffed** |
| `bindings` ext (`cel.bind`) | yes | `ext.Bindings()` | **diffed** |
| Two-var comprehensions | yes | `ext.TwoVarComprehensions()` | **diffed** |
| **Block optimizer** (`cel.block`/`index`/`iterVar`) | yes | not enabled (internal rewrite) | **skipped** |
| **Network ext** (`ip`, `cidr`, `isIP`, `isCIDR`) | yes (`net.IP`/`net.CIDR`) | no first-party equivalent | **skipped** |
| **Conformance fixture messages** (`cel.expr.conformance.*`) | baked in | no descriptors registered (shim has no type env) | **skipped** |

### Protocol changes made while completing the harness

The Go shim was written before the Rust driver. One env change was required for
the two checkers to align: `cel.CrossTypeNumericComparisons(true)` was added,
because rust-cel's default enables cross-domain numeric comparison overloads
while cel-go leaves them off by default — without it every `double < int`-style
expression surfaced as a one-sided cel-go check error. The NDJSON protocol and
normalization were sound and used as-is.

## Known gaps and findings

- **Map / comprehension ordering**: CEL leaves map iteration order unspecified
  (cel-go randomizes, rust-cel preserves insertion). Map *values* are sorted
  before comparison, but a comprehension that **projects** map keys into a list
  (`{...}.map(k, k)`) yields an order-dependent list. The one such seed sorts
  its result to stay deterministic.
- **Conformance-fixture parser-tolerance cases**: a few `parse.textproto`
  fixtures spell `cel.expr.conformance.proto3.TestAllTypes` with interleaved
  whitespace **and `// @` line comments**. The whitespace variants are detected
  as the extension gap above; the comment-interleaved variant is instead
  spec-attributed (rust matches the spec value, cel-go lacks the descriptor) —
  the same conclusion, recorded under a slightly different reason.
- **cel-go deviations surfaced** (rust-cel matches the CEL spec, cel-go does
  not — recorded as SKIPs, see `skip_reasons` in the JSON report):
  - `double('1.38e-23')` / `double('-5.43e-21')`: cel-go's string→double
    conversion is **off by one ULP**; rust-cel and Go's own `strconv.ParseFloat`
    agree on the correctly-rounded value the spec expects.
  - Repeated map keys (`{true:1,false:2,true:3}`, `{0:1, 0u:2}`): the spec
    requires an eval error ("Failed with repeated key"); cel-go returns a value.
  - `'tacocat'.indexOf('a', 30)` / `lastIndexOf`: the spec requires an
    "index out of range" eval error; cel-go returns a value.
  - Optional chains on absent/invalid map fields: the spec requires a
    "no such key" eval error; cel-go returns a value.

These are reported, **not fixed here** — this harness does not change evaluation
semantics in either engine.

### Findings from the curated seed expansion

Expanding the seed set surfaced several real divergences. Per the integrity
rule, none were papered over: rust-cel bugs are documented (and the offending
expression kept out of the gating seed set); spec-grounded environment gaps are
demoted to documented SKIPs; under-specified corners are omitted.

- **rust-cel bug — global `matches(string, string)` overload is missing.** The
  CEL spec defines both `string.matches(string) -> bool` (receiver) and
  `matches(string, string) -> bool` (global, langdef "matches" standard
  function). rust-cel implements only the receiver form; `matches("abc", "b")`
  fails at eval with `unbound function: matches`, while cel-go (and the spec)
  return `true`. This is a genuine rust-cel spec gap. It is **not** added as a
  seed (it would correctly gate); the fix belongs in the `cel` crate and is out
  of scope for this tooling change. Confirmed in `crates/cel/src/eval.rs`: the
  global-call dispatch table registers `size` globally but has no `matches`
  entry, even though the receiver dispatch does.

- **Under-specified — `split` with an empty separator.** `"abc".split("")`
  yields `["", "a", "b", "c", ""]` in rust-cel and `["a", "b", "c"]` in cel-go.
  The `strings` extension spec does not pin empty-separator behavior, so there
  is no spec-anchored oracle. Omitted from the seed set (it would gate on an
  implementation-defined difference); the non-empty-separator `split` seeds are
  kept.

- **Environment gap (demoted to SKIP) — cross-type numeric *equality*.**
  `1 == 1u`, `1 == 1.0`, `1u == 1.0`, `1.5 == 1` return a value in rust-cel but
  are rejected at *check* time by cel-go (`no matching overload for '_==_'`).
  Per the spec the type-checker enforces *homogeneous* equality while the
  runtime uses *heterogeneous* numeric equality (cel-spec v0.7.0+; cel-go PR
  google/cel-go#482). rust-cel's default checker is permissive, so the
  expression reaches the runtime and yields the spec's heterogeneous-equality
  value; cel-go leaves its checker strict
  (`cel.CrossTypeNumericComparisons(true)` toggles only the *ordering*
  overloads, not equality). Neither engine is wrong — it is the same
  checker-strictness class as the cross-type *comparison* gap above. The harness
  recognizes a cel-go `_==_`/`_!=_` check-error paired with a rust value and
  demotes it to a documented SKIP (`cross_type_equality_env_gap`), so these
  seeds stay as useful coverage without gating.

## CI gate

`.github/workflows/differential.yml` runs the harness in `--seeds-only` mode on
every pull request and on pushes to `main`. The job:

1. checks out the repo and installs the Rust + Go toolchains,
2. lets the harness build the cel-go shim on demand (the shim's Go module
   vendors a pinned cel-go), and
3. runs `cargo run -p xtask -- diff-conformance --seeds-only`, which exits
   non-zero on any gating DIFFER and so fails the job.

Only the curated seeds gate, because they are deterministic and fast and have no
dependency on the vendored corpus. Running the full corpus surface stays a
manual/scheduled option (omit `--seeds-only`). This gate is **independent of the
spec conformance gate**: it never touches the vendored `conformance/` corpus or
its `Pass` count (that is the `conformance-audit` step in `ci.yml`).
