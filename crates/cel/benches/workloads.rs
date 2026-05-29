use cel::{Activation, UnknownSet, Value};

/// A stable benchmark input derived from promoted CEL spec behavior.
pub struct BenchmarkWorkload {
    /// Unique human-readable benchmark name.
    pub name: &'static str,
    /// CEL source text exercised by parse, compile, and eval benchmarks.
    pub source: &'static str,
    /// Activation constructor used by eval benchmarks.
    pub activation: fn() -> Activation,
    /// Expected eval result used by smoke tests to keep benchmarks meaningful.
    pub expected: BenchmarkOutcome,
}

/// Expected eval result for a benchmark workload smoke test.
#[derive(Debug, PartialEq)]
pub enum BenchmarkOutcome {
    /// Successful CEL value.
    Value(Value),
    /// Unknown result; the exact expression ids can change as parsing evolves.
    Unknown,
    /// Eval error containing the supplied stable message fragment.
    ErrorContains(&'static str),
}

/// Baseline workloads selected from promoted conformance groups and reference
/// benchmark categories: arithmetic, aggregates, strings/regex, macros,
/// unknowns, optional values, network values, and protobuf-shaped objects.
pub const BENCHMARK_WORKLOADS: &[BenchmarkWorkload] = &[
    BenchmarkWorkload {
        name: "arithmetic/add_chain",
        source: "1 + 2 + 3 + 4 + 5 + 6 + 7 + 8",
        activation: empty_activation,
        expected: BenchmarkOutcome::Value(Value::Int(36)),
    },
    BenchmarkWorkload {
        name: "aggregates/map_select_and_membership",
        source: "1 in [1, 2, 3] && {'a': 1, 'b': 2}.b == 2",
        activation: empty_activation,
        expected: BenchmarkOutcome::Value(Value::Bool(true)),
    },
    BenchmarkWorkload {
        name: "strings/regex_match",
        source: r#"'hello@example.com'.matches('^[^@]+@example\\.com$')"#,
        activation: empty_activation,
        expected: BenchmarkOutcome::Value(Value::Bool(true)),
    },
    BenchmarkWorkload {
        name: "macros/all_and_exists",
        source: "[1, 2, 3, 4].all(x, x > 0) && [1, 2, 3].exists(x, x == 2)",
        activation: empty_activation,
        expected: BenchmarkOutcome::Value(Value::Bool(true)),
    },
    BenchmarkWorkload {
        name: "macros/transform_map",
        source: "{'a': 1, 'b': 2}.transformMap(k, v, v + 1)['b']",
        activation: empty_activation,
        expected: BenchmarkOutcome::Value(Value::Int(3)),
    },
    BenchmarkWorkload {
        name: "unknowns/logical_unknown",
        source: "missing && true",
        activation: unknown_activation,
        expected: BenchmarkOutcome::Unknown,
    },
    BenchmarkWorkload {
        name: "optionals/value_select",
        source: "optional.of({'a': 1}).value().a",
        activation: empty_activation,
        expected: BenchmarkOutcome::Value(Value::Int(1)),
    },
    BenchmarkWorkload {
        name: "network/cidr_contains_ip",
        source: "cidr('192.168.0.0/24').containsIP(ip('192.168.0.1'))",
        activation: empty_activation,
        expected: BenchmarkOutcome::Value(Value::Bool(true)),
    },
    BenchmarkWorkload {
        name: "protobuf/message_select",
        source: "cel.expr.conformance.proto3.TestAllTypes{single_int64: 42}.single_int64",
        activation: empty_activation,
        expected: BenchmarkOutcome::Value(Value::Int(42)),
    },
    BenchmarkWorkload {
        name: "errors/divide_by_zero",
        source: "1 / 0",
        activation: empty_activation,
        expected: BenchmarkOutcome::ErrorContains("division by zero"),
    },
];

fn empty_activation() -> Activation {
    Activation::new()
}

fn unknown_activation() -> Activation {
    let mut activation = Activation::new();
    activation.insert_unknown("missing", UnknownSet::new(vec![1]));
    activation
}
