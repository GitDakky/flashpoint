//! Single-use Docker retirement. This module is a child of docker, like pool.
use super::*;
use crate::ledger::Ledger;
use futures_util::{StreamExt, stream};
use tokio::{
    sync::{Mutex, mpsc},
    task::JoinHandle,
};
use uuid::Uuid;

pub(crate) struct Target {
    pub attempt: String,
    pub container: String,
    pub image: String,
    pub scope: Option<String>,
    pub warm: bool,
}

pub(crate) struct Ticket(pub Target, pub mpsc::OwnedPermit<Target>);

pub(super) struct Queue {
    tx: std::sync::Mutex<Option<mpsc::Sender<Target>>>,
    worker: Mutex<Option<JoinHandle<()>>>,
}
impl Queue {
    pub(super) async fn open(
        d: Arc<Daemon>,
        db: Arc<Ledger>,
        slots: usize,
        limit: usize,
        scope: Option<&str>,
    ) -> Result<Self> {
        // No admission until outstanding receipts have had one reconciliation pass.
        for (target, valid) in db.outstanding()? {
            let result = if valid {
                d.reconcile(&target, scope).await
            } else {
                Err(anyhow::anyhow!("cleanup receipt mismatch"))
            };
            record(&db, &target, result)?;
        }
        let (tx, rx) = mpsc::channel::<Target>(limit + slots);
        let worker = tokio::spawn(async move {
            stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|v| (v, rx)) })
                .for_each_concurrent(slots, |target| {
                    let (db, d) = (&db, &d);
                    async move {
                        // Live IDs came directly from create / exclusive checkout.
                        let result = d.remove(&target.container).await;
                        if let Err(e) = record(db, &target, result) {
                            eprintln!("cleanup receipt {}: {e:#}", target.attempt);
                        }
                    }
                })
                .await;
        });
        Ok(Self {
            tx: std::sync::Mutex::new(Some(tx)),
            worker: Mutex::new(Some(worker)),
        })
    }
    pub(super) async fn reserve(&self) -> Result<mpsc::OwnedPermit<Target>> {
        let tx = self
            .tx
            .lock()
            .unwrap()
            .clone()
            .context("retirement closed")?;
        Ok(tx.reserve_owned().await?)
    }
    pub(super) async fn drain(&self) -> Result<()> {
        self.tx.lock().unwrap().take();
        if let Some(worker) = self.worker.lock().await.take() {
            worker.await?;
        }
        Ok(())
    }
}
fn record(db: &Ledger, t: &Target, result: Result<()>) -> Result<()> {
    if let Err(e) = &result {
        eprintln!("cleanup {}: {e:#}", t.attempt);
    }
    db.cleaned(t, result.err().map(|e| e.to_string()))
}
fn canonical(s: &str) -> bool {
    Uuid::parse_str(s).is_ok_and(|v| v.to_string() == s)
}
impl Daemon {
    async fn reconcile(&self, t: &Target, scope: Option<&str>) -> Result<()> {
        let cid = &t.container;
        ensure!(
            cid.len() == 64
                && cid
                    .bytes()
                    .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
                && canonical(&t.attempt)
                && t.image == self.image,
            "invalid retirement identity or image"
        );
        let response = self
            .http
            .get(format!("{API}/containers/{cid}/json"))
            .timeout(Duration::from_secs(10))
            .send()
            .await?;
        if response.status() == 404 {
            return Ok(());
        }
        ensure!(
            response.status() == 200,
            "inspection failed: {}",
            response.status()
        );
        let v: Value = response.json().await?;
        let labels = &v["Config"]["Labels"];
        let slot = if t.warm {
            ensure!(t.scope.is_some() && labels.get("fp.attempt").is_none());
            labels["fp.pool.slot"].as_str().context("missing slot")?
        } else {
            ensure!(labels["fp.attempt"] == t.attempt, "attempt mismatch");
            &t.attempt
        };
        if let Some(s) = &t.scope {
            ensure!(
                scope == Some(s.as_str())
                    && canonical(s)
                    && labels["fp.pool.scope"] == *s
                    && labels["fp.pool.version"] == "1"
                    && labels["fp.pool.slot"] == slot,
                "pool ownership mismatch"
            );
        } else {
            ensure!(
                ["fp.pool.scope", "fp.pool.version", "fp.pool.slot"]
                    .iter()
                    .all(|k| labels.get(*k).is_none()),
                "unexpected pool owner"
            );
        }
        ensure!(
            canonical(slot)
                && v["Name"] == format!("/fp-{slot}")
                && v["Id"] == *cid
                && v["Image"] == self.image,
            "container identity mismatch"
        );
        self.remove(cid).await
    }
}
