#!/usr/bin/env python3
"""Install an exact DSH runtime in a new host-selected directory, leaving existing installs alone."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

MODERN = ('0.3.0-rc.4', '0.3.0-rc.5', '0.4.0-alpha.1')
parser = argparse.ArgumentParser()
parser.add_argument('--version', default='0.3.0-rc.4',
                    choices=['0.2.1-rc.2', '0.2.2-rc.1', *MODERN])
parser.add_argument('--node-root', type=Path, required=True)
parser.add_argument('--destination', type=Path, required=True)
args = parser.parse_args()
node_root = args.node_root.resolve(strict=True)
node = node_root / 'bin/node'
npm = (node_root / 'bin/npm').resolve(strict=True)
node_version = subprocess.check_output([str(node), '--version'], text=True).strip()
if args.version in MODERN:
    # Match the exact release's engines.node before creating any installation.
    parts = node_version.removeprefix('v').split('.')
    if len(parts) != 3 or not all(part.isdecimal() for part in parts):
        parser.error(f'expected a stable Node release, got {node_version}')
    version = tuple(map(int, parts))
    if not ((24, 22, 3) <= version < (25, 0, 0) or version >= (26, 13, 1)):
        parser.error(f'DSH {args.version} requires Node ^24.22.3 or >=26.13.1, got {node_version}')
env = dict(os.environ, PATH=str(node_root / 'bin') + os.pathsep + os.environ.get('PATH', ''))
registry = '--registry=https://registry.npmjs.org'
metadata = json.loads(subprocess.check_output(
    [str(node), str(npm), 'view', f'@deepseek-ai/dsh@{args.version}', 'dist', '--json', registry],
    env=env, timeout=60))
root = args.destination.absolute()
root.mkdir(parents=True, exist_ok=False)
(root / 'node').symlink_to(node_root, target_is_directory=True)
(root / 'package.json').write_text(json.dumps({
    'name': 'agentkit-dsh-runtime', 'private': True,
    'dependencies': {'@deepseek-ai/dsh': args.version},
}, indent=2) + '\n')
subprocess.run([str(node), str(npm), 'install', registry, '--ignore-scripts', '--no-audit', '--no-fund', '--save-exact'], cwd=root, env=env, check=True)
installed = json.loads((root / 'node_modules/@deepseek-ai/dsh/package.json').read_text())
if installed['version'] != args.version:
    raise RuntimeError('installed DSH version differs from the requested version')
lock = (root / 'package-lock.json').read_bytes()
if json.loads(lock)['packages']['node_modules/@deepseek-ai/dsh']['integrity'] != metadata['integrity']:
    raise RuntimeError('installed DSH integrity differs from the registry')
if sys.platform == 'darwin' and args.version in MODERN:
    # Both addons are lazy. Check the installation before the first user
    # mutation can stall in dyld while acquiring a session lock or decoding an image.
    with tempfile.TemporaryDirectory() as tmp:
        subprocess.run([str(node), '--input-type=module', '-e', """
            import { open } from 'node:fs/promises';
            import { tryLockExclusive } from '@deepseek-ai/node-addon-system/flock';
            import sharp from 'sharp';
            const file = await open(process.argv[1], 'wx', 0o600);
            try { await tryLockExclusive(file.fd); } finally { await file.close(); }
            await sharp({create:{width:1,height:1,channels:3,background:'white'}}).png().toBuffer();
        """, str(Path(tmp) / 'session.lock')], cwd=root, env=env, check=True, timeout=300)
evidence = {
    'package': '@deepseek-ai/dsh', 'version': args.version,
    'dist': metadata,
    'node': node_version,
    'nodeRoot': str(node_root),
    'packageLockSha256': hashlib.sha256(lock).hexdigest(),
}
(root / 'agentkit-runtime.json').write_text(json.dumps(evidence, indent=2) + '\n')
print('DSH_RUNTIME_INSTALLED ' + str(root))
