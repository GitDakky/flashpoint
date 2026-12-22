"""Offline Docker protocol double: hold starts to measure admission and drain."""
import http.server
import json
import os
import socketserver
import subprocess
import tempfile
import threading
import time

IMAGE = 'sha256:' + 'a' * 64


class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def reply(self, data=None, code=200):
        self.send_response(code)
        self.end_headers()
        if data is not None:
            self.wfile.write(json.dumps(data).encode())

    def do_GET(self):
        if self.path.endswith('/info'):
            self.reply(dict(SecurityOptions=['name=seccomp,profile=builtin'], Runtimes=dict(runc={})))
        elif '/images/' in self.path:
            self.reply(dict(Id=IMAGE, Config={}))
        else:
            self.reply([])

    def do_POST(self):
        self.rfile.read(int(self.headers.get('Content-Length', 0)))
        if '/create?' in self.path:
            with lock:
                cid = f'{len(created)+1:064x}'
                created.add(cid)
            self.reply(dict(Id=cid), 201)
        else:
            with lock:
                starts.append(self.path.split('/')[-2])
            if early and len(starts) == 1:
                self.reply(code=204)
                return
            release.wait(10)
            self.reply(code=204 if early else 500)

    def do_DELETE(self):
        with lock:
            removed.append(self.path.split('?')[0].split('/')[-1])
        self.reply(code=204)


class Server(socketserver.ThreadingMixIn, socketserver.UnixStreamServer):
    pass


early = False
lock = threading.Lock()
release = threading.Event()
created, starts, removed = set(), [], []
with tempfile.TemporaryDirectory() as tmp, Server(tmp + '/d', Handler) as server:
    threading.Thread(target=server.serve_forever, daemon=True).start()
    env = dict(FP_IMAGE=IMAGE, FP_SOCKET=tmp+'/d', FP_TOKEN='a'*64, FP_PORT='0',
               FP_WARM='9', FP_WARM_CONCURRENCY='2', FP_START_CONCURRENCY='1', FP_PIPELINE='1')
    proc = subprocess.Popen([os.getenv('FP_TEST_BIN', 'target/debug/flashpoint'), 'serve', tmp+'/db'],
                            env=env, stderr=subprocess.PIPE)
    try:
        deadline = time.monotonic()+4
        while len(created) < 3 and len(starts) < 2 and time.monotonic() < deadline:
            time.sleep(.01)
        time.sleep(.1)
        counts = len(created), len(starts)
    finally:
        release.set()
        _, stderr = proc.communicate(timeout=10)
        server.shutdown()
    assert counts == (3, 1), (counts, stderr)
    assert proc.returncode and len(starts) == 1, stderr
    assert sorted(removed) == sorted(created) and len(created) == 3
    print('bounded handoff; failed gate drained', len(removed))
# Repeat with one successful gate start and a blocked refill start. Shutdown
# must await that acknowledgement and discard, not start, the waiting IDs.
early = True
created, starts, removed = set(), [], []
release.clear()
with tempfile.TemporaryDirectory() as tmp, Server(tmp + '/d', Handler) as server:
    threading.Thread(target=server.serve_forever, daemon=True).start()
    env.update(FP_SOCKET=tmp+'/d', FP_WARM_GATE='1', FP_ADAPTIVE_CREATE='1')
    proc = subprocess.Popen([os.getenv('FP_TEST_BIN', 'target/debug/flashpoint'), 'serve', tmp+'/db'],
                            env=env, stderr=subprocess.PIPE)
    try:
        deadline = time.monotonic()+5
        while (len(created) < 4 or len(starts) < 2) and time.monotonic() < deadline:
            time.sleep(.01)
        proc.terminate()
        time.sleep(.2)
        assert proc.poll() is None
    finally:
        release.set()
        _, stderr = proc.communicate(timeout=10)
        server.shutdown()
    assert proc.returncode == 0 and len(starts) == 2, stderr
    assert sorted(removed) == sorted(created) and len(created) == 4
    print('shutdown drained', len(removed))
