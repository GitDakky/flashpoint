"""Build a minimal Debian 12 Python initramfs and a fresh single-use Firecracker fixture. Only on a dedicated offline test VM as unprivileged fpvm."""

import http.client
import json
import os
import re
import socket
import subprocess
import tempfile
import time
from pathlib import Path

base = Path("/opt/fp")
os.umask(0o077)
assert os.getuid() != 0 and os.access("/dev/kvm", os.R_OK | os.W_OK)
root = Path(tempfile.mkdtemp(prefix="snap-", dir=Path.home()))
os.chdir(root)
print(root, flush=True)
seen = set()
with open("initrd", "wb") as out:

    def add(name, data=b"", mode=0o40755, major=0, minor=0):
        name = name.strip("/")
        if name in seen:
            return
        if "/" in name:
            add(name.rsplit("/", 1)[0])
        seen.add(name)
        raw = name.encode() + b"\0"
        out.write(
            b"070701"
            + "".join(
                "%08x" % v
                for v in (
                    len(seen),
                    mode,
                    0,
                    0,
                    1,
                    0,
                    len(data),
                    0,
                    0,
                    major,
                    minor,
                    len(raw),
                    0,
                )
            ).encode()
            + raw
        )
        out.write(b"\0" * (-out.tell() % 4))
        out.write(data)
        out.write(b"\0" * (-out.tell() % 4))

    def include(path):
        add(str(path), Path(path).read_bytes(), 0o100755)

    add("dev/console", b"", 0o20600, 5, 1)
    add("dev/null", b"", 0o20666, 1, 3)
    add(
        "init",
        b"#!/usr/bin/python3.11 -IS\n"
        + (base / "tests/firecracker_guest.py").read_bytes(),
        0o100755,
    )
    include("/usr/bin/python3.11")
    modules = list(Path("/usr/lib/python3.11").rglob("*.py"))
    libs = list(Path("/usr/lib/python3.11/lib-dynload").glob("*.so"))
    for f in modules + libs:
        include(f)
    for f in [
        "/usr/bin/python3.11",
        *[
            str(s)
            for s in libs
            if s.name.startswith(
                ("_socket.", "select.", "math.", "_json.", "_struct.", "array.")
            )
        ],
    ]:
        for path in re.findall(
            r"(/[^\s]+) \(0x", subprocess.check_output(["ldd", f], text=True)
        ):
            include(path)
    add("TRAILER!!!", b"", 0)
    out.write(b"\0" * (-out.tell() % 512))


class Local(http.client.HTTPConnection):
    def connect(self):
        self.sock = socket.socket(socket.AF_UNIX)
        self.sock.settimeout(8)
        self.sock.connect("api.sock")


def api(path, data, method="PUT"):
    h = Local("localhost")
    h.request(method, path, json.dumps(data), {"Content-Type": "application/json"})
    r = h.getresponse()
    assert r.status == 204, (r.status, r.read())
    h.close()


with open("console", "wb") as f:
    p = subprocess.Popen(
        [base / "firecracker", "--api-sock", "api.sock"], stdout=f, stderr=f
    )
    try:
        for _ in range(100):
            if Path("api.sock").exists():
                break
            time.sleep(0.05)
        api("/machine-config", {"vcpu_count": 1, "mem_size_mib": 192})
        api(
            "/boot-source",
            {
                "kernel_image_path": str(base / "vmlinux"),
                "initrd_path": str(root / "initrd"),
                "boot_args": "console=ttyS0 reboot=k panic=1 pci=off random.trust_cpu=on",
            },
        )
        api("/vsock", {"guest_cid": 3, "uds_path": "guest.sock"})
        api("/actions", {"action_type": "InstanceStart"})
        for _ in range(300):
            if b"snapshot-ready" in Path("console").read_bytes():
                break
            if p.poll() != None:
                break
            time.sleep(0.05)
        assert b"snapshot-ready" in Path("console").read_bytes()
        api("/vm", {"state": "Paused"}, "PATCH")
        api(
            "/snapshot/create",
            {
                "snapshot_type": "Full",
                "snapshot_path": str(root / "state"),
                "mem_file_path": str(root / "memory"),
            },
        )
        Path("work").mkdir(mode=0o700)
        print("snapshot ready")
    except Exception:
        print(Path("console").read_text(errors="replace")[-1400:])
        raise
    finally:
        p.kill()
        p.wait()
