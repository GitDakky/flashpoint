"""Persistent SSH side of the offline lab transport. No external listener."""

import json, subprocess, sys, re

vm, folder = sys.argv[1:]
assert vm.isdecimal() and re.fullmatch("/opt/fp/native-[0-9a-f]{12}", folder)
for line in sys.stdin.buffer:
    assert len(line) < 900000 and json.loads(line)["op"] in (
        "start",
        "capacity",
        "waves",
        "warm",
        "stop",
    )
    proc = subprocess.run(
        [
            "qm",
            "guest",
            "exec",
            vm,
            "--timeout",
            "150",
            "--pass-stdin",
            "1",
            "--",
            "python3",
            folder + "/guest_wave.py",
        ],
        input=line,
        capture_output=True,
        timeout=165,
        check=True,
    )
    data = json.loads(proc.stdout)
    if data.get("exitcode") != 0 or data.get("out-truncated"):
        raise RuntimeError(data.get("err-data", "")[-350:])
    print(data["out-data"].strip(), flush=True)
