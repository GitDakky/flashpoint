"""Run native Linux executable on a Linux host or inside an offline arm64 Linux VM via Docker Desktop. Never mount the Docker socket in a container."""

import argparse
import json
import os
import platform
import statistics
import subprocess
import time
from pathlib import Path

os.chdir(Path(__file__).resolve().parents[1])
a = argparse.ArgumentParser()
a.add_argument("--desktop", action="store_true")
a.add_argument("--docker-count", type=int, default=0)
args = a.parse_args()
env = {k: v for k, v in os.environ.items() if not k.startswith("FP_")}
if args.desktop:
    assert not args.docker_count
    binary = Path("target/aarch64-unknown-linux-musl/release/flashpoint").resolve()
    module = Path("examples/square.wat").resolve()
    assert binary.is_file() and module.is_file()
    image = subprocess.check_output(
        ["docker", "image", "inspect", "alpine:3.22", "--format", "{{.Id}}"], text=True
    ).strip()
    cmd = [
        "docker",
        "run",
        "--pull=never",
        "--rm",
        "-i",
        "--read-only",
        "--user=65534:65534",
        "--network=none",
        "--cap-drop=ALL",
        "--security-opt=no-new-privileges",
        "--memory=512m",
        "--pids-limit=64",
        "--log-driver=none",
        "-v",
        f"{binary}:/fp:ro",
        "-v",
        f"{module}:/square.wat:ro",
        "-e",
        "FP_WASM=/square.wat",
        image,
        "/fp",
    ]
    print("Docker Desktop Linux arm64 guest, not bare metal")
else:
    assert platform.system() == "Linux"
    cmd = ["target/release/flashpoint"]
    env["FP_WASM"] = "examples/square.wat"
    print(platform.uname())


def wave(n, docker=False):
    jobs = [
        {"id": str(i), **({"argv": ["/bin/echo", str(i)]} if docker else {"wasm": i})}
        for i in range(n)
    ]
    st = time.monotonic()
    r = json.loads(
        subprocess.check_output(
            [*cmd, "run", ":memory:"],
            env=env,
            text=True,
            input=json.dumps(jobs),
            timeout=300,
        )
    )
    elapsed = time.monotonic() - st
    rows = r["results"]
    assert (
        r["ok"]
        and {v["id"] for v in rows} == {m["id"] for m in jobs}
        and len(rows) == len(set(v["attempt"] for v in rows)) == n
    )
    if docker:
        assert len({v["output"]["container"] for v in rows}) == n and all(
            v["output"]["stdout"].strip() == v["id"] for v in rows
        )
    else:
        assert all(v["output"] == int(v["id"]) ** 2 for v in rows)
    print(
        n,
        "docker" if docker else "wasm",
        "engine us",
        r["elapsed_us"],
        "wall seconds",
        round(elapsed, 4),
    )
    return r["elapsed_us"]


print("median engine us", statistics.median(wave(10000) for _ in range(3)))
if args.docker_count:
    assert 1 <= args.docker_count <= 1000
    for key in ("FP_IMAGE", "FP_SOCKET"):
        env[key] = os.environ[key]
    wave(args.docker_count, True)
