//! Finite beam search. Only deterministic i64 WASM scorers can spawn descendants.
use super::*;
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    seeds: Vec<i64>,
    rounds: usize,
    keep: usize,
    offsets: Vec<i64>,
    budget: usize,
    target: Option<i64>,
}
pub async fn evolve(engine: Arc<Engine>, p: Plan) -> Result<Value> {
    ensure!(
        (1..=32).contains(&p.rounds)
            && (1..=10000).contains(&p.budget)
            && (1..=128).contains(&p.keep)
            && (1..=32).contains(&p.offsets.len())
            && !p.seeds.is_empty()
            && p.seeds.len() <= p.budget
    );
    let prefix = Uuid::new_v4();
    let mut seen = std::collections::BTreeSet::new();
    let mut frontier: Vec<_> = p.seeds.into_iter().map(|x| (x, None::<String>)).collect();
    let mut history = vec![];
    let mut best = None::<(i64, i64)>;
    for n in 0..p.rounds {
        let mut jobs = vec![];
        let mut ancestry = std::collections::HashMap::new();
        for (x, parent) in frontier.drain(..) {
            if seen.len() == p.budget {
                break;
            }
            if !seen.insert(x) {
                continue;
            }
            let id = format!("{prefix}-{n}-{}", jobs.len());
            ancestry.insert(id.clone(), (x, parent));
            jobs.push(serde_json::from_value(json!({"id":id,"wasm":x}))?);
        }
        if jobs.is_empty() {
            break;
        }
        let wave = engine.clone().wave(jobs).await?;
        ensure!(wave["ok"] == true, "generation failed: {}", wave["wave"]);
        let mut scored = vec![];
        for r in wave["results"].as_array().context("results")? {
            let id = r["id"].as_str().context("id")?;
            let (x, parent) = ancestry.remove(id).context("unexpected id")?;
            let score = r["output"].as_i64().context("integer score")?;
            best = best.max(Some((score, x)));
            scored.push((score, x, id.to_string()));
            history.push(json!({"round":n,"wave":wave["wave"],"id":id,"parent":parent,"input":x,"score":score}));
        }
        if p.target
            .zip(best)
            .is_some_and(|(target, (score, _))| score >= target)
        {
            break;
        }
        scored.sort_unstable();
        for (_, x, id) in scored.into_iter().rev().take(p.keep) {
            for d in &p.offsets {
                if let Some(y) = x.checked_add(*d) {
                    frontier.push((y, Some(id.clone())))
                }
            }
        }
    }
    let (score, input) = best.context("empty search")?;
    Ok(json!({"ok":true,"input":input,"score":score,"count":history.len(),"history":history}))
}
