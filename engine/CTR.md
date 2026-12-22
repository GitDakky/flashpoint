# Native containerd (isolated amd64 Linux lab only)

Set exactly one operator variable: `FP_CTR_ROOTFS` (existing host tree) or `FP_CTR_SNAPSHOT_PARENT` (native read-only clone). With both unset, containerd execution is disabled; setting both, an empty value or invalid configuration fails at execution. No fallback between modes or runtimes, shell wrapping, image pull or subprocess. The runner needs root-equivalent access to `/run/containerd/containerd.sock`, `/run` and the same filesystem view as the local containerd 1.6 runc v2 shim. Reserve the persistent `flashpoint-native` namespace exclusively for this adapter. It is not a security boundary.

Stage a **trusted, independently verified**, single-layer amd64 Alpine Docker-save tar as root, once. From `engine/` on the lab guest, using a new directory:

```sh
export FP_CTR_ROOTFS=/opt/flashpoint-ctr-rootfs
(umask 022; python3 - /path/to/reviewed-alpine.tar <<'PY'
import os, sys
from pathlib import Path
from lab.runtime_compare import prepare
root = Path(os.environ['FP_CTR_ROOTFS'])
root.mkdir(mode=0o755)
print(prepare(Path(sys.argv[1]), root))
PY
)
```

Compare the printed config ID with the reviewed ID before use. The runner checks canonical absolute path, root ownership and permissions, exact layout (`bin/busybox`, `bin/echo -> busybox`, `lib/ld-musl-x86_64.so.1`, empty `dev` and `proc`), not binary provenance. Keep the tree immutable and its directories traversable (0755, binaries 0555). Never point at a host root, a writable share or a tenant-supplied tree.

`native_ctr::run(argv, attempt)` takes literal arguments (up to 256, 64 KiB total); try `["/bin/echo","hello"]`. Returns `container` and UTF-8 `stdout` including the newline. A private FIFO caps retained data at 64 KiB; overflow, invalid UTF-8, non-zero exit and unverified cleanup fail the call. Stderr is discarded. The OCI profile follows `lab/runtime_compare.py`: non-root 65534, empty capabilities, no new privileges, private namespaces including network, read-only root and proc, small tmpfs dev, device and cgroup limits (128 MiB, no extra swap, one CPU, 32 PIDs), plus no core dumps and limited descriptors. No custom seccomp, user namespace or VM isolation. Only trusted commands on a dedicated test host.

Allow 4 s to connect, 15 s execution including creation, 12 s separate cleanup, and up to 30 s overall for FIFO draining from connection. The spawned lifecycle continues on caller cancellation while the Tokio runtime lives. Every execution receives a fresh ID, `fp.attempt` and random `fp.owner`. Retirement checks ownership, kills incomplete tasks, deletes task before container, and requires both Get calls to report NotFound on success. Namespace persists for concurrent users. Process death, daemon failure or delayed RPC completion can still leave residue: stop intake and inspect tasks, containers and `/run/fp-ctr-*` after interruptions; reconcile by ID and ownership, never blanket-delete a namespace.

Build host needs `protoc` on PATH. Offline tests and cross-build from `engine/`:

```sh
cargo test --locked --test native_ctr
uvx --with 'ziglang==0.14.1' cargo-zigbuild zigbuild --locked --target x86_64-unknown-linux-musl --release --features docker-api-141 --test native_ctr
```

## Guest verification

On an approved, isolated, NIC-less Linux amd64 lab guest only, use the transferred `target/x86_64-unknown-linux-musl/release/deps/native_ctr-<hash>` executable (verify checksum after transfer). Alternatively build with `cargo test --locked --test native_ctr --no-run` on the guest. Run as root in the host PID and mount namespaces. Start with the reviewed tree above and a clean, exclusive `flashpoint-native` namespace. Don't run all ignored tests indiscriminately: one provisions a persistent parent.

```sh
set -eu
T='/absolute/path/to/native_ctr-<hash>' # replace this whole path with the specific test executable
unset FP_CTR_SNAPSHOT_PARENT FP_CTR_LAB_SEED
: "${FP_CTR_ROOTFS:?export the reviewed tree first}"
"$T" --list
# Optional original host-root checks, one test each:
"$T" --ignored --exact live_echo
"$T" --ignored --exact live_deadline
```

### Snapshot contract

Only containerd's `overlayfs` snapshotter with its default `/var/lib/containerd/io.containerd.snapshotter.v1.overlayfs/snapshots/<decimal>/fs` layout is supported. The operator pins a `fp-base-` name (non-empty ASCII alphanumeric/hyphen suffix, at most 100 bytes total), not a path or image reference. `Stat` must return that exact committed single layer, no ancestor, `fp.trusted=v1` and `containerd.io/gc.root=true`. These are operator assertions, not cryptographic provenance. Trust the local daemon, store, procfs and namespace administrators; do not mutate or replace the parent. Input jobs cannot choose the parent or snapshotter.

Each attempt creates a fresh `fp-view-<uuid>` via gRPC `View`, including repeated attempt labels. This isolates snapshot identity and task mounts, **not** copies of file bytes: the committed backing files are shared read-only; there is no writable upper layer. The adapter checks view kind, parent and ownership labels, requires `Mounts` to match `View` exactly (one untargeted `ro,rbind` bind), and applies the same ancestry and exact layout checks as host mode. Container metadata binds the key and snapshotter; `CreateTask.rootfs` supplies the mounts for OCI `rootfs`. Before `Start`, the returned PID's `/proc/<pid>/root` device/inode must match the source and `/proc/<pid>/mountinfo` must show a single read-only `/`. Unsupported mount shapes or procfs restrictions fail closed.

After task and container retirement, re-read the exact view and check key, parent, kind, owner, attempt and GC pin before `Remove`; require `Stat` NotFound. A timed-out View request is also checked by key. Never delete the parent. Success includes the retired `snapshot` key. Unverified ownership or retirement fails the attempt. GC pins prevent premature collection but mean interrupted runs can leave persistent views; reconcile those and any failed `fp-seed-*` manually by exact key and owner after stopping intake and checking tasks and containers. No namespace sweep.

### One-time seed and repeatable probes

The ignored seeder alone uses `Prepare` and `Commit`. It requires a **new** name, checks an empty active bind and copies only the verified minimal tree, comparing binary contents. Preserve its printed owner for operator reconciliation. Use the same guest shell as above:

```sh
c() { ctr --address /run/containerd/containerd.sock --namespace flashpoint-native "$@"; }
c plugins ls  # check io.containerd.snapshotter.v1 overlayfs status ok
c tasks ls
c containers ls
c snapshots ls
# Stop if not clean. Select a fresh name for each newly provisioned base.
source_tree=$FP_CTR_ROOTFS
unset FP_CTR_ROOTFS
export FP_CTR_SNAPSHOT_PARENT=fp-base-lab-v1
FP_CTR_LAB_SEED="$source_tree" "$T" --ignored --exact native_ctr::ctr_snapshot::lab::seed_snapshot_parent --nocapture
c snapshots info "$FP_CTR_SNAPSHOT_PARENT"
# Repeat from here with only FP_CTR_SNAPSHOT_PARENT set:
"$T" --ignored --exact native_ctr::ctr_snapshot::lab::live_snapshot_pair --nocapture
"$T" --ignored --exact live_echo
"$T" --ignored --exact live_deadline
c tasks ls
c containers ls
c snapshots ls
c snapshots info "$FP_CTR_SNAPSHOT_PARENT"
find /run -maxdepth 1 -name 'fp-ctr-*' -print
```

Require **one passed** per invocation (zero tests is not evidence). Expect distinct retired container and view IDs, literal left/right output, echo and non-zero exit handling, then a 15-second timeout. Independently require successful lists with no tasks, containers or FIFOs and only the original committed parent, with unchanged owner and trust labels. Inspect the same lists on failure before any retry. The parent intentionally remains for subsequent runs. The offline policy tests do not prove live shim compatibility.
