# UI 코드젠 미지원 항목 수동 구현 명세

기준일: 2026-12-16. `python -I tools/client/codegen_css.py --report-unsupported` 기준 관리 대상 CSS 모듈 105개, 생성 스타일 함수 1,708개, 미지원 선언 444개다.

이 문서는 CSS 코드젠이 GPUI로 완전히 변환하지 못하는 선언의 **수동 구현 계약**을 정의한다. 코드젠 가능한 부분은 `css_generated.rs`를 먼저 사용하고, 미지원 부분은 해당 Rust 화면에서 이 명세에 따라 구현한다. 미지원 선언이 새로 생기거나 manual 구현이 바뀌면 이 문서를 함께 갱신한다.

## 1. 공통 원칙

1. 생성 가능한 선언은 `fluxer_client_theme::css_generated`의 함수·상수를 우선 사용한다.
2. 미지원 선언은 앱 코드에서 수동으로 구현하고, selector/flx/debug selector와 회귀 테스트 또는 레이아웃 계약으로 검증한다.
3. 치수는 `theme.rem`, `theme.scaled_px`, 생성 상수를 사용한다. 리터럴 색상은 원본 CSS에 토큰이 없는 경우에만 `color_allowlist.json`에 이유와 함께 등록한다.
4. 변경 전후로 `codegen_css.py --report-unsupported-summary`를 비교한다. 변환 가능한 선언을 수동 값으로 남기지 않는다.
5. 기본값 선언(`letter-spacing: 0`, `text-transform: none`, `transform/filter: none`)과 GPUI가 지원하는 리사이즈·드래그 커서, 길이 기반 `flex` 단축은 코드젠이 직접 처리한다. `overflow-y: auto`는 스크롤 상태가 필요한 `InteractiveElement` 메서드라 생성 함수(`E: Styled`)에서 호출할 수 없으므로 호출부에서 `.overflow_y_scroll()`을 수동 연결한다.

## 2. 미지원 패턴별 구현 계약

| 패턴 | 포함 선언 | GPUI 구현 계약 | 대표 구현·검증 |
|---|---|---|---|
| 스태킹 | `z-index` 77건 | GPUI는 z-index가 없으므로 자식 렌더 순서와 `occlude()`·`deferred()`로 순서를 만든다. 아래 기본 순서를 따른다: 기본 콘텐츠 → 타일 미디어/메타데이터 → HUD·오버레이 → 컨트롤 바 → 팝오버/컨텍스트 메뉴 → 모달 백드롭 → PiP/팝아웃. | `pip_overlay.rs`, `voice_stage.rs`, `voice_panel.rs`, `screen_share_modal.rs`; `tests_layout_audit` 계약 |
| 레이아웃 계산 | `clamp/cqw/cqh/vw/dvh`, `calc`, `min/max`, `width/height/min-*/max-*`, `padding/gap` 일부 | 순수 Rust 메트릭 헬퍼로 계산하고 단위 테스트를 둔다. 뷰포트/컨테이너 경계는 테스트 가능한 상수로 고정한다. | `screen_share_modal::layout_metrics`(900px·520px 미디어 쿼리 포함), `voice_join::empty_state_metrics`(260px 컨테이너 쿼리), `pip_overlay::{pip_height, clamp_width, corner_position}` |
| 종횡비 | `aspect-ratio` 9건 | 폭·높이 중 하나를 기준으로 다른 축을 계산한다(`width * 9 / 16`, 창 최소·최대 제한 포함). 레이아웃 테스트에서 잘림·넘침을 확인한다. | PiP 16:9, `screen_share_modal` 카드 프리뷰 16:9, `stream_popout` 타일 |
| 상태 마스크 | `--voice-hud-opacity`, `--voice-hud-pointer-events`, `[data-resize-edge]`, `:hover` 전역 가드 | CSS 변수 상태는 Rust 상태 필드(`hover`, `dragging`, `resize_edge`)로 바꾸고 `.opacity()`, 이벤트 핸들러 연결로 구현한다. 페이드 전환은 GPUI `Animation`으로 구현하거나 정적 상태로 두는 이유를 남긴다. | `pip_overlay::PipState`, `voice_stage` HUD, `voice_control_bar` |
| 변형·애니메이션 | `transform` 30건, `animation` 8건 | `translateY(1px)` 같은 눌림 이동은 필요 시 클릭 상태 오프셋으로 구현하고, 단순 장식이면 생략 사유를 남긴다. `scaleX(-1)` 미러 영상은 GPUI 이미지 변환 지원 전까지 별도 렌더 경로가 필요하다. 팝아웃/오버레이 페이드·슬라이드는 `AnimationExt`로 구현한다. | `PoppedOutOverlay` 전환, 카메라 미러, `voice_control_bar` active 상태 |
| 필터·그림자·텍스트 효과 | `filter` 9건, `backdrop-filter` 4건, `box-shadow` 8건, `text-shadow` 4건 | `box-shadow`는 `BoxShadow` 또는 `.shadow_lg()`로 대응한다. `brightness()`는 이미지 위 반투명 스크림으로 근사한다. `backdrop-filter`는 불투명도 높은 테마 표면으로 근사한다. 아이콘·텍스트 `drop-shadow`/`text-shadow`는 GPUI 지원 전까지 생략 사유를 남긴다. | `stream_watch_hover_card`(카드 그림자·프리뷰 어둡게 처리), `stream_info_pill::pill_on_tile`(HUD 그림자), `pip_overlay` |
| 레이어드 배경 | `background` 19건(다중 그라디언트·방사형·색상 레이어) | 부모에 단색/알파 레이어를 두고 자식에 `linear_gradient`를 겹치거나, 배경 레이어별 중첩 `div`를 만든다. 방사형 그라디언트는 중심 하이라이트 레이어로 근사한다. | `voice_join` 마크(흰색 6% 베이스+그라디언트+그림자), `screen_share_modal` 다운로드 CTA, `incoming_call` 카드 |
| 그리드 특수 문법 | `grid-area` 11건, `grid-template-areas` 5건, `grid-auto-flow/columns`, `display: contents` | 명시적 인덱스 매핑이나 `chunks(N)` 행 구성으로 구현한다. 모호한 영역은 코드젠 리포트에 남기고 Rust 테스트로 배치 순서를 고정한다. | `voice_call_view` 그리드/포커스 레이아웃, `screen_share_modal` 2열 카드 |
| SVG·아이콘 속성 | `fill` 10건, `stroke` 4건, `stroke-width` 4건 | 아이콘은 `AppIcon` 에셋 경로로 처리한다. 차트·신호 그림처럼 에셋이 없는 도형은 `canvas`/전용 요소로 그리고, 누락 마스크 weight는 `TODO(backlog)`와 함께 대체 아이콘으로 표시한다. | `SignalStrengthIcon`, `VoiceConnectionStatus` 상세 통계, PiP 시청자 아이콘 |
| 타이포그래피·장식 | `letter-spacing` 1건, `text-transform` 1건, `font/font-family`, `text-decoration-color`, `line-height` 일부 | `0`·`none`은 no-op으로 생략한다. 자간·폰트 패밀리는 GPUI 텍스트 API 한계로 생략 사유를 남긴다. 밑줄 색상은 `border_b` 호버 색으로 대체한다. | `VoiceE2EEIndicator` 자간 0.005em, `voice_connection_status` 링크 밑줄, `StreamSettingsMenuContent` |
| 커서 | `cursor` 미지원 2건(`inherit` 등) | `pointer`, `not-allowed`, `default`, `text`, `grab`, `grabbing`, `ns-resize`, `ew-resize`, `nesw-resize`, `nwse-resize`는 코드젠이 직접 생성한다(1차 코드젠 확장). 남은 `cursor: inherit`처럼 GPUI에 대응이 없는 값만 부모/기본 커서로 대체한다. | `compact_voice_call_view::resizeHandle`, `pip_overlay` 리사이즈 커서(생성됨) |
| 고정·스크롤·최대 높이 | `position: fixed`, `overflow-y`, `max-height: calc(...)` | PiP는 클라이언트 루트 기준 절대 배치로 구현한다. 스크롤 영역은 `overflow_y_scroll`, 최대 높이는 뷰포트·컨테이너에서 계산한 Pixels로 제한한다. | PiP, 컨텍스트 메뉴, 팝오버, 화면 공유 선택기 |

## 3. 음성·화면 공유 모듈별 수동 범위

| 모듈 | 미지원 선언 수 | 생성으로 처리하지 못하는 부분과 계약 |
|---|---:|---|
| `voice_control_bar` | 7 | `filter: brightness`·컨텍스트 메뉴 열림 강조는 테마 표면 색으로 근사, 눌림 `translateY`는 생략, `grid-auto-flow: column`은 명시적 행 배치, `max-width: calc(100vw - 2rem)`는 컨트롤 바 폭 제한으로 구현 |
| `voice_connection_status` | 10 | 링크 밑줄은 호버 `border_b`로 대체, 상세 통계 차트의 SVG stroke/fill은 별도 그리기 또는 생략, 팝아웃 최대 높이는 뷰포트에서 계산해 `.max_h()`로 적용 |
| `voice_call_view` | 51 | 참가자 타일/메타데이터/컨트롤 그리드의 `aspect-ratio`, `z-index`, 컨테이너 쿼리 패딩·폭, `translateX(-50%)` 중앙 정렬은 `voice_stage.rs`의 명시적 레이아웃 계산과 렌더 순서로 구현. 포커스/미니 그리드는 `layout_audit_voice_stage_invariants`로 검증 |
| `compact_voice_call_view` | 9 | 컨트롤 바·토글의 `z-index`는 렌더 순서, `width: min(100%, 48rem)`·패딩 clamp는 `voice_stage.rs` 계산, 리사이즈 커서 `ns-resize`는 생성 스타일에 포함 |
| `voice_participant_avatar_list` | 7 | 아바타 래퍼 폭·높이·`align-content`는 Rust 레이아웃으로 계산, 남은 인원수 배지 크기는 타일 계산과 동일한 값 사용 |
| `voice_participant_tile` | 39 | 전체 화면 오버레이(시청 버튼·영상 비활성·종료·버퍼링)는 렌더 순서로 처리. `watchStreamButtons` 최대 폭·`streamEnded*` clamp·아바타 링 크기는 Rust 메트릭, 미러 영상 `scaleX(-1)`과 아이콘 필터는 지원 전까지 별도 처리/생략 사유 기록 |
| `voice_e2ee_indicator` | 1 | `letter-spacing: 0.005em`은 GPUI 자간 미지원으로 생략 |
| `voice_settings_menus` | 0 | CSS 생성 가능. 입력·출력·카메라·화면공유·더보기 메뉴는 컨텍스트 메뉴 셸과 생성 스타일을 사용 |
| `popped_out_overlay` | 4 | 오버레이 `border-radius: inherit`는 부모 둥근 모서리와 동일한 rem 값 사용, 등장/퇴장 애니메이션은 `AnimationExt`로 구현하거나 정적 표시로 두고 사유 기록 |
| `voice_popout_host` | 0 | 생성 스타일 사용 |
| `pip_overlay` | 3 | 16:9 폭·높이는 `pip_height`/`clamp_width`로 계산하고 `z-index`는 모달보다 낮은 렌더 순서로 구현한다. 리사이즈 커서와 헤더·푸터·액션 스타일은 생성 스타일을 사용 |
| `screen_share_picker_modal` | 15 | 선택기 폭·높이·패딩·간격과 900px·520px 미디어 쿼리는 `layout_metrics`가 담당. 카드 프리뷰 16:9, 이미지 `ObjectFit`, 카드 그리드는 `render`에서 처리. 다운로드 CTA 배경은 중첩 레이어로 구현 |
| `stream_settings_menu_content` | 0 | 기본값 선언(`letter-spacing: 0`, `text-transform: none`)은 코드젠이 no-op으로 처리 |
| `stream_info_pill` | 1 | `pillOnTile`의 HUD 그림자(`0 0.125rem 0.375rem rgba(0,0,0,0.24)`)는 필요 시 `BoxShadow`로 보완 |
| `stream_watch_hover_card` | 5 | 카드 그림자는 `.shadow_lg()`로 대응, 프리뷰 어둡게(`brightness(0.6)`)는 스크림 오버레이로 근사, 호버 텍스트 그림자는 생략 사유 기록, 이미지 `ObjectFit::Contain`은 호출부에서 지정 |
| `stream_spectators_popout` | 1 | 목록 `overflow-y: auto`는 `overflow_y_scroll`로 구현 |
| `camera_preview_modal` | 4 | 16:9 프리뷰 컨테이너는 `render_camera_preview`에서 고정 비율 높이로 계산. 이미지 `ObjectFit::Contain`은 호출부에서 지정, 미러는 프레임 변환으로 구현 |
| `incoming_call_ui` | 코드젠 미등록 | `--ic-*` 로컬 변수 기반 방사형·선형 그라디언트와 크기 계산은 수동 구현 유지. 코드젠에 추가하려면 변수 해석 규칙을 먼저 확장한다 |

## 4. 검증·리뷰 절차

1. `python -I tools/client/codegen_css.py --check`로 생성물 동기화를 확인한다.
2. `python -I tools/client/codegen_css.py --report-unsupported-summary`로 미지원 선언 수를 비교한다.
3. `python -I tools/client/dev.py check`와 관련 테스트(`tests_voice`, `layout_audit`, 화면별 계약)를 통과시킨다.
4. 수동 구현을 바꾼 경우 해당 selector/flx/debug selector와 회귀 테스트를 함께 갱신하고 이 명세의 해당 행을 수정한다.
5. T3 저장·인증·삭제 경로가 아닌 UI 스타일 변경은 일반 흐름으로 커밋하되, 되돌리기 쉽도록 화면 단위로 커밋을 나눈다.
