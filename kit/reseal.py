"""Re-seal a copied prepared folder after a deliberate change, the way only the key owner can.

The kit's mutation breaks change the bridge in a copy of a prepared folder, then call `reseal`, so
that `serve` starts and the comparison (not the seal) must catch the change. `forge` makes the
same kind of change WITHOUT the key: it edits the file list in sdk-bridge.json to match, and
`serve` must refuse it. The key is read from $SDK_BRIDGE_STATE/key.

The file record format matches src/fingerprint.rs: "<sha256 hex>:<mode in octal>".
"""
import hashlib
import hmac
import json
import os
import socket
from pathlib import Path

MANIFEST = "sdk-bridge.json"
SEAL = "sdk-bridge.seal"


def file_print(path):
    return hashlib.sha256(path.read_bytes()).hexdigest() + ":" + format(path.stat().st_mode & 0o7777, "o")


def tree(root, label):
    prints = {}
    for path in sorted(root.rglob("*")):
        if path.is_file():
            prints[label + "/" + path.relative_to(root).as_posix()] = file_print(path)
    return prints


def free_port():
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        return probe.getsockname()[1]


def reseal(folder):
    """Record every file again, take a new port, and seal with the key. Returns the port."""
    folder = Path(folder)
    manifest = json.loads((folder / MANIFEST).read_text(encoding="utf-8"))
    files = tree(folder / "plugin", "plugin")
    files.update(tree(folder / "packages", "packages"))
    manifest["files"] = files
    manifest["port"] = free_port()
    data = json.dumps(manifest, indent=2).encode("utf-8")
    key = (Path(os.environ["SDK_BRIDGE_STATE"]) / "key").read_text(encoding="utf-8").strip().encode("utf-8")
    (folder / MANIFEST).write_bytes(data)
    (folder / SEAL).write_text(hmac.new(key, data, hashlib.sha256).hexdigest(), encoding="utf-8")
    return manifest["port"]


def forge(folder, relative):
    """Change one file and edit its record in sdk-bridge.json to match, without the key."""
    folder = Path(folder)
    target = folder / relative
    with open(target, "a", encoding="utf-8") as handle:
        handle.write("# changed after prepare\n")
    manifest = json.loads((folder / MANIFEST).read_text(encoding="utf-8"))
    old = manifest["files"][relative]
    digest = hashlib.sha256(target.read_bytes()).hexdigest()
    # Keep the record's own format, so the forgery also fits an older manifest without modes.
    manifest["files"][relative] = digest + old[64:]
    manifest["port"] = free_port()
    (folder / MANIFEST).write_text(json.dumps(manifest, indent=2), encoding="utf-8")
    return manifest["port"]
