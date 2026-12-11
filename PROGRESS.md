# PROGRESS

## Baseline
- 브랜치: `desktop-rs`, 기준 커밋 `2bb8ed768`; 최신 릴리스 `v0.1.3`.

## Done
- `css-context-menu`: `ContextMenu.module.css`와 `MenuItem.module.css`를 `codegen_css.py`에 추가해 `css_generated.rs`에 `context_menu`·`menu_item` 모듈을 생성하고, `primitives.rs`에 컨텍스트 메뉴·메뉴 슬라이더 프리미티브와 단위 테스트를 추가했다. `dev.py check`, `primitives` 테스트 2건, `fluxer_client_theme` 테스트 14건이 통과했다. 러너 커밋 대기.
- `46bf84d2a`: 생성 CSS 기반 툴팁·슬라이더 프리미티브를 레일과 설정에 적용했다.

## Decisions
- 원본 CSS 생성 스타일과 공용 프리미티브를 화면별로 점진 적용한다.
- 기본 검증은 `dev.py check`와 관련 `dev.py test`로 수행한다.

## Blockers / WIP
- 이번 작업은 검증 완료 상태이며 러너가 커밋한다.
- 전체 테스트와 실기 스모크는 실행하지 않았다.

## Next Steps
1. 러너가 `css-context-menu` 변경을 검증하고 커밋한다.
2. `prim-combobox-adopt`를 진행한다.
3. 이후 대기열의 `css-tabs-badges`와 `css-channel-header-composer`를 진행한다.
