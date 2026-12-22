use super::*;
use std::{
    fs::{File, OpenOptions},
    io::Write,
    os::unix::fs::OpenOptionsExt,
    time::{SystemTime, UNIX_EPOCH},
};
struct Trace {
    file: Option<File>,
    wave: String,
    failed: bool,
}
impl Trace {
    fn open() -> Result<Self> {
        let file = env::var_os("FP_TRACE")
            .map(|p| {
                OpenOptions::new()
                    .append(true)
                    .create(true)
                    .mode(0o600)
                    .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
                    .open(p)
            })
            .transpose()?;
        if let Some(f) = &file {
            ensure!(f.metadata()?.is_file(), "trace must be regular file");
        }
        Ok(Self {
            file,
            wave: Uuid::new_v4().to_string(),
            failed: false,
        })
    }
    fn emit(&mut self, mut event: Value) {
        if let Some(f) = &mut self.file {
            event["wave"] = json!(self.wave);
            event["ts_ms"] = json!(
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_millis()
            );
            let line = format!("{event}\n");
            if f.write_all(line.as_bytes()).is_err() {
                self.failed = true;
                self.file = None;
            }
        }
    }
    fn batch(
        &mut self,
        event: &str,
        h: &Capacity,
        b: &[&Mission],
        result: Option<&Value>,
        elapsed: u128,
    ) {
        if self.file.is_none() {
            return;
        }
        let mut groups = std::collections::BTreeMap::new();
        for m in b {
            groups.entry(m.kind()).or_insert_with(Vec::new).push(&m.id);
        }
        for (kind, ids) in groups {
            let mut v = json!({"event":event,"runner":h.peer.id,"kind":kind,"ids":ids});
            if let Some(r) = result {
                v["ok"] = r["ok"].clone();
                v["elapsed_us"] = json!(elapsed);
            }
            self.emit(v);
        }
    }
}
async fn send<'a>(
    http: &Client,
    i: usize,
    h: &Capacity,
    b: Vec<&'a Mission>,
) -> (usize, Vec<&'a Mission>, Value, u128) {
    let time = Instant::now();
    let result = dispatch(http, h, &b).await;
    (i, b, result, time.elapsed().as_micros())
}
fn take<'a>(queue: &mut Vec<&'a Mission>, count: usize) -> Vec<&'a Mission> {
    queue.split_off(queue.len().saturating_sub(count))
}
pub(super) async fn execute(
    http: &Client,
    hosts: &[Capacity],
    mut queues: Vec<Vec<&Mission>>,
    ready: &[Value],
) -> Result<Value> {
    let total: usize = queues.iter().map(Vec::len).sum();
    let mut trace = Trace::open()?;
    let chunk = match env::var("FP_STEAL_CHUNK") {
        Ok(v) => v.parse::<usize>()?,
        Err(env::VarError::NotPresent) => 0,
        Err(e) => return Err(e.into()),
    };
    ensure!(chunk <= 10000, "invalid chunk");
    let mut kinds = queues.iter().flatten().map(|m| m.kind());
    let kind = kinds.next().context("empty wave")?;
    let dynamic = chunk > 0
        && kinds.all(|k| k == kind)
        && hosts.iter().all(|h| h.peer.pinned)
        && queues.iter().flatten().all(|m| !m.warm_only);
    let batch = if dynamic { chunk } else { 10000 };
    trace.emit(json!({"event":"plan","total":total,"runners":ready}));
    ensure!(!trace.failed, "cannot record plan");
    let mut pending = futures_util::stream::FuturesUnordered::new();
    let mut stolen = 0;
    let mut shards = vec![];
    let mut stop = false;
    for (i, q) in queues.iter_mut().enumerate() {
        if q.is_empty() {
            continue;
        }
        q.reverse();
        let mut b = take(q, batch);
        b.reverse();
        trace.batch("dispatch", &hosts[i], &b, None, 0);
        pending.push(send(http, i, &hosts[i], b));
    }
    while let Some((i, b, r, elapsed)) = pending.next().await {
        trace.batch("complete", &hosts[i], &b, Some(&r), elapsed);
        stop |= r["ok"] != true || trace.failed;
        shards.push(r);
        if stop || !dynamic {
            continue;
        }
        let source = if queues[i].is_empty() {
            queues
                .iter()
                .enumerate()
                .max_by_key(|(_, q)| q.len())
                .unwrap()
                .0
        } else {
            i
        };
        if queues[source].is_empty() {
            continue;
        }
        let mut b = take(&mut queues[source], batch);
        b.reverse();
        if source != i {
            stolen += b.len();
        }
        trace.batch("dispatch", &hosts[i], &b, None, 0);
        pending.push(send(http, i, &hosts[i], b));
    }
    let unstarted: Vec<_> = queues.iter().flatten().map(|m| &m.id).collect();
    let ok = !stop && unstarted.is_empty();
    trace.emit(json!({"event":"end","ok":ok}));
    Ok(
        json!({"wave":trace.wave,"ok":ok,"trace_error":trace.failed,"dynamic":dynamic,"stolen":stolen,"unstarted":unstarted,"shards":shards}),
    )
}
