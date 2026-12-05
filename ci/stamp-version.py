"""Use release tag metadata in the disposable CI checkout."""
import os
import re
from pathlib import Path

if os.environ.get("GITHUB_REF_TYPE") != "tag" or os.environ.get("GITHUB_EVENT_NAME") == "workflow_dispatch":
    raise SystemExit(0)
tag = os.environ["GITHUB_REF_NAME"]
number = r"(?:0|[1-9][0-9]*)"
identifiers = r"[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*"
match = re.fullmatch(rf"v({number}\.{number}\.{number})(?:-{identifiers})?(?:\+{identifiers})?", tag)
if not match:
    raise SystemExit(f"Expected a semantic version tag, got {tag!r}")
version = tag[1:]


def replace(path, pattern, value):
    file = Path(path)
    text, count = re.subn(pattern, lambda m: m[1] + value, file.read_text(encoding="utf-8"), count=1)
    if not count:
        raise SystemExit(f"Missing version field in {path}")
    file.write_text(text, encoding="utf-8")


replace("Cargo.toml", r'(\[package\][^[]*?\nversion = ")[^"]+', version)
replace("Cargo.lock", r'(\[\[package\]\]\nname = "veilmesh"\nversion = ")[^"]+', version)
replace("windows/App.cs", r'(AssemblyVersion\(")[^"]+', match[1] + ".0")
replace("windows/App.cs", r'(AssemblyInformationalVersion\(")[^"]+', version)
replace("windows/app.manifest", r'(<assemblyIdentity version=")[^"]+', match[1] + ".0")
manifest = "android/app/src/main/AndroidManifest.xml"
replace(manifest, r'(android:versionName=")[^"]+', version)
# Release tags use the core workflow's increasing run number for both APKs.
replace(manifest, r'(android:versionCode=")\d+', str(3 + int(os.environ["GITHUB_RUN_NUMBER"])))
