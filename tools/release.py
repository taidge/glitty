"""Check the workspace version and package the tested host executable."""
import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import tarfile
import zipfile


def check():
    raw = subprocess.check_output(["cargo", "+stable", "metadata", "--no-deps",
                                   "--format-version=1", "--locked"])
    packages = {p["name"]: p for p in json.loads(raw)["packages"]}
    version = packages["glitty"]["version"]
    dep = next(d for d in packages["glitty"]["dependencies"] if d["name"] == "glory-term")
    if packages["glory-term"]["version"] != version or dep["req"] != f"={version}":
        raise SystemExit("Align both crate versions and the glory-term dependency")
    tag = "v" + version
    if not re.fullmatch(r"v\d+\.\d+\.\d+", tag):
        raise SystemExit("Only stable vMAJOR.MINOR.PATCH releases are supported")
    ref = os.getenv("GITHUB_REF", "")
    if ref.startswith("refs/tags/") and ref != "refs/tags/" + tag:
        raise SystemExit(f"Expected refs/tags/{tag}, got {ref}")
    for doc in [*Path(".").glob("*.md"), *Path("docs").glob("*.md")]:
        for link in re.findall(r"\]\(([^)]+)\)", doc.read_text(encoding="utf-8")):
            path = link.partition("#")[0]
            if path and "://" not in path and not (doc.parent / path).exists():
                raise SystemExit(f"Broken link in {doc}: {link}")
    return tag


def bundle(tag):
    info = subprocess.check_output(["rustc", "+stable", "-vV"], text=True)
    host = next(line[6:] for line in info.splitlines() if line.startswith("host: "))
    name = f"glitty-{tag}-{host}"
    binary = "glitty.exe" if os.name == "nt" else "glitty"
    files = {binary: Path("target/release") / binary}
    for pattern in ("LICENSE", "README*.md", "docs/*.md", "benchmarks/*.csv",
                    "crates/glory-term/integrations/*.ps1", "crates/glitty/config.example.json"):
        for path in Path(".").glob(pattern):
            files[path.as_posix()] = path
    out = Path("target/dist")
    out.mkdir(parents=True, exist_ok=True)
    if os.name == "nt":
        with zipfile.ZipFile(out / (name + ".zip"), "w", zipfile.ZIP_DEFLATED) as archive:
            for dest, path in files.items():
                archive.write(path, dest)
    else:
        with tarfile.open(out / (name + ".tar.gz"), "w:gz") as archive:
            for dest, path in files.items():
                archive.add(path, arcname=f"{name}/{dest}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=("check", "bundle"))
    args = parser.parse_args()
    release = check()
    print(release)
    if args.action == "bundle":
        bundle(release)
