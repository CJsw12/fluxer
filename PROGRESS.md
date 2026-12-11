# PROGRESS

## Baseline
- 브랜치: `desktop-rs`, 기준 커밋 `f31d9d57c`; 최신 릴리스 `v0.1.3`.

## Done
- `f31d9d57c`: 생성 CSS 기반 콤보박스 프리미티브를 설정에 적용했다.
- `css-tabs-badges`: 탭과 라이브·멘션 배지 CSS 생성 및 프리미티브를 추가했다. `dev.py check`와 프리미티브 테스트 3건이 통과했다. 러너 커밋 대기.

## Decisions
- 원본 CSS 생성 스타일과 공용 프리미티브를 화면별로 점진 적용한다.

## Blockers / WIP
- 일부 CSS 선언은 생성기가 지원하지 않으며 생성 파일에 기록된다. 전체 테스트와 실기 스모크는 실행하지 않았다.

## Next Steps
1. 러너가 `css-tabs-badges` 변경을 검증하고 커밋한다.
2. 대기열의 `css-channel-header-composer`를 진행한다.
