# Uibeni (우이베니)

[English](README.md) · **한국어**

우이베니는 NovelAI와 ComfyUI로 캐릭터·배경·CG·아이콘을 만들고, 후보를 비교해 RisuAI와 Uimori에서 쓸 이미지로 내보내는 Windows용 화실입니다. Studio, CLI, MCP 서버가 같은 공방의 생성 큐와 선정 기록을 공유합니다.

- **공방**에서 슬롯 하나는 최종 이미지 한 자리를 뜻합니다. `uibeni.yaml`에 복장×감정 조합이나 단독 슬롯을 정의하고 `profiles/*.yaml`과 `workflows/*.json`에서 생성 조건을 편집합니다.
- **검수**할 때는 후보를 가승인(`staged`)하거나 최종 잠금(`locked`)하고 크롭을 정합니다. 다른 슬롯에서 `@winner(<slot_id>)`로 선정본을 참조할 수 있습니다. `role: reference`는 기본적으로 내보내기에서 빠집니다.
- **내보내기**는 선택한 이미지를 가공해 로컬 폴더에 저장합니다. RisuAI 패키지 제본과 Uimori 서재 업로드는 [별도 단계](#risuai--uimori-연동)입니다.

## 설치와 실행

[GitHub Releases](https://github.com/woduseh/Uibeni/releases/latest)에서 Windows x64 ZIP을 받아 `uibeni.exe`와 `uibeni-studio.exe`를 한 폴더에 풉니다. Studio가 생성 워커를 시작할 때 CLI를 찾습니다. 아래 예시는 해당 폴더를 PATH에 추가한 PowerShell 7 기준입니다. 실행 파일 폴더에서 직접 쓸 때는 `uibeni` 대신 `.\uibeni.exe`를 쓰세요.

```powershell
uibeni --version
uibeni --help
uibeni schema
uibeni schema uibeni_batch enqueue
```

Studio에서는 **폴더**로 `uibeni.yaml`이 있는 공방을 열거나 상단에 경로를 입력하고 Enter를 누릅니다. **사전 점검**에서 프로필·참조·프롬프트 린트와 함께 **무결성 점검(Doctor)**·**백엔드 상태(NovelAI 잔여 Anlas·ComfyUI 연결)** 를 확인할 수 있습니다.

## 에이전트가 작은 공방에서 시작하기

새 경로에 두 슬롯을 만들고 한 슬롯의 생성 요청을 미리 봅니다. 이 예제는 공방 파일만 만들고 생성 큐를 시작하지 않습니다.

```powershell
$atelier = uibeni init .\demo --slot Portrait --slot Courtyard --target ../staging --assets-subdir images --json | ConvertFrom-Json
uibeni plan .\demo --explain --slot Portrait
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

결과에서 `planned_images: 2`, `enqueued: 0`, `worker_started: false`를 확인합니다. `plan --explain`은 공방에 저장된 설정을, 위 요청의 `slots[].compiled`는 일회성 변경까지 적용한 입력을 보여 줍니다. `compact: true`이면 이 입력 본문은 생략됩니다.

- `uibeni_plan`의 `action: "init"`에는 `workspace_dir`, `slot_ids`, `target_dir`, `assets_subdir`를 넘깁니다. 슬롯을 생략하면 예제 공방을 만듭니다. 기본 프리셋은 `nai-v5`이며 `--preset comfyui`로 바꿀 수 있습니다.
- `--target`의 상대 경로는 **공방 기준**이며 생략하면 `../works/bots/sample-bot`을 사용합니다. 위 예시에서 일반 에셋은 `.\staging\images\`에 배포됩니다. `assets_subdir`가 빈 문자열이면 대상 폴더 바로 아래에 저장합니다. 아이콘은 `icon_path`, 개별 경로를 지정한 슬롯은 `output_path`를 따릅니다.

### 백엔드 연결과 생성

NovelAI 토큰은 Windows 자격 증명 관리자에 저장할 수 있습니다. `NOVELAI_API_TOKEN` 환경 변수가 설정되어 있으면 그 값이 우선합니다. `auth status`는 토큰 설정 여부와 출처만 표시합니다.

```powershell
Read-Host 'NovelAI Persistent 토큰' -MaskInput | uibeni auth set-novelai-token --stdin
uibeni auth status
```

ComfyUI의 기본 주소는 `http://127.0.0.1:8188`입니다. `%APPDATA%\uibeni\config.yaml`의 `comfyui_url` 또는 우선 적용되는 `UIBENI_COMFYUI_URL`로 변경합니다. `uibeni_env`의 `status`는 계정·연결 상태를, `inspect_comfyui`는 설치 모델·LoRA·노드 스키마를 조회합니다.

- NovelAI 프로필은 V4.5에서 캐릭터 프롬프트 최대 6개, V5 이상에서 최대 22개를 허용합니다. V5의 `effort`는 `high` 또는 `medium`이며 Precise Reference 강도는 0~5입니다. `extra_params`에서 `null`을 지정하면 해당 기본 키를 제거합니다.
- ComfyUI는 UI/API 형식 워크플로와 `@title(<Node Title>).inputs.<field>` 바인딩을 지원합니다. 규칙·슬롯별 `params`를 저장하거나 요청에만 `vars_override`, `bindings_override`, `params_override`를 적용할 수 있습니다.
- `uibeni_batch`에서 슬롯을 생략하면 `enqueue`는 미선정 슬롯, `refine`은 가승인 슬롯만 처리합니다. 잠금 슬롯을 직접 지정해 등록하면 가승인으로 돌아갑니다. 미리보기의 `slots[].would_unlock`과 `waiting_for`를 확인하세요.
- `estimated_anlas`는 우이베니가 계산한 추정치입니다. 기본 예제의 예상값은 0이며 실제 계정의 과금과 다를 수 있습니다. `max_anlas`와 `max_images`는 각각 예상 비용과 요청 장수의 상한이며 지정한 경우에만 적용됩니다. 실제 생성을 원할 때 같은 제한을 둔 채 `dry_run`을 `false`로 바꿔 다시 보냅니다. 그 사이에 공방이 바뀌면 새 상태에서 계산합니다.
- 등록된 `batch_id`로 `status`를 조회합니다. `status: "active"`, `limit: 20`, `compact: true`를 주면 진행 중인 최근 작업만 반환하고 `counts`는 배치·슬롯 범위 전체를 집계합니다. 등록 건수가 0이면 후속 배치 호출을 건너뜁니다. `pause`와 `resume`은 공방 전체에 적용됩니다.

## 공방 보존과 검수

### Studio와 MCP에서 같은 후보 고르기

- Studio에서 카드의 미리보기 점을 가리킨 뒤 카드나 제목을 누르면 그 후보가 열립니다. 확대창에서 ← →는 슬롯 이동, ↑ ↓와 후보 클릭·숫자 1~9는 기본적으로 미리보기만 바꿉니다. 비교 기준에서 같은 슬롯의 다른 후보나 원본·파생본을 고를 수 있습니다. 미리보기와 비교는 선정이나 크롭을 저장하지 않습니다.
- 확대창에서 `S`(또는 **가승인**)로 현재 후보를 가승인하고, `U`로 한 단계씩 되돌립니다(잠금 → 가승인 → 미선정). 원클릭 빠른 선별이 필요하면 확대창 하단의 **클릭 시 바로 가승인**을 켜세요(잠긴 슬롯에서는 항상 미리보기만 바뀝니다). 확대창에서 Enter로 표시 중인 후보를 최종 잠금하며, **이미지 가져오기**로 외부 보정 이미지를 바로 후보로 편입할 수 있습니다. Ctrl+클릭은 개별 선택, Shift+클릭은 범위 선택입니다. **선택 가승인 잠금**·**선택 가승인 해제**·**선택 잠금 해제**는 선택한 슬롯에만, **전체 가승인 잠금**은 필터와 무관하게 공방 전체에 적용됩니다.
- `uibeni_review`의 `contact_sheet`에 `limit`·`offset`을 주면 `sheets[].rows[]`와 `next_offset`이 돌아옵니다. 잠그면서 페이지를 넘길 때는 같은 `slot_ids` 목록을 유지하세요. `max_slots_per_sheet`는 시트 한 장의 최대 행 수입니다. `inspect`와 `contact_sheet`는 MCP에서 기본으로 이미지를 함께 반환합니다.
- 활성 후보는 `#1`, 복원 가능한 폐기본은 `X1`부터 시작합니다. 폐기·복원으로 번호가 바뀔 수 있으니 `inspect`의 `candidate_id`와 `decide`의 `locks`에는 시트에서 받은 후보 ID를 씁니다. `lock`에 `locks` 맵과 `require_staged: true`를 함께 보내면 가승인이 하나라도 달라졌을 때 전체 요청이 취소됩니다. `stage_pick`과 `unstage`에서 `require_unlocked: true`로 기존 잠금을 보호할 수 있습니다.
- 큰 공방에서는 `uibeni status .\demo --json --compact --limit 50`으로 나눠 보고 `--changed-only`, `--affected-by`로 변경분과 의존 슬롯을 찾습니다. `uibeni_review`의 `summary`에는 `compact`, `limit`, `offset`, `changed_only`, `affected_by`를 씁니다.

### CLI로 보정본을 넣고 내보내기

앞에서 만든 새 공방에 `.\portrait.png`를 넣어 생성 없이 배포까지 확인하는 예시입니다. 첫 후보를 검토한 뒤 잠그세요.

```powershell
$imported = uibeni ingest .\demo Portrait .\portrait.png --backend external --stage | ConvertFrom-Json
uibeni lock .\demo Portrait ($imported.items[0].candidate_id)
uibeni export .\demo --dry-run
$report = uibeni export .\demo --changed-only | ConvertFrom-Json
$report.items | Select-Object slot_id, abs_path, mime, status
uibeni doctor .\demo --json
```

- 기존 이미지를 보정한다면 `uibeni_review`의 `prepare_edit`로 원본과 참조 경로를 찾습니다. `stage_dir`를 지정하면 별도 사본을 만듭니다. `ingest`의 `parent_candidate_id`(CLI `--parent`)로 계보를 잇습니다. 기준 캔버스가 있을 때 `canvas_fit`은 기본 `cover`(중앙 크롭), `contain`(여백), `none`(원본 크기), `stretch`(비율 변형)를 지원합니다.
- `uibeni lock .\demo --all-staged`는 공방의 가승인 전체를 잠급니다. `uibeni unlock .\demo Portrait`는 잠금을 가승인으로, `uibeni unstage .\demo Portrait`(`--all-staged` 지원)는 가승인을 미선정으로 되돌립니다. 검수 중 앵커를 선정하면 대기하던 생성이 시작될 수 있습니다.

### 백업과 복구

작업을 멈춘 뒤 평문 레시피·참조 파일, `.uibeni/queue.db`(남아 있는 WAL 포함), `.uibeni/candidates/`, `uibeni.lock.yaml`을 함께 보존하세요. 썸네일과 비교 시트는 다시 만들 수 있습니다.

`uncertain`은 전송 결과가 불확실한 작업입니다. 재요청 전에 `uibeni doctor <공방> --json` 또는 `uibeni_plan`의 `doctor`로 미등록 원본과 선정·배포 기록을 대조하세요. 이미 저장된 원본은 `ingest`로 편입할 수 있습니다. `uibeni_batch`의 `recover`는 ComfyUI 작업 ID로 큐와 이력을 확인합니다. `acknowledge_discard: true`는 회수 불가능한 작업을 재전송 없이 실패로 정리할 때만 씁니다. 폐기본, 고아 썸네일, 임시 비교 시트의 정리 범위는 `uibeni gc .\demo --dry-run`으로 확인합니다.

## RisuAI · Uimori 연동

`target` 하나 또는 이름이 붙은 `targets`에 슬롯을 배정합니다. 이미지에는 크롭·리사이즈·메타데이터 제거를 적용하고 WebP·PNG·JPEG로 저장합니다. 배포 기록 `uibeni.lock.yaml`은 기본적으로 **공방 루트**에 남습니다.

| 실행 경로 | 기본 배포 범위 | 범위 변경 |
| --- | --- | --- |
| Studio | 잠금본 | **가승인(staged) 슬롯도 함께 배포하기** 선택 |
| `uibeni export` | 잠금본 | `--include-staged` |
| MCP `uibeni_export` 또는 `uibeni call uibeni_export` | 잠금본과 가승인 | 잠금본만 보낼 때 `include_staged: false` |

이름 붙은 대상 하나를 고를 때는 `--target-name`(MCP `target`), 대상 폴더 경로를 바꿀 때는 `--target`(MCP `target_dir`)을 씁니다. 외부에서 수정했거나 배포 기록에 없는 파일은 `--force`로 다시 인코딩해도 보호됩니다. 명시적 교체는 `--overwrite-external`(`overwrite_external: true`)로 지정합니다.

### RisuAI

[Uifumi](https://github.com/woduseh/Uifumi)로 풀어 둔 공방을 대상으로 삼습니다. 일반 이미지 경로는 `.charx`에서 기본 `assets/other/image`, `.risum`에서 `assets`를 씁니다. 로어북·CBS·온보딩의 참조를 맞춘 뒤 `uifumi pack`으로 제본하고 새 폴더에 `uifumi unpack ... --verify`로 검증합니다. 프롬프트 프리셋(`.risup`)의 홍보 이미지는 별도 쇼케이스 폴더에 배포할 수 있습니다.

### Uimori

실제 배포 결과의 `items[]`에는 `slot_id`, `abs_path`, `output_rel_path`, `asset_stem`, `has_alpha`, `mime` 등이 있습니다. 모의 실행은 파일을 쓰지 않고 `abs_path`도 생략합니다. [Uimori MCP](https://github.com/woduseh/Uimori/blob/main/docs/HELPER-TOOLS.md)의 `resource_save`에는 한 장이면 `action: "asset_upload"`, 여러 장이면 `action: "asset_upload_batch"`와 `items`(1~64개)를 보냅니다.

- **이미지 원본**은 항목마다 `filePath`, `uploadId`, `base64` 중 하나만 지정합니다. `filePath`는 **Uimori 서버가 읽는 경로**입니다. 같은 경로에서 읽을 수 있는 일반 파일이면 `abs_path`를 그대로 씁니다. 원격 서버나 컨테이너가 PC 경로를 읽을 수 없다면 `POST /api/uploads`(`application/octet-stream`)의 `uploadId`나 이미지의 `base64`를 사용합니다.
- **작품·페르소나·모듈**에는 `assetKind: "work-image"`와 `contentId`를 지정합니다. 같은 슬롯의 이미지를 교체하려면 항목의 `assetId`에 기존 이미지 ID를 씁니다. 응답의 `imageId`를 [작품](https://github.com/woduseh/Uimori/blob/main/docs/NARRATIVE.md)의 대표 이미지, 첫 장면 표지, 삽화 외형 참조 등에 연결합니다. WebP는 재인코딩 없이 저장되고 PNG·JPEG는 WebP로 변환됩니다.
- **테마**에는 `assetKind: "theme-asset"`, `themeId`와 `assetName`을 지정하고 응답의 `cssVar`를 씁니다. **삽화 프리셋** 대표 이미지는 `settings_manage`의 `illustration_preset_preview`에 `presetId`와 저장한 `contentId`·`imageId`를 넘깁니다.

`--changed-only`(`changed_only: true`)는 로컬 배포 집계를 유지하고 `items`에서 변경 없는 파일만 뺍니다. 원격 업로드 성공 여부는 추적하지 않습니다. 업로드가 실패했다면 저장한 보고서를 재사용하거나 필터 없이 다시 내보내 경로를 확인하세요.

## MCP 서버 등록

MCP 클라이언트에서 실행 파일을 `uibeni.exe`의 절대 경로로, 인수를 `mcp`로 설정합니다. 아래는 `mcpServers` JSON 형식을 쓰는 클라이언트의 예시입니다. 실행 파일 경로는 설치 위치에 맞추세요.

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

평문 레시피는 에이전트의 파일 도구로 편집합니다. stdio MCP는 `uibeni_env`, `uibeni_plan`, `uibeni_batch`, `uibeni_review`, `uibeni_export`를 제공합니다. `uibeni_export`는 `action` 없이 호출합니다. `uibeni schema <도구> [동작]`으로 입력을 확인하고 `uibeni call <도구> --args -`로 표준 입력의 JSON을 전달할 수 있습니다.

## 개발 및 빌드 (Windows)

프런트엔드는 `web/`(React·TypeScript), Studio는 `src-tauri/`(Tauri v2), 공방·워커는 `crates/uibeni-core/`, CLI와 MCP는 `crates/uibeni-cli/`에 있습니다. [CI](.github/workflows/quality.yml)는 Node.js 24와 Rust(`cargo`, `rustfmt`, `clippy`)를 사용합니다.

```powershell
npm.cmd ci
npm.cmd run verify
```

`verify`는 정적 검사, 웹 테스트·빌드, Rust 포맷·Clippy·테스트를 실행합니다. `npm.cmd run verify:release`는 네이티브 릴리스 빌드까지 합니다. `npm.cmd run install:local`은 검증·릴리스 빌드와 MCP 스모크 테스트를 포함하고 `%LOCALAPPDATA%\Uisuite\bin\`의 두 실행 파일을 설치·교체합니다.

PATH에 `uifumi`가 있으면 `cargo build -p uibeni-cli` 후 `npm.cmd run test:suite`로 임시 공방에서 stdio MCP·분리 워커의 모의 생성과 검수, `.charx`·`.risum` 패킹 왕복, 쇼케이스, Uimori용 WebP 절대경로, 증분 배포와 `doctor`를 검사합니다. 설치본 검사는 `npm.cmd run test:suite -- (Get-Command uibeni.exe).Source`로 실행합니다. 유료 생성이나 실제 작품 업로드는 수행하지 않습니다.
