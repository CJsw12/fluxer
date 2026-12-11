# PROGRESS

> 새 세션 시작 명령: `python -I tools/client/dev.py status` (상세 로드맵: `docs/UI_PARITY_ROADMAP.md`, 비공개 운영: `Logs/handoff/OPERATIONS.md`)  
> 이 문서는 항상 **45줄 이내**로 최신 상태만 유지한다(오래된 완료 기록은 Git 이력 참조).

## Baseline (2026-12-12)
- **브랜치:** `desktop-rs` (`origin/desktop-rs` 동기화 완료) · **최신 릴리스:** `v0.1.4` (`013a41957`)
- **워크트리:** 기본 저장소 + 배포 전용 `fluxer-release-wt`만 유지
- **코드젠 규모:** 공식 CSS 모듈 **91종** → 타입 안전 줌·테마 연동 GPUI 스타일 함수 **1,354개** 자동 생성

## Done (밤샘 자율 실행 1~3차 완료)
- **프로필 팝아웃 재감사 진행:** CSS 등록과 배너·배지·섹션·메시지 푸터 정렬, 정적 검사와 프로필 테스트 22건 통과. 메모 액션 및 본인 프로필 편집 푸터는 추가 정렬이 필요하며 커밋하지 않았다.
- **고급·단축키·접근성 설정 재감사:** 공식 CSS 모듈 3개와 설정 행·음성 미리보기 스타일을 정렬하고 정적 검사 및 설정 테스트 52건을 통과했다 (`audit-settings-advanced-keybinds-a11y`, 러너 커밋 대기).
- **알림 설정 재감사:** 공식 CSS 모듈 4개와 섹션·소리 행을 정렬하고 정적 검사 및 설정 테스트 52건을 통과했다 (`audit-settings-notifications`, 러너 커밋 대기).
- **파이프라인 개선 (`meta-improve-35`, 커밋 대기):** 미지원 CSS 선언을 속성별 빈도로 요약하여 검토 출력량을 줄였다. 정적 검사, 코드젠 테스트 9건과 테마 테스트 14건이 통과했다.
- **기반 전환:** `core95`·`core98` 통합, 레거시 122파일(64,178줄)·여분 워크트리 3개·`target/` ~35GB·`FluxerEnvBroker.cmd` 제거, 소스 기반 4테마 토큰 생성·`dev.py`·4도구(`opencode`·`codex`·`claude`·`agy`) 자율 루프 구축
- **1차~3차 자율 구현 (20건 커밋·push):**
  - 공용 프리미티브 및 설정·메뉴 적용: `Checkbox`, `RadioGroup`, `Modal`, `Button`, `FormSwitch`, `Tooltip`, `Slider`, `ContextMenu`/`MenuItem`, `FormCombobox`, `Tabs`/`LiveBadge`/`MentionBadge`
  - 핵심 화면 CSS 코드젠 등록·적용: `ChannelHeader`, `Composer/Textarea`, `UserArea`, `MemberList`, `ChannelList`(4모듈), `MessageActionBar`/`Reactions`/`Attachments`, `VoiceControlBar`/`ConnectionStatus`, `GuildRail`, `Friends`/`DMList`, `SearchPanel`
  - 자가 개선(`META`) 4회: `color-mix`·`#hex/rgb(a)`·단색 `background`, `calc`/`min`/`max` 평가기, 방향별 `border-*`·4값 `border-radius`·`composes:`·`ellipsis`·`inset`·`align-self`, 4테마 `palette_rgba` 토큰 자동 매핑(`meta-improve-29`, 미지원 528→494건·미매핑 색상 46→22건, 파서 테스트 8건)
  - T3 교차 검토 통과: `t3-screen-share-prefs`(`051d3d773`, `codex` 구현 → `agy:gemini-4-neon-high` 검토 PASS)
  - 구조 재감사 진행: `screen_share_modal` (`fb19e58d5`), `voice_stage.rs`·`stream_popout.rs` (`4b9fb03a0`, 6모듈), `settings/mod.rs`·`sidebar.rs`·`overlay.rs` (`e47ca9f23`, 5모듈), `settings/account.rs`·`profile.rs` (`f7d9627d3`, 13모듈), `settings/privacy.rs`·`common.rs` (`audit-settings-privacy`, 7모듈 등록·통신 Custom 옵션/스위치 추가·경고/선택/데이터 요청 CSS 정렬 완료)
- **전수 회귀 검증 통과:** 총 **1,286건 통과, 0건 실패** (`app` 751, `core` 364, `voice_worker` 63, `markdown` 38, `update` 36, `theme` 14, `i18n` 10, `codegen_css` 7, `devserver e2e` 3)

- **음성·영상 설정 재감사:** CSS 모듈과 장치 선택·슬라이더·마이크 테스트·카메라 배치를 정렬하고 정적 검사 및 설정 테스트 52건 통과 (`f80ba1fde`).
- **모양·채팅 설정 재감사 진행:** CSS 모듈과 미리보기·스위치 간격을 정렬하고 정적 검사 및 설정 테스트 52건 통과. 메시지 그룹 간격 슬라이더와 테마 카드 정렬은 미완료이며 커밋하지 않음.

## Decisions
- 픽셀 전수 1:1·Electron CDP 폐기 → 원본 `fluxer_app` 소스 기반 규칙 자동화 + `ui::primitives` 점진 이행
- 자율 루프: 작업당 새 세션(`opencode` T0 사전 조사 → `codex`/`claude`/`agy` 한도 기반 라우팅 → 독립 `dev.py check` → T3 다른 계열 교차 검토 → 러너 직접 커밋·push)

## Blockers / WIP
- `t3-notify-overrides` 1건 보류(패치 `Logs/auto/parked_t3-notify-overrides.patch` 보존, `agy` 교차 검토 사유 확인 후 재시도 필요)
- `claude` CLI 로컬 OAuth 세션 만료(`claude login` 재인증 시 T2/T3 자동 합류)
- 미검증: 실기 GUI 스모크(`dev.py smoke`) 및 `v0.1.4` 릴리스 패키징
- 모양·채팅 설정 변경은 WIP이며 메시지 그룹 간격 상태·핸들러와 테마 카드의 원본 정렬이 남음.

## Next Steps
0. 프로필 팝아웃 메모 액션과 본인 프로필 편집 푸터를 원본에 맞추고 실기 검증한다.
1. 모양·채팅 설정의 메시지 그룹 간격 슬라이더와 테마 카드를 완성하고 재검증한다.
2. `core95`·`core98`·밤샘 CSS/프리미티브 전환분 실기 스모크(`dev.py smoke`) 확인 후 `v0.1.4` 릴리스 게시 검토.
3. `Logs/auto/parked_t3-notify-overrides.patch` 검토 후 `t3-notify-overrides` 마무리.
4. `message_row.rs`·`emoji_picker`·나머지 화면 구조 재감사 및 CSS 적용 확대.
