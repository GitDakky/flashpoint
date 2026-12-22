![Flashpoint: one wave in, a receipt for every mission](docs/assets/ignite.svg)

# Flashpoint | Parallel sandbox execution for AI agents

Flashpoint is an open-source Rust engine that runs independent jobs across a fleet, isolates each task and records its result. Use it from a terminal, Python, Rust or an MCP client. Bring your own agent framework, or skip the model entirely.

**[Download v0.2.0](https://github.com/Magda-la/flashpoint/releases/tag/v0.2.0)** · **[Production guide](docs/production.md)** · **[Install with AI](#install-with-ai)** · [Run locally](#run-locally) · [Benchmarks](#benchmarks) · [SDKs and MCP](engine/sdk/README.md) · [MIT](LICENSE)

**[2,000 Docker containers resident](engine/lab/LIVE.md)** · **5.21 ms median warm dispatch** · **10,000 WASM jobs in 5.99 s median**

These are [preview baseline results](engine/lab/LIVE.md). The [new opt-in pipeline](engine/lab/IGNITION.md) reduced readiness time for 64 containers, but took **777.98 s** for 2,000. It remains off by default.

Those are separate measurements on a 12-vCPU VM. Filling the two pools took 541.61 seconds. The WASM test squaring integers did not launch containers or call a model.

A project of [Magdala Labs](https://github.com/Magda-la).

## Install with AI

Copy this **one instruction** into an assistant with terminal access. It asks where to install before making changes.

```text
Install Flashpoint Core v0.2.0 from https://github.com/Magda-la/flashpoint using docs/install-core.md. First ask me where to provision it, what workloads and isolation I need, how to access the target securely and what budget and limits apply. Wait for my directions. Inspect that environment read-only, propose a reversible plan and get approval before making changes or incurring costs. Then provision only the approved resources, verify and install dependencies, build the pinned Rust core, test the selected runtimes and prove a result survives lookup. Keep secrets out of chat, never weaken isolation, and stop if the target is unsupported. Report evidence, costs, gaps and rollback steps, then ask me for my first mission.
```

[Environment guide](docs/install-core.md) covers local development, Windows via Linux, private servers, Proxmox, cloud, clusters and disconnected networks. These are deployment routes, not a claim that every platform has been tested.

## Run locally

Start with one WebAssembly job. No Docker, cloud account or API key. On Linux or macOS install Git, stable Rust, a C toolchain and Protocol Buffers compiler first.

```sh
git clone --branch v0.2.0 --depth 1 https://github.com/Magda-la/flashpoint.git
cd flashpoint/engine
cargo build --release --locked
umask 077
state=$(mktemp -d)
export FP_WASM=examples/square.wat
printf '%s' '[{"id":"square-12","wasm":12}]' | target/release/flashpoint run "$state/jobs.db"
target/release/flashpoint get "$state/jobs.db" square-12
```

Look for **144**. The second command reads the persisted result after the first process exits. Reusing the ID in that ledger should fail.

## How it works

![A coordinator checks policy and capacity, routes jobs to four runtime families and records results in each runner ledger](docs/assets/route.svg)

- **Choose the boundary.** Run a reviewed WASM function, a disposable Docker container, a native containerd task, a trusted Bubblewrap process or an experimental Firecracker microVM. [Runtime guide](engine/README.md)
- **Balance the work.** [Adaptive scheduling and work stealing](engine/FLEET.md) let quicker runners take pending batches. A submitted mission is never automatically replayed elsewhere.
- **Prepare for bursts.** [Distributed warm pools](engine/WARM_FLEET.md) move container creation before dispatch. A checked-out container is used once.
- **Follow a mission.** [Mission control](engine/dashboard/README.md) shows runner allocations, outcome by batch, throughput and optional cost estimates. Inspect individual receipts in the ledger.

## Benchmarks

![10,000 WebAssembly jobs: median time fell from 66.17 to 47.90 seconds with adaptive scheduling and work stealing](docs/assets/throughput.svg)

**27.6% less waiting** in this two-host Proxmox test. Across three adaptive waves, runners reassigned 3,750 pending jobs. Both modes used the same offline relay, not direct network TLS. [Measurements, limitations and reproduction](engine/lab/LIVE.md).

![Prior Proxmox test: 100 Docker containers in 15.28 seconds, 500 in 101.64 seconds, 1000 in 236.77 seconds](docs/assets/residency.svg)

[Earlier single-VM residency test](engine/lab/RESULTS.md): **1,000 running containers** verified twice by ID. Pool creation took 236.77 seconds. Median dispatch to a prepared container was 5.44 ms. These are different measurements. Neither measures model inference.

### Inside Mission control

![Flashpoint dashboard showing all 10,000 WASM missions completed across two runners](docs/assets/mission-control.png)

Real trace from the small 2-vCPU Proxmox guest. The last of three streamed waves is shown, not the fastest. The dashboard clock starts at planning; external measurements include the client round trip. [Run the monitor](engine/dashboard/README.md).

## Where it earns its keep

| Workload | What to send | What to check |
|---|---|---|
| Agent evaluation | One test case per mission | Compare scored outputs by ID across model versions |
| Document pipelines | One sanitised record per WASM invocation | Validate schema and reconcile missing IDs |
| CI and code tools | One test shard per isolated workspace | Keep outputs, discard the workspace |
| Simulations | One parameter set per mission | Rank reproducible results without model calls |

## Build with us

Core 0.2.0 targets **reviewed workloads on dedicated runners**. [Release notes](CHANGELOG.md). Do not assume hostile multi-tenant isolation. Use [mutual TLS](engine/TLS.md) on private networks. [Contribute a benchmark](CONTRIBUTING.md), [report a bug](https://github.com/Magda-la/flashpoint/issues) or review [security boundaries](SECURITY.md).

Looking for the original Python spawner? [Legacy documentation](LEGACY.md). Its API and installer are separate from Core.