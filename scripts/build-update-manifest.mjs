import { readFile, stat, writeFile } from 'node:fs/promises';
import { basename } from 'node:path';

const [repository, tag, windows, macos] = process.argv.slice(2);
if (!/^[\w.-]+\/[\w.-]+$/.test(repository ?? '') || !/^v\d+\.\d+\.\d+$/.test(tag ?? '') || !windows || !macos) {
  throw new Error('Usage: node scripts/build-update-manifest.mjs owner/repo v1.2.3 windows.exe macos.app.tar.gz');
}

const version = tag.slice(1);
const base = `https://github.com/${repository}/releases/download/${tag}`;
async function artifact(path, expectedName) {
  if (basename(path) !== expectedName || !(await stat(path)).size) {
    throw new Error(`Expected a nonempty updater artifact named ${expectedName}.`);
  }
  const signature = (await readFile(`${path}.sig`, 'utf8')).trim();
  if (!signature) throw new Error(`Missing updater signature for ${expectedName}.`);
  return { url: `${base}/${encodeURIComponent(expectedName)}`, signature };
}

const [windowsUpdate, macosUpdate] = await Promise.all([
  artifact(windows, `GameRelay_${version}_Windows_x64-setup.exe`),
  artifact(macos, `GameRelay_${version}_macOS_Universal.app.tar.gz`),
]);
const platforms = {
  'windows-x86_64': windowsUpdate,
  'darwin-aarch64': macosUpdate,
  'darwin-x86_64': macosUpdate,
};
await writeFile('latest.json', `${JSON.stringify({ version, platforms }, null, 2)}\n`);
