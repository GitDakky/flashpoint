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
            prefetch_limit: 0,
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
                assert!(v.get("prefetch_bytes").is_none() && v.get("prefetch_us").is_none());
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
            prefetch_limit: 0,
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
    async fn prefetch_once_for_cold_and_replacements() -> Result<()> {
        let mut cfg = fixture("echo")?;
        let root = cfg.root.clone();
        let _cleanup = Work(root.clone());
        cfg.prefetch_limit = 1 << 20;
        let original = vec![42u8; (1 << 20) + 19];
        fs::write(&cfg.memory, &original)?;
        let (a, b) = tokio::join!(launch(&cfg, json!(1), "a"), launch(&cfg, json!(2), "b"));
        let first = prefetch(&cfg).await?.unwrap();
        assert!(std::ptr::eq(first, prefetch(&cfg).await?.unwrap()));
        let a = a?;
        let b = b?;
        assert_eq!(a["prefetch_bytes"], 1 << 20);
        assert!(a["prefetch_us"].is_u64());
        assert_eq!(a["prefetch_us"], b["prefetch_us"]);
        assert_ne!(a["vm_id"], b["vm_id"]);
        let pool = fc_pool::Pool::start(cfg, 1).await?;
        let c = pool.run(json!(3), "c", true).await?;
        let d = pool.run(json!(4), "d", false).await?;
        pool.shutdown().await?;
        assert_ne!(c["vm_id"], d["vm_id"]);
        assert_eq!(d["prefetch_us"], a["prefetch_us"]);
        assert_eq!(fs::read(root.join("mem"))?, original);
        fs::write(root.join("new"), original)?;
        fs::rename(root.join("new"), root.join("mem"))?;
        let mut changed = fixture("echo")?;
        let _other = Work(changed.root.clone());
        changed.memory = root.join("mem");
        changed.prefetch_limit = 1 << 20;
        assert!(
            launch(&changed, json!(0), "e")
                .await
                .unwrap_err()
                .to_string()
                .contains("memory changed")
        );
        assert!(stock(&root).is_empty());
        Ok(())
    }
    #[test]
    fn prefetch_short_and_invalid_files() -> Result<()> {
        let cfg = fixture("echo")?;
        let _cleanup = Work(cfg.root.clone());
        assert!(read_prefix(&cfg.memory, 1024).is_err());
        fs::write(&cfg.memory, [])?;
        assert!(read_prefix(&cfg.memory, 1024).is_err());
        fs::write(&cfg.memory, b"abc")?;
        assert_eq!(read_prefix(&cfg.memory, 1024)?.bytes, 3);
        fs::set_permissions(&cfg.memory, fs::Permissions::from_mode(0o666))?;
        assert!(read_prefix(&cfg.memory, 1024).is_err());
        Ok(())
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
    #[tokio::test]
    async fn invalid_prefetch_blocks_startup() -> Result<()> {
        if env::var_os("FP_TEST_PREFETCH").is_some() {
            if let Ok(expected) = env::var("FP_TEST_EXPECTED") {
                assert_eq!(prefetch_bytes()?, expected.parse::<u64>()? << 20);
                return Ok(());
            }
            let err = warmup().await.unwrap_err();
            assert!(format!("{err:#}").contains("FP_FC_PREFETCH_MIB"));
        } else {
            for value in [None, Some("0"), Some("1"), Some("256")] {
                let mut command = Command::new(env::current_exe()?);
                command
                    .env_clear()
                    .env("FP_TEST_PREFETCH", "1")
                    .env("FP_TEST_EXPECTED", value.unwrap_or("0"));
                if let Some(v) = value {
                    command.env("FP_FC_PREFETCH_MIB", v);
                }
                let output = command
                    .args(["--exact", "adapter::invalid_prefetch_blocks_startup"])
                    .output()
                    .await?;
                ensure!(output.status.success(), "failed {value:?}");
            }
            for value in ["", "-1", "+1", " 1", "257", "1.5", "999999999999999999999"] {
                let output = Command::new(env::current_exe()?)
                    .env_clear()
                    .env("FP_TEST_PREFETCH", "1")
                    .env("FP_FC_PREFETCH_MIB", value)
                    .args(["--exact", "adapter::invalid_prefetch_blocks_startup"])
                    .output()
                    .await?;
                ensure!(output.status.success(), "accepted {value:?}");
            }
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
