## Baseline
- 브랜치: `desktop-rs`, 기준 커밋 `c7c0c356e`.

## Done
- `codegen_css.py`에 `align-items: stretch`, `align-self`, `flex: 0 1 auto`/`0 0 <len>`, 단위 없는 `line-height`, `font-style`, `auto` 크기·마진, `overflow-x/y: hidden` 변환을 추가하고 `css_generated.rs`를 재생성해 미지원 선언을 311건에서 279건으로 줄였다.
- `test_codegen_css.py` 회귀 테스트 7건, `dev.py check`, `fluxer_client_theme` 단위 테스트 14건이 모두 통과했다.

## Decisions
- `overflow-y: auto`처럼 GPUI `Styled` 트레이트 범위 밖인 스크롤 속성은 제외하고 `Styled`로 안전하게 표현되는 속성만 코드젠에 추가했다.

## Blockers / WIP
- 요청에 따라 커밋하지 않았으며 러너의 검증 및 커밋을 기다린다.
- 실제 앱 화면은 확인하지 않았다.

## Next Steps
1. 러너가 이번 변경을 검증하고 커밋한다.
2. 다음 대기 작업 `css-voice-panel-controls`를 진행한다.
