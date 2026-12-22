use super::*;
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, Request, State},
    http::StatusCode as Code,
    middleware::{self, Next},
    response::Response,
    routing::{get, post},
};
async fn auth(State(key): State<String>, req: Request, next: Next) -> Result<Response, Code> {
    if req.headers().get("authorization").map(|h| h.as_bytes()) != Some(key.as_bytes()) {
        return Err(Code::UNAUTHORIZED);
    }
    Ok(next.run(req).await)
}
#[path = "classes.rs"]
mod classes;
#[path = "tls.rs"]
pub(crate) mod tls;
async fn workload(
    state: State<Arc<Engine>>,
    Json(batch): Json<Vec<classes::Intent>>,
) -> Result<Json<Value>, Code> {
    let jobs = classes::resolve(batch).map_err(|_| Code::UNPROCESSABLE_ENTITY)?;
    submit(state, Json(jobs)).await
}
async fn submit(
    State(engine): State<Arc<Engine>>,
    Json(jobs): Json<Vec<Mission>>,
) -> Result<Json<Value>, Code> {
    tokio::spawn(engine.wave(jobs))
        .await
        .map_err(|_| Code::INTERNAL_SERVER_ERROR)?
        .map(Json)
        .map_err(|e| {
            eprintln!("wave error: {e:#}");
            if e.is::<tokio::sync::TryAcquireError>() {
                Code::TOO_MANY_REQUESTS
            } else if e.is::<rusqlite::Error>() {
                Code::CONFLICT
            } else {
                Code::UNPROCESSABLE_ENTITY
            }
        })
}
async fn lookup(State(e): State<Arc<Engine>>, Path(id): Path<String>) -> Result<Json<Value>, Code> {
    e.db.get(&id)
        .map_err(|_| Code::INTERNAL_SERVER_ERROR)?
        .map(Json)
        .ok_or(Code::NOT_FOUND)
}
fn key() -> Result<String> {
    let k = env::var("FP_TOKEN")?;
    ensure!(
        k.len() >= 32 && k.bytes().all(|b| b.is_ascii_graphic()),
        "need a strong local bearer token"
    );
    Ok(format!("Bearer {k}"))
}
fn budget(slots: usize) -> usize {
    let cpu = std::thread::available_parallelism().map_or(1, usize::from);
    let config =
        |key: &str, default: usize| env::var(key).map_or(default, |s| s.parse().unwrap_or(0));
    let mut cap = slots.min(cpu).min(config("FP_CPU_BUDGET", cpu));
    if cfg!(target_os = "linux") {
        let available = std::fs::read_to_string("/proc/meminfo")
            .ok()
            .and_then(|s| {
                s.lines()
                    .find(|l| l.starts_with("MemAvailable:"))?
                    .split_whitespace()
                    .nth(1)?
                    .parse::<usize>()
                    .ok()
            })
            .unwrap_or(0)
            / 1024;
        let cg = |name: &str| {
            std::fs::read_to_string(format!("/sys/fs/cgroup/memory.{name}"))
                .ok()?
                .trim()
                .parse::<usize>()
                .ok()
        };
        let free = cg("max").map_or(available, |max| {
            available.min(max.saturating_sub(cg("current").unwrap_or(max)) / 1048576)
        });
        let reserve = config("FP_RESERVE_MIB", 256);
        let per = config("FP_SLOT_MIB", 128);
        cap = cap.min(free.saturating_sub(reserve).checked_div(per).unwrap_or(0));
    }
    cap
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Target {
    target: usize,
}
async fn warm(
    State(e): State<Arc<Engine>>,
    Json(target): Json<Target>,
) -> Result<Json<Value>, Code> {
    let d = e.docker.as_ref().ok_or(Code::FORBIDDEN)?;
    if d.warm_limit() == 0 {
        return Err(Code::FORBIDDEN);
    }
    d.resize(target.target)
        .await
        .map_err(|_| Code::UNPROCESSABLE_ENTITY)?;
    Ok(Json(json!({"ok":true})))
}
async fn capacity(State(e): State<Arc<Engine>>) -> Json<Value> {
    let mut kinds = Vec::new();
    if light::enabled() {
        kinds.push("process");
    }
    if native_ctr::enabled() {
        kinds.push("containerd");
    }
    if firecracker::enabled() {
        kinds.push("microvm");
    }
    if let Some(module) = &e.module {
        kinds.extend(
            ["wasm", "payload"]
                .into_iter()
                .filter(|k| module.supports(k)),
        )
    }
    if e.docker.is_some() {
        kinds.push("docker")
    }
    if e.broker.is_some() {
        kinds.push("broker")
    }
    Json(
        json!({"warm_limit":e.docker.as_ref().map_or(0,|d|d.warm_limit()),"ready":{"docker":match &e.docker {Some(d)=>d.ready().await,None=>0},"microvm":firecracker::ready()},"runner":env::var("FP_RUNNER_ID").ok(),"budget":budget(e.limit),"kinds":kinds,"slots":e.limit,"free":e.slots.available_permits(),"waves":e.waves.available_permits()}),
    )
}
pub async fn serve(engine: Arc<Engine>) -> Result<()> {
    let app = Router::new()
        .route("/v2/warm", post(warm))
        .route("/v2/capacity", get(capacity))
        .route("/v2/waves", post(submit))
        .route("/v2/workloads", post(workload))
        .route("/v2/missions/{id}", get(lookup))
        .layer(DefaultBodyLimit::max(4194304))
        .layer(middleware::from_fn_with_state(key()?, auth))
        .with_state(engine);
    let port: u16 = env::var("FP_PORT")
        .unwrap_or_else(|_| "2880".into())
        .parse()?;
    let ip = match env::var("FP_BIND") {
        Ok(value) => value.parse::<std::net::IpAddr>()?,
        Err(env::VarError::NotPresent) => std::net::Ipv4Addr::LOCALHOST.into(),
        Err(e) => return Err(e.into()),
    };
    let acceptor = tls::server(ip)?;
    let listener = tokio::net::TcpListener::bind((ip, port)).await?;
    eprintln!("listening {}", listener.local_addr()?);
    let shutdown = async {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("SIGTERM");
        tokio::select! {_=tokio::signal::ctrl_c()=>(),_=term.recv()=>()}
    };
    if let Some(acceptor) = acceptor {
        axum::serve(tls::listener(listener, acceptor), app)
            .with_graceful_shutdown(shutdown)
            .await?;
    } else {
        axum::serve(listener, app)
            .with_graceful_shutdown(shutdown)
            .await?;
    }
    Ok(())
}
