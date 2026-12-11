# PROGRESS

## Baseline
- 브랜치: `desktop-rs`, 기준 커밋 `cba8cd8b1`; 최신 릴리스 `v0.1.3`.

## Done
- `cba8cd8b1`: `codegen_css.py`에 팔레트 불변 토큰 자동 매핑, `color-mix(in srgb, ...)`, `#hex`/`rgb(a)`, 단색 `background`, `border` 원본 토큰 우선 해석을 추가했다.
- `css-channel-header-composer`: `ChannelHeader`, `TextareaInput`, `TextareaButton`, `InputWrapper`, `LexicalMessageComposer` CSS 모듈 5종을 `codegen_css.py`에 추가하고 `:root` 별칭 해석, 방향별 테두리·논리 패딩/마진, `flex-shrink(f32)` 인자 버그를 수정했다. `ui/header.rs`의 채널 헤더 셸·아이콘 버튼·제목·토픽·우측 도구막대에 `css_generated::channel_header::apply_*`를 적용했다. `dev.py check`, `fluxer_client_theme` 14건, `ui::primitives::tests` 3건 통과(러너 커밋 대기).

## Decisions
- 원본 CSS 생성 스타일과 공용 프리미티브를 화면별로 점진 적용하고, 반복 마찰은 파이프라인 메타 개선으로 해소한다.

## Blockers / WIP
- 일부 CSS 선언(그리드·`composes`·그라데이션·그림자 등)은 미지원으로 기록된다. 전체 테스트와 실기 스모크는 실행하지 않았다.

## Next Steps
1. 러너가 `css-channel-header-composer` 변경을 검증하고 커밋한다.
2. 대기열의 T3 작업(`t3-notify-overrides`, `t3-screen-share-prefs`)을 교차 검토 절차에 따라 진행한다.
