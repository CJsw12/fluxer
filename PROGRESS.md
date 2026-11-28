# PROGRESS

현재 상태, 인계, 다음 작업 순서를 관리한다. 계획(마일스톤·남은 작업량·속도 전략·완료 추정)은 `docs/UI_PARITY_ROADMAP.md` 한 곳에 있고, 배치 단위 대기열은 지시 세션 상태(`director_ctl.py boot`)에 있다. 이전 기록은 `docs/archive/*.local.md`(Git 제외)에 보관한다.

## 새 세션 시작 순서 (모든 도구 공통)

1. 상주 지시 세션이면 `python -I tools/agents/director_ctl.py boot`부터 실행하고 `tools/agents/DIRECTOR_PLAYBOOK.md`를 따른다. 그 밖의 세션은 도구별 지침(Claude: `CLAUDE.md`, Antigravity: 전역 `~/.gemini/config/GEMINI.md`) → `AGENTS.md`(공통 규칙·상시 사용자 지시) → 이 문서 → 로컬 운영 메모 `Logs/handoff/OPERATIONS.md`(Git 제외: 시험 환경·상시 실행·상태 스냅샷)를 읽는다. 명령어 모음은 `README.md`.
2. UI 작업의 규칙·컨텍스트 예산·도구 사용법·작업 흐름은 `AGENTS.md`의 "UI 1:1 작업" 절에 있다. `docs/PARITY_LAB.md`는 참고서라 통째로 읽지 않고, 필요한 절만 찾아 읽는다.
3. 상시 실행 구성(시험 서버 터널, 측정 기능을 켠 Rust 클라이언트, 비교용 공식 앱)을 `docs/PARITY_LAB.md` 10.1대로 확인·기동한다. 측정 전 점검 4가지: Rust `Status: Online`, Rust 멤버 목록 `Online—2`, CDP 9334 응답, 양쪽 마이크·스피커 켜짐(`AGENTS.md` UI 1:1 작업 1절, `verify_all.py --only precheck`).
4. 아래 Next Steps 1번부터 **사용자에게 묻지 말고 바로** 진행한다(선택이 필요하면 추천안으로 진행하고 보고에 남긴다). 사용자 선호(자율 진행·커밋·push 상시 승인·빌드 부하 제한)는 `AGENTS.md`의 "상시 사용자 지시" 절에 있다.

## 현재 상태 (2026-11-29)

- **Gen 21 (2026-11-29):** Keybinds 검색창의 644×44px 크기와 1px 테두리를 유지하고 네 모서리를 공식 앱과 같은 8px로 맞췄다. Windows app의 섹션 제목 두 곳에서 동작이 없는 링크 아이콘을 제거했다. 페이지 제목의 링크 복사 버튼은 유지했다.
- **Gen 20 (2026-11-28):** Applications와 Connections의 빈 상태를 132px 높이의 테두리 없는 레이아웃으로 맞췄다. Applications의 만들기 버튼과 문서 링크, Connections의 도메인 추가 버튼을 조정했다. 외부 계정 추가는 별도 진입점으로 유지했다.
- **Gen 19 (2026-11-28):** 마크다운 인라인 코드에 다크·라이트 테마 토큰과 외곽선을 적용하고, 코드 블록에 GitHub 구문 강조 팔레트를 연결했다. 취소선 색과 Rust 매크로 개별 색상은 TextView와 Syntect 어댑터의 공개 범위에 제한이 있다.
- **Baseline:** 브랜치 `desktop-rs`(작업), `main` = `upstream/main`(`3608a387c`). 주력은 `fluxer_client/`(Rust GPUI + gpui-kit). 음성·화면 공유는 헬퍼 `fluxer_client/voice_worker`(LiveKit, 정적 CRT). `fluxer_desktop_rs/`는 WebView2 전환기 셸.
- **Done(2026-11-26, Feature 1~10):**
  - `76723c648`: 설정 탭(Windows app 분리·Connections·Applications 조회·Privacy 보강·사이드바 `.flx()`, `750 tests`, `210 icon sites`).
  - `226e8dc36`: Keybinds 편집기·단축키 영속화·런타임 연동(`Theme.background_modifier_accent`, `754 tests`, `225 icon sites`).
  - `19a444ca7`: 명세 루프 확장 4장면(`voice-channel`, `friends-list`, `threads-panel`, `light-theme`, 10.5 복원 가드, `755 tests`).
  - `6e5551ffc`: 남은 수치 차이 수렴(마크다운 22/24px line-height·`message-group`·`-10.78px`·`#635fe3`·DM 각주·`spec_baseline.json` 하향 래칫, `756 tests`).
  - `ba88d064b`: M9.11 테마 토큰 자동 생성(`theme_tokens_generated.rs` dark 654·light 656 / 682 RGBA, `Theme::from_kind`, `757 tests`, 릴리스 SHA256 `1bc86b64`).
  - `06811e7dd`: M9.9 공식 아이콘 수확(`official_icons.json` 244건, `icon_manifest.json` verified 80→113·unverified 145→112, `app_icons_load`, `check_icons.py --selftest`).
  - `a47e88a9d`: M9.1 조작 요소 추출기(`extract_interactions.py`, `interactions.json` 5개 범주 770건: present 53·missing 643·differs 74·후속 717건).
  - `0f3c2a4b3`: M9.7 요소 픽셀 MAE/SSIM·상위 10개 `worst_crops/` + M9.8 확장 스타일·`style_pixel_audit` (22개 장면 `spec_gate` 0회귀).
  - `11d879106`: M9.5 화면 공유 선택(`ScreenSharePicker`)·화질/FPS/코덱/비트레이트·`"<이름>'s screen · <height>p <fps> FPS"`·`ActiveSpeakers`·`share_check.py --launch-rust`/`voice_audio` (`voice_worker` 14 + 워크스페이스 760 = 774 tests, 릴리스 `9a3b3479`, 워커 `9ada6a5a`, `check_resize` 25/25, `check_surface_parity` 10/10, `state_matrix --strict`, `spec_gate` 22개 장면 0회귀).
  - M9.10·M9.12·M9.13·M9.6 문서화 및 도구 반영: `FLUXER_DISABLE_MODULE_UPDATES=1` 문서화, `spec_official.mjs`·`compare.py` 버전 경고(`version_warning`), M9.12(`gpui-pre 0.3.12` 헤드리스 렌더 미지원 결정)·M9.13(웹뷰 혼용 기준), M9.6 `verified` 기준 진행도(`progress.json`, `progress_svg.py`, 배지·지도·`README.md`).
- **Decisions:**
  - 1:1 판정은 공식 데스크톱 앱 실측 수치가 기준이다. 스크린샷 육안 비교는 마지막 확인용, 정규식 감사·합성 갤러리는 보조다.
  - 비교 기준 앱은 포터블 공식 데스크톱 사본(다크, tester2)이며 자동 업데이트 방지를 위해 `FLUXER_DISABLE_MODULE_UPDATES=1`을 사용한다. Rust는 tester1이므로 본인 시점·상대 이름·색 차이는 결함이 아니다. 사용자 개인 공식 앱은 조작하지 않는다.
  - 색은 하드코딩하지 않고 `ThemeVariableManifest.ts`에서 자동 생성한 `theme_tokens_generated.rs`와 `Theme` 필드를 사용한다(다크·라이트 모두).
  - 공식에 있지만 Rust 기능이 없는 메뉴 항목은 보이게 두고 각자 고유 핸들러(메뉴 닫기만)와 `TODO(backlog)`를 단다. 핸들러 복붙·숨은 호버 버튼은 금지.
  - Windows MSVC에서 `libwebrtc`가 정적 CRT를 요구해 LiveKit·오디오는 헬퍼 프로세스로 분리한다(비공개 JSON-lines IPC, 토큰 argv·로그 금지).
  - M9.12: `gpui-pre 0.3.12`의 `TestWindow::render_to_image`가 `HeadlessRenderer` 미설정으로 동작하지 않으므로 구조적 `TestAppContext` + 동일 데스크톱 실기 프로브 스크린샷 체계를 유지한다.
  - M9.13: 핵심 UI(채팅·레일·사이드바·설정·팝오버·음성 스테이지/화면 공유 뷰어)는 네이티브 GPUI를 유지하고, 향후 고비용 리치 임베드 등만 WebView2 혼용 후보로 제한한다.
  - 실행 구조: 지시 세션(Claude Opus 고정)이 배치를 고르고 브리프를 쓰며, Codex·Gemini 배치 워커가 구현·검증·커밋한다(`tools/agents/DIRECTOR_PLAYBOOK.md`, `AGENTS.md` 상시 사용자 지시).
- **Blockers:**
  - M9.5 화면 공유: 2026-11-28 `share_check` 양방향·시스템 오디오 통과(`5886bc915`, 워커 보고). 지시 세션의 결과 재확인과 M9.10 버전 정렬이 남았다.
  - 마크다운 인라인 요소(굵게·인용·목록·코드 등)는 gpui-component `TextView`가 그려 측정 태그를 붙일 수 없고, `println!` 매크로 색·취소선 불투명도·인라인 코드 inset도 TextView·Syntect 어댑터 공개 범위에 막혀 있다.
  - T3 대기: 알림 설정 덮어쓰기(F1-C), 화면 공유 오디오 설정 영속화(F2-pref), 개인정보 설정. 다른 계열 독립 검토가 필요하다.
  - 사람·하드웨어가 필요한 항목: 한글 IME 조합, OS 알림·소리, Windows Hello·FIDO2 실기, 장시간 부하, DM 통화 실제 음성.

## Next Steps

순서는 `docs/UI_PARITY_ROADMAP.md` 4.3(속도 전략)과 2절(열린 마일스톤)을 따른다. 배치 대기열(Gen 23~25 등)은 지시 세션 상태에서 관리한다.

0. **배치 대기열 진행(M10).** 사용자 제보·회귀 → 스크린샷 픽셀·hover 차이 → 공용 컴포넌트 순으로 고르고, 보고에 화면 변화와 전후 스크린샷을 넣는다.
1. **속도 전략 1~3.** V2 수치 차이 자동 패치 도구와 V3 공식 명세 일괄 캡처를 도구 배치로 진행한다. V1(GPUI 단순 수치를 DeepSeek에 위임)은 사용자 승인 후 적용한다.
2. **공용 컴포넌트 일괄 이식(S1·S4).** Button → Switch·Checkbox·ContextMenu를 공식 CSS 수치와 코드젠으로 이식한다.
3. **M9.5 완료 처리와 M9.10 버전 정렬.** 결과 JSON으로 `share_check` 통과를 재확인해 M9.5를 닫고, 비교 앱·시험 서버·저장소 기준 빌드를 맞춘다.
4. **M12 T3 경로.** F1-C, F2-pref, 개인정보 설정을 다른 계열 독립 검토와 함께 진행한다.
5. **병렬화와 기능 검증 자동화(S5·S8·S6).** worktree 병렬 구현 + `measure.lock`, 기능 시나리오 러너, Rust 다중 인스턴스 순으로 도입한다.
6. **사람·하드웨어 실기 검증(M11).** 확인한 항목만 `docs/progress/progress.json`의 `verified`를 올리고 `python -I scripts/progress_svg.py`로 배지를 갱신한다.

## 미디어 검증 경계

- H.265는 로컬 LiveKit에서 Chrome·Rust 수신, 재구독 복구를 확인했다. 실제 Fluxer 채널·별도 기기·Rust UI 영상 표시·화면 오디오·E2EE·장시간 성능은 미검증이다.
- 화면 공유는 M9.5 1차 자동 시험(`share_check.py`)에서 양방향 통과(Rust→공식 2560×1440 약 14fps, 공식→Rust 색 결함 수정 후 통과)했고, 2차(`11d879106`)로 공유 대상 선택(`ScreenSharePicker`)·화질/FPS/코덱/비트레이트·뷰어 헤더(`"<이름>'s screen · <height>p <fps> FPS"`)·`ActiveSpeakers` 및 Rust 측 실기 피커/`Go Live`/`LIVE`/`speaking_state`까지 검증했다. 양방향 `share_check` 최종 통과는 공식 비교 앱(`Web 2026.1124.64728`)과 테스트 서버 버전 정렬 후 재검증이 필요하다.

## 문서 지도

- 활성: `README.md`(개요·명령), `PROGRESS.md`(이 문서), `docs/UI_PARITY_ROADMAP.md`(단일 계획서: 마일스톤·남은 작업량·속도 전략·완료 추정), `docs/PARITY_LAB.md`(검증 방법·운영 가이드·외부 사례, 참고서), `docs/rust_client_core/{GATEWAY_PROTOCOL,REST_AND_AUTH,STATE_MODEL}.md`(코어 레퍼런스), `docs/progress/progress.json`(기능 추적).
- 로컬 보관(Git 제외, `docs/archive/*.local.md`): 이전 진행 기록, 끝난 M1~M8 상세, 이전 단계 계획서, 비공개 조사. 작업 기준으로 삼지 않는다.
