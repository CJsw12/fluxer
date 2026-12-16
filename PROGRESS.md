# PROGRESS

> 새 세션 시작 명령: `python -I tools/client/dev.py status` (상세 로드맵: `docs/UI_PARITY_ROADMAP.md`, 비공개 운영: `Logs/handoff/OPERATIONS.md`)  
> 이 문서는 항상 **45줄 이내**로 최신 상태만 유지한다(오래된 완료 기록은 Git 이력 참조).

## Baseline (2026-12-14)
- `desktop-rs` · 릴리스 `v0.1.6` · 순수 Rust GPUI + gpui-kit을 유지한다.
- **워크트리:** 기본 저장소 + 배포 전용 `fluxer-release-wt`만 유지
- 불필요한 기능을 범위에서 제외하고, 원본 Fluxer와 중요 기능·디자인에서 각각 90% 이상 일치를 목표로 한다. 원본 CSS·토큰·TSX와 기존 검증을 재사용해 토큰을 절약한다.
- 업스트림 갱신은 코드 생성·변경 요약·검사를 기본 경로로 삼고, AI는 도구가 해결하지 못한 충돌과 동작 변경, 검사 실패만 처리한다.
- 음성 채널과 화면 공유의 세부 동작·화면을 원본과 최우선으로 비교하고 전체 일치율과 별도로 추적한다.

## Done (최근 핵심)
- 화면 공유 선택창에서 탭을 오가도 선택한 캡처 장치를 유지하고, 장치가 목록에서 빠지면 선택을 해제한다. 화면 공유 테스트 23개와 헤드리스 레이아웃 계약 9개가 통과했다.
- 앱·음성 워커의 `serde_json`을 `1.0.157`로, 앱의 `url`을 `2.5.9`로 갱신했다. Windows 의존성 감사에서 대상 공지 4건이 사라졌다. 기존 유지보수 종료·배포 철회 공지는 남았다.
- 원본 해상도 구간(예: `4K`)으로 화면 공유 품질을 표시하고, 헤더에 중복된 품질 텍스트와 원본에 없는 PiP 품질 배지를 제거했다.
- 화면 공유 실기 러너는 Rust에서 송출 종료 상태가 확인된 뒤 반대 방향 시험으로 넘어가며, 음성 구조 검사에서 실제 재생 확인 여부를 구분한다. 러너 테스트 6개와 헤드리스 레이아웃 계약 9개가 통과했다.
- 음성 채널 UI를 원본 동작에 맞췄다: Audio processing 중앙 모달과 VoiceDetailsPopout, 헤더의 비공식 연결 상태·참가자 수·Show Text Chat 제거 및 좌하단 채팅 아이콘, 카메라 미리보기 모달과 입력·출력·카메라·화면공유·더보기 컨텍스트 메뉴, 화면공유 720p 프리뷰와 640px JPEG 프리뷰 인코딩, 코드젠의 리사이즈 커서·flex·기본값 처리 확장을 적용했다.
- 화면 공유 실기 러너에 `--rust-window`를 추가해 Applications 탭에서 정확히 일치하는 창 하나를 고르게 했다. 선택 테스트 5개와 음성 워커 테스트 63개가 통과했다(하드웨어 테스트 1개 제외).
- 화면 공유 타일 팝아웃의 기본·최소 창에서 대체 아바타와 합성 원격 영상, 상단 고정·복귀 버튼의 위치와 잘림을 검증했다. `audit --run-headless`에 공식 `VoiceTilePopoutContent.tsx` 대응을 등록했다.
- `tools/client/auto.py` 라우팅을 `claude`(DeepSeek Flash T0)·`codex`·`agy` 3개 도구 체계로 정리했다. `dev.py check`, 팝아웃 계약, `parity actions` `empty=15`를 확인했다.
- `fd05e6db1` (`native-voice-layout`): 오프라인 음성 픽스처로 분할·리사이즈·확장·채팅 복귀 계약을 추가해 `audit --run-headless` 9개 계약(`voice_stage.rs` 포함)이 모두 통과했다.
- `d40b5b95c` (`native-gif-send-setting`, T3 Codex PASS): `accessibility.auto_send_klipy_gifs`(필드 20) Protobuf/CAS 저장·복원·실패 처리와 GIF 자동 전송/초안·Shift 클릭·Klipy/Tenor URL 정규화를 연결했다.
- `becba5d3b`: `chat-settings-skip-mark-all-as-read-confirmation` 로컬 설정과 받은편지함 확인창을 연결하고 회귀 테스트를 추가했다.
- `8d86904` (T3 교차 검토 PASS): `chat-settings-trust-domains` 양방향 확인창, 직렬화 저장, 지연 Gateway 에코 억제, 계정 간 격리, 실패 토스트와 Privacy 0 카운트를 구현했다.

## Decisions
- `parity actions`/`layout`은 `python -I tools/client/dev.py`로 실행하며 `--json`을 지원한다(종료값 1=차이, 2=입력/도구 오류).
- 같은 상태에서 웹 `DOM_DUMP`와 GPUI `probe_inspect`를 로컬 캡처로 비교한다. 중복 태그는 고유 컨테이너를 선택한다.
- Klipy 공유 URL은 서버 언펄 계약(`fluxer_common::klipy`·`fluxer_unfurl`)에 맞춰 원본 URL의 `clips` 경로를 보존하고, Tenor는 공식 `TenorUtils.ts`의 로캘/비이중 인코딩 규칙을 따른다.
- 모델 라우팅: T0는 Claude Code `deepseek-flash`, T1은 `codex`/`agy`, T2는 `agy`/`codex`, T3 교차 검토는 구현 계열과 다른 계열만 사용한다. Codex 기본값은 `gpt-6.2-sol`이며 `astra`는 기본으로 쓰지 않는다.
- T3 교차 검토는 구현 계열과 다른 계열만 허용한다. Codex가 최신 hide-muted 수정을 맡았으므로 최종 검토는 AGY `gemini-4-neon-high`가 필요하다.

## Blockers / WIP
- `chat-settings-hide-muted-channels` 기본값·길드 일괄 적용과 HTTP `204` 뒤 역순 Gateway 동기화 수정이 워크트리에 있으며 미커밋 상태다. v49 P1 2건 대응 수정과 회귀 테스트를 반영해 `dev.py check`, 코어 373개, 앱 777개 테스트, `parity actions` `empty=15`를 통과했고, 최신 수정본의 T3 교차 검토와 커밋이 남았다.
- 현재 변경에서 `channel_overrides_204` 2개와 `bulk_hide_watch` 1개가 통과했다. 권한 상향 후 AGY 독립 검토를 재시도했으나 주간 한도 초과(429)로 판정이 나오지 않았다.
- 골든 4종(프로필·표현 선택기·설정 등) 웹 `DOM_DUMP` 대 네이티브 `probe_inspect` 실측(`parity layout`)이 아직 미실행이다.
- 실서버 2계정 음성·화면 공유 검증은 시험 터널이 내려가 있고 공식 시험 클라이언트 실행 파일과 Rust 시험 프로필이 없어 대기 중이다.
- `t3-notify-overrides` 1건 보류(패치 `Logs/auto/parked_t3-notify-overrides.patch` 보존).

## Next Steps
1. AGY 한도 회복 전에는 Codex·DeepSeek로 음성·화면 공유의 독립된 차이를 먼저 해결한다. 터널과 시험 클라이언트를 복구하면 `--rust-window`와 `--source`로 시험 창을 고정해 2계정 미디어 검증을 하고, 골든 4종 `parity layout`을 실측한다.
2. AGY 한도 회복 후 `chat-settings-hide-muted-channels` 최신 수정본을 교차 검토받아 커밋한다. 같은 유형의 P1이 다시 나오면 검토를 반복하기 전에 HTTP `204`·Gateway 버전 처리 규칙부터 재정리한다.
3. 겹치는 설정 변경이 정리되면 `chat-settings-strip-tracking`, `chat-settings-save-gif-favorites`를 순서대로 구현하고 각각 다른 계열의 교차 검토를 통과한 뒤 커밋한다.
