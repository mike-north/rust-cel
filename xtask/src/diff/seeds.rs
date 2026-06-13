//! Hand-curated, language-neutral edge-case expressions for the differential
//! harness.
//!
//! These complement the vendored conformance corpus with expressions chosen to
//! stress corners that the spec simple-suite under-exercises: arithmetic boundaries
//! and overflow, string/bytes operations and unicode, list/map/comprehension
//! combinations, timestamp/duration arithmetic and time zones, optionals, the
//! extension functions (strings/math/lists/sets/encoders/regex), type
//! conversions, equality/ordering across the numeric domains, and
//! ternary/short-circuit evaluation. They are organized by [`SeedCategory`] so
//! the differential report can show a thematic breakdown.
//!
//! ## Integrity boundary
//!
//! These are **differential** seeds: their oracle is cel-go agreement, not a
//! hand-authored spec-expected value. They are NOT spec-conformance cases and
//! deliberately live *only* here — never in the vendored `conformance/` corpus
//! or its manifest, whose Pass count signals Google-spec conformance. Do not
//! migrate seeds into that corpus.
//!
//! ## Selection rule
//!
//! Every seed must, under the harness's `Env::default()` vs the cel-go shim
//! environment, currently classify as **AGREE** or as a documented **SKIP**
//! (an extension cel-go's shim lacks, or an unrepresentable value). Seeds carry
//! no governing spec entry, so a raw value/error disagreement on a seed gates
//! directly — there is no spec attribution to excuse a cel-go deviation. The
//! consequence is intentional: a seed that surfaces a gating DIFFER is either a
//! rust-cel bug (the most valuable possible finding — investigate, do not paper
//! over) or an undocumented cel-go deviation. Such an expression must not be
//! added as a plain seed; document it in the harness report instead.

/// A thematic grouping for a seed, used to summarize coverage by area.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeedCategory {
    /// Integer/unsigned/double arithmetic, overflow, division, modulo.
    Arithmetic,
    /// Equality and ordering, including across numeric domains.
    Comparison,
    /// Numeric/string/bytes type conversions.
    Conversion,
    /// String operations, unicode, and the `strings` extension.
    Strings,
    /// Bytes operations and base64 (`encoders`) handling.
    Bytes,
    /// List/map construction, indexing, membership, and comprehensions.
    Collections,
    /// Comprehension macros (map/filter/all/exists/exists_one) combinations.
    Comprehensions,
    /// Timestamp/duration construction, arithmetic, accessors, time zones.
    TimeAndDuration,
    /// Optional types and optional field/index selection.
    Optionals,
    /// `math` extension (greatest/least/bit ops/rounding).
    MathExt,
    /// `lists` extension (range/sort/flatten/distinct/reverse).
    ListsExt,
    /// `sets` extension (contains/equivalent/intersects).
    SetsExt,
    /// `type()` introspection and the dynamic-dispatch (`dyn`) corner.
    TypesAndDyn,
    /// Ternary conditional and logical short-circuit semantics.
    LogicAndTernary,
}

impl SeedCategory {
    /// A short stable label used in the thematic report breakdown.
    pub fn label(self) -> &'static str {
        match self {
            SeedCategory::Arithmetic => "arithmetic",
            SeedCategory::Comparison => "comparison",
            SeedCategory::Conversion => "conversion",
            SeedCategory::Strings => "strings",
            SeedCategory::Bytes => "bytes",
            SeedCategory::Collections => "collections",
            SeedCategory::Comprehensions => "comprehensions",
            SeedCategory::TimeAndDuration => "time_and_duration",
            SeedCategory::Optionals => "optionals",
            SeedCategory::MathExt => "math_ext",
            SeedCategory::ListsExt => "lists_ext",
            SeedCategory::SetsExt => "sets_ext",
            SeedCategory::TypesAndDyn => "types_and_dyn",
            SeedCategory::LogicAndTernary => "logic_and_ternary",
        }
    }
}

/// A single curated expression with its theme and a short rationale.
#[derive(Debug, Clone, Copy)]
pub struct Seed {
    /// The thematic category, for the report breakdown.
    pub category: SeedCategory,
    /// The CEL expression text.
    pub expr: &'static str,
    /// Why this edge case is interesting.
    pub note: &'static str,
}

/// Returns the curated edge-case expression list.
pub fn seed_expressions() -> &'static [Seed] {
    SEEDS
}

/// Convenience constructor keeping the seed table dense and readable.
const fn seed(category: SeedCategory, expr: &'static str, note: &'static str) -> Seed {
    Seed {
        category,
        expr,
        note,
    }
}

use SeedCategory::{
    Arithmetic, Bytes, Collections, Comparison, Comprehensions, Conversion, ListsExt,
    LogicAndTernary, MathExt, Optionals, SetsExt, Strings, TimeAndDuration, TypesAndDyn,
};

const SEEDS: &[Seed] = &[
    // ===================================================================
    // Arithmetic: boundaries, overflow, division, modulo, mixed domains.
    // ===================================================================
    seed(Arithmetic, "1 + 1", "int addition"),
    seed(Arithmetic, "9223372036854775807", "int64 max literal"),
    seed(Arithmetic, "-9223372036854775808", "int64 min literal"),
    seed(
        Arithmetic,
        "9223372036854775807 + 1",
        "int overflow -> error",
    ),
    seed(
        Arithmetic,
        "9223372036854775807 + (-1)",
        "int add near max, no overflow",
    ),
    seed(
        Arithmetic,
        "-9223372036854775808 - 1",
        "int subtraction underflow -> error",
    ),
    seed(
        Arithmetic,
        "9223372036854775807 * 2",
        "int multiply overflow -> error",
    ),
    seed(Arithmetic, "1 / 0", "int division by zero -> error"),
    seed(Arithmetic, "1 % 0", "int modulo by zero -> error"),
    seed(
        Arithmetic,
        "-9223372036854775808 / -1",
        "int min negation overflow -> error",
    ),
    seed(
        Arithmetic,
        "-9223372036854775808 % -1",
        "int min modulo -1 (well-defined 0)",
    ),
    seed(Arithmetic, "7 % 3", "int modulo"),
    seed(Arithmetic, "-7 % 3", "int modulo with negative dividend"),
    seed(Arithmetic, "7 % -3", "int modulo with negative divisor"),
    seed(Arithmetic, "-7 / 2", "int division truncates toward zero"),
    seed(
        Arithmetic,
        "7 / -2",
        "int division negative quotient truncation",
    ),
    seed(Arithmetic, "-(-9223372036854775807)", "int unary negation"),
    seed(Arithmetic, "18446744073709551615u", "uint64 max literal"),
    seed(
        Arithmetic,
        "18446744073709551615u + 1u",
        "uint overflow -> error",
    ),
    seed(Arithmetic, "0u - 1u", "uint underflow -> error"),
    seed(
        Arithmetic,
        "18446744073709551615u * 2u",
        "uint multiply overflow -> error",
    ),
    seed(Arithmetic, "10u / 3u", "uint division"),
    seed(Arithmetic, "10u % 3u", "uint modulo"),
    seed(Arithmetic, "1u / 0u", "uint division by zero -> error"),
    seed(Arithmetic, "1u % 0u", "uint modulo by zero -> error"),
    seed(Arithmetic, "1.0 / 0.0", "double division by zero -> +Inf"),
    seed(Arithmetic, "-1.0 / 0.0", "double division by zero -> -Inf"),
    seed(Arithmetic, "0.0 / 0.0", "double 0/0 -> NaN"),
    seed(Arithmetic, "0.1 + 0.2", "double rounding"),
    seed(Arithmetic, "1.0e308 * 10.0", "double overflow -> +Inf"),
    seed(Arithmetic, "-1.0e308 * 10.0", "double overflow -> -Inf"),
    seed(
        Arithmetic,
        "5.0 % 3.0 == 5.0 % 3.0",
        "double has no modulo -> both engines error (agrees on error)",
    ),
    seed(Arithmetic, "2.5 * 4.0", "double multiplication"),
    seed(Arithmetic, "-0.0", "negative zero literal"),
    seed(Arithmetic, "0.0 == -0.0", "positive/negative zero equality"),
    seed(Arithmetic, "1 - 2 - 3", "left-associative subtraction"),
    seed(Arithmetic, "2 + 3 * 4", "precedence: multiply before add"),
    seed(
        Arithmetic,
        "(2 + 3) * 4",
        "parenthesized precedence override",
    ),
    // ===================================================================
    // Comparison & equality across and within numeric domains.
    // ===================================================================
    seed(Comparison, "1 == 1", "int equality"),
    seed(Comparison, "1 != 2", "int inequality"),
    seed(Comparison, "1 < 2", "int less-than"),
    seed(Comparison, "2 >= 2", "int greater-or-equal"),
    seed(Comparison, "double(1) == 1.0", "double-built equality"),
    seed(Comparison, "1 == 1u", "cross-type int/uint equality"),
    seed(Comparison, "1 == 1.0", "cross-type int/double equality"),
    seed(Comparison, "1u == 1.0", "cross-type uint/double equality"),
    seed(Comparison, "1 < 2u", "cross-type int/uint comparison"),
    seed(Comparison, "2.5 > 2", "cross-type double/int comparison"),
    seed(Comparison, "1 < 1.5", "cross-type int/double comparison"),
    seed(Comparison, "3u <= 3", "cross-type uint/int comparison"),
    seed(
        Comparison,
        "9223372036854775807 < 9223372036854775808u",
        "int max < uint just above int range",
    ),
    seed(
        Comparison,
        "-1 < 0u",
        "negative int always less than any uint",
    ),
    seed(Comparison, "1.5 == 1", "double-with-fraction != int"),
    seed(Comparison, "0.0 / 0.0 == 0.0 / 0.0", "NaN != NaN"),
    seed(
        Comparison,
        "\"abc\" < \"abd\"",
        "string lexicographic ordering",
    ),
    seed(Comparison, "\"Z\" < \"a\"", "string ordering by code point"),
    seed(Comparison, "\"abc\" == \"abc\"", "string equality"),
    seed(Comparison, "[1, 2] == [1, 2]", "list equality"),
    seed(
        Comparison,
        "[1, 2] == [2, 1]",
        "list order matters for equality",
    ),
    seed(Comparison, "[1, 2, 3] != [1, 2]", "list length inequality"),
    seed(
        Comparison,
        "{\"a\": 1, \"b\": 2} == {\"b\": 2, \"a\": 1}",
        "map equality is order-independent",
    ),
    seed(Comparison, "{1: 2} == {1: 3}", "map value inequality"),
    seed(Comparison, "true == true", "bool equality"),
    seed(Comparison, "b\"abc\" == b\"abc\"", "bytes equality"),
    seed(Comparison, "b\"abc\" < b\"abd\"", "bytes ordering"),
    seed(Comparison, "null == null", "null equality"),
    seed(
        Comparison,
        "[1, 2.0, 3u] == [1, 2.0, 3u]",
        "heterogeneous list equality",
    ),
    // ===================================================================
    // Conversions between numeric, string, bool, bytes types.
    // ===================================================================
    seed(Conversion, "int(\"123\")", "string-to-int conversion"),
    seed(Conversion, "int(\"-123\")", "negative string-to-int"),
    seed(
        Conversion,
        "int(\"not a number\")",
        "bad string-to-int -> error",
    ),
    seed(
        Conversion,
        "int(1.9)",
        "double-to-int truncation toward zero",
    ),
    seed(Conversion, "int(-1.9)", "negative double-to-int truncation"),
    seed(Conversion, "int(3u)", "uint-to-int conversion"),
    seed(
        Conversion,
        "int(18446744073709551615u)",
        "uint max to int -> overflow error",
    ),
    seed(Conversion, "uint(3)", "int-to-uint conversion"),
    seed(Conversion, "uint(-1)", "negative int-to-uint -> error"),
    seed(Conversion, "uint(\"42\")", "string-to-uint conversion"),
    seed(Conversion, "double(3)", "int-to-double conversion"),
    seed(Conversion, "double(\"1.5\")", "string-to-double conversion"),
    seed(Conversion, "double(\"inf\")", "string 'inf' to double"),
    seed(Conversion, "string(123)", "int-to-string conversion"),
    seed(Conversion, "string(1.5)", "double-to-string conversion"),
    seed(Conversion, "string(true)", "bool-to-string conversion"),
    seed(Conversion, "string(b\"hi\")", "valid utf-8 bytes-to-string"),
    seed(
        Conversion,
        "string(b\"\\xff\\xfe\")",
        "invalid utf-8 bytes-to-string -> error",
    ),
    seed(Conversion, "bytes(\"hello\")", "string-to-bytes conversion"),
    seed(Conversion, "bool(\"true\")", "string-to-bool conversion"),
    seed(Conversion, "bool(\"TRUE\")", "string-to-bool case variant"),
    seed(
        Conversion,
        "bool(\"notabool\")",
        "bad string-to-bool -> error",
    ),
    seed(Conversion, "dyn(1) == 1", "dyn round-trips an int"),
    // ===================================================================
    // Strings: unicode, indexing, and the strings extension functions.
    // ===================================================================
    seed(Strings, "\"a\" + \"b\"", "string concatenation"),
    seed(Strings, "\"\" + \"x\"", "empty-string concatenation"),
    seed(Strings, "\"héllo\".size()", "unicode size (code points)"),
    seed(
        Strings,
        "\"😀\".size()",
        "astral-plane code point size is 1",
    ),
    seed(Strings, "size(\"abc\")", "global size() on string"),
    seed(Strings, "\"a,b,c\".split(\",\")", "strings.split extension"),
    seed(
        Strings,
        "\"a,b,c\".split(\",\", 2)",
        "strings.split with limit",
    ),
    // NOTE: `"abc".split("")` (empty separator) is intentionally omitted. It is
    // an under-specified extension corner where rust-cel yields
    // `["", "a", "b", "c", ""]` and cel-go yields `["a", "b", "c"]`. The strings
    // extension spec does not pin empty-separator behavior, so there is no
    // spec-anchored oracle; including it as a differential seed would gate on an
    // implementation-defined difference. Documented in the harness report.
    seed(
        Strings,
        "\"Hello\".lowerAscii()",
        "strings.lowerAscii extension",
    ),
    seed(
        Strings,
        "\"Hello\".upperAscii()",
        "strings.upperAscii extension",
    ),
    seed(
        Strings,
        "\"héllo\".upperAscii()",
        "upperAscii leaves non-ascii untouched",
    ),
    seed(
        Strings,
        "\"%d-%s\".format([1, \"x\"])",
        "strings.format extension",
    ),
    seed(
        Strings,
        "\"%.2f\".format([3.14159])",
        "format float precision",
    ),
    seed(Strings, "\"%x\".format([255])", "format hex"),
    seed(
        Strings,
        "\"abc\".substring(1)",
        "strings.substring from index",
    ),
    seed(
        Strings,
        "\"abcdef\".substring(1, 4)",
        "strings.substring range",
    ),
    seed(Strings, "\"abc\".substring(0, 0)", "empty substring"),
    seed(Strings, "\"  trim  \".trim()", "strings.trim extension"),
    seed(
        Strings,
        "\"abcabc\".replace(\"a\", \"X\")",
        "strings.replace all",
    ),
    seed(
        Strings,
        "\"abcabc\".replace(\"a\", \"X\", 1)",
        "strings.replace limited",
    ),
    seed(
        Strings,
        "[\"a\", \"b\", \"c\"].join(\",\")",
        "strings.join extension",
    ),
    seed(
        Strings,
        "[\"a\", \"b\"].join()",
        "strings.join no separator",
    ),
    seed(Strings, "\"abc\".indexOf(\"b\")", "strings.indexOf present"),
    seed(
        Strings,
        "\"abc\".indexOf(\"z\")",
        "strings.indexOf absent -> -1",
    ),
    seed(
        Strings,
        "\"abcabc\".lastIndexOf(\"a\")",
        "strings.lastIndexOf",
    ),
    seed(Strings, "\"abc\".contains(\"b\")", "string contains"),
    seed(
        Strings,
        "\"abc\".contains(\"z\")",
        "string does-not-contain",
    ),
    seed(Strings, "\"abc\".startsWith(\"ab\")", "string startsWith"),
    seed(Strings, "\"abc\".endsWith(\"bc\")", "string endsWith"),
    seed(Strings, "\"abc\".matches(\"a.c\")", "regex matches"),
    seed(Strings, "\"abc\".matches(\"^a\")", "regex anchored match"),
    seed(Strings, "\"abc\".matches(\"z+\")", "regex non-match"),
    // NOTE: the global `matches(string, string)` form is intentionally omitted.
    // The CEL spec defines BOTH `string.matches(string) -> bool` (receiver) and
    // `matches(string, string) -> bool` (global); rust-cel implements only the
    // receiver form, so `matches("abc", "b")` fails with "unbound function:
    // matches" while cel-go (and the spec) return a value. This is a confirmed
    // rust-cel spec gap, documented as the headline finding in the harness
    // report. It is NOT added as a seed because it would (correctly) gate; the
    // fix belongs in the `cel` crate, out of scope for this tooling change.
    seed(Strings, "\"\\u00e9\" == \"é\"", "unicode escape equality"),
    seed(
        Strings,
        "\"tab\\tend\".size()",
        "escape sequence in literal",
    ),
    seed(
        Strings,
        "\"a\" in [\"a\", \"b\"]",
        "string membership in list",
    ),
    seed(
        Strings,
        "\"abc\"[1]",
        "string index is unsupported (error parity)",
    ),
    // ===================================================================
    // Bytes and base64 (encoders extension).
    // ===================================================================
    seed(Bytes, "b\"abc\".size()", "bytes size"),
    seed(Bytes, "b\"\".size()", "empty-bytes size"),
    seed(Bytes, "b\"abc\" + b\"def\"", "bytes concatenation"),
    seed(
        Bytes,
        "b\"\\x00\\x01\\xff\"",
        "bytes literal with hex escapes",
    ),
    seed(Bytes, "b\"abc\".size() == 3", "bytes size compared"),
    seed(
        Bytes,
        "base64.encode(b\"hello\")",
        "encoders.base64 encode bytes",
    ),
    seed(
        Bytes,
        "base64.decode(\"aGVsbG8=\")",
        "encoders.base64 decode to bytes",
    ),
    seed(
        Bytes,
        "base64.decode(base64.encode(b\"round trip\"))",
        "base64 round trip",
    ),
    seed(
        Bytes,
        "base64.encode(b\"\")",
        "base64 encode of empty bytes",
    ),
    // ===================================================================
    // Collections: list/map construction, indexing, membership.
    // ===================================================================
    seed(Collections, "[1, 2, 3]", "list literal"),
    seed(Collections, "[]", "empty list literal"),
    seed(
        Collections,
        "[1, 2, 2, 3].size()",
        "list size with duplicates",
    ),
    seed(Collections, "[1, 2, 3][0]", "list index"),
    seed(Collections, "[1, 2, 3][2]", "list last index"),
    seed(
        Collections,
        "[1, 2, 3][3]",
        "list index out of range -> error",
    ),
    seed(Collections, "[1, 2, 3][-1]", "list negative index -> error"),
    seed(Collections, "[1, 2, 3] + [4, 5]", "list concatenation"),
    seed(Collections, "[] + [1]", "empty list concatenation"),
    seed(Collections, "2 in [1, 2, 3]", "list membership present"),
    seed(Collections, "9 in [1, 2, 3]", "list membership absent"),
    seed(Collections, "[1, [2, 3], 4][1][0]", "nested list indexing"),
    seed(Collections, "{\"a\": 1, \"b\": 2}", "map literal"),
    seed(Collections, "{}", "empty map literal"),
    seed(Collections, "{\"a\": 1}.size()", "map size"),
    seed(
        Collections,
        "{\"a\": 1, \"b\": 2}[\"a\"]",
        "map index by key",
    ),
    seed(
        Collections,
        "{\"a\": 1}[\"missing\"]",
        "map missing key -> error",
    ),
    seed(
        Collections,
        "\"a\" in {\"a\": 1}",
        "map key membership present",
    ),
    seed(
        Collections,
        "\"z\" in {\"a\": 1}",
        "map key membership absent",
    ),
    seed(
        Collections,
        "{1: \"a\", 2: \"b\"}[2]",
        "int-keyed map index",
    ),
    seed(
        Collections,
        "has({\"a\": 1}.a)",
        "has() macro on present map field",
    ),
    seed(
        Collections,
        "has({\"a\": 1}.b)",
        "has() macro on absent map field",
    ),
    seed(
        Collections,
        "{\"a\": {\"b\": 1}}[\"a\"][\"b\"]",
        "nested map indexing",
    ),
    seed(
        Collections,
        "[1, 2, 3].size() + {\"a\": 1}.size()",
        "mixed-aggregate sizes",
    ),
    // ===================================================================
    // Comprehension macros (map/filter/all/exists/exists_one) combinations.
    // ===================================================================
    seed(Comprehensions, "[1, 2, 3].map(x, x * 2)", "map macro"),
    seed(
        Comprehensions,
        "[1, 2, 3].map(x, x > 1, x)",
        "map macro with filter",
    ),
    seed(Comprehensions, "[1, 2, 3].filter(x, x > 1)", "filter macro"),
    seed(
        Comprehensions,
        "[1, 2, 3].filter(x, false)",
        "filter macro empty result",
    ),
    seed(Comprehensions, "[1, 2, 3].all(x, x > 0)", "all macro true"),
    seed(Comprehensions, "[1, 2, 3].all(x, x > 1)", "all macro false"),
    seed(Comprehensions, "[].all(x, x > 0)", "all over empty is true"),
    seed(
        Comprehensions,
        "[1, 2, 3].exists(x, x == 2)",
        "exists macro true",
    ),
    seed(
        Comprehensions,
        "[1, 2, 3].exists(x, x == 9)",
        "exists macro false",
    ),
    seed(
        Comprehensions,
        "[].exists(x, true)",
        "exists over empty is false",
    ),
    seed(
        Comprehensions,
        "[1, 2, 3].exists_one(x, x == 2)",
        "exists_one true",
    ),
    seed(
        Comprehensions,
        "[1, 2, 2].exists_one(x, x == 2)",
        "exists_one false (two matches)",
    ),
    seed(
        Comprehensions,
        "[1, 2, 3, 4].filter(x, x % 2 == 0).map(x, x * x)",
        "chained filter then map",
    ),
    seed(
        Comprehensions,
        "[[1, 2], [3, 4]].map(row, row.map(x, x + 1))",
        "nested comprehension over list of lists",
    ),
    seed(
        Comprehensions,
        "[1, 2, 3].map(x, [x, x * x])",
        "map projecting to pairs",
    ),
    seed(
        Comprehensions,
        "{\"a\": 1, \"b\": 2}.all(k, k == \"a\" || k == \"b\")",
        "all macro over map keys",
    ),
    seed(
        Comprehensions,
        "{\"a\": 1, \"b\": 2}.exists(k, k == \"b\")",
        "exists macro over map keys",
    ),
    // Map iteration order is unspecified in CEL (cel-go randomizes, rust-cel
    // preserves insertion). Sort projected keys so the comparison stays
    // deterministic; the point is key projection, not order.
    seed(
        Comprehensions,
        "{\"a\": 1, \"b\": 2}.map(k, k).sort()",
        "map-key comprehension (sorted for determinism)",
    ),
    seed(
        Comprehensions,
        "[1, 2, 3].map(x, x).filter(x, x != 2).size()",
        "map then filter then size",
    ),
    // ===================================================================
    // Timestamp / duration: construction, arithmetic, accessors, time zones.
    // ===================================================================
    seed(
        TimeAndDuration,
        "timestamp(\"1970-01-01T00:00:01Z\")",
        "timestamp parse",
    ),
    seed(
        TimeAndDuration,
        "timestamp(\"2009-02-13T23:31:30Z\")",
        "timestamp parse non-epoch",
    ),
    seed(
        TimeAndDuration,
        "timestamp(\"2009-02-13T23:31:30.123Z\")",
        "timestamp with fractional seconds",
    ),
    seed(
        TimeAndDuration,
        "timestamp(\"not a timestamp\")",
        "bad timestamp string -> error",
    ),
    seed(
        TimeAndDuration,
        "timestamp(\"1970-01-01T00:00:01Z\") + duration(\"60s\")",
        "timestamp + duration",
    ),
    seed(
        TimeAndDuration,
        "timestamp(\"1970-01-01T00:01:00Z\") - duration(\"60s\")",
        "timestamp - duration",
    ),
    seed(
        TimeAndDuration,
        "timestamp(\"2009-02-14T00:00:00Z\") - timestamp(\"2009-02-13T00:00:00Z\")",
        "timestamp difference -> duration",
    ),
    seed(
        TimeAndDuration,
        "timestamp(\"2009-02-13T23:31:30Z\") < timestamp(\"2009-02-14T00:00:00Z\")",
        "timestamp ordering",
    ),
    seed(
        TimeAndDuration,
        "duration(\"1h30m\")",
        "duration compound units",
    ),
    seed(
        TimeAndDuration,
        "duration(\"90m\")",
        "duration minutes only",
    ),
    seed(
        TimeAndDuration,
        "duration(\"1.5s\")",
        "duration fractional seconds",
    ),
    seed(TimeAndDuration, "duration(\"-30s\")", "negative duration"),
    seed(
        TimeAndDuration,
        "duration(\"60s\") + duration(\"30s\")",
        "duration addition",
    ),
    seed(
        TimeAndDuration,
        "duration(\"60s\") < duration(\"120s\")",
        "duration ordering",
    ),
    seed(
        TimeAndDuration,
        "duration(\"3600s\").getHours()",
        "duration getHours",
    ),
    seed(
        TimeAndDuration,
        "duration(\"3661s\").getMinutes()",
        "duration getMinutes total",
    ),
    seed(
        TimeAndDuration,
        "duration(\"90s\").getSeconds()",
        "duration getSeconds total",
    ),
    seed(
        TimeAndDuration,
        "timestamp(\"2009-02-13T23:31:30Z\").getFullYear()",
        "timestamp getFullYear (UTC)",
    ),
    seed(
        TimeAndDuration,
        "timestamp(\"2009-02-13T23:31:30Z\").getMonth()",
        "timestamp getMonth (0-based UTC)",
    ),
    seed(
        TimeAndDuration,
        "timestamp(\"2009-02-13T23:31:30Z\").getDate()",
        "timestamp getDate (day of month)",
    ),
    seed(
        TimeAndDuration,
        "timestamp(\"2009-02-13T23:31:30Z\").getHours()",
        "timestamp getHours (UTC)",
    ),
    seed(
        TimeAndDuration,
        "timestamp(\"2009-02-13T23:31:30Z\").getHours(\"America/New_York\")",
        "timestamp getHours with named tz",
    ),
    seed(
        TimeAndDuration,
        "timestamp(\"2009-02-13T23:31:30Z\").getDayOfWeek()",
        "timestamp getDayOfWeek",
    ),
    seed(
        TimeAndDuration,
        "timestamp(\"2009-02-13T23:31:30Z\").getDayOfYear()",
        "timestamp getDayOfYear",
    ),
    seed(
        TimeAndDuration,
        "timestamp(\"2009-02-13T23:31:30Z\").getMinutes(\"+02:30\")",
        "timestamp getMinutes with fixed offset tz",
    ),
    seed(
        TimeAndDuration,
        "timestamp(\"0001-01-01T00:00:00Z\")",
        "minimum timestamp",
    ),
    seed(
        TimeAndDuration,
        "timestamp(\"10000-01-01T00:00:00Z\")",
        "out-of-range timestamp -> error",
    ),
    // ===================================================================
    // Optionals library.
    // ===================================================================
    seed(
        Optionals,
        "optional.of(1).hasValue()",
        "optional.of present",
    ),
    seed(
        Optionals,
        "optional.none().hasValue()",
        "optional.none absent",
    ),
    seed(
        Optionals,
        "optional.of(1).value()",
        "optional value() present",
    ),
    seed(
        Optionals,
        "optional.of(1).orValue(2)",
        "optional orValue present",
    ),
    seed(
        Optionals,
        "optional.none().orValue(2)",
        "optional orValue absent",
    ),
    seed(
        Optionals,
        "optional.ofNonZeroValue(0).hasValue()",
        "optional.ofNonZeroValue with zero -> absent",
    ),
    seed(
        Optionals,
        "optional.ofNonZeroValue(5).hasValue()",
        "optional.ofNonZeroValue with non-zero -> present",
    ),
    seed(
        Optionals,
        "{\"a\": 1}.?a.hasValue()",
        "optional map index present",
    ),
    seed(
        Optionals,
        "{\"a\": 1}.?b.hasValue()",
        "optional map index absent",
    ),
    seed(
        Optionals,
        "{\"a\": 1}.?b.orValue(99)",
        "optional map index absent -> orValue",
    ),
    seed(
        Optionals,
        "[1, 2, 3][?1].hasValue()",
        "optional list index present",
    ),
    seed(
        Optionals,
        "[1, 2, 3][?5].hasValue()",
        "optional list index out of range",
    ),
    seed(
        Optionals,
        "optional.of(1).optMap(x, x * 2).value()",
        "optional optMap on present",
    ),
    seed(
        Optionals,
        "optional.none().optMap(x, x * 2).hasValue()",
        "optional optMap on absent stays absent",
    ),
    // ===================================================================
    // math extension.
    // ===================================================================
    seed(MathExt, "math.greatest(1, 2, 3)", "math.greatest variadic"),
    seed(
        MathExt,
        "math.greatest([4, 2, 7])",
        "math.greatest over list",
    ),
    seed(MathExt, "math.least(1, 2, 3)", "math.least variadic"),
    seed(MathExt, "math.least([4, 2, 7])", "math.least over list"),
    seed(MathExt, "math.greatest(-1, -5)", "math.greatest negatives"),
    seed(MathExt, "math.least(3.5, 2.1)", "math.least doubles"),
    seed(MathExt, "math.abs(-5)", "math.abs int"),
    seed(MathExt, "math.abs(-5.5)", "math.abs double"),
    seed(
        MathExt,
        "math.abs(-9223372036854775808)",
        "math.abs of int min -> overflow error",
    ),
    seed(MathExt, "math.ceil(2.1)", "math.ceil"),
    seed(MathExt, "math.floor(2.9)", "math.floor"),
    seed(MathExt, "math.round(2.5)", "math.round half"),
    seed(MathExt, "math.trunc(2.9)", "math.trunc"),
    seed(MathExt, "math.sign(-3)", "math.sign negative"),
    seed(MathExt, "math.sign(0)", "math.sign zero"),
    seed(MathExt, "math.isNaN(0.0 / 0.0)", "math.isNaN true"),
    seed(MathExt, "math.isInf(1.0 / 0.0)", "math.isInf true"),
    seed(MathExt, "math.isFinite(1.5)", "math.isFinite true"),
    seed(MathExt, "math.bitAnd(12, 10)", "math.bitAnd"),
    seed(MathExt, "math.bitOr(12, 10)", "math.bitOr"),
    seed(MathExt, "math.bitXor(12, 10)", "math.bitXor"),
    seed(MathExt, "math.bitNot(0)", "math.bitNot"),
    seed(MathExt, "math.bitShiftLeft(1, 4)", "math.bitShiftLeft"),
    seed(MathExt, "math.bitShiftRight(256, 4)", "math.bitShiftRight"),
    // ===================================================================
    // lists extension.
    // ===================================================================
    seed(ListsExt, "lists.range(3)", "lists.range"),
    seed(ListsExt, "lists.range(0)", "lists.range zero -> empty"),
    seed(ListsExt, "[3, 1, 2].sort()", "lists.sort ints"),
    seed(
        ListsExt,
        "[\"b\", \"a\", \"c\"].sort()",
        "lists.sort strings",
    ),
    seed(ListsExt, "[].sort()", "lists.sort empty"),
    seed(ListsExt, "[3, 1, 2, 1].distinct()", "lists.distinct"),
    seed(ListsExt, "[1, 2, 3].reverse()", "lists.reverse"),
    seed(
        ListsExt,
        "[[1, 2], [3, 4]].flatten()",
        "lists.flatten one level",
    ),
    seed(
        ListsExt,
        "[1, 2, 3].sortBy(x, -x)",
        "lists.sortBy descending key",
    ),
    seed(
        ListsExt,
        "[3, 1, 2].sort().reverse()",
        "lists.sort then reverse",
    ),
    // ===================================================================
    // sets extension.
    // ===================================================================
    seed(
        SetsExt,
        "sets.contains([1, 2, 3], [2])",
        "sets.contains subset true",
    ),
    seed(
        SetsExt,
        "sets.contains([1, 2, 3], [4])",
        "sets.contains subset false",
    ),
    seed(
        SetsExt,
        "sets.contains([1, 2, 3], [])",
        "sets.contains empty subset true",
    ),
    seed(
        SetsExt,
        "sets.equivalent([1, 2], [2, 1])",
        "sets.equivalent unordered true",
    ),
    seed(
        SetsExt,
        "sets.equivalent([1, 2], [1, 2, 3])",
        "sets.equivalent false",
    ),
    seed(
        SetsExt,
        "sets.intersects([1, 2], [2, 3])",
        "sets.intersects true",
    ),
    seed(
        SetsExt,
        "sets.intersects([1, 2], [3, 4])",
        "sets.intersects false",
    ),
    seed(
        SetsExt,
        "sets.equivalent([1, 1, 2], [1, 2])",
        "sets.equivalent ignores multiplicity",
    ),
    // ===================================================================
    // type() introspection and dyn().
    // ===================================================================
    seed(TypesAndDyn, "type(1)", "type() of int"),
    seed(TypesAndDyn, "type(1u)", "type() of uint"),
    seed(TypesAndDyn, "type(1.0)", "type() of double"),
    seed(TypesAndDyn, "type(true)", "type() of bool"),
    seed(TypesAndDyn, "type(\"s\")", "type() of string"),
    seed(TypesAndDyn, "type(b\"b\")", "type() of bytes"),
    seed(TypesAndDyn, "type(null)", "type() of null"),
    seed(TypesAndDyn, "type([])", "type() of list"),
    seed(TypesAndDyn, "type({})", "type() of map"),
    seed(
        TypesAndDyn,
        "type(timestamp(\"1970-01-01T00:00:00Z\"))",
        "type() of timestamp",
    ),
    seed(TypesAndDyn, "type(duration(\"1s\"))", "type() of duration"),
    seed(TypesAndDyn, "type(type(1))", "type() of a type is 'type'"),
    seed(TypesAndDyn, "type(1) == int", "type identity equality"),
    seed(TypesAndDyn, "dyn(1) + dyn(2)", "dyn-wrapped arithmetic"),
    seed(
        TypesAndDyn,
        "dyn([1, 2, 3]).size()",
        "dyn-wrapped list size",
    ),
    seed(
        TypesAndDyn,
        "dyn(\"a\") + dyn(\"b\")",
        "dyn-wrapped string concat",
    ),
    seed(
        TypesAndDyn,
        "dyn(1) + dyn(\"a\")",
        "dyn cross-type addition -> eval error",
    ),
    // ===================================================================
    // Ternary and logical short-circuit semantics.
    // ===================================================================
    seed(LogicAndTernary, "true ? 1 : 2", "ternary true branch"),
    seed(LogicAndTernary, "false ? 1 : 2", "ternary false branch"),
    seed(LogicAndTernary, "true && false", "logical and"),
    seed(LogicAndTernary, "true || false", "logical or"),
    seed(LogicAndTernary, "!true", "logical not"),
    seed(LogicAndTernary, "!!false", "double negation"),
    seed(
        LogicAndTernary,
        "true || (1 / 0 == 0)",
        "or short-circuits past a would-be error",
    ),
    seed(
        LogicAndTernary,
        "false && (1 / 0 == 0)",
        "and short-circuits past a would-be error",
    ),
    seed(
        LogicAndTernary,
        "false || (1 / 0 == 0)",
        "or does not short-circuit -> error surfaces",
    ),
    seed(
        LogicAndTernary,
        "true && (1 / 0 == 0)",
        "and does not short-circuit -> error surfaces",
    ),
    seed(
        LogicAndTernary,
        "(1 / 0 == 0) || true",
        "commutative or recovers from left error (CEL error absorption)",
    ),
    seed(
        LogicAndTernary,
        "(1 / 0 == 0) && false",
        "commutative and recovers from left error (CEL error absorption)",
    ),
    seed(
        LogicAndTernary,
        "true ? 1 : (1 / 0)",
        "ternary does not evaluate the untaken error branch",
    ),
    seed(
        LogicAndTernary,
        "false ? (1 / 0) : 2",
        "ternary does not evaluate the untaken error branch (other side)",
    ),
    seed(
        LogicAndTernary,
        "1 == 1 ? \"yes\" : \"no\"",
        "ternary on comparison",
    ),
    seed(
        LogicAndTernary,
        "true && true && false",
        "left-associative chained and",
    ),
    seed(
        LogicAndTernary,
        "(2 > 1) ? (3 > 2 ? \"a\" : \"b\") : \"c\"",
        "nested ternary",
    ),
];
