# Source Summary: cel-go Reference Implementation

Sources:

- `/Users/mnorth/Development/cel-go/README.md`
- `/Users/mnorth/Development/cel-go/cel/program.go`
- `/Users/mnorth/Development/cel-go/interpreter/interpreter.go`
- `/Users/mnorth/Development/cel-go/parser/*`
- `/Users/mnorth/Development/cel-go/checker/*`
- `/Users/mnorth/Development/cel-go/common/types/*`
- `/Users/mnorth/Development/cel-go/test/bench/*`

`cel-go` is the best reference for the end-user API lifecycle. It emphasizes environment construction, parse/check/compile, cached stateless thread-safe programs, optional but strongly encouraged type checking, macro expansion at parse time, evaluation with activations or maps, partial state, error/unknown handling, eval details, cost tracking, cancellation, and program options.

For Rust planning, the important pattern is separation of parse/check from evaluation and construction of reusable executable programs. `cel-go` also shows that checking is not merely validation: it produces metadata that improves function invocation and object field selection at evaluation time. That matters for a high-performance Rust design because checker output should feed runtime planning and dispatch.

Limitations: Go interfaces, reflection, adapters, and concurrency idioms do not transfer directly to Rust. The roadmap should take semantics and lifecycle from Go while expressing ownership, lifetimes, trait objects, and concurrency in Rust terms.
