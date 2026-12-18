"""Stage verified DefraDB artifacts from an offline release cache."""
import argparse
import hashlib
import platform
import shutil
import tarfile
import tempfile
from pathlib import Path

VERSION = "0.20.0"
SHA256 = {
    "darwin_arm64": "87f1a4a1fc7fd8d5c89da0dd28e2a8ab99cc53a92c1e04400c6d5f76465309b2",
    "darwin_x86_64": "4b58c63bf05d6f86ca83faf7f5c61448e827700324b881da40cc0ed26b74e301",
    "ios_xcframework": "346cdc37537c0589970d1db9f1d89341be4a601316220368778d20223b260959",
}


def stage(cache, vendor, target):
    archive = cache / f"defra-ffi-lean_v{VERSION}_{target}.tar.gz"
    with archive.open("rb") as source:
        checksum = hashlib.sha256()
        for chunk in iter(lambda: source.read(1024 * 1024), b""):
            checksum.update(chunk)
        if checksum.hexdigest() != SHA256[target]:
            raise ValueError(f"Checksum mismatch: {archive}")
        source.seek(0)
        with tarfile.open(fileobj=source, mode="r:gz") as bundle:
            for entry in bundle:
                name = Path(entry.name)
                if not entry.isfile() or name.is_absolute() or ".." in name.parts:
                    continue
                if target == "ios_xcframework":
                    if name.parts[:2] != ("xcframework", "DefraFFI.xcframework"):
                        continue
                    dest = vendor / name.relative_to("xcframework")
                elif entry.name in {"libdefra_ffi.dylib", "defra.h"}:
                    dest = vendor / "DefraMac" / name
                else:
                    continue
                dest.parent.mkdir(parents=True, exist_ok=True)
                with bundle.extractfile(entry) as inp, dest.open("xb") as out:
                    shutil.copyfileobj(inp, out)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("project", type=Path)
    parser.add_argument("cache", type=Path)
    parser.add_argument("--ios", action="store_true")
    args = parser.parse_args()
    dest = args.project / "Vendor"
    if dest.exists() or dest.is_symlink():
        parser.error("Use a fresh workspace without a Vendor directory")
    with tempfile.TemporaryDirectory(dir=args.project) as tmp:
        vendor = Path(tmp) / "Vendor"
        stage(args.cache, vendor, "darwin_" + platform.machine())
        if args.ios:
            stage(args.cache, vendor, "ios_xcframework")
        (vendor / ".gitignore").write_text("*\n")
        vendor.rename(dest)


if __name__ == "__main__":
    main()
