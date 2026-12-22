"""Small, isolated Docker Desktop acceptance test. Run from engine/."""
import json
from pathlib import Path
import secrets
import signal
import socket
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
scope = str(uuid.uuid4())
token = secrets.token_hex(32)
http = urllib.request.build_opener(urllib.request.ProxyHandler({}))


def ids():
    return set(docker('ps', '-aq', '--no-trunc', '--filter', 'label=fp.pool.scope=' + scope).split())


with tempfile.TemporaryDirectory() as base:
    Path(base, 'db.fp-pool').write_text(scope)
    assert not ids()
    with socket.socket() as s:
        s.bind(('127.0.0.1', 0))
        port = s.getsockname()[1]
    env = dict(FP_SOCKET=sock[7:], FP_IMAGE=image, FP_PORT=str(port), FP_TOKEN=token,
               FP_SLOTS='3', FP_WARM_MIN='2', FP_WARM_MAX='4', FP_WARM_CONCURRENCY='2')
    cmd = ['target/debug/flashpoint', 'serve', base + '/db']
    for key, bad in [('FP_WARM_MIN', '5'), ('FP_WARM_MAX', '1001'),
                     ('FP_WARM_CONCURRENCY', '0'), ('FP_WARM_CONCURRENCY', '65')]:
        result = sp.run(cmd, env={**env, key: bad}, capture_output=True, timeout=10)
        assert result.returncode and key.encode() in result.stderr and not ids(), result.stderr
    since = str(int(time.time()) - 1)
    proc = sp.Popen(cmd, env=env)
    try:
        for _ in range(300):
            assert proc.poll() is None, 'server exited'
            try:
                socket.create_connection(('127.0.0.1', port), .1).close()
                break
            except OSError:
                time.sleep(.05)
        else:
            raise TimeoutError('server startup')
        initial = ids()
        assert len(initial) == 2, initial
        jobs = [dict(id=uuid.uuid4().hex, argv=['/bin/echo', 'ok']) for _ in range(3)]
        req = urllib.request.Request(f'http://127.0.0.1:{port}/v2/waves', json.dumps(jobs).encode(),
                                     {'Authorization': 'Bearer ' + token, 'Content-Type': 'application/json'})
        with http.open(req, timeout=20) as resp:
            results = json.load(resp)['results']
        assert len(results) == 3 and all(r['ok'] for r in results), results
        used = {r['output']['container'] for r in results}
        assert len(used) == 3 and initial <= used, results
        for target in (4, 2):
            deadline = time.monotonic() + 15
            while True:
                stock = ids()
                assert len(stock) <= 4 and not used & stock, stock
                if len(stock) == target and docker('inspect', '-f', '{{.State.Running}}', *stock).split() == ['true'] * target:
                    print('running idle:', target)
                    break
                assert time.monotonic() < deadline, (target, stock)
                time.sleep(.1)
        # Count overlapping create-to-start intervals, not wall-clock speedups.
        history = docker('events', '--since', since, '--until', str(int(time.time()) + 1),
                         '--filter', 'type=container', '--filter', 'label=fp.pool.scope=' + scope,
                         '--format', '{{json .}}')
        pending = set()
        peak = 0
        for line in history.splitlines():
            event = json.loads(line)
            actor = event['Actor']
            if 'fp.attempt' in actor['Attributes']:
                continue  # cold overflow uses mission slots, not the refill budget
            if event['Action'] == 'create':
                pending.add(actor['ID'])
                peak = max(peak, len(pending))
            elif event['Action'] == 'start':
                pending.discard(actor['ID'])
        assert peak == 2 and not pending, (peak, pending)
        print('peak overlapping warm starts:', peak)
        proc.send_signal(signal.SIGINT)
        assert proc.wait(timeout=25) == 0
        assert not ids(), ids()
    finally:
        if proc.poll() is None:
            proc.kill()
            proc.wait()
        for cid in ids():
            docker('rm', '-f', cid)
        assert not ids()