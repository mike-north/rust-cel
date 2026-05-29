use cel::Env;
use criterion::{black_box, criterion_group, criterion_main, BenchmarkId, Criterion};

mod workloads;

use workloads::BENCHMARK_WORKLOADS;

fn parse_baselines(c: &mut Criterion) {
    let env = Env::default();
    let mut group = c.benchmark_group("cel_parse");

    for workload in BENCHMARK_WORKLOADS {
        group.bench_with_input(
            BenchmarkId::from_parameter(workload.name),
            workload.source,
            |b, source| {
                b.iter(|| {
                    env.parse(black_box(source.to_owned()))
                        .expect("benchmark source should parse")
                });
            },
        );
    }

    group.finish();
}

fn compile_baselines(c: &mut Criterion) {
    let env = Env::default();
    let mut group = c.benchmark_group("cel_compile");

    for workload in BENCHMARK_WORKLOADS {
        group.bench_with_input(
            BenchmarkId::from_parameter(workload.name),
            workload.source,
            |b, source| {
                b.iter(|| {
                    env.compile(black_box(source.to_owned()))
                        .expect("benchmark source should compile")
                });
            },
        );
    }

    group.finish();
}

fn eval_baselines(c: &mut Criterion) {
    let env = Env::default();
    let mut group = c.benchmark_group("cel_eval");

    for workload in BENCHMARK_WORKLOADS {
        let _expected_outcome = &workload.expected;
        let program = env
            .compile(workload.source)
            .expect("benchmark source should compile");
        let activation = (workload.activation)();
        group.bench_function(BenchmarkId::from_parameter(workload.name), |b| {
            b.iter(|| program.eval_result(black_box(&activation)));
        });
    }

    group.finish();
}

criterion_group!(benches, parse_baselines, compile_baselines, eval_baselines);
criterion_main!(benches);
