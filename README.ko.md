# Uibeni (우이베니)

[English](README.md) · **한국어**

NovelAI(V4.5/V5+)와 ComfyUI(Anima·Illustrious/ILXL 등)에 네이티브 직결해 RisuAI(`.charx`·`.risum`·`.risup`·아카라이브 쇼케이스 키트)와 Uimori 네이티브 작품용 캐릭터·감정·상황 에셋을 생성·검수·배포하는 Windows 네이티브 Rust + Tauri v2 화실이자 초경량 5-Tool CLI·MCP 도구입니다.

- **평문 슬롯 공방 & 멀티 타겟 배포**: `uibeni.yaml`과 백엔드 네이티브 프로필(`profiles/`)·워크플로(`workflows/`)를 평문으로 관리하고, 실행 큐·후보 원본은 `.uibeni/`에 격리합니다. 단일 `target:`은 물론 이름 붙은 `targets:` 맵으로 언팩된 `.charx` 봇 폴더·`.risum` 모듈 폴더·쇼케이스 폴더에 WebP·PNG·JPEG(한국어·공백 파일명 포함)로 동시 증분 배포하며, 내부 일관성 고정용 `role: reference`(`export: false`) 앵커 슬롯을 지원합니다.
- **다중 규칙 슬롯 플래너(DAG) & 인라인 파라미터**: 복장×감정 매트릭스, 다중 1D 축(배경·단독 CG·스탠딩), 단건 슬롯과 `@winner(<slot_id>)` 의존성을 정적 검증하고, 규칙·예외·슬롯 단위의 인라인 `params:` 오버라이드와 프롬프트·바인딩 드라이런(`uibeni plan --explain`)을 제공합니다.
- **창작 에이전트 자율성 & 열린 패스스루**: NovelAI `extra_params` 열린 패스스루(`null` 지정 시 기본 키 제거, V5+ 전방 호환), 파일 수정 없는 일회성 `vars_override`·`bindings_override` 실험, 기본 1턴 인라인 이미지 비교 시트(`contact_sheet`·`inspect`), 비율 왜곡 없는 외부 보정 편입(`prepare_edit` → `ingest`, 기본 `canvas_fit: cover`)까지 에이전트가 셸 우회나 인위적 장수 제약 없이 주도합니다. 기본 `nai-v5` 스타터는 0 Anlas이며 `max_anlas`·`max_images`는 지정 시에만 상한 가드로 작동합니다.
- **단일 SQLite WAL 동기화 스튜디오**: 별도 로컬 HTTP/SSE 포트나 이중 진행률 파일 없이 SQLite WAL `notify` 감시와 `StudioSnapshot` 단일 경로로 CLI·MCP·Tauri 스튜디오가 실시간 동기화되며, 2D 매트릭스와 다중 1D 축 섹션 그룹 보드·`REF`/와이프/어니언 비교 라이트박스·프레이밍 크롭을 지원합니다.

## 주요 구성

- **`crates/uibeni-core`**: 매니페스트·멀티 타겟 플래너(DAG), NovelAI·ComfyUI 네이티브 실행 워커, 증분 배포 코덱, 단일 태그드 커맨드·RPC 엔진.
- **`crates/uibeni-cli` (`uibeni.exe`)**: 터미널 CLI(`init`, `plan`, `status`, `doctor`, `export`, `call`, `ingest`, `lock`/`unlock`, `gc`, `auth`), 5-Tool stdio MCP 서버(`uibeni mcp`), 분리 큐 워커(`uibeni worker`).
- **`src-tauri` (`uibeni-studio.exe`) + `web/`**: Tauri v2 + React 19 + TypeScript 검수·선별 스튜디오.

## CLI 사용법

```powershell
# 새 평문 에셋 공방 폴더 초기화 (프리셋: 기본 0-Anlas nai-v5 | comfyui)
.\target\release\uibeni.exe init .\my-atelier --name "히나노 화실" --target "..\works\bots\fujimiya-hinano"

# 매니페스트 정적 검증, 슬롯·앵커 DAG·예상 비용 및 컴파일 프롬프트·린트 드라이런
.\target\release\uibeni.exe plan .\my-atelier
.\target\release\uibeni.exe plan .\my-atelier --explain --slot Char_Home_Default
.\target\release\uibeni.exe status .\my-atelier

# NovelAI Persistent 토큰을 Windows 자격 증명 관리자(WinCred)에 안전 저장/조회
"pst-..." | .\target\release\uibeni.exe auth set-novelai-token --stdin
.\target\release\uibeni.exe auth status

# 사용자 최종 잠금(단건 배지/크롭 또는 가승인 일괄 잠금) 및 해제
.\target\release\uibeni.exe lock .\my-atelier Char_Home_Default "#1" --crop 0.0,0.02,1.0,0.687
.\target\release\uibeni.exe lock .\my-atelier --all-staged
.\target\release\uibeni.exe unlock .\my-atelier Char_Home_Default

# 외부/나노바나나 보정 이미지를 정식 후보로 편입 (기본 cover 중앙 크롭·리사이즈 | contain | none | stretch)
.\target\release\uibeni.exe ingest .\my-atelier Char_Home_Default .\edited.png --canvas-fit cover --stage

# 단일 타겟 또는 멀티 타겟 중 특정 타겟(--target-name) 증분 배포
.\target\release\uibeni.exe export .\my-atelier --include-staged
.\target\release\uibeni.exe export .\my-atelier --target-name showcase --include-staged

# MCP 도구를 CLI/스크립트에서 직접 호출 (--args - 로 stdin JSON 전달 가능)
'{"action":"status"}' | .\target\release\uibeni.exe call uibeni_env --args -
```

## 공방 보존과 검수

- 백업할 때는 작업을 멈춘 뒤 평문 레시피·참조 파일과 함께 `.uibeni/queue.db`(남아 있는 WAL 포함), `.uibeni/candidates/`, `uibeni.lock.yaml`을 보존하세요. 썸네일과 비교 시트는 다시 만들 수 있습니다.
- `uibeni doctor <공방> --json`(또는 `uibeni_plan(action="doctor")`)으로 원본과 배포 해시, 선정 기록, 미등록 원본을 대조합니다. 미등록 원본은 이미 응답을 받은 결과일 수 있으니 재생성 전에 확인 후 `ingest`로 편입하세요.
- 등록 후 생성 입력이나 예상 비용이 달라지면 해당 요청은 전송하지 않으며, NovelAI 동시성 1 지터 페이싱·HTTP 429 백오프 재시도·`submitting`/`uncertain` 저널링으로 중복 과금을 방지합니다.
- 배포 레저는 외부에서 직접 수정한 타겟 파일을 `--force`에서도 기본 보호합니다(명시적 교체가 필요할 때만 `overwrite_external: true` / `--overwrite-external` 사용).
- 큰 공방에서는 `uibeni_review(action="summary", compact=true, limit=50)`와 `changed_only`·`affected_by` 필터, `uibeni_batch(action="status", status="active", limit=20)`으로 컨텍스트를 가볍게 유지할 수 있습니다.

## MCP 서버 등록 (Antigravity / Claude Code / Codex)

평문 레시피 읽기·쓰기는 에이전트의 기본 파일 도구에 맡기고, stdio MCP로는 5개 도메인 도구(`uibeni_env`, `uibeni_plan`, `uibeni_batch`, `uibeni_review`, `uibeni_export`)만 제공합니다.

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
# 1. 프런트엔드 의존성 설치
npm.cmd install

# 2. 전체 정적 검사·테스트·웹 빌드 일괄 검증 (네이티브 릴리스 빌드 포함 시 verify:release)
npm.cmd run verify
npm.cmd run verify:release
```

PATH에 `uifumi`가 있으면 `cargo build -p uibeni-cli` 후 `npm.cmd run test:suite`로 멀티 타겟(`.charx` 봇 폴더·쇼케이스 폴더)·내부 전용 `role: reference`·한국어/PNG/JPEG/WebP 배포 및 CHARX 왕복과 네이티브 작품(`work.yaml`) 배포·`doctor` 검증을 실행할 수 있습니다.
