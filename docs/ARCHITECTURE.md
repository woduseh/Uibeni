# Uibeni (우이베니) 아키텍처 및 도메인 계약

## 1. 크레이트 및 디렉터리 구성

```text
uibeni/
├── Cargo.toml                 # Rust 워크스페이스 (core, cli, src-tauri)
├── crates/
│   ├── uibeni-core/           # 매니페스트 파서, 다중 규칙 슬롯 플래너(DAG), 큐/워커,
│   │                          # NovelAI·ComfyUI 클라이언트, 컨택트 시트, WebP 배포, RPC
│   └── uibeni-cli/            # uibeni.exe: init, plan, call, lock/unlock, auth, mcp (6-Tool stdio), worker (온디맨드)
├── src-tauri/                 # uibeni-studio.exe: 경량 Tauri v2 검수·선별 스튜디오
└── web/                       # React 19 + TypeScript + Vite + Biome 프론트엔드
```

- **역할 분리**:
  - `uibeni-core`는 CLI·MCP·워커·Tauri 앱이 공유하는 유일한 도메인 엔진이다.
  - `src-tauri` + `web/`은 무거운 프롬프트 저작 도구가 아니라 **슬롯 그리드 비교(Contact Sheet), 키보드 단축키 선별(`staged`/`locked`/리롤), 프레이밍 크롭 확인, 큐 진행 모니터**에 집중한다.

---

## 2. 에셋 공방(Workspace) 폴더 규약

각 봇·작품의 에셋 공방은 Git 추적 가능한 **평문 레시피 영역**과 Git 제외 **로컬 런타임 영역(`.uibeni/`)**으로 분리한다.

```text
<atelier-dir>/
├── uibeni.yaml                # 공방 매니페스트: 타겟 봇 경로, 자유 축(axes), 다중 규칙(rules), 내보내기 설정
├── profiles/                  # 백엔드 네이티브 렌더 프로필
│   ├── nai-v45-ref.yaml       # NovelAI V4.5 Precise Reference 프로필
│   ├── nai-v5.yaml            # NovelAI V5 Full 프로필
│   └── comfy-anima-ilxl.yaml  # ComfyUI Anima + ILXL 2단계 워크플로 바인딩 프로필
├── workflows/                 # ComfyUI API JSON 또는 v0.3+ UI 그래프 JSON 원본 (자동 컴파일)
│   └── anima-ilxl-api.json
├── refs/                      # 캐릭터 마스터 기준 원화·외형 시트 이미지
├── .gitignore                 # .uibeni/ 제외
└── .uibeni/                   # 로컬 전용 (Git 추적 제외)
    ├── queue.db               # SQLite WAL: 작업 저널, 후보 메타, 선별 상태, 워커 Lease
    ├── candidates/            # <slot_id>/<candidate_id>.png (원본 + 생성 메타 보존)
    ├── sheets/                # 비전 검수용 임시 컨택트 시트 (REF + #1..#N 그리드)
    └── upload-cache.json      # ComfyUI /upload/image SHA-256 중복 업로드 방지 캐시
```

---

## 3. 다중 규칙 슬롯 플래너 & 백엔드 네이티브 바인딩

### 3.1 `uibeni.yaml` 스키마 예시

단일 직교 카르테시안 곱만으로는 실전 봇(예: `4복장 × 28감정 + Kitchen × default + main icon`, 다인물 캐스트별 상이한 복장, 일반/SD 페어)을 담을 수 없다. 자유 차원(`axes`)과 다중 전개 규칙(`rules`)으로 목표 슬롯 테이블과 `@winner(<slot_id>)` 의존성 DAG를 선언한다.

```yaml
version: 1
name: fujimiya-hinano
default_profile: profiles/nai-v45-ref.yaml

target:
  uifumi_bot_dir: ../works/bots/fujimiya-hinano
  assets_subdir: assets/other/image
  icon_path: assets/icon/image/main.png
  format:
    kind: webp_lossy
    quality: 88
  max_dimension: 1216

axes:
  outfit:
    - id: Home
      fields:
        tags: "oversized cream knit cardigan, plaid lounge skirt, warm living room"
        natural: "relaxing at home in a soft cream knit cardigan and warm living room lighting"
    - id: School
      fields:
        tags: "navy blazer school uniform, red ribbon, sunlit classroom hallway"
        natural: "wearing a navy blazer school uniform with a red ribbon in a sunlit hallway"
    - id: Out
      fields:
        tags: "beige trench coat, scarf, quiet afternoon street"
        natural: "wearing a light beige coat on a quiet afternoon street"
    - id: Sleep
      fields:
        tags: "pastel cotton pajamas, dim bedroom lamp"
        natural: "wearing soft cotton pajamas in a warmly lit bedroom"
    - id: Kitchen
      fields:
        tags: "white apron over homewear, kitchen counter, warm indoor lighting"
        natural: "wearing a white apron while cooking at a warm kitchen counter"
  emotion:
    - id: default
      fields:
        tags: "calm neutral expression, gentle gaze, looking at viewer"
        natural: "calm neutral expression with a soft gaze toward the viewer"
    - id: smile
      fields:
        tags: "warm smile, relaxed eyes, slight blush"
        natural: "a warm genuine smile with relaxed eyes"
    - id: angry
      fields:
        tags: "angry, furrowed brow, glaring, clenched jaw"
        natural: "visibly angry with furrowed brows and a sharp glare"
    - id: embarrassed
      fields:
        tags: "deep blush, averting gaze, flustered, hand near cheek"
        natural: "deeply blushing and averting her gaze in embarrassment"

rules:
  - name: main-emotions
    role: inline
    id_template: "Hinano_{{outfit.id}}_{{emotion.id}}"
    matrix:
      outfit:
        include: [Home, School, Out, Sleep]
      emotion: all
    vars:
      outfit_tags: "{{outfit.tags}}"
      outfit_natural: "{{outfit.natural}}"
      emotion_tags: "{{emotion.tags}}"
      emotion_natural: "{{emotion.natural}}"
      # default 슬롯 자체는 자기 참조가 자동 생략되어 앵커(depth 0)로 먼저 생성되고,
      # 나머지 감정은 해당 복장의 확정 앵커(depth 1)를 참조한다.
      anchor: "@winner(Hinano_{{outfit.id}}_default)"

  - name: kitchen-single
    role: inline
    id_template: "Hinano_Kitchen_default"
    matrix:
      outfit:
        include: [Kitchen]
      emotion:
        include: [default]
    vars:
      outfit_tags: "{{outfit.tags}}"
      outfit_natural: "{{outfit.natural}}"
      emotion_tags: "{{emotion.tags}}"
      emotion_natural: "{{emotion.natural}}"
      anchor: "@winner(Hinano_Home_default)"

  - name: bot-icon
    role: icon
    id_template: "Hinano_Main_Icon"
    output_template: "main.png"
    vars:
      outfit_tags: "navy blazer school uniform, portrait close-up"
      emotion_tags: "gentle smile, looking at viewer"
```

- **자기 참조 자동 생략 불변식**: 규칙의 `vars`에 `@winner(X)`가 치환된 결과가 자기 자신의 슬롯 ID(`X == current_slot.id`)와 같다면, 플래너가 해당 변수를 비우고 의존성에서도 제외한다. 덕분에 별도 규칙을 두 개로 쪼개지 않고도 `default` 컷은 depth 0 앵커로, 나머지 감정은 depth 1 파생 슬롯으로 깔끔하게 전개된다.
- **DAG 검증 불변식**: 존재하지 않는 슬롯을 가리키는 `@winner(...)`는 `UnknownDependency`, 순환 참조(`A -> B -> A`)는 `DependencyCycle` 오류로 즉시 차단한다.

### 3.2 백엔드 네이티브 렌더 프로필 규약 (Milestone 1 구현 대상)

- **NovelAI 프로필 (`backend: novelai`)**:
  - 지원 모델: `nai-diffusion-5-full` 등 V5 계열 및 `nai-diffusion-4-5-full` 등 V4.5 계열.
  - 구조: `base_caption`, `negative_prompt`, `characters[]` (`prompt`, `negative_prompt`, `position`), `action` (`generate` | `img2img`), `reference_images[]` (`@image(...)` 또는 `@winner(...)`, V4.5 전용 `director_reference_*` 강도 기본 `0.65` 권장 — `0.9+`는 표정이 굳는 도메인 함정 방지).
  - 유료 Anlas 판정 (`uimori` 계약 계승):
    - `steps > 28` 또는 `width * height > 1024 * 1024`이면 유료 Anlas 차감 대상으로 간주한다.
    - V4.5 Precise Reference(`director_reference_images`)는 참조 1장당 `+5 Anlas`가 Opus 무료 생성에도 추가된다.
    - V5는 무료 조건이어도 별도 Opus V5 사용량 게이지(`GET /user/subscription`의 `usage.percent`, `timeUntilNextPercent`)를 사용한다.
- **ComfyUI 프로필 (`backend: comfyui`)**:
  - `workflow`: `workflows/*.json` — ComfyUI `Export (API)` 포맷뿐 아니라 ComfyUI v0.3+ **UI 그래프 JSON(`nodes`/`links`)**을 직접 로드해 실행 직전 API 포맷으로 자동 컴파일한다(`Note`/`MarkdownNote`/`mode == 2` 제외, `Reroute`·`mode == 4` Bypass 패스스루 직결, `seed`/`noise_seed` 뒤 `control_after_generate` 위젯 보정, `_meta.title` 보존).
  - `output_node` (선택): 다단계 워크플로에 `SaveImage`/`SaveAnimatedWEBP` 노드가 여러 개일 때 최종 채택할 출력 노드를 ID 또는 `@title(<노드 제목>)`으로 명시한다.
  - `bindings`: `<node_id>.inputs.<field>` 또는 `@title(<노드 제목>).inputs.<field>` 경로에 템플릿 문자열, 시드(`@seed`, `@seed+1`), 또는 이미지 바인딩(`@image(...)`, `@winner(...)`)을 직접 매핑한다.
  - 예시: 로컬 `Anima` + `ILXL` 2단계 워크플로에서는 Anima 텍스트 노드에 `{{outfit_natural}}, {{emotion_natural}}`을, ILXL 리파이너 노드에 `{{outfit_tags}}, {{emotion_tags}}`를 각각 바인딩한다.
  - 이미지 바인딩은 `POST /upload/image`로 업로드하되 SHA-256 해시 캐시로 동일 파일 재업로드를 생략한다.

---

## 4. 큐 상태 머신, 워커 Lease 및 안전 가드레일

### 4.1 작업 상태 전이 (`.uibeni/queue.db`, SQLite WAL)

```text
queued ──▶ waiting_anchor (선행 @winner 미확정 시 대기)
  │
  ▼ (워커가 외부 요청 직전에 선기록 flush)
submitting ──▶ running (ComfyUI prompt_id 수신 / NAI 응답 대기)
  │              │
  │              ├──▶ completed (이미지 검증 및 디스크 저장·트랜잭션 커밋)
  │              ├──▶ failed (명확한 거절/노드 오류/연결 전 실패)
  │              └──▶ cancelled (사용자/에이전트 취소)
  └──▶ uncertain (전송 후 타임아웃·연결 끊김·5xx: 자동 재제출 금지!)
```

- **중복 과금·생성 차단**: `submitting`은 HTTP 전송 직전에 SQLite 트랜잭션으로 먼저 기록한다. 전송 이후 응답 유실·5xx로 결과가 불확실해지면 `uncertain`으로 격리하며 절대 자동 재시도하지 않는다(ComfyUI는 저장된 `prompt_id`로 `/history/{prompt_id}` 결과 회수만 허용, NovelAI는 작업 조회 API가 없으므로 자동 재시도 항상 0회 고정).
- **NovelAI 레이트리밋 & 과금 보호**:
  - NovelAI 백엔드 동시성은 항상 `1`로 고정하고, 연속 요청 사이에 랜덤 지터 딜레이(기본 `1500ms ~ 3500ms`, 프로필에서 상향 가능)를 강제한다.
  - `uibeni_batch` 호출의 기본 `max_anlas`는 `0`이다. 예상 유료 Anlas가 `max_anlas`를 넘으면 요청을 즉시 거부하고 예상 소모량과 사유를 반환한다.
  - 1회 호출당 `max_images` 상한(기본 `64`)을 두어 의도치 않은 대량 폭주를 막는다.

### 4.2 온디맨드 단일 분리 워커 (Detached Lease Worker)

- MCP(`uibeni.exe mcp`)와 스튜디오(`uibeni-studio.exe`)는 모두 공방의 `.uibeni/queue.db`(WAL)를 공유한다.
- 배치가 시작되면 `worker_lease` 테이블의 활성 heartbeat를 확인한다. 활성 워커가 없으면 `uibeni.exe worker --workspace <dir>`을 분리 프로세스로 스폰한다.
- 워커는 주기적으로 heartbeat를 갱신하며 `queued` 작업을 끝까지 소화한 뒤 대기 작업이 없어지면 스스로 종료한다(상주 데몬 0개, 스튜디오 창을 닫거나 에이전트 턴이 끝나도 진행 중인 배치는 유지).

### 4.3 시크릿 및 연결 설정

- 공방 폴더(Git)에는 API 키나 인증 헤더를 저장하지 않는다.
- 기본 연결 설정(`comfyui_url`, 프록시 인증 환경변수명)은 `%APPDATA%\uibeni\config.yaml`에, NovelAI Persistent 토큰(`pst-...`)은 **Windows 자격 증명 관리자(WinCred)**에 저장하며, 환경변수(`NOVELAI_API_TOKEN`, `UIBENI_COMFYUI_URL`) 폴백을 지원한다.

---

## 5. 비전 컨택트 시트 & 2단 선별 (`staged` / `locked`)

1. **고속 비교 컨택트 시트 & 다중 슬롯 메가 시트 합성**:
   - `uibeni_review(action="contact_sheet")` 호출 시 단일 `slot_id`이면 개별 시트(`.uibeni/sheets/<slot_id>.webp`)를, `slot_ids` 지정 또는 `slot_id` 생략 시 페이지당 최대 8슬롯(조절 가능)을 행 단위로 묶은 **다중 슬롯 메가 컨택트 시트**(`.uibeni/sheets/mega_<hash>_p<N>.webp`)를 합성한다.
   - 멀티모달 에이전트는 수십 장의 개별 파일 대신 메가 시트 1~2장만 읽어 `REF` 일관성·작화 붕괴·감정 간 변별력을 한눈에 판정하고, `uibeni_review(action="decide")` 1회 호출로 다중 슬롯 가승인(`picks`)·정규화 크롭(`crops`)·폐기(`rejects`)·일괄 리롤(`reroll_slots`)을 원자적으로 처리한다.
2. **2단 선별 상태 불변식**:
   - `empty`: 미선정
   - `staged { candidate_id }`: 에이전트가 1차 선별해 추천 꽂아둔 상태(재검수·교체 가능)
   - `locked { candidate_id }`: 사용자가 스튜디오(`가승인 전체 잠금` 포함)나 CLI(`uibeni lock <dir> --all-staged`)로 최종 잠근 상태. **에이전트 MCP는 `locked` 슬롯의 선별을 변경하거나 덮어쓸 수 없다.**

---

## 6. 초경량 6-Tool stdio MCP 계약 (`uibeni.exe mcp`)

평문 레시피(`uibeni.yaml`, `profiles/*.yaml`)의 읽기·쓰기·검색은 에이전트 기본 파일 도구에 맡기고, MCP는 아래 6개 도메인 도구만 노출한다.

| 도구 | 핵심 역할 | 주요 파라미터 / 응답 |
| --- | --- | --- |
| `uibeni_env` | 백엔드 상태·계정·설치 모델 점검 | `action`: `status` \| `inspect_comfyui`, `node_classes?` → NAI 등급·잔여 Anlas·V5 게이지, ComfyUI VRAM·체크포인트·UNet·텍스트 인코더·LoRA·업스케일러(V1/V3 스키마)·요청 노드 스키마 |
| `uibeni_plan` | 매니페스트 검증·슬롯 전개·비용 추정 | `workspace_dir`, `profile?`, `slot_filter?` → 슬롯 목록, 앵커 DAG 차수, 미완성 슬롯 수, 예상 유료 Anlas |
| `uibeni_batch` | 배치 큐 실행·제어·불확실 복구 | `workspace_dir`, `action`: `enqueue` \| `status` \| `pause` \| `resume` \| `cancel` \| `recover`, `profile?`, `slot_ids?`, `samples_per_slot?`, `max_anlas?`(기본 `0`), `max_images?`, `wait_ms?`(소량 샘플 즉시 대기) |
| `uibeni_review` | 후보 조회·메가 시트 합성·일괄 판정(`decide`)·외부 보정 편입(`ingest`) | `workspace_dir`, `action`: `summary` \| `contact_sheet`(단건/다중 메가 시트) \| `decide`(`picks`·`crops`·`rejects`·`reroll_slots` 일괄 처리) \| `prepare_edit`(앵커/대상 스테이징) \| `ingest`(외부·나노바나나 보정본 편입·1-hop 계보 가드·`Region Feather Lock` 영역 페더링 합성) \| `stage_pick` \| `reject` \| `reroll` (`locked` 슬롯 보호) |
| `uibeni_export` | 후처리 WebP 배포 + 봇 카탈로그 반환 | `workspace_dir`, `include_staged?`, `dry_run?` → 크롭·리사이즈·메타 제거·WebP 배포 결과 + `axes_summary`·`uifumi_lorebook_block` 포함 슬롯 카탈로그 |
| `danbooru_tag` | 오프라인 Danbooru 태그 검색·검증 | `action`: `search` \| `validate`, `query?`, `tags?`, `category?`, `limit?` |

---

## 7. 구현 마일스톤

- **Milestone 0 (완료)**: 저장소 초기화, `AGENTS.md`·`docs/ARCHITECTURE.md` 계약 고정, `uibeni-core` 매니페스트·다중 규칙 슬롯 플래너(DAG 검증 포함), `uibeni-cli` (`init`, `plan`, 6-Tool `mcp` 골격), `src-tauri` + `web/` 스튜디오 골격 및 전체 빌드/테스트 검증.
- **Milestone 1 (완료 — 코어 엔진 & 6-Tool MCP 완결)**: 규칙별 `profile` 오버라이드, `rusqlite`(bundled) WAL 큐·온디맨드 워커 Lease(하트비트 스레드 + 만료 시 `uncertain` 펜싱), WinCred 시크릿(`uibeni auth`), CLI 잠금(`uibeni lock`/`unlock`), NovelAI(V4.5/V5 + Precise Reference 캔버스 정규화 + `img2img` + 지터/예산 캡) 및 ComfyUI(API 바인딩 + `/upload/image` SHA-256 캐시 + 폴링/취소/복구) 클라이언트, Rust `REF + #1..#N` 컨택트 시트 합성기, `libwebp` 알파 보존 손실/무손실 배포(메타 스트립 + 슬롯 카탈로그) 및 `danbooru_tag` 오프라인 사전 내장.
- **Milestone 2 (완료 — 경량 Tauri 스튜디오 완결)**: `StudioSnapshot` 단일 RPC, `notify` 실시간 파일·큐(`.uibeni/queue.db-wal`·후보) 갱신 및 동적 `assetProtocol` 스코프, 네이티브 폴더 선택기(`rfd`), 슬롯 보드 필터(`empty`/`staged`/`locked`/`uncertain` + 앵커만 + Anlas 상한), 키보드 단축키 선별(`1~4` 후보 선택, `Enter` 잠금, `U` 해제, `R` 리롤, `X` 폐기, `←/→` 이동), `REF` 나란히 비교 라이트박스, 드래그·슬라이더 프레이밍 크롭 오프셋 조절 및 원클릭 WebP 배포 모달.
- **Milestone 3 (완료 — 실전 파일럿 & ComfyUI UX 고도화)**: ComfyUI UI 그래프 JSON 자동 컴파일러·`@title(...)` 바인딩·`output_node` 타겟팅·`node_classes` 스키마 조회(V3 `COMBO.options` 포함)·`SlotCatalog.uifumi_lorebook_block`·`uibeni call`/`lock --crop` 보강 후, `uikobo` 실제 봇 `seo-riha`(2복장 × 5감정 + 대표 아이콘 11슬롯) 대상으로 로컬 ComfyUI(Anima Aesthetic v11 + `rinFlanimeIllustrious_v30` ILXL 2단 파이프라인) 3단 깔때기 생성·비전 컨택트 시트 검수·리롤·`uibeni_export` 배포·`uifumi` `risu_assets`/`risu_diagnose`(에러 0건) 종단간 검증 완료.
