# PROGRESS

> 새 세션 시작 명령: `python -I tools/client/dev.py status` (상세 로드맵: `docs/UI_PARITY_ROADMAP.md`, 비공개 운영: `Logs/handoff/OPERATIONS.md`)  
> 이 문서는 항상 **45줄 이내**로 최신 상태만 유지한다(오래된 완료 기록은 Git 이력 참조).

## Baseline (2026-12-22)
- `desktop-rs` · 릴리스 `v0.1.6` · 순수 Rust GPUI + gpui-kit을 유지한다.
- **워크트리:** 기본 저장소 + 배포 전용 `fluxer-release-wt`만 유지
- 불필요한 기능을 제외하고 원본 Fluxer와 중요 기능·디자인에서 각각 90% 이상 일치를 목표로 한다.
- 음성 채널과 화면 공유의 세부 동작·화면을 원본과 최우선으로 비교한다.

## Done (최근 핵심)
- `t3-notify-overrides` 완료(`317103a6a`): 스레드 부모·카테고리 음소거 패리티 및 커스텀 알림음 2단계 백업-복원 교체(오류 시 복원 실패까지 보고) 반영, `backlog.json` 완료 처리.
- 화면 공유 `h265` 코덱 복원(`94d6c0039`): `ScreenSharePickerModal`·`Prefs`에서 `h265` 복원 및 테스트 통과.
- `chat-settings-convert-emoticons` 동기화(`b3699ecc2`): `synced_preferences` `ChatInputSettings`(필드 `112`)로 계정별 격리 저장하고 `emoticons.rs`를 발신·편집 경로에 연결.
- `17bb8b6cf` Codex T3 검토 후속 수정(`919040748`): `synced_preferences` `409 Conflict` refetch/재시도 루프(`synced_preferences_gw_rev` 경합 가드 포함), `superseded` 다중 에코 카운팅, `tracking_url.rs` `form_decode`·후행 CJK 문장부호 정리, `MediaView::save_url` MP4 GIFv URL 보존 및 저장 미디어 ID 중복 검사, `RESUMED` 시 pending 유지.
- Phase B 1차(`b1f834e72`): `weblate.fluxer.tools` 외부 링크 연결, `stayInteractiveWhenUnfocused` 설정 및 미디어 뷰어 연동 완료.
- Phase B 2차(`1340f1bcc`): `confirm_before_starting_calls`(필드 `53`, `allow_ring = false` 경합 가드)·`animate_gif_picker`(필드 `68`, 정적 WebP 프리뷰/타일별 호버 ID 및 직접 URL `.id` 생략) 구현 및 Codex T3 검토 통과.
- Phase B 3차(`9b3ad3daa`, `dec63c2bd`, `7543f3400`): `advanced-automatic-updates` 확인 모달 및 저장, `tts_rate`(필드 `50`), Favorites 카테고리 생성·이름변경·삭제·접기 동기화·채널 닉네임·이동·`remove_channel_favorite`·컨텍스트 메뉴 구현 및 Codex T3 검토 통과.
- Phase B 4차(`ad7da18bc`, `af05e9aeb`, `6f775b4d8`, `e12ee874d`, `f3add0792`): `voice-video-new-device-alerts`, `tts_rate` 재생 속도 및 `Play sample`/`Silence sample`, `hdr_display_mode`(필드 `54`), `AddFavoriteChannelModal`, `show_active_now`(`PrivacyPreferences` 그룹 `80` 필드 `2`) 구현.
- Wave 5 완료(`5649224ec`, `91930a4c4`, `d66576ccf`, `b90158d99`): 알 수 없는 protobuf 그룹(wire type 3/4) 보존·`with_spellcheck` 가드(Codex T3 PASS), `saturation_factor`·`screen_reader_announce_new_messages`·`skip_p2p_join_confirm` + FIFO `synced_preferences_queue_tail` + `synced_preferences_in_flight` RAII 가드 + `visual_content` Acquire 읽기 순서(Codex T3 PASS), `accessibility-video-seek-thumbnails` 로컬 저장(`parity actions` `empty=10`), `DiscoveryGuildContextMenu`(`Report community`/`Copy community ID`).
- Wave 6A/6B 완료(`7ccff18f9`, `a900b802d`): `MediaButtons` 첨부 호버 툴바·GIF 배지·만료 표시줄 연동, `desktop-source-maps` 로컬 저장(`parity actions` `empty=9`).
- Wave 7 완료(`34c53e2c4`, `f05db0201`, `d5e238bb9`, `69320cde3`): `MessageActionBar` Shift-to-expand, 임베드 인라인 `Suppress embeds` 버튼, `ExpressionAutocomplete` 스티커·저장 미디어 소스(`advanced_modals.rs` 스위치 전체 연결 완료), 초대 미리보기 `ALIGNMENT_MIN_WIDTH`(1600px) 가드, 메시지 컨텍스트 메뉴 단축키 배지(`show_context_menu_shortcuts`).
- Wave 8 완료(`6c156bca6`, `6ccb8fc81`, `6e0075d14`, `792fdd6b2`): `accessibility-smooth-scrolling` → `smooth_wheel` 4곳 연동, `DebugMessageModal` `"Message AST"` 탭(파싱 시간 포함), 검색·번역·이미지 역검색 프로바이더 설정 대화형 전환 및 번역 서브메뉴 필터링, `MediaContextMenu` 이미지 역검색 항목 추가, `ReactionsModal` `:name:` 툴팁.
- Wave 9 완료(`536f7b6c2`, `0d5e49678`, `5545ec0fb`): `ReactionsModal` 이미지 역검색 및 반응 0건/삭제 시 자동 닫기, 입력창 선택 텍스트 웹 검색·번역 컨텍스트 메뉴 액션, `GuildExpressionsModal` List/Grid 레이아웃 전환 토글.
- 검증: `dev.py check` PASS, `reactions_modal` 3건·`message_actions`·`tests_menus` 6건·`guild_emoji` 3건 통과, `parity actions` `empty=9`.
- Wave 10B 완료(`70ed5eb1a`): `Ctrl+Shift+G`로 GIF 검색 활성 여부와 관계없이 저장 미디어 탭을 열고 닫는다. `dev.py check` 및 `tests_emoji_picker` 14건 통과.

## Decisions
- `USER_SETTINGS_UPDATE`에 서버 버전/출처 ID가 없으므로, `PATCH` 대기 중 동일 `prior` 값으로의 원격 복귀는 지연 에코와 구분 불가(원본 `trusted_domains`와 동일한 프로토콜 제약으로 주석 명시).
- 발신 URL 정규화는 원본 `UrlSanitizationUtils.ts` URL 경계를 유지하며 후행 ASCII·CJK 문장부호만 제거한다.
- MP4 GIFv 임베드는 인라인 포스터 렌더를 위해 `source: None`을 유지하되, 저장/즐겨찾기용으로 `MediaView::save_url`을 별도 전달한다.
- `parity actions`/`layout`은 `python -I tools/client/dev.py`로 실행하며 `--json`을 지원한다.
- 캐시(`state.channels`) 누락만으로 즐겨찾기를 일괄 삭제하는 기능은 게이트웨이가 보관 스레드를 캐시에서 제외해 오삭제 위험이 있으므로 보류한다(개별 `Remove from favorites` 유지).

## Blockers / WIP
- Wave 10A(T3, 미커밋): AGY의 탈퇴 모달·sudo·REST 변경을 보존했다. 앱·코어 `leave_guild` 각 1건은 통과했지만, 서버의 `GuildBaseController`가 메시지를 먼저 삭제하고 `GuildMemberOperationsService::leaveGuild`에서 소유자를 거절할 수 있어 독립 검토에서 커밋을 보류했다.
- 서버 측 Cassandra CAS 원자성(`fluxer_api`)은 클라이언트 범위 밖이다.
- 재시작 후 `FavoriteMeme` API 응답에 원본 페이지 URL이 없어 서버 복사본 CDN URL과 원본 임베드 URL 매칭은 상위 API 제약이다.
- 골든 4종 웹 `DOM_DUMP` 대 네이티브 `probe_inspect` 실측(`parity layout`)과 실서버 2계정 음성·화면 공유 검증은 시험 터널 복구 대기 중이다.

## Next Steps
1. Wave 10A는 서버의 삭제 순서·부분 실패를 해결하고, UI가 지연된 `GuildLeft` 이벤트의 멤버십 세대를 확인하도록 수정한다. MFA 계정에는 웹에서 탈퇴를 완료하도록 안내한 뒤 T3 독립 검토를 다시 받는다.
2. 시험 터널 복구 후 2계정 미디어 실기 검증과 골든 `parity layout` 실측 수행.
