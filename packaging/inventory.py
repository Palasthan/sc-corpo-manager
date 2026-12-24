"""Hash uncompressed files so reconstructed delta archives can be verified."""
import hashlib
import json
import sys
import zipfile

files = {}
with zipfile.ZipFile(sys.argv[1]) as archive:
    for entry in archive.infolist():
        if entry.is_dir():
            continue
        if entry.filename in files:
            raise ValueError("Duplicate archive entry")
        with archive.open(entry) as stream:
            files[entry.filename] = hashlib.file_digest(stream, "sha256").hexdigest()
print(json.dumps(files, sort_keys=True))
