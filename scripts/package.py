"""Bundle the tested Rust executable with its exact source, licenses and SHA-256."""
import hashlib
import json
from pathlib import Path
import subprocess
import sys
import zipfile

exe = Path(sys.argv[1])
root = Path(__file__).resolve().parents[1]
out = root / 'dist'
out.mkdir(exist_ok=True)
target = 'x86_64-pc-windows-gnu' if '--gnu' in sys.argv else 'x86_64-pc-windows-msvc'
cargo = json.loads(subprocess.check_output(['cargo', 'metadata', '--locked', '--format-version', '1',
                                           '--filter-platform', target], cwd=root))
lib = Path(subprocess.check_output(['rustc','--print','sysroot'], text=True).strip()) / 'share/doc/rust'
raw = exe.read_bytes()
header = int.from_bytes(raw[60:64], 'little')
assert raw[:2] == b'MZ' and raw[header:header+6] == b'PE\0\0\x64\x86'
assert raw[header+92:header+94] == b'\x02\x00', 'expected a native Windows GUI program'
if target.endswith('-msvc'):
    for vc in [b'vcruntime140.dll', b'vcruntime140_1.dll', b'msvcp140.dll']:
        assert vc not in raw.lower(), 'unexpected dynamic Visual C++ dependency'
digest = hashlib.sha256(raw).hexdigest()
dest = out / 'RuiLaunch-Win64.zip'
with zipfile.ZipFile(dest, 'w', compression=zipfile.ZIP_DEFLATED, compresslevel=9) as z:
    z.writestr('RuiLaunch.exe', raw)
    pm = root / 'target' / 'presentmon'
    if pm.exists():
        cli = (pm / 'PresentMon.exe').read_bytes()
        assert hashlib.sha256(cli).hexdigest() == '809c339627136cb618b1c702a330045614d90bed42a9a4c74f0d817d8142845a'
        z.writestr('tools/PresentMon.exe', cli)
        for notice in ['LICENSE.txt', 'THIRD_PARTY.txt']:
            assert (pm / notice).stat().st_size > 100
            z.write(pm / notice, 'licenses/PresentMon/' + notice)
    z.writestr('SHA256SUMS.txt', digest+'  RuiLaunch.exe\r\n')
    guide = (root / 'README.md').read_text(encoding='utf8')
    z.writestr('START-RU.txt', guide.replace('\n','\r\n').encode('utf-8-sig'))
    for src in ('src','assets','scripts','.github/workflows'):
        for f in sorted((root/src).rglob('*')):
            if f.is_file() and f.suffix in ('.rs','.svg','.ico','.rc','.ps1','.py','.yml'):
                z.write(f, 'source/'+f.relative_to(root).as_posix())
    for name in ['.cargo/config.toml','Cargo.toml','Cargo.lock','LICENSE','README.md','build.rs']:
        z.write(root/name,'source/'+name)
    for pkg in cargo['packages']:
        if not pkg['source']:
            continue
        for f in Path(pkg['manifest_path']).parent.iterdir():
            if f.name.lower().startswith(('license','copying')) and f.is_file():
                z.write(f, 'licenses/'+pkg['name']+'-'+pkg['version']+'/'+f.name)
    if (lib/'COPYRIGHT-library.html').exists():
        z.write(lib/'COPYRIGHT-library.html', 'licenses/Rust-stdlib.html')
    for f in (lib/'licenses').glob('*.txt'):
        z.write(f, 'licenses/Rust/'+f.name)
with zipfile.ZipFile(dest) as z:
    assert z.testzip() is None
    assert z.read('RuiLaunch.exe') == raw
    assert 'source/src/core/tests.rs' in z.namelist()
    assert any('serde_json' in name and 'mit' in name.lower() for name in z.namelist())
sums = hashlib.sha256(dest.read_bytes()).hexdigest()+'  '+dest.name+'\n'
(out/'SHA256SUMS.txt').write_text(sums,encoding='ascii')
print('RuiLaunch.exe', len(raw), digest)
print(sums)
