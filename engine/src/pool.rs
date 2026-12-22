use super::*;
#[path = "pipeline.rs"]
mod pipeline;
use futures_util::{StreamExt, stream};
use pipeline::{Control, Pipeline};
use std::{
    collections::VecDeque,
    fs::{File, OpenOptions},
    io::{Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::PathBuf,
};
use tokio::{
    sync::{Mutex, watch},
    task::JoinHandle,
};
use uuid::Uuid;

pub(super) struct Pool {
    stock: Arc<Mutex<Stock>>,
    headroom: usize,
    pub(super) warm_limit: usize,
    wake: watch::Sender<bool>,
    worker: Mutex<Option<JoinHandle<()>>>,
    parallel: usize,
    daemon: Arc<Daemon>,
    pub(super) scope: String,
    _lock: File,
}

impl Pool {
    pub(super) async fn open(daemon: Arc<Daemon>) -> Result<Option<Self>> {
        if env::args().nth(1).as_deref() != Some("serve") {
            return Ok(None);
        }
        let setting = |key: &str, default: usize| -> Result<usize> {
            match env::var(key) {
                Ok(value) => value.parse().with_context(|| format!("invalid {key}")),
                Err(env::VarError::NotPresent) => Ok(default),
                Err(e) => Err(e.into()),
            }
        };
        let n = setting("FP_WARM", 0)?;
        let min = setting("FP_WARM_MIN", n)?;
        let max = setting("FP_WARM_MAX", min)?;
        let gate = setting("FP_WARM_GATE", min)?;
        ensure!(
            gate <= min && (min == 0 || gate > 0),
            "FP_WARM_GATE must be 1..FP_WARM_MIN for nonempty pools"
        );
        let parallel = setting("FP_WARM_CONCURRENCY", 4)?;
        ensure!(
            n <= 1000 && min <= max && max <= 1000,
            "require 0 <= FP_WARM_MIN <= FP_WARM_MAX <= 1000 and FP_WARM <= 1000"
        );
        ensure!(
            (1..=64).contains(&parallel),
            "FP_WARM_CONCURRENCY must be 1..64"
        );
        let enabled = |key: &str| -> Result<bool> {
            match env::var(key).as_deref() {
                Ok("1") => Ok(true),
                Ok("0") | Err(env::VarError::NotPresent) => Ok(false),
                _ => anyhow::bail!("{key} must be 0 or 1"),
            }
        };
        let starts = if enabled("FP_PIPELINE")? {
            let n = setting("FP_START_CONCURRENCY", parallel)?;
            ensure!((1..=64).contains(&n), "FP_START_CONCURRENCY must be 1..64");
            Some(n)
        } else {
            None
        };
        let mut control = Control::new(parallel, starts, enabled("FP_ADAPTIVE_CREATE")?);
        let db = env::args().nth(2).context("missing ledger")?;
        let path = match env::var_os("FP_POOL_STATE") {
            Some(path) => PathBuf::from(path),
            None if db == ":memory:" || db.contains("://") => {
                ensure!(max == 0, "provide FP_POOL_STATE for non-file ledger");
                return Ok(None);
            }
            None => PathBuf::from(format!("{db}.fp-pool")),
        };
        if max == 0 && !path.try_exists()? {
            return Ok(None);
        }
        // A durable scope and an exclusive local lock, never a PID or age heuristic.
        let mut lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(path)?;
        lock.try_lock().context("pool state already in use")?;
        let mut scope = String::new();
        Read::by_ref(&mut lock)
            .take(37)
            .read_to_string(&mut scope)?;
        if scope.is_empty() {
            scope = Uuid::new_v4().to_string();
            lock.write_all(scope.as_bytes())?;
            lock.sync_all()?;
        }
        ensure!(
            Uuid::parse_str(&scope)?.to_string() == scope,
            "invalid pool scope"
        );
        recover(&daemon, &scope, parallel).await?;
        if max == 0 {
            return Ok(None);
        }
        let mut idle = VecDeque::with_capacity(max);
        {
            let mut pending = Pipeline::new(&daemon, &scope, &mut control);
            while idle.len() < gate {
                pending.admit(gate - idle.len());
                match pending.next().await {
                    Ok(Some(cid)) => idle.push_back(cid),
                    Ok(None) => (),
                    Err(err) => {
                        pending.abort().await;
                        drain(&daemon, idle, parallel).await;
                        return Err(err);
                    }
                }
            }
        }
        let stock = Arc::new(Mutex::new(Stock {
            idle,
            demand: Default::default(),
            managed: None,
        }));
        let (wake, events) = watch::channel(false);
        let worker = tokio::spawn(refill(
            daemon.clone(),
            scope.clone(),
            stock.clone(),
            events,
            min,
            parallel,
            control,
        ));
        Ok(Some(Self {
            stock,
            wake,
            headroom: max - min,
            // Legacy fixed pools inherit max from min; that is not consent to resize.
            warm_limit: if env::var_os("FP_WARM_MAX").is_some() {
                max
            } else {
                0
            },
            worker: Mutex::new(Some(worker)),
            parallel,
            daemon,
            scope,
            _lock: lock,
        }))
    }
    pub(super) async fn resize(&self, n: usize) -> Result<()> {
        ensure!(self.warm_limit > 0, "live warm control disabled");
        ensure!(n <= self.warm_limit, "target exceeds FP_WARM_MAX");
        let mut stock = self.stock.lock().await;
        ensure!(
            !*self.wake.borrow() && !self.wake.is_closed(),
            "pool closed"
        );
        stock.managed = Some(n);
        stock.demand.clear();
        self.wake.send_modify(|_| {});
        Ok(())
    }
    pub(super) async fn ready(&self) -> usize {
        if self.wake.is_closed() || *self.wake.borrow() {
            return 0;
        }
        self.stock.lock().await.idle.len()
    }
    pub(super) async fn take(&self) -> Result<Option<String>> {
        let mut stock = self.stock.lock().await;
        ensure!(
            !*self.wake.borrow() && !self.wake.is_closed(),
            "pool closed"
        );
        if stock.managed.is_none() && self.headroom > 0 {
            if stock.demand.len() == self.headroom {
                stock.demand.pop_front();
            }
            stock.demand.push_back(Instant::now());
        }
        // Notify without overwriting a concurrent shutdown flag.
        self.wake.send_modify(|_| {});
        Ok(stock.idle.pop_front()) // A miss goes cold without waiting for refill.
    }
    pub(super) async fn shutdown(&self) {
        let mut worker = self.worker.lock().await;
        self.wake.send_replace(true);
        if let Some(worker) = worker.take()
            && let Err(e) = worker.await
        {
            eprintln!("pool worker failed: {e}");
        }
        let idle = std::mem::take(&mut self.stock.lock().await.idle);
        drain(&self.daemon, idle, self.parallel).await;
    }
}

struct Stock {
    idle: VecDeque<String>,
    demand: VecDeque<Instant>,
    managed: Option<usize>,
}

// Use local Docker latency rather than host load: Desktop runs in a separate VM.
#[derive(Default)]
struct Pressure {
    retry: Option<Instant>,
    slow_until: Option<Instant>,
}

impl Pressure {
    fn observe(&mut self, now: Instant, elapsed: Duration, failed: bool) {
        if failed {
            self.retry = Some(now + Duration::from_secs(1));
        }
        if failed || elapsed >= Duration::from_secs(2) {
            self.slow_until = Some(now + Duration::from_secs(5));
        }
    }

    fn limit(&self, parallel: usize, now: Instant) -> usize {
        if self.retry.is_some_and(|t| t > now) {
            0
        } else if self.slow_until.is_some_and(|t| t > now) {
            1
        } else {
            parallel
        }
    }
}

async fn refill(
    d: Arc<Daemon>,
    scope: String,
    stock: Arc<Mutex<Stock>>,
    mut events: watch::Receiver<bool>,
    min: usize,
    parallel: usize,
    mut control: Control,
) {
    const WINDOW: Duration = Duration::from_secs(5);
    let mut pending = Pipeline::new(&d, &scope, &mut control);
    loop {
        let stopping = *events.borrow_and_update() || events.has_changed().is_err();
        if stopping {
            pending.abort().await;
            break;
        }
        let mut state = stock.lock().await;
        while state.demand.front().is_some_and(|t| t.elapsed() >= WINDOW) {
            state.demand.pop_front();
        }
        let expires = state
            .demand
            .front()
            .map(|t| WINDOW.saturating_sub(t.elapsed()));
        // Each arrival (including cold overflow) predicts one more checkout next window.
        // Demand is capped at max - min in take(). Count pending starts as stock.
        let target = state.managed.unwrap_or(min + state.demand.len());
        if state.idle.len() > target && pending.len() == 0 {
            let keep = target.max(state.idle.len().saturating_sub(parallel));
            let surplus = state.idle.split_off(keep);
            drop(state);
            drain(&d, surplus, parallel).await;
            continue;
        }
        pending.admit(target.saturating_sub(state.idle.len()));
        drop(state);
        let timer = expires.into_iter().chain(pending.retry()).min();
        tokio::select! {
            _ = events.changed() => (),
            _ = tokio::time::sleep(timer.unwrap_or_default()), if timer.is_some() => (),
            result = pending.next(), if pending.len() > 0 => {
                match result {
                    Ok(Some(cid)) => stock.lock().await.idle.push_back(cid),
                    Ok(None) => (),
                    Err(err) => eprintln!("warm refill failed: {err:#}"),
                }
            }
        }
    }
}
async fn drain(d: &Daemon, idle: VecDeque<String>, parallel: usize) {
    stream::iter(idle)
        .for_each_concurrent(parallel, |cid| async move { dispose(d, &cid).await })
        .await;
}
async fn dispose(d: &Daemon, cid: &str) {
    if let Err(e) = d.remove(cid).await {
        eprintln!("pool cleanup {cid}: {e:#}")
    }
}
async fn recover(d: &Daemon, scope: &str, parallel: usize) -> Result<()> {
    let filters = json!({"label":[format!("fp.pool.scope={scope}"),"fp.pool.version=1"]});
    let rows: Vec<Value> = d
        .http
        .get(format!("{API}/containers/json?all=1"))
        .query(&[("filters", filters.to_string())])
        .timeout(Duration::from_secs(10))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let mut stale = Vec::new();
    for row in &rows {
        let labels = &row["Labels"];
        let Some(slot) = labels["fp.pool.slot"].as_str() else {
            continue;
        };
        if labels["fp.pool.scope"] == scope
            && labels["fp.pool.version"] == "1"
            && Uuid::parse_str(slot).is_ok_and(|v| v.to_string() == slot)
            && row["Names"] == json!([format!("/fp-{slot}")])
            && row["ImageID"] == d.image
        {
            stale.push(id(&row["Id"])?);
        }
    }
    stream::iter(stale)
        .map(|cid| d.remove(cid))
        .buffer_unordered(parallel)
        .collect::<Vec<_>>()
        .await
        .into_iter()
        .collect()
}
#[test]
fn docker_pressure_limits_admission_without_cancelling_inflight_work() {
    let now = Instant::now();
    let mut pressure = Pressure::default();
    assert_eq!(pressure.limit(8, now), 8);
    pressure.observe(now, Duration::from_secs(2), false);
    assert_eq!(pressure.limit(8, now), 1);
    pressure.observe(now, Duration::ZERO, true);
    assert_eq!(pressure.limit(8, now), 0);
    assert_eq!(pressure.limit(8, now + Duration::from_secs(1)), 1);
    assert_eq!(pressure.limit(8, now + Duration::from_secs(6)), 8);
}

#[test]
fn adaptive_create_grows_per_window_and_halves_on_congestion() {
    let mut w = pipeline::Window::new(4, true);
    assert_eq!(w.limit(), 1);
    w.observe(Duration::ZERO, false);
    assert_eq!(w.limit(), 2);
    w.observe(Duration::ZERO, false);
    assert_eq!(w.limit(), 2);
    for _ in 0..20 {
        w.observe(Duration::ZERO, false);
    }
    assert_eq!(w.limit(), 4);
    w.observe(Duration::from_secs(2), false);
    assert_eq!(w.limit(), 2);
    w.observe(Duration::ZERO, true);
    assert_eq!(w.limit(), 1);
    let mut fixed = pipeline::Window::new(4, false);
    fixed.observe(Duration::ZERO, true);
    assert_eq!(fixed.limit(), 4);
}
