//! Blocking, loopback-only Flashpoint v2 client. See README for recovery semantics.
use serde_json::Value;
use std::{env, fmt, io::Read, time::Duration};

#[derive(Debug)]
pub enum Error {
    InvalidInput,
    Http(u16),
    Transport,
    InvalidResponse,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidInput => f.write_str("invalid Flashpoint configuration or input"),
            Self::Http(code) => write!(f, "Flashpoint HTTP {code}"),
            Self::Transport => f.write_str("Flashpoint connection failed; check receipts"),
            Self::InvalidResponse => f.write_str("invalid Flashpoint response; check receipts"),
        }
    }
}
impl std::error::Error for Error {}

pub struct Client {
    http: ureq::Agent,
    base: String,
    auth: String,
}

impl Client {
    pub fn new(port: u16, token: &str) -> Result<Self, Error> {
        if port == 0 || token.len() < 32 || !token.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(Error::InvalidInput);
        }
        Ok(Self {
            http: ureq::AgentBuilder::new()
                .redirects(0)
                .try_proxy_from_env(false)
                .timeout(Duration::from_secs(3600))
                .build(),
            base: format!("http://127.0.0.1:{port}/v2"),
            auth: format!("Bearer {token}"),
        })
    }

    pub fn from_env() -> Result<Self, Error> {
        let port = match env::var("FP_PORT") {
            Ok(v) => v.parse().map_err(|_| Error::InvalidInput)?,
            Err(env::VarError::NotPresent) => 2880,
            Err(_) => return Err(Error::InvalidInput),
        };
        Self::new(
            port,
            &env::var("FP_TOKEN").map_err(|_| Error::InvalidInput)?,
        )
    }

    /// Returns the full envelope, including mission failures. Inspect `ok`.
    pub fn submit_wave(&self, jobs: &[Value]) -> Result<Value, Error> {
        let body = serde_json::to_vec(jobs).map_err(|_| Error::InvalidInput)?;
        let request = self
            .http
            .post(&format!("{}/waves", self.base))
            .set("Authorization", &self.auth)
            .set("Content-Type", "application/json");
        decode(request.send_bytes(&body))
    }

    pub fn get_mission(&self, id: &str) -> Result<Value, Error> {
        if !(1..=100).contains(&id.len())
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
        {
            return Err(Error::InvalidInput);
        }
        decode(
            self.http
                .get(&format!("{}/missions/{id}", self.base))
                .set("Authorization", &self.auth)
                .call(),
        )
    }
}

fn decode(response: Result<ureq::Response, ureq::Error>) -> Result<Value, Error> {
    let response = response.map_err(|e| match e {
        ureq::Error::Status(code, _) => Error::Http(code),
        _ => Error::Transport,
    })?;
    if response.status() != 200 {
        return Err(Error::Http(response.status()));
    }
    let mut bytes = Vec::new();
    response
        .into_reader()
        .take(16_777_217)
        .read_to_end(&mut bytes)
        .map_err(|_| Error::Transport)?;
    if bytes.len() > 16_777_216 {
        return Err(Error::InvalidResponse);
    }
    let value: Value = serde_json::from_slice(&bytes).map_err(|_| Error::InvalidResponse)?;
    if !value.is_object() {
        return Err(Error::InvalidResponse);
    }
    Ok(value)
}
