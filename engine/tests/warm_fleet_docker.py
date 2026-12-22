"""Opt-in local Desktop test: two managed pools and one disabled pool."""
import json
import os
import secrets
import subprocess as sp
import tempfile
import urllib.error
import urllib.request
import uuid
from pathlib import Path

exe = os.getenv('FP_TEST_BIN', 'target/debug/flashpoint')
http = urllib.request.build_opener(urllib.request.ProxyHandler({}))


def docker(*args):
    return sp.check_output(['docker', '--context', 'desktop-linux', *args], text=True).strip()


def ids(scope, running=False):
    return set(docker('ps', '-q' if running else '-aq', '--no-trunc', '--filter',
                      'label=fp.pool.scope=' + scope).split())


sock = docker('context', 'inspect', 'desktop-linux', '--format', '{{.Endpoints.docker.Host}}')
assert sock.startswith('unix:///')
image = docker('image', 'inspect', 'alpine:3.22', '--format', '{{.Id}}')
servers, peers, scopes, keys = [], [], [], {}


def request(i, route, data=None):
    peer = peers[i]
    req = urllib.request.Request(peer['url'] + '/v2/' + route,
        data=None if data is None else json.dumps(data).encode(),
        headers={'Authorization': 'Bearer ' + keys[peer['token_env']],
                 'Content-Type': 'application/json'})
    with http.open(req, timeout=10) as response:
        return json.load(response)


with tempfile.TemporaryDirectory() as base:
    manifest = Path(base, 'manifest')

    def warm(n):
        out = sp.check_output([exe, 'warm', '@' + str(manifest), str(n)],
                              env=keys, timeout=30)
        assert json.loads(out)['ready'] == n, out

    try:
        for i in range(3):
            name = f'warm{i}'
            scope = str(uuid.uuid4())
            assert not ids(scope)
            scopes.append(scope)
            Path(base, name + '.fp-pool').write_text(scope)
            keys[name] = secrets.token_hex(32)
            settings = {} if i == 2 else dict(FP_WARM_MAX='1')
            proc = sp.Popen([exe, 'serve', str(Path(base, name))], text=True, stderr=sp.PIPE,
                env=dict(FP_SOCKET=sock[7:], FP_IMAGE=image, FP_PORT='0', FP_TOKEN=keys[name],
                         FP_RUNNER_ID=name, FP_SLOTS='2', **settings))
            servers.append(proc)
            line = proc.stderr.readline()
            assert line.startswith('listening '), line
            peers.append(dict(id=name, token_env=name, url='http://' + line.split()[1]))
            assert request(i, 'capacity')['warm_limit'] == (0 if i == 2 else 1)
            try:
                request(i, 'warm', dict(target=0 if i == 2 else 3))
            except urllib.error.HTTPError as e:
                assert 400 <= e.code < 500
            else:
                raise AssertionError('accepted disabled or excessive resize')
        manifest.write_text(json.dumps(peers[:2]))
        fixed = ids(scopes[2], True)
        assert not fixed
        warm(1)
        initial = ids(scopes[0], True)
        assert len(initial) == 1 and not ids(scopes[1], True)
        wave = request(0, 'waves', [dict(id='once', argv=['/bin/echo', 'once'], warm_only=True)])
        assert wave['ok'], wave
        result = wave['results'][0]['output']
        assert wave['ok'] and result['warm'] and result['container'] in initial, wave
        warm(1)
        after = ids(scopes[0], True)
        assert len(after) == 1 and result['container'] not in after
        trace=Path(base,'trace')
        with trace.open('w') as f:
            for i in range(3):
                for row in [dict(event='plan',total=2),dict(event='dispatch',kind='docker',ids=['a','b']),dict(event='end',ok=True)]:
                    print(json.dumps(dict(row,wave=str(i))),file=f)
        rates=Path(base,'rates');rates.write_text(json.dumps({'warm0':1,'warm1':2}))
        args=[exe,'ignite','@'+str(manifest),str(trace),'2',str(rates)]
        before=json.loads(sp.check_output(args,env=keys,timeout=30))
        assert [r['cold'] for r in before['runners']]==[0,1] and not ids(scopes[1],True)
        ready=json.loads(sp.check_output(args+['--apply'],env=keys,timeout=30))
        assert ready['ready']==2 and ids(scopes[0],True)==after
        print('verified preview, preprovisioning and existing ID retained')
        assert all(len(ids(scope,True))==1 for scope in scopes[:2])
        warm(0)
        assert ids(scopes[2], True) == fixed
    finally:
        for proc in servers:
            proc.terminate()
        for proc in servers:
            proc.wait(timeout=40)
        assert all(not ids(scope) for scope in scopes)
    print('verified live 1→2→0, single-use replacement, limits and scoped cleanup')