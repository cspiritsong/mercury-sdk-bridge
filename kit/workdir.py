"""The kit's work folders: emptied for a new run only when the kit made them.

A folder that the caller names (run-kit.py --work, the chat proof's --out) is emptied at the start
of a run. To keep a mistake such as `--work .` or `--work ~` from deleting files, the kit empties
a folder only when it is new, empty, or holds the marker file that the kit wrote in an earlier
run. Anything else is refused, and the folder is left as it is.
"""
import shutil
import sys
from pathlib import Path

MARKER = ".sdk-bridge-kit-work"


def fresh(path, flag):
    """Make `path` an empty kit work folder (with the marker), or stop with a plain message."""
    path = Path(path)
    if path.is_symlink():
        sys.exit(f"{flag} {path} is a symbolic link. Name a real folder.")
    if path.exists():
        if not path.is_dir():
            sys.exit(f"{flag} {path} is not a folder.")
        if any(path.iterdir()) and not (path / MARKER).is_file():
            sys.exit(f"{flag} {path} is not empty and was not made by the kit (it has no {MARKER} file).\n"
                     "The kit empties its work folder at each run. Name a new or empty folder.")
        shutil.rmtree(path)
    path.mkdir(parents=True)
    (path / MARKER).write_text("Made by the sdk-bridge test kit. The kit empties this folder at its next run.\n")
    return path
