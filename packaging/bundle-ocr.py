"""Keep OCR out of Velopack's per-file extraction and cleanup on every restart."""
import hashlib
import sys
import zipfile
from pathlib import Path

source = Path(sys.argv[1])
with zipfile.ZipFile(sys.argv[2], "w") as archive:
    # Stable paths, ordering and timestamps keep an unchanged OCR out of the delta.
    for path in sorted(source.rglob("*")):
        if path.is_file():
            entry = zipfile.ZipInfo(path.relative_to(source).as_posix())
            data = path.read_bytes()
            entry.comment = hashlib.sha256(data).hexdigest().encode("ascii")
            archive.writestr(entry, data, zipfile.ZIP_DEFLATED, compresslevel=6)
