"""Offline fixtures only. No runtime commands or real images."""
import gzip
import hashlib
import io
import json
from pathlib import Path
import tarfile
import tempfile
import unittest
from unittest.mock import patch

import runtime_compare as rc


def pack(entries):
    data = io.BytesIO()
    with tarfile.open(fileobj=data, mode='w') as tar:
        for name, raw in entries.items():
            member = tarfile.TarInfo(name)
            member.size = len(raw)
            tar.addfile(member, io.BytesIO(raw))
    return data.getvalue()


class Offline(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.path = Path(tmp.name)

    def test_minimal_root(self):
        layer = pack({'./bin/busybox': b'fixture', 'lib/ld-musl-x86_64.so.1': b'loader',
                      '../escape': b'not copied'})
        config = json.dumps(dict(os='linux', architecture='amd64', config={},
                                 rootfs={'diff_ids': ['sha256:' + hashlib.sha256(layer).hexdigest()]})).encode()
        archive = self.path / 'save.tar'
        for i, blob in enumerate((layer, gzip.compress(layer), layer + b'bad')):
            archive.write_bytes(pack({'manifest.json': b'[{"Config":"config","Layers":["layer"]}]',
                                      'config': config, 'layer': blob}))
            root = self.path / str(i)
            root.mkdir()
            if i == 2:
                with self.assertRaises(RuntimeError):
                    rc.prepare(archive, root)
                continue
            self.assertEqual(rc.prepare(archive, root), 'sha256:' + hashlib.sha256(config).hexdigest())
            self.assertEqual((root / 'bin/echo').read_bytes(), b'fixture')
            self.assertFalse((self.path / 'escape').exists())

    @patch.object(rc, 'command')
    def test_ctr_bad_echo_cleanup(self, cmd):
        def fixture(argv, **kwargs):
            self.assertEqual(argv[0], 'ctr')
            if 'run' in argv:
                spec = json.loads(Path(argv[-2]).read_text())
                self.assertTrue(spec['root']['readonly'])
                self.assertEqual(spec['process']['user']['uid'], 65534)
                self.assertIn({'type': 'network'}, spec['linux']['namespaces'])
                return 'wrong\n'
            return ''
        cmd.side_effect = fixture
        with self.assertRaisesRegex(RuntimeError, 'wrong stdout'):
            rc.benchmark('ctr', self.path, self.path, 'unused', 3, 2, 'fpc-test')
        self.assertIn(rc.CTR + ['--namespace', 'fpc-test', 'namespaces', 'remove', 'fpc-test'],
                      [call.args[0] for call in cmd.call_args_list])

    @patch.object(rc, 'command')
    def test_wave_indices(self, cmd):
        cmd.side_effect = lambda argv: argv[-1] + '\n'
        row = rc.benchmark('bwrap', self.path, self.path, 'unused', 17, 3, 'fpc-test')
        self.assertEqual(row['verified'], 17)
        self.assertEqual(sorted(int(c.args[0][-1]) for c in cmd.call_args_list), list(range(18)))
        self.assertLessEqual(row['p50_ms'], row['p95_ms'])

    @patch.object(rc, 'command', side_effect=RuntimeError('collision'))
    def test_collision(self, cmd):
        with self.assertRaisesRegex(RuntimeError, 'collision'):
            rc.benchmark('ctr', self.path, self.path, 'unused', 3, 2, 'fpc-test')
        self.assertEqual(cmd.call_count, 1)

    @patch.object(rc, 'command', side_effect=FileNotFoundError('bwrap'))
    def test_no_fallback(self, cmd):
        with self.assertRaises(FileNotFoundError):
            rc.benchmark('bwrap', self.path, self.path, 'unused', 3, 2, 'fpc-test')
        self.assertEqual(cmd.call_count, 1)
        self.assertIn('--unshare-net', cmd.call_args.args[0])


if __name__ == '__main__':
    unittest.main()
