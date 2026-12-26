"""Tests for verify-updater-signatures.py, with a throwaway key.

Run: python3 -m unittest discover -s scripts   (needs cryptography)
"""
import base64
import hashlib
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

from cryptography.hazmat.primitives import serialization
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey

SCRIPT = Path(__file__).with_name("verify-updater-signatures.py")
KEY_ID = b"testkeyi"


def b64(data: bytes) -> str:
    return base64.b64encode(data).decode()


class VerifyUpdaterSignatures(unittest.TestCase):
    def run_script(self, comment: str, *, tamper: str = ""):
        key = Ed25519PrivateKey.generate()
        public = key.public_key().public_bytes(
            serialization.Encoding.Raw, serialization.PublicFormat.Raw
        )
        data = b"installer bytes"
        sig = key.sign(hashlib.blake2b(data, digest_size=64).digest())
        global_sig = key.sign(sig + comment.encode())
        sig_file = "\n".join(
            [
                "untrusted comment: test",
                b64(b"ED" + KEY_ID + sig),
                "trusted comment: " + (tamper or comment),
                b64(global_sig),
            ]
        )
        pubkey = "untrusted comment: test\n" + b64(b"Ed" + KEY_ID + public) + "\n"
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            conf = root / "tauri.conf.json"
            conf.write_text(
                json.dumps(
                    {"version": "1.2.3", "plugins": {"updater": {"pubkey": b64(pubkey.encode())}}}
                )
            )
            assets = root / "assets"
            assets.mkdir()
            (assets / "app.AppImage").write_bytes(data)
            (assets / "app.AppImage.sig").write_text(b64(sig_file.encode()))
            return subprocess.run(
                [sys.executable, str(SCRIPT), str(conf), str(assets)],
                capture_output=True,
                text=True,
            )

    def test_accepts_the_signed_version(self):
        result = self.run_script("timestamp:1\tfile:app\tversion:1.2.3")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_rejects_a_missing_or_different_version(self):
        for comment in (
            "timestamp:1\tfile:app",
            "timestamp:1\tfile:app\tversion:1.2.2",
            "timestamp:1\tfile:app\tversion:1.2.30",
            "timestamp:1\tfile:version:1.2.3",
        ):
            with self.subTest(comment=comment):
                result = self.run_script(comment)
                self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
                self.assertIn("does not name version:1.2.3", result.stdout)

    def test_rejects_a_comment_changed_after_signing(self):
        result = self.run_script("version:1.2.2", tamper="version:1.2.3")
        self.assertEqual(result.returncode, 1)
        self.assertIn("does not verify", result.stdout)


if __name__ == "__main__":
    unittest.main()
