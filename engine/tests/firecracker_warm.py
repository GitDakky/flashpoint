"""Opt-in Linux/KVM acceptance: pre-stock, two generations, ledger, SIGTERM."""
import http.client
import json
import os
from pathlib import Path
import secrets
import selectors
import signal
import subprocess
import sys
import tempfile
import time
import uuid


def require(ok, why):
    if not ok:
        raise SystemExit(why)


def verify(rows, jobs, attempts, used, initial):
    require(len(rows) == len(jobs), 'incomplete wave')
    for row in rows:
        a, out = row['attempt'], row['output']
        vm = out['vm_id']
        require(row['ok'] is True and a and a not in attempts, 'failed or duplicate attempt')
        require(vm and vm not in used and out['warm'] is True, 'reused VM or cold dispatch')
        if initial is not None:
            require(vm in initial and out['ready_before_dispatch'] is True,
                    'first wave did not use pre-existing ready stock')
        require(0 <= out['restore_us'] <= out['ready_us'] and
                0 <= out['checkout_us'] <= row['finished_us'] and out['idle_us'] >= 0,
                'invalid timing')
        expected = dict(echo=jobs.pop(row['id']), count=1, attempt=a)
        require(out['result'] == expected, 'guest identity, echo or isolation failed')
        attempts.add(a)
        used.add(vm)


def main():
    require(sys.argv[1:] == ['--kvm'], 'explicit --kvm required')
    require(sys.platform == 'linux' and os.geteuid() != 0 and Path('/dev/kvm').is_char_device()
            and os.access('/dev/kvm', os.R_OK | os.W_OK), 'requires unprivileged Linux KVM access')
    env = {k: os.environ[k] for k in ('FP_FC_BIN', 'FP_FC_MEMORY', 'FP_FC_STATE', 'FP_FC_ROOT')}
    n = int(os.getenv('FP_FC_WARM', '2'))
    seconds = int(os.getenv('FP_SECONDS', '30'))
    require(1 <= n <= 32 and 1 <= seconds <= 300, 'invalid count or budget')
    env.update(FP_FC_WARM=str(n), FP_SLOTS=str(n), FP_SECONDS=str(seconds),
               FP_PORT='0', FP_TOKEN=secrets.token_hex(32))
    root = Path(env['FP_FC_ROOT'])
    require(root.is_absolute() and root.is_dir() and not any(root.iterdir()), 'need empty dedicated workspace')
    exe = os.getenv('FP_TEST_BIN', str(Path(__file__).resolve().parents[1]/'target/release/flashpoint'))
    attempts, used, waves = set(), set(), []
    with tempfile.TemporaryDirectory() as tmp:
        p = subprocess.Popen([exe, 'serve', str(Path(tmp)/'ledger')], env=env,
                             stderr=subprocess.PIPE, start_new_session=True)
        try:
            with selectors.DefaultSelector() as selector:
                selector.register(p.stderr, selectors.EVENT_READ)
                require(selector.select(seconds+10), 'startup deadline')
                line = p.stderr.readline().decode().strip()
                require(line.startswith('listening 127.0.0.1:'), f'startup failed: {line}')
                port = int(line.rsplit(':', 1)[1])

            def call(path, payload=None):
                conn = http.client.HTTPConnection('127.0.0.1', port, timeout=2*seconds+10)
                try:
                    conn.request('GET' if payload is None else 'POST', '/v2/'+path,
                                 None if payload is None else json.dumps(payload),
                                 {'Content-Type': 'application/json', 'Authorization': 'Bearer '+env['FP_TOKEN']})
                    r = conn.getresponse()
                    require(r.status == 200, f'{path}: {r.status}')
                    return json.loads(r.read())
                finally:
                    conn.close()

            require('microvm' in call('capacity')['kinds'], 'microvm disabled')
            initial = {d.name for d in root.iterdir() if (d/'guest.sock').is_socket()}
            require(len(initial) == n == len(list(root.iterdir())), 'missing pre-restored stock')
            for generation in range(2):
                jobs = {uuid.uuid4().hex: {'nonce': uuid.uuid4().hex} for _ in range(n)}
                wave = call('waves', [dict(id=k, microvm=v) for k, v in jobs.items()])
                require(wave['ok'] is True, 'wave failed')
                rows = wave['results']
                verify(rows, jobs, attempts, used, initial if generation == 0 else None)
                require(not any((root/v).exists() for v in used), 'used workspace retained')
                for row in rows:
                    require(call('missions/'+row['id'])['result'] == row, 'ledger mismatch')
                waves.append(dict(elapsed_us=wave['elapsed_us'], receipts=[r['output'] for r in rows]))
            p.terminate()
            require(p.wait(timeout=seconds+10) == 0, 'drain failed')
            require(not any(root.iterdir()), 'workspace residue')
            try:
                os.killpg(p.pid, 0)
            except ProcessLookupError:
                pass
            else:
                raise SystemExit('residual runner process group')
        finally:
            if p.poll() is None:
                p.terminate()
                try:
                    p.wait(timeout=2*seconds+15)
                except subprocess.TimeoutExpired:
                    os.killpg(p.pid, signal.SIGKILL)
                    p.wait()
    print(json.dumps(dict(warm=n, initial=sorted(initial), waves=waves, drained=True)))


if __name__ == '__main__':
    main()
