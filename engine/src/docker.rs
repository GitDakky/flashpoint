use anyhow::{Context, Result, ensure};
use reqwest::{Client, redirect::Policy};
use serde_json::{Value, json};
use std::{
    env,
    time::{Duration, Instant},
};
use tokio::time::timeout;
#[cfg(not(feature = "docker-api-141"))]
const API: &str = "http://localhost/v1.44";
#[cfg(feature = "docker-api-141")]
const API: &str = "http://localhost/v1.41";
#[path = "pool.rs"]
mod pool;
#[path = "retire.rs"]
mod retire;
pub(crate) use retire::{Target, Ticket};
use std::sync::Arc;
use tokio::io::AsyncReadExt;

pub struct Docker {
    daemon: Arc<Daemon>,
    pool: Option<pool::Pool>,
    queue: Option<retire::Queue>,
}
struct Daemon {
    http: Client,
    image: String,
    budget: Duration,
    runtime: String,
}
impl Docker {
    pub async fn open(
        db: Arc<crate::ledger::Ledger>,
        limit: usize,
        cleanup: Option<usize>,
    ) -> Result<Option<Self>> {
        let Ok(image) = env::var("FP_IMAGE") else {
            ensure!(
                env::var("FP_WARM")
                    .unwrap_or_else(|_| "0".into())
                    .parse::<usize>()?
                    == 0,
                "FP_WARM requires FP_IMAGE"
            );
            ensure!(cleanup.is_none(), "FP_ASYNC_CLEANUP requires FP_IMAGE");
            return Ok(None);
        };
        ensure!(
            image.len() == 71
                && image
                    .strip_prefix("sha256:")
                    .is_some_and(|s| s.bytes().all(|c| c.is_ascii_hexdigit())),
            "provide an immutable local image ID"
        );
        let http = Client::builder()
            .unix_socket(env::var("FP_SOCKET")?)
            .no_proxy()
            .redirect(Policy::none())
            .timeout(Duration::from_secs(310))
            .build()?;
        let info: Value = http
            .get(format!("{API}/info"))
            .timeout(Duration::from_secs(5))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        ensure!(
            info["SecurityOptions"]
                .as_array()
                .is_some_and(|a| a.iter().any(|x| x == "name=seccomp,profile=builtin"
                    || (cfg!(feature = "docker-api-141") && x == "name=seccomp,profile=default"))),
            "builtin seccomp required"
        );
        let runtime = env::var("FP_RUNTIME").unwrap_or_else(|_| "runc".into());
        ensure!(
            matches!(runtime.as_str(), "runc" | "runsc" | "kata")
                && info["Runtimes"].get(&runtime).is_some(),
            "required runtime unavailable"
        );
        let spec: Value = http
            .get(format!("{API}/images/{image}/json"))
            .timeout(Duration::from_secs(5))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        ensure!(
            spec["Id"] == image
                && spec["Config"]["Volumes"]
                    .as_object()
                    .is_none_or(|m| m.is_empty()),
            "image mismatch or declares volumes"
        );
        let seconds = env::var("FP_SECONDS").unwrap_or("30".into()).parse()?;
        ensure!((1..=300).contains(&seconds));
        let daemon = Arc::new(Daemon {
            http,
            image,
            runtime,
            budget: Duration::from_secs(seconds),
        });
        let pool = pool::Pool::open(daemon.clone()).await?;
        let queue = if let Some(slots) = cleanup {
            match retire::Queue::open(
                daemon.clone(),
                db,
                slots,
                limit,
                pool.as_ref().map(|p| p.scope.as_str()),
            )
            .await
            {
                Ok(q) => Some(q),
                Err(e) => {
                    if let Some(p) = &pool {
                        p.shutdown().await;
                    }
                    return Err(e);
                }
            }
        } else {
            None
        };
        Ok(Some(Self {
            daemon,
            pool,
            queue,
        }))
    }
    pub async fn shutdown(&self) -> Result<()> {
        if let Some(pool) = &self.pool {
            pool.shutdown().await;
        }
        if let Some(queue) = &self.queue {
            queue.drain().await?;
        }
        Ok(())
    }
    pub async fn rollback(&self, t: &Target) -> Result<()> {
        self.daemon.remove(&t.container).await
    }
    pub fn warm_limit(&self) -> usize {
        self.pool.as_ref().map_or(0, |p| p.warm_limit)
    }
    pub async fn resize(&self, n: usize) -> Result<()> {
        self.pool
            .as_ref()
            .context("warm pool disabled")?
            .resize(n)
            .await
    }
    pub async fn ready(&self) -> usize {
        match &self.pool {
            Some(p) => p.ready().await,
            None => 0,
        }
    }
    pub async fn run(
        &self,
        argv: Vec<String>,
        attempt: &str,
        ticket: &mut Option<Ticket>,
        warm_only: bool,
    ) -> Result<Value> {
        let permit = match &self.queue {
            Some(q) => Some(q.reserve().await?),
            None => None,
        };
        let t = Instant::now();
        let d = &self.daemon;
        let warm = match &self.pool {
            Some(pool) => pool.take().await?,
            None => None,
        };
        ensure!(!warm_only || warm.is_some(), "no warm container");
        let cid = match warm.as_ref() {
            Some(id) => id.clone(),
            None => {
                d.create(
                    argv.clone(),
                    attempt,
                    self.pool.as_ref().map(|p| p.scope.as_str()),
                    true,
                )
                .await?
            }
        };
        let outcome = timeout(d.budget, async {
            if warm.is_some() {
                d.exec(&cid, argv, t).await
            } else {
                d.cold(&cid, t).await
            }
        })
        .await;
        if let Some(permit) = permit
            && matches!(&outcome, Ok(Ok(_)))
        {
            *ticket = Some(Ticket(
                Target {
                    attempt: attempt.into(),
                    container: cid,
                    image: d.image.clone(),
                    scope: self.pool.as_ref().map(|p| p.scope.clone()),
                    warm: warm.is_some(),
                },
                permit,
            ));
        } else {
            // Never queue a command that may still be running behind completed work.
            d.remove(&cid).await?;
        }
        outcome.context("deadline exceeded")?
    }
}
fn id(v: &Value) -> Result<&str> {
    let s = v.as_str().context("missing ID")?;
    ensure!(
        s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit()),
        "invalid ID"
    );
    Ok(s)
}
impl Daemon {
    async fn create(
        &self,
        argv: Vec<String>,
        attempt: &str,
        scope: Option<&str>,
        mission: bool,
    ) -> Result<String> {
        let mut labels = match scope {
            Some(s) => json!({"fp.pool.scope":s,"fp.pool.slot":attempt,"fp.pool.version":"1"}),
            None => json!({}),
        };
        if mission {
            labels["fp.attempt"] = json!(attempt);
        }
        let spec = json!({
            "Image":self.image,"Entrypoint":argv,"Cmd":[],"User":"65534:65534",
            "WorkingDir":"/tmp","Healthcheck":{"Test":["NONE"]},"Labels":labels,
            "HostConfig":{
                "Runtime":self.runtime,"NetworkMode":"none","ReadonlyRootfs":true,
                "CapDrop":["ALL"],"SecurityOpt":["no-new-privileges=true"],
                "Memory":134217728,"MemorySwap":134217728,"NanoCpus":1000000000,
                "PidsLimit":32,"ShmSize":8388608,
                "Tmpfs":{"/tmp":"rw,nosuid,nodev,noexec,size=16m,mode=1777"},
                "LogConfig":{"Type":"json-file","Config":{"max-size":"1m","max-file":"1"}}
            }
        });
        let created: Value = self
            .http
            .post(format!("{API}/containers/create?name=fp-{attempt}"))
            .timeout(Duration::from_secs(20))
            .json(&spec)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        let cid = id(&created["Id"])?;
        if created["Warnings"]
            .as_array()
            .is_some_and(|v| !v.is_empty())
        {
            self.remove(cid).await?;
            anyhow::bail!("Docker reported warnings: {}", created["Warnings"]);
        }
        Ok(cid.to_owned())
    }
    async fn remove(&self, cid: &str) -> Result<()> {
        let res = self
            .http
            .delete(format!("{API}/containers/{cid}?force=true"))
            .timeout(Duration::from_secs(20))
            .send()
            .await?;
        ensure!(
            matches!(res.status().as_u16(), 204 | 404),
            "removal failed {cid}: {}",
            res.status()
        );
        Ok(())
    }
    async fn start(&self, cid: &str) -> Result<()> {
        let res = self
            .http
            .post(format!("{API}/containers/{cid}/start"))
            .timeout(Duration::from_secs(20))
            .send()
            .await?
            .error_for_status()?;
        ensure!(res.status() == 204, "unexpected start response");
        Ok(())
    }
    async fn cold(&self, cid: &str, t: Instant) -> Result<Value> {
        self.start(cid).await?;
        let url = format!("{API}/containers/{cid}");
        let start_us = t.elapsed().as_micros() as u64;
        let wait: Value = self
            .http
            .post(format!("{url}/wait"))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        ensure!(
            wait["StatusCode"] == 0 && wait["Error"].is_null(),
            "exit {}",
            wait["StatusCode"]
        );
        let mut resp = self
            .http
            .get(format!("{url}/logs?stdout=1"))
            .send()
            .await?
            .error_for_status()?;
        let mut bytes = Vec::new();
        while let Some(chunk) = resp.chunk().await? {
            ensure!(bytes.len() + chunk.len() <= 65536, "output limit");
            bytes.extend_from_slice(&chunk)
        }
        output(cid, start_us, &bytes, false)
    }
    async fn exec(&self, cid: &str, argv: Vec<String>, t: Instant) -> Result<Value> {
        let created: Value = self
            .http
            .post(format!("{API}/containers/{cid}/exec"))
            .json(
                &json!({"Cmd":argv,"AttachStdout":true,"AttachStderr":false,"Tty":false,
                "Privileged":false,"User":"65534:65534","WorkingDir":"/tmp"}),
            )
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        let url = format!("{API}/exec/{}", id(&created["Id"])?);
        // Docker hijacks the connection. 101 is not proof the command succeeded.
        let resp = self
            .http
            .post(format!("{url}/start"))
            .header("Connection", "Upgrade")
            .header("Upgrade", "tcp")
            .json(&json!({"Detach":false,"Tty":false}))
            .send()
            .await?
            .error_for_status()?;
        ensure!(resp.status() == 101, "expected Docker exec upgrade");
        let start_us = t.elapsed().as_micros() as u64;
        let mut bytes = Vec::new();
        resp.upgrade()
            .await?
            .take(65537)
            .read_to_end(&mut bytes)
            .await?;
        ensure!(bytes.len() <= 65536, "output limit");
        loop {
            let status: Value = self
                .http
                .get(format!("{url}/json"))
                .send()
                .await?
                .error_for_status()?
                .json()
                .await?;
            ensure!(status["ContainerID"] == cid, "wrong exec owner");
            if status["Running"] == false {
                ensure!(status["ExitCode"] == 0, "exit {}", status["ExitCode"]);
                return output(cid, start_us, &bytes, true);
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
}
fn output(cid: &str, start_us: u64, bytes: &[u8], warm: bool) -> Result<Value> {
    let mut out = Vec::new();
    let mut data = bytes;
    while !data.is_empty() {
        ensure!(data.len() >= 8 && data[0] == 1, "bad frame");
        let len = u32::from_be_bytes(data[4..8].try_into()?) as usize;
        ensure!(data.len() >= 8 + len);
        out.extend_from_slice(&data[8..8 + len]);
        data = &data[8 + len..];
    }
    ensure!(!out.is_empty(), "missing result");
    Ok::<_, anyhow::Error>(
        json!({"warm":warm,"container":cid,"start_us":start_us,"stdout":String::from_utf8(out)?}),
    )
}
