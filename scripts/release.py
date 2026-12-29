#!/usr/bin/env python3
"""Release LitterBox from the local Mac.

  release.py mac       build LitterBox.app for both kinds of Mac, sign, notarize and staple it
  release.py draft     do that, add the Windows installer that CI built from this very commit, sign
                       both updates, and upload everything to a draft release
  release.py publish   check the draft again and publish it, which offers it to every installed app

The Apple signing code lives in oana-ffg/ratatoskr-skill-sync. Check that repository out next to this
one, or pass --signing-module. Private keys come from gopass and are never written to disk.
"""
import argparse
import base64
from datetime import datetime, timezone
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import plistlib
import re
import subprocess
import sys
import tempfile
import tomllib
import urllib.request

ROOT = Path(__file__).resolve().parent.parent
REPOSITORY = "oana-ffg/litterbox"
BUNDLE_ID = "com.firefungames.litterbox"
TEAM = "RY297J6VR2"
CERTIFICATE = "apple/developer-id-application/certificate"
SIGNING_KEY = "apple/developer-id-application/private-key"
NOTARY_KEY = "apple/app-store-connect/ratatoskr-notarization/private-key"
UPDATE_KEY = "litterbox/release/tauri-signing-key"
SIGNING_MODULE = ROOT.parent / "ratatoskr-skill-sync/scripts/macos_signing.py"
OUTPUT = ROOT / "target/releases"
MANIFEST = "latest.json"
LICENSES = "THIRD-PARTY-LICENSES.txt"


def load_signing(path):
    if not path.is_file():
        raise SystemExit(f"Signing module not found: {path}")
    spec = importlib.util.spec_from_file_location("macos_signing", path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def output_of(*command, **options):
    return subprocess.run([str(part) for part in command], cwd=ROOT, check=True,
                          stdout=subprocess.PIPE, **options).stdout.decode().strip()


def configuration():
    return json.loads((ROOT / "desktop/src-tauri/tauri.conf.json").read_text())


def current_version():
    """The version, which three files have to agree on."""
    versions = {
        tomllib.loads((ROOT / "Cargo.toml").read_text())["workspace"]["package"]["version"],
        json.loads((ROOT / "desktop/package.json").read_text())["version"],
        configuration()["version"],
    }
    if len(versions) != 1:
        raise ValueError(f"The versions differ: {', '.join(sorted(versions))}")
    return versions.pop()


class Files:
    def __init__(self, version):
        self.folder = OUTPUT / version
        self.mac = self.folder / f"LitterBox-{version}-macos.zip"
        self.mac_update = self.folder / f"LitterBox-{version}-macos.app.tar.gz"
        self.windows = self.folder / f"LitterBox-{version}-windows-setup.exe"
        self.licenses = self.folder / LICENSES
        self.manifest = self.folder / MANIFEST
        self.all = [self.mac, self.mac_update, self.windows, self.licenses, self.manifest]


def check_app(signing, app, version):
    info = plistlib.loads((app / "Contents/Info.plist").read_bytes())
    if (info["CFBundleIdentifier"], info["CFBundleShortVersionString"]) != (BUNDLE_ID, version):
        raise ValueError(f"{app} is not LitterBox {version}")
    signing.verify(app, BUNDLE_ID, TEAM)
    signing.run("xcrun", "stapler", "validate", app)
    signing.run("/usr/sbin/spctl", "--assess", "--type", "execute", "--verbose=2", app)
    for program in ("litterbox", "litterbox-desktop"):
        kinds = output_of("lipo", "-archs", app / "Contents/MacOS" / program).split()
        if sorted(kinds) != ["arm64", "x86_64"]:
            raise ValueError(f"{program} is only for {kinds}")
        if str(Path.home()).encode() in (app / "Contents/MacOS" / program).read_bytes():
            raise ValueError(f"{program} contains paths of this Mac")


def check_mac_archives(signing, files, version):
    """Checks what people and the updater actually unpack."""
    for archive, unpack in ((files.mac, ["ditto", "-x", "-k", files.mac]),
                            (files.mac_update, ["tar", "-xzf", files.mac_update, "-C"])):
        with tempfile.TemporaryDirectory(prefix="litterbox-check-") as folder:
            signing.run(*unpack, folder)
            if [path.name for path in Path(folder).iterdir()] != ["LitterBox.app"]:
                raise ValueError(f"{archive.name} holds something else than the app")
            check_app(signing, Path(folder) / "LitterBox.app", version)


def build_mac(signing, files, version):
    target = ROOT / "target"
    # Programs contain the paths they were built from. Those of this Mac are nobody's business.
    neutral = [f"--remap-path-prefix={ROOT}=/litterbox", f"--remap-path-prefix={Path.home()}=/build"]
    subprocess.run(["npm", "run", "tauri", "--", "build", "--bundles", "app", "--target",
                    "universal-apple-darwin", "--", "--locked"], cwd=ROOT / "desktop",
                   env={**os.environ, "CARGO_TARGET_DIR": str(target),
                        "CARGO_ENCODED_RUSTFLAGS": "\x1f".join(neutral)}, check=True)
    app = target / "universal-apple-darwin/release/bundle/macos/LitterBox.app"
    files.folder.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="litterbox-release-") as folder:
        certificate = Path(folder) / "publisher.cer"
        # Only the public certificate is written to disk.
        signing.run("gopass", "fscopy", CERTIFICATE, certificate)
        with signing.signing_identity(certificate, SIGNING_KEY) as identity:
            signing.sign(app / "Contents/MacOS/litterbox", "litterbox", TEAM, identity)
            signing.sign(app, BUNDLE_ID, TEAM, identity)
    pack = ["ditto", "--norsrc", "--noextattr", "--noacl", "-c", "-k", "--keepParent", app, files.mac]
    signing.run(*pack)
    signing.notarize(files.mac, NOTARY_KEY, files.folder / "notarization.json")
    signing.run("xcrun", "stapler", "staple", app)
    # Pack again, now with Apple's ticket inside.
    signing.run(*pack)
    signing.run("tar", "--no-xattrs", "--no-mac-metadata", "--uid", "0", "--gid", "0", "--uname",
                "", "--gname", "", "-czf", files.mac_update, "-C", app.parent, app.name)
    check_mac_archives(signing, files, version)
    print(f"Signed and notarized: {files.mac}")


def fetch_windows(files, commit):
    """Takes the installer from the CI run that tested this commit on the main branch."""
    runs = json.loads(output_of("gh", "run", "list", "-R", REPOSITORY, "--workflow", "ci.yml",
                                "--branch", "main", "--event", "push", "--commit", commit,
                                "--json", "databaseId,conclusion"))
    passed = [run["databaseId"] for run in runs if run["conclusion"] == "success"]
    if not passed:
        raise ValueError(f"CI has not passed on main for {commit}")
    with tempfile.TemporaryDirectory(prefix="litterbox-windows-") as folder:
        subprocess.run(["gh", "run", "download", str(passed[0]), "-R", REPOSITORY, "--name",
                        "installer-Windows", "--dir", folder], check=True)
        [installer] = Path(folder).rglob("*-setup.exe")
        files.windows.write_bytes(installer.read_bytes())


def sign_update(signing, path, version):
    """Returns the signature, which also covers the version."""
    environment = {**os.environ, "TAURI_SIGNING_PRIVATE_KEY_PASSWORD": "",
                   "TAURI_SIGNING_PRIVATE_KEY": signing.gopass(UPDATE_KEY).decode().strip()}
    signing.run("node", ROOT / "desktop/node_modules/@tauri-apps/cli/tauri.js", "signer", "sign",
                "--app-version", version, path, env=environment, sensitive=True)
    signature = path.with_name(path.name + ".sig")
    text = signature.read_text().strip()
    signature.unlink()
    return text


def check_update(path, signature, version):
    """Checks an update the way the app does, with the public key that is built into it."""
    public = base64.b64decode(configuration()["plugins"]["updater"]["pubkey"]).decode()
    with tempfile.TemporaryDirectory(prefix="litterbox-verify-") as folder:
        (Path(folder) / "key").write_text(public)
        (Path(folder) / "signature").write_bytes(base64.b64decode(signature))
        comment = output_of("minisign", "-V", "-Q", "-m", path, "-p", Path(folder) / "key", "-x",
                            Path(folder) / "signature")
    if f"version:{version}" not in comment.split("\t"):
        raise ValueError(f"The signature of {path.name} is for another version: {comment}")


def write_licenses(path):
    """The licenses of everything that is compiled into the app."""
    metadata = json.loads(output_of("cargo", "metadata", "--format-version", "1", "--locked"))
    parts = []
    for package in sorted(metadata["packages"], key=lambda package: package["name"]):
        if package["id"] in metadata["workspace_members"]:
            continue
        folder = Path(package["manifest_path"]).parent
        texts = [file.read_text(errors="replace").strip() for file in sorted(folder.iterdir())
                 if file.is_file() and re.match(r"(licen[sc]e|copying|notice)", file.name, re.I)]
        title = f"{package['name']} {package['version']}, {package['license']}"
        parts.append("\n\n".join([title, package["repository"] or "", *texts]))
    for name in ("svelte", "@tauri-apps/api"):
        folder = ROOT / "desktop/node_modules" / name
        package = json.loads((folder / "package.json").read_text())
        texts = [file.read_text().strip() for file in sorted(folder.glob("LICENSE*"))]
        parts.append("\n\n".join([f"{name} {package['version']}, {package['license']}", *texts]))
    path.write_text(("\n\n" + "=" * 80 + "\n\n").join(parts) + "\n")


def check_files(signing, files, version):
    check_mac_archives(signing, files, version)
    manifest = json.loads(files.manifest.read_text())
    if manifest["version"] != version:
        raise ValueError("The manifest is for another version")
    updates = {"darwin-aarch64": files.mac_update, "darwin-x86_64": files.mac_update,
               "windows-x86_64": files.windows}
    if set(manifest["platforms"]) != set(updates):
        raise ValueError("The manifest does not list every system")
    for platform, path in updates.items():
        entry = manifest["platforms"][platform]
        if entry["url"] != f"https://github.com/{REPOSITORY}/releases/download/v{version}/{path.name}":
            raise ValueError(f"The address for {platform} is wrong")
        check_update(path, entry["signature"], version)


def draft(signing, files, version, notes):
    commit = output_of("git", "rev-parse", "HEAD")
    subprocess.run(["git", "fetch", "-q", "origin", "main"], cwd=ROOT, check=True)
    if output_of("git", "status", "--porcelain") or commit != output_of("git", "rev-parse", "origin/main"):
        raise ValueError("Release from a clean checkout of the newest main")
    tags = output_of("gh", "release", "list", "-R", REPOSITORY, "--json", "tagName", "--jq", ".[].tagName")
    if f"v{version}" in tags.split():
        raise ValueError(f"There already is a release {version}")
    files.folder.mkdir(parents=True, exist_ok=True)
    fetch_windows(files, commit)
    build_mac(signing, files, version)
    write_licenses(files.licenses)
    mac = sign_update(signing, files.mac_update, version)
    windows = sign_update(signing, files.windows, version)
    address = f"https://github.com/{REPOSITORY}/releases/download/v{version}/"
    files.manifest.write_text(json.dumps({
        "version": version,
        "notes": notes,
        "pub_date": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "platforms": {
            "darwin-aarch64": {"url": address + files.mac_update.name, "signature": mac},
            "darwin-x86_64": {"url": address + files.mac_update.name, "signature": mac},
            "windows-x86_64": {"url": address + files.windows.name, "signature": windows},
        },
    }, indent=2) + "\n")
    check_files(signing, files, version)
    subprocess.run(["gh", "release", "create", f"v{version}", "-R", REPOSITORY, "--draft", "--target",
                    commit, "--title", f"LitterBox {version}", "--notes", notes,
                    *map(str, files.all)], check=True)


def numbers(version):
    return tuple(map(int, version.removeprefix("v").split(".")))


def publish(signing, files, version):
    tag = f"v{version}"
    releases = json.loads(output_of("gh", "release", "list", "-R", REPOSITORY, "--json", "tagName,isDraft"))
    if {"tagName": tag, "isDraft": True} not in releases:
        raise ValueError(f"There is no draft for {version}")
    published = [release["tagName"] for release in releases if not release["isDraft"]]
    if any(numbers(other) >= numbers(version) for other in published):
        raise ValueError(f"{version} is not newer than what is published: {', '.join(published)}")
    target = output_of("gh", "release", "view", tag, "-R", REPOSITORY, "--json", "targetCommitish", "--jq",
                       ".targetCommitish")
    if target != output_of("git", "rev-parse", "HEAD"):
        raise ValueError(f"The draft is for {target}, not for the commit that is checked out")
    with tempfile.TemporaryDirectory(prefix="litterbox-draft-") as folder:
        subprocess.run(["gh", "release", "download", tag, "-R", REPOSITORY, "--dir", folder], check=True)
        found = {path.name: hashlib.sha256(path.read_bytes()).digest() for path in Path(folder).iterdir()}
    if found != {path.name: hashlib.sha256(path.read_bytes()).digest() for path in files.all}:
        raise ValueError("The draft holds other files than the ones built here")
    check_files(signing, files, version)
    subprocess.run(["gh", "release", "edit", tag, "-R", REPOSITORY, "--draft=false", "--latest"], check=True)
    # Without signing in, like an installed app.
    with urllib.request.urlopen(configuration()["plugins"]["updater"]["endpoints"][0]) as answer:
        if answer.read() != files.manifest.read_bytes():
            raise ValueError("Installed apps do not see this release yet. Look at it on GitHub")
    print(f"Published: https://github.com/{REPOSITORY}/releases/tag/{tag}")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("step", choices=["mac", "draft", "publish"])
    parser.add_argument("--notes", help="what is new, for people who use the app")
    parser.add_argument("--signing-module", type=Path, default=SIGNING_MODULE)
    args = parser.parse_args()
    if args.step == "draft" and not args.notes:
        parser.error("draft needs --notes")
    signing = load_signing(args.signing_module)
    version = current_version()
    files = Files(version)
    if args.step == "mac":
        build_mac(signing, files, version)
    elif args.step == "draft":
        draft(signing, files, version, args.notes)
    else:
        publish(signing, files, version)


if __name__ == "__main__":
    try:
        main()
    except (ValueError, OSError, subprocess.CalledProcessError) as error:
        sys.exit(str(error))
