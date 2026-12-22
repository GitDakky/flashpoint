"""Headless tests. Fixtures stay in a private temporary directory."""

import json
import os
import tempfile
import threading
import unittest
from http.client import HTTPConnection
from pathlib import Path

from monitor import Tail, page, server


class Dashboard(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.path = Path(tmp.name) / "events"
        self.path.touch()
        self.tail = Tail(self.path)
        self.plan = {
            "event": "plan",
            "wave": "first",
            "ts_ms": 1000,
            "total": 3,
            "runners": [
                {"id": "r", "free": 2, "slots": 4, "ready": {"docker": 1, "microvm": 0}}
            ],
        }

    def append(self, *events):
        with self.path.open("a") as f:
            for e in events:
                print(json.dumps(e), file=f)

    def test_tail(self):
        self.append(self.plan, dict(self.plan, payload="not permitted"))
        with self.path.open("a") as f:
            f.write("{")
        x = self.tail.read()
        self.assertEqual(x["events"], [self.plan])
        self.assertEqual(x["bad"], 1)
        self.assertTrue(x["partial"])
        with self.path.open("a") as f:
            f.write("}\n")
        y = self.tail.read(x["generation"], x["cursor"])
        self.assertEqual(y["bad"], 2)
        self.assertFalse(y["reset"])
        self.assertFalse(y["events"])
        self.path.write_text("")
        self.assertTrue(self.tail.read(y["generation"], y["cursor"])["reset"])

    def test_browser(self):
        from playwright.sync_api import expect, sync_playwright

        with server(self.tail, {"docker": 0.25}, 0) as http, sync_playwright() as pw:
            thread = threading.Thread(target=http.serve_forever, daemon=True)
            thread.start()
            try:
                host, port = http.server_address
                self.assertEqual(host, "127.0.0.1")
                for method, path, headers, status in [
                    ("POST", "/", {}, 501),
                    ("GET", "/monitor.py", {}, 404),
                    ("GET", "/events", {"Host": "invalid"}, 403),
                ]:
                    c = HTTPConnection(host, port, timeout=3)
                    c.request(method, path, headers=headers)
                    self.assertEqual(c.getresponse().status, status)
                    c.close()
                browser = pw.chromium.launch(
                    channel=os.getenv("BROWSER_CHANNEL") or None
                )
                p = browser.new_page()
                errors = []
                p.on("pageerror", lambda err: errors.append(str(err)))
                p.goto(f"http://{host}:{port}/")
                expect(p.locator("#connection")).to_contain_text("Connected")
                evil = "</script><img src=x onerror=alert(1)>"
                a = {
                    "event": "dispatch",
                    "wave": "first",
                    "ts_ms": 1100,
                    "runner": "r",
                    "kind": "docker",
                    "ids": ["one", evil],
                }
                b = dict(a, ids=["two"])
                self.append(
                    self.plan,
                    a,
                    b,
                    dict(b, event="complete", ts_ms=1200, elapsed_us=100000, ok=False),
                )
                rows = p.locator("tbody tr")
                expect(rows).to_have_count(3)
                expect(rows.nth(2)).to_contain_text("Failed")
                expect(rows.first).to_contain_text("Dispatched")
                self.append(
                    dict(a, event="complete", ts_ms=1900, elapsed_us=800000, ok=True),
                    {"event": "end", "wave": "first", "ts_ms": 2000, "ok": False},
                )
                expect(p.locator("#metrics")).to_contain_text("$0.75")
                expect(p.locator("#metrics")).to_contain_text("3/s")
                expect(p.locator("#state")).to_contain_text("failed")
                expect(p.locator("#lanes")).to_contain_text("2 / 4 free")
                p.select_option("#filter", label="Failed")
                expect(rows).to_have_count(1)
                expect(rows).to_contain_text("two")
                self.append(dict(self.plan, wave="second"))
                expect(p.locator("#state")).to_contain_text("Open")
                p.select_option("#wave", "first")
                expect(rows).to_have_count(1)
                export = self.path.with_suffix(".html")
                export.write_bytes(page(self.tail.read(), {}))
                p.goto(export.as_uri())
                p.select_option("#wave", "first")
                expect(p.locator("tbody")).to_contain_text(evil)
                expect(p.locator("img")).to_have_count(0)
                expect(p.locator("#metrics")).to_contain_text("Unknown")
                if os.getenv("LAB_PREVIEW"):
                    p.goto(Path(os.environ["LAB_PREVIEW"]).resolve().as_uri())
                    expect(p.locator("#metrics")).to_contain_text("494.14/s")
                    expect(rows).to_have_count(50)
                    p.click("#next")
                    expect(p.locator("#count")).to_contain_text("51–100")
                    p.fill("#search", "adaptive5-9999")
                    expect(rows).to_have_count(1)
                    p.screenshot(path=str(self.path.parent / "desktop.png"))
                p.set_viewport_size({"width": 375, "height": 812})
                self.assertTrue(
                    p.evaluate("document.documentElement.scrollWidth<=innerWidth")
                )
                self.assertFalse(errors, errors)
                browser.close()
            finally:
                http.shutdown()
                thread.join()


if __name__ == "__main__":
    unittest.main()
