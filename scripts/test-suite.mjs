import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { createServer } from 'vite';

const root = fileURLToPath(new URL('..', import.meta.url));
const uimori = resolve(root, '../uimori');
const beni = resolve(root, process.argv[2] ?? 'target/debug/uibeni.exe');
const fixture = mkdtempSync(join(tmpdir(), 'uibeni-roundtrip-'));
const atelier = join(fixture, 'atelier');
const bot = join(fixture, 'bot');
const packed = join(fixture, 'test.charx');
const unpacked = join(fixture, 'unpacked');
const invoke = (exe, ...args) => execFileSync(exe, args, { encoding: 'utf8', windowsHide: true });
const fumi = (...args) => invoke('uifumi', ...args);
const run = (...args) => invoke(beni, ...args);

let server;
try {
  fumi('init', bot, '--name', 'Atelier');
  run('init', atelier, '--name', 'Atelier', '--target', '../bot');
  run('ingest', atelier, 'Char_Home_Default', join(root, 'src-tauri/icons/128x128.png'), '--stage');
  const report = JSON.parse(run('export', atelier, '--include-staged'));
  assert.equal(report.exported_count, 1);
  assert.equal(JSON.parse(run('doctor', atelier, '--json')).verified_outputs, 1);
  fumi('pack', bot, packed);
  assert.equal(JSON.parse(fumi('doctor', packed, '--json'))[0].ok, true);
  fumi('unpack', packed, unpacked, '--verify');

  const rel = report.items[0].output_rel_path;
  assert.deepEqual(readFileSync(join(unpacked, rel)), readFileSync(join(bot, rel)));
  const profiles = JSON.parse(readFileSync(join(unpacked, 'illustration-profiles.json'), 'utf8'));
  assert.deepEqual(profiles, report.catalog.illustration_profiles);
  assert.equal(profiles[0].referenceImageId, report.items[0].asset_stem);
  server = await createServer({
    root: uimori,
    configFile: false,
    envFile: false,
    cacheDir: join(fixture, 'vite'),
    server: { middlewareMode: true, watch: null, hmr: false },
    optimizeDeps: { noDiscovery: true },
    resolve: { alias: { '#contracts': join(uimori, 'packages/contracts/src/index.ts') } },
  });
  const { validateIllustrationAppearanceProfiles } = await server.ssrLoadModule('/core/illustration-profiles.ts');
  assert.deepEqual(validateIllustrationAppearanceProfiles(profiles), profiles);
  console.log('Uibeni → Uifumi CHARX → Uimori · 이미지와 외형 프로필 검증 통과');
} finally {
  await server?.close();
  rmSync(fixture, { recursive: true, force: true });
}
