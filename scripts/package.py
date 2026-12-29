"""Package a locked Windows release build. Requires Python 3.11 or later."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tomllib
from zipfile import ZipFile, ZIP_DEFLATED

root = Path(__file__).resolve().parents[1]
os.chdir(root)
version = tomllib.loads(Path("Cargo.toml").read_text("utf8"))["workspace"]["package"]["version"]
dest = Path("dist") / version
dest.mkdir(exist_ok=True, parents=True)
prefix = "BREWER-E-" + version
source = dest / (prefix + "-source.zip")
binary = dest / (prefix + "-windows-x64.zip")
docs = ["README.md", "LICENSE", "PRIVACY.md", "THIRD_PARTY_NOTICES.md", "CHANGELOG.md"]
metadata = json.loads(subprocess.check_output([
    "cargo", "metadata", "--locked", "--offline", "--format-version", "1",
    "--filter-platform", "x86_64-pc-windows-msvc"
]))


def licenses(archive):
    inventory = []
    for package in metadata["packages"]:
        if not package["source"]:
            continue
        folder = Path(package["manifest_path"]).parent
        key = package["name"] + "-" + package["version"]
        record = {field: package[field] for field in ("name", "version", "license", "repository", "authors")}
        record["files"] = []
        for file in sorted(folder.iterdir()):
            if not file.name.lower().startswith(("licen", "copying", "notice", "copyright", "unlicense")):
                continue
            for entry in ([file] if file.is_file() else sorted(file.rglob("*"))):
                if entry.is_file() and not entry.is_symlink():
                    name = f"third-party/{key}/{entry.relative_to(folder).as_posix()}"
                    archive.writestr(name, entry.read_bytes())
                    record["files"].append(name)
        if not record["files"]:
            fallback = {
                "skia-bindings": "rust-skia", "skia-safe": "rust-skia",
                "taffy": "taffy", "rspolib": "rspolib", "clipboard-win": "BSL-1.0",
            }.get(package["name"])
            if not fallback and "Apache-2.0" in (package["license"] or ""):
                fallback = "Apache-2.0"
            if not fallback:
                raise ValueError(f"Missing license file for {key}")
            name = "third-party/licenses/" + fallback + ".txt"
            if name not in archive.namelist():
                archive.writestr(name, Path("licenses", fallback + ".txt").read_bytes())
            record["files"].append(name)
        inventory.append(record)
    archive.writestr("third-party/inventory.json", json.dumps(inventory, indent=2))


with ZipFile(source, "w", ZIP_DEFLATED) as z:
    for name in docs + ["Cargo.toml", "Cargo.lock", "rust-toolchain.toml", ".gitignore"]:
        z.write(name)
    allowed = {".rs", ".toml", ".md", ".po", ".slint", ".bin", ".png", ".ico", ".rc", ".py", ".ps1", ".yml", ".txt"}
    for directory in ["apps/brewer-slint", "apps/brewer-daemon", "crates", "tests", "scripts", "licenses", ".github/workflows", "docs/screenshots"]:
        for file in sorted(Path(directory).rglob("*")):
            if file.is_file() and not file.is_symlink() and file.suffix in allowed:
                z.writestr(file.as_posix(), file.read_bytes())

with ZipFile(binary, "w", ZIP_DEFLATED) as z:
    for name in docs:
        z.write(name)
    for name in ["BREWER-E.exe", "brewer-daemon.exe"]:
        z.write(Path(metadata["target_directory"]) / "release" / name, name)
    licenses(z)

with (dest / "SHA256SUMS").open("w", encoding="ascii", newline="\n") as sums:
    for file in [source, binary]:
        with ZipFile(file) as z:
            if z.testzip() is not None:
                raise ValueError(f"Corrupt archive: {file}")
        print(hashlib.sha256(file.read_bytes()).hexdigest(), file.name, sep="  ", file=sums)
        print(file, file.stat().st_size)
