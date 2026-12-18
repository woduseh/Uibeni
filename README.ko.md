# Uibeni (우이베니)

[English](README.md) · **한국어**

NovelAI(V4.5/V5)와 ComfyUI(Anima·Illustrious/ILXL 등)를 연계해 Uimori·Uifumi 챗봇용 캐릭터·감정·상황 에셋 세트를 대량 자동화·검수·배포하는 Windows 네이티브 화실이자 초경량 CLI·MCP 도구입니다.

- **평문 슬롯 공방(Unpacked-First)**: `uibeni.yaml`과 백엔드 네이티브 프로필(`profiles/`)을 평문으로 관리하고, 실행 큐·선정 이력·후보 원본은 `.uibeni/`에 보관합니다.
- **다중 규칙 슬롯 플래너(DAG)**: `4복장 × 28감정 + 예외 단건 + 대표 아이콘`처럼 복합적인 목표 에셋 세트를 선언하고 `@winner(<slot_id>)` 앵커 의존성과 순환 참조를 정적 검증합니다.
- **3단 깔때기 & 에이전트 자율 검수·확정**: 앵커 확정 → 파생 배치 → 좌측 기준(`REF`) + 번호 후보(`#1..#N`) 다중 페이지 메가 시트를 통해 AI 에이전트가 가승인(`staged`)·최종 확정(`locked`)·잠금 해제(`unlock`)·선정 초기화(`unstage`)·단건 원본 검사(`inspect`)·크롭 설정/해제(`crops: { slot: null }`)·캐시 정리(`gc`)·리롤·다단계 외부 편집 편입(`prepare_edit` → `ingest`)까지 셸 우회 없이 주도하고, 필요할 때 Tauri 스튜디오 UI에서 언제든 함께 검수·조정할 수 있습니다.
- **신뢰 중심 실행 & 기계적 저널링**: 프론티어 에이전트를 신뢰해 인위적 장수·예산 차단 없이 모든 크기의 배치를 허용하고(`uibeni_plan(init/doctor)`·`uibeni_env(target="uimori")`·`uibeni_batch(status, limit)`·`params_override(model, effort)` 지원; 기본 `nai-v5` 스타터는 0 Anlas, 선택적 `max_anlas`·`max_images` 가드는 지정 시에만 강제), NovelAI 동시성 1 + 지터 딜레이·429 자동 백오프 재시도와 `submitting`/`uncertain` 저널링으로 중복 과금과 전송 중 입력 변조를 막습니다.
- **경량 코덱 배포 & `uifumi`·Uimori v0.63 네이티브 직결**: 프레이밍 크롭·리사이즈·메타데이터 제거·손실/무손실 WebP/PNG 인코딩으로 타겟 `uifumi` 봇이나 Uimori 네이티브 작품(`work.yaml` / `visuals.yaml` / `assets.yaml`)의 임의 상대 이미지 경로에 배포하거나, 로컬 `target` 없이도 `stage_uimori_uploads=true`로 Uimori v0.63 `/api/uploads`에 직송해 `uimori_upload_id`를 바로 받을 수 있습니다. `uimori_visual_assets`(`NativeVisualAsset`)·`theme_asset_name`/`theme_css_var`·`{{img::...}}` 큐·`has_alpha`·`referenceCrop`·최대 1000엔티티 `uimori_entity_projections`(`illustration` + `storyUi.assetAliases`)·`uibeni.lock.yaml`을 반환합니다.

## 주요 구성

- **`crates/uibeni-core`**: 매니페스트 파서, 다중 규칙 슬롯 플래너(DAG), RPC 계약을 제공하는 Rust 핵심 엔진입니다.
- **`crates/uibeni-cli` (`uibeni.exe`)**: 터미널 CLI(`init`, `plan`, `status`, `call`, `ingest`, `lock`/`unlock`, `auth`), 초경량 6-Tool stdio MCP 서버(`uibeni mcp`), 온디맨드 분리 큐 워커(`uibeni worker`).
- **`src-tauri` (`uibeni-studio.exe`) + `web/`**: Tauri v2와 React 19 + TypeScript 기반 경량 검수·선별 스튜디오(`notify` 실시간 갱신, 슬롯 상태 필터, `1~4`/`Enter`/`R` 키보드 선별, `REF` 나란히 비교 라이트박스, 프레이밍 크롭 조절, 원클릭 WebP 배포).

## CLI 사용법

```powershell
# 새 평문 에셋 공방 폴더 초기화 (기본 0-Anlas nai-v5 | nai-v5-spicy | comfy-anima-ilxl | hybrid | nai-v45)
.\target\release\uibeni.exe init .\my-atelier --name "히나노 화실" --target "..\works\bots\fujimiya-hinano"

# 매니페스트 정적 검증, 슬롯·앵커 DAG·예상 비용 및 컴파일 프롬프트·린트 드라이런
.\target\release\uibeni.exe plan .\my-atelier
.\target\release\uibeni.exe plan .\my-atelier --explain --slot Char_Home_Default
.\target\release\uibeni.exe status .\my-atelier

# NovelAI Persistent 토큰을 Windows 자격 증명 관리자(WinCred)에 안전 저장/조회
"pst-..." | .\target\release\uibeni.exe auth set-novelai-token --stdin
.\target\release\uibeni.exe auth status

# 사용자 최종 잠금(단건 배지/크롭 또는 가승인 일괄 잠금) 및 해제
.\target\release\uibeni.exe lock .\my-atelier Char_Home_default "#1" --crop 0.0,0.02,1.0,0.687
.\target\release\uibeni.exe lock .\my-atelier --all-staged
.\target\release\uibeni.exe unlock .\my-atelier Char_Home_default

# 외부/나노바나나 보정 이미지를 정식 후보로 편입 (자동 캔버스 정렬 + 선택적 Region Feather Lock)
.\target\release\uibeni.exe ingest .\my-atelier Char_Home_soft .\edited.png --feather 0.25,0.10,0.50,0.34

# MCP 도구를 CLI/스크립트에서 직접 호출 (--args - 로 stdin JSON 전달 가능)
'{"action":"status"}' | .\target\release\uibeni.exe call uibeni_env --args -
```

## 공방 보존과 검수

- 백업할 때는 작업을 멈춘 뒤 평문 레시피·참조 파일과 함께 `.uibeni/queue.db`(남아 있는 WAL 포함), `.uibeni/candidates/`, `uibeni.lock.yaml`을 보존하세요. 썸네일과 비교 시트는 다시 만들 수 있습니다.
- `uibeni doctor <공방> --json`으로 원본과 배포 해시, 선정 기록, DB에 등록되지 않은 원본을 대조합니다. 미등록 원본은 이미 응답을 받은 결과일 수 있습니다. 재생성 전에 파일을 확인하고 `ingest`로 편입하세요.
- 조회와 모의 배포는 DB를 이전하지 않습니다. 첫 쓰기에서 기존 이력을 보존하며 v6으로 이전합니다. 대상이 불분명한 옛 배포 기록은 자동 삭제나 덮어쓰기 근거로 사용하지 않습니다.
- 등록 후 생성 입력이나 예상 비용이 달라지면 해당 요청은 전송하지 않습니다. 앵커는 선정 시점에 연결하며, 입력 해시가 없는 예전 작업에도 예상 비용 증가 차단이 적용됩니다. 일시정지 중 등록한 작업은 재개할 때 실행됩니다.
- Studio는 마지막 배포 기록과 현재 선정·크롭·출력 설정을 비교합니다. 실물 파일은 배포 및 `doctor`에서 검사합니다. 이전 기록에 해시가 없으면 재인코딩한 결과와 일치하는 파일만 인계하며 기본값에서는 `--force`도 외부 변경을 보호합니다(명시적으로 덮어써야 할 때는 `overwrite_external: true` / `--overwrite-external` 사용). `cast.yaml`이 있는 작품이나 Uimori 네이티브 작품 워크스페이스(`work.yaml`, `visuals.yaml`, `assets.yaml`, `.uimori-native-link.json`)에서는 WebP/PNG 이미지 에셋을 정상 배포하되 레거시 `illustration-profiles.json`을 덮어쓰거나 생성하지 않으며, `doctor`에서도 해당 레거시 프로필 해시 검사를 건너뜁니다.
- 큰 공방에서는 `uibeni_review`의 `summary`에 `compact: true`와 `limit`을 지정하고 `next_offset`을 다음 요청의 `offset`으로 전달하세요. `changed_only`는 변경된 선정·배포 입력과 실제 앵커 변경을, `affected_by`는 해당 앵커에 직간접으로 의존하는 슬롯을 찾습니다. 예전 후보에서 `anchor_changed: null`은 비교 기록이 없다는 의미입니다.

## MCP 서버 등록 (Antigravity / Claude Code / Codex)

평문 레시피 읽기·쓰기는 에이전트의 기본 파일 도구에 맡기고, stdio MCP로는 6개 도메인 도구(`uibeni_env`, `uibeni_plan`, `uibeni_batch`, `uibeni_review`, `uibeni_export`, `danbooru_tag`)만 제공합니다.

```json
{
  "mcpServers": {
    "uibeni": {
      "command": "C:\\path\\to\\uibeni.exe",
      "args": ["mcp"]
    }
  }
}
```

## 개발 및 빌드 (Windows)

**준비물**: Windows, Node.js(npm), Rust 툴체인(`cargo`)

```powershell
# 1. 프론트엔드 의존성 설치
npm.cmd install

# 2. 전체 정적 검사·테스트·웹 빌드 일괄 검증 (네이티브 릴리스 빌드 포함 시 verify:release)
npm.cmd run verify
npm.cmd run verify:release
```

같은 상위 폴더에 의존성을 설치한 `uimori`와 PATH의 `uifumi`가 있으면 `cargo build -p uibeni-cli` 후 `npm.cmd run test:suite`로 임시 공방의 배포·CHARX 왕복·외형 검증과 네이티브 작품(`work.yaml`) 배포·`doctor` 검증을 실행할 수 있습니다.
