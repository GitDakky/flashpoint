# Flashpoint Core | Proxmox benchmark, 22 December 2026

[Core source](https://github.com/GitDakky/flashpoint/tree/c049421/engine) · [Pool test](residency.py) · [Combined test](live_accept.py) · [Fleet test](hot.py)

Two NIC-less Debian 12 x86-64 guests on separate shared Proxmox hosts. A: 12 vCPUs, 32 GiB. B: 2 vCPUs, 4 GiB. Local SQLite, cached Alpine, no external services, models or production data. Linux musl release with `--features docker-api-141` for Docker 20.10; SHA-256 `54f31d9aba0e9e54d23f023ed1d9eb1d9d4edce0b2a3de20d407123553c9bce4`. Stock means sleeping containers available for checkout, **not** active model sessions. Launch, dispatch, completion and teardown are separate clocks.

## Two hosts, one coordinator

The same external coordinator used persistent SSH and QEMU guest-agent relays in both modes. No guest network interfaces were added. An independent pool test was running on A during this comparison. That changes load over time, so do not treat this as an isolated speedup or compare it directly to previous runs. Direct mutual TLS was exercised inside each guest, not between physical machines.

| Wave | Jobs | Client seconds | A | B | Reassigned |
|---|---:|---:|---:|---:|---:|
| learn | 2,048 | 21.075 | 1,536 | 512 | 0 |
| static0 | 10,000 | 64.832 | 7,500 | 2,500 | 0 |
| adaptive1 | 10,000 | 47.901 | 8,408 | 1,592 | 1,250 |
| adaptive2 | 10,000 | 45.272 | 8,366 | 1,634 | 1,250 |
| static3 | 10,000 | 66.174 | 7,500 | 2,500 | 0 |
| static4 | 10,000 | 87.412 | 7,500 | 2,500 | 0 |
| adaptive5 | 10,000 | 70.497 | 8,201 | 1,799 | 1,250 |

The learning wave is excluded from medians. Static: 66.17 s. Adaptive with 1,250-job chunks: 47.90 s, 27.6% lower. This compares two policies, not the effect of each feature separately. The slowest adaptive run took longer than the fastest static one. Counts, exact squares, attempt uniqueness, SQLite integrity and sorted ledger digests were checked for all 62,048 jobs. No inference. For a comparable test use [fleet prerequisites](../FLEET.md) and `LAB_COMPARE=1 LAB_STEAL=1250 python3 lab/hot.py` after staging the exact binary on dedicated test guests. This harness expects specific test guest names and paths. Review guards before use.

## Single-runner Docker baseline

On A, a fixed 1,000-container pool was ready in 285.492 s, with 22,513 MiB available. Median warm dispatch was 5.282 ms. All 1,000 echo results took 81.0713 s together. Start through drain and verification: 374.4284 s. Verified two identical sets of running IDs a second apart, one output per ID, 1,000 retirement records, intact SQLite and no remaining containers. One run, 12 slots each for creation, execution and retirement. The [earlier run](RESULTS.md) was faster to fill. Do not extrapolate startup from checkout latency.

## Combined features, two runners per guest

Within each VM two authenticated processes share a Docker daemon. Fresh test certificates, pinned manifest, mTLS on localhost, six slots per runner, bounded managed pools, asynchronous retirement and a trace for the dashboard. Each Docker mission must use one of the original IDs exactly once. Pool resizing and refill compete with execution. Each policy selection wave uses a WASM-only allowlist. Three subsequent waves use a persistent client and 512-job chunks. All inputs are synthetic. Client wall time includes JSON round trips. Dashboard time excludes some client overhead.

| VM | Running | Pool fill (s) | Free MiB at stock | All echoes (s) | Selected 10k (s) | Three streamed 10k waves (s) | Median (s) |
|---|---:|---:|---:|---:|---:|---|---:|
| A | 2,000 | 541.61 | 13,134 | 242.43 | 5.74 | 5.99, 5.51, 6.27 | 5.99 |
| B | 64 | 69.34 | 2,957 | 20.16 | 62.02 | 60.79, 70.74, 122.68 | 70.74 |

A's 2,000 distinct containers were verified twice, then matched to every echo. Median Docker exec dispatch was 5.21 ms, p95 20.07 ms and p99 34.04 ms, measured to the HTTP upgrade response, not completion. Both ledgers showed 1,000 completed retirements each. A had 12 execution slots. All three streamed waves on A split without stealing; B reassigned 512, 904 and 392 missions respectively. The dashboard screenshot is B's last wave. Pool fill overlapped with the cross-host run on A. Neither VM represents dedicated bare metal.

### How to reproduce

Use only a dedicated, disposable, NIC-less lab VM with an empty local Docker daemon, reviewed cached Alpine image, OpenSSL CLI and Python 3.11+. `FP_IMAGE` must be the daemon's immutable image ID. Give the test an empty private working area. From `engine/` after the matching build:

```sh
export FP_TEST_BIN="$PWD/target/release/flashpoint"
export FP_IMAGE="$(docker image inspect alpine:3.22 --format '{{.Id}}')"
python3 lab/live_accept.py 8
```

Start small. Increase only with explicit headroom; 2,000 uses two 1,000-container limits on **one daemon**, not 2,000 simultaneous CPU slots. Each run also executes 40,000 WASM checks. Do not disable Python assertions. Expect two running-ID samples a second apart, exact output/ID matching, unique attempts, successful SQLite integrity checks after shutdown and zero containers remaining. The fixture leaves its ledgers and trace for review. Never publish private mission traces. See [dashboard](../dashboard/README.md) for local replay.
