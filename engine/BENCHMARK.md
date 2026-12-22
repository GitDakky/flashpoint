# Local baseline, Rust preview

macOS, Docker Desktop Linux aarch64, 8 Docker CPUs, 8,319,770,624 bytes configured RAM. Release build. Eight slots per process. Single observations, not sustained guarantees. No provider or network inference. See tests/accept.py and README.md for reproduction.

| Work | Wall seconds | p95 Docker create to start acknowledgement |
|---|---:|---:|
| 100 Alpine containers | 6.7381 | 576.878 ms |
| 1,000 Alpine containers | 87.5514 | 742.344 ms |
| 10,000 WASM integer squares via two already listening local runners (paired with 1,000 run) | 0.1481 | not applicable |

Docker took separate cached-image containers through `/bin/echo`, wait, logs, removal and SQLite results. The test checked unique container IDs, stdout attribution and no matching containers remaining. This is not simultaneous residency, gateway readiness or a 1,000-container burst in ten seconds. Wall time includes the CLI process, JSON round trip and decoding, not subsequent test assertions. The WASM case uses fresh instances of a precompiled module, not OS processes. No inference or business-level validation is implied.

Before extrapolating: repeat on native Linux with pinned images, compare slot counts, measure peak resources, start/ready/completion separately, then test multiple physical hosts. Treat VM-backed isolation and interrupted-run recovery as separate acceptance gates.
## Integrated extension checks

Local Docker Desktop, cached Alpine 3.22. Six serial echo commands per mode in the debug pool harness; two warm slots with refill time between samples. Median warm dispatch 4.3825 ms vs 126.4505 ms cold. Median end-to-end round trip including ledger and removal 91.30 ms vs 171.54 ms. Warm dispatch measures Docker exec connection upgrade, not application readiness. Neither median predicts sustained burst throughput. A separate release run of 32 cold missions at eight slots completed in 1.8387 s. No labelled containers left.

Two local release runners completed 10,000 integer squares in 0.4389 s wall time. In a separate offline Linux ARM64 VM container, the statically linked Linux binary completed three 10,000-square waves with an in-memory SQLite database (618945, 641372, 617807 microseconds engine time). Not native bare metal. No KVM timings or live model calls. `tests/extensions.py --pg` confirmed 22 accepted/finished events and zero on re-export. No claim of 1,000 simultaneously ready Docker workers.
