#!/usr/bin/env python3
"""Non-KVM wire fixture only. No VM or guest is started."""
import json
import socket
import sys
import time
from pathlib import Path


def listen(name):
    s = socket.socket(socket.AF_UNIX)
    s.bind(name)
    s.listen()
    return s


assert sys.argv[1:] == ['--api-sock', 'api.sock']
if (Path.cwd().parent/'state').read_text() == 'exit':
    sys.exit(1)
api = listen('api.sock')
c, _ = api.accept()
f = c.makefile('rb')
assert f.readline() == b'PUT /snapshot/load HTTP/1.1\r\n'
headers = dict(line.lower().split(b': ', 1) for line in iter(f.readline, b'\r\n'))
body = json.loads(f.read(int(headers[b'content-length'])))
root = Path.cwd().parent
assert body == dict(snapshot_path=str(root/'state'), resume_vm=True,
                    mem_backend=dict(backend_type='File', backend_path=str(root/'mem')))
mode = (root/'state').read_text()
if mode == 'api':
    c.sendall(b'HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n')
else:
    guest = listen('guest.sock')
    c.sendall(b'HTTP/1.1 204 No Content\r\n\r\n')
    sock, _ = guest.accept()
    reader = sock.makefile('rb')
    assert reader.readline() == b'CONNECT 5252\n'
    sock.sendall(b'NO\n' if mode == 'badack' else b'OK 1073741824\n')
    if mode == 'idle_exit':
        while not (root/'exit').exists():
            time.sleep(0.01)
        sys.exit(1)
    req = json.loads(reader.readline())
    if mode == 'hold':
        with (root/'attempts').open('a') as log:
            print(req['attempt'], file=log)
        while not (root/'release').exists():
            time.sleep(0.01)
    reply = dict(attempt=req['attempt'], result=req['input'])
    if mode == 'hang':
        time.sleep(30)
    if mode == 'stale':
        reply['attempt'] = 'wrong'
    if mode == 'invalid':
        reply['error'] = 'unexpected'
    if mode == 'oversize':
        reply['result'] = 'x' * 65536
    sock.sendall(json.dumps(reply).encode() + b'\n')
time.sleep(30)
