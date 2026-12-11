# PROGRESS

## Baseline
- 브랜치: `desktop-rs`, 기준 커밋 `c06f5eb89`; 최신 릴리스 `v0.1.3`.

## Done
- `c06f5eb89`: CSS 길이 식 평가 및 회귀 테스트를 추가했다.
- `prim-tabs-badges-adopt`: 서버 목록 멘션 배지와 음성 타일 LIVE 배지에 생성 CSS 프리미티브를 적용했다. `dev.py check`와 관련 테스트 6개가 통과했으며 러너의 커밋을 기다린다.

## Decisions
- 원본 CSS 생성 스타일과 공용 프리미티브를 화면별로 점진 적용한다.

## Blockers / WIP
- 실제 화면 스모크와 전체 테스트는 실행하지 않았다. 일부 CSS 선언은 코드젠에서 미지원이다.

## Next Steps
1. 러너가 현재 변경을 검증하고 커밋한다.
2. 대기열의 다음 작업을 진행하고 T3 작업은 독립 교차 검토 절차를 따른다.
