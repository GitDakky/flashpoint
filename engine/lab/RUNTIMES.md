# C — cached Alpine echo: Docker, native containerd and bubblewrap

Use a disposable Debian x86_64 VM, not a production daemon. Run from `engine/`.
Requires Python 3.9+, `docker.io`, `containerd` (ctr and runc v2 shim), `runc`,
`bubblewrap`, `util-linux` (setpriv and prlimit), working cgroup CPU, memory,
swap and PID limits, executable `/var/lib`, and unprivileged user namespaces for
bubblewrap. Use package defaults and local Unix sockets. Do not relax host
security if a backend fails. This is for trusted Alpine only, not tenant isolation.

## Prepare one image, offline

Use a reviewed, single-tag, single-layer Linux **amd64** Alpine 3.22 Docker save
tar. If already available, skip the save. Otherwise, on the source with the
correct image already cached (no pull):

```sh
set -eu
umask 077
test "$(docker image inspect --format '{{.Os}}/{{.Architecture}}' alpine:3.22)" = linux/amd64
docker image inspect --format '{{.Id}}' alpine:3.22
docker save -o alpine-amd64.tar alpine:3.22
shasum -a 256 alpine-amd64.tar
```

Transfer the uncompressed save tar and lab files by an approved channel. On
Debian, compare the SHA-256 against the trusted source **before** parsing as root.
Offline validation prints the config SHA-256, checks the layer diff ID and
copies only BusyBox and the musl loader to temporary storage. Supports plain
or gzip layer tar; not `docker export`, zstd or multi-platform indices. Review
provenance separately: a consistent archive is not a signature.

```sh
set -eu
archive="$PWD/alpine-amd64.tar"
sha256sum "$archive"
python3 -B lab/runtime_compare_test.py
python3 -B lab/runtime_compare.py --archive "$archive"
# Only for the Docker baseline, on the fresh VM (load may set the tag):
sudo docker -H unix:///var/run/docker.sock load -i "$archive"
sudo docker -H unix:///var/run/docker.sock image inspect --format '{{.Id}} {{.Os}}/{{.Architecture}}' alpine:3.22
```

The Docker ID must match offline validation. Docker uses that immutable ID,
never pulls and leaves the preloaded image alone. **No Docker load, socket,
API, ctr image import or registry is needed for `--mode ctr` or `--mode bwrap`.**
The latter two use the same two binaries in a minimal, pre-staged read-only
root with `/bin/echo -> busybox`. Native `ctr run --rm --config` supplies an
absolute OCI root and a per-job spec directly to containerd, not a Docker
wrapper or a containerd image snapshot. This excludes snapshot preparation
and is not a like-for-like measurement of the daemons alone.

## Run and interpret

```sh
sudo python3 -B lab/runtime_compare.py --archive "$archive" --run --count 2 --slots 1
sudo python3 -B lab/runtime_compare.py --archive "$archive" --run --count 100 --slots 8 > runtime-results.jsonl
# Independent backend, including on a VM with Docker stopped:
sudo python3 -B lab/runtime_compare.py --archive "$archive" --run --mode ctr --count 100 --slots 8
```

Modes: `all` (default, sequential Docker → ctr → bwrap), `docker`, `ctr`,
`bwrap`. Repeat in varied order before comparing. Without `--run` no client
is executed. Each mode runs one untimed-for-throughput first sample (`first_ms`,
argument `count`), then `count` fresh launches of `/bin/echo <decimal index>`
starting at zero, checking exit status and exact stdout including newline.
Bounds: 1–1,000 measured jobs, 1–16 slots, 15 seconds per CLI invocation.
`wall_s` includes the worker pool and client round trips; `jobs_s` is verified
jobs per wall second. Nearest-rank `p50_ms`, `p95_ms`, `p99_ms` cover individual
launches through client return including ctr spec writing, not queueing,
readiness, image staging, final cleanup checks or Flashpoint/SQLite. These are
CLI lifecycle measurements, not simultaneous residency or application latency.

* Docker and ctr request UID:GID 65534:65534, no capabilities, no privilege
  gain, private network without external connectivity, read-only root, 128 MiB
  with no extra swap, one CPU and 32 PIDs. Docker uses its default seccomp;
  the minimal ctr spec has private mount/PID/IPC/UTS namespaces, temporary
  `/dev`, read-only private `/proc` for runc descriptor setup and no custom seccomp filter. Do not assume equal security profiles.
* The process path drops host identity and supplementary groups before bwrap,
  requires user/network/PID/IPC/UTS and mount isolation, drops all capabilities,
  and exposes only the minimal root. Limits are **not cgroups**: 128 MiB virtual
  address space, five CPU seconds, 64 descriptors and 64 processes per real
  UID (shared with other nobody processes). No unisolated fallback.
* A failed mode emits an error row and non-zero overall exit; don't treat it
  as a sample. Check stderr for the random `fpc-…` run ID. INT/TERM/HUP stop
  new work, drain bounded calls and attempt cleanup. Every ctr run exclusively
  creates its namespace; cleanup checks tasks and containers then namespace
  absence. Docker checks the run label and only removes expected names.
  After forced termination, timeout or daemon loss, check `sudo ctr namespaces ls`,
  `sudo ctr -n "$run" tasks ls`, `sudo ctr -n "$run" containers ls` (only for
  an existing matching namespace) and `sudo docker ps -a --filter "label=fp.compare=$run"`.
  Inspect any `/var/lib/fpc-*` leftovers before removal. Never prune globally;
  discard the disposable VM if cleanup is uncertain.
