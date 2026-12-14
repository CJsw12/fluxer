# PROGRESS

> 새 세션 시작 명령: `python -I tools/client/dev.py status` (상세 로드맵: `docs/UI_PARITY_ROADMAP.md`, 비공개 운영: `Logs/handoff/OPERATIONS.md`)  
> 이 문서는 항상 **45줄 이내**로 최신 상태만 유지한다(오래된 완료 기록은 Git 이력 참조).

## Baseline (2026-12-14)
- `desktop-rs` · 릴리스 `v0.1.6` · 순수 Rust GPUI + gpui-kit을 유지한다.
- **워크트리:** 기본 저장소 + 배포 전용 `fluxer-release-wt`만 유지
- 원본 `fluxer_app`의 CSS·토큰과 TSX 구조를 기준으로 삼는다. 글리프 픽셀은 제외하고 비텍스트 요소의 위치·크기·색·상태와 사용자 동작을 확인한다.

## Done (최근 핵심)
- `6ed0e5a58`: `parity` CLI(`actions`/`layout`), 엄격한 `audit --run-headless`, 프로필 팝아웃 멤버 행 앵커링을 반영했다.
- `e6931ef74` (`native-css-inheritance`): 루트 1.5 행간 상속, 부모 명시 `line-height` 보존, 다층 그라데이션·충돌 `grid-area` 보고 유지, Account·Privacy 행 경계 검증을 완료했다.
- `5f6622d98` (`native-picker-bounds`): 클릭·`Ctrl+E`·탭 전환·드래그 리사이즈가 단일 `expression_picker_bounds`와 `composer-emoji-btn` 앵커를 공유한다(699/700/800px 회귀 테스트 통과).
- `a66010ecd` (`native-chat-actions`): 고급 설정 더블클릭 스위치를 실제 메시지 행(본인 편집·타인 답장·오버레이 차단·cozy/compact 경계)으로 검증했다.
- `fd05e6db1` (`native-voice-layout`): 오프라인 음성 픽스처로 분할·리사이즈·확장·채팅 복귀 계약을 추가해 `audit --run-headless` 9개 계약(`voice_stage.rs` 포함)이 모두 통과했다.
- `d40b5b95c` (`native-gif-send-setting`, T3 Codex 교차 검토 PASS): `accessibility.auto_send_klipy_gifs`(필드 20) Protobuf/CAS 저장·복원·실패 처리와 GIF 자동 전송/초안·Shift 클릭·Klipy/Tenor URL 정규화를 연결했다(`parity actions` `empty=18`).

## Decisions
- `parity actions`/`layout`은 `python -I tools/client/dev.py`로 실행하며 `--json`을 지원한다(종료값 1=차이, 2=입력/도구 오류).
- 같은 상태에서 웹 `DOM_DUMP`와 GPUI `probe_inspect`를 로컬 캡처로 비교한다. 중복 태그는 고유 컨테이너를 선택한다.
- Klipy 공유 URL은 서버 언펄 계약(`fluxer_common::klipy`·`fluxer_unfurl`)에 맞춰 원본 URL의 `clips` 경로를 보존하고, Tenor는 공식 `TenorUtils.ts`의 로캘/비이중 인코딩 규칙을 따른다.
- DeepSeek Flash(T0), Gemini 4 Hydrogen/GPT-6.1 Terra(T1), Gemini 4 Neon(T2), GPT-6.2 Sol/Codex(T3 교차 검토) 라우팅을 유지한다.

## Blockers / WIP
- 골든 4종(프로필·표현 선택기·설정 등) 웹 `DOM_DUMP` 대 네이티브 `probe_inspect` 실측(`parity layout`)이 아직 미실행이다.
- 실서버 2계정 음성·화면 공유 미디어 검증이 남아 있다(헤드리스 계약 통과와 별개).
- `t3-notify-overrides` 1건 보류(패치 `Logs/auto/parked_t3-notify-overrides.patch` 보존).
- `claude` CLI 로컬 OAuth 세션 만료(`claude login` 재인증 시 T2/T3 자동 합류).

## Next Steps
1. `parity actions`의 남은 빈 스위치 18개(우선 `chat-settings-save-gif-favorites`, `chat-settings-skip-mark-all-as-read-confirmation`, `chat-settings-hide-muted-channels` 등 실제 사용자 영향 항목)를 공식 TSX와 대조해 순차 연결한다.
2. 로컬 시험 서버에서 골든 4종 `parity layout` 실측과 2계정 음성·화면 공유 실기 검증을 수행한다.
3. 보류 중인 `t3-notify-overrides`를 재검토하거나 필요 시 새 백로그 항목을 `tools/client/backlog.json`에 등록한다.
