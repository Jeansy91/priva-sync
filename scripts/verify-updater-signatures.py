#!/usr/bin/env python3
"""Verify Tauri updater signatures against the pubkey the client ships with.

Usage: python3 scripts/verify-updater-signatures.py <tauri.conf.json> <assets-dir>

For every <assets-dir>/*.sig the matching asset (file name minus ".sig") must
carry a valid minisign signature made by the key in plugins.updater.pubkey.
A signing key that does not match makes every installed client reject the
update, so this runs in CI before a release is published. The signed (trusted)
comment must also carry version:<version from tauri.conf.json>, which clients
with requireSignedVersion insist on.

Requires: pip install cryptography==50.0.1
"""
import base64
import hashlib
import json
import sys
from pathlib import Path

from cryptography.exceptions import InvalidSignature
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PublicKey


def key_id_hex(raw: bytes) -> str:
    # minisign prints the 8 key-id bytes reversed (little-endian u64).
    return raw[::-1].hex().upper()


def error(msg: str) -> None:
    print(f"::error::{msg}")


def parse_pubkey(b64: str):
    text = base64.b64decode(b64).decode("utf-8")
    lines = text.strip().splitlines()
    blob = base64.b64decode(lines[1])
    if len(blob) != 42 or blob[:2] != b"Ed":
        raise ValueError("not a minisign public key")
    return blob[2:10], blob[10:42]


def parse_sig(path: Path):
    lines = base64.b64decode(path.read_bytes()).decode("utf-8").strip().splitlines()
    if len(lines) < 4:
        raise ValueError("signature file has fewer than 4 lines")
    blob = base64.b64decode(lines[1])
    if len(blob) != 74:
        raise ValueError("signature blob has wrong length")
    prefix = "trusted comment: "
    if not lines[2].startswith(prefix):
        raise ValueError("missing trusted comment")
    return blob[:2], blob[2:10], blob[10:74], lines[2][len(prefix):].encode(), base64.b64decode(lines[3])


def main() -> int:
    if len(sys.argv) != 3:
        print(__doc__, file=sys.stderr)
        return 2
    conf = json.loads(Path(sys.argv[1]).read_text(encoding="utf-8"))
    pub_id, pub_key = parse_pubkey(conf["plugins"]["updater"]["pubkey"])
    pub = Ed25519PublicKey.from_public_bytes(pub_key)
    version = conf["version"]
    sigs = sorted(Path(sys.argv[2]).glob("*.sig"))
    if not sigs:
        error(f"no .sig files found in {sys.argv[2]}")
        return 1

    failed = False
    for sig_path in sigs:
        asset = sig_path.with_name(sig_path.name[:-4])
        try:
            alg, sig_id, sig, trusted, global_sig = parse_sig(sig_path)
        except Exception as exc:  # malformed input
            error(f"{sig_path.name}: cannot parse signature ({exc})")
            failed = True
            continue
        if sig_id != pub_id:
            error(
                f"{sig_path.name}: signed with key {key_id_hex(sig_id)} but the client "
                f"pubkey in tauri.conf.json is {key_id_hex(pub_id)}"
            )
            failed = True
            continue
        if not asset.is_file():
            error(f"{sig_path.name}: matching asset {asset.name} is missing")
            failed = True
            continue
        data = asset.read_bytes()
        if alg == b"ED":
            data = hashlib.blake2b(data, digest_size=64).digest()
        elif alg != b"Ed":
            error(f"{sig_path.name}: unknown signature algorithm {alg!r}")
            failed = True
            continue
        try:
            pub.verify(sig, data)
            pub.verify(global_sig, sig + trusted)
        except InvalidSignature:
            error(
                f"{sig_path.name}: signature does not verify for {asset.name} "
                f"(key {key_id_hex(sig_id)}, client pubkey {key_id_hex(pub_id)})"
            )
            failed = True
            continue
        # Fields are tab-separated; checked after the signature so it is authentic.
        if f"version:{version}".encode() not in trusted.split(b"\t"):
            error(f"{sig_path.name}: trusted comment does not name version:{version}")
            failed = True
            continue
        print(f"ok: {asset.name} (key {key_id_hex(pub_id)}, version {version})")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
