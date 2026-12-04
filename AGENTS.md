# Uibeni (우이베니)

NovelAI(V4.5/V5)와 ComfyUI로 Uimori·Uifumi 챗봇용 캐릭터 에셋을 생성·검수·배포하는 Windows 네이티브 Rust + Tauri v2 화실·CLI·MCP 도구다.

## 제품 경계

- 중간 프롬프트·모델 번역층 없이 NovelAI·ComfyUI 네이티브 스펙에 직결하며, 터미널 에뮬레이터·로컬 ML 추론(누끼/업스케일)·수동 브러시 인페인트·`.charx`/로어북/CBS 편집(`uifumi` 영역)은 내장하지 않는다.

## 릴리스 권한과 자율 병합 게이트

- 버전 변경(`Cargo.toml`·`package.json`), 태그 푸시, GitHub Release 발행, `%LOCALAPPDATA%\Uisuite\bin\` 교체는 **재연님의 명시적 지시가 있을 때만** 수행한다.
- 일반 개발 변경은 `npm.cmd run verify` 통과 후 브랜치 생성 → 커밋 → 푸시 → PR → `quality` CI 통과 → 스쿼시 자동 병합(`--delete-branch`)까지 자율 완주한다. (CI 설정·린트 규칙·브랜치 보호·지침 파일 변경은 재연님의 승인을 받는다.)
