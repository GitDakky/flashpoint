"""Standalone loopback transport tests. Requires openssl, no SSH."""
import http.client as http
import json
import os
from pathlib import Path
import secrets
import selectors
import socket
import ssl
import subprocess
import tempfile
import unittest

BIN = Path(os.getenv("FP_TEST_BIN", "target/debug/flashpoint")).resolve()
HOST = "127.0.0.1"


def openssl(*args):
    subprocess.run(["openssl", *args], check=True, capture_output=True, timeout=5)


class Transport(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.env = dict(FP_PORT="0", FP_TOKEN=secrets.token_hex(32), FP_RUNNER_ID="local",
                        FP_WASM=str(Path("examples/square.wat").resolve()))
        self.headers = {"Authorization": "Bearer " + self.env["FP_TOKEN"]}
        self.ca = self.issue("ca")
        self.server = self.identity("server", self.ca)
        self.client = self.identity("client", self.ca)

    def issue(self, name):
        ca, key = self.root / name, self.root / (name + ".key")
        config = self.root / "ca.cnf"
        config.write_text("[req]\ndistinguished_name=dn\n[dn]\n[ca]\n"
                          "basicConstraints=critical,CA:TRUE\nkeyUsage=critical,keyCertSign\nsubjectKeyIdentifier=hash\n")
        openssl("req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1", "-config",
                config, "-extensions", "ca", "-subj", "/CN=" + name, "-keyout", key, "-out", ca)
        return ca, key

    def identity(self, name, issuer):
        cert, key = self.root / name, self.root / (name + ".key")
        req, ext = self.root / "request", self.root / "extensions"
        ext.write_text("basicConstraints=critical,CA:FALSE\nsubjectKeyIdentifier=hash\nauthorityKeyIdentifier=keyid:always\n" + (
            "extendedKeyUsage=serverAuth\nsubjectAltName=IP:127.0.0.1\n"
            if name == "server" else "extendedKeyUsage=clientAuth\n"))
        openssl("req", "-newkey", "rsa:2048", "-nodes", "-subj", "/CN=" + name, "-keyout",
                key, "-out", req)
        openssl("x509", "-req", "-in", req, "-CA", issuer[0], "-CAkey", issuer[1],
                "-set_serial", str(secrets.randbits(120) + 1), "-days", "1", "-sha256",
                "-extfile", ext, "-out", cert)
        return dict(FP_TLS_CA=str(issuer[0]), FP_TLS_CERT=str(cert), FP_TLS_KEY=str(key))

    def start(self, config, rejection=None):
        proc = subprocess.Popen([BIN, "serve", ":memory:"], env={**self.env, **config},
                                stderr=subprocess.PIPE, text=True)
        self.addCleanup(proc.stderr.close)
        self.addCleanup(proc.wait, 5)
        self.addCleanup(proc.kill)
        if rejection:
            err = proc.communicate(timeout=5)[1]
            self.assertNotEqual(proc.returncode, 0)
            self.assertNotIn("listening", err)
            self.assertIn(rejection, err)
            return
        with selectors.DefaultSelector() as sel:
            sel.register(proc.stderr, selectors.EVENT_READ)
            self.assertTrue(sel.select(5), "runner did not start")
            line = proc.stderr.readline().strip()
        self.assertTrue(line.startswith("listening 127.0.0.1:"), line)
        self.port = int(line.rsplit(":", 1)[1])

    def connect(self, identity=None, ca=None):
        ctx = ssl.create_default_context(cafile=ca or self.client["FP_TLS_CA"])
        if identity:
            ctx.load_cert_chain(identity["FP_TLS_CERT"], identity["FP_TLS_KEY"])
        conn = http.HTTPSConnection(HOST, self.port, context=ctx, timeout=3)
        self.addCleanup(conn.close)
        return conn

    def get(self, conn, status=200):
        conn.request("GET", "/v2/capacity", headers=self.headers if status == 200 else {})
        res = conn.getresponse()
        self.assertEqual(res.status, status)
        data = res.read()
        if status == 200:
            self.assertEqual(json.loads(data)["runner"], "local")

    def test_loopback_default(self):
        self.start({})
        conn = http.HTTPConnection(HOST, self.port, timeout=3)
        self.addCleanup(conn.close)
        self.get(conn)

    def test_configuration(self):
        for bind in ("0.0.0.0", "::", "192.0.2.1"):
            self.start({"FP_BIND": bind}, "mutual TLS")
        for missing in self.server:
            self.start({k: v for k, v in self.server.items() if k != missing}, missing)
        self.start(dict(self.server, FP_TLS_KEY=self.client["FP_TLS_KEY"]), "key")

    def test_mutual_tls(self):
        self.start(self.server)
        with socket.create_connection((HOST, self.port), timeout=3):  # stalled handshake
            conn = self.connect(self.client)
            self.get(conn)
            original = conn.sock
            self.assertIsNotNone(original)
            self.get(conn, 401)
            self.get(conn)
            self.assertIs(conn.sock, original)
        rogue = self.identity("rogue", self.issue("other"))
        for identity in (None, rogue):
            with self.assertRaises((ssl.SSLError, ConnectionResetError, http.RemoteDisconnected)):
                self.get(self.connect(identity))
        with self.assertRaises(ssl.SSLCertVerificationError):
            self.get(self.connect(self.client, rogue["FP_TLS_CA"]))
        plain = http.HTTPConnection(HOST, self.port, timeout=3)
        self.addCleanup(plain.close)
        with self.assertRaises((ConnectionResetError, http.BadStatusLine)):
            self.get(plain)
        self.get(conn)

    def fleet_stream(self, scheme, identity):
        manifest = self.root / "fleet.json"
        manifest.write_text(json.dumps([dict(id="local", url=f"{scheme}://{HOST}:{self.port}",
                                             token_env="FP_TOKEN")]))
        waves = "".join(json.dumps([dict(id=f"sq{i}", wasm=i)]) + "\n" for i in range(2))
        result = subprocess.run([BIN, "fleet-stream", "@" + str(manifest)],
                                env={**self.env, **identity}, input=waves, text=True,
                                capture_output=True, check=True, timeout=15)
        return [json.loads(line) for line in result.stdout.splitlines()]

    def test_fleet_stream(self):
        self.start(self.server)
        other = self.issue("untrusted")
        bad = dict(self.client, FP_TLS_CA=str(other[0]))
        failures = self.fleet_stream("https", bad)
        self.assertEqual([r["ok"] for r in failures], [False, False], failures)
        rows = self.fleet_stream("https", self.client)
        self.assertEqual([r["ok"] for r in rows], [True, True], rows)

    def test_fleet_no_downgrade(self):
        self.start({})
        refused = self.fleet_stream("http", self.client)
        self.assertEqual([r["ok"] for r in refused], [False, False], refused)
        legacy = self.fleet_stream("http", {})
        self.assertEqual([r["ok"] for r in legacy], [True, True], legacy)


if __name__ == "__main__":
    unittest.main()
