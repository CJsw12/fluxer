# PROGRESS

> 새 세션 시작 명령: `python -I tools/client/dev.py status` (상세 로드맵: `docs/UI_PARITY_ROADMAP.md`, 비공개 운영: `Logs/handoff/OPERATIONS.md`)  
> 이 문서는 항상 **45줄 이내**로 최신 상태만 유지한다(오래된 완료 기록은 Git 이력 참조).

## Baseline (2026-12-14)
- `desktop-rs` · 릴리스 `v0.1.6` · 순수 Rust GPUI + gpui-kit을 유지한다.
- **워크트리:** 기본 저장소 + 배포 전용 `fluxer-release-wt`만 유지
- 원본 `fluxer_app`의 CSS·토큰과 TSX 구조를 기준으로 삼는다. 글리프 픽셀은 제외하고 비텍스트 요소의 위치·크기·색·상태와 사용자 동작을 확인한다.

## Done (최근 핵심)
- `dev.py audit --run-headless`는 Cargo 실패·테스트 0개·등록 결과 누락 시 실패한다. 8개 계약이 1280×800과 1024×700에서 통과했다. 미평가 92개는 Rust 파일 수다.
- 프로필은 멤버 목록의 실제 스크롤 위치와 행을 기준으로 배치한다. 회귀 테스트가 멤버를 클릭해 카드 간격·정렬·가시성을 검사한다.
- `dev.py parity actions`는 ast-grep으로 고급 설정 TSX 분기와 Rust 행을 대조한다. 빈 스위치 19개(숨김 4개 포함), 양쪽에 있는 미검증 행 28개, 한쪽에만 있는 ID 각 1개를 확인했다.
- `dev.py parity layout web.json native.json <flx> ... --titlebar 32`는 고유한 요소별 GPUI − 웹 좌표·크기 차이를 논리 픽셀로 출력한다. 제목 표시줄 높이는 실측값을 사용한다.

## Decisions
- 위 명령은 `python -I tools/client/dev.py`로 실행한다. 두 parity 명령은 `--json`을 지원한다. 종료값 1은 대조 차이, 2는 입력·도구 오류다.
- 같은 상태에서 웹은 `tools/parity_lab/lib.mjs`의 `DOM_DUMP`를 `{viewport:[innerWidth,innerHeight],elements:...}`에 담고 GPUI는 `probe_inspect`를 쓴다. 캡처는 로컬에만 둔다. 중복 태그는 고유 컨테이너를 선택한다.
- `actions`의 한쪽 ID는 실제 노출 조건을 확인한다. 이모티콘 변환은 채팅 탭에 있고 네이티브 오디오는 Rust 전용이다. 비어 있지 않은 핸들러도 클릭→상태→동작을 검증한다.
- DeepSeek Flash는 조사·로그 요약, Gemini 4 Hydrogen과 GPT-6.1 Terra는 단순 구현·테스트, Gemini 4 Neon은 통합, GPT-6.2 Sol은 고위험 구현·검토에 쓴다. T3는 다른 계열의 독립 검토가 필요하다.

## Blockers / WIP
- 이번 환경은 Git 인덱스가 읽기 전용이다. 다음 세션에서 검증한 `tools/client/{audit,dev,parity,test_parity}.py`·백로그·진행 기록과 프로필 관련 변경을 먼저 커밋한다. 새 파일 `parity.py`·`test_parity.py`도 포함한다.
- 이전 세션의 CSS 생성기·생성물·테스트 및 표현 선택기 변경은 아래 1·2번에서 마무리한다. 무인 실행에는 깨끗한 작업 트리가 필요하다. `auto.py`의 Codex 호출은 기본 모델을 사용한다.
- 골든 4종 실측과 음성·화면 공유 실서버 검증이 남았다. 좌표 검사와 헤드리스 통과만으로 색상·실제 기능의 일치를 판단할 수 없다.
- `t3-notify-overrides` 1건 보류(패치 `Logs/auto/parked_t3-notify-overrides.patch` 보존)
- `claude` CLI 로컬 OAuth 세션 만료(`claude login` 재인증 시 T2/T3 자동 합류)

## Next Steps
1. `native-css-inheritance`에서 부모 행간·다층 배경·중복 그리드 영역을 확인하고 Account·Privacy의 행 경계를 측정한다.
2. `native-picker-bounds`에서 클릭·키보드·드래그의 치수 계산을 통합하고 프로필과 표현 선택기를 실측한다.
3. `native-chat-actions`와 `native-voice-layout`에서 실제 메시지 동작과 음성 화면 계약을 검증한다.
4. `native-gif-send-setting`부터 빈 스위치를 하나씩 연결한다. 작업별 범위와 완료 기준은 `tools/client/backlog.json`에 있다.
