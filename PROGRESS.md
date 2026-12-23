# PROGRESS

> 새 세션 시작 명령: `python -I tools/client/dev.py status` (상세 로드맵: `docs/UI_PARITY_ROADMAP.md`, 비공개 운영: `Logs/handoff/OPERATIONS.md`)  
> 이 문서는 항상 **45줄 이내**로 최신 상태만 유지한다(오래된 완료 기록은 Git 이력 참조).

## Baseline (2026-12-22)
- `desktop-rs` · 릴리스 `v0.1.6` · 순수 Rust GPUI + gpui-kit을 유지한다.
- **워크트리:** 기본 저장소 + 배포 전용 `fluxer-release-wt`만 유지
- 불필요한 기능을 제외하고 원본 Fluxer와 중요 기능·디자인에서 각각 90% 이상 일치를 목표로 한다.
- 음성 채널과 화면 공유의 세부 동작·화면을 원본과 최우선으로 비교한다.

## Done (최근 핵심)
- `17bb8b6cf` Codex T3 검토 후속 수정(`919040748`): `synced_preferences` `409 Conflict` refetch/재시도 루프(`synced_preferences_gw_rev` 경합 가드 포함), `superseded` 다중 에코 카운팅, `tracking_url.rs` `form_decode`·후행 CJK 문장부호 정리, `MediaView::save_url` MP4 GIFv URL 보존 및 저장 미디어 ID 중복 검사, `RESUMED` 시 pending 유지.
- Phase B 1~4차(`b1f834e72`..`f3add0792`): `weblate` 링크, `stayInteractiveWhenUnfocused`, `confirm_before_starting_calls`·`animate_gif_picker`(Codex T3 PASS), `advanced-automatic-updates`, `tts_rate`·샘플, `hdr_display_mode`, Favorites 관리·`AddFavoriteChannelModal`, `show_active_now`.
- Wave 5 완료(`5649224ec`, `91930a4c4`, `d66576ccf`, `b90158d99`): 알 수 없는 protobuf 그룹(wire type 3/4) 보존·`with_spellcheck` 가드(Codex T3 PASS), `saturation_factor`·`screen_reader_announce_new_messages`·`skip_p2p_join_confirm` + FIFO `synced_preferences_queue_tail` + `synced_preferences_in_flight` RAII 가드 + `visual_content` Acquire 읽기 순서(Codex T3 PASS), `accessibility-video-seek-thumbnails` 로컬 저장(`parity actions` `empty=10`), `DiscoveryGuildContextMenu`(`Report community`/`Copy community ID`).
- Wave 6A/6B 완료(`7ccff18f9`, `a900b802d`): `MediaButtons` 첨부 호버 툴바·GIF 배지·만료 표시줄 연동, `desktop-source-maps` 로컬 저장(`parity actions` `empty=9`).
- Wave 7 완료(`34c53e2c4`, `f05db0201`, `d5e238bb9`, `69320cde3`): `MessageActionBar` Shift-to-expand, 임베드 인라인 `Suppress embeds` 버튼, `ExpressionAutocomplete` 스티커·저장 미디어 소스(`advanced_modals.rs` 스위치 전체 연결 완료), 초대 미리보기 `ALIGNMENT_MIN_WIDTH`(1600px) 가드, 메시지 컨텍스트 메뉴 단축키 배지(`show_context_menu_shortcuts`).
- Wave 8 완료(`6c156bca6`, `6ccb8fc81`, `6e0075d14`, `792fdd6b2`): `accessibility-smooth-scrolling` → `smooth_wheel` 4곳 연동, `DebugMessageModal` `"Message AST"` 탭(파싱 시간 포함), 검색·번역·이미지 역검색 프로바이더 설정 대화형 전환 및 번역 서브메뉴 필터링, `MediaContextMenu` 이미지 역검색 항목 추가, `ReactionsModal` `:name:` 툴팁.
- Wave 9 완료(`536f7b6c2`, `0d5e49678`, `5545ec0fb`): `ReactionsModal` 이미지 역검색 및 반응 0건/삭제 시 자동 닫기, 입력창 선택 텍스트 웹 검색·번역 컨텍스트 메뉴 액션, `GuildExpressionsModal` List/Grid 레이아웃 전환 토글.
- 검증: `dev.py check` PASS, `reactions_modal` 3건·`message_actions`·`tests_menus` 6건·`guild_emoji` 3건 통과, `parity actions` `empty=9`.
- Wave 10B 완료(`70ed5eb1a`): `Ctrl+Shift+G`로 GIF 검색 활성 여부와 관계없이 저장 미디어 탭을 열고 닫는다. `dev.py check` 및 `tests_emoji_picker` 14건 통과.
- Wave 10A 완료(`3c744da06`, `8d60b12f8`): 서버 탈퇴 성공 뒤 요청 전 메시지만 정리하고, 데스크톱은 전용 sudo 경로와 부분 실패 안내 및 재가입 세대 가드를 사용한다. API 14건·앱 3건·REST 1건, API 타입 검사·OpenAPI 검증·`dev.py check` 통과.
- Wave 10C–10E 완료(`aefe0d650`, `c9c6b54a0`, `cac81ce0e`): `voice-video-screen-share-codec` 저장 및 AV1/H.265 opt-in 연동·자동 복귀, `CustomStatusModal` 캐시/조회 프로필 bio·pronouns 미리보기, `keybinds-sync-across-devices` 로컬 저장.
- Wave 11 완료(`b6ce3dacd`, `1218332d2`, `e60956f3e`): `PrefsStore::effective_screen_share_codec()` → `ScreenSharePickerModal` 연동, 중복 `#[inline(never)]`·미사용 import·오래된 인코더 TODO 정리, `Tab`(`FocusTextarea`) 키보드 내비게이션 모드 진입(`tests_keyboard` 23건 통과).
- Wave 12 완료(`f8c08c86f`): 비-GIF 임베드 미디어 저장(`embed_index`) 연동(`MediaContextMenuTarget`/`MediaViewerItem`/`SaveMediaModal` 확장, `embed::render`에 `channel_id`·`allow_suppress` 전달). `dev.py check` PASS, `media_viewer` 15건·`tests_media_display` 5건·`tests_media_menu` 8건 통과.
- Wave 13 완료(`5782ed63c`): `Guild::toggleable_features()`에서 사용자 토글 가능 기능 8종 보존·`CLONE_STICKER_ENABLED` 파싱, `GuildExpressionsModal`에 `CloneAllowedToggle` 연동(`MANAGE_GUILD` 가드). `dev.py check` PASS, `toggleable_features` 1건·`guild_emoji` 4건 통과.
- Wave 14 완료(`5f4c3e3f2`): `POST /guilds/{g}/stickers/bulk` 스티커 업로드(320px 리사이즈·`sanitize_sticker_name`) 및 DM/그룹 DM 통화 E2EE 표시기(`dm_voice`, `VoiceE2EEIndicator` `call` variant). `dev.py check` PASS, `dm_call_e2ee`(core/app)·`bulk_create_stickers`·`guild_emoji` 통과.
- Wave 15 완료(`bf8261db8`): 이모지/스티커 모달 `ExternalPaths` 드래그 앤 드롭 업로드(`upload_expression_paths`), `misc_help` 단축키(`https://help.fluxer.app` 외부 링크 경고 연동), `advanced_modals.rs` 오래된 TODO 정리. `dev.py check` PASS, `guild_emoji` 5건·`tests_keyboard` 23건 통과.
- Wave 16 완료(`33e5cdc6f`): `GET/PATCH /guilds/{g}/vanity-url` API 및 `GuildInvitesModal` Vanity URL 카드(`validate_vanity_code`, Copy/Remove), `sidebar_menus` `Vanity URL` 메뉴 연동. `dev.py check` PASS, `vanity_url`(core/app) 통과.
- Wave 17 완료(`079098e83`): `GET /guilds/{g}/audit-logs` API(37개 `AuditLogActionType` 라벨·페이지네이션), `GuildAuditLogModal`(`VIEW_AUDIT_LOG` 가드·검색·더 보기), `sidebar_menus` `Activity log` 연동. `dev.py check` PASS, `audit_log`(core/app) 통과.
- Wave 18 완료(`5260ff52d`): `GET/POST/PATCH` 웹훅 API(`GuildWebhook`), `GuildWebhooksModal`(`MANAGE_WEBHOOKS` 가드·생성·URL 복사·채널 전환), `sidebar_menus` `Webhooks` 연동. `dev.py check` PASS, `webhook_rest`·`webhooks_modal` 통과.

## Decisions
- `USER_SETTINGS_UPDATE`에 서버 버전/출처 ID가 없으므로, `PATCH` 대기 중 동일 `prior` 값으로의 원격 복귀는 지연 에코와 구분 불가(원본 `trusted_domains`와 동일한 프로토콜 제약으로 주석 명시).
- 발신 URL 정규화는 원본 `UrlSanitizationUtils.ts` URL 경계를 유지하며 후행 ASCII·CJK 문장부호만 제거한다.
- MP4 GIFv 임베드는 인라인 포스터 렌더를 위해 `source: None`을 유지하되, 저장/즐겨찾기용으로 `MediaView::save_url`을 별도 전달한다.
- `parity actions`/`layout`은 `python -I tools/client/dev.py`로 실행하며 `--json`을 지원한다.
- 캐시(`state.channels`) 누락만으로 즐겨찾기를 일괄 삭제하는 기능은 게이트웨이가 보관 스레드를 캐시에서 제외해 오삭제 위험이 있으므로 보류한다(개별 `Remove from favorites` 유지).

## Blockers / WIP
- 서버 측 Cassandra CAS 원자성(`fluxer_api`)은 클라이언트 범위 밖이다.
- 재시작 후 `FavoriteMeme` API 응답에 원본 페이지 URL이 없어 서버 복사본 CDN URL과 원본 임베드 URL 매칭은 상위 API 제약이다.
- 골든 4종 웹 `DOM_DUMP` 대 네이티브 `probe_inspect` 실측(`parity layout`)과 실서버 2계정 음성·화면 공유 검증은 시험 터널 복구 대기 중이다.

## Next Steps
1. 시험 터널 복구 후 2계정 미디어 실기 검증과 골든 `parity layout` 실측 수행.
