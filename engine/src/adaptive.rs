//! Per-stream estimates from successful, homogeneous runner receipts only.
use super::*;
use std::collections::HashMap;
#[derive(Default)]
pub(super) struct History {
    samples: HashMap<(String, Url, &'static str), (f64, Instant)>,
}
impl History {
    pub(super) fn plan(&mut self, hosts: &[Capacity], kind: &'static str) -> Vec<u64> {
        self.samples.retain(|(id, url, _), (_, at)| {
            at.elapsed() < Duration::from_secs(600)
                && hosts
                    .iter()
                    .any(|h| h.peer.id == *id && h.peer.base == *url)
        });
        let costs: Vec<_> = hosts
            .iter()
            .map(|h| {
                self.samples
                    .get(&(h.peer.id.clone(), h.peer.base.clone(), kind))
                    .map(|x| x.0)
            })
            .collect();
        let fastest = costs
            .iter()
            .flatten()
            .copied()
            .fold(f64::INFINITY, f64::min);
        costs
            .into_iter()
            .map(|c| {
                c.map_or(1000, |cost| {
                    ((cost / fastest).clamp(1., 16.) * 1000.).round() as u64
                })
            })
            .collect()
    }
    pub(super) fn observe(
        &mut self,
        kind: &'static str,
        urls: &HashMap<String, Url>,
        shards: &[Value],
    ) {
        for s in shards {
            let Some(id) = s["runner"].as_str() else {
                continue;
            };
            let Some(url) = urls.get(id) else { continue };
            let wave = &s["wave"];
            let n = wave["results"].as_array().map_or(0, Vec::len);
            let w = s["weight"].as_u64().unwrap_or_default();
            let us = wave["elapsed_us"].as_u64().unwrap_or_default();
            if s["ok"] != true
                || n < 32
                || n < 2 * w as usize
                || us == 0
                || us > 3_600_000_000
                || w == 0
            {
                continue;
            }
            let sample = us as f64 * w as f64 / n as f64;
            let key = (id.to_owned(), url.clone(), kind);
            let cost = self
                .samples
                .get(&key)
                .map_or(sample, |(old, _)| 0.6 * sample + 0.4 * old);
            self.samples.insert(key, (cost, Instant::now()));
        }
    }
}
