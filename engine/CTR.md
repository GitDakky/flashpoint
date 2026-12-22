# Native containerd (isolated amd64 Linux lab only)

`FP_CTR_ROOTFS` opts in by presence; unset disables. Invalid configuration fails at execution. No daemon fallback, shell wrapping, image pull, snapshot or subprocess. The runner needs root-equivalent access to `/run/containerd/containerd.sock`, `/run` and the same filesystem view as the local containerd 1.6 runc v2 shim. Reserve the persistent `flashpoint-native` namespace exclusively for this adapter. It is not a security boundary.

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

On the isolated guest **only**, with `FP_CTR_ROOTFS` exported, run the transferred `target/x86_64-unknown-linux-musl/release/deps/native_ctr-<hash>` executable as `./native_ctr-<hash> --ignored --test-threads=1` (or `cargo test --locked --test native_ctr -- --ignored --test-threads=1` on native Linux). Check the echo, failure and deadline cases and independently confirm the namespace contains no tasks or containers afterwards.
