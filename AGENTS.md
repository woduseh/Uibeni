# Uibeni (우이베니)

Uibeni는 NovelAI(V4.5/V5)와 ComfyUI(Anima·Illustrious/ILXL 등)를 연계해 Uimori·Uifumi 챗봇용 캐릭터·감정·상황 에셋 세트를 대량 자동화·검수·배포하는 Windows 네이티브 화실이자 초경량 CLI·MCP 도구다.

## 5대 핵심 설계 원칙

1. **Unpacked-First & 슬롯 중심(Slot-First)**: 불투명한 중앙 모듈 DB를 두지 않는다. 에셋 공방 평문 폴더(`uibeni.yaml`, `profiles/`, `workflows/`, `refs/`)를 유일한 원본으로 삼고, 런타임 큐 저널(`.uibeni/queue.db`, SQLite WAL)과 후보 원본(`.uibeni/candidates/`)만 로컬 숨김 폴더에 격리한다.
2. **다중 규칙 슬롯 플래너 & 백엔드 네이티브 바인딩**: 고정 9종 모듈 체계나 엔진 간 어설픈 프롬프트 자동 번역기를 두지 않는다. 자유 차원(`axes`) 위에 다중 전개 규칙(`rules`: 카르테시안 조합 + 복장별 예외 슬롯 + 단건 아이콘)과 `@winner(<slot_id>)` 의존성 DAG를 선언하고, NovelAI 고유 스펙(`base_caption`, `char_captions`, V4.5 `Precise Reference`, `img2img`) 또는 ComfyUI 임의 노드 경로(`node_id.inputs.field`, `Anima` 자연어 + `ILXL` 태그 듀얼 바인딩, `@image`·`@winner` 자동 업로드)에 직접 바인딩한다.
3. **3단 깔때기(Anchor → Batch → Vision Contact Sheet) & 2단 선별(`staged` / `locked`)**: 기준 앵커 슬롯 확정(`@winner`) → 파생 배치 실행 → Rust 코어의 고속 `REF + 번호 후보` 비교 컨택트 시트 합성으로 멀티모달 에이전트가 1차 가승인(`staged`)·불량 리롤을 수행하고, 사용자가 Tauri 스튜디오에서 최종 확정(`locked`)한다. 에이전트는 `locked` 슬롯을 절대 덮어쓰지 못한다.
4. **기계적 비용·안전 가드레일 & 무토큰 온디맨드 워커**: 확인 토큰(`preview_token`) 왕복 없이 샘플링·비전 검수를 허용하되, 유료 Anlas 기본 차단(`max_anlas = 0` 기본값), 배치 장수 상한, NovelAI 동시성 1 고정 + 랜덤 지터 딜레이, `submitting` 선기록 및 `uncertain` 자동 재제출 금지 규칙을 코어에서 강제한다. MCP는 무토큰 `stdio`(`uibeni.exe mcp`)로 동작하고, 배치 큐는 온디맨드 분리 워커(`uibeni.exe worker`)가 단일 Lease로 끝까지 소화한 뒤 자동 종료한다. 시크릿(NovelAI 토큰·원격 인증)은 Windows 자격 증명 관리자(WinCred) 또는 환경변수에만 둔다.
5. **경량 후처리 & 단방향 `uifumi` 경계**: 내보내기 시 프레이밍 크롭·리사이즈·생성 메타데이터 제거·알파 보존 손실/무손실 WebP 인코딩만 수행해 연결된 `uifumi` 봇 폴더의 `assets/`로 배포하고, 에이전트가 봇 로어북(`<img="...">` 규칙)이나 Uimori 패키지 메타데이터를 동기화할 수 있는 정형화된 슬롯 카탈로그 리포트를 반환한다.

## 명시적 금지 범위

- 내장 터미널(`node-pty`·`xterm.js`), 자동 업데이터, HTTP MCP + Bearer 토큰 래퍼를 두지 않는다.
- 로컬 ONNX 배경 제거(누끼)·업스케일 추론 모델과 스튜디오 내 수동 인페인트 브러시 캔버스를 내장하지 않는다(필요 시 ComfyUI 워크플로 노드로 처리).
- `.charx` 아카이브나 `uifumi` 봇의 마크다운/로어북/CBS 출력식을 직접 수정하지 않는다(`uifumi` MCP 경계 유지).
- 구현을 그대로 복제하는 과잉 테스트 대신 슬롯 플래너 전개·DAG 불변식·큐 상태 전이·비용 가드레일·코덱 계약 검증에 집중한다.

## 문서 및 검증 명령

- 상세 아키텍처·스키마·6-Tool MCP 계약·마일스톤은 [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)를 따른다.
- 프론트엔드 검사 및 빌드 (네이티브 빌드 전 선행 필수): `npm.cmd run check && npm.cmd run build:web`
- Rust 정적 검사 및 테스트: `cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace`
- 전체 네이티브 릴리스 빌드: `cargo build --workspace --release`
