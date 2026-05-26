# Source Summary: cel-cpp Reference Implementation

Sources:

- `/Users/mnorth/Development/cel-cpp/eval/public/cel_expr_builder_factory.cc`
- `/Users/mnorth/Development/cel-cpp/eval/eval/evaluator_core.h`
- `/Users/mnorth/Development/cel-cpp/eval/compiler/*`
- `/Users/mnorth/Development/cel-cpp/eval/eval/*`
- `/Users/mnorth/Development/cel-cpp/runtime/*`
- `/Users/mnorth/Development/cel-cpp/eval/tests/*benchmark*`

`cel-cpp` is the strongest reference for high-performance runtime architecture. Its builder wires descriptor pools, message factories, runtime environment validation, AST transforms, qualified reference rewriting, constant folding, regex precompilation, select optimization, and comprehension safety checks. Its evaluator uses explicit expression steps, execution paths, reusable evaluator state, value stack, iterator stack, comprehension slots, type providers, arenas, unknown/missing attribute handling, and iteration limits.

For Rust planning, the key lesson is that high performance likely needs a compiled/planned representation distinct from the parsed AST. Reusable evaluation state, precompiled regex, constant folding, checker-fed reference resolution, and bounded comprehension execution are all relevant. Rust can express this with owned plans, arena/bump allocation where justified, small value representations, trait-based providers, and explicit cost/iteration guards.

Limitations: C++ memory management, protobuf arena APIs, and Bazel/benchmark tooling must be adapted rather than copied.
