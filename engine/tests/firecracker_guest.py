"""Run inside the Linux snapshot guest ONLY (Python with AF_VSOCK)."""
import json
import socket

with socket.socket(socket.AF_VSOCK, socket.SOCK_STREAM) as listener:
    listener.bind((socket.VMADDR_CID_ANY, 5252))
    listener.listen(1)
    print('snapshot-ready', flush=True)
    count = 0
    while True:
        conn, _ = listener.accept()
        with conn, conn.makefile('rb') as stream:
            line = stream.readline(65536)
            if not line.endswith(b'\n'):
                continue
            req = json.loads(line)
            count += 1
            result = dict(echo=req['input'], count=count, attempt=req['attempt'])
            conn.sendall(json.dumps(dict(attempt=req['attempt'], result=result)).encode()+b'\n')
