//! The `diff-conformance` xtask: a differential testing harness that evaluates
//! the same CEL expressions through this Rust `cel` crate and Google's cel-go
//! (via the [`celgo`] shim), normalizes both outcomes into the shared
//! [`tagged`] value form, and diffs them.
//!
//! See `tools/diffharness/README.md` for the protocol, normalization rules,
//! outcome classes, and how to run it.

mod celgo;
mod seeds;
mod tagged;

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;
use std::process::ExitCode;

use cel::{Activation, CelErrorKind, Env, EvalResult};
use serde::Serialize;

use celgo::{CelGoResponse, CelGoShim};
use tagged::TaggedValue;

/// Outcome of comparing one expression across both engines.
///
/// The gating DIFFERs are [`Outcome::DifferValue`] and
/// [`Outcome::DifferErrorVsValue`] — genuine semantic divergences. When both
/// engines error, the outcome is [`Outcome::BothError`]: per the harness
/// contract only the error *class* (parse/check/eval) is recorded, never the
/// error text, and a differing class is an error-timing implementation
/// difference rather than a correctness divergence, so it does not gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Outcome {
    /// Both engines produced the same normalized value.
    Agree,
    /// Both produced a value, but the normalized values differ. The most
    /// valuable signal — a genuine semantic divergence.
    DifferValue,
    /// One engine produced a value and the other an error of any class.
    DifferErrorVsValue,
    /// Both engines errored. The recorded detail notes whether the error
    /// classes matched; a class mismatch (e.g. check vs eval) is a timing
    /// difference, not a gating divergence.
    BothError,
    /// The expression could not be compared faithfully (feature gap on one
    /// side, an unrepresentable value, or a decode issue). Carries a reason.
    Skip,
}

impl Outcome {
    /// True for the gating divergences (genuine value disagreements). Note that
    /// [`Outcome::BothError`] is *not* a gating DIFFER even when the error
    /// classes differ.
    fn is_differ(self) -> bool {
        matches!(self, Outcome::DifferValue | Outcome::DifferErrorVsValue)
    }

    fn label(self) -> &'static str {
        match self {
            Outcome::Agree => "AGREE",
            Outcome::DifferValue => "DIFFER(value)",
            Outcome::DifferErrorVsValue => "DIFFER(error-vs-value)",
            Outcome::BothError => "BOTH_ERROR",
            Outcome::Skip => "SKIP",
        }
    }
}

/// The error class an engine assigned, when it errored. Error *text* is
/// deliberately not compared — only the class.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum ErrorClass {
    Parse,
    Check,
    Eval,
}

impl ErrorClass {
    fn as_str(self) -> &'static str {
        match self {
            ErrorClass::Parse => "parse",
            ErrorClass::Check => "check",
            ErrorClass::Eval => "eval",
        }
    }
}

/// The CEL-spec-expected outcome for a corpus case, used to attribute a
/// rust/cel-go disagreement to whichever engine deviates from the spec.
#[derive(Debug, Clone)]
enum SpecExpectation {
    /// The spec expects this exact value (normalized for comparison).
    Value(TaggedValue),
    /// The spec expects a value but it could not be normalized for an exact
    /// comparison (e.g. a constructed message); only the value-vs-error class
    /// is known.
    ValueClassOnly,
    /// The spec expects an evaluation error.
    Error,
    /// The spec expectation is absent or not a value/error distinction (e.g.
    /// a check-only typed result or an unknown-id result), or this is a seed
    /// with no governing spec entry.
    Unknown,
}

impl SpecExpectation {
    /// Derives the expected outcome from a corpus case's
    /// [`cel_conformance::matcher::ExpectedResult`].
    fn from_case(case: &cel_conformance::SimpleTestCase) -> Self {
        use cel_conformance::matcher::ExpectedResult;
        match &case.expected {
            Some(ExpectedResult::Value(value)) => Self::from_conformance_value(value),
            Some(ExpectedResult::Typed(typed)) => Self::from_conformance_value(&typed.value),
            Some(ExpectedResult::EvalError(_)) | Some(ExpectedResult::AnyEvalErrors(_)) => {
                SpecExpectation::Error
            }
            // TypeOnly / Unknown-ids / absent are not a runtime value-vs-error
            // distinction we can attribute on.
            _ => SpecExpectation::Unknown,
        }
    }

    /// Normalizes a spec [`cel_conformance::matcher::ConformanceValue`] into the
    /// shared tagged form, degrading to a class-only expectation when the value
    /// has no comparable encoding.
    fn from_conformance_value(value: &cel_conformance::matcher::ConformanceValue) -> Self {
        let tagged = TaggedValue::from_conformance_value(value);
        if tagged.contains_unrepresentable().is_some() {
            SpecExpectation::ValueClassOnly
        } else {
            SpecExpectation::Value(tagged)
        }
    }

    /// The value-vs-error class this expectation represents, when known.
    fn class(&self) -> Option<ValueErrorClass> {
        match self {
            SpecExpectation::Value(_) | SpecExpectation::ValueClassOnly => {
                Some(ValueErrorClass::Value)
            }
            SpecExpectation::Error => Some(ValueErrorClass::Error),
            SpecExpectation::Unknown => None,
        }
    }
}

/// A coarse value-vs-error classification used only for spec attribution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ValueErrorClass {
    Value,
    Error,
}

/// Normalized outcome from one engine for one expression.
#[derive(Debug, Clone)]
enum EngineOutcome {
    /// A comparable value.
    Value(TaggedValue),
    /// An error of a known class, with the engine's diagnostic text retained
    /// for report detail. The text is *not* used for classification — only the
    /// class is compared — but it makes a DIFFER record actionable.
    Error(ErrorClass, Option<String>),
    /// The outcome cannot be compared; carries a reason for the SKIP.
    Uncomparable(String),
}

/// A single expression's diff record, serialized into the JSON report.
#[derive(Debug, Serialize)]
struct CaseRecord {
    /// `corpus` or `seed`.
    source: &'static str,
    /// Stable identifier (corpus case id or seed note).
    id: String,
    /// The CEL expression text.
    expr: String,
    /// The comparison outcome.
    outcome: Outcome,
    /// The seed's thematic category label, when this record is a seed. Used to
    /// produce the curated-corpus thematic breakdown in the report.
    #[serde(skip_serializing_if = "Option::is_none")]
    category: Option<&'static str>,
    /// Human-readable detail: the divergence or the SKIP reason.
    #[serde(skip_serializing_if = "Option::is_none")]
    detail: Option<String>,
}

/// Per-category outcome tally for the curated seed set.
#[derive(Debug, Default, Serialize)]
struct CategoryTally {
    /// Seeds in this category that classified AGREE.
    agree: usize,
    /// Seeds in this category that classified SKIP.
    skip: usize,
    /// Seeds in this category that produced a gating DIFFER (should be zero).
    differ: usize,
    /// Seeds in this category recorded as a non-gating BOTH_ERROR class
    /// mismatch.
    both_error: usize,
}

/// The complete report written to `target/diffharness-report.json`.
#[derive(Debug, Serialize)]
struct Report {
    /// Per-outcome counts.
    counts: BTreeMap<String, usize>,
    /// Total expressions compared.
    total: usize,
    /// Thematic breakdown of the curated seed set, keyed by category label.
    seed_categories: BTreeMap<String, CategoryTally>,
    /// Total curated seeds compared (sum across categories).
    seed_total: usize,
    /// Every gating DIFFER record (the most valuable output).
    differs: Vec<CaseRecord>,
    /// Both-error records whose error *class* differed (parse/check/eval).
    /// Non-gating, retained for visibility into error-timing differences.
    both_error_class_mismatches: Vec<CaseRecord>,
    /// SKIP records grouped/summarized by reason.
    skip_reasons: BTreeMap<String, usize>,
}

/// What expression sources to run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// The full surface: vendored conformance corpus *plus* curated seeds.
    /// Slower and depends on the vendored corpus being present; suited to a
    /// manual or scheduled run.
    CorpusAndSeeds,
    /// Only the curated seeds: deterministic, fast, no dependence on the
    /// vendored corpus. This is the CI-gating mode.
    SeedsOnly,
}

/// Entry point for `cargo run -p xtask -- diff-conformance [--seeds-only]`.
///
/// `args` is the remaining argument list after the subcommand name. The only
/// recognized flag is `--seeds-only`, which restricts the run to the curated
/// seed set (the CI-gating mode). Any other argument is an error.
pub fn run(args: &[String]) -> ExitCode {
    let mode = match parse_mode(args) {
        Ok(mode) => mode,
        Err(message) => {
            eprintln!("diff-conformance: {message}");
            return ExitCode::from(2);
        }
    };
    let root = cel_conformance::workspace_root();
    match run_inner(&root, mode) {
        Ok(exit) => exit,
        Err(message) => {
            eprintln!("diff-conformance: {message}");
            ExitCode::from(2)
        }
    }
}

/// Parses the optional `--seeds-only` flag into a [`Mode`].
fn parse_mode(args: &[String]) -> Result<Mode, String> {
    match args {
        [] => Ok(Mode::CorpusAndSeeds),
        [flag] if flag == "--seeds-only" => Ok(Mode::SeedsOnly),
        [other, ..] => Err(format!(
            "unexpected argument {other:?}; usage: diff-conformance [--seeds-only]"
        )),
    }
}

fn run_inner(root: &Path, mode: Mode) -> Result<ExitCode, String> {
    eprintln!("diff-conformance: building and spawning the cel-go shim...");
    let mut shim = CelGoShim::build_and_spawn(root).map_err(|e| e.to_string())?;

    let env = Env::default();

    let mut records: Vec<CaseRecord> = Vec::new();

    // --- corpus expressions (no bindings, no type-env, no container) ---
    //
    // The corpus is the cross-check against Google's spec-authored suite. It is
    // not part of the deterministic CI gate (it is larger and relies on the
    // vendored corpus being present), so it is skipped in seeds-only mode.
    if mode == Mode::CorpusAndSeeds {
        let corpus = cel_conformance::load_corpus(root)
            .map_err(|e| format!("failed to load conformance corpus: {e}"))?;
        let mut corpus_considered = 0usize;
        for file in &corpus.test_files {
            for section in &file.sections {
                for case in &section.tests {
                    let Some(reason) = corpus_skip_reason(case) else {
                        let expr = case.expr.clone().expect("filtered cases carry an expr");
                        corpus_considered += 1;
                        let spec = SpecExpectation::from_case(case);
                        records.push(compare_one(
                            &env,
                            &mut shim,
                            "corpus",
                            case.id.clone(),
                            &expr,
                            None,
                            spec,
                        )?);
                        continue;
                    };
                    // Eligible-but-skipped corpus cases are recorded so the SKIP
                    // tally reflects the whole corpus surface, not just runnable
                    // cases. Cases with no expression at all are not counted.
                    if case.expr.is_some() {
                        records.push(CaseRecord {
                            source: "corpus",
                            id: case.id.clone(),
                            expr: case.expr.clone().unwrap_or_default(),
                            outcome: Outcome::Skip,
                            category: None,
                            detail: Some(reason),
                        });
                    }
                }
            }
        }
        eprintln!("diff-conformance: compared {corpus_considered} corpus expressions");
    } else {
        eprintln!("diff-conformance: seeds-only mode — skipping the vendored corpus");
    }

    // --- curated seed edge cases (always run; the CI-gating set) ---
    for seed in seeds::seed_expressions() {
        records.push(compare_one(
            &env,
            &mut shim,
            "seed",
            seed.note.to_owned(),
            seed.expr,
            Some(seed.category.label()),
            SpecExpectation::Unknown,
        )?);
    }
    eprintln!(
        "diff-conformance: compared {} curated seed expressions",
        seeds::seed_expressions().len()
    );

    shim.shutdown().map_err(|e| e.to_string())?;

    let report = build_report(records);
    write_report(root, &report)?;
    print_summary(&report);

    let gating_differs = report.counts.get("differ_value").copied().unwrap_or(0)
        + report
            .counts
            .get("differ_error_vs_value")
            .copied()
            .unwrap_or(0);
    if gating_differs > 0 {
        Ok(ExitCode::from(1))
    } else {
        Ok(ExitCode::SUCCESS)
    }
}

/// Returns `Some(reason)` when a corpus case is not eligible for a clean
/// `Env::default()` vs default-cel-go comparison, or `None` when it is runnable.
///
/// The harness intentionally limits itself to self-contained expressions: no
/// activation bindings, no extra checker symbols, and no namespace container,
/// because the cel-go shim evaluates against a fixed, binding-free environment.
fn corpus_skip_reason(case: &cel_conformance::SimpleTestCase) -> Option<String> {
    if case.expr.is_none() {
        return Some("upstream file did not yield an expression".to_owned());
    }
    if !case.bindings.is_empty()
        || !case.unknown_bindings.is_empty()
        || !case.unsupported_bindings.is_empty()
    {
        return Some("case requires activation bindings".to_owned());
    }
    if case.has_type_env {
        return Some("case declares a checker type-env".to_owned());
    }
    if case.container.is_some() {
        return Some("case sets a namespace container".to_owned());
    }
    if case.check_only {
        return Some("case is check-only (no evaluation outcome)".to_owned());
    }
    if case.disable_check {
        // These cases intentionally exercise *unchecked* parse-plus-eval (e.g.
        // unbound-variable lookups that the spec requires to surface as an
        // eval-time error: see google/cel-go#154). rust-cel's permissive
        // `Env::default()` reproduces that runtime-error behavior, but the
        // cel-go shim always runs the checker, so it rejects the same
        // expression at *check* time. The divergence is a fixed property of the
        // shim's environment, not a semantic disagreement, so it is not
        // comparable here.
        return Some("case requires unchecked evaluation (disable_check)".to_owned());
    }
    if let Some(reason) = extension_gap_reason(case.expr.as_deref().unwrap_or("")) {
        return Some(reason);
    }
    None
}

/// Detects expressions that exercise an extension library present in rust-cel's
/// default environment but absent from the cel-go shim's, so they would
/// otherwise surface as a one-sided cel-go check/parse error rather than a
/// semantic disagreement.
///
/// The matching is on the internal function namespace each extension reserves,
/// which is unambiguous: `cel.block` / `cel.index` / `cel.iterVar` belong to
/// the block-optimizer extension, and `ip(` / `cidr(` to rust-cel's network
/// extension. cel-go's shim enables neither (the block extension is an internal
/// optimization rewrite, and cel-go has no first-party network extension), so
/// these are extension-parity gaps recorded in the README's parity table.
///
/// # Matching accuracy
///
/// The checks are substring heuristics, not a full tokenizer. False positives
/// (where a substring accidentally matches text inside a string literal or an
/// unrelated identifier) would cause a false SKIP — a reduction in coverage
/// rather than a wrong AGREE/DIFFER, so the severity is low.
///
/// The `ip.` and `cidr.` selector markers use a small set of non-identifier
/// prefix chars to avoid matching identifiers that merely end in `ip` or `cidr`
/// (e.g. `ship.color` would match the bare `"ip."` pattern). A perfect fix
/// would require tokenization; the prefix narrowing is an acceptable middle
/// ground for the CEL corpus.
fn extension_gap_reason(expr: &str) -> Option<String> {
    const BLOCK_MARKERS: [&str; 3] = ["cel.block(", "cel.index(", "cel.iterVar("];
    if BLOCK_MARKERS.iter().any(|m| expr.contains(m)) {
        return Some("uses the block-optimizer extension (cel.block/index/iterVar), absent from the cel-go shim".to_owned());
    }
    // The conformance message fixtures (TestAllTypes, NestedTestAllTypes, ...)
    // are baked into rust-cel's environment but are not registered as protobuf
    // descriptors in the cel-go shim, which declares no type env. cel-go
    // therefore rejects a reference to them at check time while rust-cel
    // evaluates the literal. This is a descriptor-availability gap, not a
    // semantic disagreement. Match on a whitespace-stripped form because the
    // parser-tolerance fixtures spell the type name with embedded spaces
    // (e.g. ". cel. expr .conformance. proto3. TestAllTypes").
    let despaced: String = expr.chars().filter(|c| !c.is_whitespace()).collect();
    if despaced.contains("cel.expr.conformance.") {
        return Some(
            "constructs a conformance fixture message (cel.expr.conformance.*) that the cel-go shim has no descriptor for"
                .to_owned(),
        );
    }
    // Network functions are receiver-or-global calls on `ip`/`cidr` plus the
    // `isIP`/`isCIDR` predicates.
    //
    // `ip(` and `cidr(` are matched directly: a function call form starting
    // with those names is unambiguous (identifiers can't start mid-word here).
    //
    // `ip.` and `cidr.` as member-access selectors are narrowed to require a
    // non-identifier character before them (space, `(`, `[`, `,`, `!`, `=`)
    // so that identifiers *ending* in `ip` or `cidr` (e.g. `ship.route`) do
    // not trigger a false SKIP. This is not a full word-boundary tokenizer;
    // residual false positives inside string literals are possible but
    // negligible for the conformance corpus.
    if expr.contains("ip(")
        || expr.contains("isIP(")
        || expr.contains("cidr(")
        || expr.contains("isCIDR(")
    {
        return Some(
            "uses rust-cel's net.IP/net.CIDR extension, absent from the cel-go shim".to_owned(),
        );
    }
    // Selector forms: require a non-identifier char before `ip.` / `cidr.`
    // to avoid matching `ship.`, `equip.`, etc.
    const IP_SELECTOR_PREFIXES: [&str; 6] = [" ip.", "(ip.", "[ip.", ",ip.", "!ip.", "=ip."];
    const CIDR_SELECTOR_PREFIXES: [&str; 6] =
        [" cidr.", "(cidr.", "[cidr.", ",cidr.", "!cidr.", "=cidr."];
    if IP_SELECTOR_PREFIXES.iter().any(|m| expr.contains(m))
        || CIDR_SELECTOR_PREFIXES.iter().any(|m| expr.contains(m))
    {
        return Some(
            "uses rust-cel's net.IP/net.CIDR extension, absent from the cel-go shim".to_owned(),
        );
    }
    None
}

/// Evaluates one expression on both engines and classifies the comparison.
fn compare_one(
    env: &Env,
    shim: &mut CelGoShim,
    source: &'static str,
    id: String,
    expr: &str,
    category: Option<&'static str>,
    spec: SpecExpectation,
) -> Result<CaseRecord, String> {
    let rust = evaluate_rust(env, expr);
    let go_response = shim.eval(expr).map_err(|e| e.to_string())?;
    let go = interpret_go(&go_response);

    let (outcome, detail) = classify(&rust, &go, &spec);
    Ok(CaseRecord {
        source,
        id,
        expr: expr.to_owned(),
        outcome,
        category,
        detail,
    })
}

/// Evaluates an expression through rust-cel, normalizing the outcome.
fn evaluate_rust(env: &Env, expr: &str) -> EngineOutcome {
    let program = match env.compile(expr) {
        Ok(program) => program,
        Err(errors) => {
            // Compile covers parse + check; map the leading diagnostic's kind
            // to an error class. Parse errors take precedence when present.
            return EngineOutcome::Error(rust_error_class(&errors), Some(errors.to_string()));
        }
    };
    let activation = Activation::new();
    match program.eval_result(&activation) {
        EvalResult::Value(value) => {
            let tagged = TaggedValue::from_cel_value(&value);
            if let Some(reason) = tagged.contains_unrepresentable() {
                EngineOutcome::Uncomparable(format!("rust value not comparable: {reason}"))
            } else {
                EngineOutcome::Value(tagged)
            }
        }
        EvalResult::Error(errors) => {
            EngineOutcome::Error(ErrorClass::Eval, Some(errors.to_string()))
        }
        EvalResult::Unknown(_) => {
            EngineOutcome::Uncomparable("rust produced an unknown result".to_owned())
        }
        // `EvalResult` is `#[non_exhaustive]`: fail closed on any future variant.
        other => {
            EngineOutcome::Uncomparable(format!("rust produced an uncomparable result: {other:?}"))
        }
    }
}

/// Maps a rust-cel [`cel::ErrorSet`] to a single error class for comparison.
///
/// A compile failure can carry both parse and check diagnostics; parse is the
/// earlier, more fundamental class, so it wins when any parse diagnostic is
/// present. Otherwise the failure is a check error.
fn rust_error_class(errors: &cel::ErrorSet) -> ErrorClass {
    if errors
        .errors()
        .iter()
        .any(|e| e.kind() == CelErrorKind::Parse)
    {
        ErrorClass::Parse
    } else {
        ErrorClass::Check
    }
}

/// Interprets the cel-go shim's structured response into an [`EngineOutcome`].
fn interpret_go(response: &CelGoResponse) -> EngineOutcome {
    match response.outcome.as_str() {
        "result" => match &response.value {
            Some(json) => match TaggedValue::from_go_json(json) {
                Ok(tagged) => {
                    if let Some(reason) = tagged.contains_unrepresentable() {
                        EngineOutcome::Uncomparable(format!("go value not comparable: {reason}"))
                    } else {
                        EngineOutcome::Value(tagged)
                    }
                }
                Err(err) => EngineOutcome::Uncomparable(format!("go value decode: {err}")),
            },
            None => EngineOutcome::Uncomparable("go result outcome missing value".to_owned()),
        },
        "parse_error" => EngineOutcome::Error(ErrorClass::Parse, response.message.clone()),
        "check_error" => EngineOutcome::Error(ErrorClass::Check, response.message.clone()),
        "eval_error" => EngineOutcome::Error(ErrorClass::Eval, response.message.clone()),
        other => EngineOutcome::Uncomparable(format!("unknown go outcome {other:?}")),
    }
}

/// Classifies the pair of engine outcomes into an [`Outcome`] plus optional
/// detail string.
///
/// When the raw comparison is a DIFFER and the governing CEL spec entry is
/// available (`spec`), the result is *attributed*: if rust-cel matches the
/// spec's expected outcome class and cel-go does not, the case is reclassified
/// as a SKIP whose reason names it as a known cel-go deviation. This keeps the
/// DIFFER gate focused on disagreements where rust-cel is (or might be) the one
/// at fault, while still surfacing cel-go deviations in the SKIP tally.
fn classify(
    rust: &EngineOutcome,
    go: &EngineOutcome,
    spec: &SpecExpectation,
) -> (Outcome, Option<String>) {
    let (outcome, detail) = classify_raw(rust, go);
    if !outcome.is_differ() {
        return (outcome, detail);
    }
    // A documented, spec-grounded environment gap independent of any corpus
    // spec entry: cross-type numeric *equality*. Demote before spec attribution
    // so it applies to seeds (which carry no spec entry) as well as corpus
    // cases.
    if let Some(skip) = cross_type_equality_env_gap(rust, go) {
        return skip;
    }
    attribute_with_spec(rust, go, spec, outcome, detail)
}

/// Recognizes the cross-type-numeric-*equality* checker-strictness gap and
/// demotes it from a gating DIFFER to a documented SKIP.
///
/// Per the CEL spec, the **type-checker** asserts equality operands are the
/// same type (homogeneous equality), while the **runtime** uses *heterogeneous*
/// numeric equality, treating all numeric types as points on one number line
/// (cel-spec v0.7.0+; see cel-go PR google/cel-go#482). rust-cel's default
/// checker is permissive here, so `1 == 1u`, `1 == 1.0`, `1u == 1.0`, etc.
/// reach the runtime and yield the spec's heterogeneous-equality value. cel-go
/// leaves its checker strict — `cel.CrossTypeNumericComparisons(true)` toggles
/// only the *ordering* overloads (`<`/`>`/...), not equality — so it rejects
/// the same expression at *check* time.
///
/// Neither engine is wrong: rust-cel matches the spec's *runtime* equality,
/// cel-go matches the spec's *checker* rule. It is a checker-strictness
/// environment gap (the same class as the cross-type *comparison* gap the
/// README documents), not a value divergence, so it must not gate. The
/// detection is narrow: rust produced a value, cel-go produced a *check* error
/// whose text names a `_==_` / `_!=_` overload rejection.
fn cross_type_equality_env_gap(
    rust: &EngineOutcome,
    go: &EngineOutcome,
) -> Option<(Outcome, Option<String>)> {
    let EngineOutcome::Value(_) = rust else {
        return None;
    };
    let EngineOutcome::Error(ErrorClass::Check, Some(message)) = go else {
        return None;
    };
    let mentions_equality_overload = message.contains("no matching overload for '_==_'")
        || message.contains("no matching overload for '_!=_'");
    if !mentions_equality_overload {
        return None;
    }
    Some((
        Outcome::Skip,
        Some(format!(
            "cross-type numeric equality checker-strictness gap: rust-cel's default checker is \
             permissive (spec heterogeneous-equality value at runtime), cel-go's checker rejects \
             at check time (spec homogeneous-equality checker rule); {}",
            go_check_error_summary(message)
        )),
    ))
}

/// Trims a multi-line cel-go check error to its first line for a compact SKIP
/// reason (the carets/source-context lines add no information here).
fn go_check_error_summary(message: &str) -> String {
    message.lines().next().unwrap_or(message).trim().to_owned()
}

/// Raw value-vs-value / error-vs-error comparison, before spec attribution.
fn classify_raw(rust: &EngineOutcome, go: &EngineOutcome) -> (Outcome, Option<String>) {
    match (rust, go) {
        // Either side declared the case uncomparable -> SKIP with both reasons.
        (EngineOutcome::Uncomparable(r), EngineOutcome::Uncomparable(g)) => {
            (Outcome::Skip, Some(format!("rust: {r}; go: {g}")))
        }
        (EngineOutcome::Uncomparable(r), _) => (Outcome::Skip, Some(r.clone())),
        (_, EngineOutcome::Uncomparable(g)) => (Outcome::Skip, Some(g.clone())),

        (EngineOutcome::Value(rv), EngineOutcome::Value(gv)) => {
            if rv == gv {
                (Outcome::Agree, None)
            } else {
                (Outcome::DifferValue, Some(format!("rust={rv:?} go={gv:?}")))
            }
        }
        (EngineOutcome::Error(rc, rm), EngineOutcome::Error(gc, gm)) => {
            if rc == gc {
                // Both errored in the same class: full agreement on the
                // error-or-not axis. Error text is intentionally not compared.
                (Outcome::Agree, None)
            } else {
                // Both errored but at different stages (e.g. rust rejects at
                // check time, cel-go at eval time). Recorded for visibility but
                // not gated: it is an error-timing implementation difference,
                // not a value divergence.
                (
                    Outcome::BothError,
                    Some(format!(
                        "both error, differing class: rust={} ({}) go={} ({})",
                        rc.as_str(),
                        rm.as_deref().unwrap_or(""),
                        gc.as_str(),
                        gm.as_deref().unwrap_or("")
                    )),
                )
            }
        }
        (EngineOutcome::Value(rv), EngineOutcome::Error(gc, gm)) => (
            Outcome::DifferErrorVsValue,
            Some(format!(
                "rust=value({rv:?}) go=error({}: {})",
                gc.as_str(),
                gm.as_deref().unwrap_or("")
            )),
        ),
        (EngineOutcome::Error(rc, rm), EngineOutcome::Value(gv)) => (
            Outcome::DifferErrorVsValue,
            Some(format!(
                "rust=error({}: {}) go=value({gv:?})",
                rc.as_str(),
                rm.as_deref().unwrap_or("")
            )),
        ),
    }
}

/// The value-vs-error class an engine outcome falls into, for spec attribution.
fn outcome_class(outcome: &EngineOutcome) -> Option<ValueErrorClass> {
    match outcome {
        EngineOutcome::Value(_) => Some(ValueErrorClass::Value),
        EngineOutcome::Error(..) => Some(ValueErrorClass::Error),
        EngineOutcome::Uncomparable(_) => None,
    }
}

/// Reclassifies a DIFFER as a documented cel-go deviation (SKIP) when rust-cel
/// matches the CEL spec and cel-go does not. Two attribution levels apply:
///
/// 1. **Exact value**: the spec expects a specific value, rust-cel produces
///    exactly that value, and cel-go produces a different value or an error.
/// 2. **Value-vs-error class**: the spec expects a value (resp. error),
///    rust-cel's outcome is in that class, and cel-go's is not.
///
/// All other DIFFERs are returned unchanged so they keep gating: rust-cel
/// deviating from the spec, neither engine matching, or no governing spec
/// entry (seeds, type-only cases).
fn attribute_with_spec(
    rust: &EngineOutcome,
    go: &EngineOutcome,
    spec: &SpecExpectation,
    outcome: Outcome,
    detail: Option<String>,
) -> (Outcome, Option<String>) {
    // Level 1: exact-value attribution for value-vs-value disagreements.
    if let (SpecExpectation::Value(expected), EngineOutcome::Value(rust_value)) = (spec, rust) {
        let go_matches_exact = matches!(go, EngineOutcome::Value(gv) if gv == expected);
        if rust_value == expected && !go_matches_exact {
            return cel_go_deviation("the exact value", detail);
        }
    }

    // Level 2: value-vs-error class attribution.
    let Some(spec_class) = spec.class() else {
        return (outcome, detail);
    };
    let (Some(rust_class), Some(go_class)) = (outcome_class(rust), outcome_class(go)) else {
        return (outcome, detail);
    };
    if rust_class == spec_class && go_class != spec_class {
        return cel_go_deviation(class_label(spec_class), detail);
    }
    (outcome, detail)
}

/// Builds the SKIP record for a confirmed cel-go-deviates-from-spec finding.
fn cel_go_deviation(expectation: &str, detail: Option<String>) -> (Outcome, Option<String>) {
    let detail = detail.unwrap_or_default();
    (
        Outcome::Skip,
        Some(format!(
            "cel-go deviates from CEL spec (rust-cel matches: spec expects {expectation}); {detail}"
        )),
    )
}

fn class_label(class: ValueErrorClass) -> &'static str {
    match class {
        ValueErrorClass::Value => "a value",
        ValueErrorClass::Error => "an evaluation error",
    }
}

/// Aggregates case records into the final report.
fn build_report(records: Vec<CaseRecord>) -> Report {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut skip_reasons: BTreeMap<String, usize> = BTreeMap::new();
    let mut seed_categories: BTreeMap<String, CategoryTally> = BTreeMap::new();
    let mut seed_total = 0usize;
    let mut differs: Vec<CaseRecord> = Vec::new();
    let mut both_error_class_mismatches: Vec<CaseRecord> = Vec::new();
    let total = records.len();

    for record in records {
        *counts
            .entry(outcome_key(record.outcome).to_owned())
            .or_default() += 1;
        if let Some(category) = record.category {
            seed_total += 1;
            let tally = seed_categories.entry(category.to_owned()).or_default();
            match record.outcome {
                Outcome::Agree => tally.agree += 1,
                Outcome::Skip => tally.skip += 1,
                Outcome::DifferValue | Outcome::DifferErrorVsValue => tally.differ += 1,
                Outcome::BothError => tally.both_error += 1,
            }
        }
        match record.outcome {
            Outcome::Skip => {
                let reason = record
                    .detail
                    .clone()
                    .unwrap_or_else(|| "unspecified".to_owned());
                *skip_reasons.entry(reason).or_default() += 1;
            }
            Outcome::DifferValue | Outcome::DifferErrorVsValue => differs.push(record),
            // Only both-error cases whose class differed carry a detail; the
            // same-class ones are recorded as AGREE, so any BothError here is a
            // class mismatch worth surfacing.
            Outcome::BothError => both_error_class_mismatches.push(record),
            Outcome::Agree => {}
        }
    }

    Report {
        counts,
        total,
        seed_categories,
        seed_total,
        differs,
        both_error_class_mismatches,
        skip_reasons,
    }
}

fn outcome_key(outcome: Outcome) -> &'static str {
    match outcome {
        Outcome::Agree => "agree",
        Outcome::DifferValue => "differ_value",
        Outcome::DifferErrorVsValue => "differ_error_vs_value",
        Outcome::BothError => "both_error",
        Outcome::Skip => "skip",
    }
}

fn write_report(root: &Path, report: &Report) -> Result<(), String> {
    let path = root.join("target/diffharness-report.json");
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    let json =
        serde_json::to_string_pretty(report).map_err(|e| format!("serialize report: {e}"))?;
    std::fs::write(&path, json).map_err(|e| format!("write {}: {e}", path.display()))?;
    eprintln!(
        "diff-conformance: detailed report written to {}",
        path.display()
    );
    Ok(())
}

/// Prints the per-class summary and every DIFFER to stdout.
fn print_summary(report: &Report) {
    let mut summary = String::new();
    let _ = writeln!(
        summary,
        "diff-conformance summary ({} expressions)",
        report.total
    );
    for outcome in [
        Outcome::Agree,
        Outcome::DifferValue,
        Outcome::DifferErrorVsValue,
        Outcome::BothError,
        Outcome::Skip,
    ] {
        let count = report
            .counts
            .get(outcome_key(outcome))
            .copied()
            .unwrap_or(0);
        let _ = writeln!(summary, "  {:<24} {count}", outcome.label());
    }

    if !report.seed_categories.is_empty() {
        let _ = writeln!(
            summary,
            "\nCurated seed corpus ({} seeds) — thematic breakdown (AGREE/SKIP/DIFFER/BOTH_ERR):",
            report.seed_total
        );
        for (category, tally) in &report.seed_categories {
            let _ = writeln!(
                summary,
                "  {:<20} {:>4} / {:>3} / {:>2} / {:>2}",
                category, tally.agree, tally.skip, tally.differ, tally.both_error
            );
        }
    }

    if report.differs.is_empty() {
        let _ = writeln!(
            summary,
            "\nNo gating DIFFERs. rust-cel and cel-go agree on every comparable expression."
        );
    } else {
        let _ = writeln!(
            summary,
            "\nDIFFERs (investigate — these are the most valuable output):"
        );
        for record in &report.differs {
            let _ = writeln!(
                summary,
                "  [{}] {} :: {}\n      {} | {}",
                record.outcome.label(),
                record.source,
                record.id,
                record.expr,
                record.detail.as_deref().unwrap_or("")
            );
        }
    }

    if !report.both_error_class_mismatches.is_empty() {
        let _ = writeln!(
            summary,
            "\nBOTH_ERROR with differing class (non-gating; error-timing differences):"
        );
        for record in &report.both_error_class_mismatches {
            let _ = writeln!(
                summary,
                "  {} :: {}\n      {} | {}",
                record.source,
                record.id,
                record.expr,
                record.detail.as_deref().unwrap_or("")
            );
        }
    }

    if !report.skip_reasons.is_empty() {
        let _ = writeln!(summary, "\nSKIP reasons:");
        let mut reasons: Vec<(&String, &usize)> = report.skip_reasons.iter().collect();
        reasons.sort_by(|a, b| b.1.cmp(a.1));
        for (reason, count) in reasons {
            let _ = writeln!(summary, "  {count:>5}  {reason}");
        }
    }

    print!("{summary}");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn val(v: TaggedValue) -> EngineOutcome {
        EngineOutcome::Value(v)
    }
    fn err(c: ErrorClass) -> EngineOutcome {
        EngineOutcome::Error(c, Some("msg".to_owned()))
    }

    #[test]
    fn parse_mode_defaults_to_corpus_and_seeds() {
        assert_eq!(parse_mode(&[]).unwrap(), Mode::CorpusAndSeeds);
    }

    #[test]
    fn parse_mode_recognizes_seeds_only() {
        assert_eq!(
            parse_mode(&["--seeds-only".to_owned()]).unwrap(),
            Mode::SeedsOnly
        );
    }

    #[test]
    fn parse_mode_rejects_unknown_argument() {
        // A typo or stray argument must be a hard error, not silently ignored,
        // so a CI invocation can't accidentally run the wrong (slower, corpus)
        // mode while believing it ran seeds-only.
        let err = parse_mode(&["--seeds".to_owned()]).unwrap_err();
        assert!(err.contains("unexpected argument"));
    }

    #[test]
    fn agree_on_equal_values() {
        let (o, _) = classify(
            &val(TaggedValue::Int(1)),
            &val(TaggedValue::Int(1)),
            &SpecExpectation::Unknown,
        );
        assert_eq!(o, Outcome::Agree);
    }

    #[test]
    fn differ_on_unequal_values_without_spec() {
        let (o, _) = classify(
            &val(TaggedValue::Int(1)),
            &val(TaggedValue::Int(2)),
            &SpecExpectation::Unknown,
        );
        assert_eq!(o, Outcome::DifferValue, "a value mismatch must gate");
    }

    #[test]
    fn both_error_same_class_is_agree() {
        let (o, _) = classify(
            &err(ErrorClass::Eval),
            &err(ErrorClass::Eval),
            &SpecExpectation::Unknown,
        );
        assert_eq!(o, Outcome::Agree);
    }

    #[test]
    fn both_error_different_class_is_non_gating() {
        let (o, detail) = classify(
            &err(ErrorClass::Check),
            &err(ErrorClass::Eval),
            &SpecExpectation::Unknown,
        );
        assert_eq!(o, Outcome::BothError);
        assert!(!o.is_differ(), "a both-error class mismatch must not gate");
        assert!(detail.unwrap().contains("differing class"));
    }

    #[test]
    fn value_vs_error_gates() {
        let (o, _) = classify(
            &val(TaggedValue::Int(1)),
            &err(ErrorClass::Eval),
            &SpecExpectation::Unknown,
        );
        assert_eq!(o, Outcome::DifferErrorVsValue);
        assert!(o.is_differ());
    }

    #[test]
    fn spec_attribution_demotes_celgo_value_deviation() {
        // Spec expects an error, rust errors, cel-go returns a value: this is a
        // cel-go deviation, demoted from a gating DIFFER to a documented SKIP.
        let (o, detail) = classify(
            &err(ErrorClass::Eval),
            &val(TaggedValue::Bool(true)),
            &SpecExpectation::Error,
        );
        assert_eq!(o, Outcome::Skip);
        assert!(detail.unwrap().contains("cel-go deviates"));
    }

    #[test]
    fn spec_attribution_keeps_rust_deviation_gating() {
        // Spec expects an error, rust returns a value, cel-go errors: rust-cel
        // deviates, so this MUST keep gating (not be excused).
        let (o, _) = classify(
            &val(TaggedValue::Int(0)),
            &err(ErrorClass::Eval),
            &SpecExpectation::Error,
        );
        assert_eq!(
            o,
            Outcome::DifferErrorVsValue,
            "a rust-cel deviation from spec must keep gating"
        );
    }

    #[test]
    fn spec_exact_value_demotes_celgo_wrong_value() {
        // Spec expects exactly 1.38e-23; rust matches, cel-go is one ULP off.
        let expected = TaggedValue::Double(tagged::Double(1.38e-23));
        let rust = val(expected.clone());
        let go = val(TaggedValue::Double(tagged::Double(1.3799999999999998e-23)));
        let (o, detail) = classify(&rust, &go, &SpecExpectation::Value(expected));
        assert_eq!(o, Outcome::Skip);
        assert!(detail.unwrap().contains("the exact value"));
    }

    #[test]
    fn spec_exact_value_keeps_rust_wrong_value_gating() {
        // Spec expects 5; cel-go matches it, rust does not -> rust deviates.
        let expected = TaggedValue::Int(5);
        let rust = val(TaggedValue::Int(6));
        let go = val(TaggedValue::Int(5));
        let (o, _) = classify(&rust, &go, &SpecExpectation::Value(expected));
        assert_eq!(
            o,
            Outcome::DifferValue,
            "rust-cel diverging from the spec value must keep gating"
        );
    }

    #[test]
    fn cross_type_equality_check_error_is_demoted_to_skip() {
        // rust returns a value (spec heterogeneous-equality runtime), cel-go
        // rejects at check time with a `_==_` overload error: a documented
        // checker-strictness env gap, demoted from a gating DIFFER to a SKIP.
        let go = EngineOutcome::Error(
            ErrorClass::Check,
            Some(
                "ERROR: <input>:1:3: found no matching overload for '_==_' applied to '(int, uint)'\n | 1 == 1u\n | ..^"
                    .to_owned(),
            ),
        );
        let (o, detail) = classify(
            &val(TaggedValue::Bool(true)),
            &go,
            &SpecExpectation::Unknown,
        );
        assert_eq!(o, Outcome::Skip);
        assert!(detail.unwrap().contains("checker-strictness gap"));
    }

    #[test]
    fn cross_type_inequality_check_error_is_demoted_to_skip() {
        let go = EngineOutcome::Error(
            ErrorClass::Check,
            Some("found no matching overload for '_!=_' applied to '(double, int)'".to_owned()),
        );
        let (o, _) = classify(
            &val(TaggedValue::Bool(false)),
            &go,
            &SpecExpectation::Unknown,
        );
        assert_eq!(o, Outcome::Skip);
    }

    #[test]
    fn unrelated_check_error_against_value_still_gates() {
        // A check error that is NOT an equality-overload rejection must keep
        // gating — the demotion is narrow and must not swallow real divergences
        // (e.g. a genuinely missing function rust accepts but cel-go rejects).
        let go = EngineOutcome::Error(
            ErrorClass::Check,
            Some("undeclared reference to 'frobnicate'".to_owned()),
        );
        let (o, _) = classify(&val(TaggedValue::Int(1)), &go, &SpecExpectation::Unknown);
        assert_eq!(
            o,
            Outcome::DifferErrorVsValue,
            "non-equality check errors must keep gating"
        );
    }

    #[test]
    fn uncomparable_either_side_is_skip() {
        let (o, _) = classify(
            &EngineOutcome::Uncomparable("rust gap".to_owned()),
            &val(TaggedValue::Int(1)),
            &SpecExpectation::Unknown,
        );
        assert_eq!(o, Outcome::Skip);
    }

    #[test]
    fn block_ext_expression_is_extension_gap() {
        assert!(extension_gap_reason("cel.block([1], cel.index(0))").is_some());
        assert!(extension_gap_reason("cel.index(0)").is_some());
    }

    #[test]
    fn network_ext_expression_is_extension_gap() {
        assert!(extension_gap_reason("ip('1.2.3.4')").is_some());
        assert!(extension_gap_reason("isIP('1.2.3.4')").is_some());
        assert!(extension_gap_reason("'1.2.3.4'").is_none());
    }

    #[test]
    fn network_ip_selector_form_is_extension_gap() {
        // Receiver-call form: "x.ip.version" after a space-delimited token.
        assert!(extension_gap_reason("(ip.version)").is_some());
        assert!(extension_gap_reason("cidr('10.0.0.0/8')").is_some());
    }

    #[test]
    fn identifier_ending_in_ip_is_not_extension_gap() {
        // `ship.color` and `equip.count` must not be mistaken for ip/cidr
        // extension calls (regression guard for false-positive SKIP).
        assert!(
            extension_gap_reason("ship.color").is_none(),
            "identifier ending in `ip` before `.` must not be flagged"
        );
        assert!(
            extension_gap_reason("equip.count == 3").is_none(),
            "identifier ending in `ip` before `.` must not be flagged"
        );
        assert!(
            extension_gap_reason("acidrize(x)").is_none(),
            "identifier starting with `cidr` prefix but not `cidr(` must not be flagged"
        );
    }

    #[test]
    fn conformance_message_with_whitespace_is_extension_gap() {
        // Parser-tolerance fixtures spell the fixture type with embedded spaces.
        assert!(
            extension_gap_reason("[ . cel. expr .conformance. proto3. TestAllTypes {} ]").is_some()
        );
    }
}
