"""Offline lab guest only. JSON stdin from QGA; never expose as a network service."""

import base64
import hashlib
import json
import os
import re
import signal
import socket
import sqlite3
import subprocess
import sys
import time
import urllib.request
import zlib
from pathlib import Path


def execute(req):
    assert socket.gethostname() in ("flashpoint-lab", "flashpoint-lab-b") and not any(
        Path("/sys/class/net").glob("en*")
    )
    os.umask(0o077)
    nonce = req["nonce"]
    assert re.fullmatch("[a-f0-9]{20}", nonce)
    d = Path("/opt/fp") / ("wave-" + nonce)
    exe = Path(__file__).resolve().parent / "flashpoint"
    op = req["op"]

    def call(port, data=None):
        path = "capacity" if data is None else op
        r = urllib.request.Request(
            f"http://127.0.0.1:{port}/v2/{path}",
            data=data,
            headers={
                "Content-Type": "application/json",
                "Authorization": "Bearer " + req["token"],
            },
        )
        with urllib.request.urlopen(r, timeout=180) as response:
            return json.loads(response.read())

    if op == "start":
        assert hashlib.sha256(exe.read_bytes()).hexdigest() == req["digest"]
        d.mkdir(mode=0o700)
        t = time.monotonic()
        env = {
            "PATH": "/usr/bin:/bin",
            "FP_TOKEN": req["token"],
            "FP_RUNNER_ID": req["id"],
            "FP_PORT": "0",
            "FP_WASM": str(exe.parent / "square.wat"),
            "FP_SLOTS": str(req["slots"]),
        }
        if req.get("image"):
            env.update(
                FP_SOCKET="/var/run/docker.sock",
                FP_IMAGE=req["image"],
                FP_WARM=str(req["slots"]),
                **(
                    dict(
                        FP_WARM_MAX="32",
                        FP_PIPELINE="1",
                        FP_ADAPTIVE_CREATE="1",
                        FP_WASM_READY="2",
                    )
                    if req.get("ignite")
                    else {}
                ),
            )
        with open(d / "server.log", "x") as log:
            p = subprocess.Popen(
                [str(exe), "serve", str(d / "ledger")],
                env=env,
                stdin=subprocess.DEVNULL,
                stdout=subprocess.DEVNULL,
                stderr=log,
                start_new_session=True,
            )
        try:
            for _ in range(2000):
                match = re.search(
                    r"listening 127.0.0.1:(\d+)", (d / "server.log").read_text()
                )
                if match:
                    break
                assert p.poll() is None
                time.sleep(0.01)
            assert match
            port = int(match[1])
            info = call(port)
            assert info["runner"] == req["id"] and "wasm" in info["kinds"]
            (d / "owner").write_text(json.dumps([p.pid, port]))
            return {"ready_s": time.monotonic() - t, "capacity": info}
        except BaseException:
            p.terminate()
            p.wait(timeout=10)
            raise
    pid, port = json.loads((d / "owner").read_text())
    proc = Path("/proc") / str(pid)
    assert (proc / "exe").resolve() == exe and str(d / "ledger").encode() in (
        proc / "cmdline"
    ).read_bytes().split(b"\0")
    if op == "capacity":
        return call(port)
    if op == "warm":
        obj = json.loads(zlib.decompress(base64.b64decode(req["body"])))
        if (
            not req.get("ignite")
            or set(obj) != {"target"}
            or type(obj["target"]) is not int
            or not 0 <= obj["target"] <= 32
        ):
            raise ValueError("invalid lab target")
        return call(port, json.dumps(obj).encode())
    if op == "waves":
        data = zlib.decompress(base64.b64decode(req["body"]))
        assert all(
            (set(m) == {"id", "wasm"} and type(m["wasm"]) is int)
            or (
                req.get("image")
                and set(m) == {"id", "warm_only", "argv"}
                and m["warm_only"] is True
                and m["argv"][0] == "/bin/echo"
                and len(m["argv"]) == 2
                and m["argv"][1].isdigit()
            )
            for m in json.loads(data)
        )
        return call(port, data)
    assert op == "stop"
    t = time.monotonic()
    ticks = (proc / "stat").read_text().split()
    cpu_s = sum(map(int, ticks[13:15])) / os.sysconf("SC_CLK_TCK")
    rss = int(re.search(r"VmHWM:\s+(\d+)", (proc / "status").read_text())[1])
    os.kill(pid, signal.SIGTERM)
    for _ in range(3000):
        if not (proc / "exe").exists():
            break
        time.sleep(0.01)
    assert not (proc / "exe").exists()
    with socket.socket() as s:
        assert s.connect_ex(("127.0.0.1", port)) != 0
    drain = time.monotonic() - t
    db = sqlite3.connect(f"file:{d}/ledger?mode=ro", uri=True)
    assert db.execute("pragma integrity_check").fetchone() == ("ok",)
    rows = []
    for key, a, r in db.execute("select id,attempt,result from missions order by id"):
        v = json.loads(r)
        assert v["ok"] and v["id"] == key and v["attempt"] == a
        rows.append([key, a, v["output"]])
    return {
        "cpu_s": cpu_s,
        "peak_kib": rss,
        "cleanup_s": drain,
        "ledger_bytes": (d / "ledger").stat().st_size,
        "count": len(rows),
        "digest": hashlib.sha256(json.dumps(rows).encode()).hexdigest(),
    }


if __name__ == "__main__":
    result = execute(json.load(sys.stdin))
    print(
        base64.b64encode(
            zlib.compress(json.dumps(result, separators=(",", ":")).encode())
        ).decode()
    )
