import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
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
const nativeAtelier = join(fixture, 'native-atelier');
const nativeWork = join(fixture, 'native-work');
const sampleImg = join(root, 'src-tauri/icons/128x128.png');
const invoke = (exe, ...args) => execFileSync(exe, args, { encoding: 'utf8', windowsHide: true });
const fumi = (...args) => invoke('uifumi', ...args);
const run = (...args) => invoke(beni, ...args);

let server;
try {
  fumi('init', bot, '--name', 'Atelier');
  run('init', atelier, '--name', 'Atelier', '--target', '../bot');
  run('ingest', atelier, 'Char_Home_Default', sampleImg, '--stage');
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
  const { validateEntityProjectionConfig } = await server.ssrLoadModule('/core/narrative-entities.ts');
  const { validateNativeVisualDefinition, WORK_LOOK_NAME_PATTERN } = await server.ssrLoadModule('/core/native-work.ts');
  assert.deepEqual(validateIllustrationAppearanceProfiles(profiles), profiles);

  assert.equal(report.catalog.inline_assets[0].uimori_cue, `{{img::${report.items[0].asset_stem}}}`);
  assert.equal(typeof report.items[0].has_alpha, 'boolean');
  assert.equal(report.catalog.uimori_entity_projections.length, 1);
  const validatedProj = validateEntityProjectionConfig({
    illustration: report.catalog.uimori_entity_projections[0].illustration,
  });
  assert.deepEqual(validatedProj.illustration, report.catalog.uimori_entity_projections[0].illustration);

  mkdirSync(nativeWork, { recursive: true });
  writeFileSync(join(nativeWork, 'work.yaml'), 'version: 1\nslug: atelier-native\n', 'utf8');
  writeFileSync(join(nativeWork, 'assets.yaml'), 'images: []\n', 'utf8');
  run('init', nativeAtelier, '--name', 'AtelierNative', '--target', '../native-work');
  const outfits20 = Array.from({ length: 20 }, (_, i) => {
    const num = String(i + 1).padStart(2, '0');
    return `      - id: outfit_${num}\n        label: Outfit ${num}\n        prompt: "outfit ${num} prompt"\n        reference_image_id: Char_Home_Default\n        reference_crop: [0.1, 0.05, 0.8, 0.75]`;
  }).join('\n');
  writeFileSync(
    join(nativeAtelier, 'uibeni.yaml'),
    `version: 1\nname: AtelierNative\ntarget:\n  work_dir: "../native-work"\ncharacters:\n  - id: char\n    name: Char\n    gender: "automaton girl"\n    appearance: "silver hair, amber eyes"\n    reference_image_id: Char_Home_Default\n    reference_crop: [0.05, 0.02, 0.9, 0.7]\n    active_outfit: outfit_18\n    asset_aliases:\n      home_default: Char_Home_Default\n    outfits:\n${outfits20}\nslots:\n  - id: Char_Home_Default\n    role: inline\n    output_path: images/Char_Home_Default.webp\n    visual:\n      role: portrait\n      entity_id: char\n      outfit_id: outfit_18\n      expression: calm\n      aliases: ["char default"]\n      tags: ["portrait", "main"]\n      use: explicit\n      theme_asset_name: "Char Home Default"\n      allowed_use: both\n      set_as_portrait: true\n      framing:\n        focalX: 0.5\n        focalY: 0.25\n        scale: 1.15\n      alt: "Char default portrait"\n`,
    'utf8',
  );
  run('ingest', nativeAtelier, 'Char_Home_Default', sampleImg, '--stage');
  const nativeDry = JSON.parse(run('export', nativeAtelier, '--include-staged', '--dry-run'));
  assert.equal(nativeDry.dry_run, true);
  assert.equal(nativeDry.exported_count, 1);
  assert.equal(nativeDry.illustration_profiles_path ?? null, null);
  assert.ok(nativeDry.warnings?.some((w) => w.includes('work.yaml') && w.includes('illustration-profiles.json')));
  assert.equal(existsSync(join(nativeWork, 'illustration-profiles.json')), false);
  assert.equal(existsSync(join(nativeWork, nativeDry.items[0].output_rel_path)), false);

  const nativeReport = JSON.parse(run('export', nativeAtelier, '--include-staged', '--include-base64'));
  assert.equal(nativeReport.exported_count, 1);
  assert.equal(nativeReport.illustration_profiles_path ?? null, null);
  assert.ok(nativeReport.warnings?.some((w) => w.includes('work.yaml') && w.includes('illustration-profiles.json')));
  assert.equal(existsSync(join(nativeWork, 'illustration-profiles.json')), false);
  assert.equal(existsSync(join(nativeWork, nativeReport.items[0].output_rel_path)), true);
  assert.equal(nativeReport.items[0].mime, 'image/webp');
  assert.equal(nativeReport.items[0].allowed_use, 'both');
  assert.equal(nativeReport.items[0].set_as_portrait, true);
  assert.match(nativeReport.items[0].theme_asset_name, WORK_LOOK_NAME_PATTERN);
  assert.equal(nativeReport.items[0].theme_css_var, `var(--theme-image-${nativeReport.items[0].theme_asset_name})`);
  assert.ok(nativeReport.items[0].base64_data_uri?.startsWith('data:image/webp;base64,'));
  assert.ok(nativeReport.items[0].abs_path);

  const nativeImageIds = new Set(nativeReport.items.map((item) => item.uimori_asset_id));
  const validatedVisuals = validateNativeVisualDefinition(
    { assets: nativeReport.catalog.uimori_visual_assets },
    nativeImageIds,
  );
  assert.deepEqual(validatedVisuals.assets, nativeReport.catalog.uimori_visual_assets);

  assert.equal(nativeReport.catalog.uimori_entity_projections[0].illustration.outfits.length, 20);
  const validatedNativeProj = validateEntityProjectionConfig({
    illustration: nativeReport.catalog.uimori_entity_projections[0].illustration,
    storyUi: nativeReport.catalog.uimori_entity_projections[0].storyUi,
  });
  assert.deepEqual(
    validatedNativeProj.illustration,
    nativeReport.catalog.uimori_entity_projections[0].illustration,
  );
  assert.deepEqual(
    validatedNativeProj.storyUi,
    nativeReport.catalog.uimori_entity_projections[0].storyUi,
  );
  assert.deepEqual(
    validateIllustrationAppearanceProfiles(nativeReport.catalog.illustration_profiles),
    nativeReport.catalog.illustration_profiles,
  );
  const nativeDoctor = JSON.parse(run('doctor', nativeAtelier, '--json'));
  assert.equal(nativeDoctor.verified_outputs, 1);
  assert.deepEqual(nativeDoctor.errors, []);
  console.log('Uibeni → Uifumi CHARX / Uimori v0.63 Native Work · visuals.assets, theme-asset, storyUi.assetAliases, 50복장 엔티티 프로젝션 검증 통과');
} finally {
  await server?.close();
  rmSync(fixture, { recursive: true, force: true });
}
