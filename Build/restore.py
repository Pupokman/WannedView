"""Restore only pinned build inputs from the 8.0.0 offline source archive."""
import hashlib
import shutil
import sys
import tempfile
import urllib.request
import zipfile
from pathlib import Path

root = Path(__file__).resolve().parents[1]
url = "https://github.com/Pupokman/WannedView/releases/download/v8.0.0/WannedView-8.0.0-Source.zip"


def restore(archive):
    with zipfile.ZipFile(archive) as z:
        for manifest, prefix in [('third-party/SHA256SUMS', 'third-party/'),
                                 ('Build/runtime.sha256', '')]:
            for line in (root / manifest).read_text().splitlines():
                digest, relative = line.split('  ', 1)
                name = prefix + relative
                path = (root / name).resolve()
                if not path.is_relative_to(root) or not name.startswith(('third-party/', 'bundle/')):
                    sys.exit('Invalid path: ' + name)
                if path.is_file():
                    if hashlib.sha256(path.read_bytes()).hexdigest() != digest:
                        sys.exit('Refusing to overwrite modified file: ' + name)
                    continue
                data = z.read(name)
                if hashlib.sha256(data).hexdigest() != digest:
                    sys.exit('Invalid checksum: ' + name)
                path.parent.mkdir(parents=True, exist_ok=True)
                with path.open('xb') as f:
                    f.write(data)
    print("Verified build inputs for Wanned View 8.0.0")


if __name__ == '__main__':
    if len(sys.argv) == 2:
        restore(sys.argv[1])
    elif len(sys.argv) == 1:
        print('Downloading', url)
        with tempfile.TemporaryFile() as archive:
            with urllib.request.urlopen(url, timeout=90) as response:
                shutil.copyfileobj(response, archive)
            restore(archive)
    else:
        sys.exit("Usage: python Build/restore.py [WannedView-8.0.0-Source.zip]")
