"""Release acceptance. Use only with a dedicated local Docker test context."""

import json
import os
import secrets
import signal
import subprocess as sp
import sys
import tempfile
import time
import urllib.error
import urllib.request
from pathlib import Path

os.chdir(Path(__file__).resolve().parents[1])
exe = "target/release/flashpoint"
env = {k: v for k, v in os.environ.items() if not k.startswith("FP_")}
env.update(
    FP_TOKEN=secrets.token_hex(32),
    FP_PORT="0",
    FP_WASM="examples/square.wat",
    FP_SLOTS="8",
)


def call(args, jobs=None, fail=False):
    p = sp.run(
        [exe, *args],
        check=False,
        env=env,
        input=json.dumps(jobs),
        capture_output=True,
        text=True,
        timeout=180,
    )
    assert bool(p.returncode) == fail, (p.stderr, p.stdout[:500])
    return json.loads(p.stdout) if p.stdout else None


with tempfile.TemporaryDirectory() as tmp:
    db = tmp + "/events.db"
    servers = []
    ports = []
    try:
        for i in range(2):
            s = sp.Popen(
                [exe, "serve", db + str(i)], env=env, stderr=sp.PIPE, text=True
            )
            servers.append(s)
            line = s.stderr.readline()
            assert line.startswith("listening"), line
            ports.append(line.strip().split(":")[-1])
        url = "http://127.0.0.1:" + ports[0] + "/v2/missions/m0"
        try:
            urllib.request.urlopen(url)
            raise AssertionError()
        except urllib.error.HTTPError as e:
            assert e.code == 401
        jobs = [{"id": f"m{i}", "wasm": i} for i in range(10000)]
        st = time.monotonic()
        r = call(["fleet", ",".join(ports)], jobs)
        dt = time.monotonic() - st
        rows = [row for s in r["shards"] for row in s["wave"]["results"]]
        assert len(rows) == len({v["attempt"] for v in rows}) == len(jobs) and all(
            v["output"] == int(v["id"][1:]) ** 2 for v in rows
        )
        print(
            "2 local runners, 10000 wasm outputs verified, wall seconds", round(dt, 4)
        )
        assert (
            json.load(
                urllib.request.urlopen(
                    urllib.request.Request(
                        url, headers={"Authorization": "Bearer " + env["FP_TOKEN"]}
                    )
                )
            )["result"]["output"]
            == 0
        )
    finally:
        for s in servers:
            s.send_signal(signal.SIGINT)
            s.wait(timeout=5)
    assert call(["get", db + "0", "m0"])["result"]["ok"]
    call(["run", db + "0"], jobs[:1], True)
    fixture = Path(tmp) / "limit.wat"
    env["FP_WASM"] = str(fixture)
    for body in [
        "(loop br 0) unreachable",
        "i32.const 512 memory.grow i64.extend_i32_s",
    ]:
        fixture.write_text(
            '(module (memory 1) (func (export "run") (param i64) (result i64) '
            + body
            + "))"
        )
        assert not call(["run", ":memory:"], jobs[:1], True)["ok"]
    fixture.write_text('(module (import "env" "file" (func)))')
    assert call(["run", ":memory:"], jobs[:1], True) is None
    print("auth, replay rejection, restart lookup, fuel, memory, imports passed")
    if "--docker" in sys.argv:
        del env["FP_WASM"]
        env.update(
            FP_IMAGE=os.environ["FP_IMAGE"],
            FP_SOCKET=os.environ["FP_SOCKET"],
            FP_SECONDS="1",
        )
        r = call(
            ["run", db],
            [
                {"id": "bad", "argv": ["/bin/false"]},
                {"id": "empty", "argv": ["/bin/true"]},
                {"id": "timeout", "argv": ["/bin/sleep", "5"]},
            ],
            True,
        )
        errors = {x["id"]: x["error"] for x in r["results"]}
        print(errors)
        assert errors == {
            "bad": "exit 1",
            "empty": "missing result",
            "timeout": "deadline exceeded",
        }
        env["FP_SECONDS"] = "30"
        n = int(os.getenv("COUNT", "32"))
        assert 1 <= n <= 1000
        st = time.monotonic()
        r = call(
            ["run", db],
            [{"id": f"d{i}", "argv": ["/bin/echo", f"d{i}"]} for i in range(n)],
        )
        dt = time.monotonic() - st
        rows = r["results"]
        assert len({row["output"]["container"] for row in rows}) == n and all(
            row["output"]["stdout"].strip() == row["id"] for row in rows
        )
        print(
            "docker",
            n,
            "elapsed wall seconds",
            round(dt, 4),
            "slots",
            env["FP_SLOTS"],
            "p95 create-through-start ms",
            sorted(x["output"]["start_us"] for x in rows)[(95 * n - 1) // 100] / 1000,
        )
        assert not sp.check_output(
            ["docker", "ps", "-aq", "--filter", "label=fp.attempt"]
        ).strip()
        print("no labelled containers remain")
