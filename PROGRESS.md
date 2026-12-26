# PROGRESS

> 새 세션 시작 명령: `python -I tools/client/dev.py status` (상세 로드맵: `docs/UI_PARITY_ROADMAP.md`, 비공개 운영: `Logs/handoff/OPERATIONS.md`)  
> 이 문서는 항상 **45줄 이내**로 최신 상태만 유지한다(오래된 완료 기록은 Git 이력 참조).

## Baseline (2026-12-23)
- `desktop-rs` · 릴리스 `v0.1.16` · 순수 Rust GPUI + gpui-kit을 유지한다.
- **워크트리:** 기본 저장소 + 배포 전용 `fluxer-release-wt`만 유지
- 불필요한 기능을 제외하고 원본 Fluxer와 중요 기능·디자인에서 각각 90% 이상 일치를 목표로 한다.
- 음성 채널과 화면 공유의 세부 동작·화면을 원본과 최우선으로 비교한다.

## Done (최근 핵심)
- Waves 9–21 완료: 리액션 역검색/Twemoji URL, 저장 미디어 단축키, 서버 탈퇴 sudo/세대 가드, AV1/H.265 코덱 설정, 임베드 저장, 길드 기능 토글/스티커 벌크/드래그 업로드, DM 통화 E2EE 표시, Vanity URL, 감사 로그, 웹훅 CRUD/이름 변경, 모더레이션 설정, `fluxer_client_core` 경고 0건.
- 실기 스모크·미디어 검증(`v0.1.7`, `967cedc36`): `rust_probe.py` 캡처 복구(`1ab0ddc38`), `fluxer_client_app` 경고 0건 및 임베드 `×` 버튼 호버·배치 정렬(`4fee4bcc6`), `share_check.py` `probe IPC`·`undefined--4` 선택자·연결 대기 수정(`a635155aa`).
  - `dev.py smoke` **3/3 PASS**, `share_check.py` `rust_to_official`(1920×1080, 120프레임/2초)·송출 중지·`voice_audio` **PASS**, Batch A(7/7)·B(11/11)·C(12/12, 2 expected SKIP)·`ptt-gate`(1/1) **PASS**.
- 음성·비디오 설정 원본 정렬 및 자동 검증(`a5e77bf6d`):
  - `voice_video.rs`: 카메라 화질·화면 공유 화질·FPS·비트레이트·Release delay·Noise suppression을 `CompactComboboxRow` 드롭다운으로 교체하고, `Push to talk` 스위치 단일화, 카메라 미리보기 기본 숨김, `Open advanced media settings` 이동 버튼 추가.
  - `check_settings_parity.py`를 `dev.py check`에 연결해 원본 TSX `CompactComboboxRow` **16/16 일치**를 자동 검사한다(`tests_settings` 47/47 PASS).
- 보안 하드닝 및 원본 업데이트 대응 강화(2026-12-24):
  - `fluxer://scene/...` 프로덕션 게이트, 다운로드 MotW(`:Zone.Identifier`)·위험 실행파일 차단·BiDi/예약어 방어, `reveal_in_folder` 경로 검증, `reactions_modal` URL 가드 수정.
  - `upstream_diff.py --incoming/--json`, `check_protocol_parity.py` 추가 및 `dev.py check` 연결(3/3 일치, `API_CODE_VERSION=1`).
  - 전체 테스트 통과(`app` 858, `core` 399, `i18n` 10, `markdown` 38, `theme` 14, `update` 36, `e2e` 3, `voice_worker` 64 PASS) 및 `voice_worker` 내장 Windows 릴리스 포터블 빌드 검증 완료.
- 로그인 호환 수정(`92cdd42c7`): `ClientIdentity::default()`에 CalVer `PROTOCOL_CLIENT_VERSION` 적용 및 REST 기본 `Origin` 헤더 추가(`core` 399/399 PASS, `v0.1.9` 게시 완료).
- 실사용 품질/UX 수정(`a7378f64f`, `v0.1.10`): 동영상 포스터/Replay, 그룹 DM `Channel::icon`·`UsersThreeFill` 및 Online/Offline 분리, 좌하단 프로필 카드 틈 차단, Twemoji, 미디어 뷰어 확대 클리핑 해제, 화면공유 H264/120fps/`MaintainResolution` 적용.
- `upstream/main`(`198fc7ead`) 병합 및 모노레포 전환 대응(`v0.1.11`): `fluxer_common/js/*` 경로 갱신, `fluxer-markdown-parser` AST(`span`/`GuildNavigationType`) 호환, `X-Fluxer-Features`(`stage_channels,polls`)·`X-Fluxer-Capabilities`(`gift_links`) 동기화, 토큰·CSS 재생성, Rust 1.100.1 `try_update` 정리(경고 0건).
- `v0.1.11` 실사용 결함 6건 및 다이얼로그 포커스 수정: 음성 참가자 발화 링 추가(`channel_list.rs`), 좌하단 프로필 움찔거림 제거(`voice_panel.rs` 고정 `border_2`), 비디오/오디오 설정 단클릭 이동 및 카메라 목록 갱신(`voice_stage.rs`, `settings/mod.rs`), 타 기기 종료 시 활성 음성 세션 유지(`manager.rs`), 프라이버시 리뷰 배지 해제(`privacy_setup_version`), 마크다운 표준 이모지 Twemoji SVG 렌더링(`markdown/src/model.rs`), `header-update-btn` 다이얼로그 포커스/Escape 가드(`header.rs`, `ack_updates.rs`, `search_panel.rs`, `shortcuts.rs`).
- 전체 검증 통과: `dev.py check` PASS(경고 0건), `app` 862, `core` 399, `i18n` 10, `markdown` 39, `theme` 14, `update` 36, `e2e` 3, `voice_worker` 64 PASS.
- `v0.1.12` 실사용 결함·미디어·최적화 수정: 서버별 아바타/프로필 카드 폴백, 헤더 검색 상자 너비, 좌하단 툴팁 정렬, 멤버 목록 이름 잘림, 그룹 DM 멤버 목록·클릭 프로필, 노이즈 억제 공식 7종, 프라이버시 리뷰 배지 해제, 채팅 유니코드 이모지 Twemoji 분할, 동영상 90도 회전·직접 스트리밍·UI 개선, 이미지·프로필 캐시 축소.
- `v0.1.13` 화면공유·설정 패리티 및 UI 컨트롤 정리: 수신 캡 `1920×1080`/`16ms`, `content_hint`/`degradation`/`SVC` 및 `H264→VP9→VP8` 코덱 폴백, `FLUXER_SHARE_STATS=1` 통계 JSON, 라이브 비디오 설정 재적용, 설정 토글 단일 썸·라디오 인디케이터 통일, 드롭다운 재클릭 닫힘.
- `v0.1.14` Windows GPU 하드웨어 가속 화면공유 파이프라인: `hw_encode.rs`(`ID3D11VideoProcessor` GPU BGRA→NV12/스케일, `MfHardwareEncoder` AMD AMF/NVENC/QSV `H.264`/`H.265`/`AV1`), `dxgi_capture.rs`, LiveKit `PreEncoded` 패스스루(CPU 인코드 `0.0s`).
- `v0.1.15` 제로카피 DXGI 완성 및 AMD AMF 저지연 튜닝: `SetThreadDpiAwarenessContext(PER_MONITOR_AWARE_V2)` + `IDXGIOutput5::DuplicateOutput1` + `ICodecAPI` 이중 적용·`MaxNumRefFrame=1`·단조 타임스탬프·원격 비디오 `RenderImage` `drop_image` 해제.
- `v0.1.16` 초저지연 GPU·수신 최적화: 논블로킹 DXGI(`AcquireNextFrame(0)`), `GpuColorScaler` 입력 뷰·rect 캐싱(`convert_ms_avg` `3.37ms → 0.10ms`, `frame_ms_max` `25.31ms → 9.28ms`, 첫 틱부터 **`60.0 FPS` 고정**, 928프레임/15s, CPU 인코드 `0.0s`), `yield_now` 서브밀리초 MFT 대기, 원격 비디오 `decoded_frame_into_render_image` 제로클론 R/B 스왑.

## Decisions
- `USER_SETTINGS_UPDATE`에 서버 버전/출처 ID가 없으므로 `PATCH` 대기 중 동일 `prior` 값 원격 복귀는 지연 에코와 구분 불가(원본과 동일 제약).
- MP4 GIFv 임베드는 인라인 포스터 렌더를 위해 `source: None`을 유지하되, 저장/즐겨찾기용 `MediaView::save_url`을 별도 전달한다.
- 캐시 누락만으로 즐겨찾기를 일괄 삭제하는 기능은 보관 스레드 오삭제 위험이 있어 보류한다.
- `parity actions`/`layout` 및 `settings parity`는 `python -I tools/client/dev.py`로 실행한다.

## Blockers / WIP
- 서버 측 Cassandra CAS 원자성(`fluxer_api`)은 클라이언트 범위 밖이다.
- `FavoriteMeme` API 응답에 원본 페이지 URL이 없어 서버 복사본 CDN URL과 원본 임베드 URL 매칭은 상위 API 제약이다.
- `share_check.py` `official_to_rust` 방향은 공식 앱 `2026.1221` 화면 공유 모달 DOM 선택자 불일치(`picked: false`)로 미검증 상태다.

## Next Steps
1. `v0.1.16` 배포 후 커뮤니티 설정 탭 공통 사이드바 리팩터링 및 `stage_channels`/`polls`/`gift_links` 신규 기능 순차 구현.
