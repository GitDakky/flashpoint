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
        trace = Path(os.environ.get("TRACE_OUT", Path(d) / "events"))
        assert not trace.exists()
        data = json.dumps([dict(id=f"job{i}", wasm=i) for i in range(512)])
        result = json.loads(
            subprocess.check_output(
                [exe, "fleet", "@" + str(manifest)],
                env=env | {"FP_STEAL_CHUNK": "32", "FP_TRACE": str(trace)},
                input=data,
                text=True,
                timeout=60,
            )
        )
        assert result["ok"] and result["stolen"] > 0
        rows = [r for s in result["shards"] for r in s["wave"]["results"]]
        assert len(rows) == 512 and {r["id"]: r["output"] for r in rows} == {
            f"job{i}": i * i for i in range(512)
        }
        events = [json.loads(x) for x in trace.read_text().splitlines()]
        assert events[0]["event"] == "plan" and events[-1]["event"] == "end"
        for k in ["dispatch", "complete"]:
            ids = [i for e in events if e["event"] == k for i in e["ids"]]
            assert len(set(ids)) == len(ids) == 512
        print("stolen", result["stolen"], "verified", len(rows), "events", len(events))
        # The first chunk on each peer collides with its own existing IDs.
        failed = subprocess.run(
            [exe, "fleet", "@" + str(manifest)],
            env=env | {"FP_STEAL_CHUNK": "32"},
            input=data,
            text=True,
            capture_output=True,
            timeout=30,
        )
        answer = json.loads(failed.stdout)
        assert failed.returncode and not answer["ok"] and len(answer["shards"]) == 2
        assert len(answer["unstarted"]) == 448 and not answer["stolen"]
        assert set(answer["unstarted"]).isdisjoint(
            i for sh in answer["shards"] for i in sh["ids"]
        )
        print("duplicate refused, no replay, 448 unstarted")
    finally:
        for p in servers:
            p.terminate()
            p.wait(timeout=5)
