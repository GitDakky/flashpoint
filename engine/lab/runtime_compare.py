"""Offline Alpine echo comparison. No daemon contact without --run."""
import argparse
import concurrent.futures as futures
import contextlib
import hashlib
import io
import json
import math
import os
from pathlib import Path
import platform
import secrets
import signal
import subprocess
import sys
import tarfile
import tempfile
import threading
import time

DOCKER = ['docker', '--host=unix:///var/run/docker.sock']
CTR = ['ctr', '--address=/run/containerd/containerd.sock']
ENV = {'PATH': '/usr/sbin:/usr/bin:/sbin:/bin', 'LC_ALL': 'C', 'HOME': '/nonexistent'}
MEM = 128 << 20
MODES = ('docker', 'ctr', 'bwrap')
STOP = threading.Event()


def require(condition, reason):
    if not condition:
        raise RuntimeError(reason)


def prepare(archive, root):
    # Copy only two regular files, never unpack archive paths, links or devices.
    def read(tar, name, limit):
        item = tar.getmember(name)
        require(item.isfile() and 0 < item.size <= limit, 'invalid member: ' + name)
        return tar.extractfile(item).read()

    require(archive.is_file() and archive.stat().st_size <= 64 << 20, 'expected small Docker save tar')
    with tarfile.open(archive, 'r:') as saved:
        entry, = json.loads(read(saved, 'manifest.json', 65536))
        config = read(saved, entry['Config'], 1 << 20)
        image = json.loads(config)
        require((image['os'], image['architecture']) == ('linux', 'amd64'), 'need linux/amd64')
        require(not image['config'].get('Volumes'), 'image declares volumes')
        layer, = entry['Layers']
        blob = read(saved, layer, 48 << 20)
    with tarfile.open(fileobj=io.BytesIO(blob), mode='r:*') as fs:
        fs.fileobj.seek(0)
        raw = fs.fileobj.read((48 << 20) + 1)
        require(len(raw) <= 48 << 20 and image['rootfs']['diff_ids'] ==
                ['sha256:' + hashlib.sha256(raw).hexdigest()], 'layer digest or size mismatch')
        names = {m.name.removeprefix('./'): m.name for m in fs}
        for directory in ('bin', 'lib', 'dev', 'proc'):
            (root / directory).mkdir(mode=0o755)
        for name in ('bin/busybox', 'lib/ld-musl-x86_64.so.1'):
            dest = root / name
            dest.write_bytes(read(fs, names[name], 8 << 20))
            dest.chmod(0o555)
        (root / 'bin/echo').symlink_to('busybox')
    return 'sha256:' + hashlib.sha256(config).hexdigest()


def spec(root, payload):
    return {'ociVersion': '1.0.2', 'root': {'path': str(root), 'readonly': True},
            'process': {'args': ['/bin/echo', payload], 'cwd': '/', 'env': ['PATH=/bin'],
                        'user': {'uid': 65534, 'gid': 65534}, 'noNewPrivileges': True,
                        'capabilities': {k: [] for k in ('effective', 'bounding', 'permitted',
                                                         'inheritable', 'ambient')}},
            'mounts': [{'destination': '/proc', 'source': 'proc', 'type': 'proc',
                        'options': ['ro', 'nosuid', 'nodev', 'noexec']},
                       {'destination': '/dev', 'source': 'tmpfs', 'type': 'tmpfs',
                        'options': ['nosuid', 'noexec', 'mode=755', 'size=1m']}],
            'linux': {'namespaces': [{'type': n} for n in ('mount', 'pid', 'network', 'ipc', 'uts')],
                      'resources': {'memory': {'limit': MEM, 'swap': MEM}, 'pids': {'limit': 32},
                                    'cpu': {'quota': 100000, 'period': 100000},
                                    'devices': [{'allow': False, 'access': 'rwm'},
                                                {'allow': True, 'type': 'c', 'major': 1,
                                                 'minor': 3, 'access': 'rw'}]}}}


def command(argv, timeout=15, check=True):
    with subprocess.Popen(argv, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                          stderr=subprocess.PIPE, env=ENV, start_new_session=True) as proc:
        try:
            out, err = proc.communicate(timeout=timeout)
        except subprocess.TimeoutExpired:
            with contextlib.suppress(ProcessLookupError):
                os.killpg(proc.pid, signal.SIGKILL)
            raise
        if check and proc.returncode:
            raise RuntimeError(f'{argv[0]} exit {proc.returncode}: {err[-800:].decode(errors="replace")}')
        return out.decode()


def docker_names(run):
    return command(DOCKER + ['ps', '-a', '--filter', 'label=fp.compare=' + run,
                             '--format', '{{.Names}}']).splitlines()


@contextlib.contextmanager
def scope(mode, run, image, ids):
    if mode == 'docker':
        actual = command(DOCKER + ['image', 'inspect', '--format', '{{.Id}}', image]).strip()
        require(actual == image and not docker_names(run), 'Docker image or label mismatch')
        try:
            yield DOCKER
        finally:
            for name in docker_names(run):
                if name in ids:
                    command(DOCKER + ['rm', '-f', name], check=False)
            require(not docker_names(run), 'Docker residue: ' + run)
    elif mode == 'ctr':
        client = CTR + ['--namespace', run]
        command(client + ['namespaces', 'create', run])
        try:
            yield client
        finally:
            # Only touch issued IDs in the namespace whose create succeeded.
            for kind in ('tasks', 'containers'):
                items = command(client + [kind, 'list', '-q']).splitlines()
                for name in items:
                    if name in ids:
                        if kind == 'tasks':
                            command(client + ['tasks', 'delete', '--force', name], check=False)
                        else:
                            command(client + ['containers', 'delete', name], check=False)
                require(not command(client + [kind, 'list', '-q']).strip(), 'ctr residue: ' + run)
            command(client + ['namespaces', 'remove', run])
            require(run not in command(CTR + ['namespaces', 'list', '-q']).splitlines(),
                    'namespace remains: ' + run)
    else:
        require(mode == 'bwrap', 'unknown runtime')
        yield ['setpriv', '--reuid=65534', '--regid=65534', '--clear-groups', '--no-new-privs',
               'prlimit', f'--as={MEM}', '--cpu=5', '--nproc=64', '--nofile=64', '--',
               'bwrap', '--unshare-user', '--uid', '65534', '--gid', '65534', '--unshare-net',
               '--unshare-pid', '--unshare-ipc', '--unshare-uts', '--cap-drop', 'ALL',
               '--die-with-parent', '--new-session', '--clearenv', '--chdir', '/']


def benchmark(mode, root, private, image, count, slots, run):
    ids = {f'{run}-{i}' for i in range(count + 1)}
    print(f'{mode}: {run}', file=sys.stderr, flush=True)
    with scope(mode, run, image, ids) as client:
        def echo(i):
            require(not STOP.is_set(), 'interrupted')
            payload, name = str(i), f'{run}-{i}'
            start = time.monotonic()
            if mode == 'ctr':
                config = private / (name + '.json')
                config.write_text(json.dumps(spec(root, payload)))
                argv = client + ['run', '--rm', '--config', str(config), name]
            elif mode == 'docker':
                argv = client + ['run', '--rm', '--name', name, '--label', 'fp.compare=' + run,
                                 '--pull=never', '--runtime=runc', '--network=none', '--read-only',
                                 '--user=65534:65534', '--cap-drop=ALL', '--security-opt=no-new-privileges',
                                 '--memory=128m', '--memory-swap=128m', '--cpus=1', '--pids-limit=32',
                                 '--log-driver=none', '--entrypoint=/bin/echo', image, payload]
            else:
                argv = client + ['--ro-bind', str(root), '/', '--', '/bin/echo', payload]
            require(command(argv) == payload + '\n', 'wrong stdout: ' + name)
            return (time.monotonic() - start) * 1000

        first = echo(count)
        start = time.monotonic()
        latencies = []
        with futures.ThreadPoolExecutor(max_workers=slots) as pool:
            work = iter(range(slots, count))
            pending = {pool.submit(echo, i) for i in range(min(slots, count))}
            while pending:
                done, pending = futures.wait(pending, return_when=futures.FIRST_COMPLETED)
                latencies.extend(job.result() for job in done)
                for _ in done:
                    i = next(work, None)
                    if i is not None:
                        pending.add(pool.submit(echo, i))
        wall = time.monotonic() - start
        latencies.sort()
        require(len(latencies) == count and not STOP.is_set(), 'incomplete wave')
    return dict(mode=mode, run=run, image=image, slots=slots, verified=count, first_ms=first,
                wall_s=wall, jobs_s=count / wall, cleanup=True,
                **{f'p{p}_ms': latencies[math.ceil(count*p/100)-1] for p in (50, 95, 99)})


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--archive', type=Path, required=True)
    parser.add_argument('--mode', choices=(*MODES, 'all'), default='all')
    parser.add_argument('--count', type=int, default=20)
    parser.add_argument('--slots', type=int, default=4)
    parser.add_argument('--run', action='store_true')
    args = parser.parse_args()
    if not 1 <= args.count <= 1000 or not 1 <= args.slots <= 16:
        parser.error('count 1..1000; slots 1..16')
    if args.run:
        require(sys.platform == 'linux' and platform.machine() == 'x86_64' and os.geteuid() == 0,
                'live mode requires root on dedicated Linux x86_64')
        for sig in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
            signal.signal(sig, lambda *_: STOP.set())
    os.umask(0o022)
    with tempfile.TemporaryDirectory(prefix='fpc-', dir='/var/lib' if args.run else None) as tmp:
        private = Path(tmp) / 'configs'
        private.mkdir(mode=0o700)
        root = Path(tmp) / 'rootfs'
        root.mkdir()
        image = prepare(args.archive, root)
        if not args.run:
            print(json.dumps(dict(offline=True, image=image)))
            return 0
        Path(tmp).chmod(0o711)  # allow nobody to traverse to public Alpine binaries only
        failed = False
        for mode in MODES if args.mode == 'all' else (args.mode,):
            require(not STOP.is_set(), 'interrupted')
            run = 'fpc-' + secrets.token_hex(16)
            try:
                row = benchmark(mode, root, private, image, args.count, args.slots, run)
            except (RuntimeError, OSError, subprocess.SubprocessError) as exc:
                failed = True
                row = dict(mode=mode, run=run, error=str(exc))
            print(json.dumps(row), flush=True)
        return int(failed or STOP.is_set())


if __name__ == '__main__':
    try:
        sys.exit(main())
    except (RuntimeError, OSError, ValueError, KeyError, tarfile.TarError) as exc:
        sys.exit(str(exc))
