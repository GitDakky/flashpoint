# Flashpoint engine glossary

- Mission: a caller-owned ID plus exactly one input. IDs are unique within a runner ledger. A mission is not a chat session.
- Attempt: a fresh execution identity, never a reusable container or shared WASM store. For Docker this is the fp.attempt label.
- Wave: one atomically admitted set of missions on a runner. Execution itself is not atomic. A fleet request fans out to independent waves.
- Runner: a process owning a bounded pool of execution slots and one ledger. Use one instance per allocation, not one per caller.
- Sandbox: the module that owns isolation and returns an output or error. There is no execution on the host as a fallback.
- Result: transport-level evidence of completion. Business validation is the caller's job. Null means not reconciled, never success.

## Decision: keep frameworks outside the engine

A framework calls the runner or supplies an operator-reviewed image. The execution interface has no dependency on its model, tools, memory or account. Keep resource policy in sandbox adapters and identity constraints in the ledger. Never take runtime flags, image references, mounts or credentials from a mission. These invariants take precedence over v1 wire compatibility.
