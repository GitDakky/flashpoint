"""Read-only Flashpoint event viewer and portable snapshot exporter."""

import argparse
import json
import math
import os
import secrets
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import parse_qs, urlsplit

TEMPLATE = Path(__file__).with_name("index.html").read_text(encoding="utf8")


def require(condition):
    if not condition:
        raise ValueError("Invalid fleet record")


def name(x):
    return isinstance(x, str) and bool(x)


def number(x):
    return type(x) in (int, float) and 0 <= x <= 2**53 - 1


def validate(x):
    event = x["event"]
    require(name(x["wave"]) and number(x["ts_ms"]) and x["ts_ms"] <= 8640000000000000)
    fields = {"event", "wave", "ts_ms"}
    if event == "plan":
        fields.update(["total", "runners"])
        require(
            type(x["total"]) is int
            and number(x["total"])
            and isinstance(x["runners"], list)
        )
        for r in x["runners"]:
            require(set(r) == {"id", "free", "slots", "ready"} and name(r["id"]))
            require(number(r["free"]) and number(r["slots"]))
            require(
                set(r["ready"]) == {"docker", "microvm"}
                and all(number(v) or type(v) is bool for v in r["ready"].values())
            )
    elif event in ("dispatch", "complete"):
        fields.update(["runner", "kind", "ids"])
        require(
            name(x["runner"])
            and name(x["kind"])
            and isinstance(x["ids"], list)
            and x["ids"]
            and all(map(name, x["ids"]))
        )
        if event == "complete":
            fields.add("elapsed_us")
            require(number(x["elapsed_us"]))
    else:
        require(event == "end")
    if event in ("end", "complete"):
        fields.add("ok")
        require(type(x["ok"]) is bool)
    require(set(x) == fields)
    return x


class Tail:
    def __init__(self, path):
        self.path = path
        self.lock = threading.Lock()
        self.reset(None)

    def reset(self, identity):
        self.identity = identity
        self.offset = self.bad = 0
        self.anchor = b""
        self.events = []
        self.generation = secrets.token_hex(12)

    def read(self, generation="", cursor=0, export=False):
        with self.lock, self.path.open("rb") as f:
            stat = os.fstat(f.fileno())
            identity = stat.st_dev, stat.st_ino
            f.seek(self.offset - len(self.anchor))
            if (
                identity != self.identity
                or stat.st_size < self.offset
                or f.read(len(self.anchor)) != self.anchor
            ):
                self.reset(identity)
            f.seek(self.offset)
            partial = False
            while f.tell() < stat.st_size:
                line = f.readline(stat.st_size - f.tell())
                if not line.endswith(b"\n") and not export:
                    partial = True
                    break
                try:
                    self.events.append(validate(json.loads(line.decode("utf8"))))
                except (
                    KeyError,
                    TypeError,
                    ValueError,
                    AttributeError,
                    RecursionError,
                ):
                    self.bad += 1
                self.offset = f.tell()
                self.anchor = line[-128:]
            reset = generation != self.generation or not 0 <= cursor <= len(self.events)
            return {
                "generation": self.generation,
                "reset": reset,
                "cursor": len(self.events),
                "events": self.events[0 if reset else cursor :],
                "bad": self.bad,
                "partial": partial,
            }


def evidence(path):
    """Project lab/hot.py results without fabricating a plan or timestamps."""
    data = json.loads(path.read_bytes())
    require(number(data["wall_us"]) and type(data["ok"]) is bool)
    batches = []
    for shard in data["shards"]:
        wave = shard["wave"]
        require(name(shard["runner"]) and number(wave["elapsed_us"]))
        results = []
        for row in wave["results"]:
            require(
                name(row["id"])
                and type(row["ok"]) is bool
                and number(row["finished_us"])
            )
            results.append([row["id"], row["ok"], row["finished_us"]])
        batches.append(
            {
                "runner": shard["runner"],
                "elapsed": wave["elapsed_us"],
                "results": results,
            }
        )
    return {
        "label": path.stem,
        "wall": data["wall_us"],
        "ok": data["ok"],
        "batches": batches,
    }


def page(snapshot, rates):
    payload = json.dumps(
        {"snapshot": snapshot, "rates": rates}, allow_nan=False, separators=(",", ":")
    )
    html = (
        TEMPLATE
        if snapshot is None
        else TEMPLATE.replace("connect-src 'self'", "connect-src 'none'")
    )
    return html.replace("__FLEET_CONFIG__", payload.replace("<", r"\u003c")).encode()


def server(tail, rates, port):
    html = page(None, rates)

    class Handler(BaseHTTPRequestHandler):
        timeout = 5

        def log_message(self, *args):
            pass

        def do_GET(self):
            host = f"127.0.0.1:{self.server.server_port}"
            if (
                self.headers.get("Host") != host
                or self.headers.get("Origin", "http://" + host) != "http://" + host
            ):
                return self.send_error(403)
            url = urlsplit(self.path)
            if url.path == "/":
                body, mime = html, "text/html"
            elif url.path == "/events":
                query = parse_qs(url.query)
                try:
                    delta = tail.read(
                        query.get("generation", [""])[0],
                        int(query.get("cursor", ["0"])[0]),
                    )
                except ValueError:
                    return self.send_error(400)
                except OSError:
                    return self.send_error(503)
                body, mime = json.dumps(delta).encode(), "application/json"
            else:
                return self.send_error(404)
            self.send_response(200)
            self.send_header("Content-Type", mime + "; charset=utf-8")
            self.send_header("Cache-Control", "no-store")
            self.send_header("Cross-Origin-Resource-Policy", "same-origin")
            self.send_header("X-Content-Type-Options", "nosniff")
            self.send_header("Content-Security-Policy", "frame-ancestors 'none'")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

    return ThreadingHTTPServer(("127.0.0.1", port), Handler)


def main():
    p = argparse.ArgumentParser(description=__doc__)
    source = p.add_mutually_exclusive_group(required=True)
    source.add_argument("--events", type=Path)
    source.add_argument(
        "--evidence", type=Path, help="lab/hot.py result JSON (snapshot only)"
    )
    p.add_argument(
        "--snapshot",
        type=Path,
        help="write a new offline HTML file instead of listening",
    )
    p.add_argument("--port", type=int, default=8765)
    p.add_argument(
        "--rate",
        action="append",
        default=[],
        help="KIND=USD per mission with a completion, or *=default",
    )
    args = p.parse_args()
    rates = {}
    for rate in args.rate:
        kind, _, text = rate.partition("=")
        try:
            value = float(text)
            require(kind and math.isfinite(value) and value >= 0)
        except ValueError:
            p.error("Expected KIND=nonnegative-rate")
        rates[kind] = value
    tail = Tail(args.events)
    if args.snapshot:
        data = (
            {"lab": evidence(args.evidence)}
            if args.evidence
            else tail.read(export=True)
        )
        os.umask(0o077)
        with args.snapshot.open("xb") as output:
            output.write(page(data, rates))
        print(args.snapshot)
    elif args.evidence:
        p.error("--evidence requires --snapshot")
    else:
        with server(tail, rates, args.port) as http:
            print(f"http://127.0.0.1:{http.server_port}/", flush=True)
            try:
                http.serve_forever()
            except KeyboardInterrupt:
                pass


if __name__ == "__main__":
    main()
