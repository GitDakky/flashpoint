//! Transactional SQLite outbox. Export never replays the workload.
use super::*;
use tokio_postgres::{Config, NoTls, config::Host};
pub const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS fp_outbox(seq INTEGER PRIMARY KEY AUTOINCREMENT, attempt TEXT NOT NULL, event TEXT NOT NULL, UNIQUE(attempt,event));
CREATE TRIGGER IF NOT EXISTS fp_accept AFTER INSERT ON missions BEGIN INSERT INTO fp_outbox(attempt,event) VALUES(new.attempt,'accepted'); END;
CREATE TRIGGER IF NOT EXISTS fp_finish AFTER UPDATE OF result ON missions WHEN old.result IS NULL AND new.result IS NOT NULL BEGIN INSERT INTO fp_outbox(attempt,event) VALUES(new.attempt,'finished'); END;
"#;
pub async fn sync(db: &ledger::Ledger) -> Result<usize> {
    let cfg = env::var("FP_PG_DSN")?.parse::<Config>()?;
    ensure!(
        !cfg.get_hosts().is_empty()
            && cfg.get_hosts().iter().all(|h| match h {
                Host::Unix(_) => true,
                Host::Tcp(s) => s == "127.0.0.1" || s == "::1",
            }),
        "use a unix socket or private loopback tunnel"
    );
    let (mut client, connection) = cfg.connect(NoTls).await?;
    tokio::spawn(async move {
        let _ = connection.await;
    });
    client.batch_execute("CREATE TABLE IF NOT EXISTS fp_events (attempt text NOT NULL,event text NOT NULL,mission text NOT NULL,wave text NOT NULL,kind text NOT NULL,runner text NOT NULL,at_seconds bigint NOT NULL,result jsonb,PRIMARY KEY(attempt,event));CREATE INDEX IF NOT EXISTS fp_mission_history ON fp_events(mission,at_seconds)").await?;
    let mut total = 0;
    let runner = env::var("FP_RUNNER_ID")?;
    ensure!(!runner.is_empty());
    loop {
        let events = db.pending()?;
        if events.is_empty() {
            break;
        }
        let tx = client.transaction().await?;
        let body = json!(events);
        tx.execute("INSERT INTO fp_events SELECT x.attempt,x.event,x.mission,x.wave,x.kind,$2,x.at_seconds,x.result FROM jsonb_to_recordset($1) AS x(attempt text,event text,mission text,wave text,kind text,at_seconds bigint,result jsonb) ON CONFLICT(attempt,event) DO NOTHING",&[&body,&runner]).await?;
        tx.commit().await?;
        db.ack(events.last().unwrap()["seq"].as_i64().context("seq")?)?;
        total += events.len();
    }
    Ok(total)
}
