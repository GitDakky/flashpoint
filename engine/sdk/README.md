# Flashpoint v2 clients and stdio MCP

Standalone blocking clients for the Rust runner, not the legacy spawner. No agent framework, engine library or async runtime required. Both use `http://127.0.0.1` only, bypass proxies and do not follow redirects. Supply `FP_PORT` (default `2880`) and the runner's `FP_TOKEN` (at least 32 printable non-space ASCII characters) via a private environment. Use an authenticated local tunnel for remote runners. Never put credentials in jobs or MCP arguments.

## Python 3.9+

From `engine/sdk` or after `python3 -m pip install .` in your own virtual environment. No runtime dependencies beyond the standard library.

```python
from flashpoint_client import Client

client = Client.from_env()  # or Client(port, token, timeout=3600)
wave = client.submit_wave([{"id": "python-1", "wasm": 12}])
print(wave["ok"], client.get_mission("python-1"))
```

## Rust

Add `flashpoint-client = { path = "../engine/sdk" }` (adjust relative path) and `serde_json = "1"` under `[dependencies]`.

```rust
use flashpoint_client::{Client, Error};
use serde_json::json;

fn main() -> Result<(), Error> {
    let client = Client::from_env()?; // or Client::new(port, token)?
    let wave = client.submit_wave(&[json!({"id":"rust-1", "wasm":12})])?;
    println!("{} {}", wave["ok"], client.get_mission("rust-1")?);
    Ok(())
}
```

Both clients send a JSON array to `POST /v2/waves` and fetch receipts with `GET /v2/missions/{id}`. Native clients forward mission objects without filtering adapter fields; use trusted inputs. The server decides which adapters are enabled. Use fresh IDs (`[A-Za-z0-9_-]{1,100}`), 1–10,000 missions, up to 4 MiB per wave. Results are in completion order. Check `ok` on the wave and each result. For `lookup_required`, fetch the receipt; `result: null` means no recorded completion.

Non-200 responses raise Python `HTTPError` (`.status`) or Rust `Error::Http(code)`: e.g. 401 authentication, 404 unknown ID, 409 ledger conflict, 422 invalid job, 429 busy. HTTP success does not guarantee mission success. Allow for transport and decoding failures (Python `OSError`, `http.client.HTTPException`, `ValueError`; Rust `Transport`, `InvalidResponse`). Responses capped at 16 MiB; default HTTP timeout 3600 seconds. No automatic wave retries. A timeout does not cancel execution: query the original IDs on the same runner before deciding what to do next.

## MCP

Launch `python3 -m flashpoint_client.mcp` from `engine/sdk` or use the installed `flashpoint-mcp` entry point. Pass the same private environment to the process. Tools-only, newline JSON-RPC over stdin/stdout; calls run serially. No cancellation. Successful tool results include structured content and JSON text.

- `submit_wave`: `{"missions":[{"id":"mcp-1","wasm":12}]}`
- `get_mission`: `{"id":"mcp-1"}`

By default only the operator's integer WASM module is available for submission. Unknown fields, including other adapters, are denied. **Only** `FP_MCP_ALLOW_COMMANDS=1` at server launch additionally permits `{"id":"cmd-1","argv":["/bin/echo","hello"]}` on an enabled runner. This grants arbitrary commands in the configured container, including shells. Do not enable for untrusted callers. MCP never launches these commands itself. Even without command access callers can consume runner capacity and read any known receipt on that ledger. Use a dedicated runner and treat output as untrusted.

## Local protocol tests

Requires the existing `engine/target/release/flashpoint` binary and `examples/square.wat`. From `engine/sdk`:

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
python3 protocol.py
```

The harness starts `serve` with an ephemeral loopback port, random disposable token and temporary SQLite ledger. It runs both Rust tests (including the otherwise ignored wire test), Python calls and MCP subprocesses. The command opt-in test expects HTTP 422 from the Docker-disabled runner; no container, external API or live credentials required. Cargo dependencies must be cached for offline operation.
