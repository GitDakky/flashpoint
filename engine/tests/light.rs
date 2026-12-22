mod adapter {
    include!("../src/light.rs");

    #[test]
    fn literal_arguments_and_isolation() {
        let argv = vec!["/bin/echo".into(), "$(id); *".into(), "--bind".into()];
        let cmd = launcher(Path::new("/trusted"), &argv, "t1").unwrap();
        let c = cmd.as_std();
        assert_eq!(c.get_program(), "/usr/bin/setpriv");
        let args: Vec<_> = c.get_args().map(|s| s.to_str().unwrap()).collect();
        assert_eq!(
            args,
            [
                "--reuid=65534",
                "--regid=65534",
                "--clear-groups",
                "--no-new-privs",
                "/usr/bin/prlimit",
                "--as=134217728",
                "--cpu=5",
                "--nproc=64",
                "--nofile=64",
                "--core=0",
                "--",
                "/usr/bin/bwrap",
                "--unshare-user",
                "--uid",
                "65534",
                "--gid",
                "65534",
                "--unshare-net",
                "--unshare-pid",
                "--unshare-ipc",
                "--unshare-uts",
                "--cap-drop",
                "ALL",
                "--die-with-parent",
                "--new-session",
                "--clearenv",
                "--setenv",
                "PATH",
                "/bin",
                "--setenv",
                "FP_ATTEMPT",
                "t1",
                "--chdir",
                "/",
                "--ro-bind",
                "/trusted",
                "/",
                "--",
                "/bin/echo",
                "$(id); *",
                "--bind"
            ]
        );
        for bad in [
            vec![],
            vec!["--bind".into()],
            vec!["/bin/echo".into(), "\0".into()],
            vec!["x".repeat(8193)],
            vec!["x".into(); 129],
        ] {
            assert!(launcher(Path::new("/trusted"), &bad, "t1").is_err());
        }
    }

    #[test]
    fn minimal_tree_only() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
        let root = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir(&root).unwrap();
        let uid = root.metadata().unwrap().uid();
        for dir in ["bin", "dev", "lib", "proc"] {
            std::fs::create_dir(root.join(dir)).unwrap();
        }
        for file in ["bin/busybox", "lib/ld-musl-x86_64.so.1"] {
            std::fs::write(root.join(file), b"fixture").unwrap();
            std::fs::set_permissions(root.join(file), std::fs::Permissions::from_mode(0o555))
                .unwrap();
        }
        symlink("busybox", root.join("bin/echo")).unwrap();
        check_tree(&root, uid).unwrap();
        std::fs::write(root.join("dev/secret"), b"x").unwrap();
        assert!(check_tree(&root, uid).is_err());
        std::fs::remove_file(root.join("dev/secret")).unwrap();
        std::fs::remove_file(root.join("bin/echo")).unwrap();
        symlink("/bin/sh", root.join("bin/echo")).unwrap();
        assert!(check_tree(&root, uid).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn supervision() {
        // Test the supervisor alone with fixed local utilities, never user input.
        let short = Duration::from_millis(100);
        let mut cmd = Command::new("/bin/echo");
        cmd.arg("literal");
        assert_eq!(
            supervise(cmd, Duration::from_secs(2)).await.unwrap(),
            "literal\n"
        );
        let mut cmd = Command::new("/bin/sleep");
        cmd.arg("10");
        let start = std::time::Instant::now();
        assert!(
            supervise(cmd, short)
                .await
                .unwrap_err()
                .to_string()
                .contains("timeout")
        );
        assert!(start.elapsed() < Duration::from_secs(3));
        assert!(
            supervise(Command::new("/usr/bin/yes"), Duration::from_secs(2))
                .await
                .unwrap_err()
                .to_string()
                .contains("output limit")
        );
    }

    #[tokio::test]
    async fn public_entry() {
        let result = run(vec!["/bin/echo".into(), "$(id)".into()], "smoke").await;
        if std::env::var_os("FP_LIGHT_ROOTFS").is_none() || !cfg!(target_os = "linux") {
            assert!(!enabled());
            assert!(result.is_err());
        } else {
            assert!(enabled());
            assert_eq!(result.unwrap()["stdout"], "$(id)\n");
            let id = run(vec!["/bin/busybox".into(), "id".into(), "-u".into()], "uid")
                .await
                .unwrap();
            assert_eq!(id["stdout"], "65534\n");
        }
    }
}
