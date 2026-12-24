import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { isAbsolute, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('..', import.meta.url));
const beni = resolve(root, process.argv[2] ?? 'target/debug/uibeni.exe');
const fixture = mkdtempSync(join(tmpdir(), 'uibeni-roundtrip-'));
const atelier = join(fixture, 'atelier');
const bot = join(fixture, 'bot');
const showcase = join(fixture, 'showcase');
const packed = join(fixture, 'test.charx');
const unpacked = join(fixture, 'unpacked');
const nativeAtelier = join(fixture, 'native-atelier');
const nativeWork = join(fixture, 'native-work');
const sampleImg = join(root, 'src-tauri/icons/128x128.png');
const invoke = (exe, ...args) => execFileSync(exe, args, { encoding: 'utf8', windowsHide: true });
const fumi = (...args) => invoke('uifumi', ...args);
const run = (...args) => invoke(beni, ...args);

try {
  // 1. Multi-target RisuAI (.charx via uifumi) + Showcase kit (PNG/JPEG/Korean filename) + non-exported role: reference
  fumi('init', bot, '--name', 'Atelier');
  mkdirSync(showcase, { recursive: true });
  run('init', atelier, '--name', 'Atelier', '--target', '../bot');
  writeFileSync(
    join(atelier, 'uibeni.yaml'),
    [
      'version: 1',
      'name: AtelierMultiTarget',
      'default_profile: profiles/nai_v5.yaml',
      'target:',
      '  dir: "../bot"',
      '  format:',
      '    kind: webp_lossy',
      '    quality: 88',
      'targets:',
      '  showcase:',
      '    dir: "../showcase"',
      '    format:',
      '      kind: jpeg',
      '      quality: 92',
      'slots:',
      '  - id: Ref_Char_Sheet',
      '    role: reference',
      '  - id: Char_Home_Smile',
      '    role: inline',
      '    vars:',
      '      ref_image: "@winner(Ref_Char_Sheet)"',
      '    output_path: "assets/other/image/샘플 미소.webp"',
      '  - id: Showcase_Poster',
      '    role: inline',
      '    target: showcase',
      '    output_path: "posters/샘플 메인 포스터.jpg"',
      '  - id: Showcase_Badge',
      '    role: icon',
      '    target: showcase',
      '    output_path: "badges/icon.png"',
      '    export_format:',
      '      kind: png',
      '',
    ].join('\n'),
    'utf8',
  );

  run('ingest', atelier, 'Ref_Char_Sheet', sampleImg, '--lock');
  run('ingest', atelier, 'Char_Home_Smile', sampleImg, '--stage');
  run('ingest', atelier, 'Showcase_Poster', sampleImg, '--stage');
  run('ingest', atelier, 'Showcase_Badge', sampleImg, '--stage');

  const showcaseOnly = JSON.parse(
    run('export', atelier, '--target-name', 'showcase', '--include-staged'),
  );
  assert.equal(showcaseOnly.exported_count, 2);
  assert.equal(existsSync(join(showcase, 'posters/샘플 메인 포스터.jpg')), true);
  assert.equal(existsSync(join(showcase, 'badges/icon.png')), true);
  const badgeBytes = readFileSync(join(showcase, 'badges/icon.png'));
  assert.deepEqual([...badgeBytes.subarray(0, 4)], [0x89, 0x50, 0x4e, 0x47]);

  const fullExport = JSON.parse(run('export', atelier, '--include-staged'));
  assert.equal(fullExport.exported_count, 3);
  assert.equal(fullExport.unchanged_count, 2);
  assert.equal(existsSync(join(bot, 'illustration-profiles.json')), false);
  assert.equal(existsSync(join(bot, 'assets/other/image/Ref_Char_Sheet.webp')), false);

  const botRel = 'assets/other/image/샘플 미소.webp';
  assert.equal(existsSync(join(bot, botRel)), true);
  assert.equal(JSON.parse(run('doctor', atelier, '--json')).verified_outputs, 3);

  fumi('pack', bot, packed);
  assert.equal(JSON.parse(fumi('doctor', packed, '--json'))[0].ok, true);
  fumi('unpack', packed, unpacked, '--verify');
  assert.deepEqual(readFileSync(join(unpacked, botRel)), readFileSync(join(bot, botRel)));

  // 2. Uimori 1.x native asset staging export (clean absolute filePath + WebP pass-through + doctor)
  mkdirSync(nativeWork, { recursive: true });
  run('init', nativeAtelier, '--name', 'AtelierNative', '--target', '../native-work');
  writeFileSync(
    join(nativeAtelier, 'uibeni.yaml'),
    [
      'version: 1',
      'name: AtelierNative',
      'default_profile: profiles/nai_v5.yaml',
      'target:',
      '  dir: "../native-work"',
      'slots:',
      '  - id: Char_Home_Default',
      '    role: inline',
      '    output_path: images/Char_Home_Default.webp',
      '',
    ].join('\n'),
    'utf8',
  );
  run('ingest', nativeAtelier, 'Char_Home_Default', sampleImg, '--stage');

  const nativeDry = JSON.parse(run('export', nativeAtelier, '--include-staged', '--dry-run'));
  assert.equal(nativeDry.dry_run, true);
  assert.equal(nativeDry.exported_count, 1);
  assert.equal(existsSync(join(nativeWork, 'images/Char_Home_Default.webp')), false);

  const nativeReport = JSON.parse(run('export', nativeAtelier, '--include-staged'));
  assert.equal(nativeReport.exported_count, 1);
  assert.equal(existsSync(join(nativeWork, 'illustration-profiles.json')), false);
  assert.equal(existsSync(join(nativeWork, 'images/Char_Home_Default.webp')), true);
  assert.equal(nativeReport.items[0].mime, 'image/webp');
  assert.equal(typeof nativeReport.items[0].has_alpha, 'boolean');
  assert.equal(isAbsolute(nativeReport.items[0].abs_path), true);
  assert.equal(nativeReport.items[0].abs_path.includes('..'), false);
  assert.equal(nativeReport.items[0].abs_path.startsWith('\\\\?\\'), false);
  assert.equal(existsSync(nativeReport.items[0].abs_path), true);

  const nativeDoctor = JSON.parse(run('doctor', nativeAtelier, '--json'));
  assert.equal(nativeDoctor.verified_outputs, 1);
  assert.deepEqual(nativeDoctor.errors, []);
  console.log(
    'Uibeni → RisuAI 멀티 타겟(.charx + 쇼케이스 PNG/JPEG/한국어 경로, 내부 role:reference) 및 Uimori 1.x 에셋 스테이징(abs_path/WebP)·doctor 검증 통과',
  );
} finally {
  rmSync(fixture, { recursive: true, force: true });
}
