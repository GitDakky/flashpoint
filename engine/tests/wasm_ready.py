import json, os, tempfile, subprocess as sp
from pathlib import Path

with tempfile.TemporaryDirectory() as d:
    module = Path(d) / "counter.wat"
    module.write_text(
        '(module (global $n (mut i64) (i64.const 0)) (func (export "run") (param i64) (result i64) global.get $n i64.const 1 i64.add global.set $n global.get $n))'
    )

    def launch(n):
        return sp.run(
            [os.getenv("FP_TEST_BIN", "target/debug/flashpoint"), "run", ":memory:"],
            env=dict(FP_WASM=str(module), FP_WASM_READY=str(n)),
            input=json.dumps([dict(id=str(i), wasm=i) for i in range(64)]),
            text=True,
            capture_output=True,
        )

    assert launch(100).returncode != 0
    p = launch(4)
    assert not p.returncode, p.stderr
    rows = json.loads(p.stdout)["results"]
    assert len(rows) == 64 and all(r["output"] == 1 for r in rows)
    module.write_text("(module (func $bad unreachable) (start $bad))")
    assert launch(1).returncode != 0
    print("bounded preinstantiation, isolated globals and start trap passed")
