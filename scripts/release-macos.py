#!/usr/bin/env python3
"""Build, sign, notarize and staple LitterBox.app on the local Mac.

The signing code lives in oana-ffg/ratatoskr-skill-sync. It reads the credentials from gopass and
keeps them in memory. Check that repository out next to this one, or pass --signing-module.
"""
import argparse
import importlib.util
import os
from pathlib import Path
import plistlib
import subprocess
import sys
import tempfile
import tomllib

ROOT = Path(__file__).resolve().parent.parent
BUNDLE_ID = "com.firefungames.litterbox"
TEAM = "RY297J6VR2"
CERTIFICATE = "apple/developer-id-application/certificate"
SIGNING_KEY = "apple/developer-id-application/private-key"
NOTARY_KEY = "apple/app-store-connect/ratatoskr-notarization/private-key"
SIGNING_MODULE = ROOT.parent / "ratatoskr-skill-sync/scripts/macos_signing.py"


def load_signing(path):
    if not path.is_file():
        raise SystemExit(f"Signing module not found: {path}")
    spec = importlib.util.spec_from_file_location("macos_signing", path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def bundle_version(app):
    info = plistlib.loads((app / "Contents/Info.plist").read_bytes())
    version = tomllib.loads((ROOT / "Cargo.toml").read_text())["workspace"]["package"]["version"]
    if (info["CFBundleIdentifier"], info["CFBundleShortVersionString"]) != (BUNDLE_ID, version):
        raise ValueError(f"{app} is not LitterBox {version}")
    return version


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--signing-module", type=Path, default=SIGNING_MODULE)
    parser.add_argument("--output", type=Path, default=ROOT / "target/release-macos")
    args = parser.parse_args()
    signing = load_signing(args.signing_module)

    # A fixed place, so an older bundle elsewhere is never signed by mistake.
    target = ROOT / "target"
    subprocess.run(["npm", "run", "tauri", "--", "build", "--bundles", "app"], cwd=ROOT / "desktop",
                   env={**os.environ, "CARGO_TARGET_DIR": str(target)}, check=True)
    app = target / "release/bundle/macos/LitterBox.app"
    version = bundle_version(app)
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=True)

    with tempfile.TemporaryDirectory(prefix="litterbox-release-") as directory:
        certificate = Path(directory) / "publisher.cer"
        # Only the public certificate is written to disk. The private key stays in memory.
        signing.run("gopass", "fscopy", CERTIFICATE, certificate)
        with signing.signing_identity(certificate, SIGNING_KEY) as identity:
            signing.sign(app / "Contents/MacOS/litterbox", "litterbox", TEAM, identity)
            signing.sign(app, BUNDLE_ID, TEAM, identity)

    archive = output / f"LitterBox-{version}-macos.zip"
    signing.run("ditto", "--norsrc", "--noextattr", "--noacl", "-c", "-k", "--keepParent", app, archive)
    signing.notarize(archive, NOTARY_KEY, output / "notarization.json")
    signing.run("xcrun", "stapler", "staple", app)
    # Pack again, now with Apple's ticket inside, and check what people will actually unpack.
    signing.run("ditto", "--norsrc", "--noextattr", "--noacl", "-c", "-k", "--keepParent", app, archive)
    with tempfile.TemporaryDirectory(prefix="litterbox-check-") as directory:
        signing.run("ditto", "-x", "-k", archive, directory)
        unpacked = Path(directory) / app.name
        bundle_version(unpacked)
        signing.verify(unpacked, BUNDLE_ID, TEAM)
        signing.run("xcrun", "stapler", "validate", unpacked)
        signing.run("/usr/sbin/spctl", "--assess", "--type", "execute", "--verbose=2", unpacked)
    print(f"Signed and notarized: {archive}")


if __name__ == "__main__":
    try:
        main()
    except (ValueError, OSError, subprocess.CalledProcessError) as error:
        sys.exit(str(error))
