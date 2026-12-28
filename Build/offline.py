"""Prepare an isolated Cargo source directory from the included archives."""
import hashlib, json, os, sys, tarfile, tomllib
from pathlib import Path

root = Path(__file__).resolve().parents[1]
packages = root / 'third-party'
out = root / 'target'
out.mkdir(exist_ok=True)
vendor = out / 'vendor'
vendor.mkdir(exist_ok=True)
for line in (packages/'SHA256SUMS').read_text().splitlines():
    digest, name = line.split('  ',1)
    if hashlib.sha256((packages/name).read_bytes()).hexdigest() != digest:
        sys.exit('Archive failed checksum: '+name)
for lock in [root/'Cargo.lock', root/'player/Cargo.lock']:
    for p in tomllib.loads(lock.read_text(encoding='utf-8-sig'))['package']:
        if 'checksum' not in p:
            continue
        name = p['name'] + '-' + p['version']
        archive = packages / (name+'.crate')
        if hashlib.sha256(archive.read_bytes()).hexdigest() != p['checksum']:
            sys.exit('Cargo checksum mismatch: '+name)
        with tarfile.open(archive) as tar:
            tar.extractall(vendor,filter='data')
        (vendor/name/'.cargo-checksum.json').write_text(json.dumps(dict(package=p['checksum'],files={})))
home = out/'cargo-home'
home.mkdir(exist_ok=True)
(home/'config.toml').write_text('[source.crates-io]\nreplace-with = "local"\n[source.local]\ndirectory = '+json.dumps(str(vendor))+'\n')
with tarfile.open(packages/'SDL2-devel-2.32.10-mingw.tar.gz') as tar:
    tar.extract('SDL2-2.32.10/x86_64-w64-mingw32/lib/libSDL2.dll.a',out,filter='data')
print('Cargo sources and SDL2 import library ready.')
