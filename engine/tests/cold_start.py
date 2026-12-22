"""Desktop Docker A/B. Only the fresh scope is inspected. No pulls."""

import json, os, secrets, subprocess as sp, tempfile, time, urllib.request, uuid, statistics, sys
from pathlib import Path


def docker(*args):
    return sp.check_output(
        ["docker", "--context", "desktop-linux", *args], text=True
    ).strip()


sock = docker(
    "context", "inspect", "desktop-linux", "--format", "{{.Endpoints.docker.Host}}"
)
assert sock.startswith("unix:///")
image = docker("image", "inspect", "alpine:3.22", "--format", "{{.Id}}")
http = urllib.request.build_opener(urllib.request.ProxyHandler({}))
N = 16


def trial(exe, gate):
    with tempfile.TemporaryDirectory() as tmp:
        scope = str(uuid.uuid4())
        db = tmp + "/jobs"
        Path(db + ".fp-pool").write_text(scope)

        def ids():
            return set(
                docker(
                    "ps",
                    "-aq",
                    "--no-trunc",
                    "--filter",
                    "label=fp.pool.scope=" + scope,
                ).split()
            )

        assert not ids()
        token = secrets.token_hex(32)
        env = dict(
            FP_SOCKET=sock[7:],
            FP_TOKEN=token,
            FP_IMAGE=image,
            FP_PORT="0",
            FP_WARM=str(N),
            FP_WARM_CONCURRENCY="4",
        )
        if gate:
            env["FP_WARM_GATE"] = "1"
        t = time.monotonic()
        p = sp.Popen([exe, "serve", db], env=env, stderr=sp.PIPE, text=True)
        try:
            address = p.stderr.readline().split()[1]
            listen = time.monotonic() - t

            def call(path, data=None):
                req = urllib.request.Request(
                    "http://" + address + "/v2/" + path,
                    data=None if data is None else json.dumps(data).encode(),
                    headers={
                        "Authorization": "Bearer " + token,
                        "Content-Type": "application/json",
                    },
                )
                with http.open(req, timeout=20) as r:
                    return json.load(r)

            def ready():
                return call("capacity")["ready"]["docker"]

            first = ready()
            assert 1 <= first < N if gate else first == N, first

            def echo(i):
                v = call(
                    "waves",
                    [
                        dict(
                            id="echo" + str(i),
                            argv=["/bin/echo", "cold"],
                            warm_only=True,
                        )
                    ],
                )["results"][0]["output"]
                assert v["warm"] and v["stdout"] == "cold\n"
                return v["container"]

            if gate:
                cid = echo(1)
                done = time.monotonic() - t
            while ready() != N:
                assert time.monotonic() - t < 40
                time.sleep(0.01)
            full = time.monotonic() - t
            if not gate:
                cid = echo(1)
                done = time.monotonic() - t
            assert echo(2) != cid
            print(exe, gate, first, listen, done, full, flush=True)
            return [listen, done, full]
        finally:
            p.terminate()
            assert p.wait(timeout=60) == 0
            assert not ids()


new = os.environ.get("FP_TEST_BIN", "target/release/flashpoint")
if len(sys.argv) == 1:
    trial(new, True)
else:
    groups = {}
    for order in [
        ("base", "fixed", "early"),
        ("early", "base", "fixed"),
        ("fixed", "early", "base"),
    ]:
        for mode in order:
            groups.setdefault(mode, []).append(
                trial(sys.argv[1] if mode == "base" else new, mode == "early")
            )
    print(
        json.dumps(
            {k: list(map(statistics.median, zip(*v))) for k, v in groups.items()}
        )
    )
