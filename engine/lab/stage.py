"""Stage a specific Linux build on both approved NIC-less lab VMs via SSH/QGA.
The host only streams chunks, the guest checks each file before installing.
"""

import concurrent.futures
import hashlib
import io
import os
import shlex
import subprocess
import tarfile
from pathlib import Path

HOST = r"""
import hashlib,json,sys,subprocess,socket,os
node,vm,name,sha,archive=sys.argv[1:]
assert socket.gethostname().split('.')[0]==node
config=subprocess.check_output(['qm','config',vm],text=True).splitlines()
assert 'name: '+name in config and not any(x.startswith(('net','lock:')) for x in config)
def call(code,data=b''):
 p=subprocess.run(['qm','guest','exec',vm,'--pass-stdin','1','--','python3','-c',code],input=data,stdout=subprocess.PIPE,check=True)
 v=json.loads(p.stdout)
 if v.get('exitcode')!=0: raise RuntimeError(v.get('err-data','')[-350:])
 return v.get('out-data','').strip()
part=call('import tempfile,os,socket;assert socket.gethostname() in ("flashpoint-lab","flashpoint-lab-b");print(tempfile.mkdtemp(dir="/opt/fp",prefix="stage-"))')
assert part.startswith('/opt/fp/stage-')
while chunk:=sys.stdin.buffer.read(600000):
 call(f'import sys;open({part!r}+"/files.tgz","ab").write(sys.stdin.buffer.read())',chunk)
print(vm,call(f'import os,hashlib,tarfile,shutil;os.chdir({part!r});assert hashlib.sha256(open("files.tgz","rb").read()).hexdigest()=={archive!r};os.mkdir("payload",0o755);t=tarfile.open("files.tgz");assert all(m.isfile() and "/" not in m.name and not m.name.startswith(".") for m in t);t.extractall("payload");assert hashlib.sha256(open("payload/flashpoint","rb").read()).hexdigest()=={sha!r};os.rename("payload","/opt/fp/native-"+{sha[:12]!r});os.unlink("files.tgz");os.chdir("..");os.rmdir({part!r});print({sha!r})'))
"""


def stage():
    binary = Path("target/x86_64-unknown-linux-musl/release/flashpoint")
    sha = hashlib.sha256(binary.read_bytes()).hexdigest()
    assert sha == os.environ["LAB_SHA"]
    buf = io.BytesIO()
    with tarfile.open(fileobj=buf, mode="w:gz") as t:
        for p in [
            binary,
            Path("examples/square.wat"),
            Path("lab/guest_wave.py"),
            Path("lab/native_wave.py"),
            Path("tests/firecracker_warm.py"),
            Path("tests/tls.py"),
            Path("lab/runtime_compare.py"),
        ]:
            info = tarfile.TarInfo(p.name)
            info.mode = 0o755 if p == binary else 0o644
            info.size = p.stat().st_size
            with p.open("rb") as source:
                t.addfile(info, source)
    payload = buf.getvalue()

    def send(pair):
        vm, name = pair
        suffix = "_B" if name.endswith("-b") and "LAB_SSH_B" in os.environ else ""
        cmd = shlex.join(
            [
                "python3",
                "-c",
                HOST,
                os.environ["LAB_NODE" + suffix],
                str(int(vm)),
                name,
                sha,
                hashlib.sha256(payload).hexdigest(),
            ]
        )
        subprocess.run(
            [
                "ssh",
                "-T",
                "-oBatchMode=yes",
                "-oStrictHostKeyChecking=yes",
                os.environ["LAB_SSH" + suffix],
                cmd,
            ],
            input=payload,
            timeout=240,
            check=True,
        )

    with concurrent.futures.ThreadPoolExecutor(2) as pool:
        list(
            pool.map(
                send,
                [
                    (os.environ["LAB_A"], "flashpoint-lab"),
                    (os.environ["LAB_B"], "flashpoint-lab-b"),
                ],
            )
        )


if __name__ == "__main__":
    stage()
