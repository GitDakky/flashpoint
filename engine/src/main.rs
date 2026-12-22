mod api;
mod broker;
mod docker;
mod events;
mod evolve;
mod firecracker;
mod fleet;
mod ledger;
mod light;
mod native_ctr;
mod wasm;
use anyhow::{Context, Result, ensure};
use futures_util::{StreamExt, stream};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{env, io::Read, sync::Arc, time::Instant};
use tokio::sync::Semaphore;
use uuid::Uuid;
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Mission {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    warm_only: bool,
    id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    microvm: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    wasm: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    argv: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    process: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    containerd: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    broker: Option<broker::Prompt>,
    #[serde(skip_serializing_if = "Option::is_none")]
    payload: Option<wasm::Payload>,
}
fn valid_id(id: &str) -> bool {
    (1..=100).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
}
impl Mission {
    fn validate(&self) -> Result<()> {
        let m = self;
        ensure!(
            !m.warm_only || m.argv.is_some() || m.microvm.is_some(),
            "warm_only requires docker or microvm"
        );
        ensure!(valid_id(&m.id), "invalid mission id");
        ensure!(
            [
                m.microvm.is_some(),
                m.broker.is_some(),
                m.argv.is_some(),
                m.process.is_some(),
                m.containerd.is_some(),
                m.wasm.is_some(),
                m.payload.is_some()
            ]
            .iter()
            .filter(|v| **v)
            .count()
                == 1,
            "choose one adapter"
        );
        if let Some(v) = m
            .argv
            .as_ref()
            .or(m.process.as_ref())
            .or(m.containerd.as_ref())
        {
            ensure!(
                !v.is_empty()
                    && !v[0].is_empty()
                    && v.len() <= 128
                    && v.iter().all(|s| s.len() <= 8192 && !s.contains('\0')),
                "invalid command"
            );
        }
        Ok(())
    }

    fn kind(&self) -> &'static str {
        if self.process.is_some() {
            "process"
        } else if self.containerd.is_some() {
            "containerd"
        } else if self.microvm.is_some() {
            "microvm"
        } else if self.broker.is_some() {
            "broker"
        } else if self.argv.is_some() {
            "docker"
        } else if self.payload.is_some() {
            "payload"
        } else {
            "wasm"
        }
    }
}
struct Engine {
    broker: Option<broker::Broker>,
    db: Arc<ledger::Ledger>,
    docker: Option<docker::Docker>,
    module: Option<wasm::Sandbox>,
    slots: Semaphore,
    limit: usize,
    waves: Semaphore,
}
impl Engine {
    async fn open(path: &str) -> Result<Self> {
        let limit = env::var("FP_SLOTS").unwrap_or("8".into()).parse()?;
        ensure!((1..=256).contains(&limit));
        let cleanup = if env::var("FP_ASYNC_CLEANUP").as_deref() == Ok("1") {
            ensure!(
                env::args().nth(1).as_deref() == Some("serve")
                    && !path.is_empty()
                    && path != ":memory:"
                    && !path.starts_with("file:")
                    && !path.contains("://"),
                "FP_ASYNC_CLEANUP requires serve with a persistent ledger"
            );
            let slots = env::var("FP_CLEANUP_SLOTS")
                .unwrap_or_else(|_| "4".into())
                .parse::<usize>()?;
            ensure!(
                (1..=256).contains(&slots),
                "FP_CLEANUP_SLOTS must be 1..256"
            );
            Some(slots)
        } else {
            None
        };
        let db = Arc::new(ledger::Ledger::open(path)?);
        Ok(Self {
            broker: broker::Broker::open()?,
            db: db.clone(),
            module: env::var("FP_WASM")
                .ok()
                .map(wasm::Sandbox::load)
                .transpose()?,
            docker: docker::Docker::open(db, limit, cleanup).await?,
            slots: Semaphore::new(limit),
            limit,
            waves: Semaphore::new(4),
        })
    }
    async fn execute(
        &self,
        m: Mission,
        a: &str,
        ticket: &mut Option<docker::Ticket>,
    ) -> Result<Value> {
        let _permit = self.slots.acquire().await?;
        if let Some(argv) = m.process {
            return light::run(argv, a).await;
        }
        if let Some(argv) = m.containerd {
            return native_ctr::run(argv, a).await;
        }
        if let Some(input) = m.microvm {
            if m.warm_only {
                return firecracker::run_hot(input, a).await;
            }
            return firecracker::run(input, a).await;
        }
        if let Some(input) = m.broker {
            return self
                .broker
                .as_ref()
                .context("broker disabled")?
                .send(input)
                .await;
        }
        if let Some(argv) = m.argv {
            return self
                .docker
                .as_ref()
                .context("docker disabled")?
                .run(argv, a, ticket, m.warm_only)
                .await;
        }
        let module = self.module.clone().context("WASM disabled")?;
        if let Some(input) = m.payload {
            return tokio::task::spawn_blocking(move || module.process(input)).await?;
        }
        let n = m.wasm.context("missing input")?;
        Ok(json!(
            tokio::task::spawn_blocking(move || module.run(n)).await??
        ))
    }
    async fn wave(self: Arc<Self>, jobs: Vec<Mission>) -> Result<Value> {
        let _admission = self.waves.try_acquire()?;
        let now = Instant::now();
        ensure!((1..=10000).contains(&jobs.len()));
        for m in &jobs {
            m.validate()?;
            if m.process.is_some() {
                ensure!(light::enabled(), "process disabled");
                continue;
            }
            if m.containerd.is_some() {
                ensure!(native_ctr::enabled(), "containerd disabled");
                continue;
            }
            if m.microvm.is_some() {
                ensure!(firecracker::enabled(), "microvm disabled");
                continue;
            }
            if m.broker.is_some() {
                ensure!(self.broker.is_some(), "broker disabled");
                continue;
            }
            if m.payload.is_some() {
                ensure!(self.module.is_some(), "missing module");
                continue;
            }
            match (&m.argv, m.wasm) {
                (Some(v), None) => ensure!(
                    self.docker.is_some()
                        && !v.is_empty()
                        && !v[0].is_empty()
                        && v.len() <= 128
                        && v.iter().all(|s| s.len() <= 8192 && !s.contains('\0')),
                    "invalid command or docker disabled"
                ),
                (None, Some(_)) => ensure!(self.module.is_some(), "wasm disabled"),
                _ => anyhow::bail!("choose one sandbox"),
            }
        }
        let wave = Uuid::new_v4().to_string();
        let jobs: Vec<_> = jobs
            .into_iter()
            .map(|m| (m, Uuid::new_v4().to_string()))
            .collect();
        let strict = |kind: &str| {
            jobs.iter()
                .filter(|(m, _)| m.warm_only && m.kind() == kind)
                .count()
        };
        let n = strict("docker");
        if n > 0 {
            ensure!(
                n <= self
                    .docker
                    .as_ref()
                    .context("docker disabled")?
                    .ready()
                    .await,
                "insufficient warm containers"
            );
        }
        ensure!(
            strict("microvm") <= firecracker::ready(),
            "insufficient warm VMs"
        );
        self.db.reserve(&wave, &jobs)?;
        let mut work = stream::iter(jobs)
            .map(|(m, a)| {
                let engine = self.clone();
                async move {
                    let id = m.id.clone();
                    let mut ticket = None;
                    let mut r = match engine.execute(m, &a, &mut ticket).await {
                        Ok(v) => json!({"id":id,"output":v,"ok":true}),
                        Err(e) => json!({"id":id,"ok":false,"error":e.to_string()}),
                    };
                    r["attempt"] = json!(a);
                    r["finished_us"] = json!(now.elapsed().as_micros() as u64);
                    if ticket.is_some() {
                        r["cleanup"] = json!("pending");
                    }
                    (r, ticket)
                }
            })
            .buffer_unordered(self.limit)
            .ready_chunks(128);
        let mut results = Vec::new();
        let mut size = 0;
        let mut failure = None;
        while let Some(chunk) = work.next().await {
            if let Err(e) = self.db.finish(&chunk) {
                failure = Some(e);
                for (_, ticket) in chunk {
                    if let Some(docker::Ticket(t, _)) = ticket
                        && let Err(err) = self.docker.as_ref().unwrap().rollback(&t).await
                    {
                        eprintln!("cleanup after ledger failure {}: {err:#}", t.container);
                    }
                }
                continue;
            }
            for (mut r, ticket) in chunk {
                if let Some(docker::Ticket(t, permit)) = ticket {
                    permit.send(t);
                }
                size += r.to_string().len();
                if size > 4_194_304 {
                    r.as_object_mut().unwrap().remove("output");
                    r["lookup_required"] = json!(true);
                }
                results.push(r)
            }
        }
        if let Some(e) = failure {
            return Err(e);
        }
        Ok(
            json!({"wave":wave,"elapsed_us":now.elapsed().as_micros() as u64,"ok":results.iter().all(|r|r["ok"]==true),"results":results}),
        )
    }
}
#[tokio::main]
async fn main() -> Result<()> {
    let mut args = env::args().skip(1);
    let command = args.next().context("See flashpoint --help")?;
    match command.as_str() {
        "--version" | "-V" => {
            println!("flashpoint {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        "--help" | "-h" => {
            println!(
                "Flashpoint Core {} | Parallel sandbox execution\n{}",
                env!("CARGO_PKG_VERSION"),
                include_str!("../usage.txt")
            );
            return Ok(());
        }
        _ => {}
    }
    let path = args.next().context("database path required")?;
    if matches!(command.as_str(), "fleet-stream" | "hot-stream") {
        return fleet::stream_waves(&path, command == "hot-stream").await;
    }
    if command == "ignite" {
        let trace = args
            .next()
            .context("ignite @manifest TRACE CAP RATES [--apply]")?;
        let cap = args.next().context("cap")?.parse()?;
        let rates = args.next().context("rates")?;
        let apply = match args.next().as_deref() {
            Some("--apply") => true,
            None => false,
            _ => anyhow::bail!("expected --apply"),
        };
        ensure!(args.next().is_none());
        let output = fleet::ignite(&path, &trace, cap, &rates, apply).await?;
        println!("{output}");
        return Ok(());
    }
    if command == "warm" {
        let n = args.next().context("warm @manifest COUNT")?.parse()?;
        ensure!(args.next().is_none(), "unexpected argument");
        let result = fleet::warm(&path, n).await?;
        println!("{result}");
        return Ok(());
    }
    if command == "select" {
        let result =
            fleet::selection::select(&path, &args.next().context("operator policy required")?)
                .await?;
        println!("{result}");
        ensure!(result["ok"] == true, "mission failed");
        return Ok(());
    }
    if command == "get" {
        let id = args.next().context("id required")?;
        println!(
            "{}",
            ledger::Ledger::open(&path)?
                .get(&id)?
                .context("unknown mission")?
        );
        return Ok(());
    }
    ensure!(
        matches!(
            command.as_str(),
            "sync" | "serve" | "run" | "evolve" | "fleet"
        ),
        "invalid command"
    );
    if command == "sync" {
        let db = ledger::Ledger::open(&path)?;
        println!(
            "{}",
            tokio::time::timeout(std::time::Duration::from_secs(120), events::sync(&db)).await??
        );
        return Ok(());
    }
    let _guard = if command != "fleet" && path != ":memory:" {
        let guard = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(format!("{path}.lock"))?;
        fs2::FileExt::try_lock_exclusive(&guard).context("ledger owned by another runner")?;
        let db = ledger::Ledger::open(&path)?;
        let n = db.recover()?;
        if n > 0 {
            eprintln!("{n} interrupted missions; not replayed");
        }
        Some(guard)
    } else {
        None
    };
    if command == "serve" {
        let engine = Arc::new(Engine::open(&path).await?);
        let result = match firecracker::warmup().await {
            Ok(()) => api::serve(engine.clone()).await,
            Err(e) => Err(e),
        };
        let _drained = engine.waves.acquire_many(4).await?;
        let vm_cleanup = firecracker::shutdown().await;
        if let Some(d) = &engine.docker {
            d.shutdown().await?;
        }
        vm_cleanup?;
        return result;
    }
    ensure!(
        command == "fleet"
            || env::var("FP_WARM")
                .unwrap_or_default()
                .parse::<usize>()
                .unwrap_or(0)
                == 0,
        "FP_WARM requires serve"
    );
    ensure!(
        command == "fleet"
            || env::var("FP_FC_WARM")
                .unwrap_or_default()
                .parse::<usize>()
                .unwrap_or(0)
                == 0,
        "FP_FC_WARM requires serve"
    );
    let mut buf = Vec::new();
    std::io::stdin().take(4194305).read_to_end(&mut buf)?;
    ensure!(buf.len() <= 4194304);
    if command == "evolve" {
        let out = evolve::evolve(
            Arc::new(Engine::open(&path).await?),
            serde_json::from_slice(&buf)?,
        )
        .await?;
        println!("{out}");
        return Ok(());
    }
    let jobs = serde_json::from_slice(&buf)?;
    let r = match command.as_str() {
        "run" => Arc::new(Engine::open(&path).await?).wave(jobs).await?,
        "fleet" => fleet::fleet(&path, jobs).await?,
        _ => anyhow::bail!("run|get|serve DB or fleet PORTS"),
    };
    println!("{r}");
    ensure!(r["ok"] == true, "mission failed");
    Ok(())
}
