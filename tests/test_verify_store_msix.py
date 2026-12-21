import hashlib
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from zipfile import ZipFile

from scripts import verify_store_msix as store


class StoreMsixTests(unittest.TestCase):
    version = "1.0.2.0"

    def setUp(self):
        self.directory = TemporaryDirectory()
        self.addCleanup(self.directory.cleanup)
        self.package = Path(self.directory.name) / f"{store.PACKAGE_NAME}_{self.version}_x64_store.msix"

    def write_package(self, *, architecture="x64"):
        manifest = (
            '<Package xmlns="http://schemas.microsoft.com/appx/manifest/foundation/windows10">'
            f'<Identity Name="{store.PACKAGE_NAME}" Publisher="{store.PUBLISHER}"'
            f' Version="{self.version}" ProcessorArchitecture="{architecture}"/></Package>'
        )
        with ZipFile(self.package, "w") as archive:
            archive.writestr("AppxManifest.xml", manifest)
        digest = hashlib.sha256(self.package.read_bytes()).hexdigest()
        (self.package.parent / "SHA256SUMS.txt").write_text(f"{digest}  {self.package.name}\n")

    def test_validated_package_matches_the_checksum_and_identity(self):
        self.write_package()
        self.assertEqual(store.verify_package(self.package.parent, self.version), self.package)

    def test_corrupt_package_is_rejected(self):
        self.write_package()
        self.package.write_bytes(b"corrupt package")
        with self.assertRaisesRegex(store.StoreError, "SHA256SUMS"):
            store.verify_package(self.package.parent, self.version)

    def test_wrong_architecture_is_rejected_even_with_a_matching_checksum(self):
        self.write_package(architecture="arm64")
        with self.assertRaisesRegex(store.StoreError, "MSIX manifest"):
            store.verify_package(self.package.parent, self.version)
