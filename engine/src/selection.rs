//! An operator's allow-list of semantically equivalent implementations, not caller-provided commands.
use super::*;
use std::collections::HashMap;
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    id: String,
    operation: String,
    input: Value,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Route {
    runtime: String,
    us: u64,
    #[serde(default)]
    command: Vec<String>,
}
impl Route {
    fn build(&self, r: &Request) -> Result<Mission> {
        let mut job = json!({"id":r.id});
        match self.runtime.as_str() {
            "wasm" => job["wasm"] = json!(r.input.as_i64().context("integer required")?),
            "microvm" => {
                ensure!(!r.input.is_null());
                job["microvm"] = r.input.clone()
            }
            "payload" => job["payload"] = json!({"json":r.input}),
            "docker" | "process" | "containerd" => {
                ensure!(
                    self.command.first().is_some_and(|x| x.starts_with('/')),
                    "operator command required"
                );
                let mut args = self.command.clone();
                args.push(serde_json::to_string(&r.input)?);
                let key = if self.runtime == "docker" {
                    "argv"
                } else {
                    &self.runtime
                };
                job[key] = json!(args);
            }
            _ => anyhow::bail!("unknown runtime"),
        }
        let m: Mission = serde_json::from_value(job)?;
        m.validate()?;
        Ok(m)
    }
}
pub(crate) async fn select(spec: &str, path: &str) -> Result<Value> {
    ensure!(spec.starts_with('@'), "pinned manifest required");
    let mut bytes = vec![];
    std::fs::File::open(path)?
        .take(65537)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= 65536);
    let policy: HashMap<String, Vec<Route>> = serde_json::from_slice(&bytes)?;
    bytes.clear();
    std::io::stdin().take(4194305).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= 4194304);
    let input: Vec<Request> = serde_json::from_slice(&bytes)?;
    ensure!((1..=10000).contains(&input.len()));
    let http = client()?;
    let start = Instant::now();
    let (hosts, skipped) = discover(&http, spec).await?;
    let mut available = HashSet::new();
    for h in &hosts {
        if let Some(kinds) = h.info["kinds"].as_array() {
            available.extend(kinds.iter().filter_map(Value::as_str));
        }
    }
    let mut choices = json!({});
    let mut jobs = Vec::new();
    let mut size = 0;
    for r in input {
        let routes = policy.get(&r.operation).context("unknown operation")?;
        let route = routes
            .iter()
            .filter(|x| available.contains(x.runtime.as_str()))
            .min_by_key(|x| x.us)
            .context("no permitted runtime")?;
        let m = route.build(&r)?;
        size += serde_json::to_vec(&m)?.len() + 1;
        ensure!(size < 4194304, "expanded wave too large");
        choices[&r.id] = json!(m.kind());
        jobs.push(m);
    }
    let mut result = plan(&http, jobs, None, start, hosts, skipped).await?;
    result["selection"] = choices;
    Ok(result)
}
