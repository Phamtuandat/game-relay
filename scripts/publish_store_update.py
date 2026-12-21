"""Submit the verified Game Relay x64 MSIX using the Microsoft Store submission API."""

import argparse
import hashlib
import http.client
import json
import os
from pathlib import Path
import re
import tempfile
import time
from urllib.parse import urlencode, urlsplit
import xml.etree.ElementTree as ET
from zipfile import ZipFile

PACKAGE_NAME = "PhamTuanDat.GameRelay"
PUBLISHER = "CN=72E6E51F-FB8B-49A4-AF2A-8E227B93497E"
STORE = "https://manage.devcenter.microsoft.com"
GUID = r"[0-9a-fA-F]{8}(?:-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12}"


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


def request(url, method="GET", body=None, headers=None, timeout=30):
    address = urlsplit(url)
    if address.scheme != "https" or address.username or address.password or address.port not in (None, 443):
        raise StoreError("The Store returned an unsupported HTTPS endpoint.")
    path = address.path + ("?" + address.query if address.query else "")
    connection = http.client.HTTPSConnection(address.hostname, timeout=timeout)
    try:
        connection.request(method, path, body, headers or {})
        with connection.getresponse() as response:
            if not 200 <= response.status < 300:
                raise StoreError(f"{method} to {address.hostname} returned HTTP {response.status}.")
            content = response.read()
            return json.loads(content) if content else None
    finally:
        connection.close()


def previous_x64_package(submission, version):
    matches = [
        package for package in submission["applicationPackages"]
        if package["fileStatus"] == "Uploaded"
        and package["architecture"].lower() == "x64"
        and package["fileName"].lower().endswith(".msix")
    ]
    if len(matches) != 1:
        raise StoreError("Partner Center must have exactly one published x64 MSIX to replace.")
    if version_parts(version) <= version_parts(matches[0]["version"]):
        raise StoreError(f"The Store package version must be higher than {matches[0]['version']}.")
    return matches[0]


def publish_update(package, version, settings):
    tenant_id, client_id, secret, product_id = (
        settings.get(key, "") for key in (
            "STORE_TENANT_ID", "STORE_CLIENT_ID", "STORE_CLIENT_SECRET", "STORE_PRODUCT_ID",
        )
    )
    if not secret or not all(re.fullmatch(GUID, value) for value in (tenant_id, client_id)):
        raise StoreError("Configure STORE_TENANT_ID, STORE_CLIENT_ID, and STORE_CLIENT_SECRET.")
    if not re.fullmatch(r"[A-Z0-9]{12}", product_id):
        raise StoreError("Set STORE_PRODUCT_ID to the Store ID shown in Partner Center Product identity.")
    token_response = request(
        f"https://login.microsoftonline.com/{tenant_id}/oauth2/token",
        "POST",
        urlencode({
            "grant_type": "client_credentials", "client_id": client_id,
            "client_secret": secret, "resource": STORE,
        }),
        {"Content-Type": "application/x-www-form-urlencoded"},
    )
    auth = {"Authorization": f"Bearer {token_response['access_token']}"}

    def store_request(path, method="GET", data=None):
        headers = dict(auth)
        if data is not None:
            headers["Content-Type"] = "application/json"
        return request(f"{STORE}/v1.0/my{path}", method, json.dumps(data) if data is not None else None, headers)

    path = f"/applications/{product_id}"
    app = store_request(path)
    if app.get("packageIdentityName") != PACKAGE_NAME or app.get("publisherName") != PUBLISHER:
        raise StoreError("The configured Store ID does not match the Game Relay package identity.")
    if (app.get("pendingApplicationSubmission") or {}).get("id"):
        raise StoreError("An existing Partner Center submission is pending. Resolve it before starting another.")
    published = (app.get("lastPublishedApplicationSubmission") or {}).get("id")
    if not published or not published.isdecimal():
        raise StoreError("Game Relay must complete its first Store publication in Partner Center.")

    submissions = f"{path}/submissions"
    previous = store_request(f"{submissions}/{published}")
    previous_x64_package(previous, version)

    with tempfile.TemporaryDirectory(prefix="store-upload-") as directory:
        upload = Path(directory) / "packages.zip"
        with ZipFile(upload, "w") as archive:
            archive.write(package, package.name)

        draft = store_request(submissions, "POST")
        submission_id = draft["id"]
        if not submission_id.isdecimal():
            raise StoreError("Partner Center returned an invalid submission identifier.")
        print(f"Partner Center submission {submission_id} created.", flush=True)

        blob_url = draft["fileUploadUrl"]
        host = urlsplit(blob_url).hostname or ""
        if not host.endswith(".blob.core.windows.net"):
            raise StoreError("Partner Center returned an unexpected package upload host.")
        replacement = previous_x64_package(draft, version)
        package_options = {
            key: replacement.get(key) or "None"
            for key in ("minimumDirectXVersion", "minimumSystemRam")
        }
        draft["applicationPackages"] = [
            {
                "fileName": item["fileName"],
                "fileStatus": "PendingDelete" if item is replacement else item["fileStatus"],
                "minimumDirectXVersion": item.get("minimumDirectXVersion") or "None",
                "minimumSystemRam": item.get("minimumSystemRam") or "None",
            }
            for item in draft["applicationPackages"]
        ] + [{"fileName": package.name, "fileStatus": "PendingUpload", **package_options}]
        draft["targetPublishMode"] = "Immediate"
        for field in ("id", "status", "statusDetails", "fileUploadUrl", "friendlyName"):
            draft.pop(field, None)
        submission = f"{submissions}/{submission_id}"
        store_request(submission, "PUT", draft)

        with upload.open("rb") as data:
            request(blob_url, "PUT", data, {
                "Content-Length": str(upload.stat().st_size),
                "Content-Type": "application/zip",
                "x-ms-blob-type": "BlockBlob",
                "x-ms-version": "2023-11-03",
            }, timeout=180)

    status = store_request(f"{submission}/commit", "POST")["status"]
    for _ in range(36):
        if status not in ("CommitStarted", "PendingCommit"):
            break
        time.sleep(10)
        status = store_request(f"{submission}/status")["status"]
    if status not in ("PreProcessing", "Certification", "PendingPublication", "Publishing", "Release", "Published"):
        raise StoreError(f"Partner Center submission {submission_id} has status {status!r}. Check Partner Center.")
    return submission_id, status


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("version")
    parser.add_argument("--verify-only", action="store_true")
    args = parser.parse_args()
    try:
        package = verify_package(args.directory, args.version)
        print(f"Verified {package.name}.", flush=True)
        if not args.verify_only:
            submission_id, status = publish_update(package, args.version, os.environ)
            print(f"Microsoft Store submission {submission_id} accepted with status {status}.")
    except StoreError as error:
        parser.exit(1, f"{error}\n")
    except (OSError, ValueError, KeyError, TypeError, AttributeError, http.client.HTTPException, ET.ParseError) as error:
        parser.exit(1, f"Store update failed ({type(error).__name__}). If a submission was created, check Partner Center.\n")


if __name__ == "__main__":
    main()
