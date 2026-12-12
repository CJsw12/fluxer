# PROGRESS

> 새 세션 시작 명령: `python -I tools/client/dev.py status` (상세 로드맵: `docs/UI_PARITY_ROADMAP.md`, 비공개 운영: `Logs/handoff/OPERATIONS.md`)  
> 이 문서는 항상 **45줄 이내**로 최신 상태만 유지한다(오래된 완료 기록은 Git 이력 참조).

## Baseline (2026-12-12)
- **브랜치:** `desktop-rs` (`origin/desktop-rs` 동기화 완료) · **최신 릴리스:** `v0.1.5` (`58bc8baa0`)
- **워크트리:** 기본 저장소 + 배포 전용 `fluxer-release-wt`만 유지
- **코드젠 규모:** 공식 CSS 모듈 **97종** → GPUI 스타일 함수 **1,585개** (미지원 CSS 선언 881 → 652건 축소) + TS AST 스켈레톤(`dev.py tsx`)

## Done (최근 핵심)
- **골든 기준 5종 선발·제작 및 컴파일러 1차 고도화:**
  - `codegen_css.py`: `box-shadow`, `grid`(`grid-template-*`/`grid-column`/`grid-row`), CSS 논리 크기·테두리·반경, `visibility`, 중첩 `var()` fallback 등 229건 추가 지원(`test_codegen_css.py` 10/10 통과)
  - `codegen_tsx.mjs`(`dev.py tsx`): 로컬 `typescript` 공식 AST 기반 TSX → GPUI 레이아웃 스켈레톤·JSON 스펙 생성기 구축
  - **골든 기준 5종 실측 픽셀 검증(`1280×768`):** ① 메인 셸(member_list 98.2%·guild_rail 97.8%·header 95.2%·composer 94.9%) ② 설정 Account(94.4%) ③ 설정 Privacy(92.7%)·Appearance(93.4%) ④ `profile_popout.rs` 개편(MAE 23.69 → 10.63, 69.9% → 86.0%) ⑤ `settings/voice_video.rs` `Audio` 제목·`RadioGroup` 전환(87.3%, `tests_profile`·`tests_moderation`·`tests_settings` 34/34 통과)
- **TSX 청사진 기반 구조 재감사 13건 + v0.1.5 릴리스(`58bc8baa0`):** 전수 회귀 1,290/1,290 통과

## Decisions
- 화면 100개 개별 땜질 대신 골든 기준 5종으로 `codegen_css.py` + `codegen_tsx.mjs` 규칙을 교정한 뒤 레거시 화면을 화면 단위로 교체
- 자율 루프(`dev.py auto`)는 `opencode`(T0) + `agy`·`codex`·`claude`(한도 기반 자동 폴백) + 독립 `dev.py check` + T3 교차 검토로 운영

## Blockers / WIP
- `t3-notify-overrides` 1건 보류(패치 `Logs/auto/parked_t3-notify-overrides.patch` 보존)
- `claude` CLI 로컬 OAuth 세션 만료(`claude login` 재인증 시 T2/T3 자동 합류)

## Next Steps
1. `emoji_picker`(팝오버 높이·필터 아이콘·툴팁 클릭 차단) 및 검색+홈 전환 붕괴 수정해 골든 #6(팝오버/그리드) 완성.
2. `dev.py audit`(headless bounds/clip + TSX AST 정적 5등급 판정표) 구축 후 C등급 대형 화면 순차 교체.
3. `Logs/auto/parked_t3-notify-overrides.patch` 검토 후 `t3-notify-overrides` 마무리.
