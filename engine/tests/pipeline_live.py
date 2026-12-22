"""Desktop Docker pipeline + adaptive gate and refill. Only the fresh scope is inspected. No pulls."""

import json, os, secrets, subprocess as sp, tempfile, time, urllib.request, uuid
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
N = 5


def trial(exe):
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
            FP_WARM_CONCURRENCY="3", FP_START_CONCURRENCY="1",
            FP_PIPELINE="1", FP_ADAPTIVE_CREATE="1", FP_WARM_GATE="2",
        )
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
            assert 2 <= first <= N, first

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

            def full():
                while ready() != N:
                    assert time.monotonic() - t < 40
                    time.sleep(.02)

            full()
            initial = ids()
            assert len(initial) == N
            used = {echo(1), echo(2)}
            assert len(used) == 2 and used <= initial
            full()
            stock = ids()
            assert len(stock) == N and not stock & used
            print(scope, 'listen_s', listen, 'first', first, 'fresh missions', len(used), 'refilled', len(stock))
            assert echo(3) in stock
        finally:
            p.terminate()
            assert p.wait(timeout=60) == 0
            assert not ids()
            print('scope empty')


trial(os.getenv('FP_TEST_BIN', 'target/debug/flashpoint'))
