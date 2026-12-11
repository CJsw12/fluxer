# PROGRESS

## Baseline
- 브랜치: `desktop-rs`, 기준 커밋 `1efd3d0c7`; 최신 릴리스 `v0.1.3`.

## Done
- `1efd3d0c7`: `UserArea`, `MemberList` 계열 CSS 모듈 4개를 `codegen_css.py`에 등록하고 `user_panel.rs`·`member_list.rs`에 생성 스타일을 적용했다.
- `meta-improve-17`: `tools/client/codegen_css.py`에 `calc()`/`min()`/`max()` 길이 식 평가기(`eval_length`)를 추가해 `globals.css` 파생 치수 토큰(`--user-area-padding-y`, `--user-area-avatar-lead`, `--textarea-*`, `--composer-box-padding-inline` 등)과 규칙 내 수식을 자동 해석하도록 확장했다. `css_generated.rs` 재생성으로 미지원 선언을 342건에서 324건으로 줄였고, 독립 회귀 테스트(`tools/client/test_codegen_css.py`, 5건)를 추가했다. `dev.py check`, `fluxer_client_theme`(14건), `fluxer_client_app` `primitives`(3건) 테스트가 모두 통과했다.

## Decisions
- 원본 CSS 생성 스타일과 공용 프리미티브를 화면별로 점진 적용하고, 반복되는 미지원 CSS 패턴은 `codegen_css.py`에서 공통 규칙으로 흡수한다.

## Blockers / WIP
- 일부 CSS 선언(`text-overflow: ellipsis`, 절대 위치 `top`/`inset-inline-*`, 테마 미매핑 색상 `--panel-control-bg` 등)은 미지원으로 남아 있다. 전체 테스트와 실기 스모크는 실행하지 않았다.

## Next Steps
1. 러너가 `meta-improve-17` 변경을 검증하고 커밋한다.
2. 대기열의 `prim-tabs-badges-adopt`(T1)을 진행하고, `t3-notify-overrides`·`t3-screen-share-prefs`(T3)는 독립 교차 검토 절차를 따른다.
