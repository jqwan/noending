"""Validate and archive a native NoEnding candidate, without opening a user Home."""
import hashlib
import json
import os
from pathlib import Path
import platform
import subprocess
import sys
import tarfile
import zipfile


ROOT = Path(__file__).resolve().parents[1]
RELEASE = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "src-tauri/target")).resolve() / "release"


def sha256(path):
    digest = hashlib.sha256()
    with path.open("rb") as f:
        for block in iter(lambda: f.read(1024 * 1024), b""):
            digest.update(block)
    return digest.hexdigest()


def macos():
    root = RELEASE / "bundle/macos"
    app = root / "NoEnding.app"
    tools = app / "Contents/MacOS"
    for exe in (tools / "ne", app):
        subprocess.run(["codesign", "--force", "--sign", "-", "--options", "runtime",
                        "--timestamp=none", exe], check=True)
    subprocess.run(["codesign", "--verify", "--deep", "--strict", app], check=True)
    return root, tools / "noending", tools / "ne"


def windows():
    exe, cli = RELEASE / "noending.exe", RELEASE / "ne.exe"
    files = [exe, cli]
    for name in ("conpty.dll", "OpenConsole.exe", "LICENSE"):
        src = ROOT / "src-tauri/resources/conpty" / name
        dest = RELEASE / "conpty-bundle" / name
        if sha256(src) != sha256(dest):
            raise ValueError(f"ConPTY file differs from the bundled resource: {name}")
        files.append(dest)
    return exe, cli, files


def main():
    sha = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip()
    if os.environ.get("GITHUB_SHA", sha) != sha:
        raise ValueError("Checkout differs from workflow commit")
    arch = platform.machine().lower()
    if sys.platform == "darwin":
        root, exe, cli = macos()
        name = f"NoEnding-macOS-{arch}-{sha[:12]}.tar.gz"
    elif sys.platform == "win32":
        exe, cli, files = windows()
        name = f"NoEnding-Windows-x64-{sha[:12]}.zip"
    else:
        raise ValueError("Build on macOS or Windows x64")

    schema = json.loads(subprocess.check_output([cli, "dev-schema"]))["data"]
    if schema.get("embedded") is not None:
        raise ValueError("CI candidates must not embed a development database conversion")
    info = {"commit": sha, "os": sys.platform, "arch": arch, "build_id": sha256(exe),
            "cli_sha256": sha256(cli), "database_definition": schema["definition"]}
    out = ROOT / ".tmp/candidates"
    out.mkdir(parents=True, exist_ok=True)
    manifest = out / "build.json"
    manifest.write_text(json.dumps(info, indent=2) + "\n", encoding="utf-8")
    archive = out / name
    if sys.platform == "darwin":
        # tar retains executable modes, bundle layout and the ad-hoc signature.
        with tarfile.open(archive, "w:gz") as package:
            package.add(root / "NoEnding.app", "NoEnding.app")
            package.add(manifest, "build.json")
    else:
        with zipfile.ZipFile(archive, "w", zipfile.ZIP_DEFLATED) as package:
            for path in files:
                package.write(path, path.relative_to(RELEASE))
            package.write(manifest, "build.json")
    summary = f"### `{name}`\n\nCommit `{sha}`\n\nBuild `{info['build_id']}`\n\nSHA-256 `{sha256(archive)}`\n"
    print(summary)
    if "GITHUB_OUTPUT" in os.environ:
        with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as outputs:
            outputs.write(f"archive={archive}\n")
    if "GITHUB_STEP_SUMMARY" in os.environ:
        with open(os.environ["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as report:
            report.write(summary)


if __name__ == "__main__":
    main()
