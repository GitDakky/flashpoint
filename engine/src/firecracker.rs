// One trusted snapshot, one fresh VMM per attempt. Never use mission data as paths.
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    env, fs,
    os::unix::fs::{DirBuilderExt, FileTypeExt, PermissionsExt},
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::UnixStream,
    process::Command,
    time::{sleep, timeout},
};
use uuid::Uuid;

const LIMIT: usize = 65536;
struct Config {
    binary: PathBuf,
    state: PathBuf,
    memory: PathBuf,
    prefetch_limit: u64,
    root: PathBuf,
    budget: Duration,
}
fn config() -> Result<Config> {
    ensure!(
        cfg!(target_os = "linux") && fs::metadata("/dev/kvm")?.file_type().is_char_device(),
        "Linux KVM required"
    );
    let path = |key| -> Result<PathBuf> {
        let p = PathBuf::from(env::var(key)?);
        ensure!(
            p.is_absolute() && p.canonicalize()? == p,
            "canonical absolute path required"
        );
        Ok(p)
    };
    let binary = path("FP_FC_BIN")?;
    let state = path("FP_FC_STATE")?;
    let memory = path("FP_FC_MEMORY")?;
    let root = path("FP_FC_ROOT")?;
    ensure!(
        root.is_dir() && root.metadata()?.permissions().mode() & 0o077 == 0,
        "private workspace required"
    );
    for file in [&binary, &state, &memory] {
        let m = file.metadata()?;
        ensure!(
            m.is_file() && m.len() > 0 && m.permissions().mode() & 0o022 == 0,
            "invalid Firecracker artefact"
        );
    }
    ensure!(
        binary.metadata()?.permissions().mode() & 0o111 != 0,
        "not executable"
    );
    let seconds = match env::var("FP_SECONDS") {
        Ok(n) => n.parse()?,
        Err(env::VarError::NotPresent) => 30,
        Err(e) => return Err(e.into()),
    };
    ensure!((1..=300).contains(&seconds), "invalid FP_SECONDS");
    Ok(Config {
        binary,
        state,
        memory,
        root,
        prefetch_limit: prefetch_bytes()?,
        budget: Duration::from_secs(seconds),
    })
}
#[path = "fc_pool.rs"]
mod fc_pool;
static POOL: tokio::sync::OnceCell<fc_pool::Pool> = tokio::sync::OnceCell::const_new();

fn warm_count() -> Result<usize> {
    match env::var("FP_FC_WARM") {
        Err(env::VarError::NotPresent) => Ok(0),
        Err(e) => Err(e.into()),
        Ok(n) => fc_pool::count(&n),
    }
}
fn prefetch_bytes() -> Result<u64> {
    let raw = match env::var("FP_FC_PREFETCH_MIB") {
        Err(env::VarError::NotPresent) => return Ok(0),
        value => value.context("invalid FP_FC_PREFETCH_MIB")?,
    };
    let mib = raw.parse::<u64>().context("invalid FP_FC_PREFETCH_MIB")?;
    ensure!(
        mib <= 256 && raw.bytes().all(|b| b.is_ascii_digit()),
        "FP_FC_PREFETCH_MIB must be 0..256"
    );
    Ok(mib << 20)
}
pub async fn warmup() -> Result<()> {
    if prefetch_bytes()? != 0 {
        prefetch(&config().context("Firecracker unavailable")?).await?;
    }
    let n = warm_count()?;
    if n != 0 {
        ensure!(
            env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("serve")),
            "FP_FC_WARM requires serve"
        );
        POOL.get_or_try_init(|| async {
            fc_pool::Pool::start(config().context("Firecracker unavailable")?, n).await
        })
        .await?;
    }
    Ok(())
}
pub async fn shutdown() -> Result<()> {
    if let Some(pool) = POOL.get() {
        pool.shutdown().await?;
    }
    Ok(())
}
pub fn enabled() -> bool {
    config().is_ok()
        && match warm_count() {
            Ok(0) => true,
            Ok(_) => POOL.get().is_some_and(fc_pool::Pool::open),
            Err(_) => false,
        }
}
pub fn ready() -> usize {
    POOL.get().map_or(0, fc_pool::Pool::available)
}
pub async fn run_hot(input: Value, attempt: &str) -> Result<Value> {
    POOL.get()
        .context("no warm pool")?
        .run(input, attempt, true)
        .await
}
pub async fn run(input: Value, attempt: &str) -> Result<Value> {
    if warm_count()? != 0 {
        return POOL
            .get()
            .context("FP_FC_WARM requires serve and successful warmup")?
            .run(input, attempt, false)
            .await;
    }
    launch(
        &config().context("Firecracker unavailable")?,
        input,
        attempt,
    )
    .await
}

// Only the OS file cache is shared. Keep no snapshot contents, VM or guest handle.
struct Prefetch {
    source: fs::Metadata,
    bytes: u64,
    us: u64,
}
fn same_memory(a: &fs::Metadata, b: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    a.dev() == b.dev()
        && a.ino() == b.ino()
        && a.len() == b.len()
        && a.ctime() == b.ctime()
        && a.ctime_nsec() == b.ctime_nsec()
}
fn read_prefix(path: &Path, limit: u64) -> Result<Prefetch> {
    use std::{io::Read, os::unix::fs::OpenOptionsExt};
    let start = Instant::now();
    let mut file = fs::File::options()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(path)?;
    let source = file.metadata()?;
    ensure!(
        source.is_file() && source.len() > 0 && source.permissions().mode() & 0o022 == 0,
        "invalid snapshot memory"
    );
    let bytes = source.len().min(limit);
    let mut buf = [0; 65536];
    let mut left = bytes;
    while left > 0 {
        let n = left.min(buf.len() as u64) as usize;
        file.read_exact(&mut buf[..n])?;
        left -= n as u64;
    }
    ensure!(
        same_memory(&source, &file.metadata()?),
        "snapshot memory changed during prefetch"
    );
    Ok(Prefetch {
        source,
        bytes,
        us: start.elapsed().as_micros() as u64,
    })
}
async fn prefetch(cfg: &Config) -> Result<Option<&'static Prefetch>> {
    // Initialise inside the blocking task: cancelling a waiting mission cannot
    // start another scan. A failed read stays failed until process restart.
    static CACHE: std::sync::OnceLock<Result<Prefetch>> = std::sync::OnceLock::new();
    let limit = cfg.prefetch_limit;
    if limit == 0 {
        return Ok(None);
    }
    let result = match CACHE.get() {
        Some(done) => done,
        None => {
            let path = cfg.memory.clone();
            // Queue concurrent cold starts asynchronously, not on blocking threads.
            static GATE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
            timeout(cfg.budget, async {
                let _guard = GATE.lock().await;
                if let Some(done) = CACHE.get() {
                    return Ok(done);
                }
                tokio::task::spawn_blocking(move || CACHE.get_or_init(|| read_prefix(&path, limit)))
                    .await
            })
            .await
            .context("snapshot prefetch deadline")??
        }
    };
    let report = result
        .as_ref()
        .map_err(|e| anyhow::anyhow!("snapshot prefetch: {e:#}"))?;
    ensure!(
        same_memory(&report.source, &cfg.memory.metadata()?)
            && report.bytes == limit.min(report.source.len()),
        "snapshot memory changed; restart runner"
    );
    Ok(Some(report))
}

struct Work(PathBuf);
impl Drop for Work {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn encode(input: Value, attempt: &str) -> Result<Vec<u8>> {
    let mut request = serde_json::to_vec(&json!({"attempt":attempt,"input":input}))?;
    request.push(b'\n');
    ensure!(request.len() <= LIMIT, "guest request limit");
    Ok(request)
}

struct Vm {
    child: tokio::process::Child,
    work: Work,
    prefetch: Option<&'static Prefetch>,
    guest: BufReader<UnixStream>,
    restore_us: u64,
    ready_us: u64,
    ready: Instant,
}
async fn launch(cfg: &Config, input: Value, attempt: &str) -> Result<Value> {
    let request = encode(input, attempt)?;
    let start = Instant::now();
    let mut vm = prepare(cfg).await?;
    let outcome = vm
        .execute(
            &request,
            attempt,
            None,
            cfg.budget.saturating_sub(start.elapsed()),
        )
        .await;
    vm.retire().await?;
    outcome
}
async fn prepare(cfg: &Config) -> Result<Vm> {
    let deadline = tokio::time::Instant::now() + cfg.budget;
    let prefetch = prefetch(cfg).await?;
    ensure!(
        tokio::time::Instant::now() < deadline,
        "Firecracker deadline"
    );
    let dir = cfg.root.join(&Uuid::new_v4().simple().to_string()[..20]);
    ensure!(
        dir.join("guest.sock").as_os_str().len() < 104,
        "Firecracker workspace path too long"
    );
    fs::DirBuilder::new().mode(0o700).create(&dir)?;
    let work = Work(dir);
    let started = Instant::now();
    let mut child = Command::new(&cfg.binary)
        .env_clear()
        .current_dir(&work.0)
        .args(["--api-sock", "api.sock"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .context("Firecracker spawn")?;
    let outcome = tokio::time::timeout_at(deadline, async {
        tokio::select! {
            status = child.wait() => anyhow::bail!("Firecracker exited early: {}",status?),
            reply = restore(cfg,&work.0,started) => reply,
        }
    })
    .await
    .context("Firecracker deadline")
    .and_then(|r| r);
    match outcome {
        Ok((guest, restore_us)) => Ok(Vm {
            child,
            work,
            prefetch,
            guest,
            restore_us,
            ready_us: started.elapsed().as_micros() as u64,
            ready: Instant::now(),
        }),
        Err(err) => {
            cleanup(child, work).await?;
            Err(err)
        }
    }
}
async fn cleanup(mut child: tokio::process::Child, work: Work) -> Result<()> {
    if child.try_wait()?.is_none() {
        timeout(Duration::from_secs(3), child.kill())
            .await
            .context("Firecracker reap deadline")??;
    }
    fs::remove_dir_all(&work.0).context("Firecracker cleanup")?;
    Ok(())
}
async fn restore(
    cfg: &Config,
    dir: &Path,
    started: Instant,
) -> Result<(BufReader<UnixStream>, u64)> {
    let api = dir.join("api.sock");
    while !api.try_exists()? {
        sleep(Duration::from_millis(2)).await;
    }
    let client = reqwest::Client::builder()
        .unix_socket(api)
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let response = client.put("http://localhost/snapshot/load").json(&json!({
        "snapshot_path":cfg.state,"mem_backend":{"backend_type":"File","backend_path":cfg.memory},"resume_vm":true
    })).send().await.context("snapshot load transport")?;
    ensure!(
        response.status() == 204,
        "snapshot load rejected: {}",
        response.status()
    );
    let restore_us = started.elapsed().as_micros() as u64;
    let mut guest = BufReader::new(
        UnixStream::connect(dir.join("guest.sock"))
            .await
            .context("guest socket")?,
    );
    guest.get_mut().write_all(b"CONNECT 5252\n").await?;
    let ack = frame(&mut guest, 32).await?;
    let port = std::str::from_utf8(&ack)?
        .strip_prefix("OK ")
        .context("guest handshake")?;
    ensure!(
        port.bytes().all(|b| b.is_ascii_digit()) && port.parse::<u32>()? > 0,
        "guest handshake"
    );
    Ok((guest, restore_us))
}
impl Vm {
    async fn retire(self) -> Result<()> {
        cleanup(self.child, self.work).await
    }
    async fn execute(
        &mut self,
        request: &[u8],
        attempt: &str,
        dispatch: Option<Instant>,
        budget: Duration,
    ) -> Result<Value> {
        let checkout = Instant::now();
        ensure!(self.child.try_wait()?.is_none(), "Firecracker exited early");
        let result = timeout(budget, async {
            tokio::select! {
                status=self.child.wait()=>anyhow::bail!("Firecracker exited early: {}",status?),
                reply=exchange(&mut self.guest,request,attempt)=>reply,
            }
        })
        .await
        .context("Firecracker deadline")??;
        let mut receipt = json!({"result":result,"restore_us":self.restore_us,"ready_us":self.ready_us,
            "warm":dispatch.is_some(),"vm_id":self.work.0.file_name().and_then(|s|s.to_str())});
        if let Some(report) = self.prefetch {
            receipt["prefetch_bytes"] = json!(report.bytes);
            receipt["prefetch_us"] = json!(report.us);
        }
        if let Some(start) = dispatch {
            receipt["ready_before_dispatch"] = json!(self.ready <= start);
            receipt["checkout_us"] = json!(checkout.duration_since(start).as_micros() as u64);
            receipt["idle_us"] = json!(checkout.duration_since(self.ready).as_micros() as u64);
        }
        Ok(receipt)
    }
}
async fn exchange(
    guest: &mut BufReader<UnixStream>,
    request: &[u8],
    attempt: &str,
) -> Result<Value> {
    guest.get_mut().write_all(request).await?;
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Reply {
        attempt: String,
        result: Value,
    }
    let reply: Reply =
        serde_json::from_slice(&frame(guest, LIMIT).await?).context("invalid guest response")?;
    ensure!(reply.attempt == attempt, "guest attempt mismatch");
    Ok(reply.result)
}
async fn frame(stream: &mut BufReader<UnixStream>, limit: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    stream
        .take(limit as u64)
        .read_until(b'\n', &mut bytes)
        .await?;
    ensure!(
        bytes.pop() == Some(b'\n'),
        "guest frame limit or incomplete frame"
    );
    Ok(bytes)
}
