# CEL Benchmark Baselines

This directory stores accepted local Criterion baseline summaries for the
conformance-derived benchmark suite. The numbers are not cross-machine
performance promises; they are change-control evidence for future parser,
checker, and evaluator rewrites.

Each accepted baseline must be generated from `cargo bench -p cel --bench
conformance_baselines` and summarized as a TSV file with:

- the exact command and Rust compiler version,
- one row per benchmark group and workload,
- mean elapsed nanoseconds and the 95% confidence interval.

Regression policy:

- Treat an increase above 20% in a workload mean as requiring review unless the
  change intentionally trades speed for broader conformance or cleaner
  architecture.
- Treat changes below 20% as informational until the evaluator is planned
  rather than recursively interpreted.
- Always keep `cargo bench -p cel --bench conformance_baselines --no-run` in
  the normal verification set so benchmark sources keep compiling.
- Use `cargo run -p xtask -- performance-summary [target/criterion]` to turn
  Criterion `new/estimates.json` files into the TSV schema used by the
  threshold checker.
- Use `cargo run -p xtask -- performance-threshold-check [candidate.tsv]` to
  compare that generated candidate summary against the latest archived
  baseline. With no candidate path, the command compares the latest archive to
  itself so CI can keep the parser and threshold policy exercised.
