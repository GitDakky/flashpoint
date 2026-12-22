# Direct runner transport

`serve` defaults to HTTP on `127.0.0.1:2880`. `FP_BIND` accepts a literal IPv4
or IPv6 address; `FP_PORT` is separate. Non-loopback addresses, including
wildcards, require mutual TLS. Prefer a specific private interface behind a
firewall. Bearer authentication still applies to every API request.

Set **all three** paths on each process to opt in. Any partial configuration
fails closed, even on loopback. Files are read at startup; restart to rotate.

| Variable | Runner (`serve`) | Coordinator (`fleet`, `fleet-stream`, `hot-stream`) |
|---|---|---|
| `FP_TLS_CA` | PEM roots trusted to issue client certificates | PEM roots trusted to issue server certificates |
| `FP_TLS_CERT` | PEM server leaf, then intermediates | PEM client leaf, then intermediates |
| `FP_TLS_KEY` | Matching unencrypted PEM server key | Matching unencrypted PEM client key |

Use dedicated private CAs and separate serverAuth and clientAuth identities.
Restrict key files to their owner. The server SAN must match the manifest DNS
name or IP exactly. Any valid client certificate chaining to the configured
client CA can attempt bearer authentication; there is no per-certificate ACL
or online revocation lookup. Keep per-runner tokens independent and private.
The TLS-enabled coordinator trusts only its configured roots and rejects HTTP,
including loopback. Use a separate process for legacy tunnels. There is no
plaintext retry. Without TLS settings the original fleet URL rules apply.

## Example

With the runner token already supplied through `FP_TOKEN`, a certificate with
IP SAN `127.0.0.1`, and a private writable ledger directory:

```sh
FP_TLS_CA=clients-ca.pem FP_TLS_CERT=runner.pem FP_TLS_KEY=runner.key \
FP_RUNNER_ID=local FP_WASM=examples/square.wat target/debug/flashpoint serve runner.db
```

In a separate shell, put the same bearer secret in `FP_KEY_LOCAL` and use this
trusted `runners.json`:

```json
[{"id":"local","url":"https://127.0.0.1:2880","token_env":"FP_KEY_LOCAL"}]
```

```sh
printf '%s\n' '[{"id":"tls-a","wasm":2}]' '[{"id":"tls-b","wasm":3}]' | \
  FP_TLS_CA=servers-ca.pem FP_TLS_CERT=coordinator.pem FP_TLS_KEY=coordinator.key \
  target/debug/flashpoint fleet-stream @runners.json
```

Keep the stream process alive to reuse the HTTP connection pool across waves.
Connections may be replaced after idle timeouts or disconnection. Use fresh
mission IDs on every run. For remote operation change the bind address, SAN
and manifest together; no SSH, QGA or TLS terminator is required.

## Local verification

From `engine/`, run `cargo build --locked && python3 tests/tls.py -v` with
`openssl` available. Set `FP_TEST_BIN` to test a different build. The suite
creates temporary CAs and identities, starts ephemeral loopback listeners,
checks socket reuse, failed handshakes, bearer enforcement, binding policy and
two WASM waves. No host trust-store changes or remote runners are involved.
