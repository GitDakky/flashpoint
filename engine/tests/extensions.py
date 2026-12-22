"""Synthetic test data only. Requires PostgreSQL command-line tools for --pg."""

import http.server
import json
import os
import secrets
import signal
import socketserver
import sqlite3
import subprocess
import sys
import tempfile
import threading
from pathlib import Path

os.chdir(Path(__file__).resolve().parents[1])
exe = os.getenv("FP_TEST_BIN", "target/debug/flashpoint")
env = {k: v for k, v in os.environ.items() if not k.startswith(("PG", "FP_"))}


def run(args, data=None, fail=False, **extra):
    p = subprocess.run(
        args,
        env=env | extra,
        check=False,
        input=json.dumps(data),
        capture_output=True,
        text=True,
        timeout=40,
    )
    assert (p.returncode != 0) == fail, (args, p.stderr, p.stdout[:300])
    return p.stdout


with tempfile.TemporaryDirectory() as tmp:
    db = tmp + "/events.db"
    out = [
        {"json": {"list": [1, 2], "str": "café"}},
        {"binary": "AP8="},
        {"document": "document\n✓"},
    ]
    jobs = [{"id": f"j{i}", "payload": v} for i, v in enumerate(out)]
    r = json.loads(run([exe, "run", db], jobs, FP_WASM="examples/echo.wat"))
    assert [v["output"] for v in sorted(r["results"], key=lambda x: x["id"])] == out
    plan = {
        "seeds": [1],
        "rounds": 8,
        "keep": 1,
        "offsets": [1, -1],
        "budget": 5,
        "target": 9,
    }
    r = json.loads(run([exe, "evolve", db], plan, FP_WASM="examples/square.wat"))
    assert r["count"] == 4 and r["score"] == 9 and r["history"][-1]["parent"]
    print("WASM payloads, recursive selection passed")
    token = secrets.token_hex(32)
    secret = Path(tmp) / "key"
    secret.write_text(token)
    secret.chmod(0o600)

    class Fixture(http.server.BaseHTTPRequestHandler):
        def do_POST(self):
            assert (
                self.path == "/chat"
                and self.headers["Authorization"] == "Bearer " + token
            )
            data = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            assert data["model"] == "fixture" and data["max_tokens"] == 512
            self.send_response(200)
            self.end_headers()
            self.wfile.write(
                json.dumps(
                    {
                        "choices": [
                            {
                                "message": {
                                    "content": data["messages"][0]["content"].upper()
                                }
                            }
                        ]
                    }
                ).encode()
            )

        def log_message(self, *args):
            pass

    with socketserver.UnixStreamServer(tmp + "/sock", Fixture) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        cfg = dict(
            FP_BROKER_URL="http://localhost/chat",
            FP_BROKER_SOCKET=tmp + "/sock",
            FP_BROKER_MODEL="fixture",
            FP_BROKER_CALLS="1",
            FP_BROKER_SECRET_FILE=str(secret),
        )
        jobs = [{"id": f"b{i}", "broker": {"prompt": "hello"}} for i in range(2)]
        text = run([exe, "run", db], jobs, True, **cfg)
        assert token not in text and "HELLO" in text and "broker call limit" in text
        run(
            [exe, "run", db],
            [{"id": "denied", "broker": {"prompt": "x", "url": "https://example.com"}}],
            True,
            **cfg,
        )
        server.shutdown()
    assert token.encode() not in Path(db).read_bytes()
    print("fixed-route broker contract, quota, token exclusion passed")
    servers = []
    ports = []
    try:
        for i in (1, 3):
            p = subprocess.Popen(
                [exe, "serve", tmp + f"/{i}.db"],
                env=env
                | dict(
                    FP_TOKEN=token,
                    FP_PORT="0",
                    FP_WASM="examples/square.wat",
                    FP_SLOTS=str(i),
                ),
                stderr=subprocess.PIPE,
                text=True,
            )
            servers.append(p)
            ports.append(p.stderr.readline().strip().split(":")[-1])
        result = json.loads(
            run(
                [exe, "fleet", ",".join(ports)],
                [{"id": f"a{i}", "wasm": i} for i in range(40)],
                FP_TOKEN=token,
            )
        )
        assert sorted(len(x["wave"]["results"]) for x in result["shards"]) == [10, 30]
        run([exe, "run", tmp + "/1.db"], [], True)
    finally:
        for p in servers:
            p.send_signal(signal.SIGTERM)
            p.wait(timeout=10)
    print("weighted fleet 10:30 passed")
    with sqlite3.connect(db) as c:
        c.execute(
            "insert into missions(id,attempt,wave,kind) values('abandoned','abandoned','prior','wasm')"
        )
    run([exe, "run", db], [{"id": "restart", "wasm": 3}], FP_WASM="examples/square.wat")
    assert "interrupted" in run([exe, "get", db, "abandoned"])
    print("interruption reconciliation passed")
    if "--pg" in sys.argv:
        pg = tmp + "/pg"
        run(
            [
                "initdb",
                "-D",
                pg,
                "--auth-local=trust",
                "--auth-host=reject",
                "--no-locale",
                "-E",
                "UTF8",
                "-U",
                "fixture",
            ]
        )
        run(
            [
                "pg_ctl",
                "-D",
                pg,
                "-l",
                tmp + "/pg.log",
                "-o",
                f"-h '' -k {tmp}",
                "-w",
                "start",
            ]
        )
        try:
            cfg = dict(
                FP_PG_DSN=f"host={tmp} dbname=postgres user=fixture",
                FP_RUNNER_ID="test",
            )
            count = int(run([exe, "sync", db], **cfg))
            assert count == 22, count
            assert int(run([exe, "sync", db], **cfg)) == 0
            assert (
                int(
                    run(
                        [
                            "psql",
                            "-XAt",
                            "-h",
                            tmp,
                            "-U",
                            "fixture",
                            "postgres",
                            "-c",
                            "SELECT count(*) FROM fp_events",
                        ]
                    )
                )
                == count
            )
            print("PostgreSQL accepted/finished rows verified:", count, "second sync 0")
        finally:
            run(["pg_ctl", "-D", pg, "-m", "fast", "-w", "stop"])
