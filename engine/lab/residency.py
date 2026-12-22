"""Dedicated offline lab only. Count actual running containers, not submitted jobs."""

import json
import os
import secrets
import selectors
import shutil
import signal
import subprocess as sp
import sys
import tempfile
import sqlite3
import time
import urllib.request
from pathlib import Path


def cmd(*args):
    return sp.check_output(args, timeout=30, text=True).strip()


def available():
    return (
        int(
            next(
                s
                for s in Path("/proc/meminfo").read_text().splitlines()
                if s.startswith("MemAvailable:")
            ).split()[1]
        )
        // 1024
    )


assert os.uname().nodename == "flashpoint-lab" and set(
    os.listdir("/sys/class/net")
) <= {"lo", "docker0"}
os.chdir("/opt/fp")
n = int(sys.argv[1])
assert n in (8, 100, 500, 1000)
assert (
    available() > 16000
    and shutil.disk_usage(".").free > 25 * 1024**3
    and not cmd("docker", "ps", "-aq")
)
image = os.environ["FP_IMAGE"]
token = secrets.token_hex(32)


def benchmark():
    d = tempfile.mkdtemp(prefix="residency-", dir="/opt/fp")
    print("evidence", d, flush=True)
    db = d + "/bench.db"
    env = dict(
        FP_WARM=str(n),
        FP_SLOTS="12",
        FP_PORT="0",
        FP_IMAGE=image,
        FP_SOCKET="/var/run/docker.sock",
        FP_TOKEN=token,
        FP_SECONDS="30",
    )
    env.update(
        {
            k: v
            for k, v in os.environ.items()
            if k.startswith(
                ("FP_WARM_", "FP_CLEANUP", "FP_ASYNC", "FP_REFILL", "FP_CREATE")
            )
        }
    )
    st = time.monotonic()
    p = sp.Popen(
        ["target/release/flashpoint", "serve", db], env=env, stderr=sp.PIPE, text=True
    )
    sel = selectors.DefaultSelector()
    sel.register(p.stderr, selectors.EVENT_READ)
    try:
        while True:
            assert (
                time.monotonic() - st < 600 and available() > 8192 and p.poll() is None
            ), "startup or reserve"
            if sel.select(2):
                line = p.stderr.readline().strip()
                if line.startswith("listening "):
                    break
                if line:
                    print(line[:240], flush=True)
        start = time.monotonic() - st
        scope = Path(db + ".fp-pool").read_text().strip()

        def running():
            return set(
                cmd(
                    "docker",
                    "ps",
                    "--no-trunc",
                    "-q",
                    "--filter",
                    "label=fp.pool.scope=" + scope,
                    "--filter",
                    "status=running",
                ).split()
            )

        stock = running()
        assert len(stock) == n, (len(stock), n)
        time.sleep(1)
        assert stock == running()
        mem = available()
        print(
            json.dumps(dict(resident=n, ready_s=round(start, 4), available_mib=mem)),
            flush=True,
        )
        req = urllib.request.Request(
            "http://" + line.split()[1] + "/v2/waves",
            json.dumps(
                [{"id": f"r{i}", "argv": ["/bin/echo", f"r{i}"]} for i in range(n)]
            ).encode(),
            {"Authorization": "Bearer " + token, "Content-Type": "application/json"},
        )
        t = time.monotonic()
        result = json.load(urllib.request.urlopen(req, timeout=500))
        wall = time.monotonic() - t
        rows = result["results"]
        assert (
            result["ok"]
            and len(rows) == n
            and {v["output"]["container"] for v in rows} == stock
            and {v["id"]: v["output"]["stdout"].strip() for v in rows}
            == {f"r{i}": f"r{i}" for i in range(n)}
        )
        print(
            json.dumps(
                dict(
                    echoed=n,
                    wall_s=round(wall, 4),
                    dispatch_p50_ms=sorted(v["output"]["start_us"] for v in rows)[
                        n // 2
                    ]
                    / 1000,
                )
            ),
            flush=True,
        )
    finally:
        if p.poll() is None:
            p.send_signal(signal.SIGINT)
            p.wait(timeout=500)
        assert p.returncode == 0 and not cmd("docker", "ps", "-aq"), (
            "inspect dedicated VM"
        )
        print("clean", flush=True)
    with sqlite3.connect(db) as conn:
        assert conn.execute("pragma integrity_check").fetchone()[0] == "ok"
        completed = conn.execute(
            "select count(*) from fp_cleanup where state='done'"
        ).fetchone()[0]
        if env.get("FP_ASYNC_CLEANUP") == "1":
            assert completed == n, completed
        print(
            json.dumps(
                dict(cleanup_done=completed, total_s=round(time.monotonic() - st, 4))
            ),
            flush=True,
        )


benchmark()
