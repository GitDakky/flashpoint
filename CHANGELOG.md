# Flashpoint Core 0.2.0

[Operator guide](docs/production.md) · [API and runtime guides](engine/README.md) · [Measurements](engine/lab/IGNITION.md)

- Portable Linux x86_64 and aarch64 binaries, SHA-256 manifests, dependency inventory, licence notices, CLI help and a disposable receipt test. No model credentials needed.
- Gate Docker readiness on an initial subset and refill in the background. Split create/start and adaptive concurrency remain **off** by default. The combined opt-in profile was slower at 2,000 containers. Keep the default path unless measured locally.
- Preview distributed capacity plans with `ignite`. Provision only with explicit `--apply`. Prepared WASM stores are single-use. Firecracker prefetch and native containerd views require explicit configuration.
- Benchmark results now publish atomically after guest success. A partial result is not a successful run.

**Upgrade:** preserve runner IDs and private ledgers, drain and back up before switching versions. No automatic replay or migration from the legacy Python service. Keep specialist runtimes isolated and test each separately. The supported package profile uses reviewed WASM modules on dedicated hosts, not arbitrary tenant code.
