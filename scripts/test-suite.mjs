import assert from 'node:assert/strict';
import { execFile, execFileSync } from 'node:child_process';
import { once } from 'node:events';
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  realpathSync,
  rmSync,
  writeFileSync,
} from 'node:fs';
import { createServer } from 'node:http';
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
const moduleDir = join(fixture, 'module');
const moduleFile = join(fixture, 'test.risum');
const unpackedModule = join(fixture, 'unpacked-module');
const nativeAtelier = join(fixture, 'native-atelier');
const nativeWork = join(fixture, 'native-work');
const sampleImg = join(root, 'src-tauri/icons/128x128.png');
const invoke = (exe, ...args) => execFileSync(exe, args, { encoding: 'utf8', windowsHide: true });
const fumi = (...args) => invoke('uifumi', ...args);
const run = (...args) => invoke(beni, ...args);

// Exercise the installed stdio server and its detached worker. Both backends
// point at the fixture and the child never reads the user's credentials.
async function generateAndReview(workspaceDir, slotId) {
  const samples = [sampleImg, join(root, 'src-tauri/icons/128x128@2x.png')].map((file) =>
    readFileSync(file),
  );
  const requests = [];
  const server = createServer((req, res) => {
    if (req.url !== '/ai/generate-image' || req.method !== 'POST' || !samples[requests.length]) {
      res.writeHead(400).end();
      return;
    }
    const chunks = [];
    req.on('data', (chunk) => chunks.push(chunk));
    req.on('end', () => {
      requests.push(Buffer.concat(chunks).toString('utf8'));
      res.writeHead(200, { 'Content-Type': 'image/png' }).end(samples[requests.length - 1]);
    });
  });
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  try {
    const url = `http://127.0.0.1:${server.address().port}`;
    const env = {
      ...process.env,
      UIBENI_CLI_BIN: beni,
      UIBENI_CONFIG_PATH: join(fixture, 'mock-config.yaml'),
      UIBENI_DISABLE_WINCRED: '1',
      NOVELAI_API_TOKEN: 'pst-local-fixture',
      UIBENI_NOVELAI_URL: url,
      UIBENI_COMFYUI_URL: url,
    };
    const enqueue = {
      action: 'enqueue',
      slot_id: slotId,
      samples_per_slot: 2,
      seed: 721,
      max_anlas: 0,
      max_images: 2,
      vars_override: { scene_prose: 'Garden fixture' },
    };
    const calls = [
      [
        'uibeni_plan',
        {
          action: 'init',
          name: 'AtelierNative',
          slot_ids: [slotId],
          target_dir: '../native-work',
          assets_subdir: 'images',
        },
      ],
      ['uibeni_plan', { action: 'plan' }],
      ['uibeni_batch', { ...enqueue, dry_run: true }],
      ['uibeni_batch', { ...enqueue, wait_ms: 20_000, compact: true }],
      ['uibeni_batch', { action: 'status', status: 'completed', limit: 1, compact: true }],
      ['uibeni_review', { action: 'contact_sheet', limit: 1 }],
      ['uibeni_review', { action: 'inspect', slot_id: slotId, candidate_id: '#2', compact: true }],
    ];
    const messages = [
      {
        id: 1,
        method: 'initialize',
        params: {
          protocolVersion: '2024-11-05',
          capabilities: {},
          clientInfo: { name: 'test-suite', version: '1' },
        },
      },
      { method: 'notifications/initialized', params: {} },
      ...calls.map(([name, args], i) => ({
        id: i + 2,
        method: 'tools/call',
        params: { name, arguments: { workspace_dir: workspaceDir, ...args } },
      })),
    ];
    const output = await new Promise((resolve, reject) => {
      const child = execFile(
        beni,
        ['mcp'],
        { env, timeout: 35_000, windowsHide: true },
        (err, stdout) => (err ? reject(err) : resolve(stdout)),
      );
      const lines = messages.map((m) => JSON.stringify({ jsonrpc: '2.0', ...m }));
      child.stdin.end(`${lines.join('\n')}\n`);
    });
    const replies = output
      .trim()
      .split(/\r?\n/u)
      .map((line) => JSON.parse(line).result);
    assert.equal(replies[0].serverInfo.name, 'uibeni');
    const [init, plan, preview, batch, latest, sheet, inspected] = replies.slice(1).map((reply) => {
      assert.equal(reply.isError, false, reply.content[0].text);
      return JSON.parse(reply.content[0].text);
    });
    assert.equal(isAbsolute(init.workspace_dir), true);
    assert.equal(realpathSync.native(init.workspace_dir), realpathSync.native(workspaceDir));
    assert.equal(plan.total_slots, 1);
    assert.equal(preview.planned_images, 2);
    assert.ok(preview.slots[0].compiled.base_caption.includes('Garden fixture'));
    assert.equal(preview.enqueued, 0);
    assert.equal(batch.counts.completed, 2, JSON.stringify(batch));
    assert.equal(requests.length, 2);
    assert.ok(requests.every((body) => body.includes('Garden fixture')));
    assert.equal(latest.total_jobs, 2);
    assert.equal(latest.jobs.length, 1);
    assert.equal(
      sheet.sheets[0].rows[0].candidates[1].candidate_id,
      inspected.items[0].candidate_id,
    );
    assert.equal(replies.at(-2).content[1].mimeType, 'image/webp');
    assert.deepEqual(Buffer.from(replies.at(-1).content[1].data, 'base64'), samples[1]);
    return inspected.items[0].candidate_id;
  } finally {
    server.close();
    server.closeAllConnections();
  }
}

try {
  // 1. Multi-target RisuAI (.charx via uifumi) + Showcase kit (PNG/JPEG/Korean filename) + non-exported role: reference
  fumi('init', bot, '--name', 'Atelier');
  fumi('init', moduleDir, '--kind', 'risum', '--name', 'Asset module');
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
      '  module:',
      '    dir: "../module"',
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
      '  - id: Module_Smile',
      '    target: module',
      '    output_path: assets/Module_Smile.webp',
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
  run('ingest', atelier, 'Module_Smile', sampleImg, '--stage');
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
  assert.equal(fullExport.exported_count, 4);
  assert.equal(fullExport.unchanged_count, 2);
  assert.equal(existsSync(join(bot, 'illustration-profiles.json')), false);
  assert.equal(existsSync(join(bot, 'assets/other/image/Ref_Char_Sheet.webp')), false);

  const botRel = 'assets/other/image/샘플 미소.webp';
  assert.equal(existsSync(join(bot, botRel)), true);
  assert.equal(JSON.parse(run('doctor', atelier, '--json')).verified_outputs, 4);
  const unchanged = JSON.parse(run('export', atelier, '--include-staged', '--changed-only'));
  assert.equal(unchanged.unchanged_count, 4);
  assert.deepEqual(unchanged.items, []);

  fumi('pack', bot, packed);
  assert.equal(JSON.parse(fumi('doctor', packed, '--json'))[0].ok, true);
  fumi('unpack', packed, unpacked, '--verify');
  assert.deepEqual(readFileSync(join(unpacked, botRel)), readFileSync(join(bot, botRel)));
  fumi('pack', moduleDir, moduleFile);
  assert.equal(JSON.parse(fumi('doctor', moduleFile, '--json'))[0].ok, true);
  fumi('unpack', moduleFile, unpackedModule, '--verify');
  const moduleRel = 'assets/Module_Smile.webp';
  assert.deepEqual(
    readFileSync(join(unpackedModule, moduleRel)),
    readFileSync(join(moduleDir, moduleRel)),
  );

  // 2. Uimori 1.x native asset staging export (clean absolute filePath + WebP pass-through + doctor)
  mkdirSync(nativeWork, { recursive: true });
  const chosen = await generateAndReview(nativeAtelier, 'Char_Home_Default');
  const locked = JSON.parse(run('lock', nativeAtelier, 'Char_Home_Default', chosen));
  assert.equal(locked.selection.state.candidate_id, chosen);

  const nativeDry = JSON.parse(run('export', nativeAtelier, '--include-staged', '--dry-run'));
  assert.equal(nativeDry.dry_run, true);
  assert.equal(nativeDry.exported_count, 1);
  assert.equal(existsSync(join(nativeWork, 'images/Char_Home_Default.webp')), false);

  const nativeReport = JSON.parse(run('export', nativeAtelier, '--include-staged'));
  assert.equal(nativeReport.exported_count, 1);
  assert.equal(nativeReport.items[0].candidate_id, chosen);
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
    'CLI·MCP 모의 생성 및 검수, RisuAI .charx·.risum·쇼케이스 왕복, Uimori WebP 경로와 증분 배포·doctor 검증 통과',
  );
} finally {
  rmSync(fixture, { recursive: true, force: true });
}
