# PROGRESS

> 새 세션 시작 명령: `python -I tools/client/dev.py status` (상세 로드맵: `docs/UI_PARITY_ROADMAP.md`, 비공개 운영: `Logs/handoff/OPERATIONS.md`)  
> 이 문서는 항상 **45줄 이내**로 최신 상태만 유지한다(오래된 완료 기록은 Git 이력 참조).

## Baseline (2026-12-12)
- **브랜치:** `desktop-rs` (`origin/desktop-rs` 동기화 완료) · **최신 릴리스:** `v0.1.5` (`58bc8baa0`)
- **워크트리:** 기본 저장소 + 배포 전용 `fluxer-release-wt`만 유지
- **코드젠 규모:** 공식 CSS 모듈 **97종** → GPUI 스타일 함수 **1,587개** (`env(safe-area-inset-*)` 포함) + TS AST 스켈레톤(`dev.py tsx`)

## Done (최근 핵심)
- **스크린샷 없는 5등급 자동 검증(`dev.py audit`) + Headless 레이아웃 계약 8종 통과:**
  - `parity_probe.rs`: `#[cfg(test)]` 스레드 격리 `test_capture` + `visible_fraction()` 추가로 병렬 `cargo test`에서 실측 bounds/clip 검증 가능
  - `tests_layout_audit.rs`: `1280×800`·`1024×700` 멀티 해상도 8개 스위트 전원 통과 (`main_chat`, `settings 5탭`, `profile_popout`, `emoji_picker`, `friends_after_search`, `media_viewer`, `screen_share_modal`, `search_panel`)
  - `tools/client/audit.py`(`dev.py audit --run-headless`): **Broken Layout: 0 · Structurally Diverged: 0 · Minor Gap: 13 · Complete (contract): 6 · Unassessed: 92**
- **골든 기준 6종 + `media_viewer.rs` CSS 전환 완성:**
  - `codegen_css.py`: `box-shadow`·`grid`·CSS 논리 속성·중첩 `var()`·`env(safe-area-inset-*)` 지원(`1,587` 함수, `test_codegen_css.py` 10/10 통과)
  - 골든 #4 `profile_popout.rs`(MAE 23.69 → 10.63), 골든 #5 `voice_video.rs`(`Audio`·`RadioGroup`), 골든 #6 `emoji_picker`(MAE 16.14 → 11.48), 검색+홈 전환 붕괴 수정, `media_viewer.rs` 생성 CSS 전환(`TSX CSS 2/15 → 10/15`, headless PASS)

## Decisions
- 화면 100개 개별 땜질 대신 골든 기준 6종으로 `codegen_css.py` + `codegen_tsx.mjs` 규칙을 교정하고, `dev.py audit --run-headless`로 `Structurally Diverged`·대형 `Unassessed` 화면을 화면 단위 교체
- 자율 루프(`dev.py auto`)는 `opencode`(T0) + `agy`·`codex`·`claude`(한도 기반 자동 폴백) + 독립 `dev.py check` + T3 교차 검토로 운영

## Blockers / WIP
- `t3-notify-overrides` 1건 보류(패치 `Logs/auto/parked_t3-notify-overrides.patch` 보존)
- `claude` CLI 로컬 OAuth 세션 만료(`claude login` 재인증 시 T2/T3 자동 합류)

## Next Steps
1. `dev.py audit`에서 `Structurally Diverged`로 분류된 `media_viewer.rs`와 상위 C등급(`channel_popouts.rs`, `explore.rs`)을 `dev.py tsx` + 생성 CSS로 교체.
2. `tests_layout_audit.rs`에 `screen_share_modal`·`media_viewer`·`voice_stage` 계약 추가해 `Unassessed` 비율 축소.
3. 변경 누적분을 묶어 차기 릴리스(`v0.1.6`) 배포.
