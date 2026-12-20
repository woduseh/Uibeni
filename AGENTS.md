# Uibeni (우이베니)

NovelAI(V4.5/V5+)와 ComfyUI 네이티브 스펙에 직결해 RisuAI·Uimori 작품 에셋을 생성·검수·배포하는 Windows 네이티브 Rust + Tauri v2 화실·CLI·MCP 도구다.

- **설계 방향**: 중간 번역층이나 숨은 마법·과잉 가드레일을 두지 않고 평문 공방과 백엔드 네이티브 스펙을 투명하게 열어, 에이전트와 사용자가 최소 마찰로 자유롭게 실험·검수·배포할 수 있게 유지한다.
- **자율 완주**: 일반 개발 변경은 `npm.cmd run verify` 통과 후 브랜치 → 커밋 → 푸시 → PR → `quality` CI 통과 → 스쿼시 자동 병합(`--delete-branch`)까지 자율 완주한다. 버전 릴리스(`scripts/release.ps1`)와 로컬 설치 바이너리(`%LOCALAPPDATA%\Uisuite\bin\`, `npm.cmd run install:local`) 교체도 빌드·테스트·MCP 스모크 검증 통과를 전제로 요청되거나 작업 흐름상 자연스러우면 `release-suite` 절차로 자율 완주한다.
- **사전 승인 경계**: CI 게이트(`.github/workflows/quality.yml`)·린트 규칙(`biome.json`, `clippy.toml`)·브랜치 보호를 약화하거나 우회하는 변경과 복구 불가능한 파괴 작업은 사전 승인을 받는다.
