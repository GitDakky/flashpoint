"""Two real single-use pools, no cold overflow permitted."""

import json, os, subprocess, tempfile, secrets, time, urllib.request
from pathlib import Path

exe = os.environ.get("FP_TEST_BIN", "target/debug/flashpoint")
servers = []
with tempfile.TemporaryDirectory() as home:
    endpoints = []
    env = os.environ.copy()
    p = None
    try:
        for i, n in enumerate([1, 2]):
            runner = f"hot{i}"
            key = f"FP_TEST_KEY_{i}"
            env[key] = secrets.token_hex(32)
            s = subprocess.Popen(
                [exe, "serve", home + "/" + runner],
                env=env
                | {
                    "FP_PORT": "0",
                    "FP_TOKEN": env[key],
                    "FP_RUNNER_ID": runner,
                    "FP_WARM": str(n),
                    "FP_SLOTS": "2",
                },
                stderr=subprocess.PIPE,
                text=True,
            )
            servers.append(s)
            line = s.stderr.readline()
            assert line.startswith("listening"), line
            endpoints.append(
                {"id": runner, "token_env": key, "url": "http://" + line.split()[1]}
            )

        def ready(e):
            req = urllib.request.Request(
                e["url"] + "/v2/capacity",
                headers={"Authorization": "Bearer " + env[e["token_env"]]},
            )
            with urllib.request.urlopen(req, timeout=5) as r:
                return json.load(r)["ready"]["docker"]

        assert list(map(ready, endpoints)) == [1, 2]
        path = Path(home) / "peers"
        path.write_text(json.dumps(endpoints))
        p = subprocess.Popen(
            [exe, "hot-stream", "@" + str(path)],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            text=True,
            env=env,
        )

        def submit(prefix, n):
            print(
                json.dumps(
                    [
                        {"id": prefix + str(i), "argv": ["/bin/echo", str(i)]}
                        for i in range(n)
                    ]
                ),
                file=p.stdin,
                flush=True,
            )
            return json.loads(p.stdout.readline())

        assert not submit("a", 4)["ok"]
        seen = set()
        for prefix in ["a", "b"]:
            for _ in range(150):
                if list(map(ready, endpoints)) == [1, 2]:
                    break
                time.sleep(0.1)
            wave = submit(prefix, 3)
            assert wave["ok"] and len(wave["shards"]) == 2, wave
            for shard in wave["shards"]:
                for r in shard["wave"]["results"]:
                    out = r["output"]
                    assert out["warm"] and out["container"] not in seen
                    seen.add(out["container"])
        assert len(seen) == 6
        print(
            "oversubscription rejected before writes; both pools refilled; six distinct warm containers"
        )
    finally:
        if p:
            p.stdin.close()
            p.wait(timeout=10)
        for s in servers:
            s.terminate()
            s.wait(timeout=30)
