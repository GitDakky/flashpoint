"""Synthetic acceptance on an isolated Linux VM with idle Docker. Run from engine/."""

import os, sys, json, time, tempfile, subprocess as sp, secrets, sqlite3, shutil
from pathlib import Path

sys.path.insert(0, str(Path("tests").resolve()))
from tls import Transport

os.umask(0o077)
exe = str(Path(os.environ["FP_TEST_BIN"]).resolve())
image = os.environ["FP_IMAGE"]
n = int(sys.argv[1])
assert n in (8, 32, 64, 1000, 1500, 2000)
assert set(os.listdir("/sys/class/net")) <= {"lo", "docker0"}
assert not sp.check_output(["docker", "ps", "-aq"]).strip()
assert shutil.disk_usage(".").free > 25 * 1024**3


def mem():
    return (
        int(
            next(
                l
                for l in Path("/proc/meminfo").read_text().splitlines()
                if l.startswith("MemAvailable:")
            ).split()[1]
        )
        // 1024
    )


assert mem() > (29000 if n >= 1000 else 2200)
cert = Transport()
cert.setUp()
d = Path(tempfile.mkdtemp(dir=".", prefix="accept-")).resolve()
print("evidence", d, flush=True)
servers = []
peers = []
attempts = set()
seen = set()
receipts = {}
start = time.monotonic
client = dict(cert.client, FP_TRACE=str(d / "trace"), FP_WARM_TIMEOUT_SECS="950")
manifest = d / "manifest"
policy = d / "policy"
policy.write_text(json.dumps({"score": [{"runtime": "wasm", "us": 10}]}))


def invoke(mode, *args, jobs=None):
    p = sp.run(
        [exe, mode, "@" + str(manifest), *args],
        input=json.dumps(jobs),
        text=True,
        capture_output=True,
        timeout=1020,
        env=client,
    )
    assert p.returncode == 0, p.stderr[-250:]
    v = json.loads(p.stdout)
    assert v["ok"]
    return v


def verify(v, expected):
    for shard in v["shards"]:
        for row in shard["wave"]["results"]:
            key = row["id"]
            out = row["output"]
            a = row["attempt"]
            assert a not in attempts and row["ok"]
            attempts.add(a)
            i = expected.pop(key)
            if isinstance(out, dict):
                assert (
                    out["warm"]
                    and out["stdout"] == str(i) + "\n"
                    and out["container"] not in seen
                )
                seen.add(out["container"])
            else:
                assert out == i * i
            receipts[key] = a
    assert not expected


try:
    for i in range(2):
        name = "r" + str(i)
        token = secrets.token_hex(32)
        client[name] = token
        env = dict(
            cert.server,
            FP_WASM=str(Path("examples/square.wat").resolve()),
            FP_TOKEN=token,
            FP_RUNNER_ID=name,
            FP_IMAGE=image,
            FP_SOCKET="/var/run/docker.sock",
            FP_PORT="0",
            FP_WARM_MAX=str(n // 2),
            FP_WARM_CONCURRENCY="6",
            FP_SLOTS="6",
            FP_SECONDS="45",
            FP_ASYNC_CLEANUP="1",
            FP_CLEANUP_SLOTS="6",
        )
        if os.getenv("LAB_IGNITE") == "1":
            env.update(FP_PIPELINE="1", FP_ADAPTIVE_CREATE="1", FP_WASM_READY="6")
        p = sp.Popen([exe, "serve", str(d / name)], env=env, text=True, stderr=sp.PIPE)
        servers.append(p)
        line = p.stderr.readline()
        assert line.startswith("listening "), line[:140]
        peers.append(dict(id=name, token_env=name, url="https://" + line.split()[1]))
    manifest.write_text(json.dumps(peers))
    t = start()
    v = invoke("warm", str(n))
    ready = start() - t

    def stock():
        return set(
            sp.check_output(["docker", "ps", "-q", "--no-trunc"], text=True).split()
        )

    ids = stock()
    time.sleep(1)
    assert len(ids) == n and stock() == ids and v["ready"] == n
    print(json.dumps(dict(resident=n, ready_s=ready, mem=mem())), flush=True)
    assert mem() > (8192 if n >= 1000 else 1280)
    jobs = [
        dict(id=f"d{i}", argv=["/bin/echo", str(i)], warm_only=True) for i in range(n)
    ]
    t = start()
    v = invoke("fleet", jobs=jobs)
    elapsed = start() - t
    verify(v, {f"d{i}": i for i in range(n)})
    assert seen == ids
    invoke("warm", "0")
    print(json.dumps(dict(echoed=len(seen), elapsed_s=elapsed)), flush=True)
    client["FP_STEAL_CHUNK"] = "512"
    v = invoke(
        "select",
        str(policy),
        jobs=[dict(id=f"s{i}", operation="score", input=i) for i in range(10000)],
    )
    verify(v, {f"s{i}": i for i in range(10000)})
    assert set(v["selection"].values()) == {"wasm"}
    print("selected", len(v["selection"]), v["wall_us"], flush=True)
    with sp.Popen(
        [exe, "fleet-stream", "@" + str(manifest)],
        stdin=sp.PIPE,
        stdout=sp.PIPE,
        text=True,
        env=client,
    ) as p:
        try:
            for j in range(3):
                expected = {f"w{j}-{i}": i for i in range(10000)}
                payload = json.dumps([dict(id=k, wasm=i) for k, i in expected.items()])
                t = start()
                p.stdin.write(payload + "\n")
                p.stdin.flush()
                v = json.loads(p.stdout.readline())
                elapsed = start() - t
                assert v["ok"] and v["dynamic"]
                verify(v, expected)
                print(
                    json.dumps(dict(wasm=10000, wall_s=elapsed, stolen=v["stolen"])),
                    flush=True,
                )
        finally:
            p.stdin.close()
finally:
    for p in servers:
        p.terminate()
    for p in servers:
        assert p.wait(timeout=600) == 0
    cert.doCleanups()
assert not sp.check_output(["docker", "ps", "-aq"]).strip()
for peer in peers:
    with sqlite3.connect(d / peer["id"]) as db:
        assert db.execute("pragma integrity_check").fetchone() == ("ok",)
        for key, a, res in db.execute("select id,attempt,result from missions"):
            assert receipts.pop(key) == a and json.loads(res)["ok"]
assert not receipts and len(attempts) == 40000 + n
print("verified", len(attempts), "clean")
