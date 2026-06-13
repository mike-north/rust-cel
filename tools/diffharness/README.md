# Differential testing harness: rust-cel vs cel-go

This harness evaluates the **same CEL expressions** through this repository's
native Rust `cel` crate and through Google's reference implementation
[`cel-go`](https://github.com/google/cel-go), normalizes both outcomes into one
shared tagged-JSON value form, and diffs them. Disagreements are the product:
they either reveal a bug in `rust-cel`, surface a deviation in `cel-go`, or pin
down an environment/feature gap that needs documenting.

## How to run

```sh
cargo run -p xtask -- diff-conformance
```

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
   reproduced faithfully and are skipped with a reason.
2. **Hand-seeded edge list** — `xtask/src/diff/seeds.rs`: arithmetic boundaries
   (overflow, div-by-zero, cross-type comparisons), string operations (unicode,
   split/format/substring), timestamp/timezone handling (named zones, range
   limits), and the optionals library. Each seed carries a one-line rationale.
   Seeds have no governing spec entry, so they gate directly.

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
