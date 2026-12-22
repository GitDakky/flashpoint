"""Exercise workload selection via the authenticated interface."""

import json, os, secrets, signal, subprocess, tempfile, urllib.request, urllib.error
from pathlib import Path

os.chdir(Path(__file__).resolve().parents[1])
with tempfile.TemporaryDirectory() as d:
    token = secrets.token_hex(32)
    p = subprocess.Popen(
        ["target/release/flashpoint", "serve", d + "/test.db"],
        env={"FP_TOKEN": token, "FP_PORT": "0", "FP_WASM": "examples/square.wat"},
        stderr=subprocess.PIPE,
        text=True,
    )
    try:
        url = "http://" + p.stderr.readline().strip().split()[1] + "/v2/workloads"
        http = urllib.request.build_opener(urllib.request.ProxyHandler({}))

        def send(k, x):
            req = urllib.request.Request(
                url,
                json.dumps([{"id": k, "class": k, "input": x}]).encode(),
                {
                    "Authorization": "Bearer " + token,
                    "Content-Type": "application/json",
                },
            )
            with http.open(req, timeout=10) as r:
                return json.load(r)

        assert send("financial", 7)["results"][0]["output"] == 49
        for k, x in [
            ("protected", {}),
            ("code", ["echo", "x"]),
            ("classification", "test"),
            ("coding_agent", "task"),
        ]:
            try:
                send(k, x)
            except urllib.error.HTTPError as e:
                assert e.code == 422
            else:
                raise AssertionError(k)
        print("workloads: WASM score verified; disabled classes refused")
    finally:
        p.send_signal(signal.SIGINT)
        p.wait(timeout=10)
