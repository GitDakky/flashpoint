"""Opt-in Linux/KVM release CLI acceptance and end-to-end benchmark."""
import json
import math
import os
from pathlib import Path
import subprocess
import sys
import time
import uuid

from firecracker_warm import configure_prefetch, verify_prefetch


def require(ok, message):
    if not ok:
        raise SystemExit(message)


def main():
    require(sys.argv[1:] == ['--kvm'], 'explicit --kvm required')
    require(sys.platform == 'linux' and Path('/dev/kvm').is_char_device()
            and os.access('/dev/kvm', os.R_OK | os.W_OK), 'requires accessible Linux KVM')
    require(os.geteuid() != 0, 'use a dedicated unprivileged user')
    env = {key: os.environ[key] for key in ('FP_FC_BIN', 'FP_FC_MEMORY', 'FP_FC_STATE', 'FP_FC_ROOT')}
    expected_bytes = configure_prefetch(env)
    root = Path(env['FP_FC_ROOT'])
    require(root.is_absolute() and root.is_dir() and not any(root.iterdir()), 'need empty dedicated workspace')
    n, slots = int(os.getenv('COUNT', '8')), int(os.getenv('FP_SLOTS', '1'))
    seconds = int(os.getenv('FP_SECONDS', '30'))
    require(2 <= n <= 1000 and 1 <= slots <= min(n, 256) and 1 <= seconds <= 300, 'invalid benchmark bounds')
    env.update(FP_SLOTS=str(slots), FP_SECONDS=str(seconds))
    jobs = {f'fc-{i}': str(uuid.uuid4()) for i in range(n)}
    payload = json.dumps([dict(id=k, microvm={'nonce': v}) for k, v in jobs.items()])
    binary = Path(__file__).resolve().parents[1]/'target/release/flashpoint'
    start = time.monotonic()
    proc = subprocess.run([binary, 'run', ':memory:'], input=payload, text=True, env=env,
                          stdout=subprocess.PIPE, timeout=10+math.ceil(n/slots)*(seconds+5))
    wall = time.monotonic()-start
    require(not any(root.iterdir()), 'workspace residue; inspect before retrying')
    require(proc.returncode == 0, f'wave failed: {proc.stdout[:1000]}')
    wave = json.loads(proc.stdout)
    require(wave['ok'] is True and len(wave['results']) == n, 'incomplete wave')
    attempts, used, restore, ready = set(), set(), [], []
    for row in wave['results']:
        a = row['attempt']
        require(row['ok'] is True and a and a not in attempts, 'failed or duplicate attempt')
        attempts.add(a)
        out = row['output']
        vm = out['vm_id']
        require(vm and vm not in used and out['warm'] is False, 'reused VM or warm dispatch')
        used.add(vm)
        expected = dict(echo={'nonce': jobs.pop(row['id'])}, count=1, attempt=a)
        require(out['result'] == expected, 'guest identity, echo or isolation failed')
        require(0 <= out['restore_us'] <= out['ready_us'] <= row['finished_us'], 'invalid timings')
        restore.append(out['restore_us'])
        ready.append(out['ready_us'])

    def stats(values):
        return {f'p{q}': sorted(values)[math.ceil(n*q/100)-1] for q in (50, 95, 99)}

    prefetch = verify_prefetch([r['output'] for r in wave['results']], expected_bytes)
    print(json.dumps(dict(count=n, slots=slots, prefetch=prefetch, wall_s=wall, missions_per_s=n/wall,
                          wave_us=wave['elapsed_us'], restore_us=stats(restore), ready_us=stats(ready))))


if __name__ == '__main__':
    main()
