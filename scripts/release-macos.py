#!/usr/bin/env python3
"""Build, sign, notarize and staple LitterBox.app on the local Mac.

The signing code lives in oana-ffg/ratatoskr-skill-sync. It reads the credentials from gopass and
keeps them in memory. Check that repository out next to this one, or pass --signing-module.
"""
import argparse
import importlib.util
import json
from pathlib import Path
import subprocess
import sys
import tempfile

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


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--signing-module", type=Path, default=SIGNING_MODULE)
    parser.add_argument("--output", type=Path, default=ROOT / "target/release-macos")
    args = parser.parse_args()
    signing = load_signing(args.signing_module)

    subprocess.run(["npm", "run", "tauri", "--", "build", "--bundles", "app"], cwd=ROOT / "desktop", check=True)
    version = json.loads((ROOT / "desktop/package.json").read_text())["version"]
    app = ROOT / "target/release/bundle/macos/LitterBox.app"
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=True)

    with tempfile.TemporaryDirectory(prefix="litterbox-release-") as directory:
        certificate = Path(directory) / "publisher.cer"
        # Public certificate. The private key never touches the disk unencrypted.
        certificate.write_bytes(signing.gopass(CERTIFICATE))
        with signing.signing_identity(certificate, SIGNING_KEY) as identity:
            signing.sign(app / "Contents/MacOS/litterbox", "litterbox", TEAM, identity)
            signing.sign(app, BUNDLE_ID, TEAM, identity)

    archive = output / f"LitterBox-{version}-macos.zip"
    signing.run("ditto", "--norsrc", "--noextattr", "--noacl", "-c", "-k", "--keepParent", app, archive)
    signing.notarize(archive, NOTARY_KEY, output / "notarization.json")
    signing.run("xcrun", "stapler", "staple", app)
    signing.run("/usr/sbin/spctl", "--assess", "--type", "execute", "--verbose=2", app)
    # Pack again, now with Apple's ticket inside.
    signing.run("ditto", "--norsrc", "--noextattr", "--noacl", "-c", "-k", "--keepParent", app, archive)
    print(f"Signed and notarized: {archive}")


if __name__ == "__main__":
    try:
        main()
    except (ValueError, OSError, subprocess.CalledProcessError) as error:
        sys.exit(str(error))
