use std::{
    io::Write,
    process::{Command, Output, Stdio},
};
#[test]
#[ignore = "requires pinned local Docker image"]
fn docker_isolation() {
    let r = run(
        r#"[{"id":"locked","argv":["/bin/sh","-ec","test $(id -u) = 65534; test ! -e /var/run/docker.sock; test ! -e /sys/class/net/eth0; grep -q '^NoNewPrivs:.*1' /proc/self/status; grep -q '^CapEff:.*0000000000000000' /proc/self/status; grep -q '^Seccomp:.*2' /proc/self/status; grep -q ' / .*ro,' /proc/mounts; echo protected"]}]"#,
    );
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stdout));
    assert!(String::from_utf8_lossy(&r.stdout).contains("protected"));
}
#[test]
fn no_mission_policy_override() {
    for request in [
        r#"[{"id":"a","wasm":1,"privileged":true}]"#,
        r#"[{"id":"b","wasm":1,"argv":["echo"]}]"#,
        r#"[{"id":"c","wasm":1,"image":"external"}]"#,
    ] {
        assert!(!run(request).status.success());
    }
}
#[test]
fn native_routes_never_fall_back() {
    for kind in ["containerd", "process"] {
        for extra in ["", ",\"wasm\":3"] {
            let request = format!(r#"[{{"id":"native","{kind}":["/bin/echo","literal"]{extra}}}]"#);
            let mut p = Command::new(env!("CARGO_BIN_EXE_flashpoint"))
                .args(["run", ":memory:"])
                .env_clear()
                .env("FP_WASM", "examples/square.wat")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            p.stdin
                .take()
                .unwrap()
                .write_all(request.as_bytes())
                .unwrap();
            let r = p.wait_with_output().unwrap();
            assert!(!r.status.success() && r.stdout.is_empty());
            let msg = String::from_utf8_lossy(&r.stderr);
            assert!(
                if extra.is_empty() {
                    msg.contains("disabled")
                } else {
                    msg.contains("choose one adapter")
                },
                "{msg}"
            );
        }
    }
}
#[test]
fn duplicate_rejected() {
    assert!(
        !run(r#"[{"id":"same","wasm":1},{"id":"same","wasm":2}]"#)
            .status
            .success()
    );
}
fn run(spec: &str) -> Output {
    let mut p = Command::new(env!("CARGO_BIN_EXE_flashpoint"))
        .args(["run", ":memory:"])
        .env("FP_WASM", "examples/square.wat")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    p.stdin.take().unwrap().write_all(spec.as_bytes()).unwrap();
    p.wait_with_output().unwrap()
}
#[test]
fn isolated_square() {
    let r = run(r#"[{"id":"m","wasm":12}]"#);
    assert!(r.status.success());
    assert!(
        String::from_utf8(r.stdout)
            .unwrap()
            .contains("\"output\":144")
    );
}
