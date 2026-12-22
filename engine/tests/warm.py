"""Local Docker Desktop only. Build with cargo build --bin flashpoint first."""
import json
from http.client import HTTPConnection
import os
from pathlib import Path
import secrets
import signal
import socket
import statistics
import subprocess as sp
import tempfile
import time
import urllib.request
import uuid


def docker(*args):
    return sp.check_output(['docker', '--context', 'desktop-linux', *args], text=True).strip()


sock = docker('context', 'inspect', 'desktop-linux', '--format', '{{.Endpoints.docker.Host}}')
assert sock.startswith('unix:///')
image = docker('image', 'inspect', 'alpine:3.22', '--format', '{{.Id}}')
token = secrets.token_hex(32)
http = urllib.request.build_opener(urllib.request.ProxyHandler({}))


def ids():
    return set(docker('ps', '-aq', '--no-trunc', '--filter', 'label=fp.pool.scope=' + scope).split())


def start(n):
    global proc, port
    with socket.socket() as s:
        s.bind(('127.0.0.1', 0))
        port = s.getsockname()[1]
    proc = sp.Popen(['target/debug/flashpoint', 'serve', base + '/db'], env=dict(
        FP_SOCKET=sock[7:], FP_TOKEN=token, FP_PORT=str(port), FP_IMAGE=image,
        FP_WARM=str(n), FP_SLOTS='3', FP_SECONDS='2'))
    for _ in range(300):
        assert proc.poll() is None, 'server exited'
        try:
            socket.create_connection(('127.0.0.1', port), .1).close()
            return
        except OSError:
            time.sleep(.05)
    raise TimeoutError('server startup')


def wave(*commands):
    jobs = [dict(id=uuid.uuid4().hex, argv=c) for c in commands]
    req = urllib.request.Request(f'http://127.0.0.1:{port}/v2/waves', json.dumps(jobs).encode(),
                                 {'Authorization': 'Bearer ' + token, 'Content-Type': 'application/json'})
    with http.open(req, timeout=20) as resp:
        return json.load(resp)['results']


def ready():
    for _ in range(60):
        current = ids()
        if len(current) == 2 and docker('inspect', '-f', '{{.State.Running}}', *current).split() == ['true'] * 2:
            return current
        time.sleep(.05)
    raise AssertionError('pool not refilled')


def stop():
    proc.send_signal(signal.SIGINT)
    assert proc.wait(timeout=25) == 0
    assert not ids(), ids()


with tempfile.TemporaryDirectory() as base:
    scope = str(uuid.uuid4())
    Path(base + '/db.fp-pool').write_text(scope)
    assert not ids()
    invalid = sp.run(['target/debug/flashpoint', 'serve', base + '/bad'],
                     env=dict(FP_WARM='1', FP_TOKEN=token, FP_PORT='0'),
                     capture_output=True, timeout=3)
    assert invalid.returncode and b'FP_IMAGE' in invalid.stderr
    try:
        start(2)
        assert len(ids()) == 2, 'expected two pre-started containers'
        burst = wave(*([['/bin/sh', '-c', 'sleep 0.1; echo ok']] * 3))
        assert all(row['ok'] for row in burst), burst
        assert sum(row['output']['warm'] for row in burst) == 2, burst
        cold = next(row for row in burst if not row['output']['warm'])
        assert not docker('ps', '-aq', '--filter', 'id=' + cold['output']['container'])
        ready()
        initial = ids()
        assert len(initial) == 2, ('expected two pre-started containers', initial)
        cfg = json.loads(docker('inspect', next(iter(initial))))[0]
        host = cfg['HostConfig']
        assert cfg['Config']['User'] == '65534:65534' and host['ReadonlyRootfs']
        assert host['CapDrop'] == ['ALL'] and host['NetworkMode'] == 'none'
        assert host['PidsLimit'] == 32 and host['Memory'] == 134217728
        assert 'noexec' in host['Tmpfs']['/tmp'] and 'no-new-privileges=true' in host['SecurityOpt']
        cmd = ['/bin/echo', 'literal ; $HOME']
        seen = set()
        for n in (2, 0):
            timings, completed = [], []
            for _ in range(6):
                before = ready() if n else set()
                t = time.monotonic()
                row, = wave(cmd)
                completed.append((time.monotonic() - t) * 1000)
                assert row['ok'], row
                out = row['output']
                cid = out['container']
                assert (cid in before) == out['warm'] == bool(n) and cid not in seen
                assert not docker('ps', '-aq', '--filter', 'id=' + cid)
                assert out['stdout'] == 'literal ; $HOME\n'
                seen.add(cid)
                timings.append(out['start_us'] / 1000)
            print('FP_WARM', n, 'dispatch median ms', statistics.median(timings),
                  'round-trip median ms', round(statistics.median(completed), 2))
            if not n:
                break
            for argv, error in [(['/bin/false'], 'exit 1'), (['/bin/true'], 'missing result'),
                                (['/bin/sleep', '5'], 'deadline exceeded'),
                                (['/bin/sh', '-c', 'head -c 70000 /dev/zero'], 'output limit')]:
                before = ready()
                row, = wave(argv)
                assert row.get('error') == error and len(before - ids()) == 1, row
            ready()
            # Crash with two checked-out slots, one cold overflow and two replacements.
            conn = HTTPConnection('127.0.0.1', port)
            jobs = [dict(id=uuid.uuid4().hex, argv=['/bin/sleep', '5']) for _ in range(3)]
            conn.request('POST', '/v2/waves', json.dumps(jobs),
                         {'Authorization': 'Bearer ' + token, 'Content-Type': 'application/json'})
            for _ in range(20):
                stale = ids()
                if len(stale) == 5:
                    break
                time.sleep(.025)
            conn.close()
            assert len(stale) == 5, stale
            proc.kill()
            proc.wait()
            assert ids() == stale
            # Same scope and version, but not the exact name: must survive recovery.
            guard = docker('create', '--pull=never', '--network=none', '--log-driver=none',
                           '--label', 'fp.pool.scope=' + scope, '--label', 'fp.pool.version=1',
                           '--label', 'fp.pool.slot=' + str(uuid.uuid4()), image, '/bin/true')
            start(2)
            assert guard in ids()
            docker('rm', guard)
            assert not (stale & ready()), 'stale containers not recovered'
            stop()
            start(0)
            assert not ids()
        stop()
    finally:
        if proc.poll() is None:
            proc.kill()
            proc.wait()
        for cid in ids():
            docker('rm', '-f', cid)
        assert not ids()
    print('single-use, bounds, recovery, shutdown and removal passed')