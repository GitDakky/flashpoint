"""Local Alpine only. Gate Docker DELETE to test commit ordering and recovery."""
import json
import os
import secrets
import select
import socket
import socketserver
import sqlite3
import subprocess as sp
import tempfile
import threading
import urllib.request
from contextlib import contextmanager

binary = os.getenv('FP_BIN', 'target/release/flashpoint')
endpoint = os.environ['FP_SOCKET']
image = os.environ['FP_IMAGE']
token = secrets.token_hex(24)
gate = threading.Event()
deletes = []
entered = threading.Event()


def docker(*args):
    return sp.check_output(['docker', '-H', 'unix://' + endpoint, *args], text=True).strip()


class Relay(socketserver.BaseRequestHandler):
    def handle(self):
        with socket.socket(socket.AF_UNIX) as upstream:
            upstream.connect(endpoint)
            while True:
                for src in select.select([self.request, upstream], [], [])[0]:
                    data = src.recv(65536)
                    if not data:
                        return
                    if src is self.request and data.startswith(b'DELETE '):
                        deletes.append(data.split()[1])
                        entered.set()
                        if not gate.wait(10):
                            return
                        # Do not forward a dead runner's delayed request.
                        if src in select.select([src], [], [], 0)[0]:
                            return
                    (upstream if src is self.request else self.request).sendall(data)


@contextmanager
def serve(warm=0, proxy=False):
    env = dict(FP_IMAGE=image, FP_SOCKET=relay if proxy else endpoint,
               FP_TOKEN=token, FP_PORT='0', FP_ASYNC_CLEANUP='1', FP_SECONDS='2',
               FP_CLEANUP_SLOTS='1', FP_WARM=str(warm))
    p = sp.Popen([binary, 'serve', db], env=env, stderr=sp.PIPE, text=True)
    try:
        while True:
            line = p.stderr.readline()
            assert line, p.poll()
            if line.startswith('listening '):
                break

        def call(path, jobs=None):
            req = urllib.request.Request('http://' + line.split()[1] + '/v2/' + path,
                data=json.dumps(jobs).encode() if jobs else None,
                headers={'Authorization': 'Bearer ' + token, 'Content-Type': 'application/json'})
            with urllib.request.urlopen(req, timeout=12) as r:
                return json.load(r)
        yield p, call
    finally:
        if p.poll() is None:
            p.terminate()
            assert p.wait(timeout=25) == 0, p.stderr.read()


def row(name):
    with sqlite3.connect(db) as conn:
        return conn.execute('SELECT state,container FROM fp_cleanup JOIN missions USING(attempt) WHERE id=?', (name,)).fetchone()


def containers():
    return docker('ps', '-aq', '--no-trunc').splitlines()


assert docker('image', 'inspect', 'alpine:3.22', '--format', '{{.Id}}') == image
with tempfile.TemporaryDirectory() as tmp:
    db = tmp + '/ledger'
    relay = tmp + '/s'
    for args in [('serve', ':memory:'), ('run', db)]:
        bad = sp.run([binary, *args], input='[]', text=True, capture_output=True,
                     env={'FP_ASYNC_CLEANUP': '1'}, timeout=5)
        assert bad.returncode and 'persistent ledger' in bad.stderr, bad.stderr
    with socketserver.ThreadingUnixStreamServer(relay, Relay) as server:
        server.daemon_threads = True
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            with serve(proxy=True) as (p, call):
                result = call('waves', [{'id': 'cold', 'argv': ['echo', 'hello']}])['results'][0]
                assert result.get('cleanup') == 'pending', result
                cid = result['output']['container']
                assert entered.wait(3) and row('cold') == ('pending', cid)
                assert call('missions/cold')['result'] == result
                other = call('waves', [{'id': 'second', 'argv': ['echo', '2']}])['results'][0]
                second = other['output']['container']
                assert row('second') == ('pending', second)
                assert len(deletes) == 1 and cid.encode() in deletes[0]
                p.kill()
                p.wait()
            assert cid in containers()
        finally:
            gate.set()
            server.shutdown()
    # Even a genuine ID and attempt label are insufficient if the name drifted.
    name = 'fp-' + result['attempt']
    assert docker('inspect', '--format', '{{.Name}}', cid) == '/' + name
    docker('rename', cid, name + '-drift')
    with serve() as (_, call):
        failed = call('missions/cold')
        assert failed['cleanup']['state'] == 'failed' and failed['result'] == result
        assert cid in containers() and second not in containers()
        assert row('second') == ('done', second)
    docker('rename', cid, name)
    with serve() as (_, call):
        assert call('missions/cold')['cleanup']['state'] == 'done'
        assert cid not in containers()
    with serve(warm=1) as (_, call):
        warm = call('waves', [{'id': 'warm', 'argv': ['echo', 'ok']}])['results'][0]
        assert warm['output']['warm'] and warm['cleanup'] == 'pending'
        error = call('waves', [{'id': 'slow', 'argv': ['sleep', '10']}])['results'][0]
        assert not error['ok'] and 'deadline' in error['error']
    assert row('warm') == ('done', warm['output']['container'])
    assert row('warm')[1] not in containers()
    # A lost receipt after a successful delete is safe to replay (Docker 404).
    with sqlite3.connect(db) as conn:
        conn.execute("UPDATE fp_cleanup SET state='pending' WHERE container=?", (cid,))
    with serve() as (_, call):
        assert call('missions/cold')['cleanup']['state'] == 'done'
    with sqlite3.connect(db) as conn:
        conn.execute("UPDATE fp_cleanup SET state='pending',container='bad-id' WHERE container=?", (cid,))
    with serve() as (_, call):
        assert call('missions/cold')['cleanup']['state'] == 'failed'
    print('PASS: gating, bounded DELETE, crash, ownership refusal, retry, drain, deadline, 404')
