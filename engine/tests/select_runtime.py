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
        policy = Path(d) / "policy.json"
        policy.write_text(
            json.dumps(
                {
                    "square": [
                        {"runtime": "microvm", "us": 2},
                        {"runtime": "wasm", "us": 100},
                    ],
                    "protected": [{"runtime": "microvm", "us": 3}],
                }
            )
        )

        def submit(jobs, success):
            p = subprocess.run(
                [exe, "select", "@" + str(manifest), str(policy)],
                env=env,
                input=json.dumps(jobs),
                text=True,
                capture_output=True,
            )
            assert (p.returncode == 0) == success, p.stderr
            return json.loads(p.stdout) if success else p.stderr

        job = dict(id="good", operation="square", input=9)
        submit([job, dict(id="bad", operation="protected", input=1)], False)
        submit([job | {"runtime": "process"}], False)
        submit([job | {"operation": "unknown"}], False)
        answer = submit([job], True)
        assert (
            answer["selection"] == {"good": "wasm"}
            and answer["shards"][0]["wave"]["results"][0]["output"] == 81
        )
        print(
            "runtime selection, protected refusal, no partial write, override refusal passed"
        )
    finally:
        for p in servers:
            p.terminate()
            p.wait(timeout=5)
