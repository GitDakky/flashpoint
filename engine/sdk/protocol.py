"""Run from sdk/: real v2 server, Python, Rust and MCP over pipes."""
import json
import os
from pathlib import Path
import re
import secrets
import select
import subprocess as sp
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parent.parent


class Protocol(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        tmp = tempfile.TemporaryDirectory(dir=ROOT / "sdk")
        cls.addClassCleanup(tmp.cleanup)
        cls.env = {"FP_TOKEN": secrets.token_hex(32), "FP_PORT": "0",
                   "FP_WASM": "examples/square.wat"}
        runner = sp.Popen(["target/release/flashpoint", "serve", tmp.name + "/db"],
                          cwd=ROOT, env=cls.env, stderr=sp.PIPE, text=True)
        cls.addClassCleanup(runner.stderr.close)
        cls.addClassCleanup(runner.wait, 5)
        cls.addClassCleanup(runner.terminate)
        if not select.select([runner.stderr], [], [], 10)[0]:
            raise TimeoutError("runner startup")
        line = runner.stderr.readline().strip()
        match = re.fullmatch(r"listening 127\.0\.0\.1:(\d+)", line)
        if not match:
            raise RuntimeError(line)
        cls.env["FP_PORT"] = match[1]

    def test_python(self):
        from flashpoint_client import Client, HTTPError
        c = Client.from_env(self.env)
        for bad in ("../waves", "", "é", "a" * 101):
            with self.assertRaises(ValueError):
                c.get_mission(bad)
        with self.assertRaises(ValueError):
            Client(int(self.env["FP_PORT"]), "short")
        with self.assertRaises(HTTPError) as err:
            Client(int(self.env["FP_PORT"]), "x" * 32).get_mission("py")
        self.assertEqual(err.exception.status, 401)
        jobs = [{"id": "py", "wasm": 3}, {"id": "py2", "wasm": -4}]
        wave = c.submit_wave(jobs)
        self.assertTrue(wave["ok"])
        self.assertEqual({r["id"]: r["output"] for r in wave["results"]},
                         {"py": 9, "py2": 16})
        for row in wave["results"]:
            self.assertEqual(c.get_mission(row["id"])["result"], row)
        with self.assertRaises(HTTPError) as err:
            c.submit_wave(jobs)
        self.assertEqual(err.exception.status, 409)

    def test_rust(self):
        env = {k: os.environ[k] for k in ("HOME", "PATH", "TMPDIR", "CARGO_HOME",
                                         "RUSTUP_HOME") if k in os.environ}
        sp.run(["cargo", "test", "--locked", "--test", "wire", "--", "--include-ignored"],
               env={**env, **self.env}, check=True, timeout=180)

    def rpc(self, opt_in, *calls):
        init = {"method": "initialize", "id": 0, "params": {
            "protocolVersion": "2025-06-18", "capabilities": {},
            "clientInfo": {"name": "test", "version": "1"}}}
        requests = [init, {"method": "notifications/initialized"},
                    {"method": "tools/list", "id": 1}, {"method": "ping", "id": 2}]
        for i, (name, args) in enumerate(calls, 3):
            requests.append({"method": "tools/call", "id": i,
                             "params": {"name": name, "arguments": args}})
        data = ''.join(json.dumps(dict(r, jsonrpc="2.0")) + "\n" for r in requests)
        proc = sp.run([sys.executable, "-m", "flashpoint_client.mcp"],
                      env={**self.env, "FP_MCP_ALLOW_COMMANDS": opt_in},
                      input=data, capture_output=True, text=True, timeout=10)
        self.assertNotIn(self.env["FP_TOKEN"], proc.stdout + proc.stderr)
        self.assertEqual(proc.returncode, 0, proc.stderr)
        replies = [json.loads(line) for line in proc.stdout.splitlines()]
        self.assertEqual([r["id"] for r in replies], list(range(len(calls) + 3)))
        self.assertEqual(replies[0]["result"]["protocolVersion"], "2025-06-18")
        self.assertEqual(replies[2]["result"], {})
        tools = replies[1]["result"]["tools"]
        self.assertEqual({t["name"] for t in tools}, {"submit_wave", "get_mission"})
        self.assertEqual("argv" in json.dumps(tools), opt_in == "1")
        return [r["result"] for r in replies[3:]]

    def test_mcp(self):
        job = {"id": "stdio", "wasm": 6}
        wave, receipt, missing = self.rpc("", ("submit_wave", {"missions": [job]}),
                                         ("get_mission", {"id": "stdio"}),
                                         ("get_mission", {"id": "absent"}))
        self.assertEqual(wave["structuredContent"]["results"][0]["output"], 36)
        self.assertEqual(json.loads(receipt["content"][0]["text"])["result"]["output"], 36)
        self.assertTrue(missing["isError"])
        self.assertIn("404", missing["content"][0]["text"])

    def test_command_policy(self):
        cmd = ("submit_wave", {"missions": [{"id": "cmd", "argv": ["/bin/true"]}]})
        for key in ("argv", "microvm", "broker", "payload"):
            mixed = {"id": "x", "wasm": 1, key: ["/bin/true"]}
            denied, = self.rpc("true", ("submit_wave", {"missions": [mixed]}))
            self.assertTrue(denied["isError"])
            self.assertIn("disabled", denied["content"][0]["text"])
        denied, = self.rpc("", cmd)
        self.assertIn("disabled", denied["content"][0]["text"])
        forwarded, = self.rpc("1", cmd)
        # No Docker configured: runner rejects it, not the MCP policy.
        self.assertIn("422", forwarded["content"][0]["text"])


if __name__ == "__main__":
    unittest.main(verbosity=2)
