use super::*;
use std::collections::{HashMap, VecDeque};
fn read(path: &str, limit: u64) -> Result<Vec<u8>> {
    let f = std::fs::File::open(path)?;
    ensure!(f.metadata()?.is_file(), "regular file required");
    let mut b = vec![];
    f.take(limit + 1).read_to_end(&mut b)?;
    ensure!(b.len() as u64 <= limit, "rotate the input file");
    Ok(b)
}
pub(super) fn predict(path: &str, cap: usize) -> Result<(usize, usize, usize)> {
    ensure!(cap > 0, "positive cap required");
    let mut samples = VecDeque::new();
    let mut current = None;
    let mut jobs = HashSet::new();
    let data = read(path, 32 << 20)?;
    for line in data.split(|b| *b == b'\n').filter(|l| !l.is_empty()) {
        let e: Value = serde_json::from_slice(line)?;
        let wave = e["wave"].as_str().context("missing wave")?;
        if e["event"] == "plan" {
            ensure!(current.is_none(), "overlapping plans");
            let n = e["total"].as_u64().context("total")?;
            ensure!((1..=10000).contains(&n));
            current = Some((wave.to_owned(), n));
            jobs.clear();
            continue;
        }
        let (key, n) = current.as_ref().context("missing plan")?;
        ensure!(key == wave, "wrong wave");
        match e["event"].as_str() {
            Some("dispatch") => {
                if e["kind"] == "docker" {
                    for id in e["ids"].as_array().context("ids")? {
                        ensure!(
                            jobs.insert(id.as_str().context("id")?.to_owned())
                                && jobs.len() <= *n as usize,
                            "duplicate or excessive demand"
                        );
                    }
                }
            }
            Some("complete") => (),
            Some("end") => {
                if e["ok"] == true && !jobs.is_empty() {
                    if samples.len() == 32 {
                        samples.pop_front();
                    }
                    samples.push_back(jobs.len());
                }
                current = None;
            }
            _ => anyhow::bail!("unrecognised trace event"),
        }
    }
    ensure!(
        current.is_none() && samples.len() >= 3,
        "need a closed trace with at least three successful Docker waves"
    );
    let count = samples.len();
    let mut ordered = Vec::from(samples);
    ordered.sort_unstable();
    let p90 = ordered[(9 * count).div_ceil(10) - 1];
    Ok((cap.min(p90), p90, count))
}
pub(super) fn rates(path: &str) -> Result<HashMap<String, usize>> {
    let v: HashMap<String, usize> = serde_json::from_slice(&read(path, 65536)?)?;
    ensure!(
        v.values().all(|r| (1..=10000).contains(r)),
        "rate weights 1..10000"
    );
    Ok(v)
}
