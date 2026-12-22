//! Each worker owns at most one VMM. Only a one-shot dispatch capability
//! crosses the queue; dropping a caller never returns a used VM to stock.
use super::*;
use std::sync::Arc;
use tokio::{
    sync::{Mutex, mpsc, oneshot, watch},
    task::JoinSet,
};

pub(super) fn count(raw: &str) -> Result<usize> {
    let n = raw.parse::<usize>().context("invalid FP_FC_WARM")?;
    ensure!(
        n <= 32 && raw.bytes().all(|b| b.is_ascii_digit()),
        "FP_FC_WARM must be 0..32"
    );
    Ok(n)
}
struct Job {
    request: Vec<u8>,
    attempt: String,
    dispatch: Instant,
    reply: oneshot::Sender<Result<Value>>,
}
type Offer = oneshot::Sender<Job>;
pub(super) struct Pool {
    ready: Mutex<mpsc::Receiver<Offer>>,
    stop: watch::Sender<bool>,
    workers: Mutex<JoinSet<Result<()>>>,
    budget: Duration,
}
impl Pool {
    pub(super) async fn start(cfg: Config, n: usize) -> Result<Self> {
        let cfg = Arc::new(cfg);
        let (tx, rx) = mpsc::channel(n);
        let (stop, _) = watch::channel(false);
        let mut workers = JoinSet::new();
        let mut started = Vec::new();
        for _ in 0..n {
            let (signal, wait) = oneshot::channel();
            started.push(wait);
            let (cfg, tx, stop) = (cfg.clone(), tx.clone(), stop.clone());
            workers.spawn(async move {
                let result = worker(cfg, tx, stop.subscribe(), signal).await;
                if let Err(e) = &result {
                    stop.send_replace(true);
                    eprintln!("Firecracker pool stopped: {e:#}");
                }
                result
            });
        }
        let pool = Self {
            ready: Mutex::new(rx),
            stop,
            workers: Mutex::new(workers),
            budget: cfg.budget,
        };
        for wait in started {
            if wait.await.is_err() || !pool.open() {
                pool.shutdown().await?;
                anyhow::bail!("Firecracker warmup incomplete");
            }
        }
        Ok(pool)
    }
    pub(super) fn open(&self) -> bool {
        !*self.stop.borrow()
    }
    pub(super) fn available(&self) -> usize {
        if self.open() {
            self.ready.try_lock().map_or(0, |q| q.len())
        } else {
            0
        }
    }
    pub(super) async fn run(&self, input: Value, attempt: &str, hot: bool) -> Result<Value> {
        let dispatch = Instant::now();
        let request = encode(input, attempt)?;
        ensure!(self.open(), "Firecracker pool closed");
        let offer = if hot {
            self.ready
                .try_lock()
                .map_err(|_| anyhow::anyhow!("pool busy"))?
                .try_recv()
                .context("no warm VM")?
        } else {
            timeout(self.budget, async { self.ready.lock().await.recv().await })
                .await
                .context("Firecracker checkout deadline")?
                .context("Firecracker pool empty")?
        };
        ensure!(self.open(), "Firecracker pool closed");
        let (reply, result) = oneshot::channel();
        offer
            .send(Job {
                request,
                attempt: attempt.to_owned(),
                dispatch,
                reply,
            })
            .map_err(|_| anyhow::anyhow!("Firecracker worker unavailable"))?;
        result.await.context("Firecracker worker failed")?
    }
    pub(super) async fn shutdown(&self) -> Result<()> {
        self.stop.send_replace(true);
        let mut workers = self.workers.lock().await;
        let mut errors = Vec::new();
        while let Some(r) = workers.join_next().await {
            if let Err(e) = r.context("Firecracker join").and_then(|v| v) {
                errors.push(format!("{e:#}"));
            }
        }
        ensure!(errors.is_empty(), "Firecracker pool: {}", errors.join("; "));
        Ok(())
    }
}
async fn worker(
    cfg: Arc<Config>,
    tx: mpsc::Sender<Offer>,
    mut stop: watch::Receiver<bool>,
    started: oneshot::Sender<()>,
) -> Result<()> {
    let mut initial = Some(started);
    while !*stop.borrow() {
        let mut vm = prepare(&cfg).await?;
        let (offer, job) = oneshot::channel();
        // One offer per worker; the previous one was consumed before retirement.
        if tx.try_send(offer).is_err() {
            vm.retire().await?;
            anyhow::bail!("Firecracker offer queue unavailable");
        }
        if let Some(signal) = initial.take() {
            let _ = signal.send(());
        }
        let job = tokio::select! {
            biased;
            _=stop.changed()=>return vm.retire().await,
            status = vm.child.wait() => {
                vm.retire().await?;
                anyhow::bail!("Firecracker exited idle: {}",status?);
            }
            j=job=>j,
        };
        let Ok(job) = job else {
            vm.retire().await?;
            continue;
        };
        let outcome = vm
            .execute(&job.request, &job.attempt, Some(job.dispatch), cfg.budget)
            .await;
        vm.retire().await?;
        let _ = job.reply.send(outcome);
    }
    Ok(())
}
