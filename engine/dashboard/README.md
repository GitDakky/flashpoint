# Fleet dashboard

From `engine/`, use Python 3.9+ (stdlib only) and a modern browser. Set `FP_TRACE` on the fleet process to the same private, append-only file the reader watches:

```sh
export FP_TRACE="$HOME/flashpoint-events.jsonl"
python3 dashboard/monitor.py --events "$FP_TRACE" --port 8765
# Visit http://127.0.0.1:8765/ — Ctrl-C stops the reader.
```

The reader never creates the trace. Until it exists the page retries. Only `/` and `/events` are served, on IPv4 loopback, without authentication. Other local users may be able to read them. Nothing is sent off-machine. Do not put secrets in identifiers. Keep snapshots private; they contain identifiers and supplied rates. `index.html` is a template, not the preview.

```sh
python3 dashboard/monitor.py --events "$FP_TRACE" --snapshot "$HOME/fleet.html"
# Offline demo from a recorded lab/hot.py result, no event synthesis:
python3 dashboard/monitor.py --evidence "$EVIDENCE_DIR/adaptive5-10000.json" --snapshot dashboard/preview.html
```

Exports require a new filename. Open the HTML directly; no server or external assets are used. Lab evidence displays recorded result flags and shard-relative finish offsets, not task durations. Throughput uses fleet `wall_us`, not the outer harness clock. Runtime kind and plan capacity are unavailable in this format. Mission outputs and attempts are excluded.

## Reading the numbers

- Polling every 500 ms fetches only new validated records after the initial load. Newline terminates a live event. File replacement or observed truncation resets history. Memory scales with file size: rotate **between** waves. Use unique wave IDs and unique mission IDs within each wave. Latest follows the newest plan; choose a wave to pin it.
- The viewer matches `dispatch` and `complete` by wave, runner, kind and ID set. The batch flag applies to all its IDs, not proof of individual success or failure. The `end` flag is separate. IDs without completion become unresolved at end. No dispatch is treated as proof of residency. Capacity is the plan reading, not continuously sampled utilisation.
- Throughput = IDs with a completion (including failed batches) / seconds from plan to latest event in that wave. No rate for a zero interval. A connected reader does not imply a running producer.
- Optionally repeat `--rate "docker=$DOCKER_USD"` or `--rate "*=$DEFAULT_USD"` on either command. Each supplied rate is USD per ID with a completion, including failed batches. Exact kind wins over wildcard. Missing coverage makes the estimate unknown. This is not token billing or host rental cost.

## Browser regression

Only the tests need Playwright and Chromium. Install `playwright` in a test environment and run `python3 -m playwright install chromium`, or use an installed Edge via `BROWSER_CHANNEL=msedge`. Tests start and shut down an ephemeral loopback server. Optional `LAB_PREVIEW` checks the specific adaptive5 snapshot above.

```sh
python3 -B dashboard/test_dashboard.py -v
BROWSER_CHANNEL=msedge LAB_PREVIEW=dashboard/preview.html python3 -B dashboard/test_dashboard.py -v
```
