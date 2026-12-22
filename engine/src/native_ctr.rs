//! Direct containerd v1 API. One private, non-reused ID per execution.
use anyhow::{Context, Result, bail, ensure};
use containerd_client::{
    services::v1::{self as api, containers_client::ContainersClient, tasks_client::TasksClient},
    tonic::{Code, Request, transport::Channel},
};
use nix::{sys::stat::Mode, unistd::mkfifo};
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{ErrorKind, Read},
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::Path,
    sync::Mutex,
    time::Duration,
};
use tokio::{sync::Notify, time::timeout};
use uuid::Uuid;

#[path = "ctr_snapshot.rs"]
mod ctr_snapshot;

const NS: &str = "flashpoint-native";
const RPC: Duration = Duration::from_secs(4);
const LIMIT: usize = 65536;

pub fn enabled() -> bool {
    env::var_os("FP_CTR_ROOTFS").is_some() || env::var_os(ctr_snapshot::ENV).is_some()
}

fn rootfs() -> Result<String> {
    let root = env::var("FP_CTR_ROOTFS").context("FP_CTR_ROOTFS required")?;
    check_root(Path::new(&root))?;
    Ok(root)
}
fn check_root(path: &Path) -> Result<()> {
    check_ancestry(path)?;
    check_layout(path, 0)
}
fn check_ancestry(path: &Path) -> Result<()> {
    ensure!(
        path.is_absolute()
            && path.parent().is_some()
            && path.canonicalize()?.as_os_str() == path.as_os_str(),
        "need canonical absolute rootfs"
    );
    for dir in path.ancestors() {
        let m = fs::symlink_metadata(dir)?;
        ensure!(
            m.is_dir()
                && m.uid() == 0
                && (m.mode() & 0o022 == 0 || (dir != path && m.mode() & 0o1000 != 0)),
            "unsafe rootfs ancestry"
        );
    }
    Ok(())
}

pub(super) fn check_layout(path: &Path, owner: u32) -> Result<()> {
    for (dir, count) in [("", 4), ("bin", 2), ("lib", 1), ("dev", 0), ("proc", 0)] {
        let d = path.join(dir);
        let m = fs::symlink_metadata(&d)?;
        ensure!(
            m.is_dir()
                && m.uid() == owner
                && m.mode() & 0o023 == 1
                && fs::read_dir(d)?
                    .take(count + 1)
                    .collect::<std::io::Result<Vec<_>>>()?
                    .len()
                    == count,
            "invalid rootfs layout"
        );
    }
    for name in ["bin/busybox", "lib/ld-musl-x86_64.so.1"] {
        let m = fs::symlink_metadata(path.join(name))?;
        ensure!(
            m.is_file()
                && m.uid() == owner
                && m.nlink() == 1
                && m.mode() & 0o7777 == 0o555
                && (1..=8 << 20).contains(&m.len()),
            "unsafe rootfs binary"
        );
    }
    ensure!(
        fs::read_link(path.join("bin/echo"))? == Path::new("busybox"),
        "invalid echo link"
    );
    Ok(())
}

pub(super) fn spec(root: &str, argv: &[String]) -> Value {
    json!({"ociVersion":"1.0.2","root":{"path":root,"readonly":true},
        "process":{"args":argv,"cwd":"/","env":["PATH=/bin"],"user":{"uid":65534,"gid":65534},
            "noNewPrivileges":true,"capabilities":{"effective":[],"bounding":[],"permitted":[],"inheritable":[],"ambient":[]},
            "rlimits":[{"type":"RLIMIT_NOFILE","hard":128,"soft":128},{"type":"RLIMIT_CORE","hard":0,"soft":0}]},
        "mounts":[{"destination":"/proc","source":"proc","type":"proc","options":["ro","nosuid","nodev","noexec"]},
            {"destination":"/dev","source":"tmpfs","type":"tmpfs","options":["nosuid","noexec","mode=755","size=1m"]}],
        "linux":{"namespaces":[{"type":"mount"},{"type":"pid"},{"type":"network"},{"type":"ipc"},{"type":"uts"}],
            "resources":{"memory":{"limit":134217728,"swap":134217728},"pids":{"limit":32},"cpu":{"quota":100000,"period":100000},
                "devices":[{"allow":false,"access":"rwm"},{"allow":true,"type":"c","major":1,"minor":3,"access":"rw"}]}}})
}

// Keep a writer until retirement so an early EOF cannot race shim attachment.
pub(super) struct Pipes {
    dir: tempfile::TempDir,
    pub(super) stdout: String,
    reader: fs::File,
    released: Notify,
    guard: Mutex<Option<fs::File>>,
}
impl Pipes {
    pub(super) fn new(base: &Path) -> Result<Self> {
        let dir = tempfile::Builder::new()
            .prefix("fp-ctr-")
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in(base)?;
        let path = dir.path().join("stdout");
        mkfifo(&path, Mode::S_IRUSR | Mode::S_IWUSR)?;
        let reader = fs::OpenOptions::new()
            .read(true)
            .custom_flags(nix::libc::O_NONBLOCK)
            .open(&path)?;
        let guard = Mutex::new(Some(
            fs::OpenOptions::new()
                .write(true)
                .custom_flags(nix::libc::O_NONBLOCK)
                .open(&path)?,
        ));
        Ok(Self {
            dir,
            stdout: path.to_str().context("FIFO path")?.into(),
            reader,
            released: Notify::new(),
            guard,
        })
    }
    pub(super) fn release(&self) {
        self.guard.lock().unwrap().take();
        self.released.notify_one();
    }
    pub(super) fn close(self) -> Result<()> {
        Ok(self.dir.close()?)
    }
    pub(super) async fn read(&self) -> Result<String> {
        let mut out = Vec::new();
        let mut buf = [0; 8192];
        let mut overflow = false;
        loop {
            match (&self.reader).read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    // Continue draining after overflow: shim deletion waits for copy completion.
                    overflow |= out.len() + n > LIMIT;
                    if !overflow {
                        out.extend_from_slice(&buf[..n]);
                    }
                    tokio::task::yield_now().await;
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    tokio::select! {
                        _ = self.released.notified()=>(),
                        _ = tokio::time::sleep(Duration::from_millis(3))=>(),
                    }
                }
                Err(e) => return Err(e.into()),
            }
        }
        ensure!(!overflow, "output limit");
        Ok(String::from_utf8(out)?)
    }
}

fn req<T>(body: T) -> Request<T> {
    let mut r = Request::new(body);
    r.metadata_mut()
        .insert("containerd-namespace", NS.parse().unwrap());
    r.set_timeout(RPC);
    r
}
struct Job {
    containers: ContainersClient<Channel>,
    tasks: TasksClient<Channel>,
    id: String,
    token: String,
    view: Option<ctr_snapshot::View>,
    container_requested: bool,
    created: bool,
    task_requested: bool,
    stopped: bool,
}
impl Job {
    async fn execute(&mut self, spec: Value, stdout: String, attempt: String) -> Result<()> {
        let (snapshotter, snapshot_key, rootfs) = match &mut self.view {
            Some(view) => (
                ctr_snapshot::PLUGIN.into(),
                view.key().to_owned(),
                view.create().await?,
            ),
            None => Default::default(),
        };
        let container = api::Container {
            snapshotter,
            snapshot_key,
            id: self.id.clone(),
            labels: [
                ("fp.owner".into(), self.token.clone()),
                ("fp.attempt".into(), attempt),
            ]
            .into(),
            runtime: Some(api::container::Runtime {
                name: "io.containerd.runc.v2".into(),
                options: None,
            }),
            spec: Some(prost_types::Any {
                type_url: "types.containerd.io/opencontainers/runtime-spec/1/Spec".into(),
                value: serde_json::to_vec(&spec)?,
            }),
            ..Default::default()
        };
        self.container_requested = true;
        self.containers
            .create(req(api::CreateContainerRequest {
                container: Some(container),
            }))
            .await
            .context("container create")?;
        self.created = true;
        self.task_requested = true;
        let task = self
            .tasks
            .create(req(api::CreateTaskRequest {
                container_id: self.id.clone(),
                rootfs: rootfs.clone(),
                stdout,
                stderr: "/dev/null".into(),
                ..Default::default()
            }))
            .await
            .context("task create")?
            .into_inner();
        if self.view.is_some() {
            ensure!(task.container_id == self.id, "wrong task identity");
            ctr_snapshot::verify_task(task.pid, &rootfs)?;
        }
        self.tasks
            .start(req(api::StartRequest {
                container_id: self.id.clone(),
                ..Default::default()
            }))
            .await
            .context("task start")?;
        let mut wait = req(api::WaitRequest {
            container_id: self.id.clone(),
            ..Default::default()
        });
        wait.set_timeout(Duration::from_secs(15));
        let exit = self
            .tasks
            .wait(wait)
            .await
            .context("task wait")?
            .into_inner()
            .exit_status;
        self.stopped = true;
        ensure!(exit == 0, "exit {exit}");
        Ok(())
    }
    async fn cleanup(&mut self) -> Result<()> {
        if self.container_requested {
            self.cleanup_container().await?;
        }
        if let Some(view) = &mut self.view {
            view.cleanup().await.context("snapshot cleanup")?;
        }
        Ok(())
    }
    async fn cleanup_container(&mut self) -> Result<()> {
        let get = || {
            req(api::GetContainerRequest {
                id: self.id.clone(),
            })
        };
        match self.containers.get(get()).await {
            Err(e) if e.code() == Code::NotFound && !self.created => return Ok(()),
            r => {
                let c = r?.into_inner().container.context("missing container")?;
                if let Some(view) = &self.view {
                    ensure!(
                        c.snapshot_key == view.key() && c.snapshotter == ctr_snapshot::PLUGIN,
                        "foreign snapshot binding"
                    );
                }
                ensure!(
                    c.id == self.id && c.labels.get("fp.owner") == Some(&self.token),
                    "foreign container"
                );
            }
        }
        if self.task_requested {
            if !self.stopped {
                // Created but never started, already exited and absent tasks may reject Kill.
                let _ = self
                    .tasks
                    .kill(req(api::KillRequest {
                        container_id: self.id.clone(),
                        signal: 9,
                        all: true,
                        ..Default::default()
                    }))
                    .await;
            }
            for retry in 0..10 {
                match self
                    .tasks
                    .delete(req(api::DeleteTaskRequest {
                        container_id: self.id.clone(),
                    }))
                    .await
                {
                    Ok(_) => break,
                    Err(e) if e.code() == Code::NotFound && !self.stopped => break,
                    Err(e) if e.code() == Code::FailedPrecondition && retry < 9 => {
                        tokio::time::sleep(Duration::from_millis(50)).await
                    }
                    Err(e) => return Err(e.into()),
                }
            }
            ensure!(
                matches!(self.tasks.get(req(api::GetRequest{container_id:self.id.clone(),..Default::default()})).await,Err(e) if e.code()==Code::NotFound),
                "task absence unverified"
            );
        }
        self.containers
            .delete(req(api::DeleteContainerRequest {
                id: self.id.clone(),
            }))
            .await?;
        ensure!(
            matches!(self.containers.get(get()).await,Err(e) if e.code()==Code::NotFound),
            "container absence unverified"
        );
        Ok(())
    }
}

pub async fn run(argv: Vec<String>, attempt: &str) -> Result<Value> {
    ensure!(
        argv.first().is_some_and(|a| !a.is_empty())
            && argv.len() <= 256
            && argv.iter().all(|a| !a.contains('\0'))
            && argv.iter().map(String::len).sum::<usize>() <= 65536,
        "invalid argv"
    );
    ensure!(
        cfg!(all(target_os = "linux", target_arch = "x86_64")) && enabled(),
        "native containerd disabled or unsupported"
    );
    let parent = ctr_snapshot::select(
        env::var_os(ctr_snapshot::ENV),
        env::var_os("FP_CTR_ROOTFS").is_some(),
    )?;
    let spec = if parent.is_some() {
        spec("rootfs", &argv)
    } else {
        spec(&rootfs()?, &argv)
    };
    let attempt = attempt.to_owned();
    // Detach the lifecycle from caller cancellation, not from its own deadlines.
    tokio::spawn(async move {
        let ch = timeout(
            RPC,
            containerd_client::connect("/run/containerd/containerd.sock"),
        )
        .await??;
        let id = format!("fp-{}", Uuid::new_v4());
        let token = Uuid::new_v4().to_string();
        let view =
            parent.map(|parent| ctr_snapshot::View::new(ch.clone(), parent, &token, &attempt));
        let mut job = Job {
            view,
            container_requested: false,
            containers: ContainersClient::new(ch.clone()),
            tasks: TasksClient::new(ch),
            id: id.clone(),
            token,
            created: false,
            task_requested: false,
            stopped: false,
        };
        let pipes = Pipes::new(Path::new("/run"))?;
        let lifecycle = async {
            let result = timeout(
                Duration::from_secs(15),
                job.execute(spec, pipes.stdout.clone(), attempt),
            )
            .await;
            let clean = timeout(Duration::from_secs(12), job.cleanup()).await;
            pipes.release();
            clean
                .context("cleanup timeout")?
                .context("cleanup failed")?;
            result.context("execution timeout")??;
            Ok::<_, anyhow::Error>(())
        };
        let (result, output) =
            tokio::join!(lifecycle, timeout(Duration::from_secs(30), pipes.read()));
        pipes.close().context("FIFO cleanup")?;
        if let Err(e) = result {
            if let Some(view) = &job.view {
                bail!("{NS}/{id} snapshot {}: {e:#}", view.key())
            }
            bail!("{NS}/{id}: {e:#}")
        }
        let mut result = json!({"container":id,"stdout":output.context("stdout timeout")??});
        if let Some(view) = job.view {
            result["snapshot"] = json!(view.key());
        }
        Ok(result)
    })
    .await?
}
