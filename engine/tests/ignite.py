"""Exercise the CLI against authenticated loopback peers, without Docker."""

import json
import os
import secrets
import subprocess
import tempfile
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path


class Peer(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def answer(self, value):
        body = json.dumps(value).encode()
        self.send_response(
            200 if self.headers.get("Authorization") == "Bearer " + token else 401
        )
        self.end_headers()
        try:
            self.wfile.write(body)
        except (BrokenPipeError, ConnectionResetError):
            pass  # Failed preflight cancels sibling probes.

    def do_GET(self):
        assert self.path == "/v2/capacity"
        s = self.server
        self.answer(
            dict(
                runner=s.runner,
                slots=4,
                free=s.weight,
                budget=4,
                waves=1,
                kinds=["docker"],
                ready=dict(docker=s.ready),
                warm_limit=s.limit,
            )
        )
        if not s.stuck:
            s.ready = s.target

    def do_POST(self):
        assert self.path == "/v2/warm"
        s = self.server
        payload = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        assert list(payload) == ["target"] and 0 <= payload["target"] <= s.limit
        s.target = payload["target"]
        s.posts += 1
        self.answer(dict(ok=True))


token = secrets.token_hex(32)
servers, peers = [], []
with tempfile.TemporaryDirectory() as root:
    manifest = Path(root, "manifest.json")
    for i, weight in enumerate([1, 2, 3, 4]):
        s = ThreadingHTTPServer(("127.0.0.1", 0), Peer)
        servers.append(s)
        s.runner, s.weight, s.limit = f"peer{i}", weight, 1000
        s.ready = s.target = s.posts = 0
        s.stuck = False
        peers.append(
            dict(id=s.runner, url="http://%s:%s" % s.server_address, token_env="KEY")
        )
        threading.Thread(target=s.serve_forever, daemon=True).start()
    manifest.write_text(json.dumps(peers))

    trace = Path(root, "trace")
    rates = Path(root, "rates")
    rates.write_text(json.dumps({"peer0": 4, "peer1": 3, "peer2": 2, "peer3": 1}))

    def plan(*opts):
        return subprocess.run(
            [
                os.getenv("FP_TEST_BIN", "target/debug/flashpoint"),
                "ignite",
                "@" + str(manifest),
                str(trace),
                "70",
                str(rates),
                *opts,
            ],
            capture_output=True,
            text=True,
            env=dict(KEY=token),
            timeout=10,
        )

    assert plan("--apply").returncode != 0 and not any(s.posts for s in servers)
    with trace.open("w") as f:
        for n in [10, 30, 50, 90]:
            for row in [
                dict(event="plan", total=n),
                dict(event="dispatch", kind="docker", ids=list(map(str, range(n)))),
                dict(event="end", ok=True),
            ]:
                print(json.dumps(dict(row, wave=str(n))), file=f)
    v = plan()
    assert v.returncode == 0, v.stderr
    assert json.loads(v.stdout)["target"] == 70 and not any(s.posts for s in servers)
    v = plan("--apply")
    assert v.returncode == 0, v.stderr
    assert [s.ready for s in servers] == [28, 21, 14, 7]
    assert json.loads(v.stdout)["ready"] == 70
    rates.write_text("{}")
    assert plan("--apply").returncode and all(s.posts == 1 for s in servers)
    print(
        "forecast cap, preview, measured rates, concurrent fill, incomplete profile refusal passed"
    )
