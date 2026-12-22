//! Non-KVM contract tests: local process and real Unix sockets, not a VM.
pub mod adapter {
    include!("../src/firecracker.rs");

    #[tokio::test]
    async fn non_kvm_lifecycle() -> Result<()> {
        let root = env::temp_dir()
            .canonicalize()?
            .join(format!("f{}", &Uuid::new_v4().simple().to_string()[..7]));
        fs::create_dir(&root)?;
        let mut config = Config {
            root: root.clone(),
            binary: PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/firecracker_peer.py"),
            state: root.join("state"),
            memory: root.join("mem"),
            budget: Duration::from_secs(3),
        };
        let id = Uuid::new_v4().to_string();
        for (mode, error) in [
            ("echo", ""),
            ("api", "snapshot load"),
            ("exit", "exited early"),
            ("badack", "handshake"),
            ("stale", "attempt"),
            ("invalid", "guest response"),
            ("oversize", "limit"),
            ("hang", "deadline"),
        ] {
            fs::write(&config.state, mode)?;
            if mode == "hang" {
                config.budget = Duration::from_millis(500);
            }
            let r = launch(&config, json!({"path":"ignored"}), &id).await;
            if error.is_empty() {
                let v = r?;
                assert_eq!(v["result"], json!({"path":"ignored"}));
                assert!(v["restore_us"].is_u64());
                assert_eq!(v["warm"], false);
            } else {
                assert!(r.unwrap_err().to_string().contains(error), "{mode}");
            }
            assert_eq!(fs::read_dir(&root)?.count(), 1);
        }
        assert!(
            launch(&config, json!("x".repeat(65536)), &id)
                .await
                .unwrap_err()
                .to_string()
                .contains("limit")
        );
        fs::remove_dir_all(root)?;
        Ok(())
    }
    fn fixture(mode: &str) -> Result<Config> {
        let root = env::temp_dir()
            .canonicalize()?
            .join(format!("f{}", &Uuid::new_v4().simple().to_string()[..7]));
        fs::create_dir(&root)?;
        fs::write(root.join("state"), mode)?;
        Ok(Config {
            binary: PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/firecracker_peer.py"),
            state: root.join("state"),
            memory: root.join("mem"),
            root,
            budget: Duration::from_secs(3),
        })
    }
    fn stock(root: &Path) -> Vec<String> {
        fs::read_dir(root)
            .unwrap()
            .flatten()
            .filter(|d| d.path().is_dir())
            .map(|d| d.file_name().into_string().unwrap())
            .collect()
    }
    #[tokio::test]
    async fn warm_one_shot_and_drain() -> Result<()> {
        let cfg = fixture("echo")?;
        let root = cfg.root.clone();
        let pool = fc_pool::Pool::start(cfg, 2).await?;
        let before = stock(&root);
        assert_eq!(before.len(), 2);
        assert!(
            pool.run(json!("x".repeat(LIMIT)), "big", true)
                .await
                .is_err()
        );
        let mut seen = std::collections::HashSet::new();
        let jobs = (0..6).map(|i| {
            let pool = &pool;
            async move { (i, pool.run(json!(i), &i.to_string(), false).await) }
        });
        for (i, res) in futures_util::future::join_all(jobs).await {
            let v = res?;
            assert_eq!(v["warm"], true);
            assert_eq!(v["result"], i);
            let id = v["vm_id"].as_str().unwrap().to_owned();
            if i < 2 {
                assert!(before.contains(&id));
                assert_eq!(v["ready_before_dispatch"], true);
            }
            assert!(!root.join(&id).exists());
            assert!(seen.insert(id));
            assert!(v["checkout_us"].is_u64());
            assert!(stock(&root).len() <= 2);
        }
        pool.shutdown().await?;
        assert!(pool.run(json!(1), "late", false).await.is_err());
        assert!(stock(&root).is_empty());
        fs::remove_dir_all(root)?;
        Ok(())
    }
    #[tokio::test]
    async fn warm_fail_closed() -> Result<()> {
        let cfg = fixture("badack")?;
        let root = cfg.root.clone();
        let err = fc_pool::Pool::start(cfg, 2).await.err().unwrap();
        assert!(format!("{err:#}").contains("handshake"));
        assert!(stock(&root).is_empty());
        fs::remove_dir_all(root)?;
        let cfg = fixture("stale")?;
        let root = cfg.root.clone();
        let pool = fc_pool::Pool::start(cfg, 1).await?;
        fs::write(root.join("state"), "api")?;
        assert!(
            pool.run(json!(1), "one", true)
                .await
                .unwrap_err()
                .to_string()
                .contains("mismatch")
        );
        assert!(pool.run(json!(2), "two", false).await.is_err());
        assert!(pool.shutdown().await.is_err());
        assert!(stock(&root).is_empty());
        fs::remove_dir_all(root)?;
        Ok(())
    }
    #[tokio::test]
    async fn idle_death_closes_pool() -> Result<()> {
        let cfg = fixture("idle_exit")?;
        let root = cfg.root.clone();
        let pool = fc_pool::Pool::start(cfg, 1).await?;
        fs::write(root.join("exit"), "")?;
        timeout(Duration::from_secs(2), async {
            while pool.open() {
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .context("still advertising dead VMM")?;
        assert!(
            pool.shutdown()
                .await
                .unwrap_err()
                .to_string()
                .contains("idle")
        );
        assert!(stock(&root).is_empty());
        fs::remove_dir_all(root)?;
        Ok(())
    }
    #[tokio::test]
    async fn cancelled_checkout_never_replays() -> Result<()> {
        let cfg = fixture("hold")?;
        let root = cfg.root.clone();
        let pool = std::sync::Arc::new(fc_pool::Pool::start(cfg, 1).await?);
        let first = stock(&root);
        let p = pool.clone();
        let task = tokio::spawn(async move { p.run(json!(1), "one", true).await });
        timeout(Duration::from_secs(2), async {
            while !root.join("attempts").exists() {
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await?;
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        fs::write(root.join("release"), "")?;
        let second = pool.run(json!(2), "two", false).await?;
        assert_ne!(second["vm_id"], first[0]);
        pool.shutdown().await?;
        assert_eq!(fs::read_to_string(root.join("attempts"))?, "one\ntwo\n");
        assert!(stock(&root).is_empty());
        fs::remove_dir_all(root)?;
        Ok(())
    }
    #[tokio::test]
    async fn warm_requires_serve() -> Result<()> {
        // A separate invocation avoids mutating the process environment in a parallel test.
        if env::var_os("FC_TEST_NON_SERVE").is_none() {
            let status = Command::new(env::current_exe()?)
                .env_clear()
                .env("FC_TEST_NON_SERVE", "1")
                .env("FP_FC_WARM", "1")
                .args(["--exact", "adapter::warm_requires_serve"])
                .status()
                .await?;
            ensure!(status.success());
        } else {
            assert!(
                warmup()
                    .await
                    .unwrap_err()
                    .to_string()
                    .contains("requires serve")
            );
            assert!(!enabled());
            assert!(
                run(json!(1), "never")
                    .await
                    .unwrap_err()
                    .to_string()
                    .contains("requires serve")
            );
            shutdown().await?;
        }
        Ok(())
    }
    #[test]
    fn warm_bounds() {
        for bad in ["-1", "x", "", "33"] {
            assert!(fc_pool::count(bad).is_err());
        }
        assert_eq!(fc_pool::count("0").unwrap(), 0);
        assert_eq!(fc_pool::count("2").unwrap(), 2);
    }
    #[cfg(not(target_os = "linux"))]
    #[tokio::test]
    async fn non_kvm_disabled() {
        assert!(!enabled());
        assert!(run(json!(1), "attempt").await.is_err());
    }
}
