"""Run from engine/ with the two offline lab guests and persistent SSH/QGA."""

import base64, concurrent.futures, hashlib, http.server, json, os, secrets, subprocess, threading, time, zlib, signal
from pathlib import Path

raw = Path("target/x86_64-unknown-linux-musl/release/flashpoint").read_bytes()
os.environ["LAB_SHA"] = hashlib.sha256(raw).hexdigest()
import dual
from dual import nonce

import shlex

home = Path(os.environ["PROOF"]) / nonce
home.mkdir(mode=0o700)
print(home, flush=True)


class Proxy(dual.Tunnel):
    protocol_version = "HTTP/1.1"


class Runner:
    def __init__(self, b):
        suffix = "_B" if b else ""
        vm = int(os.environ["LAB_B" if b else "LAB_A"])
        node = os.environ["LAB_NODE" + suffix]
        name = "flashpoint-lab" + ("-b" if b else "")
        assert node.replace("-", "").isalnum()
        self.peer = (vm, name, 2 if b else 6, secrets.token_hex(32))
        self.rows = []
        self.posts = 0
        self.lock = threading.Lock()
        guard = f"""set -e; test "$(hostname -s)" = {node}; qm config {vm} | python3 -c 'import sys;c=sys.stdin.read().splitlines();assert "name: {name}" in c and not any(s.startswith("net") for s in c)'; """
        ssh = [
            "ssh",
            "-T",
            "-oBatchMode=yes",
            "-oStrictHostKeyChecking=yes",
            os.environ["LAB_SSH" + suffix],
        ]
        relay = shlex.join(
            [
                "python3",
                "-u",
                "-c",
                Path("lab/hot_guest.py").read_text(),
                str(vm),
                dual.folder,
            ]
        )
        self.pipe = subprocess.Popen(
            ssh + [guard + relay], stdin=subprocess.PIPE, stdout=subprocess.PIPE
        )
        self.req = dict(
            id=name,
            nonce=nonce,
            token=self.peer[3],
            slots=self.peer[2],
            digest=os.environ["LAB_SHA"],
            ignite=ignite,
            image=None if compare else os.environ["LAB_IMAGE"],
        )
        self.start = self.relay(self.peer, "start")
        print(name, self.start, flush=True)
        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Proxy)
        self.server.peer = self.peer
        self.server.relay = self.relay
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        key = f"KEY_{vm}"
        os.environ[key] = self.peer[3]
        self.endpoint = dict(
            id=name, token_env=key, url=f"http://127.0.0.1:{self.server.server_port}"
        )

    def relay(self, peer, op, body=b""):
        with self.lock:
            if op == "waves":
                self.posts += 1
            if baseline and op != "stop":
                return dual.guest(peer, op, body)
            data = dict(
                self.req, op=op, body=base64.b64encode(zlib.compress(body)).decode()
            )
            self.pipe.stdin.write(json.dumps(data).encode() + b"\n")
            self.pipe.stdin.flush()
            reply = self.pipe.stdout.readline()
            assert reply
            return json.loads(zlib.decompress(base64.b64decode(reply)))

    def close(self):
        self.server.shutdown()
        self.server.server_close()
        result = self.relay(self.peer, "stop")
        self.pipe.stdin.close()
        self.pipe.wait(timeout=15)
        print(self.peer[1], result, flush=True)
        (home / self.peer[1]).write_text(json.dumps(result))
        assert (
            result["count"] == len(self.rows)
            and result["digest"]
            == hashlib.sha256(json.dumps(sorted(self.rows)).encode()).hexdigest()
        )


def wave(tag, n, hot=False, reject=False, adaptive=False):
    jobs = [
        dict(
            id=tag + str(i), **({"argv": ["/bin/echo", str(i)]} if hot else {"wasm": i})
        )
        for i in range(n)
    ]
    p = clients["adaptive" if adaptive else hot]
    data = json.dumps(jobs) + "\n"
    t = time.monotonic()
    p.stdin.write(data)
    p.stdin.flush()
    line = p.stdout.readline()
    wall = time.monotonic() - t
    v = json.loads(line)
    if reject:
        assert (
            not v["ok"]
            and "nothing dispatched" in v["error"]
            and all(r.posts == 0 for r in runners)
        )
        print("refused before POST", flush=True)
        return
    assert v["ok"] and len(v["shards"]) >= 2, str(v)[:300]
    ids = {m["id"] for m in jobs}
    counts = {}
    for s in v["shards"]:
        r = by_name[s["runner"]]
        counts[s["runner"]] = counts.get(s["runner"], 0) + len(s["wave"]["results"])
        for row in s["wave"]["results"]:
            key = row["id"]
            ids.remove(key)
            i = int(key[len(tag) :])
            o = row["output"]
            r.rows.append([key, row["attempt"], o])
            assert row["attempt"] not in attempts
            attempts.add(row["attempt"])
            if hot:
                assert (
                    o["warm"]
                    and o["stdout"] == str(i) + "\n"
                    and o["container"] not in seen
                )
                seen.add(o["container"])
            else:
                assert o == i * i
    assert not ids
    from result import publish

    publish(home / (tag + str(n) + ".json"), v)
    report = dict(
        tag=tag,
        n=n,
        wall_s=wall,
        stolen=v["stolen"],
        probe_us=v["probe_us"],
        counts=counts,
    )
    print(report, flush=True)
    with (home / "summary.jsonl").open("a") as f:
        print(json.dumps(report), file=f)


compare = os.environ.get("LAB_COMPARE") == "1"
ignite = os.getenv("LAB_IGNITE") == "1"
assert not (ignite and compare)
baseline = False
clients = {}
runners = []
seen = set()
attempts = set()
signal.alarm(850)
try:
    with concurrent.futures.ThreadPoolExecutor(2) as pool:
        futures = [pool.submit(Runner, b) for b in (False, True)]
        concurrent.futures.wait(futures)
        runners = [f.result() for f in futures if not f.exception()]
        for f in futures:
            f.result()
    by_name = {r.peer[1]: r for r in runners}
    path = home / "manifest"
    path.write_text(json.dumps([r.endpoint for r in runners]))
    for hot in [False, "adaptive"] if compare else [True, False]:
        clients[hot] = subprocess.Popen(
            [
                dual.exe,
                "hot-stream" if hot is True else "fleet-stream",
                "@" + str(path),
            ],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            env=dict(
                os.environ,
                FP_TRACE=str(home / "trace.jsonl"),
                FP_STEAL_CHUNK=os.getenv("LAB_STEAL", "0")
                if hot == "adaptive"
                else "0",
                FP_ADAPTIVE="1" if hot == "adaptive" else "0",
            ),
            text=True,
        )
    if ignite:
        for i in range(3):
            for _ in range(20):
                if all(
                    r.relay(r.peer, "capacity")["ready"]["docker"] == r.peer[2]
                    for r in runners
                ):
                    break
                time.sleep(0.25)
            wave(f"history{i}-", 8, True)

        def resize(n):
            return json.loads(
                subprocess.check_output(
                    [dual.exe, "warm", "@" + str(path), str(n)], timeout=100
                )
            )

        assert resize(0)["ready"] == 0
        rates = home / "rates"
        rates.write_text(json.dumps({r.peer[1]: r.peer[2] for r in runners}))
        args = [
            dual.exe,
            "ignite",
            "@" + str(path),
            str(home / "trace.jsonl"),
            "8",
            str(rates),
        ]
        preview = json.loads(subprocess.check_output(args, timeout=60))
        assert sum(h["cold"] for h in preview["runners"]) == 8
        t = time.monotonic()
        filled = json.loads(subprocess.check_output(args + ["--apply"], timeout=100))
        print("distributed fill", time.monotonic() - t, filled, flush=True)
        assert filled["ready"] == 8 and all(h["ready"] > 0 for h in filled["runners"])
        wave("predicted-", 8, True)
        assert resize(0)["ready"] == 0
    elif compare:
        wave("learn-", 2048, adaptive=True)
        for i, mode in enumerate([False, True, True, False, False, True]):
            wave(
                ("adaptive" if mode else "static") + str(i) + "-", 10000, adaptive=mode
            )
    else:
        wave("a", 9, True, True)
        for tag in ("a", "b"):
            for _ in range(60):
                if all(
                    r.relay(r.peer, "capacity")["ready"]["docker"] == r.peer[2]
                    for r in runners
                ):
                    break
                time.sleep(0.2)
            wave(tag, 8, True)
        wave("small", 30)
        for i in range(3):
            wave(f"fast{i}-", 10000)
        baseline = True
        wave("qga-", 10000)
finally:
    for p in clients.values():
        p.stdin.close()
        p.wait(timeout=10)
    with concurrent.futures.ThreadPoolExecutor(2) as pool:
        list(pool.map(lambda r: r.close(), runners))
print("verified", len(attempts), len(seen))
