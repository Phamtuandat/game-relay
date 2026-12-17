import { spawnSync } from 'node:child_process';
import { copyFileSync, mkdirSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import path from 'node:path';

const root = fileURLToPath(new URL('../', import.meta.url));
const target = process.argv[2] || process.env.TAURI_ENV_TARGET_TRIPLE || '';
const hostOs = { win32: 'win', darwin: 'osx', linux: 'linux' }[process.platform];
const os = target.includes('windows') ? 'win' : target.includes('apple-darwin') ? 'osx'
  : target.includes('linux') ? (target.includes('musl') ? 'linux-musl' : 'linux') : hostOs;
const arch = target.startsWith('aarch64') ? 'arm64' : target.startsWith('x86_64') ? 'x64' : process.arch;
const architectures = os === 'osx' && !target.startsWith('aarch64') && !target.startsWith('x86_64')
  ? ['arm64', 'x64']
  : [arch];
if (!os || architectures.some(arch => !['x64', 'arm64'].includes(arch))) {
  throw new Error('Steam authentication packages are available for Windows, macOS and Linux on x64 and ARM64.');
}

for (const arch of architectures) {
  const rid = `${os}-${arch}`;
  // Tauri resolves this folder from the platform's packaged resource directory.
  const platformFolder = { win: 'windows', osx: 'macos', linux: 'linux', 'linux-musl': 'linux' }[os];
  const output = path.join(root, 'src-tauri', 'auth-bin', platformFolder, rid.replace('linux-musl-', 'linux-'));
  mkdirSync(output, { recursive: true });
  const result = spawnSync('dotnet', [
    'publish', 'steam-auth/GameRelay.SteamAuth.csproj', '--configuration', 'Release',
    '--runtime', rid, '--self-contained', 'true', '--nologo',
    '-p:RestoreLockedMode=true', '--output', output,
  ], { cwd: root, stdio: 'inherit' });
  if (result.status !== 0) process.exit(result.status ?? 1);
  for (const notice of ['THIRD-PARTY-NOTICES.md', 'SteamKit-LICENSE.txt', 'packages.lock.json']) {
    copyFileSync(path.join(root, 'steam-auth', notice), path.join(output, notice));
  }
}
