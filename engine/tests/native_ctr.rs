#[path = "../src/native_ctr.rs"]
mod native_ctr;
use native_ctr::*;

#[tokio::test]
async fn refuses_invalid_command_before_daemon() {
    let _ = enabled();
    for args in [vec![], vec!["".into()], vec!["a\0b".into()]] {
        assert!(
            run(args, "probe")
                .await
                .unwrap_err()
                .to_string()
                .contains("argv")
        );
    }
}

#[test]
fn hardened_spec_preserves_arguments() {
    let args = vec!["/bin/echo".into(), "$() ; a b".into()];
    let s = spec("/trusted", &args);
    assert_eq!(s["process"]["args"], serde_json::json!(args));
    assert_eq!(s["process"]["user"]["uid"], 65534);
    assert_eq!(s["process"]["noNewPrivileges"], true);
    assert_eq!(s["root"]["readonly"], true);
    assert_eq!(s["linux"]["resources"]["memory"]["limit"], 128 << 20);
    assert!(
        s["linux"]["namespaces"]
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n["type"] == "network")
    );
}

#[tokio::test]
async fn fifo_is_bounded_and_removed() {
    for n in [0, 65536, 65537] {
        let pipes = Pipes::new(&std::env::temp_dir()).unwrap();
        let path = pipes.stdout.clone();
        let writer = tokio::task::spawn_blocking(move || std::fs::write(path, vec![b'x'; n]));
        let ((), out) = tokio::join!(
            async {
                writer.await.unwrap().unwrap();
                pipes.release()
            },
            pipes.read()
        );
        if n <= 65536 {
            assert_eq!(out.unwrap().len(), n);
        } else {
            assert!(out.unwrap_err().to_string().contains("output limit"));
        }
        let path = pipes.stdout.clone();
        pipes.close().unwrap();
        assert!(!std::path::Path::new(&path).exists());
    }
}

#[tokio::test]
#[ignore = "requires explicitly configured isolated Linux containerd lab"]
async fn live_echo() {
    assert!(enabled());
    let out = run(vec!["/bin/echo".into(), "literal $x".into()], "probe")
        .await
        .unwrap();
    assert_eq!(out["stdout"], "literal $x\n");
    assert!(
        run(vec!["/bin/busybox".into(), "false".into()], "probe")
            .await
            .unwrap_err()
            .to_string()
            .contains("exit 1")
    );
}
#[test]
fn rootfs_layout_rejects_drift() {
    use std::{
        fs,
        os::unix::fs::{MetadataExt, PermissionsExt, symlink},
    };
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let uid = root.metadata().unwrap().uid();
    for dir in ["", "lib", "bin", "dev", "proc"] {
        let d = root.join(dir);
        fs::create_dir_all(&d).unwrap();
        fs::set_permissions(d, fs::Permissions::from_mode(0o755)).unwrap();
    }
    for binary in ["bin/busybox", "lib/ld-musl-x86_64.so.1"] {
        let f = root.join(binary);
        fs::write(&f, b"layout fixture").unwrap();
        fs::set_permissions(f, fs::Permissions::from_mode(0o555)).unwrap();
    }
    symlink("busybox", root.join("bin/echo")).unwrap();
    check_layout(root, uid).unwrap();
    fs::set_permissions(root.join("bin"), fs::Permissions::from_mode(0o700)).unwrap();
    assert!(check_layout(root, uid).is_err());
    fs::set_permissions(root.join("bin"), fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(root.join("dev/unexpected"), b"data").unwrap();
    assert!(check_layout(root, uid).is_err());
    fs::remove_file(root.join("dev/unexpected")).unwrap();
    fs::remove_file(root.join("bin/echo")).unwrap();
    symlink("/elsewhere", root.join("bin/echo")).unwrap();
    assert!(check_layout(root, uid).is_err());
}

#[tokio::test]
#[ignore = "requires explicitly configured isolated Linux containerd lab"]
async fn live_deadline() {
    let err = run(
        vec!["/bin/busybox".into(), "sleep".into(), "60".into()],
        "probe",
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("execution timeout"), "{err:#}");
}
#[test]
fn snapshot_selection_does_not_require_host_root() {
    if std::env::var_os("FP_CONFIG_TEST_CHILD").is_some() {
        assert!(enabled());
        return;
    }
    let result = std::process::Command::new(std::env::current_exe().unwrap())
        .env_clear()
        .env("FP_CONFIG_TEST_CHILD", "1")
        .env("FP_CTR_SNAPSHOT_PARENT", "fp-base-lab")
        .args(["--exact", "snapshot_selection_does_not_require_host_root"])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stdout)
    );
}
