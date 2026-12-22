"""Real native adapters. Run only on an otherwise idle offline lab VM."""

import json
import os
import resource
import secrets
import signal
import socket
import sqlite3
import subprocess
import sys
import tempfile
import time
import urllib.request
from pathlib import Path


def residue():
    assert not list(Path("/run").glob("fp-ctr-*"))
    assert not subprocess.run(
        ["pgrep", "-x", "bwrap"], capture_output=True, check=False
    ).stdout
    for kind in ("tasks", "containers"):
        assert not subprocess.check_output(
            ["ctr", "-n", "flashpoint-native", kind, "ls", "-q"]
        ).strip()


def run(kind, count):
    assert socket.gethostname() == "flashpoint-lab"
    assert kind in ("containerd", "process") and (
        count in (1, 100) or (kind == "process" and count == 10000)
    )
    assert {p.name for p in Path("/sys/class/net").iterdir()} <= {"lo", "docker0"}
    residue()
    root = Path(__file__).resolve().parent
    key = "FP_CTR_ROOTFS" if kind == "containerd" else "FP_LIGHT_ROOTFS"
    d = Path(tempfile.mkdtemp(prefix=kind + "-", dir="/opt/fp"))
    token = secrets.token_hex(32)
    env = {
        "PATH": "/usr/bin:/bin",
        "FP_TOKEN": token,
        "FP_PORT": "0",
        "FP_SLOTS": "6",
        key: os.environ[key],
    }
    begin = time.monotonic()
    p = subprocess.Popen(
        [str(root / "flashpoint"), "serve", str(d / "ledger")],
        env=env,
        stderr=subprocess.PIPE,
        text=True,
    )

    def fetch(route, data=None):
        req = urllib.request.Request(
            f"http://127.0.0.1:{port}/v2/{route}",
            data=data,
            headers={
                "Authorization": "Bearer " + token,
                "Content-Type": "application/json",
            },
        )
        with urllib.request.urlopen(req, timeout=300) as r:
            return json.load(r)

    try:
        port = int(p.stderr.readline().strip().split(":")[-1])
        assert kind in fetch("capacity")["kinds"]
        ready = time.monotonic() - begin
        jobs = [{"id": f"j{i}", kind: ["/bin/echo", str(i)]} for i in range(count)]
        body = json.dumps(jobs).encode()
        start = time.monotonic()
        r = fetch("waves", body)
        wall = time.monotonic() - start
        (d / "result.json").write_text(json.dumps(r))
        assert r["ok"], next(row for row in r["results"] if not row["ok"])
        assert len(r["results"]) == count
        if count == 1:
            checks = fetch(
                "waves",
                json.dumps(
                    [
                        {"id": "uid", kind: ["/bin/busybox", "id", "-u"]},
                        {"id": "bad", kind: ["/bin/busybox", "false"]},
                        {"id": "literal", kind: ["/bin/echo", "$(id)"]},
                    ]
                ).encode(),
            )
            probes = {v["id"]: v for v in checks["results"]}
            assert (
                probes["uid"]["output"]["stdout"] == "65534\n"
                and not probes["bad"]["ok"]
                and probes["literal"]["output"]["stdout"] == "$(id)\n"
            ), probes
    finally:
        t = time.monotonic()
        p.send_signal(signal.SIGTERM)
        assert p.wait(timeout=45) == 0
        drain = time.monotonic() - t
    residue()
    cpu = resource.getrusage(resource.RUSAGE_CHILDREN)
    db = sqlite3.connect(f"file:{d}/ledger?mode=ro", uri=True)
    assert db.execute("pragma integrity_check").fetchone() == ("ok",)
    saved = {
        k: json.loads(v)
        for k, v in db.execute(
            "select id,result from missions where wave=?", (r["wave"],)
        )
    }
    assert len(saved) == count and len({row["id"] for row in r["results"]}) == count
    for row in r["results"]:
        complete = saved[row["id"]].copy()
        if row.get("lookup_required"):
            complete.pop("output")
            complete["lookup_required"] = True
        assert row == complete
    assert len({v["attempt"] for v in saved.values()}) == count
    if kind == "containerd":
        assert len({v["output"]["container"] for v in saved.values()}) == count
    for job in jobs:
        assert saved[job["id"]]["output"]["stdout"] == job[kind][1] + "\n"
    report = {
        "kind": kind,
        "count": count,
        "verified": True,
        "ready_s": ready,
        "wave_s": wall,
        "engine_us": r["elapsed_us"],
        "drain_s": drain,
        "child_cpu_s": cpu.ru_utime + cpu.ru_stime,
        "peak_child_kib": cpu.ru_maxrss,
        "evidence": str(d),
    }
    (d / "report.json").write_text(json.dumps(report))
    print(json.dumps(report))


if __name__ == "__main__":
    run(sys.argv[1], int(sys.argv[2]))
