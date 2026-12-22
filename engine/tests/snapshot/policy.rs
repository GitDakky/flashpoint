use super::*;
const BASE: &str = "fp-base-lab";
#[test]
fn strict_parent_selection() {
    assert!(select(None, false).unwrap().is_none());
    assert_eq!(select(Some(BASE.into()), false).unwrap().unwrap(), BASE);
    assert!(select(Some(BASE.into()), true).is_err());
    for bad in [
        "",
        "fp-base-",
        "../base",
        "fp-base-a/b",
        "fp-base-a b",
        "fp-view-a",
    ] {
        assert!(select(Some(bad.into()), false).is_err());
    }
}
#[test]
fn only_trusted_committed_single_layer() {
    let good = Info {
        name: BASE.into(),
        kind: Kind::Committed as i32,
        labels: [
            ("fp.trusted".into(), "v1".into()),
            (GC.into(), "true".into()),
        ]
        .into(),
        ..Default::default()
    };
    check_parent(&good, BASE).unwrap();
    for bad in [
        Info {
            kind: Kind::Active as i32,
            ..good.clone()
        },
        Info {
            parent: "x".into(),
            ..good.clone()
        },
        Info {
            name: "other".into(),
            ..good.clone()
        },
        Info {
            labels: Default::default(),
            ..good.clone()
        },
    ] {
        assert!(check_parent(&bad, BASE).is_err());
    }
}
#[test]
fn deletion_requires_exact_view_identity() {
    let a = Identity::new(BASE.into(), "a", "same");
    let b = Identity::new(BASE.into(), "b", "same");
    assert_ne!(a.key, b.key);
    assert_ne!(a.key, BASE);
    let good = Info {
        name: a.key.clone(),
        parent: BASE.into(),
        kind: Kind::View as i32,
        labels: a.labels.clone(),
        ..Default::default()
    };
    a.verify(&good).unwrap();
    for bad in [
        Info {
            name: b.key,
            ..good.clone()
        },
        Info {
            parent: "other".into(),
            ..good.clone()
        },
        Info {
            kind: Kind::Committed as i32,
            ..good.clone()
        },
        Info {
            labels: b.labels,
            ..good.clone()
        },
    ] {
        assert!(a.verify(&bad).is_err());
    }
}
#[test]
fn reject_mount_injection() {
    let good = Mount {
        r#type: "bind".into(),
        source: format!("{STORE}42/fs"),
        options: vec!["ro".into(), "rbind".into()],
        ..Default::default()
    };
    bind(std::slice::from_ref(&good), "ro").unwrap();
    assert!(bind(&[], "ro").is_err());
    assert!(bind(&[good.clone(), good.clone()], "ro").is_err());
    for bad in [
        Mount {
            source: "/".into(),
            ..good.clone()
        },
        Mount {
            source: format!("{STORE}../fs"),
            ..good.clone()
        },
        Mount {
            target: "/dev".into(),
            ..good.clone()
        },
        Mount {
            r#type: "overlay".into(),
            ..good.clone()
        },
        Mount {
            options: vec!["rw".into(), "rbind".into()],
            ..good.clone()
        },
        Mount {
            options: vec!["ro".into(), "rbind".into(), "rw".into()],
            ..good.clone()
        },
    ] {
        assert!(bind(&[bad], "ro").is_err());
    }
}
#[test]
fn actual_task_mount_must_be_read_only() {
    let line = "12 7 8:1 /dir / ro,relatime - ext4 /dev/vda rw";
    assert!(readonly(line));
    assert!(!readonly(&line.replace("ro,", "ro,rw,")));
    assert!(!readonly("1 2 3 4 / ro"));
    assert!(!readonly(&line.replace("ro,", "rw,")));
    assert!(!readonly(&line.replace(" / ", " /proc ")));
    assert!(!readonly(&format!("{line}\n{line}")));
}
