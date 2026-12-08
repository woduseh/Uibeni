# Uibeni (우이베니)

NovelAI(V4.5/V5)와 ComfyUI로 Uimori·Uifumi 챗봇용 캐릭터 에셋을 생성·검수·배포하는 Windows 네이티브 Rust + Tauri v2 화실·CLI·MCP 도구다.

## 제품 경계

- 중간 프롬프트·모델 번역층 없이 NovelAI·ComfyUI 네이티브 스펙에 직결하며, 터미널 에뮬레이터·로컬 ML 추론(누끼/업스케일)·수동 브러시 인페인트·`.charx`/로어북/CBS 편집(`uifumi` 영역)은 내장하지 않는다.

## 개발 · 릴리스 자율 완주

- 일반 개발 변경은 `npm.cmd run verify` 통과 후 브랜치 → 커밋 → 푸시 → PR → `quality` CI 통과 → 스쿼시 자동 병합(`--delete-branch`)까지 자율 완주한다.
- 버전 릴리스(`scripts/release.ps1`)와 로컬 설치 바이너리(`%LOCALAPPDATA%\Uisuite\bin\`, `npm.cmd run install:local`) 교체도 빌드·테스트·MCP 스모크 검증 통과를 전제로 작업 목표상 자연스럽거나 요청된 경우 `release-suite` 절차에 따라 자율 완주한다.
- CI 게이트(`.github/workflows/quality.yml`), 린트 규칙(`biome.json`), 브랜치 보호 약화 및 복구 불가능한 파괴 작업은 사전 승인을 받는다.
