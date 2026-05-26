# Source Summary: cel-java Reference Implementation

Sources:

- `/Users/mnorth/Development/cel-java/runtime/src/main/java/dev/cel/runtime/CelRuntime.java`
- `/Users/mnorth/Development/cel-java/compiler/src/main/java/dev/cel/compiler/*`
- `/Users/mnorth/Development/cel-java/parser/src/main/java/dev/cel/parser/*`
- `/Users/mnorth/Development/cel-java/common/src/main/java/dev/cel/common/*`
- `/Users/mnorth/Development/cel-java/conformance/src/test/java/dev/cel/conformance/*`

`cel-java` is a useful cross-check for capability envelope and runtime API completeness. Its runtime exposes a thread-safe builder/runtime boundary and immutable programs. Program evaluation supports maps, protobuf messages, custom variable resolvers, late-bound function resolvers, tracing listeners, partial variables, unknown context, and incremental evaluation.

For Rust planning, this source reinforces that a full CEL runtime is broader than direct expression evaluation. It needs runtime-independent ASTs, compiler/runtime split, custom data providers, message-backed evaluation, tracing hooks, unknown tracking, incremental evaluation, and conformance test integration.

Limitations: Java exceptions, object models, annotations, builders, and protobuf integration do not map directly to Rust. This source should validate missing capabilities and API expectations, not dictate Rust implementation mechanics.
