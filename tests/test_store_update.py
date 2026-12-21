import copy
import hashlib
import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch
from zipfile import ZipFile

from scripts import publish_store_update as store


class StoreUpdateTests(unittest.TestCase):
    version = "1.0.2.0"
    credentials = {
        "STORE_TENANT_ID": "11111111-1111-1111-1111-111111111111",
        "STORE_CLIENT_ID": "22222222-2222-2222-2222-222222222222",
        "STORE_CLIENT_SECRET": "test-secret",
        "STORE_PRODUCT_ID": "9TESTPRODUCT",
    }

    def setUp(self):
        self.directory = TemporaryDirectory()
        self.addCleanup(self.directory.cleanup)
        self.package = Path(self.directory.name) / f"{store.PACKAGE_NAME}_{self.version}_x64_store.msix"
        manifest = (
            '<Package xmlns="http://schemas.microsoft.com/appx/manifest/foundation/windows10">'
            f'<Identity Name="{store.PACKAGE_NAME}" Publisher="{store.PUBLISHER}"'
            f' Version="{self.version}" ProcessorArchitecture="x64"/></Package>'
        )
        with ZipFile(self.package, "w") as archive:
            archive.writestr("AppxManifest.xml", manifest)
        digest = hashlib.sha256(self.package.read_bytes()).hexdigest()
        (self.package.parent / "SHA256SUMS.txt").write_text(f"{digest}  {self.package.name}\n")
        self.app_url = f"{store.STORE}/v1.0/my/applications/{self.credentials['STORE_PRODUCT_ID']}"
        self.blob_url = "https://fixture.blob.core.windows.net/ingestion/package?sig=fixture"
        self.app = {
            "packageIdentityName": store.PACKAGE_NAME,
            "publisherName": store.PUBLISHER,
            "pendingApplicationSubmission": None,
            "lastPublishedApplicationSubmission": {"id": "100"},
        }
        self.submission = {
            "listings": {"en-us": {"baseListing": {"title": "Game Relay"}}},
            "pricing": {"priceId": "Free"},
            "targetPublishMode": "Manual",
            "applicationPackages": [
                {"fileName": "old-x64.msix", "fileStatus": "Uploaded", "architecture": "X64", "version": "1.0.1.0"},
                {"fileName": "old-arm64.msix", "fileStatus": "Uploaded", "architecture": "ARM64", "version": "1.0.1.0"},
            ],
        }
        self.calls = []
        self.fail_upload = False

    def request(self, url, method="GET", body=None, headers=None, timeout=30):
        self.calls.append((method, url))
        match method, url:
            case "POST", "https://login.microsoftonline.com/11111111-1111-1111-1111-111111111111/oauth2/token":
                return {"access_token": "test-token"}
            case "GET", url if url == self.app_url:
                return self.app
            case "GET", url if url == f"{self.app_url}/submissions/100":
                return self.submission
            case "POST", url if url == f"{self.app_url}/submissions":
                return {**copy.deepcopy(self.submission), "id": "101", "fileUploadUrl": self.blob_url}
            case "PUT", url if url == f"{self.app_url}/submissions/101":
                self.update = json.loads(body)
            case "PUT", url if url == self.blob_url:
                self.assertNotIn("Authorization", headers)
                with ZipFile(body) as archive:
                    self.assertEqual(archive.namelist(), [self.package.name])
                    self.assertEqual(archive.read(self.package.name), self.package.read_bytes())
                if self.fail_upload:
                    raise store.StoreError("Upload failed.")
            case "POST", url if url == f"{self.app_url}/submissions/101/commit":
                return {"status": "CommitStarted"}
            case "GET", url if url == f"{self.app_url}/submissions/101/status":
                return {"status": "PreProcessing"}
            case _:
                self.fail(f"Unexpected request {method} {url}")

    def publish(self):
        with patch.object(store, "request", side_effect=self.request), patch.object(store.time, "sleep"):
            return store.publish_update(self.package, self.version, self.credentials)

    def test_validated_package_matches_the_checksum_and_identity(self):
        self.assertEqual(store.verify_package(self.package.parent, self.version), self.package)
        self.package.write_bytes(b"corrupt package")
        with self.assertRaisesRegex(store.StoreError, "SHA256SUMS"):
            store.verify_package(self.package.parent, self.version)

    def test_update_replaces_only_x64_and_commits_after_upload(self):
        self.assertEqual(self.publish(), ("101", "PreProcessing"))
        self.assertEqual(self.update["listings"], self.submission["listings"])
        self.assertEqual(self.update["pricing"], self.submission["pricing"])
        self.assertEqual(self.update["targetPublishMode"], "Immediate")
        self.assertEqual(
            {item["fileName"]: item["fileStatus"] for item in self.update["applicationPackages"]},
            {"old-x64.msix": "PendingDelete", "old-arm64.msix": "Uploaded", self.package.name: "PendingUpload"},
        )
        self.assertLess(
            self.calls.index(("PUT", self.blob_url)),
            self.calls.index(("POST", f"{self.app_url}/submissions/101/commit")),
        )

    def test_pending_submission_is_left_untouched(self):
        self.app["pendingApplicationSubmission"] = {"id": "999"}
        with self.assertRaisesRegex(store.StoreError, "existing Partner Center submission"):
            self.publish()
        self.assertEqual(self.calls[-1], ("GET", self.app_url))

    def test_nonincreasing_version_leaves_partner_center_untouched(self):
        self.submission["applicationPackages"][0]["version"] = self.version
        with self.assertRaisesRegex(store.StoreError, "must be higher"):
            self.publish()
        self.assertEqual(self.calls[-1], ("GET", f"{self.app_url}/submissions/100"))

    def test_upload_failure_does_not_commit(self):
        self.fail_upload = True
        with self.assertRaisesRegex(store.StoreError, "Upload failed"):
            self.publish()
        self.assertEqual(self.calls[-1], ("PUT", self.blob_url))
