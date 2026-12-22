"""Integration against two real runners; no network other than loopback."""

import json
import os
import secrets
import sqlite3
import subprocess
import tempfile
from pathlib import Path

exe = os.getenv("FP_TEST_BIN", "target/debug/flashpoint")
env = {k: v for k, v in os.environ.items() if not k.startswith("FP_")}
servers = []
with tempfile.TemporaryDirectory() as d:
    manifest = Path(d) / "fleet.json"
    hosts = []

    def call(items, ok):
        p = subprocess.run(
            [exe, "fleet", "@" + str(manifest)],
            check=False,
            env=env,
            input=json.dumps(items),
            text=True,
            capture_output=True,
            timeout=20,
        )
        assert (p.returncode == 0) == ok, p.stderr
        if ok:
            return json.loads(p.stdout)["shards"]

    try:
        for i in range(2):
            name = f"runner{i}"
            token = f"KEY_{i}"
            env[token] = secrets.token_hex(32)
            p = subprocess.Popen(
                [exe, "serve", d + "/" + name],
                env=env
                | {
                    "FP_PORT": "0",
                    "FP_RUNNER_ID": name,
                    "FP_TOKEN": env[token],
                    "FP_WASM": "examples/square.wat",
                    "FP_SLOTS": "4",
                    "FP_CPU_BUDGET": str(i + 1),
                },
                stderr=subprocess.PIPE,
                text=True,
            )
            servers.append(p)
            port = int(p.stderr.readline().strip().split(":")[-1])
            hosts.append(
                {"id": name, "url": f"http://127.0.0.1:{port}", "token_env": token}
            )
        manifest.write_text(json.dumps(hosts))
        jobs = [{"id": f"m{i}", "wasm": i} for i in range(30)]
        call(jobs + [{"id": "bad", "wasm": 2, "argv": ["echo"]}], False)
        for host in hosts:
            with sqlite3.connect(d + "/" + host["id"]) as db:
                assert not db.execute("select count(*) from missions").fetchone()[0]
        shards = call(jobs, True)
        assert {s["runner"]: len(s["wave"]["results"]) for s in shards} == {
            "runner0": 10,
            "runner1": 20,
        }
        manifest.write_text(json.dumps([hosts[0] | {"id": "wrong"}]))
        call([{"id": "x", "wasm": 4}], False)
        manifest.write_text(json.dumps([hosts[0] | {"url": "http://example.com"}]))
        call([{"id": "x", "wasm": 4}], False)
        print("pinned runner identity, resource weighting, transport and preflight OK")
    finally:
        for p in servers:
            p.terminate()
            p.wait(timeout=5)
