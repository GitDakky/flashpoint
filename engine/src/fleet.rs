//! Per-wave resource snapshot. No retry after a possibly accepted request.
use super::*;
#[path = "adaptive.rs"]
mod adaptive;
#[path = "forecast.rs"]
mod forecast;
#[path = "live.rs"]
mod live;
#[path = "warm_fleet.rs"]
mod warm_fleet;
pub async fn ignite(
    spec: &str,
    trace: &str,
    cap: usize,
    rates: &str,
    apply: bool,
) -> Result<Value> {
    let (n, p90, count) = forecast::predict(trace, cap)?;
    let mut v = warm_fleet::provision(spec, n, Some(forecast::rates(rates)?), apply).await?;
    v["samples"] = json!(count);
    v["p90"] = json!(p90);
    v["applied"] = json!(apply);
    Ok(v)
}
pub async fn warm(spec: &str, n: usize) -> Result<Value> {
    warm_fleet::warm(spec, n).await
}
#[path = "selection.rs"]
pub(crate) mod selection;
use adaptive::History;
use reqwest::{Client, Url};
use std::{collections::HashSet, time::Duration};
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Endpoint {
    id: String,
    url: String,
    token_env: String,
}
struct Peer {
    id: String,
    base: Url,
    auth: String,
    pinned: bool,
}
fn peers(spec: &str) -> Result<Vec<Peer>> {
    let mut names = HashSet::new();
    let mut urls = HashSet::new();
    let pinned = spec.starts_with('@');
    let entries: Vec<Endpoint> = if let Some(path) = spec.strip_prefix('@') {
        serde_json::from_reader(std::fs::File::open(path)?.take(65536))?
    } else {
        spec.split(',')
            .map(|s| {
                let port = s.parse::<u16>()?;
                ensure!(port > 0);
                Ok(Endpoint {
                    id: format!("local-{port}"),
                    url: format!("http://127.0.0.1:{port}"),
                    token_env: "FP_TOKEN".into(),
                })
            })
            .collect::<Result<_>>()?
    };
    ensure!((1..=128).contains(&entries.len()));
    entries
        .into_iter()
        .map(|e| {
            let base = Url::parse(&e.url)?;
            ensure!(
                (base.scheme() == "https"
                    || (base.scheme() == "http"
                        && matches!(base.host_str(), Some("127.0.0.1" | "[::1]"))))
                    && base.username().is_empty()
                    && base.password().is_none()
                    && base.path() == "/"
                    && base.query().is_none()
                    && base.fragment().is_none(),
                "use HTTPS or loopback tunnel"
            );
            ensure!(
                valid_id(&e.id) && names.insert(e.id.clone()) && urls.insert(base.clone()),
                "invalid or duplicate peer"
            );
            let secret = env::var(e.token_env)?;
            ensure!(secret.len() >= 32 && secret.bytes().all(|b| b.is_ascii_graphic()));
            Ok(Peer {
                id: e.id,
                base,
                auth: format!("Bearer {secret}"),
                pinned,
            })
        })
        .collect()
}
async fn body(r: reqwest::RequestBuilder, limit: usize) -> Result<Value> {
    let mut response = r.send().await?.error_for_status()?;
    let mut data = Vec::new();
    while let Some(bytes) = response.chunk().await? {
        ensure!(data.len() + bytes.len() <= limit, "oversize response");
        data.extend(bytes);
    }
    Ok(serde_json::from_slice(&data)?)
}
struct Capacity {
    peer: Peer,
    info: Value,
    weight: u64,
    assigned: u64,
}
impl Capacity {
    fn stock(&self, m: &Mission) -> u64 {
        self.info["ready"][m.kind()].as_u64().unwrap_or(0)
    }
}
async fn probe(http: &Client, peer: Peer) -> Result<Capacity> {
    let v = body(
        http.get(peer.base.join("v2/capacity")?)
            .header("Authorization", &peer.auth)
            .timeout(Duration::from_secs(10)),
        65536,
    )
    .await?;
    ensure!(!peer.pinned || v["runner"] == peer.id, "identity mismatch");
    let free = v["free"].as_u64().unwrap_or_default();
    let slots = v["slots"].as_u64().unwrap_or_default();
    ensure!(
        (1..=256).contains(&slots)
            && free > 0
            && free <= slots
            && v["waves"].as_u64().unwrap_or(0) > 0,
        "busy"
    );
    let weight = if peer.pinned {
        free.min(v["budget"].as_u64().context("resource data missing")?)
    } else {
        free
    };
    ensure!(weight > 0, "pressure");
    Ok(Capacity {
        peer,
        weight,
        info: v,
        assigned: 0,
    })
}
async fn dispatch(http: &Client, h: &Capacity, jobs: &[&Mission]) -> Value {
    let peer = &h.peer;
    let answer = async {
        let v = body(
            http.post(peer.base.join("v2/waves")?)
                .header("Authorization", &peer.auth)
                .json(&jobs),
            16777216,
        )
        .await?;
        let rows = v["results"].as_array().context("missing results")?;
        let strict: HashSet<_> = jobs
            .iter()
            .filter(|m| m.warm_only)
            .map(|m| m.id.as_str())
            .collect();
        let mut expected: HashSet<_> = jobs.iter().map(|m| m.id.as_str()).collect();
        ensure!(
            v["ok"] == true
                && rows.len() == expected.len()
                && rows.iter().all(|r| r["ok"] == true
                    && r["id"].as_str().is_some_and(|id| expected.remove(id)
                        && (!strict.contains(id) || r["output"]["warm"] == true))),
            "partial failure; inspect receipts"
        );
        Ok::<_, anyhow::Error>(v)
    }
    .await;
    let mut shard = json!({"runner":peer.id,"port":peer.base.port_or_known_default(),"weight":h.weight,"ok":answer.is_ok()});
    match answer {
        Ok(v) => shard["wave"] = v,
        Err(e) => {
            shard["error"] = json!(e.to_string());
            shard["ids"] = json!(jobs.iter().map(|m| &m.id).collect::<Vec<_>>());
        }
    }
    shard
}
pub async fn fleet(spec: &str, jobs: Vec<Mission>) -> Result<Value> {
    schedule(&client()?, spec, jobs, None).await
}
fn client() -> Result<Client> {
    let http = api::tls::client(Client::builder())?
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .timeout(Duration::from_secs(3600))
        .build()?;
    Ok(http)
}
pub async fn stream_waves(spec: &str, hot: bool) -> Result<()> {
    use std::io::{BufRead, Write};
    let http = client()?;
    let mut history = match env::var("FP_ADAPTIVE").as_deref() {
        Ok("1") => {
            ensure!(
                spec.starts_with('@'),
                "adaptive mode requires pinned manifest"
            );
            Some(History::default())
        }
        Ok("0") | Err(env::VarError::NotPresent) => None,
        _ => anyhow::bail!("FP_ADAPTIVE must be 0 or 1"),
    };
    let mut input = std::io::stdin().lock();
    let mut line = Vec::new();
    loop {
        line.clear();
        if (&mut input).take(4194306).read_until(b'\n', &mut line)? == 0 {
            return Ok(());
        }
        ensure!(
            line.len() <= 4194305 && line.ends_with(b"\n"),
            "oversize or incomplete wave"
        );
        let result: Result<Value> = async {
            let mut jobs: Vec<Mission> = serde_json::from_slice(&line)?;
            if hot {
                for m in &mut jobs {
                    m.warm_only = true;
                }
            }
            schedule(&http, spec, jobs, history.as_mut()).await
        }
        .await;
        let mut out = std::io::stdout().lock();
        writeln!(
            out,
            "{}",
            result.unwrap_or_else(|e| json!({"ok":false,"error":e.to_string()}))
        )?;
        out.flush()?;
    }
}
async fn schedule(
    http: &Client,
    spec: &str,
    jobs: Vec<Mission>,
    history: Option<&mut History>,
) -> Result<Value> {
    let start = Instant::now();
    let (hosts, skipped) = discover(http, spec).await?;
    plan(http, jobs, history, start, hosts, skipped).await
}
async fn discover(http: &Client, spec: &str) -> Result<(Vec<Capacity>, usize)> {
    let mut probes = stream::iter(peers(spec)?)
        .map(|p| probe(http, p))
        .buffered(128);
    let mut hosts = vec![];
    let mut skipped = 0;
    while let Some(r) = probes.next().await {
        match r {
            Ok(h) => hosts.push(h),
            Err(_) => skipped += 1,
        }
    }
    Ok((hosts, skipped))
}
async fn plan(
    http: &Client,
    mut jobs: Vec<Mission>,
    mut history: Option<&mut History>,
    start: Instant,
    mut hosts: Vec<Capacity>,
    skipped: usize,
) -> Result<Value> {
    jobs.sort_by_key(|m| !m.warm_only);
    let mut ids = HashSet::new();
    ensure!((1..=10000).contains(&jobs.len()));
    for m in &jobs {
        m.validate()?;
        ensure!(ids.insert(&m.id), "duplicate mission");
    }
    let probe_us = start.elapsed().as_micros();
    let kind = jobs[0].kind();
    if !jobs.iter().all(|m| m.kind() == kind) {
        history = None;
    }
    let penalties = history
        .as_deref_mut()
        .map_or_else(|| vec![1000; hosts.len()], |h| h.plan(&hosts, kind));
    let urls = hosts
        .iter()
        .map(|h| (h.peer.id.clone(), h.peer.base.clone()))
        .collect();
    let ready:Vec<_>=hosts.iter().map(|h|json!({"id":h.peer.id,"free":h.info["free"],"slots":h.info["slots"],"ready":h.info["ready"]})).collect();
    let mut buckets = vec![vec![]; hosts.len()];
    for m in &jobs {
        let (i, h) = hosts
            .iter_mut()
            .enumerate()
            .filter(|(_, h)| {
                (!m.warm_only || h.stock(m) > 0)
                    && h.info["kinds"]
                        .as_array()
                        .is_some_and(|k| k.iter().any(|v| v == m.kind()))
            })
            .min_by_key(|(i, h)| {
                (
                    h.stock(m) == 0,
                    (h.assigned + 1) * 1000 * penalties[*i] / h.weight,
                )
            })
            .context("no eligible runner; nothing dispatched")?;
        if let Some(n) = h.stock(m).checked_sub(1) {
            h.info["ready"][m.kind()] = json!(n);
        }
        h.assigned += 1;
        buckets[i].push(m);
    }
    for b in &buckets {
        ensure!(serde_json::to_vec(b)?.len() <= 4194304, "shard too large");
    }
    let mut result = live::execute(http, &hosts, buckets, &ready).await?;
    if let Some(hist) = history {
        hist.observe(kind, &urls, result["shards"].as_array().unwrap());
    }
    result["skipped"] = json!(skipped);
    result["probe_us"] = json!(probe_us);
    result["wall_us"] = json!(start.elapsed().as_micros());
    Ok(result)
}
