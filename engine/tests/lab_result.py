import json, subprocess, sys, tempfile
from pathlib import Path

with tempfile.TemporaryDirectory() as d:
    p = Path(d) / "result.json"

    def start():
        return subprocess.Popen(
            [sys.executable, "lab/result.py", str(p)],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        )

    for raw in [
        b"",
        b"{",
        b'{"exitcode":1,"exited":1}',
        b'{"exitcode":0,"out-truncated":1,"exited":1}',
        b'{"pid":20}',
    ]:
        x = start()
        x.communicate(raw)
        assert x.returncode and not p.exists()
    x = start()
    x.stdin.write(b'{"exited":1,')
    x.stdin.flush()
    assert not p.exists()
    x.communicate(b'"exitcode":0,"out-data":"ok"}')
    assert x.returncode == 0 and json.loads(p.read_bytes())["out-data"] == "ok"
    x = start()
    x.communicate(b'{"exitcode":0,"exited":1,"out-data":"new"}')
    assert x.returncode and json.loads(p.read_bytes())["out-data"] == "ok"
    print("partial, failed, truncated, pending, atomic publish and no overwrite passed")
