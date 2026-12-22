//! One read-only overlayfs view per execution, never an active upper layer.
use super::{check_root, req};
use anyhow::{Context, Result, ensure};
use containerd_client::{
    services::v1::snapshots::{self as api, Info, Kind, snapshots_client::SnapshotsClient},
    tonic::{Code, transport::Channel},
    types::Mount,
};
use std::{collections::HashMap, ffi::OsString, fs, os::unix::fs::MetadataExt, path::Path};
use uuid::Uuid;

pub(super) const ENV: &str = "FP_CTR_SNAPSHOT_PARENT";
pub(super) const PLUGIN: &str = "overlayfs";
const GC: &str = "containerd.io/gc.root";
const STORE: &str = "/var/lib/containerd/io.containerd.snapshotter.v1.overlayfs/snapshots/";

pub(super) fn select(parent: Option<OsString>, host: bool) -> Result<Option<String>> {
    let Some(parent) = parent else {
        return Ok(None);
    };
    ensure!(!host, "choose only one containerd root source");
    let parent = parent
        .into_string()
        .ok()
        .context("invalid snapshot parent")?;
    ensure!(
        parent.len() <= 100
            && parent.strip_prefix("fp-base-").is_some_and(
                |s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            ),
        "invalid snapshot parent"
    );
    Ok(Some(parent))
}
fn check_parent(info: &Info, name: &str) -> Result<()> {
    ensure!(
        info.name == name
            && info.parent.is_empty()
            && info.kind == Kind::Committed as i32
            && info.labels.get("fp.trusted").is_some_and(|v| v == "v1")
            && info.labels.get(GC).is_some_and(|v| v == "true"),
        "untrusted snapshot parent"
    );
    Ok(())
}
struct Identity {
    key: String,
    parent: String,
    labels: HashMap<String, String>,
}
impl Identity {
    fn new(parent: String, token: &str, attempt: &str) -> Self {
        Self {
            key: format!("fp-view-{}", Uuid::new_v4()),
            parent,
            labels: [
                ("fp.owner".into(), token.into()),
                ("fp.attempt".into(), attempt.into()),
                (GC.into(), "true".into()),
            ]
            .into(),
        }
    }
    fn verify(&self, info: &Info) -> Result<()> {
        ensure!(
            info.name == self.key
                && info.parent == self.parent
                && info.kind == Kind::View as i32
                && self
                    .labels
                    .iter()
                    .all(|(k, v)| info.labels.get(k) == Some(v)),
            "foreign snapshot view"
        );
        Ok(())
    }
}
fn bind<'a>(mounts: &'a [Mount], mode: &str) -> Result<&'a Path> {
    let [m] = mounts else {
        anyhow::bail!("expected one snapshot mount")
    };
    ensure!(
        m.r#type == "bind"
            && m.target.is_empty()
            && m.options.len() == 2
            && m.options.iter().any(|o| o == mode)
            && m.options.iter().any(|o| o == "rbind")
            && m.source
                .strip_prefix(STORE)
                .and_then(|s| s.strip_suffix("/fs"))
                .is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit())),
        "unsafe snapshot mount"
    );
    Ok(Path::new(&m.source))
}
fn readonly(text: &str) -> bool {
    // Check per-mount flags, not superblock flags: a read-only bind may have a writable backing store.
    let mut found = false;
    for line in text.lines() {
        let Some((left, right)) = line.split_once(" - ") else {
            return false;
        };
        let mut fields = left.split_ascii_whitespace();
        let (Some(target), Some(flags)) = (fields.nth(4), fields.next()) else {
            return false;
        };
        if right.split_ascii_whitespace().count() != 3 {
            return false;
        }
        if target == "/" {
            if found || !flags.split(',').any(|f| f == "ro") || flags.split(',').any(|f| f == "rw")
            {
                return false;
            }
            found = true;
        }
    }
    found
}
pub(super) fn verify_task(pid: u32, mounts: &[Mount]) -> Result<()> {
    ensure!(pid > 0, "missing task PID");
    let expected = fs::metadata(bind(mounts, "ro")?)?;
    let actual = fs::metadata(format!("/proc/{pid}/root"))?;
    ensure!(
        expected.dev() == actual.dev()
            && expected.ino() == actual.ino()
            && readonly(&fs::read_to_string(format!("/proc/{pid}/mountinfo"))?),
        "task root not verified read-only"
    );
    Ok(())
}

pub(super) struct View {
    client: SnapshotsClient<Channel>,
    id: Identity,
    requested: bool,
    created: bool,
}
impl View {
    pub(super) fn new(ch: Channel, parent: String, token: &str, attempt: &str) -> Self {
        Self {
            client: SnapshotsClient::new(ch),
            id: Identity::new(parent, token, attempt),
            requested: false,
            created: false,
        }
    }
    pub(super) fn key(&self) -> &str {
        &self.id.key
    }
    async fn stat(&mut self, key: String) -> Result<Option<Info>> {
        match self
            .client
            .stat(req(api::StatSnapshotRequest {
                snapshotter: PLUGIN.into(),
                key,
            }))
            .await
        {
            Err(e) if e.code() == Code::NotFound => Ok(None),
            r => Ok(Some(r?.into_inner().info.context("missing snapshot info")?)),
        }
    }
    pub(super) async fn create(&mut self) -> Result<Vec<Mount>> {
        let parent = self
            .stat(self.id.parent.clone())
            .await?
            .context("snapshot parent absent")?;
        check_parent(&parent, &self.id.parent)?;
        self.requested = true;
        let mounts = self
            .client
            .view(req(api::ViewSnapshotRequest {
                snapshotter: PLUGIN.into(),
                key: self.id.key.clone(),
                parent: self.id.parent.clone(),
                labels: self.id.labels.clone(),
            }))
            .await
            .context("snapshot view")?
            .into_inner()
            .mounts;
        self.created = true;
        let info = self
            .stat(self.id.key.clone())
            .await?
            .context("snapshot view absent")?;
        self.id.verify(&info)?;
        let current = self
            .client
            .mounts(req(api::MountsRequest {
                snapshotter: PLUGIN.into(),
                key: self.id.key.clone(),
            }))
            .await?
            .into_inner()
            .mounts;
        ensure!(current == mounts, "snapshot mount drift");
        check_root(bind(&mounts, "ro")?)?;
        Ok(mounts)
    }
    pub(super) async fn cleanup(&mut self) -> Result<()> {
        if !self.requested {
            return Ok(());
        }
        let Some(info) = self.stat(self.id.key.clone()).await? else {
            ensure!(!self.created, "snapshot disappeared");
            return Ok(());
        };
        self.id.verify(&info)?;
        self.client
            .remove(req(api::RemoveSnapshotRequest {
                snapshotter: PLUGIN.into(),
                key: self.id.key.clone(),
            }))
            .await?;
        ensure!(
            self.stat(self.id.key.clone()).await?.is_none(),
            "snapshot absence unverified"
        );
        Ok(())
    }
}
#[cfg(test)]
#[path = "../tests/snapshot/lab.rs"]
mod lab;
#[cfg(test)]
#[path = "../tests/snapshot/policy.rs"]
mod policy;
