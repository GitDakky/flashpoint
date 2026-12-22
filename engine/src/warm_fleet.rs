//! Set absolute targets once; observe all peers in the same polling round.
use super::*;
use std::{cmp::Reverse, collections::BinaryHeap};

struct Host {
    peer: Peer,
    limit: usize,
    ready: usize,
    weight: usize,
    target: usize,
}

async fn snapshot(http: &Client, peer: Peer) -> Result<Host> {
    let name = peer.id.clone();
    let h = probe(http, peer)
        .await
        .with_context(|| format!("cannot probe {name}"))?;
    let limit = h.info["warm_limit"]
        .as_u64()
        .context("missing warm_limit")?;
    let ready = h.info["ready"]["docker"]
        .as_u64()
        .context("missing Docker stock")?;
    ensure!(
        (1..=1000).contains(&limit)
            && ready <= limit
            && h.info["kinds"]
                .as_array()
                .is_some_and(|ks| ks.iter().any(|k| k == "docker")),
        "{name}: live Docker warming unavailable or invalid capacity"
    );
    Ok(Host {
        peer: h.peer,
        limit: limit as usize,
        ready: ready as usize,
        weight: h.weight as usize,
        target: 0,
    })
}

fn allocate(hosts: &mut [Host], n: usize, reuse: bool) -> Result<()> {
    let total: usize = hosts.iter().map(|h| h.limit).sum();
    ensure!(
        n <= total,
        "requested {n} warm containers; fleet limit is {total}"
    );
    // Profile weights are bounded at 10,000; scaling by 10^8 preserves rank.
    // Existing stock has zero cold cost. Manifest order breaks ties.
    let rank = |next: usize, h: &Host| {
        (if reuse {
            next.saturating_sub(h.ready)
        } else {
            next
        }) as u64
            * 100_000_000
            / h.weight as u64
    };
    let mut queue: BinaryHeap<_> = hosts
        .iter()
        .enumerate()
        .map(|(i, h)| Reverse((rank(1, h), i)))
        .collect();
    for _ in 0..n {
        let Reverse((_, i)) = queue.pop().context("no remaining warm capacity")?;
        let h = &mut hosts[i];
        h.target += 1;
        if h.target < h.limit {
            queue.push(Reverse((rank(h.target + 1, h), i)));
        }
    }
    Ok(())
}

async fn apply(http: &Client, h: &Host) -> Result<()> {
    let v = body(
        http.post(h.peer.base.join("v2/warm")?)
            .header("Authorization", &h.peer.auth)
            .json(&json!({"target":h.target})),
        4096,
    )
    .await?;
    ensure!(v["ok"] == true, "resize rejected");
    Ok(())
}

type Rates = Option<std::collections::HashMap<String, usize>>;
async fn reconcile(
    http: &Client,
    peers: Vec<Peer>,
    n: usize,
    rates: Rates,
    write: bool,
) -> Result<Value> {
    use futures_util::future::{join_all, try_join_all};
    let mut hosts = try_join_all(peers.into_iter().map(|p| snapshot(http, p))).await?;
    if let Some(r) = &rates {
        ensure!(r.len() == hosts.len(), "profile mismatch");
        for h in &mut hosts {
            h.weight = *r.get(&h.peer.id).context("missing rate")?;
        }
    }
    allocate(&mut hosts, n, rates.is_some())?;
    if !write {
        return Ok(
            json!({"ok":true,"target":n,"runners":hosts.iter().map(|h|json!({"runner":h.peer.id,"target":h.target,"ready":h.ready,"cold":h.target.saturating_sub(h.ready)})).collect::<Vec<_>>()}),
        );
    }
    // Even coincidentally full pools must adopt the target for future refills.
    let outcomes = join_all(hosts.iter().map(|h| apply(http, h))).await;
    for (h, result) in hosts.iter().zip(outcomes) {
        result.with_context(|| {
            format!(
                "resize failed on {}; partial application possible",
                h.peer.id
            )
        })?;
    }
    loop {
        hosts = try_join_all(hosts.into_iter().map(|h| async move {
            let mut fresh = snapshot(http, h.peer).await?;
            ensure!(
                fresh.limit == h.limit,
                "warm limit changed on {}",
                fresh.peer.id
            );
            fresh.target = h.target;
            Ok::<_, anyhow::Error>(fresh)
        }))
        .await?;
        if hosts.iter().all(|h| h.ready == h.target) {
            let runners: Vec<_> = hosts
                .iter()
                .map(|h| {
                    json!({
                        "runner":h.peer.id, "target":h.target, "ready":h.ready, "warm_limit":h.limit
                    })
                })
                .collect();
            let ready: usize = hosts.iter().map(|h| h.ready).sum();
            return Ok(json!({"ok":true,"target":n,"ready":ready,"runners":runners}));
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

pub(super) async fn warm(spec: &str, n: usize) -> Result<Value> {
    provision(spec, n, None, true).await
}
pub(super) async fn provision(spec: &str, n: usize, rates: Rates, write: bool) -> Result<Value> {
    ensure!(spec.starts_with('@'), "warm requires a pinned manifest");
    let secs = match env::var("FP_WARM_TIMEOUT_SECS") {
        Ok(s) => s.parse::<u64>()?,
        Err(env::VarError::NotPresent) => 300,
        Err(e) => return Err(e.into()),
    };
    ensure!(
        (1..=3600).contains(&secs),
        "FP_WARM_TIMEOUT_SECS must be 1..3600"
    );
    tokio::time::timeout(
        Duration::from_secs(secs),
        reconcile(&client()?, peers(spec)?, n, rates, write),
    )
    .await
    .context("warm reconciliation timed out; targets may still be active")?
}
