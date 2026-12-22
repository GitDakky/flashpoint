use super::*;
use rusqlite::{Connection, OptionalExtension, params};
use std::sync::Mutex;
pub struct Ledger(Mutex<Connection>);
impl Ledger {
    pub fn open(path: &str) -> Result<Self> {
        let db = Connection::open(path)?;
        db.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE IF NOT EXISTS missions(id TEXT PRIMARY KEY, wave TEXT NOT NULL, attempt TEXT UNIQUE NOT NULL, kind TEXT NOT NULL, accepted INTEGER DEFAULT(unixepoch()), finished INTEGER, result TEXT); CREATE INDEX IF NOT EXISTS wave_idx ON missions(wave);")?;
        db.execute_batch(events::SCHEMA)?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS fp_cleanup(
            attempt TEXT PRIMARY KEY REFERENCES missions(attempt),container TEXT NOT NULL UNIQUE,
            image TEXT NOT NULL,scope TEXT,warm INTEGER NOT NULL,state TEXT NOT NULL,error TEXT,
            updated INTEGER NOT NULL DEFAULT(unixepoch()));
            CREATE INDEX IF NOT EXISTS fp_cleanup_open ON fp_cleanup(state) WHERE state!='done';",
        )?;
        Ok(Self(Mutex::new(db)))
    }
    pub fn reserve(&self, wave: &str, jobs: &[(Mission, String)]) -> Result<()> {
        let mut db = self.0.lock().unwrap();
        let tx = db.transaction()?;
        {
            let mut stmt =
                tx.prepare("INSERT INTO missions(id,wave,attempt,kind) VALUES(?,?,?,?)")?;
            for (m, a) in jobs {
                stmt.execute(params![m.id, wave, a, m.kind()])
                    .context("duplicate ID or unavailable ledger")?;
            }
        }
        tx.commit()?;
        Ok(())
    }
    pub fn finish(&self, items: &[(Value, Option<docker::Ticket>)]) -> Result<()> {
        let mut db = self.0.lock().unwrap();
        let tx = db.transaction()?;
        {
            let mut stmt=tx.prepare("UPDATE missions SET result=?, finished=unixepoch() WHERE attempt=? AND result IS NULL")?;
            for (v, ticket) in items {
                if let Some(docker::Ticket(t, _)) = ticket {
                    ensure!(v["attempt"] == t.attempt && v["output"]["container"] == t.container);
                    tx.execute("INSERT INTO fp_cleanup(attempt,container,image,scope,warm,state) VALUES(?,?,?,?,?,'pending')", params![t.attempt,t.container,t.image,t.scope,t.warm])?;
                }
                ensure!(stmt.execute(params![v.to_string(), v["attempt"].as_str()])? == 1);
            }
        }
        tx.commit()?;
        Ok(())
    }
    pub fn get(&self, id: &str) -> Result<Option<Value>> {
        let db = self.0.lock().unwrap();
        db.query_row("SELECT wave,attempt,kind,accepted,finished,result,state,container,error,updated FROM missions LEFT JOIN fp_cleanup USING(attempt) WHERE id=?",[id],|r|{
            let result:Option<String>=r.get(5)?;
            let mut receipt=json!({"id":id,"wave":r.get::<_,String>(0)?,"attempt":r.get::<_,String>(1)?,"kind":r.get::<_,String>(2)?,"accepted":r.get::<_,i64>(3)?,"finished":r.get::<_,Option<i64>>(4)?,"result":result.and_then(|s|serde_json::from_str::<Value>(&s).ok())});
            if let Some(state)=r.get::<_,Option<String>>(6)? {
                receipt["cleanup"]=json!({"state":state,"container":r.get::<_,String>(7)?,"error":r.get::<_,Option<String>>(8)?,"updated":r.get::<_,i64>(9)?});
            }
            Ok(receipt)
        }).optional().map_err(Into::into)
    }
    pub fn outstanding(&self) -> Result<Vec<(docker::Target, bool)>> {
        let db = self.0.lock().unwrap();
        let mut stmt = db.prepare(
            "SELECT c.attempt,c.container,c.image,c.scope,c.warm,
             COALESCE(m.kind='docker' AND json_extract(m.result,'$.attempt')=c.attempt
                AND json_extract(m.result,'$.output.container')=c.container
                AND json_extract(m.result,'$.output.warm')=c.warm,0)
             FROM fp_cleanup c LEFT JOIN missions m USING(attempt) WHERE c.state!='done'",
        )?;
        Ok(stmt
            .query_map([], |r| {
                Ok((
                    docker::Target {
                        attempt: r.get(0)?,
                        container: r.get(1)?,
                        image: r.get(2)?,
                        scope: r.get(3)?,
                        warm: r.get(4)?,
                    },
                    r.get(5)?,
                ))
            })?
            .collect::<rusqlite::Result<_>>()?)
    }
    pub fn cleaned(&self, t: &docker::Target, error: Option<String>) -> Result<()> {
        let state = if error.is_some() { "failed" } else { "done" };
        ensure!(self.0.lock().unwrap().execute("UPDATE fp_cleanup SET state=?,error=?,updated=unixepoch() WHERE attempt=? AND container=? AND state!='done'",params![state,error,t.attempt,t.container])?==1);
        Ok(())
    }
}
impl Ledger {
    pub fn pending(&self) -> Result<Vec<Value>> {
        let db = self.0.lock().unwrap();
        let mut stmt=db.prepare("SELECT o.seq,o.attempt,o.event,m.id,m.wave,m.kind,CASE WHEN o.event='accepted' THEN m.accepted ELSE m.finished END, CASE WHEN o.event='finished' THEN m.result END FROM fp_outbox o JOIN missions m USING(attempt) ORDER BY o.seq LIMIT 64")?;
        let mut rows = stmt.query([])?;
        let mut result = Vec::new();
        while let Some(row) = rows.next()? {
            result.push(json!({"seq":row.get::<_,i64>(0)?,"attempt":row.get::<_,String>(1)?,"event":row.get::<_,String>(2)?,"mission":row.get::<_,String>(3)?,"wave":row.get::<_,String>(4)?,"kind":row.get::<_,String>(5)?,"at_seconds":row.get::<_,i64>(6)?,"result":row.get::<_,Option<String>>(7)?.map(|s|serde_json::from_str::<Value>(&s)).transpose()?}));
        }
        Ok(result)
    }
    pub fn ack(&self, through: i64) -> Result<()> {
        self.0
            .lock()
            .unwrap()
            .execute("DELETE FROM fp_outbox WHERE seq<=?", [through])?;
        Ok(())
    }
    pub fn recover(&self) -> Result<usize> {
        Ok(self.0.lock().unwrap().execute("UPDATE missions SET result=json_object('id',id,'attempt',attempt,'ok',json('false'),'error','interrupted; external effects unknown'),finished=unixepoch() WHERE result IS NULL",[])?)
    }
}
