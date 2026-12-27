# Uibeni (우이베니)

[English](README.md) · **한국어**

NovelAI(V4.5/V5+)와 ComfyUI(Anima·Illustrious/ILXL 등)에 네이티브 직결해 RisuAI(v2026.12 `.charx`·`.risum`·`.risup`·쇼케이스 키트)와 Uimori 1.x(`v1.0.0-rc.1+`) 네이티브 콘텐츠(`native-work-v1`·`native-persona-v1`·`native-module-v1`·`theme-asset`)용 캐릭터·배경·CG·아이콘·배너 에셋을 생성·검수·배포하는 Windows 네이티브 Rust + Tauri v2 화실이자 초경량 5-Tool CLI·MCP 도구입니다.

- **평문 슬롯 공방 & 멀티 타겟 배포**: `uibeni.yaml`과 백엔드 네이티브 프로필(`profiles/`)·워크플로(`workflows/`)를 평문으로 관리하고, 실행 큐·후보 원본은 `.uibeni/`에 격리합니다. 단일 `target:`은 물론 이름 붙은 `targets:` 맵으로 언팩된 `.charx` 봇 폴더·`.risum` 모듈 폴더·Uimori 에셋 스테이징 폴더·쇼케이스 폴더에 WebP·PNG·JPEG(한국어·공백 파일명 포함)로 동시 증분 배포하며, 내부 일관성 고정용 `role: reference`(`export: false`) 앵커 슬롯을 지원합니다.
- **다중 규칙 슬롯 플래너(DAG) & 백엔드 네이티브 스펙**: 복장×감정 매트릭스, 다중 1D 축(배경·단독 CG·스탠딩), 단건 슬롯과 `@winner(<slot_id>)` 의존성을 정적 검증하고, 규칙·예외·슬롯 단위의 인라인 `params:` 오버라이드와 프롬프트·바인딩 드라이런(`uibeni plan --explain`)을 제공합니다. NovelAI V5+ 다인물 최대 22 캐릭터(`nai-diffusion-4*`는 6명), High/Medium Effort(`nai-diffusion-5-full`·`nai-diffusion-5-full-medium`·`nai-diffusion-5-curated`) Precise Reference(97개 해상도 버킷 중앙 크롭·`multipart/form-data` 캐시 참조·강도 0–5), ComfyUI UI/API 워크플로 `@title(<Node Title>).inputs.<field>` 바인딩을 지원합니다.
- **창작 에이전트 자율성 & 열린 패스스루**: 고정 절차 없이 필요한 도구부터 바로 호출할 수 있으며, NovelAI `extra_params` 열린 패스스루(`null` 지정 시 기본 키 제거, V5+ 전방 호환), 파일 수정 없는 일회성 `vars_override`·`bindings_override` 실험, 기본 1턴 인라인 이미지 비교 시트(`contact_sheet`·`inspect`), `lock`/`unlock`/`unstage`/`decide`/`gc`, 비율 왜곡 없는 외부 보정 편입(`prepare_edit` → `ingest`, 기본 `canvas_fit: cover`)까지 에이전트가 제약 없이 주도합니다. 기본 `nai-v5` 스타터는 0 Anlas이며 `max_anlas`·`max_images`는 지정 시에만 선택 가드로 작동합니다.
- **단일 SQLite WAL 동기화 스튜디오**: 별도 로컬 HTTP/SSE 포트나 이중 진행률 파일 없이 SQLite WAL `notify` 감시와 `StudioSnapshot` 단일 경로로 CLI·MCP·Tauri 스튜디오가 실시간 동기화되며, 2D 매트릭스와 다중 1D 축 섹션 그룹 보드·`REF`/와이프/어니언 비교 라이트박스·프레이밍 크롭을 지원합니다.

## 주요 구성

- **`crates/uibeni-core`**: 매니페스트·멀티 타겟 플래너(DAG), NovelAI·ComfyUI 네이티브 실행 워커, 증분 배포 코덱, 단일 태그드 커맨드·RPC 엔진.
- **`crates/uibeni-cli` (`uibeni.exe`)**: 터미널 CLI(`init`, `plan`, `status`, `doctor`, `export`, `schema`, `call`, `ingest`, `lock`/`unlock`, `gc`, `auth`), 5-Tool stdio MCP 서버(`uibeni mcp`), 분리 큐 워커(`uibeni worker`).
- **`src-tauri` (`uibeni-studio.exe`) + `web/`**: Tauri v2 + React 19 + TypeScript 검수·선별 스튜디오.

## RisuAI · Uimori 연동 (Uimori 1.x / RisuAI v2026.12)

우이베니는 하위 앱의 JSON·YAML·로어북 스키마를 추측 생성하지 않고, 지정된 타겟 경로에 크롭·리사이즈·메타데이터 제거된 이미지와 `uibeni.lock.yaml`만 원자적으로 기록합니다.

- **Uimori 1.x 네이티브 콘텐츠 & 테마 (`v1.0.0-rc.1+`, DB 스키마 31, `.uimori` v1–v9)**: `uibeni_export`가 반환하는 `items[]`(`abs_path`·`output_rel_path`·`asset_stem`·`has_alpha`·`mime`)의 `abs_path`는 UNC(`\\?\`)·`..`가 제거된 정규화 로컬 절대경로로, Uimori MCP `resource_save(action="asset_upload" | "asset_upload_batch", assetKind="work-image" | "theme-asset", filePath=...)`(배치 1회 최대 64개, 단일 리비전 +1·단일 `undo` 스냅샷, `expectedRevision` 선택)에 곧바로 전달할 수 있습니다. WebP 출력은 Uimori가 재압축 없이 그대로 저장하며(PNG/JPEG는 q=90 WebP 변환, 입력 한도 64 MiB·64M 픽셀·16,383px), 네이티브 작품(`native-work-v1`)의 `work.images`(ID 최대 64자)·`work.portraitImageId`·`openings[].card.coverImageId`·`visuals.assets`·`visuals.presets`·`entity.projection.illustration`(`referenceImageId`·`outfits[].referenceImageId`·`referenceCrop`)·`entity.projection.storyUi.assetAliases`(`{{img::...}}`), 독립 페르소나(`native-persona-v1`)·모듈(`native-module-v1`, `.uimori` v8/v9 `work.modules[]`)의 `images`·`portraitImageId`·`appearanceProfiles`, 테마 에셋(`theme-asset`, `var(--theme-image-<name>)`), 삽화 프리셋 미리보기(`settings_manage(action="illustration_preset_preview")`)에 바로 연결됩니다.
- **RisuAI (v2026.12 `.charx` · `.risum` · `.risup` 쇼케이스)**: `targets:` 맵으로 `.charx` 본체(`assets/other/image/`, 온보딩 에셋 포함), `.risum` 분리형 에셋 모듈(`assets/`), 홍보 쇼케이스 폴더에 한 공방에서 동시 배포하고, 아카이브 패킹·로어북/CBS/온보딩 연결은 `uifumi`가 맡습니다.
- **외부 생성·보정 하이브리드**: `uibeni_review(action="prepare_edit")`로 기준 앵커와 대상 후보를 내보낸 뒤 외부 이미지 모델·매팅 결과를 `ingest`(`canvas_fit: cover | contain | none | stretch`)로 편입하면 계보 추적과 증분 배포를 그대로 이어갈 수 있습니다.

## CLI 사용법

```powershell
# 새 평문 에셋 공방 폴더 초기화 (프리셋: 기본 0-Anlas nai-v5 | comfyui)
.\target\release\uibeni.exe init .\my-atelier --name "샘플 화실" --target "..\works\native\sample-work"

# 매니페스트 정적 검증, 슬롯·앵커 DAG·예상 비용 및 컴파일 프롬프트·린트 드라이런
.\target\release\uibeni.exe plan .\my-atelier
.\target\release\uibeni.exe plan .\my-atelier --explain --slot Char_Home_Default
.\target\release\uibeni.exe status .\my-atelier
.\target\release\uibeni.exe doctor .\my-atelier --json

# NovelAI Persistent 토큰을 Windows 자격 증명 관리자(WinCred)에 안전 저장/조회
"pst-..." | .\target\release\uibeni.exe auth set-novelai-token --stdin
.\target\release\uibeni.exe auth status

# 최종 잠금(단건 배지/크롭 또는 가승인 일괄 잠금) 및 해제
.\target\release\uibeni.exe lock .\my-atelier Char_Home_Default "#1" --crop 0.0,0.02,1.0,0.687
.\target\release\uibeni.exe lock .\my-atelier --all-staged
.\target\release\uibeni.exe unlock .\my-atelier Char_Home_Default

# 외부 보정 이미지를 정식 후보로 편입 (기본 cover 중앙 크롭·리사이즈 | contain | none | stretch)
.\target\release\uibeni.exe ingest .\my-atelier Char_Home_Default .\edited.png --canvas-fit cover --stage

# 단일 타겟 또는 멀티 타겟 중 특정 타겟(--target-name) 증분 배포
.\target\release\uibeni.exe export .\my-atelier --include-staged
.\target\release\uibeni.exe export .\my-atelier --target-name showcase --include-staged

# 폐기본·고아 썸네일·임시 비교 시트 정리 (미리보기는 --dry-run)
.\target\release\uibeni.exe gc .\my-atelier --dry-run

# MCP 도구를 CLI/스크립트에서 직접 호출 (--args - 로 stdin JSON 전달 가능)
'{"action":"status"}' | .\target\release\uibeni.exe call uibeni_env --args -
```

## 에이전트가 작은 공방에서 시작하기

설치한 CLI로 슬롯 두 개를 만들고 한 슬롯의 생성 요청을 미리 봅니다. 아래 명령은 공방 파일만 만들며 생성 큐를 시작하지 않습니다. MCP에서는 `uibeni_plan`의 `init`에 `slot_ids`를 주면 됩니다. 슬롯을 생략하면 기존 예제 공방이 생깁니다.

```powershell
uibeni schema
uibeni schema uibeni_batch enqueue
$atelier = uibeni init .\demo --slot Portrait --slot Courtyard --target ../staging --assets-subdir images --json | ConvertFrom-Json
$request = @{
    workspace_dir = $atelier.workspace_dir
    action = 'enqueue'
    slot_id = 'Portrait'
    vars_override = @{ scene_prose = 'A morning in the courtyard.' }
    samples_per_slot = 2
    max_images = 2
    max_anlas = 0
    dry_run = $true
}
$request | ConvertTo-Json -Depth 8 -Compress | uibeni call uibeni_batch --args -
```

- **경로** — `--target`은 공방 기준으로 해석합니다. `--assets-subdir`(MCP `assets_subdir`)은 그 아래 일반 에셋 경로입니다. `.charx`는 기본값 `assets/other/image`, `.risum`은 `assets`, 위 예시는 `images`를 씁니다. 빈 문자열이면 대상 폴더 바로 아래에 기록합니다.
- **생성** — `enqueue`·`refine`에서 `dry_run`은 일회성 변수·바인딩까지 적용한 입력, 장수와 작업 수, 대기 앵커, 예상 Anlas를 보여 줍니다. `would_unlock`이 참이면 그 슬롯을 직접 지정해 등록할 때 잠금이 가승인으로 바뀝니다. 실제 등록하려면 검토한 요청의 `dry_run`을 `false`로 바꿔 다시 보냅니다. 두 호출 사이에 공방이 달라지면 새 상태에서 계산합니다. `max_images`·`max_anlas`는 실제 요청에도 남겨 두세요.
- **진행** — `uibeni_batch`의 `status`에 등록된 `batch_id`와 `status: "active"`, `limit: 20`, `compact: true`를 주면 진행 중인 최근 작업을 볼 수 있습니다. `counts`는 배치·슬롯 범위 전체 기준입니다. 등록 건수가 0이면 후속 배치 호출을 건너뜁니다. `pause`·`resume`은 공방 전체에 적용됩니다. `uncertain`은 재전송 전에 회수 가능 여부를 확인하세요.
- **검수** — `uibeni schema uibeni_review contact_sheet`로 허용 필드를 확인합니다. `limit`·`offset`을 주면 `sheets[].rows[]`와 `next_offset`이 돌아옵니다. 검수 도중 잠글 때는 같은 `slot_ids` 목록으로 페이지를 넘기세요. `max_slots_per_sheet`는 한 장의 행 수입니다. 활성 후보는 `#1`, 복원 가능한 폐기본은 `X1`부터 시작합니다. 폐기·복원으로 번호가 바뀔 수 있으니 시트의 `candidate_id`를 `inspect`와 `decide`의 `locks`에 그대로 씁니다. 원본이 없을 때는 `inline_image: false`로 메타데이터를 확인할 수 있습니다.
- **내보내기** — `uibeni export .\demo --dry-run`은 기본적으로 잠금본만 확인합니다. MCP와 `uibeni call uibeni_export`는 가승인까지 포함하므로 잠금본만 보낼 때는 `include_staged: false`를 지정하세요. 실제 배포에서 `--changed-only` 또는 `changed_only: true`를 쓰면 집계는 유지하고 `items`에서 변경 없는 파일만 뺍니다.

RisuAI용 폴더는 `uifumi pack` 후 `uifumi unpack ... --verify`로 확인합니다. Uimori 작품은 `resource_save`에 `action: "asset_upload_batch"`, `assetKind: "work-image"`, `contentId`를 주고 각 `items[]`에 기존 이미지의 `assetId`와 배포 결과의 `abs_path`를 `filePath`로 전달합니다. 같은 슬롯의 ID를 고정하면 재배포할 때 같은 이미지를 교체할 수 있습니다. `changed_only`는 로컬 배포 결과만 반영합니다. 업로드가 실패했다면 저장해 둔 결과를 재사용하거나 필터 없이 경로를 다시 조회하세요.

## 공방 보존과 검수

- 카드의 미리보기 점에서 고른 후보는 카드나 제목을 누르거나 Enter를 눌러도 그대로 열립니다. 확대창에서 ← →로 슬롯을 옮기고 ↑ ↓로 후보만 둘러봅니다. 비교 기준에서 같은 슬롯의 다른 후보나 원본·파생본을 고를 수 있습니다. 미리보기와 비교는 선정이나 크롭을 저장하지 않습니다.
- 후보 목록 클릭과 숫자 1~9는 가승인, Enter는 현재 후보의 최종 잠금입니다. 잠긴 슬롯에서는 후보를 둘러봐도 잠금이 유지되며 Enter로 잠금 대상을 바꿀 수 있습니다. Ctrl 또는 Shift로 여러 카드를 선택한 뒤 **선택 가승인 잠금**을 누르면 해당 슬롯의 가승인만 한 번에 잠깁니다. **전체 가승인 잠금**은 필터와 무관하게 공방 전체에 적용됩니다.
- CLI·MCP로 검수를 이어갈 때는 `uibeni_review`의 `lock`에 `locks` 맵과 `require_staged: true`를 함께 보내면 됩니다. 후보 ID가 하나라도 현재 가승인과 다르면 전체 요청이 취소됩니다. `stage_pick`의 `require_unlocked: true`는 다른 작업자가 먼저 잠근 슬롯을 보호합니다. 두 옵션은 생략할 수 있습니다.
- 백업할 때는 작업을 멈춘 뒤 평문 레시피·참조 파일과 함께 `.uibeni/queue.db`(남아 있는 WAL 포함), `.uibeni/candidates/`, `uibeni.lock.yaml`을 보존하세요. 썸네일과 비교 시트는 다시 만들 수 있습니다.
- `uibeni doctor <공방> --json`(또는 `uibeni_plan(action="doctor")`)으로 원본과 배포 해시, 선정 기록, 미등록 원본을 대조합니다. 미등록 원본은 이미 응답을 받은 결과일 수 있으니 재생성 전에 확인 후 `ingest`로 편입하세요.
- 등록 후 생성 입력이나 예상 비용이 달라지면 해당 요청은 전송하지 않으며, NovelAI 동시성 1 지터 페이싱·HTTP 429 백오프 재시도·`submitting`/`uncertain` 저널링으로 중복 과금을 방지합니다.
- 배포 레저는 외부에서 직접 수정한 타겟 파일을 `--force`에서도 기본 보호합니다(명시적 교체가 필요할 때만 `overwrite_external: true` / `--overwrite-external` 사용).
- 큰 공방에서는 `uibeni_review(action="summary", compact=true, limit=50)` 또는 `uibeni status .\demo --json --compact --limit 50`으로 나눠 보고 `changed_only`·`affected_by`로 변경분과 의존 슬롯을 찾을 수 있습니다. CLI는 `--changed-only`·`--affected-by`를 받습니다.

## MCP 서버 등록 (Antigravity / Claude Code / Codex)

평문 레시피 읽기·쓰기는 에이전트의 기본 파일 도구에 맡기고, stdio MCP로는 5개 도메인 도구(`uibeni_env`, `uibeni_plan`, `uibeni_batch`, `uibeni_review`, `uibeni_export`)만 제공합니다. `npm.cmd run install:local`로 `%LOCALAPPDATA%\Uisuite\bin\`에 설치해 두면 빌드 중 바이너리 잠금 없이 안정적으로 연결할 수 있습니다.

```json
{
  "mcpServers": {
    "uibeni": {
      "command": "C:\\Users\\<user>\\AppData\\Local\\Uisuite\\bin\\uibeni.exe",
      "args": ["mcp"]
    }
  }
}
```

## 개발 및 빌드 (Windows)

**준비물**: Windows, Node.js(npm), Rust 툴체인(`cargo`)

```powershell
# 1. 프런트엔드 의존성 설치
npm.cmd install

# 2. 전체 정적 검사·테스트·웹 빌드 일괄 검증 (네이티브 릴리스 빌드 포함 시 verify:release)
npm.cmd run verify
npm.cmd run verify:release

# 3. 검증 후 로컬 MCP·스튜디오 바이너리(%LOCALAPPDATA%\Uisuite\bin\) 설치·교체
npm.cmd run install:local
```

PATH에 `uifumi`가 있으면 `cargo build -p uibeni-cli` 후 `npm.cmd run test:suite`로 임시 공방에서 stdio MCP·분리 워커의 모의 생성과 검수, `.charx`·`.risum` 패킹 왕복, 쇼케이스, Uimori용 WebP 절대경로, 증분 배포와 `doctor`를 검사합니다. 설치본 검사는 `npm.cmd run test:suite -- (Get-Command uibeni.exe).Source`로 실행합니다. 유료 생성이나 실제 작품 업로드는 수행하지 않습니다.
