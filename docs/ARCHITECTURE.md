# Uibeni (우이베니) 아키텍처 및 도메인 계약

이 문서는 코드만으로 드러나지 않는 **핵심 불변식, 비자명한 제약 사유, 모듈 소유 경로, 외부 경계**를 기록한다. 세부 타입·필드 스키마와 시작 예시는 정의 파일(`manifest.rs`, `profile/`, `mcp.rs`, `lib.rs`)을 단일 원본으로 삼는다.

---

## 1. 크레이트 및 모듈 소유 지도

- **`crates/uibeni-core/`**: CLI·MCP·워커·Tauri 스튜디오가 공유하는 유일한 도메인 엔진.
  - `manifest.rs` · `planner.rs` · `presets.rs`: `uibeni.yaml` 파싱(YAML 1.2 strict booleans, `deny_unknown_fields` + 명시적 `meta:` 확장 영역), 내장 감정·에치(`spicy`)·복장상태·프레이밍 프리셋 확장, 5부위 복장 가시성 선택(`@visible_outfit`), 자유 비정형 슬롯(`slots:`) 및 다중 규칙 슬롯 전개·`@winner` DAG 검증.
  - `profile/` (`mod.rs`, `prompt.rs`, `novelai.rs`, `comfyui.rs`): NovelAI/ComfyUI 네이티브 프로필(`deny_unknown_fields`), `extends` 상속 병합, NovelAI `::` 가중치 블록 안전 파서, 양 백엔드(NovelAI + ComfyUI 샘플러 `positive`→`negative` 연결 쌍) 인라인 음수 태그 소거(`-tag`), 오프라인 프롬프트 린트(`DANBOORU_TAG_FORMAT`·`UNKNOWN_DANBOORU_TAG`·`CONFLICTING_PROMPT_TAG`), 선택적 다중 캐릭터 슬롯(`optional`), ComfyUI UI 그래프 JSON → API JSON 자동 컴파일러.
  - `novelai.rs` · `comfyui.rs` · `meta.rs`: 백엔드 HTTP/WebSocket 클라이언트(레인별 HTTP `Agent` Keep-Alive 재사용), V4.5/V5 Precise Reference 비파괴 입력 `crop`·캔버스/버킷 정규화 및 V5 multipart 전송(`director_reference_images_cached`), PNG 청크(`tEXt`/`zTXt`/`iTXt`)·EXIF `UserComment`·NovelAI 알파 `stealth_pngcomp`/`stealth_pnginfo` 메타데이터 역추출(`profile/prompt.rs` 파서 공유), `/upload/image` 캐싱, `/object_info/{class}` 선택 조회 + TTL 캐시, ComfyUI WS 바이너리 latent 프리뷰 파싱.
  - `store/` (`mod.rs`, `jobs.rs`, `curation.rs`, `lease.rs`) · `worker.rs` · `live_stream.rs`: SQLite WAL(v4, `PRAGMA user_version = 4`, `jobs.auto_stage` 지원) 큐·후보·선별·`export_ledger`·`upload_cache` 저장소(읽기 전용 경로 분리, 전 쓰기 `BEGIN IMMEDIATE`, 양방향 `waiting_anchor`↔`queued` 의존성 정합화, 단조 `studio_rev` O(1) 지문, 후보 `dhash`/`sharpness`/Provenance `recipe_json`·계보 저장), 영속 멀티-레인 Lease 워커(`WorkspaceCacheEntry` 공유·제출 직전 `ANCHOR_NOT_READY` 강등 가드), 로컬 루프백 SSE 이벤트 스트림(`LiveEventServer`, 토큰 인증).
  - `cache.rs` · `paths.rs` · `ts_bindings.rs`: 매니페스트/프로필/워크플로/읽기 전용 DB 및 `RuntimeConfig` 상주 캐시(스튜디오·워커·MCP 공용), Windows `\\?\` 경로 정규화 단일 모듈(`paths.rs`), `ts-rs` 기반 Rust↔TS 타입 동기화(`web/generated/types.ts`).
  - `sheet.rs` · `imgops.rs`: 360px 콘텐츠 주소 썸네일(`.uibeni/thumbs/`), `thread_local` SIMD 리사이저 + 단일 패스 썸네일·`dhash`·`sharpness` 계산, 단건/메가 컨택트 시트(`inspect_roi`, DB 캐시 기반 `SAME?`/`BLUR?` 힌트).
  - `ingest.rs`: 외부/나노바나나 편집 준비(`prepare_edit`: 읽기 전용 오픈·미가승인 슬롯 최신 비폐기 후보 폴백)·편입(`ingest`), 잠금 사전 검증 + 배치 병렬화, 1-hop 계보 가드, 영역 페더링 합성(`Region Feather Lock` + Reinhard 링 색감 전이).
  - `export.rs`: 크롭·리사이즈(불투명 RGB 직통 경로)·메타데이터 제거·알파 보존 WebP/PNG 증분 배포, 고아 정리, 공방 루트 재현용 `uibeni.lock.yaml`(타임스탬프 없는 결정적 YAML; 계획 슬롯 중 `target_bot_dir`에 실파일이 남은 배포본 프로비넌스를 부분 배포·임시 잠금 해제 재배포에서도 보존) 자동 기록, `uifumi_lorebook_block` 카탈로그 및 우이모리 실시간 삽화 엔진 호환 `illustration-profiles.json`(5부위 의상 `outer`+`top` 병합 포함) 자동 내보내기.
  - `service/` (`mod.rs`, `commands.rs`, `plan.rs`, `batch.rs`, `review.rs`, `studio.rs`) · `rpc.rs` · `config.rs` · `danbooru.rs` · `lib.rs`: 유스케이스 진입점(`explain` 드라이런 컴파일, 바인딩 적용 후 ComfyUI `preflight`, `auto_stage`, `unreject` `X1`/`#n` 배지 해석, `has_unreviewed_refine` 스튜디오 힌트, 액션별 `deny_unknown_fields` 태그 command enum), 스튜디오 RPC, Windows 파일 잠금 백오프 원자 쓰기(`write_atomic`), WinCred/환경변수 시크릿, 오프라인 Danbooru 사전(균형 괄호·소수점 가중치·이스케이프 언래핑 및 다중 가중치 블록 원자 태그 린트), 공방 초기화 프리셋(기본 0-Anlas `nai-v5`).
- **`crates/uibeni-cli/` (`uibeni.exe`)**:
  - `main.rs`: `init` (기본 0-Anlas `nai-v5`, `--from-image` 메타데이터 부트스트랩 포함), `inspect-meta`, `plan` (`--preflight`, `--explain`, `--slot`), `status` (읽기 전용 큐·워커·슬롯 선별 요약), `export` (`--no-lockfile`), `call`, `worker`, `auth`, `lock`/`unlock`, `ingest`, `gc`, `mcp` 서브커맨드.
  - `mcp.rs`: 무토큰 stdio JSON-RPC MCP 서버(세션 단위 `RuntimeConfigCache` + `AtelierCache` 보유, 액션별 엄격 역직렬화, `SERVER_INSTRUCTIONS` + 6-Tool 스키마 정의의 단일 원본 및 `commands.rs`와의 기계적 계약 동기화 테스트 포함).
- **`src-tauri/` (`uibeni-studio.exe`) + `web/`**:
  - 프롬프트 저작기가 아닌 **시각 비교·선별·크롭·실시간 프리뷰/큐 모니터·원클릭 배포** 전용 Tauri v2 + React 19 스튜디오(`TauriStudioClient` 단일 경로, 오프라인 Pretendard 번들링, Vitest 회귀 테스트).
  - `src-tauri/src/lib.rs`는 `StudioState`에 `AtelierCache`를 상주시키고, 누락 썸네일을 백그라운드 병렬 생성해 `atelier:thumbs-ready`로 패치하며, `studio_db_fingerprint` + 자가 발신 `studio_rev` 억제로 중복 리로드를 막고, 워커 SSE 브리지로 `atelier:progress`·`atelier:preview`·`atelier:job`을 실시간 중계한다.

---

## 2. 에셋 공방(Workspace) 경계

Git 추적 대상 **평문 레시피**와 로컬 전용 **런타임 격리 영역(`.uibeni/`)**을 분리한다.

```text
<atelier-dir>/
├── uibeni.yaml        # 타겟 봇 경로, 캐릭터·자유 축(axes), 다중 규칙(rules), 기본/리파인 프로필
├── uibeni.lock.yaml   # 배포 시 자동 기록되는 결정적 시드·크롭·해시·레시피 락파일 (Git 추적 가능)
├── profiles/*.yaml    # 백엔드 네이티브 렌더·리파인 프로필 (extends 상속 지원)
├── workflows/*.json   # ComfyUI API JSON 또는 v0.3+ UI 그래프 JSON (실행 직전 자동 컴파일)
├── refs/              # 캐릭터 마스터 기준 원화·외형 시트
├── .gitignore         # .uibeni/ 제외
└── .uibeni/           # 로컬 전용 런타임 영역
    ├── queue.db       # SQLite WAL(v4): jobs(auto_stage 포함), candidates(dhash/sharpness/provenance), selections, worker_lease(SSE), export_ledger, upload_cache
    ├── candidates/    # <slot_id>/<candidate_id>.png (생성 메타 보존 원본)
    ├── thumbs/        # <sha16>_360.webp (스튜디오·시트용 콘텐츠 주소 썸네일)
    ├── sheets/        # 비전 검수용 임시 컨택트 시트 (uibeni gc 정리 대상)
    └── progress.json  # ComfyUI WebSocket 실시간 스텝 진행률 (워커 종료 시 삭제)
```

---

## 3. 슬롯 플래너 · 프로필 · 백엔드 불변식

### 매니페스트와 DAG (`manifest.rs`, `planner.rs`)
- **YAML 1.2 strict booleans**: `serde_saphyr`로 `true`/`false`만 불리언으로 해석하므로, 따옴표 없는 `y: 0.5`나 축 ID `on`/`off`/`no`가 불리언으로 오염되지 않는다.
- **자기 참조 자동 생략**: `vars`의 `@winner(X)`가 자기 슬롯 ID와 같으면 변수를 비우고 의존성에서 제외한다. 별도 규칙을 쪼개지 않고 `default`는 depth 0 앵커, 나머지는 depth 1 파생 슬롯으로 전개된다.
- **정적 DAG·예외 검증**: 미존재 `@winner`는 `UnknownDependency`, 순환 참조는 `DependencyCycle`로 차단한다. 규칙은 `exclude_combos`와 조건부 `overrides`(`when` 일치 시 `profile`·`refine_profile`·`vars`·`output_template`·`export_format`·`max_dimension` 덮어쓰기)를 지원한다.

### 프로필과 백엔드 바인딩 (`profile/`, `novelai.rs`, `comfyui.rs`)
- **프로필 상속(`extends`)**: 순환 상속을 차단하며, ComfyUI `bindings`는 키 단위로 병합하고 `null`로 부모 바인딩을 제거한다.
- **이미지·시드 토큰**: `@image(<rel_path>)`, `@winner(<slot_id>)`, `@candidate`(또는 `@parent`, `uibeni_batch(action="refine")`의 `staged` 초안 전달용), `@seed` / `@seed+N`.
- **NovelAI 비용·품질 경계**:
  - `steps > 28` 또는 `width * height > 1024 * 1024`는 유료 Anlas 차감 대상으로 판정한다.
  - Precise Reference는 V4.5(`nai-diffusion-4-5-*`, 3종 레터박스 캔버스, `strength` `0..=1`)와 V5(`nai-diffusion-5-full`/`curated`, 97종 버킷 센터크롭·알파 보존·`multipart/form-data` `director_reference_images_cached`, `strength` `0..=5`, `outfit`→`costume` 및 `prefer_same_outfit` 매핑)를 지원한다. Opus 무료 범위에서도 참조 1장당 `+5 Anlas`가 추가되며, V4.5는 강도 `0.9+`에서 표정이 굳으므로 기본 `0.65`를 권장한다.
  - V5는 무료 조건에서도 별도 Opus V5 사용량 게이지를 소모하므로 `uibeni_env(action="status")`로 확인한다.
- **ComfyUI 네이티브 실행**:
  - UI 그래프 JSON(`nodes`/`links`)은 `Note`/`MarkdownNote`/`mode == 2`를 제외하고 `Reroute`·`mode == 4` Bypass를 직결하며 `seed`/`noise_seed` 뒤 `control_after_generate` 위젯을 보정해 API 포맷으로 컴파일한다.
  - 바인딩과 `output_node`는 숫자 ID와 `@title(<노드 제목>)` 모두 지원한다.
  - `batch_size_binding`을 지정하면 `samples_per_slot > 1`을 단일 프롬프트로 묶어 실행하고 반환된 모든 이미지를 개별 후보로 원자 저장한다.
  - `/ws?clientId=...`로 실시간 진행률(`.uibeni/progress.json`)과 완료를 수신하며, WS 미지원 시 `/history` 폴링으로 자동 폴백한다.

---

## 4. 큐 상태 머신 · 멀티-레인 워커 · 안전 가드레일

```text
queued ──▶ waiting_anchor (선행 @winner 미확정)
  │
  ▼ (HTTP 전송 직전 트랜잭션 선기록)
  ├─ ComfyUI: submitting ──▶ running (prompt_id 수신 후 완료 대기)
  └─ NovelAI: running (단일 트랜잭션 송신 전이; 429 동시성 락 거절 시 queued 복귀 후 지터 백오프 최대 3회 재시도)
                 ├──▶ completed (이미지 검증·저장 커밋)
                 ├──▶ failed (거절·노드 오류·전송 전 실패)
                 ├──▶ cancelled (취소)
                 └──▶ uncertain (전송 후 타임아웃·연결 끊김·5xx·비정상 종료: 자동 재제출 금지)
```

- **중복 과금 차단**: 전송 직전에 `submitting`(ComfyUI) 또는 `running`(NovelAI 단일 트랜잭션)을 선기록하고, 전송 이후 불확실해진 작업은 `uncertain`으로 격리해 절대 자동 재시도하지 않는다. 예외적으로 생성 시작 전 동시성 락 단계에서 즉시 거절되는 NovelAI HTTP 429(`NOVELAI_BUSY`, `uncertain = false`, 미과금)만 `queued`로 복귀한 뒤 최대 3회 지터 백오프(`2.5s`/`5s`/`9s` + `0..1s`)로 재시도하며, 대기 중 워커가 종료되어도 가짜 `uncertain`을 남기지 않는다. ComfyUI는 `recover`로 `/history/{prompt_id}` 결과만 회수하고, 조회 API가 없는 NovelAI는 `acknowledge_discard=true`로만 정리한다.
- **비용·폭주·레이트리밋 가드레일**: `max_anlas = 0` 기본값, `max_images = 64` 기본 상한, NovelAI 동시성 `1` 고정 + 요청 간 랜덤 지터(`1500~3500ms` 하한).
- **온디맨드 단일 분리 멀티-레인 워커 (`worker.rs`, `live_stream.rs`)**:
  - 활성 `worker_lease`가 없으면 `uibeni.exe worker --workspace <dir>`을 분리 프로세스로 스폰한다.
  - 단일 Lease 아래 `novelai` 레인(동시성 1 + 지터)과 `comfyui` 레인(WebSocket + 바이너리 latent 프리뷰 + 2-deep 프리큐잉)이 영속 공존하며, 형제 레인이 실행 중인 동안 유휴 레인은 `Condvar` 대기로 뒤늦은 작업을 즉시 소비한다. 양쪽 레인이 모두 유휴가 되면 원자적 `release_lease_if_idle`로 즉시 종료한다(상주 데몬 없음).
  - 워커 생존 중 루프백 `127.0.0.1:0` SSE(`LiveEventServer`, 작업별 랜덤 토큰)를 `worker_lease`에 게시해 스튜디오에 실시간 스텝 진행률과 ComfyUI latent 프리뷰를 전달한다.
- **시크릿 격리 (`config.rs`)**: 공방 폴더에는 키를 저장하지 않는다. 연결 설정은 `%APPDATA%\uibeni\config.yaml`, NovelAI 토큰은 Windows 자격 증명 관리자(WinCred) 또는 환경변수(`NOVELAI_API_TOKEN`, `UIBENI_COMFYUI_URL`)를 사용한다.

---

## 5. 2단 선별 · 외부 보정 편입 · 단방향 배포 경계

- **2단 선별 불변식 (`store/`)**: `empty` → `staged`(에이전트 1차 선별, 자유롭게 교체·리롤·리파인 가능) → `locked`(사용자 최종 잠금). **에이전트 MCP는 `locked` 슬롯을 변경·폐기·리롤할 수 없다.** 앵커 슬롯의 `staged`가 해제·폐기되면 대기 중인 파생 `queued` 작업도 자동으로 `waiting_anchor`로 강등된다.
- **원자적 일괄 판정 (`service/`, `store/`)**: `uibeni_review(action="decide")`는 `rejects`·`picks`·`crops`·`reroll_slots`를 단일 `BEGIN IMMEDIATE` 트랜잭션으로 처리해 배지 드리프트와 부분 실패를 막는다.
- **외부 편집 브리지 (`ingest.rs`)**: `prepare_edit`로 앵커·대상 이미지를 준비하고 `ingest`로 편입한다. 기본 1-hop 계보 가드로 반복 편집 열화를 방지하며(`allow_multi_hop=true`로 의도적 우회 가능), `feather_region` 지정 시 영역 외부 원본 픽셀을 유지한 채 내부만 정렬·색감 보정해 합성한다.
- **경량 증분 배포와 `uifumi` 경계 (`export.rs`)**:
  - 기본값은 `locked` 슬롯만 배포한다(`include_staged=true`로 `staged` 포함 가능).
  - `export_ledger` 입력 해시로 변경분만 크롭·리사이즈·메타데이터 제거·알파 보존 WebP/PNG 인코딩해 `assets/` 또는 `refs/` 경로로만 쓰며, `uifumi` 봇의 `.charx`·로어북·CBS 파일은 직접 수정하지 않고 카탈로그(`axes_summary`, `uifumi_lorebook_block`)와 공방 루트 `uibeni.lock.yaml`(기본 활성, `write_lockfile: false`/`--no-lockfile`로 비활성화 가능)만 기록·반환한다.

---

## 6. 6-Tool stdio MCP 계약 (`uibeni.exe mcp`)

평문 레시피의 읽기·쓰기는 에이전트 기본 파일 도구에 맡기고, MCP는 `initialize.result.instructions`와 아래 6개 도메인 도구만 노출한다(상세 스키마 원본: [`crates/uibeni-cli/src/mcp.rs`](../crates/uibeni-cli/src/mcp.rs)). 모든 도구 인자는 액션별 `deny_unknown_fields` 태그 enum으로 엄격 검증한다.

| 도구 | 목적 |
| --- | --- |
| `uibeni_env` | NovelAI 계정·Anlas·V5 게이지와 ComfyUI 연결·설치 모델·노드 스키마 확인 |
| `uibeni_plan` | 매니페스트 검증, 슬롯 전개, DAG·예상 비용 확인, 바인딩 적용 후 `preflight` 사전 점검, 생성 전 최종 프롬프트·바인딩·태그 린트 드라이런(`explain`), 내장 프리셋 조회(`list_presets`), PNG/`stealth_pngcomp` 메타데이터 역추출(`inspect_meta`) |
| `uibeni_batch` | 슬롯 생성(`enqueue`), 2단계 리파인(`refine`), 단일 결과 자동 가승인(`auto_stage`), 큐 제어, `uncertain` 회수(`recover`) |
| `uibeni_review` | 후보 조회, 단건/메가 시트(`inspect_roi`, `inline_image`, `SAME?`/`BLUR?`), 일괄 판정(`decide`), `X1`/`#n` 복원(`unreject`), 외부 보정(`prepare_edit`/`ingest`) |
| `uibeni_export` | 크롭·메타 제거·증분 WebP/PNG 배포, 고아 정리(`prune_orphans`), `uibeni.lock.yaml` 기록, 로어북 카탈로그 반환 |
| `danbooru_tag` | 오프라인 Danbooru 태그 검색·일괄 유효성 검증 |
