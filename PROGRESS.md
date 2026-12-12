# PROGRESS

> 새 세션 시작 명령: `python -I tools/client/dev.py status` (상세 로드맵: `docs/UI_PARITY_ROADMAP.md`, 비공개 운영: `Logs/handoff/OPERATIONS.md`)  
> 이 문서는 항상 **45줄 이내**로 최신 상태만 유지한다(오래된 완료 기록은 Git 이력 참조).

## Baseline (2026-12-12)
- **브랜치:** `desktop-rs` (`origin/desktop-rs` 동기화 완료) · **최신 릴리스:** `v0.1.5` (`58bc8baa0`)
- **워크트리:** 기본 저장소 + 배포 전용 `fluxer-release-wt`만 유지
- **코드젠 규모:** 공식 CSS 모듈 **97종** → 타입 안전 줌·테마 연동 GPUI 스타일 함수 **1,564개** (UI 51/107파일 적용)

## Done (최근 핵심)
- **v0.1.4 릴리스 게시 (`013a41957`):** `core95`·`core98`·`t3-screen-share-prefs`·소스 기반 4테마 토큰 및 1~3차 코드젠 반영
- **TSX 청사진 기반 구조 재감사 13건 전원 1차 통과·커밋·push (`e9ea5dfac..81836bd75`):**
  - 도구: `extract_blueprint.py`(`dev.py blueprint`) + `auto.py` 청사진 자동 주입 + `META` 자가 개선 2회(`b41874f3b` 4테마 팔레트 조회 헬퍼, `adb484309`)
  - 화면 공유·음성: `screen_share_modal.rs`(`fb19e58d5`), `voice_stage.rs`·`stream_popout.rs`(`4b9fb03a0`)
  - 설정 전체 재정렬: `settings/mod.rs`·`sidebar.rs`(`e47ca9f23`), `account`·`profile`(`f7d9627d3`), `privacy`(`dd81d21da`), `voice_video`(`f80ba1fde`), `appearance`·`chat`(`0766e7b7c`), `notifications`(`d761923d4`), `advanced`·`keybinds`·`accessibility`(`7ab36d32a`)
  - 팝오버·모달·메시지: `profile_popout.rs`(`f3c5150bc`), `media_viewer.rs`·`emoji_picker`(`ec3837f5d`), `message_row.rs`(`81836bd75`)
- **전수 회귀 검증 통과:** 총 **1,290건 통과, 0건 실패** (`app` 753, `core` 364, `voice_worker` 63, `markdown` 38, `update` 36, `theme` 14, `i18n` 10, `codegen_css` 9, `devserver e2e` 3)

## Decisions
- 화면 단위 재감사는 `extract_blueprint.py`로 공식 `.tsx` 구조 청사진을 추출하고, 해당 `.module.css`를 `codegen_css.py`에 등록한 뒤 기존 상태·이벤트는 유지하며 렌더 트리만 정렬
- 자율 루프(`dev.py auto`)는 `opencode`(T0) + `agy`·`codex`·`claude`(한도 기반 자동 폴백) + 독립 `dev.py check` + T3 교차 검토로 운영

## Blockers / WIP
- `t3-notify-overrides` 1건 보류(패치 `Logs/auto/parked_t3-notify-overrides.patch` 보존)
- `claude` CLI 로컬 OAuth 세션 만료(`claude login` 재인증 시 T2/T3 자동 합류)
- 미검증: `v0.1.4` 이후 구조 재감사 13건의 실기 빌드(`v0.1.5`) 및 실기 GUI 확인

## Next Steps
1. 구조 재감사 13건 반영본을 `v0.1.5`로 빌드·릴리스해 화면 공유 창·세부 설정 탭·팝오버 실기 확인.
2. `channel_popouts.rs`, `guild_overview_tab.rs`, `guild_settings_modals.rs` 등 잔여 대형 화면 청사진 재감사.
3. `Logs/auto/parked_t3-notify-overrides.patch` 검토 후 `t3-notify-overrides` 마무리.
