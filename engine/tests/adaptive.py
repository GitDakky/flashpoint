"""Integration against two real runners; no network other than loopback."""

import json
import os
import secrets
import subprocess
import tempfile
from pathlib import Path

exe = os.getenv("FP_TEST_BIN", "target/debug/flashpoint")
env = {k: v for k, v in os.environ.items() if not k.startswith("FP_")}
servers = []
with tempfile.TemporaryDirectory() as d:
    manifest = Path(d) / "fleet.json"
    hosts = []

    slow = Path(d) / "slow.wat"
    slow.write_text(
        '(module (func (export "run") (param i64) (result i64) (local i32) i32.const 160000 local.set 1 loop local.get 1 i32.const 1 i32.sub local.tee 1 br_if 0 end local.get 0 local.get 0 i64.mul))'
    )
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
                    "FP_WASM": "examples/square.wat" if not i else str(slow),
                    "FP_SLOTS": "1",
                    "FP_CPU_BUDGET": "1",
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
        for mode in ["0", "1"]:
            waves = "".join(
                json.dumps([dict(id=f"m{mode}-{j}-{i}", wasm=i) for i in range(256)])
                + "\n"
                for j in range(2)
            )
            answers = subprocess.check_output(
                [exe, "fleet-stream", "@" + str(manifest)],
                env=env | {"FP_ADAPTIVE": mode},
                input=waves,
                text=True,
                timeout=40,
            )
            counts = []
            for wave in map(json.loads, answers.splitlines()):
                assert wave["ok"]
                counts.append(
                    {s["runner"]: len(s["wave"]["results"]) for s in wave["shards"]}
                )
                assert all(
                    r["output"] == int(r["id"].split("-")[-1]) ** 2
                    for s in wave["shards"]
                    for r in s["wave"]["results"]
                )
            print(mode, counts)
            assert counts[0]["runner0"] == 128
            assert (
                counts[1]["runner0"] > 128
                if mode == "1"
                else counts[1]["runner0"] == 128
            )
    finally:
        for p in servers:
            p.terminate()
            p.wait(timeout=5)
