"""Verify the Game Relay Microsoft Store MSIX artifact."""

import argparse
import hashlib
from pathlib import Path
import re
import xml.etree.ElementTree as ET
from zipfile import BadZipFile, ZipFile

PACKAGE_NAME = "PhamTuanDat.GameRelay"
PUBLISHER = "CN=72E6E51F-FB8B-49A4-AF2A-8E227B93497E"


class StoreError(Exception):
    pass


def version_parts(version):
    if not re.fullmatch(r"(?:0|[1-9][0-9]{0,4})(?:\.(?:0|[1-9][0-9]{0,4})){3}", version):
        raise StoreError("Use a four-part MSIX version.")
    parts = tuple(map(int, version.split(".")))
    if max(parts) > 65535:
        raise StoreError("Each MSIX version component must be at most 65535.")
    return parts


def verify_package(directory, version):
    parts = version_parts(version)
    if not parts[0] or parts[-1]:
        raise StoreError("The Store package must have a nonzero major and a zero revision.")

    package = directory / f"{PACKAGE_NAME}_{version}_x64_store.msix"
    checksum, filename = (directory / "SHA256SUMS.txt").read_text().split()
    with package.open("rb") as data:
        if filename != package.name or hashlib.file_digest(data, "sha256").hexdigest() != checksum:
            raise StoreError("The MSIX does not match SHA256SUMS.txt.")

    with ZipFile(package) as archive:
        manifest = ET.fromstring(archive.read("AppxManifest.xml"))
    identity = manifest.find("{http://schemas.microsoft.com/appx/manifest/foundation/windows10}Identity")
    if identity is None or identity.attrib != {
        "Name": PACKAGE_NAME,
        "Publisher": PUBLISHER,
        "Version": version,
        "ProcessorArchitecture": "x64",
    }:
        raise StoreError("The MSIX manifest does not match the Game Relay Store identity and version.")
    return package


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("version")
    args = parser.parse_args()
    try:
        package = verify_package(args.directory, args.version)
    except (StoreError, OSError, ValueError, KeyError, BadZipFile, ET.ParseError) as error:
        parser.exit(1, f"MSIX verification failed: {error}\n")
    print(f"Verified {package.name}.")


if __name__ == "__main__":
    main()
