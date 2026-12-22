# Flashpoint Core 0.2.0 | Operator guide

**Supported deployment profile:** a dedicated Linux runner, one trust domain, a reviewed operator-supplied WebAssembly module, private local SQLite storage and bounded concurrency. This is not an internet-facing code execution service. A token grants runner-wide access, including results. Separate runners, tokens and storage for different trust domains. Only deploy after the acceptance checks below pass on your host.

## Download and verify

On Linux x86_64 or aarch64, run as an unprivileged user in a new directory with `curl`, GNU tar, `sha256sum`, `cmp` and a POSIX shell. Compare the digest against the release asset digest on GitHub or an independently approved copy. Checksums detect corruption, not a compromised publisher. Binary packages are not independently signed.

```sh
set -eu
umask 077
arch=$(uname -m)
case "$(uname -s)/$arch" in Linux/x86_64|Linux/aarch64) ;; *) exit 1;; esac
base=https://github.com/Magda-la/flashpoint/releases/download/v0.2.0
pkg=flashpoint-0.2.0-linux-$arch
curl -fLSs "$base/SHA256SUMS" -o SHA256SUMS
curl -fLSs "$base/$pkg.tar.gz" -o "$pkg.tar.gz"
awk -v f="$pkg.tar.gz" '$2==f {print $1 "  " f}' SHA256SUMS | sha256sum -c -
tar -xzf "$pkg.tar.gz"
cd "$pkg"
./flashpoint --version
sh smoke.sh
```

The smoke test uses an isolated temporary database, checks **144**, rejects a duplicate ID and compares the original receipt. It needs neither root nor a Docker socket. `BUILD.txt` identifies the source; `cargo.cdx.json` inventories Cargo packages, including build dependencies, not OS or toolchain components. See `licenses/` for dependency notices.

## Run the private service

For a new dedicated systemd host only. Review `flashpoint.service` and local limits first. It uses a dynamic user, local-only access, a private state directory and a 512 MiB memory ceiling. Do not reuse this unit for privileged adapters. Confirm the host enforces the directives; service hardening depends on kernel and systemd support. The example module is for acceptance only. Replace it with a reviewed compatible module before real work.

```sh
# From the extracted directory, after approval. Stop if any destination exists.
set -eu
sudo test ! -e /opt/flashpoint
sudo test ! -e /etc/flashpoint
sudo test ! -e /var/lib/flashpoint
sudo test ! -e /etc/systemd/system/flashpoint.service
sudo install -d -m 0755 /opt/flashpoint/0.2.0 /etc/flashpoint
sudo install -m 0755 flashpoint /opt/flashpoint/0.2.0/flashpoint
sudo ln -s 0.2.0 /opt/flashpoint/current
sudo install -m 0644 square.wat /etc/flashpoint/module.wasm
sudo sh -ec 'umask 077; key=$(openssl rand -hex 32); printf "FP_TOKEN=%s\n" "$key" > /etc/flashpoint/runner.env'
sudo install -m 0644 flashpoint.service /etc/systemd/system/flashpoint.service
sudo systemd-analyze verify /etc/systemd/system/flashpoint.service
sudo systemctl daemon-reload
sudo systemctl start flashpoint
sudo systemctl is-active flashpoint
```

Require OpenSSL, curl and systemd. Use a protected credential manager for the real runner token. For the locally generated token, probe without putting it on the command line:

```sh
probe() {
  local path=$1; shift
  sudo sed 's/^FP_TOKEN=/Authorization: Bearer /' /etc/flashpoint/runner.env |
    curl --noproxy '*' -fsS -H @- "http://127.0.0.1:2880/v2/$path" "$@"
}
probe capacity
probe waves -H 'Content-Type: application/json' --data '[{"id":"install-001","wasm":12}]'
probe missions/install-001
```

Use Bash for `probe`. Expect WASM capability, successful output 144 and the same attempt ID on lookup. Check an unauthenticated request returns 401. Restart the idle service and repeat **only the lookup**. Check `journalctl -u flashpoint` privately. Enable at boot only after acceptance. The service template is not a deployment certification.

## Operate and recover

- Set disk and memory alerts before admitting traffic. Watch free slots, error rate, p95 latency, interruptions, DB growth and cleanup. A live process is not readiness: require authenticated `/v2/capacity`, the expected runtime and a successful canary. Stop admission on persistent errors, low disk or missing receipts. Cap request rates upstream.
- Never blindly replay timed-out work. Query the original runner and reconcile any side effects. SQLite is local, not a global deduplication service. Keep the ledger off shared filesystems. Protect traces and backups like input data.
- For upgrade, drain ingress, verify no active waves, stop the service, take an access-controlled snapshot of the entire state directory including SQLite sidecars, module, unit and settings. Test restore on a separate host. Retain the prior version. Switch the versioned symlink while stopped, start and verify old receipts plus a new canary before reopening ingress.
- For rollback, drain and stop, retain failed state, point back to the previous binary and restore its matching settings. Restore the backup only if required and reconcile newer IDs before reopening. For a fresh failed install disable and stop the unit and retain state for diagnosis. Do not automatically delete ledgers or prune containers.
- Rotate credentials while drained. For remote runners use the repository's `engine/TLS.md` and a separately reviewed firewall and service policy. Never publish the monitoring endpoint, legacy spawner or runtime sockets.
- Docker requires a dedicated protected daemon. Keep adaptive creation and split provisioning disabled unless validated at your target size. Native containerd snapshots, Firecracker, trusted processes and predictive provisioning are opt-in specialist features. Read the runtime guides before enabling any of them. No fallback to weaker isolation.
