//! Single operator-selected inference route, not an HTTP proxy.
use super::*;
use std::{os::unix::fs::MetadataExt, path::PathBuf, time::Duration};
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Prompt {
    prompt: String,
}
pub struct Broker {
    client: reqwest::Client,
    url: reqwest::Url,
    secret: PathBuf,
    model: String,
    quota: std::sync::atomic::AtomicUsize,
}
impl Broker {
    pub fn open() -> Result<Option<Self>> {
        let Ok(raw) = env::var("FP_BROKER_URL") else {
            return Ok(None);
        };
        let url = reqwest::Url::parse(&raw)?;
        ensure!(
            url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none()
        );
        let builder = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(60));
        let client = if let Ok(socket) = env::var("FP_BROKER_SOCKET") {
            ensure!(url.scheme() == "http" && url.host_str() == Some("localhost"));
            builder.unix_socket(socket).build()?
        } else {
            ensure!(url.scheme() == "https" && url.host_str().is_some());
            builder.https_only(true).build()?
        };
        let quota: usize = env::var("FP_BROKER_CALLS")?.parse()?;
        ensure!((1..=10000).contains(&quota));
        Ok(Some(Self {
            client,
            url,
            secret: env::var("FP_BROKER_SECRET_FILE")?.into(),
            model: env::var("FP_BROKER_MODEL")?,
            quota: quota.into(),
        }))
    }
    pub async fn send(&self, input: Prompt) -> Result<Value> {
        use std::sync::atomic::Ordering::SeqCst;
        ensure!(
            !input.prompt.is_empty() && input.prompt.len() <= 16384,
            "prompt budget"
        );
        self.quota
            .fetch_update(SeqCst, SeqCst, |n| n.checked_sub(1))
            .map_err(|_| anyhow::anyhow!("broker call limit"))?;
        let file = std::fs::File::open(&self.secret)?;
        let md = file.metadata()?;
        ensure!(
            md.is_file() && md.mode() & 0o077 == 0 && md.len() <= 8192,
            "private credential file required"
        );
        let mut s = String::new();
        file.take(8193).read_to_string(&mut s)?;
        let token = s.trim();
        ensure!((16..=8192).contains(&token.len()) && token.bytes().all(|b| b.is_ascii_graphic()));
        let mut response=self.client.post(self.url.clone()).bearer_auth(token).json(&json!({"model":self.model,"messages":[{"role":"user","content":input.prompt}],"max_tokens":512,"stream":false})).send().await.map_err(|_|anyhow::anyhow!("broker unavailable"))?;
        ensure!(response.status().is_success(), "broker refused");
        let mut buf = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            ensure!(buf.len() + chunk.len() <= 65536, "broker result too large");
            buf.extend_from_slice(&chunk);
        }
        let value: Value = serde_json::from_slice(&buf)?;
        let text = value["choices"][0]["message"]["content"]
            .as_str()
            .context("missing content")?;
        ensure!(
            !text.is_empty() && !text.contains(token),
            "rejected broker output"
        );
        Ok(json!({"model":self.model,"content":text}))
    }
}
