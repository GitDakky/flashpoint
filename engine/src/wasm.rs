use anyhow::Result;
use std::sync::{Arc, Mutex};
use wasmi::{Config, Engine, Linker, Module, Store, StoreLimitsBuilder};
type Fresh = (Store<wasmi::StoreLimits>, wasmi::Instance);
#[derive(Clone)]
pub struct Sandbox(
    Module,
    Arc<Linker<wasmi::StoreLimits>>,
    Option<Arc<Mutex<Vec<Fresh>>>>,
);
impl Sandbox {
    pub fn supports(&self, kind: &str) -> bool {
        let exports: &[&str] = if kind == "wasm" {
            &["run"]
        } else {
            &["memory", "alloc", "process"]
        };
        exports.iter().all(|name| self.0.get_export(name).is_some())
    }
    pub fn load(path: String) -> Result<Self> {
        let mut cfg = Config::default();
        let n = match std::env::var("FP_WASM_READY") {
            Ok(s) => s.parse::<usize>()?,
            Err(std::env::VarError::NotPresent) => 0,
            Err(e) => return Err(e.into()),
        };
        anyhow::ensure!(n <= 16, "FP_WASM_READY must be 0..16");
        cfg.consume_fuel(true)
            .compilation_mode(wasmi::CompilationMode::Eager)
            .set_cached_stacks(n.max(2));
        let engine = Engine::new(&cfg);
        let module = Module::new(&engine, std::fs::read(path)?)?;
        anyhow::ensure!(module.imports().next().is_none(), "imports forbidden");
        let mut sandbox = Self(module, Arc::new(Linker::new(&engine)), None);
        if n > 0 {
            let ready = (0..n)
                .map(|_| sandbox.fresh())
                .collect::<Result<Vec<_>>>()?;
            sandbox.2 = Some(Arc::new(Mutex::new(ready)));
        }
        Ok(sandbox)
    }
    fn fresh(&self) -> Result<(Store<wasmi::StoreLimits>, wasmi::Instance)> {
        if let Some(q) = &self.2
            && let Some(pair) = q
                .lock()
                .map_err(|_| anyhow::anyhow!("WASM queue poisoned"))?
                .pop()
        {
            return Ok(pair);
        }
        let engine = self.0.engine();
        let mut store = Store::new(
            engine,
            StoreLimitsBuilder::new()
                .memory_size(16 << 20)
                .memories(1)
                .tables(1)
                .table_elements(4096)
                .trap_on_grow_failure(true)
                .build(),
        );
        store.limiter(|s| s);
        store.set_fuel(2_000_000)?;
        let instance = self.1.instantiate(&mut store, &self.0)?.start(&mut store)?;
        Ok((store, instance))
    }
    pub fn run(&self, input: i64) -> Result<i64> {
        let (mut store, instance) = self.fresh()?;
        Ok(instance
            .get_typed_func::<i64, i64>(&store, "run")?
            .call(&mut store, input)?)
    }
}
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Payload {
    Json(Value),
    Document(String),
    Binary(String),
}
impl Sandbox {
    pub fn process(&self, input: Payload) -> Result<Value> {
        let bytes = match &input {
            Payload::Json(v) => serde_json::to_vec(v)?,
            Payload::Document(s) => s.as_bytes().to_vec(),
            Payload::Binary(s) => STANDARD.decode(s)?,
        };
        anyhow::ensure!(bytes.len() <= 1048576, "payload too large");
        let (mut store, i) = self.fresh()?;
        let mem = i
            .get_memory(&store, "memory")
            .ok_or_else(|| anyhow::anyhow!("missing memory"))?;
        let len = bytes.len() as i32;
        let offset = i
            .get_typed_func::<i32, i32>(&store, "alloc")?
            .call(&mut store, len)?;
        mem.write(&mut store, offset as u32 as usize, &bytes)?;
        let packed = i
            .get_typed_func::<(i32, i32), i64>(&store, "process")?
            .call(&mut store, (offset, len))? as u64;
        let count = packed as u32 as usize;
        anyhow::ensure!(count <= 1048576, "output too large");
        let mut out = vec![0; count];
        mem.read(&store, (packed >> 32) as usize, &mut out)?;
        Ok(match input {
            Payload::Json(_) => json!({"json":serde_json::from_slice::<Value>(&out)?}),
            Payload::Document(_) => json!({"document":String::from_utf8(out)?}),
            Payload::Binary(_) => json!({"binary":STANDARD.encode(out)}),
        })
    }
}
