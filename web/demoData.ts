import type { StudioSnapshot } from './types';

interface PortraitSpec {
  bgTop: string;
  bgBottom: string;
  outfit: string;
  accent: string;
  hair: string;
  blush: number;
  mouth: 'neutral' | 'smile' | 'angry' | 'flustered';
  brows: 'neutral' | 'happy' | 'angry' | 'flustered';
  tilt: number;
}

function portraitDataUrl(spec: PortraitSpec): string {
  const browLeft =
    spec.brows === 'angry'
      ? 'M126 174 L162 186'
      : spec.brows === 'flustered'
        ? 'M126 184 Q144 174 162 178'
        : spec.brows === 'happy'
          ? 'M126 176 Q144 166 162 174'
          : 'M126 178 Q144 174 162 178';
  const browRight =
    spec.brows === 'angry'
      ? 'M198 186 L234 174'
      : spec.brows === 'flustered'
        ? 'M198 178 Q216 174 234 184'
        : spec.brows === 'happy'
          ? 'M198 174 Q216 166 234 176'
          : 'M198 178 Q216 174 234 178';
  const mouthPath =
    spec.mouth === 'smile'
      ? 'M162 246 Q180 264 198 246'
      : spec.mouth === 'angry'
        ? 'M164 254 Q180 244 196 254'
        : spec.mouth === 'flustered'
          ? 'M168 250 Q174 244 180 250 Q186 256 192 250'
          : 'M167 250 Q180 254 193 250';

  const svg = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 360 450" width="360" height="450">
  <defs>
    <linearGradient id="bg" x1="0" y1="0" x2="0.2" y2="1">
      <stop offset="0%" stop-color="${spec.bgTop}"/>
      <stop offset="100%" stop-color="${spec.bgBottom}"/>
    </linearGradient>
    <radialGradient id="halo" cx="50%" cy="38%" r="48%">
      <stop offset="0%" stop-color="${spec.accent}" stop-opacity="0.28"/>
      <stop offset="100%" stop-color="${spec.accent}" stop-opacity="0"/>
    </radialGradient>
  </defs>
  <rect width="360" height="450" fill="url(#bg)"/>
  <rect width="360" height="450" fill="url(#halo)"/>
  <g transform="rotate(${spec.tilt} 180 230)">
    <path d="M88 210 C82 115 120 74 180 74 C240 74 278 115 272 210 L282 356 L78 356 Z" fill="${spec.hair}"/>
    <path d="M90 340 C108 308 140 296 180 296 C220 296 252 308 270 340 L292 450 L68 450 Z" fill="${spec.outfit}"/>
    <path d="M148 296 L180 356 L212 296 Z" fill="#f5eef0"/>
    <path d="M168 332 L180 356 L192 332 L180 344 Z" fill="${spec.accent}"/>
    <rect x="163" y="268" width="34" height="42" rx="14" fill="#f7ddd4"/>
    <ellipse cx="180" cy="206" rx="64" ry="74" fill="#fbe4dc"/>
    <ellipse cx="136" cy="226" rx="16" ry="8" fill="#e5697a" fill-opacity="${spec.blush}"/>
    <ellipse cx="224" cy="226" rx="16" ry="8" fill="#e5697a" fill-opacity="${spec.blush}"/>
    <ellipse cx="148" cy="204" rx="11" ry="14" fill="#2c2233"/>
    <ellipse cx="212" cy="204" rx="11" ry="14" fill="#2c2233"/>
    <circle cx="144" cy="199" r="4" fill="#ffffff"/>
    <circle cx="208" cy="199" r="4" fill="#ffffff"/>
    <circle cx="151" cy="209" r="2.2" fill="${spec.accent}"/>
    <circle cx="215" cy="209" r="2.2" fill="${spec.accent}"/>
    <path d="${browLeft}" stroke="#3e2c39" stroke-width="3.4" stroke-linecap="round" fill="none"/>
    <path d="${browRight}" stroke="#3e2c39" stroke-width="3.4" stroke-linecap="round" fill="none"/>
    <path d="${mouthPath}" stroke="#8c4856" stroke-width="3.4" stroke-linecap="round" fill="none"/>
    <path d="M110 176 C122 104 152 84 180 84 C208 84 238 104 250 176 C234 134 212 126 198 158 C186 122 170 122 160 156 C144 128 124 138 110 176 Z" fill="${spec.hair}"/>
  </g>
</svg>`;
  return `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`;
}

const HOME_REF = portraitDataUrl({
  bgTop: '#2c2529',
  bgBottom: '#181518',
  outfit: '#dcd0c4',
  accent: '#e0435b',
  hair: '#3a2d3d',
  blush: 0.22,
  mouth: 'neutral',
  brows: 'neutral',
  tilt: 0,
});

const SCHOOL_REF = portraitDataUrl({
  bgTop: '#212836',
  bgBottom: '#141820',
  outfit: '#2f3d59',
  accent: '#e0435b',
  hair: '#3a2d3d',
  blush: 0.2,
  mouth: 'neutral',
  brows: 'neutral',
  tilt: -1,
});

export function createDemoSnapshot(): StudioSnapshot {
  const now = Date.now();
  return {
    workspace_dir: 'D:\\ateliers\\fujimiya-hinano',
    workspace_name: 'fujimiya-hinano',
    default_profile: 'profiles/nai-v45-ref.yaml',
    target_bot_dir: '../works/bots/fujimiya-hinano',
    axes: {
      outfit: ['Home', 'School'],
      emotion: ['default', 'smile', 'angry', 'embarrassed'],
    },
    total_slots: 9,
    anchor_slots: 2,
    empty_slots: 3,
    staged_slots: 3,
    locked_slots: 3,
    uncertain_slots: 1,
    estimated_anlas_total: 15,
    queue: {
      paused: false,
      lease: null,
      counts: {
        queued: 0,
        waiting_anchor: 1,
        submitting: 0,
        running: 0,
        completed: 16,
        failed: 1,
        cancelled: 0,
        uncertain: 1,
      },
      recent_jobs: [
        {
          id: 'job_demo_uncertain',
          batch_id: 'batch_demo_1',
          slot_id: 'Hinano_Home_angry',
          profile_path: 'profiles/nai-v45-ref.yaml',
          backend: 'novelai',
          sample_index: 3,
          seed: 981234,
          status: 'uncertain',
          depends_on: ['Hinano_Home_default'],
          estimated_anlas: 5,
          remote_job_id: null,
          candidate_id: null,
          error_code: 'NOVELAI_RESULT_UNCERTAIN',
          error_message: 'HTTP 502 응답 유실로 자동 재제출을 차단했습니다.',
          created_at: now - 120_000,
          updated_at: now - 90_000,
        },
        {
          id: 'job_demo_ok_1',
          batch_id: 'batch_demo_1',
          slot_id: 'Hinano_School_smile',
          profile_path: 'profiles/comfy-emotion.yaml',
          backend: 'comfyui',
          sample_index: 1,
          seed: 710294,
          status: 'completed',
          depends_on: ['Hinano_School_default'],
          estimated_anlas: 0,
          remote_job_id: 'pid-104',
          candidate_id: 'cand_school_smile_1',
          error_code: null,
          error_message: null,
          created_at: now - 210_000,
          updated_at: now - 190_000,
        },
        {
          id: 'job_demo_fail_1',
          batch_id: 'batch_demo_0',
          slot_id: 'Hinano_School_embarrassed',
          profile_path: 'profiles/comfy-emotion.yaml',
          backend: 'comfyui',
          sample_index: 1,
          seed: 500112,
          status: 'failed',
          depends_on: ['Hinano_School_default'],
          estimated_anlas: 0,
          remote_job_id: null,
          candidate_id: null,
          error_code: 'COMFYUI_PROMPT_REJECTED',
          error_message: 'node 120 (LoraLoaderModelOnly): lora file not found',
          created_at: now - 420_000,
          updated_at: now - 415_000,
        },
      ],
    },
    slots: [
      {
        id: 'Hinano_Home_default',
        role: 'inline',
        profile: 'profiles/nai-v45-ref.yaml',
        output_rel_path: 'assets/other/image/Hinano_Home_default.webp',
        axis_values: { outfit: 'Home', emotion: 'default' },
        depends_on: [],
        depth: 0,
        is_anchor: true,
        estimated_anlas: 0,
        selection: { state: 'locked', candidate_id: 'cand_home_def_1' },
        crop: null,
        has_uncertain_job: false,
        active_job_status: null,
        ref_image_path: null,
        ref_label: null,
        candidates: [
          {
            id: 'cand_home_def_1',
            badge: '#1',
            abs_path: HOME_REF,
            width: 832,
            height: 1216,
            seed: 441021,
            backend: 'novelai',
            created_at: now - 600_000,
          },
          {
            id: 'cand_home_def_2',
            badge: '#2',
            abs_path: portraitDataUrl({
              bgTop: '#32262b',
              bgBottom: '#191417',
              outfit: '#e3d8cd',
              accent: '#e0435b',
              hair: '#3e3042',
              blush: 0.16,
              mouth: 'neutral',
              brows: 'happy',
              tilt: 2,
            }),
            width: 832,
            height: 1216,
            seed: 441022,
            backend: 'novelai',
            created_at: now - 590_000,
          },
          {
            id: 'cand_home_def_3',
            badge: '#3',
            abs_path: portraitDataUrl({
              bgTop: '#272024',
              bgBottom: '#151215',
              outfit: '#d1c3b7',
              accent: '#e5a93b',
              hair: '#362a3a',
              blush: 0.25,
              mouth: 'neutral',
              brows: 'neutral',
              tilt: -2,
            }),
            width: 832,
            height: 1216,
            seed: 441023,
            backend: 'novelai',
            created_at: now - 580_000,
          },
        ],
      },
      {
        id: 'Hinano_Home_smile',
        role: 'inline',
        profile: 'profiles/nai-v45-ref.yaml',
        output_rel_path: 'assets/other/image/Hinano_Home_smile.webp',
        axis_values: { outfit: 'Home', emotion: 'smile' },
        depends_on: ['Hinano_Home_default'],
        depth: 1,
        is_anchor: false,
        estimated_anlas: 5,
        selection: { state: 'staged', candidate_id: 'cand_home_smile_2' },
        crop: null,
        has_uncertain_job: false,
        active_job_status: null,
        ref_image_path: HOME_REF,
        ref_label: 'Hinano_Home_default',
        candidates: [
          {
            id: 'cand_home_smile_1',
            badge: '#1',
            abs_path: portraitDataUrl({
              bgTop: '#31242b',
              bgBottom: '#191418',
              outfit: '#dcd0c4',
              accent: '#e0435b',
              hair: '#3a2d3d',
              blush: 0.28,
              mouth: 'smile',
              brows: 'happy',
              tilt: -2,
            }),
            width: 832,
            height: 1216,
            seed: 551101,
            backend: 'novelai',
            created_at: now - 400_000,
          },
          {
            id: 'cand_home_smile_2',
            badge: '#2',
            abs_path: portraitDataUrl({
              bgTop: '#34272e',
              bgBottom: '#1b161a',
              outfit: '#dfd3c7',
              accent: '#e5a93b',
              hair: '#3a2d3d',
              blush: 0.34,
              mouth: 'smile',
              brows: 'happy',
              tilt: 2,
            }),
            width: 832,
            height: 1216,
            seed: 551102,
            backend: 'novelai',
            created_at: now - 395_000,
          },
          {
            id: 'cand_home_smile_3',
            badge: '#3',
            abs_path: portraitDataUrl({
              bgTop: '#2c2227',
              bgBottom: '#171316',
              outfit: '#d7cabd',
              accent: '#e0435b',
              hair: '#3a2d3d',
              blush: 0.22,
              mouth: 'smile',
              brows: 'neutral',
              tilt: 0,
            }),
            width: 832,
            height: 1216,
            seed: 551103,
            backend: 'nanobanana',
            created_at: now - 390_000,
          },
          {
            id: 'cand_home_smile_4',
            badge: '#4',
            abs_path: portraitDataUrl({
              bgTop: '#372930',
              bgBottom: '#1c171b',
              outfit: '#e2d7cc',
              accent: '#2eb67d',
              hair: '#3a2d3d',
              blush: 0.3,
              mouth: 'smile',
              brows: 'happy',
              tilt: 3,
            }),
            width: 832,
            height: 1216,
            seed: 551104,
            backend: 'novelai',
            created_at: now - 385_000,
          },
        ],
      },
      {
        id: 'Hinano_Home_angry',
        role: 'inline',
        profile: 'profiles/nai-v45-ref.yaml',
        output_rel_path: 'assets/other/image/Hinano_Home_angry.webp',
        axis_values: { outfit: 'Home', emotion: 'angry' },
        depends_on: ['Hinano_Home_default'],
        depth: 1,
        is_anchor: false,
        estimated_anlas: 5,
        selection: { state: 'empty' },
        crop: null,
        has_uncertain_job: true,
        active_job_status: null,
        ref_image_path: HOME_REF,
        ref_label: 'Hinano_Home_default',
        candidates: [
          {
            id: 'cand_home_angry_1',
            badge: '#1',
            abs_path: portraitDataUrl({
              bgTop: '#362126',
              bgBottom: '#181215',
              outfit: '#dcd0c4',
              accent: '#e0435b',
              hair: '#3a2d3d',
              blush: 0.18,
              mouth: 'angry',
              brows: 'angry',
              tilt: -1,
            }),
            width: 832,
            height: 1216,
            seed: 662001,
            backend: 'novelai',
            created_at: now - 200_000,
          },
          {
            id: 'cand_home_angry_2',
            badge: '#2',
            abs_path: portraitDataUrl({
              bgTop: '#3b2429',
              bgBottom: '#1b1417',
              outfit: '#d6c8bc',
              accent: '#eb9a3b',
              hair: '#3a2d3d',
              blush: 0.24,
              mouth: 'angry',
              brows: 'angry',
              tilt: 2,
            }),
            width: 832,
            height: 1216,
            seed: 662002,
            backend: 'novelai',
            created_at: now - 190_000,
          },
        ],
      },
      {
        id: 'Hinano_Home_embarrassed',
        role: 'inline',
        profile: 'profiles/nai-v45-ref.yaml',
        output_rel_path: 'assets/other/image/Hinano_Home_embarrassed.webp',
        axis_values: { outfit: 'Home', emotion: 'embarrassed' },
        depends_on: ['Hinano_Home_default'],
        depth: 1,
        is_anchor: false,
        estimated_anlas: 5,
        selection: { state: 'staged', candidate_id: 'cand_home_emb_1' },
        crop: null,
        has_uncertain_job: false,
        active_job_status: null,
        ref_image_path: HOME_REF,
        ref_label: 'Hinano_Home_default',
        candidates: [
          {
            id: 'cand_home_emb_1',
            badge: '#1',
            abs_path: portraitDataUrl({
              bgTop: '#36252f',
              bgBottom: '#1b1419',
              outfit: '#dcd0c4',
              accent: '#e96d84',
              hair: '#3a2d3d',
              blush: 0.65,
              mouth: 'flustered',
              brows: 'flustered',
              tilt: 3,
            }),
            width: 832,
            height: 1216,
            seed: 772101,
            backend: 'novelai',
            created_at: now - 180_000,
          },
          {
            id: 'cand_home_emb_2',
            badge: '#2',
            abs_path: portraitDataUrl({
              bgTop: '#30222a',
              bgBottom: '#171216',
              outfit: '#dfd3c7',
              accent: '#e0435b',
              hair: '#3a2d3d',
              blush: 0.55,
              mouth: 'flustered',
              brows: 'flustered',
              tilt: -3,
            }),
            width: 832,
            height: 1216,
            seed: 772102,
            backend: 'novelai',
            created_at: now - 175_000,
          },
        ],
      },
      {
        id: 'Hinano_School_default',
        role: 'inline',
        profile: 'profiles/comfy-anchor.yaml',
        output_rel_path: 'assets/other/image/Hinano_School_default.webp',
        axis_values: { outfit: 'School', emotion: 'default' },
        depends_on: [],
        depth: 0,
        is_anchor: true,
        estimated_anlas: 0,
        selection: { state: 'locked', candidate_id: 'cand_school_def_1' },
        crop: null,
        has_uncertain_job: false,
        active_job_status: null,
        ref_image_path: null,
        ref_label: null,
        candidates: [
          {
            id: 'cand_school_def_1',
            badge: '#1',
            abs_path: SCHOOL_REF,
            width: 832,
            height: 1216,
            seed: 881001,
            backend: 'comfyui',
            created_at: now - 140_000,
          },
          {
            id: 'cand_school_def_2',
            badge: '#2',
            abs_path: portraitDataUrl({
              bgTop: '#252f42',
              bgBottom: '#151923',
              outfit: '#344464',
              accent: '#e0435b',
              hair: '#3a2d3d',
              blush: 0.24,
              mouth: 'neutral',
              brows: 'happy',
              tilt: 2,
            }),
            width: 832,
            height: 1216,
            seed: 881002,
            backend: 'comfyui',
            created_at: now - 135_000,
          },
        ],
      },
      {
        id: 'Hinano_School_smile',
        role: 'inline',
        profile: 'profiles/comfy-emotion.yaml',
        output_rel_path: 'assets/other/image/Hinano_School_smile.webp',
        axis_values: { outfit: 'School', emotion: 'smile' },
        depends_on: ['Hinano_School_default'],
        depth: 1,
        is_anchor: false,
        estimated_anlas: 0,
        selection: { state: 'staged', candidate_id: 'cand_school_smile_1' },
        crop: null,
        has_uncertain_job: false,
        active_job_status: null,
        ref_image_path: SCHOOL_REF,
        ref_label: 'Hinano_School_default',
        candidates: [
          {
            id: 'cand_school_smile_1',
            badge: '#1',
            abs_path: portraitDataUrl({
              bgTop: '#242e40',
              bgBottom: '#141922',
              outfit: '#2f3d59',
              accent: '#e0435b',
              hair: '#3a2d3d',
              blush: 0.3,
              mouth: 'smile',
              brows: 'happy',
              tilt: 2,
            }),
            width: 832,
            height: 1216,
            seed: 710294,
            backend: 'comfyui',
            created_at: now - 190_000,
          },
          {
            id: 'cand_school_smile_2',
            badge: '#2',
            abs_path: portraitDataUrl({
              bgTop: '#283347',
              bgBottom: '#171c26',
              outfit: '#334261',
              accent: '#e5a93b',
              hair: '#3a2d3d',
              blush: 0.25,
              mouth: 'smile',
              brows: 'happy',
              tilt: -1,
            }),
            width: 832,
            height: 1216,
            seed: 710295,
            backend: 'comfyui',
            created_at: now - 185_000,
          },
        ],
      },
      {
        id: 'Hinano_School_angry',
        role: 'inline',
        profile: 'profiles/comfy-emotion.yaml',
        output_rel_path: 'assets/other/image/Hinano_School_angry.webp',
        axis_values: { outfit: 'School', emotion: 'angry' },
        depends_on: ['Hinano_School_default'],
        depth: 1,
        is_anchor: false,
        estimated_anlas: 0,
        selection: { state: 'empty' },
        crop: null,
        has_uncertain_job: false,
        active_job_status: 'queued',
        ref_image_path: SCHOOL_REF,
        ref_label: 'Hinano_School_default',
        candidates: [],
      },
      {
        id: 'Hinano_School_embarrassed',
        role: 'inline',
        profile: 'profiles/comfy-emotion.yaml',
        output_rel_path: 'assets/other/image/Hinano_School_embarrassed.webp',
        axis_values: { outfit: 'School', emotion: 'embarrassed' },
        depends_on: ['Hinano_School_default'],
        depth: 1,
        is_anchor: false,
        estimated_anlas: 0,
        selection: { state: 'empty' },
        crop: null,
        has_uncertain_job: false,
        active_job_status: null,
        ref_image_path: SCHOOL_REF,
        ref_label: 'Hinano_School_default',
        candidates: [],
      },
      {
        id: 'Hinano_Main_Icon',
        role: 'icon',
        profile: 'profiles/nai-v5.yaml',
        output_rel_path: 'assets/icon/image/main.png',
        depends_on: [],
        depth: 0,
        is_anchor: false,
        estimated_anlas: 0,
        selection: { state: 'locked', candidate_id: 'cand_icon_1' },
        crop: { x: 0.12, y: 0.06, w: 0.76, h: 0.62 },
        has_uncertain_job: false,
        active_job_status: null,
        ref_image_path: HOME_REF,
        ref_label: 'refs/master.png',
        candidates: [
          {
            id: 'cand_icon_1',
            badge: '#1',
            abs_path: portraitDataUrl({
              bgTop: '#2e262c',
              bgBottom: '#181418',
              outfit: '#2f3d59',
              accent: '#e0435b',
              hair: '#3a2d3d',
              blush: 0.28,
              mouth: 'smile',
              brows: 'happy',
              tilt: 1,
            }),
            width: 1024,
            height: 1024,
            seed: 991001,
            backend: 'novelai',
            created_at: now - 120_000,
          },
        ],
      },
    ],
  };
}
