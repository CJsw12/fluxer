# PROGRESS

## Baseline
- 브랜치: `desktop-rs`, 기준 커밋 `569fbe1be`; 최신 릴리스 `v0.1.3`.

## Done
- `569fbe1be`: 생성 CSS 기반 컨텍스트 메뉴 프리미티브를 추가했다.
- `prim-combobox-adopt`: 생성 CSS 기반 콤보박스 프리미티브를 설정에 적용했다. `dev.py check`와 설정 테스트 52건이 통과했다. 러너 커밋 대기.

## Decisions
- 원본 CSS 생성 스타일과 공용 프리미티브를 화면별로 점진 적용한다.
- 기본 검증은 `dev.py check`와 관련 `dev.py test`로 수행한다.

## Blockers / WIP
- 변경 사항은 검증 완료 상태이며 러너가 커밋한다.
- 전체 테스트와 실기 스모크는 실행하지 않았다.

## Next Steps
1. 러너가 `prim-combobox-adopt` 변경을 검증하고 커밋한다.
2. 대기열의 `css-tabs-badges`와 `css-channel-header-composer`를 진행한다.
