//! Hand-seeded edge-case expressions for the differential harness.
//!
//! These complement the vendored conformance corpus with expressions chosen to
//! stress arithmetic boundaries, string operations, timestamp/timezone
//! handling, and the optionals library — areas where two independent CEL
//! engines are most likely to disagree subtly. Every seed must evaluate in
//! cel-go's default environment as configured by the shim *and* in rust-cel's
//! `Env::default()` (no bindings, no type-env).

/// A single hand-seeded expression with a short rationale for traceability.
#[derive(Debug, Clone, Copy)]
pub struct Seed {
    /// The CEL expression text.
    pub expr: &'static str,
    /// Why this edge case is interesting.
    pub note: &'static str,
}

/// Returns the hand-seeded edge-case expression list.
pub fn seed_expressions() -> &'static [Seed] {
    SEEDS
}

const SEEDS: &[Seed] = &[
    // --- arithmetic ---
    Seed {
        expr: "1 + 1",
        note: "int addition",
    },
    Seed {
        expr: "9223372036854775807",
        note: "int64 max literal",
    },
    Seed {
        expr: "-9223372036854775808",
        note: "int64 min literal",
    },
    Seed {
        expr: "9223372036854775807 + 1",
        note: "int overflow -> error",
    },
    Seed {
        expr: "1 / 0",
        note: "int division by zero -> error",
    },
    Seed {
        expr: "1 % 0",
        note: "int modulo by zero -> error",
    },
    Seed {
        expr: "-9223372036854775808 / -1",
        note: "int min negation overflow",
    },
    Seed {
        expr: "7 % 3",
        note: "int modulo",
    },
    Seed {
        expr: "-7 % 3",
        note: "int modulo with negative dividend",
    },
    Seed {
        expr: "18446744073709551615u",
        note: "uint64 max literal",
    },
    Seed {
        expr: "18446744073709551615u + 1u",
        note: "uint overflow -> error",
    },
    Seed {
        expr: "0u - 1u",
        note: "uint underflow -> error",
    },
    Seed {
        expr: "1.0 / 0.0",
        note: "double division by zero -> +Inf",
    },
    Seed {
        expr: "-1.0 / 0.0",
        note: "double division by zero -> -Inf",
    },
    Seed {
        expr: "0.0 / 0.0",
        note: "double 0/0 -> NaN",
    },
    Seed {
        expr: "0.1 + 0.2",
        note: "double rounding",
    },
    Seed {
        expr: "double(1) == 1.0",
        note: "cross-type numeric equality",
    },
    Seed {
        expr: "1 < 2u",
        note: "cross-type int/uint comparison",
    },
    Seed {
        expr: "2.5 > 2",
        note: "cross-type double/int comparison",
    },
    Seed {
        expr: "int(\"123\")",
        note: "string-to-int conversion",
    },
    Seed {
        expr: "int(\"not a number\")",
        note: "bad string-to-int -> error",
    },
    // --- strings ---
    Seed {
        expr: "\"a\" + \"b\"",
        note: "string concatenation",
    },
    Seed {
        expr: "\"héllo\".size()",
        note: "unicode size (code points)",
    },
    Seed {
        expr: "\"a,b,c\".split(\",\")",
        note: "strings.split extension",
    },
    Seed {
        expr: "\"Hello\".lowerAscii()",
        note: "strings.lowerAscii extension",
    },
    Seed {
        expr: "\"%d-%s\".format([1, \"x\"])",
        note: "strings.format extension",
    },
    Seed {
        expr: "\"abc\".substring(1)",
        note: "strings.substring extension",
    },
    Seed {
        expr: "\"  trim  \".trim()",
        note: "strings.trim extension",
    },
    Seed {
        expr: "\"abcabc\".replace(\"a\", \"X\")",
        note: "strings.replace extension",
    },
    Seed {
        expr: "\"abc\".contains(\"b\")",
        note: "string contains",
    },
    Seed {
        expr: "\"abc\".startsWith(\"ab\")",
        note: "string startsWith",
    },
    Seed {
        expr: "\"abc\".matches(\"a.c\")",
        note: "regex matches",
    },
    Seed {
        expr: "string(b\"\\xff\\xfe\")",
        note: "invalid utf-8 bytes-to-string -> error",
    },
    Seed {
        expr: "\"\\u00e9\" == \"é\"",
        note: "unicode escape equality",
    },
    // --- timestamp / duration / timezone ---
    Seed {
        expr: "timestamp(\"1970-01-01T00:00:01Z\")",
        note: "timestamp parse",
    },
    Seed {
        expr: "timestamp(\"2009-02-13T23:31:30Z\")",
        note: "timestamp parse non-epoch",
    },
    Seed {
        expr: "timestamp(\"1970-01-01T00:00:01Z\") + duration(\"60s\")",
        note: "timestamp + duration",
    },
    Seed {
        expr: "timestamp(\"2009-02-14T00:00:00Z\") - timestamp(\"2009-02-13T00:00:00Z\")",
        note: "timestamp difference -> duration",
    },
    Seed {
        expr: "duration(\"1h30m\")",
        note: "duration with compound units",
    },
    Seed {
        expr: "duration(\"3600s\").getHours()",
        note: "duration accessor",
    },
    Seed {
        expr: "timestamp(\"2009-02-13T23:31:30Z\").getFullYear()",
        note: "timestamp year (UTC)",
    },
    Seed {
        expr: "timestamp(\"2009-02-13T23:31:30Z\").getHours(\"America/New_York\")",
        note: "timestamp hour with named tz",
    },
    Seed {
        expr: "timestamp(\"2009-02-13T23:31:30Z\").getDayOfWeek()",
        note: "timestamp day-of-week",
    },
    Seed {
        expr: "timestamp(\"0001-01-01T00:00:00Z\")",
        note: "minimum timestamp",
    },
    Seed {
        expr: "timestamp(\"10000-01-01T00:00:00Z\")",
        note: "out-of-range timestamp -> error",
    },
    // --- optionals ---
    Seed {
        expr: "optional.of(1).hasValue()",
        note: "optional.of present",
    },
    Seed {
        expr: "optional.none().hasValue()",
        note: "optional.none absent",
    },
    Seed {
        expr: "optional.of(1).orValue(2)",
        note: "optional orValue present",
    },
    Seed {
        expr: "optional.none().orValue(2)",
        note: "optional orValue absent",
    },
    Seed {
        expr: "{\"a\": 1}.?a.hasValue()",
        note: "optional map index present",
    },
    Seed {
        expr: "{\"a\": 1}.?b.hasValue()",
        note: "optional map index absent",
    },
    Seed {
        expr: "[1, 2, 3][?1].hasValue()",
        note: "optional list index present",
    },
    Seed {
        expr: "[1, 2, 3][?5].hasValue()",
        note: "optional list index out of range",
    },
    // --- aggregates, macros, sets/lists/math extensions ---
    Seed {
        expr: "[1, 2, 3].map(x, x * 2)",
        note: "map macro",
    },
    Seed {
        expr: "[1, 2, 3].filter(x, x > 1)",
        note: "filter macro",
    },
    Seed {
        expr: "[1, 2, 3].all(x, x > 0)",
        note: "all macro",
    },
    Seed {
        expr: "[1, 2, 3].exists(x, x == 2)",
        note: "exists macro",
    },
    Seed {
        expr: "[1, 2, 2, 3].size()",
        note: "list size",
    },
    Seed {
        expr: "sets.contains([1, 2, 3], [2])",
        note: "sets extension contains",
    },
    Seed {
        expr: "lists.range(3)",
        note: "lists extension range",
    },
    Seed {
        expr: "math.greatest(1, 2, 3)",
        note: "math extension greatest",
    },
    Seed {
        expr: "math.least([4, 2, 7])",
        note: "math extension least over list",
    },
    Seed {
        expr: "[3, 1, 2].sort()",
        note: "lists extension sort",
    },
    // Map iteration order is unspecified in CEL (cel-go randomizes it,
    // rust-cel preserves insertion), so sort the projected keys to keep the
    // comparison deterministic — the point is the key projection, not order.
    Seed {
        expr: "{\"a\": 1, \"b\": 2}.map(k, k).sort()",
        note: "map-key comprehension (sorted)",
    },
    Seed {
        expr: "dyn(1) + dyn(2)",
        note: "dyn-wrapped arithmetic",
    },
    Seed {
        expr: "type(1)",
        note: "type() of int",
    },
    Seed {
        expr: "type([])",
        note: "type() of list",
    },
    Seed {
        expr: "type(timestamp(\"1970-01-01T00:00:00Z\"))",
        note: "type() of timestamp",
    },
];
