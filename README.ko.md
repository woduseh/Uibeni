# Uibeni (우이베니)

[English](README.md) · **한국어**

NovelAI(V4.5/V5)와 ComfyUI(Anima·Illustrious/ILXL 등)를 연계해 Uimori·Uifumi 챗봇용 캐릭터·감정·상황 에셋 세트를 대량 자동화·검수·배포하는 Windows 네이티브 화실이자 초경량 CLI·MCP 도구입니다.

- **평문 슬롯 공방(Unpacked-First)**: `uibeni.yaml`과 백엔드 네이티브 프로필(`profiles/`)을 평문으로 관리하고, 실행 큐와 후보 원본만 `.uibeni/` 로컬 캐시에 격리합니다.
- **다중 규칙 슬롯 플래너(DAG)**: `4복장 × 28감정 + 예외 단건 + 대표 아이콘`처럼 복합적인 목표 에셋 세트를 선언하고 `@winner(<slot_id>)` 앵커 의존성과 순환 참조를 정적 검증합니다.
- **3단 깔때기 & 비전 컨택트 시트**: 앵커 확정 → 파생 배치 → 좌측 기준(`REF`) + 번호 후보(`#1..#N`) 비교 시트 합성을 통해 AI 에이전트가 1차 가승인(`staged`)·리롤을 수행하고, 사용자가 Tauri 스튜디오에서 최종 확정(`locked`)합니다.
- **기계적 비용·안전 가드레일**: 확인 토큰 절차 없이 샘플링·검수를 허용하되 유료 Anlas 기본 차단(`max_anlas = 0`), 장수 상한, NovelAI 동시성 1 + 랜덤 지터 딜레이, `submitting`/`uncertain` 저널링으로 중복 과금을 막습니다.
- **경량 코덱 배포 & `uifumi` 단방향 연동**: 프레이밍 크롭·리사이즈·메타데이터 제거·손실/무손실 WebP 인코딩으로 타겟 `uifumi` 봇의 `assets/`에 배포하고, 슬롯 카탈로그와 공방 루트 재현용 `uibeni.lock.yaml`을 자동 기록합니다.

## 주요 구성

- **`crates/uibeni-core`**: 매니페스트 파서, 다중 규칙 슬롯 플래너(DAG), RPC 계약을 제공하는 Rust 핵심 엔진입니다. (상세 설계: [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md))
- **`crates/uibeni-cli` (`uibeni.exe`)**: 터미널 CLI(`init`, `plan`, `call`, `ingest`, `lock`/`unlock`, `auth`), 초경량 6-Tool stdio MCP 서버(`uibeni mcp`), 온디맨드 분리 큐 워커(`uibeni worker`).
- **`src-tauri` (`uibeni-studio.exe`) + `web/`**: Tauri v2와 React 19 + TypeScript 기반 경량 검수·선별 스튜디오(`notify` 실시간 갱신, 슬롯 상태 필터, `1~4`/`Enter`/`R` 키보드 선별, `REF` 나란히 비교 라이트박스, 프레이밍 크롭 조절, 원클릭 WebP 배포).

## CLI 사용법

```powershell
# 새 평문 에셋 공방 폴더 초기화 (기본 0-Anlas nai-v5 | nai-v5-spicy | comfy-anima-ilxl | hybrid | nai-v45)
.\target\release\uibeni.exe init .\my-atelier --name "히나노 화실" --target "..\works\bots\fujimiya-hinano"

# 매니페스트 정적 검증, 슬롯·앵커 DAG·예상 비용 및 컴파일 프롬프트·린트 드라이런
.\target\release\uibeni.exe plan .\my-atelier
.\target\release\uibeni.exe plan .\my-atelier --explain
.\target\release\uibeni.exe plan .\my-atelier --json

# NovelAI Persistent 토큰을 Windows 자격 증명 관리자(WinCred)에 안전 저장/조회
"pst-..." | .\target\release\uibeni.exe auth set-novelai-token --stdin
.\target\release\uibeni.exe auth status

# 사용자 최종 잠금(단건 배지/크롭 또는 가승인 일괄 잠금) 및 해제
.\target\release\uibeni.exe lock .\my-atelier Char_Home_default "#1" --crop 0.0,0.02,1.0,0.687
.\target\release\uibeni.exe lock .\my-atelier --all-staged
.\target\release\uibeni.exe unlock .\my-atelier Char_Home_default

# 외부/나노바나나 보정 이미지를 정식 후보로 편입 (비율 보존 캔버스 정렬 + 선택적 Region Feather Lock)
.\target\release\uibeni.exe ingest .\my-atelier Char_Home_soft .\edited.png --feather 0.25,0.10,0.50,0.34

# MCP 도구를 CLI/스크립트에서 직접 호출 (--args - 로 stdin JSON 전달 가능)
'{"action":"status"}' | .\target\release\uibeni.exe call uibeni_env --args -
```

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
# 1. 프론트엔드 의존성 설치, 정적 검사 및 번들 빌드 (네이티브 빌드 전 선행 필수)
npm.cmd install
npm.cmd run check
npm.cmd run build:web

# 2. Rust 정적 검사, 전체 테스트 및 네이티브 빌드
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --workspace --release
```
