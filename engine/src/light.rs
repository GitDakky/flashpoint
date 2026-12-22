// Trusted Linux jobs only. Never run a request directly on the host.
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::{Child, Command},
    time::timeout,
};

fn check_tree(root: &Path, owner: u32) -> Result<()> {
    for (dir, entries) in [
        ("", &["bin", "lib", "dev", "proc"][..]),
        ("bin", &["busybox", "echo"]),
        ("lib", &["ld-musl-x86_64.so.1"]),
        ("dev", &[]),
        ("proc", &[]),
    ] {
        let path = if dir.is_empty() {
            root.to_owned()
        } else {
            root.join(dir)
        };
        let m = path.symlink_metadata()?;
        ensure!(
            m.is_dir() && m.uid() == owner && m.mode() & 0o022 == 0,
            "unsafe light directory"
        );
        let mut count = 0;
        for item in fs::read_dir(path)? {
            let name = item?.file_name();
            ensure!(
                entries.iter().any(|&s| name == s),
                "unexpected light rootfs entry"
            );
            count += 1;
        }
        ensure!(count == entries.len(), "incomplete light rootfs");
    }
    for file in ["bin/busybox", "lib/ld-musl-x86_64.so.1"] {
        let m = root.join(file).symlink_metadata()?;
        ensure!(
            m.is_file()
                && m.uid() == owner
                && m.mode() & 0o7777 == 0o555
                && (1..=8 << 20).contains(&m.len()),
            "unsafe light executable"
        );
    }
    ensure!(
        root.join("bin/echo").read_link()? == Path::new("busybox"),
        "unsafe echo link"
    );
    Ok(())
}

fn configured() -> Result<PathBuf> {
    ensure!(
        cfg!(all(target_os = "linux", target_arch = "x86_64")),
        "light requires x86_64 Linux"
    );
    let root = PathBuf::from(std::env::var_os("FP_LIGHT_ROOTFS").context("light disabled")?);
    ensure!(
        root.parent().is_some()
            && root.is_absolute()
            && root.canonicalize()?.as_os_str() == root.as_os_str(),
        "expected canonical light rootfs"
    );
    for ancestor in root.ancestors().skip(1) {
        let m = ancestor.symlink_metadata()?;
        ensure!(
            m.is_dir() && m.uid() == 0 && m.mode() & 0o022 == 0,
            "unsafe light rootfs parent"
        );
    }
    check_tree(&root, 0)?;
    Ok(root)
}

pub fn enabled() -> bool {
    configured().is_ok()
}

fn launcher(root: &Path, argv: &[String], attempt: &str) -> Result<Command> {
    ensure!(
        !argv.is_empty()
            && !argv[0].is_empty()
            && !argv[0].starts_with('-')
            && argv.len() <= 128
            && argv.iter().all(|s| s.len() <= 8192 && !s.contains('\0')),
        "invalid light argv"
    );
    let mut cmd = Command::new("/usr/bin/setpriv");
    cmd.env_clear()
        .current_dir("/")
        .args([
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
            attempt,
            "--chdir",
            "/",
            "--ro-bind",
        ])
        .arg(root)
        .args(["/", "--"])
        .args(argv);
    Ok(cmd)
}

struct Group(Child);
impl Group {
    fn terminate(&mut self) {
        // Only signal while the leader is still ours (no reaped PID reuse).
        if let Some(id) = self.0.id() {
            unsafe extern "C" {
                fn killpg(pgrp: i32, sig: i32) -> i32;
            }
            // SAFETY: process_group(0) created this private group. SIGKILL is 9 on Linux/Darwin.
            unsafe {
                killpg(id as i32, 9);
            }
        }
    }
}
impl Drop for Group {
    fn drop(&mut self) {
        self.terminate();
    }
}

async fn capture(pipe: impl AsyncRead + Unpin, max: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    pipe.take(max as u64 + 1).read_to_end(&mut bytes).await?;
    ensure!(bytes.len() <= max, "light output limit");
    Ok(bytes)
}

async fn supervise(mut cmd: Command, budget: Duration) -> Result<String> {
    let mut group = Group(
        cmd.process_group(0)
            .kill_on_drop(true)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?,
    );
    let out = group.0.stdout.take().context("missing stdout")?;
    let err = group.0.stderr.take().context("missing stderr")?;
    let outcome = timeout(budget, async {
        // Keep the leader unreaped until both pipes close, even on overflow.
        let (stdout, _) = tokio::try_join!(capture(out, 65536), capture(err, 8192))?;
        let status = group.0.wait().await?;
        ensure!(status.success(), "light launcher or job failed: {status}");
        Ok(String::from_utf8(stdout)?)
    })
    .await
    .unwrap_or_else(|_| Err(anyhow::anyhow!("light timeout")));
    if group.0.id().is_some() {
        group.terminate();
        timeout(Duration::from_secs(1), group.0.wait())
            .await
            .context("light cleanup timeout")??;
    }
    outcome
}

pub async fn run(argv: Vec<String>, attempt: &str) -> Result<Value> {
    let cmd = launcher(&configured()?, &argv, attempt)?;
    let stdout = supervise(cmd, Duration::from_secs(15)).await?;
    Ok(json!({"stdout":stdout}))
}
