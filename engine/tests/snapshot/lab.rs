//! Provisioning belongs only in this explicitly invoked lab fixture.
use super::*;
use std::{
    env,
    os::unix::fs::{PermissionsExt, symlink},
};

#[tokio::test]
#[ignore = "one-time parent provisioning; isolated lab only"]
async fn seed_snapshot_parent() -> Result<()> {
    ensure!(
        cfg!(all(target_os = "linux", target_arch = "x86_64")),
        "Linux amd64 only"
    );
    let src = env::var("FP_CTR_LAB_SEED").context("reviewed lab source required")?;
    let src = Path::new(&src);
    check_root(src)?;
    let name = select(env::var_os(ENV), env::var_os("FP_CTR_ROOTFS").is_some())?
        .context("parent required")?;
    let ch = containerd_client::connect("/run/containerd/containerd.sock").await?;
    let mut client = SnapshotsClient::new(ch);
    let stat = |key: &str| {
        req(api::StatSnapshotRequest {
            snapshotter: PLUGIN.into(),
            key: key.into(),
        })
    };
    ensure!(
        matches!(client.stat(stat(&name)).await,Err(e) if e.code()==Code::NotFound),
        "parent not confirmed absent"
    );
    let key = format!("fp-seed-{}", Uuid::new_v4());
    let owner = Uuid::new_v4().to_string();
    eprintln!("lab seed {key}, owner {owner}, parent {name}");
    let mounts = client
        .prepare(req(api::PrepareSnapshotRequest {
            snapshotter: PLUGIN.into(),
            key: key.clone(),
            parent: String::new(),
            labels: [
                ("fp.owner".into(), owner.clone()),
                (GC.into(), "true".into()),
            ]
            .into(),
        }))
        .await?
        .into_inner()
        .mounts;
    let populate = || -> Result<()> {
        let dest = bind(&mounts, "rw")?;
        super::super::check_ancestry(dest)?;
        ensure!(
            fs::read_dir(dest)?.next().is_none(),
            "seed destination not empty"
        );
        for dir in ["", "bin", "dev", "proc", "lib"] {
            let path = dest.join(dir);
            if !dir.is_empty() {
                fs::create_dir(&path)?;
            }
            fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
        }
        for bin in ["bin/busybox", "lib/ld-musl-x86_64.so.1"] {
            fs::copy(src.join(bin), dest.join(bin))?;
            ensure!(
                fs::read(src.join(bin))? == fs::read(dest.join(bin))?,
                "copy mismatch"
            );
        }
        symlink("busybox", dest.join("bin/echo"))?;
        check_root(dest)
    };
    let seed = client
        .stat(stat(&key))
        .await?
        .into_inner()
        .info
        .context("seed absent")?;
    ensure!(
        seed.name == key
            && seed.kind == Kind::Active as i32
            && seed.parent.is_empty()
            && seed.labels.get("fp.owner") == Some(&owner),
        "foreign seed"
    );
    if let Err(error) = populate() {
        client
            .remove(req(api::RemoveSnapshotRequest {
                snapshotter: PLUGIN.into(),
                key: key.clone(),
            }))
            .await?;
        ensure!(
            matches!(client.stat(stat(&key)).await,Err(e) if e.code()==Code::NotFound),
            "seed removal unverified"
        );
        return Err(error);
    }
    client
        .commit(req(api::CommitSnapshotRequest {
            snapshotter: PLUGIN.into(),
            key: key.clone(),
            name: name.clone(),
            labels: [
                ("fp.trusted".into(), "v1".into()),
                (GC.into(), "true".into()),
                ("fp.owner".into(), owner),
            ]
            .into(),
        }))
        .await?;
    ensure!(
        matches!(client.stat(stat(&key)).await,Err(e) if e.code()==Code::NotFound),
        "seed still present"
    );
    check_parent(
        &client
            .stat(stat(&name))
            .await?
            .into_inner()
            .info
            .context("parent absent")?,
        &name,
    )
}

#[tokio::test]
#[ignore = "requires explicitly configured isolated Linux snapshot lab"]
async fn live_snapshot_pair() -> Result<()> {
    let name = select(env::var_os(ENV), env::var_os("FP_CTR_ROOTFS").is_some())?
        .context("parent required")?;
    let probe =
        |text: &str| super::super::run(vec!["/bin/echo".into(), text.into()], "same-attempt");
    let (a, b) = tokio::join!(probe("left"), probe("right"));
    let (a, b) = (a?, b?);
    assert_eq!(a["stdout"], "left\n");
    assert_eq!(b["stdout"], "right\n");
    assert_ne!(a["container"], b["container"]);
    assert_ne!(a["snapshot"], b["snapshot"]);
    let mut client =
        SnapshotsClient::new(containerd_client::connect("/run/containerd/containerd.sock").await?);
    for result in [a, b] {
        let key = result["snapshot"].as_str().unwrap();
        assert!(key.starts_with("fp-view-"));
        assert!(
            matches!(client.stat(req(api::StatSnapshotRequest{snapshotter:PLUGIN.into(),key:key.into()})).await,Err(e) if e.code()==Code::NotFound)
        );
        eprintln!("retired {result}");
    }
    let parent = client
        .stat(req(api::StatSnapshotRequest {
            snapshotter: PLUGIN.into(),
            key: name.clone(),
        }))
        .await?
        .into_inner()
        .info
        .context("parent absent")?;
    check_parent(&parent, &name)
}
