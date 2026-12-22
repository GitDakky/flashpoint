"""Publish a complete checked QGA result without exposing a partial destination."""

import json, os, sys, tempfile
from pathlib import Path


def publish(path, value):
    with tempfile.NamedTemporaryFile(dir=path.parent, mode="w") as f:
        json.dump(value, f, allow_nan=False)
        f.write("\n")
        f.flush()
        os.fsync(f.fileno())
        os.link(f.name, path)


if __name__ == "__main__":
    dest = Path(sys.argv[1])
    reply = json.load(sys.stdin)
    if (
        reply.get("exited") != 1
        or reply.get("exitcode") != 0
        or reply.get("out-truncated")
        or reply.get("err-truncated")
        or not reply.get("out-data", "").strip()
    ):
        sys.exit(
            "Incomplete or failed guest response; check original guest before retrying"
        )
    publish(dest, reply)
