"""Exercise the CLI against authenticated loopback peers, without Docker."""
import json
import os
import secrets
import subprocess
import tempfile
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path


class Peer(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def answer(self, value):
        body = json.dumps(value).encode()
        self.send_response(200 if self.headers.get('Authorization') == 'Bearer ' + token else 401)
        self.end_headers()
        try:
            self.wfile.write(body)
        except (BrokenPipeError, ConnectionResetError):
            pass  # Failed preflight cancels sibling probes.

    def do_GET(self):
        assert self.path == '/v2/capacity'
        s = self.server
        self.answer(dict(runner=s.runner, slots=4, free=s.weight, budget=4, waves=1,
                         kinds=['docker'], ready=dict(docker=s.ready), warm_limit=s.limit))
        if not s.stuck:
            s.ready = s.target

    def do_POST(self):
        assert self.path == '/v2/warm'
        s = self.server
        payload = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        assert list(payload) == ['target'] and 0 <= payload['target'] <= s.limit
        s.target = payload['target']
        s.posts += 1
        self.answer(dict(ok=True))


token = secrets.token_hex(32)
servers, peers = [], []
with tempfile.TemporaryDirectory() as root:
    manifest = Path(root, 'manifest.json')
    for i, weight in enumerate([1, 2, 3, 4]):
        s = ThreadingHTTPServer(('127.0.0.1', 0), Peer)
        servers.append(s)
        s.runner, s.weight, s.limit = f'peer{i}', weight, 1000
        s.ready = s.target = s.posts = 0
        s.stuck = False
        peers.append(dict(id=s.runner, url='http://%s:%s' % s.server_address, token_env='KEY'))
        threading.Thread(target=s.serve_forever, daemon=True).start()
    manifest.write_text(json.dumps(peers))

    def warm(n, success=True):
        result = subprocess.run([os.getenv('FP_TEST_BIN', 'target/debug/flashpoint'),
                                 'warm', '@' + str(manifest), str(n)], capture_output=True,
                                env=dict(KEY=token, FP_WARM_TIMEOUT_SECS='2'), timeout=6)
        if success:
            assert result.returncode == 0, result.stderr
            report = json.loads(result.stdout)
            assert report['ok'] and report['ready'] == n, report
        else:
            assert result.returncode != 0, result.stdout

    warm(2500)
    assert [s.target for s in servers] == [250, 500, 750, 1000]
    warm(3999)
    assert sum(s.target for s in servers) == 3999
    posts = [s.posts for s in servers]
    warm(4001, False)
    servers[0].runner = 'impostor'
    warm(10, False)
    assert posts == [s.posts for s in servers]
    servers[0].runner = 'peer0'
    warm(0)
    assert not any(s.ready or s.target for s in servers)
    servers[1].stuck = True
    warm(10, False)
    assert servers[1].target and not servers[1].ready
    print('verified weighted allocation, saturation, preflight, shrink and timeout')
