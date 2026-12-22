# Light: trusted Linux processes

Off by default. On a dedicated x86_64 Linux worker, set **`FP_LIGHT_ROOTFS`** to the absolute canonical directory below. Unset it to disable. `enabled()` checks platform and tree, not kernel permissions. No fallback to host execution, Docker or another adapter. No shell interpolation: `run(vec!["/bin/echo".into(), "$(id)".into()], "probe")` returns `{"stdout":"$(id)\n"}`. Only accept trusted argv: BusyBox itself includes interpreters. This is neither an applet allowlist nor a hostile-tenant boundary.

## Provision once

Use trusted distribution `/usr/bin/setpriv`, `/usr/bin/prlimit` (util-linux) and `/usr/bin/bwrap` (non-setuid bubblewrap). The launcher needs permission to clear supplementary groups and switch UID/GID (as in the root-run lab); the kernel and service policy must allow unprivileged user and network namespaces. Do not grant extra privileges to a public-facing service just to enable this adapter.

From `engine/` in a reviewed provisioning environment, use a verified, pinned linux/amd64 single-layer Alpine Docker save archive. For example, as the provisioning owner (root), with a **new** destination:

```sh
umask 022
export FP_LIGHT_ROOTFS=/var/lib/flashpoint-light
python3 - /path/to/verified-alpine.tar <<'PY'
import os, sys
from pathlib import Path
from lab.runtime_compare import prepare
root = Path(os.environ['FP_LIGHT_ROOTFS'])
root.mkdir(mode=0o755)
print(prepare(Path(sys.argv[1]), root))
PY
```

Compare the printed image config digest to the approved ID before enabling the service. Keep the tree immutable while in use. The adapter checks layout and permissions, **not** provenance. Require root-owned directories without group/other write access (including ancestors), traversable by 65534, no nested mounts. Only `bin/busybox` and `lib/ld-musl-x86_64.so.1` (root-owned regular files, 0555, at most 8 MiB each), `bin/echo -> busybox`, and empty `dev/` and `proc/`. Python is not used at runtime.

## Contract and checks

- The launcher drops to 65534:65534, clears groups, sets no-new-privileges and applies rlimits before bubblewrap. Private user, network (no host/external connectivity), PID, IPC, UTS and mount namespaces; no capabilities; one read-only root bind. No host proc, devices or writable scratch. Null stdin, cleared environment with `PATH=/bin` and `FP_ATTEMPT` set.
- 128 arguments maximum, 8192 bytes each. 128 MiB virtual address space and 5 CPU seconds per process, 64 descriptors, no core dumps. The 64-process limit is **shared by real UID**, not per job. Start with low concurrency; these are not cgroup quotas.
- 15 seconds wall time after spawn. UTF-8 stdout up to 65536 bytes; stderr drained and discarded up to 8192 bytes. Overflow, invalid UTF-8, nonzero exit and launcher failures are errors. Timeout/overflow kill the launcher group with up to one second for reaping. Cancellation also signals the group; bubblewrap uses a new session, parent-death handling and PID namespace teardown.
- `env -u FP_LIGHT_ROOTFS cargo test --locked --test light` checks disabled behaviour, launcher policy, tree validation and local supervision. On the prepared Linux worker run the same test with `FP_LIGHT_ROOTFS` exported (`cargo test --locked --test light`), or run the prebuilt test executable under the launcher identity, to exercise real bubblewrap echo and UID checks. Do not run Cargo as root on unreviewed code.
