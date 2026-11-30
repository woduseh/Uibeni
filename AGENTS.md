# Uibeni (우이베니)

NovelAI(V4.5/V5)와 ComfyUI를 연결해 Uimori·Uifumi 챗봇용 캐릭터·감정·상황 에셋 세트를 생성·검수·배포하는 Windows 네이티브 화실이자 CLI·MCP 도구다.

## 목표와 불변 경계

- **평문 공방이 유일한 원본**: `uibeni.yaml`, `profiles/`, `workflows/`, `refs/`를 Git 추적 가능한 평문으로 유지하고, 실행 큐(`.uibeni/queue.db`)·후보·썸네일·임시 시트만 `.uibeni/`에 격리한다.
- **자유 축과 백엔드 네이티브 바인딩**: 임의의 `axes`/`rules`와 `@winner` DAG로 에셋 세트를 선언하고, 중간 번역층 없이 NovelAI·ComfyUI 각 백엔드의 네이티브 스펙에 직접 바인딩한다.
- **기계적 안전망 위의 자유로운 작업**: 유료 Anlas 기본 차단(`max_anlas = 0`), 배치 상한, 중복 과금 방지(`submitting`/`uncertain` 저널링), 사용자 최종 잠금(`locked`) 보호는 코어가 강제한다. 에이전트는 `staged` 선별·리롤·리파인·외부 보정 편입을 자유롭게 조합해 목표 품질을 만든다.
- **단일 역할과 외부 위임**: Uibeni는 에셋 생성 오케스트레이션·비교 선별·경량 후처리(크롭·리사이즈·메타 제거·WebP/PNG 증분 배포)와 봇 카탈로그 출력에 집중한다. 터미널 에뮬레이터·로컬 ML 추론(누끼/업스케일)·수동 브러시 인페인트는 내장하지 않고(필요 시 ComfyUI 워크플로나 외부 편집 브리지로 위임), `.charx`·로어북·CBS 편집은 `uifumi` 영역으로 둔다.
- **시크릿 격리**: API 토큰과 원격 인증은 Windows 자격 증명 관리자(WinCred) 또는 환경변수에만 둔다.

## 릴리스 권한과 자율 병합 게이트

- 버전 변경(`Cargo.toml`·`package.json`), 태그 푸시, GitHub Release 발행, 로컬 설치 바이너리(`%LOCALAPPDATA%\Uisuite\bin\`) 교체는 **재연님의 명시적 지시가 있을 때만** 수행한다.
- 일반 개발 변경은 로컬 검증 통과 후 브랜치 생성 → 커밋 → 푸시 → PR 생성 → `quality` 필수 CI 통과 → 스쿼시 자동 병합(`--delete-branch`)까지 자율적으로 완주한다. (CI 설정·린트 규칙·브랜치 보호·지침 파일 변경은 재연님의 승인을 받는다.)

## 코드 지도 및 검증

- 아키텍처·불변식·소유 모듈 안내는 [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)를 따른다.
- 프론트엔드 검사·테스트·빌드 (네이티브 빌드 전 필수): `npm.cmd run check && npm.cmd run test:web && npm.cmd run build:web`
- Rust 정적 검사·테스트: `cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace`
- 전체 네이티브 릴리스 빌드: `cargo build --workspace --release`
