"""Two offline Proxmox lab VMs, not production. See FLEET.md. No agent credentials on disk."""

import base64
import concurrent.futures
import hashlib
import http.server
import json
import os
import secrets
import subprocess
import sys
import tempfile
import threading
import time
import zlib
from pathlib import Path

ssh = os.environ["LAB_SSH"]
node = os.environ["LAB_NODE"]
assert node.replace("-", "").isalnum()
exe = os.environ.get("FP_TEST_BIN", "target/release/flashpoint")
nonce = secrets.token_hex(10)
folder = "/opt/fp/native-" + os.environ["LAB_SHA"][:12]
assert len(os.environ["LAB_SHA"]) == 64 and os.environ["LAB_SHA"].isalnum()


def guest(peer, op, body=b""):
    vm, name, slots, secret = peer
    ssh, node = (
        (os.environ["LAB_SSH_B"], os.environ["LAB_NODE_B"])
        if name.endswith("-b") and "LAB_SSH_B" in os.environ
        else (os.environ["LAB_SSH"], os.environ["LAB_NODE"])
    )
    assert node.replace("-", "").isalnum()
    data = {
        "op": op,
        "nonce": nonce,
        "slots": slots,
        "token": secret,
        "id": name,
        "digest": os.environ["LAB_SHA"],
        "body": base64.b64encode(zlib.compress(body)).decode(),
    }
    cmd = f"""set -e; test "$(hostname -s)" = {node}; qm config {vm} | python3 -c 'import sys; c=sys.stdin.read().splitlines();assert "name: {name}" in c and not any(s.startswith("net") for s in c)'; qm guest exec {vm} --timeout 210 --pass-stdin 1 -- python3 {folder}/guest_wave.py"""
    r = subprocess.run(
        [
            "ssh",
            "-T",
            "-oBatchMode=yes",
            "-oStrictHostKeyChecking=yes",
            "-oConnectTimeout=5",
            ssh,
            cmd,
        ],
        input=json.dumps(data).encode(),
        stdout=subprocess.PIPE,
        timeout=230,
        check=True,
    )
    result = json.loads(r.stdout)
    if result.get("exitcode") != 0 or result.get("out-truncated"):
        raise RuntimeError((vm, op, result.get("err-data", "")[-400:]))
    return json.loads(zlib.decompress(base64.b64decode(result["out-data"])))


class Tunnel(http.server.BaseHTTPRequestHandler):
    def forward(self):
        peer = self.server.peer
        if self.headers.get("Authorization") != "Bearer " + peer[3]:
            return self.send_error(401)
        if (self.command, self.path) not in [
            ("GET", "/v2/capacity"),
            ("POST", "/v2/waves"),
            ("POST", "/v2/warm"),
        ]:
            return self.send_error(404)
        size = int(self.headers.get("Content-Length", "0"))
        if not 0 <= size <= 4194304:
            return self.send_error(413)
        payload = json.dumps(
            getattr(self.server, "relay", guest)(
                peer, self.path.split("/")[-1], self.rfile.read(size)
            )
        ).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    do_GET = do_POST = forward

    def log_message(self, *args):
        pass


def bench():
    count = int(sys.argv[1])
    assert count in (30, 10000)
    peers = [
        (int(os.environ["LAB_A"]), "flashpoint-lab", 6, secrets.token_hex(32)),
        (int(os.environ["LAB_B"]), "flashpoint-lab-b", 2, secrets.token_hex(32)),
    ]
    assert peers[0][0] != peers[1][0]
    dest = Path("wave-" + nonce)
    dest.mkdir(mode=0o700)
    print(dest, flush=True)
    report = {
        "run": nonce,
        "release": os.environ["LAB_SHA"],
        "count": count,
        "runners": {},
        "model_calls": 0,
    }
    endpoints = []
    env = dict(os.environ)
    proxies = []
    with concurrent.futures.ThreadPoolExecutor(2) as pool:
        start = time.monotonic()
        try:
            starts = [pool.submit(guest, p, "start") for p in peers]
            for p, f in zip(peers, starts):
                vm, name, _slots, secret = p
                report["runners"][name] = f.result()
                proxy = http.server.HTTPServer(("127.0.0.1", 0), Tunnel)
                proxy.peer = p
                threading.Thread(target=proxy.serve_forever, daemon=True).start()
                proxies.append(proxy)
                key = f"KEY_{vm}"
                env[key] = secret
                endpoints.append(
                    {
                        "id": name,
                        "url": f"http://127.0.0.1:{proxy.server_port}",
                        "token_env": key,
                    }
                )
            report["ready_wall_s"] = time.monotonic() - start
            with tempfile.TemporaryDirectory() as d:
                manifest = Path(d) / "fleet.json"
                manifest.write_text(json.dumps(endpoints))
                jobs = {f"{nonce}-{i}": i for i in range(count)}
                body = json.dumps(
                    [{"id": k, "wasm": v} for k, v in jobs.items()]
                ).encode()
                t = time.monotonic()
                r = subprocess.run(
                    [exe, "fleet", "@" + str(manifest)],
                    check=False,
                    env=env,
                    input=body,
                    capture_output=True,
                    timeout=260,
                )
                report["completion_wall_s"] = time.monotonic() - t
                (dest / "results.json").write_bytes(r.stdout)
                assert r.returncode == 0, (r.stderr[:300], r.stdout[:300])
                result = json.loads(r.stdout)
        finally:
            t = time.monotonic()
            stops = [(p, pool.submit(guest, p, "stop")) for p in peers]
            for proxy in proxies:
                proxy.shutdown()
                proxy.server_close()
            for p, f in stops:
                report["runners"].setdefault(p[1], {}).update(f.result())
            report["cleanup_verify_wall_s"] = time.monotonic() - t
    assert result["ok"] and not result["skipped"] and len(result["shards"]) == 2
    attempts = set()
    for s in result["shards"]:
        info = report["runners"][s["runner"]]
        rows = s["wave"]["results"]
        assert info["count"] == len(rows) > 0 and s["ok"]
        packed = []
        for v in rows:
            assert (
                v["ok"]
                and v["output"] == jobs.pop(v["id"]) ** 2
                and v["attempt"] not in attempts
            )
            attempts.add(v["attempt"])
            packed.append([v["id"], v["attempt"], v["output"]])
        assert (
            hashlib.sha256(json.dumps(sorted(packed)).encode()).hexdigest()
            == info["digest"]
        )
        info.update(engine_us=s["wave"]["elapsed_us"], weight=s["weight"])
    assert not jobs and len(attempts) == count
    report["runner_cpu_s"] = sum(r["cpu_s"] for r in report["runners"].values())
    report["verified"] = len(attempts)
    print(json.dumps(report, indent=2))
    from result import publish

    publish(dest / "report.json", report)


if __name__ == "__main__":
    bench()
