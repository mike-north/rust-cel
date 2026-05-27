#[path = "../benches/workloads.rs"]
mod workloads;

use std::collections::BTreeSet;

use cel::{Env, EvalResult};
use workloads::{BenchmarkOutcome, BENCHMARK_WORKLOADS};

#[test]
fn benchmark_workloads_compile_and_match_expected_outcomes() {
    let env = Env::default();
    let mut names = BTreeSet::new();

    for workload in BENCHMARK_WORKLOADS {
        assert!(
            names.insert(workload.name),
            "benchmark workload names must be unique: {}",
            workload.name
        );
        let program = env
            .compile(workload.source)
            .unwrap_or_else(|error| panic!("{} should compile: {error:?}", workload.name));
        let activation = (workload.activation)();
        let outcome = program.eval_result(&activation);
        assert_benchmark_outcome(workload.name, outcome, &workload.expected);
    }

    assert!(
        names.len() >= 8,
        "benchmark suite should cover parse/check/eval-relevant workload categories"
    );
}

fn assert_benchmark_outcome(name: &str, outcome: EvalResult, expected: &BenchmarkOutcome) {
    match (outcome, expected) {
        (EvalResult::Value(actual), BenchmarkOutcome::Value(expected)) => {
            assert_eq!(actual, *expected, "{name}")
        }
        (EvalResult::Unknown(unknown), BenchmarkOutcome::Unknown) => {
            assert!(!unknown.expr_ids().is_empty(), "{name}")
        }
        (EvalResult::Error(error), BenchmarkOutcome::ErrorContains(expected)) => {
            let message = error
                .errors()
                .iter()
                .map(|error| error.message())
                .collect::<Vec<_>>()
                .join("\n");
            assert!(
                message.contains(expected),
                "{name} error {message:?} should contain {expected:?}"
            );
        }
        (actual, expected) => {
            panic!("{name} produced {actual:?}, expected {expected:?}");
        }
    }
}
