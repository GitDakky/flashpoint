"""From engine/: python3 packaging/package.py EMPTY_OUTPUT_DIR (Python 3.11+)."""

import hashlib, json, shutil, subprocess, sys, tarfile, tempfile, tomllib, urllib.request
from pathlib import Path


def cmd(*args):
    return subprocess.check_output(args, text=True).strip()


def notices(target, folder):
    packages = json.loads(
        cmd(
            "cargo",
            "metadata",
            "--locked",
            "--format-version",
            "1",
            "--filter-platform",
            target,
        )
    )["packages"]
    components = []
    for p in sorted(packages, key=lambda x: (x["name"], x["version"])):
        if not p["source"]:
            continue
        name, version = p["name"], p["version"]
        dest = folder / "licenses" / (name + "-" + version)
        dest.mkdir(parents=True)
        src = Path(p["manifest_path"]).parent
        for f in src.iterdir():
            if f.is_file() and f.name.upper().startswith(
                ("LICEN", "COPYING", "NOTICE", "UNLICENSE")
            ):
                shutil.copyfile(f, dest / f.name)
        if not any(dest.iterdir()):
            # These crates keep their licence at workspace root. Only request pinned upstream trees.
            owner = "/".join(p["repository"].split("/")[3:5])
            licence = {
                "grpc/grpc-rust": "LICENSE",
                "containerd/rust-extensions": "LICENSE",
                "wasmi-labs/wasmi": "LICENSE-MIT",
                "bytecodealliance/wasm-tools": "LICENSE-MIT",
            }[owner]
            sha = json.loads((src / ".cargo_vcs_info.json").read_text())["git"]["sha1"]
            url = f"https://raw.githubusercontent.com/{owner}/{sha}/{licence}"
            if url not in cache:
                with urllib.request.urlopen(url, timeout=30) as resp:
                    cache[url] = resp.read()
                if (
                    b"License" not in cache[url]
                    and b"Permission is hereby granted" not in cache[url]
                ):
                    raise ValueError(url)
            (dest / licence).write_bytes(cache[url])
        components.append(
            {
                "type": "library",
                "name": name,
                "version": version,
                "purl": f"pkg:cargo/{name}@{version}",
                "licenses": [{"license": {"name": p["license"]}}],
            }
        )
    sbom = {
        "bomFormat": "CycloneDX",
        "specVersion": "1.5",
        "version": 1,
        "components": components,
    }
    (folder / "cargo.cdx.json").write_text(json.dumps(sbom, indent=2) + "\n")


cache = {}
out = Path(sys.argv[1]).resolve()
out.mkdir(exist_ok=True)
if any(out.iterdir()) or cmd("git", "status", "--porcelain"):
    sys.exit("Require empty output and clean checkout")
version = tomllib.loads(Path("Cargo.toml").read_text())["package"]["version"]
commit = cmd("git", "rev-parse", "HEAD")
sums = []
for arch in ("x86_64", "aarch64"):
    target = arch + "-unknown-linux-musl"
    stem = f"flashpoint-{version}-linux-{arch}"
    binary = Path("target") / target / "release/flashpoint"
    data = binary.read_bytes()
    if data[:4] != b"\x7fELF" or b"/Users/" in data or b"/home/" in data:
        sys.exit("Expected ELF without private home paths")
    with tempfile.TemporaryDirectory() as temp:
        folder = Path(temp) / stem
        folder.mkdir()
        for src in [
            binary,
            "../LICENSE",
            "../docs/production.md",
            "examples/square.wat",
            "packaging/smoke.sh",
            "packaging/flashpoint.service",
        ]:
            shutil.copy(src, folder)
        (folder / "BUILD.txt").write_text(
            f"Flashpoint {version}\n{target}\n{commit}\n"
            + cmd("rustc", "-V")
            + "\nDefault features; Cargo dependency inventory includes build dependencies.\n"
        )
        notices(target, folder)

        def clean(info):
            info.uid = info.gid = info.mtime = 0
            info.uname = info.gname = ""
            info.mode = (
                0o755
                if info.isdir() or info.name.endswith(("/flashpoint", "/smoke.sh"))
                else 0o644
            )
            return info

        tar = out / (stem + ".tar.gz")
        with tarfile.open(tar, "w:gz") as bundle:
            bundle.add(folder, arcname=stem, filter=clean)
        sums.append(hashlib.sha256(tar.read_bytes()).hexdigest() + "  " + tar.name)
(out / "SHA256SUMS").write_text("\n".join(sums) + "\n")
