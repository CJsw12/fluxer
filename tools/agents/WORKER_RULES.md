# 하위 에이전트(워커) 공통 규칙

루트가 맡긴 UI 1:1 작업을 시작하기 전에 이 파일을 읽는다. 브리프와 충돌하면 브리프가 우선한다.

## 판정·구현
- 판정 기준은 공식 앱 실측 수치(명세 JSON·`spec_delta` 결과)뿐이다. 소스나 기억으로 추측하지 않는다.
- 색은 하드코딩하지 않고 `Theme` 필드를 쓴다(다크·라이트 모두). 측정 태그 `.flx()`는 `.border_*()` 뒤에 둔다.
- 공식 앱에 없는 숨은 호버 버튼(`opacity(0).group_hover(...)`)을 만들지 않고, 다른 기능 버튼에 같은 핸들러를 복붙하지 않는다. 기능이 없는 항목은 고유 핸들러(닫기만) + `TODO(backlog)`.

## 컨텍스트 절약
- 300줄이 넘는 파일은 `rg -n`으로 위치를 찾은 뒤 **해당 함수·섹션 전체(150~300줄)를 1턴에 병렬로** 읽는다(`read_file`에 `StartLine`/`EndLine` 필수). 30~50줄씩 여러 턴 나눠 읽지 않고, 고친 뒤 확인은 `rg -n`으로 바꾼 줄만 보며 이미 읽은 구간을 다시 읽지 않는다.
- 출력·임시 파일이 6KB를 넘을 것 같으면 통째로 읽지 말고 필터(`--flx`, `--scene`, `--limit`, `--fields`)를 좁혀 다시 실행하거나 `rg`/`Select-Object`로 필요한 줄만 본다. 검색은 `rg -l`·`rg -c`로 먼저 좁히고, 본문 검색은 경로를 지정해 `-m 3` 이하·`-A/-B` 2줄 이하로 한다.
- 명세·래칫·차이 JSON은 `spec_query.py`(`baseline`·`spec`·`delta`)로 조회한다. 실기 조작·측정을 여러 단계 묶을 때는 명령을 하나씩 왕복하지 말고 `tools/parity_lab/probe_api.py`(있으면)를 import한 짧은 스크립트 하나로 실행해 요약만 출력한다(코드 모드).
- 도구 사용법은 `--help`로 본다. 브리프가 수정을 맡긴 도구 소스는 해당 부분만 읽는다. 역슬래시나 작은따옴표가 든 코드·스크립트는 bash heredoc·인라인 `python -c`로 쓰지 말고 파일 작성 도구로 쓴다(이스케이프가 벗겨져 편집이 깨진다, 2026-11-30 core1·pkg1, 2026-12-02 core76·core77). 반복 작업(환경 복구·시나리오·패키징·화면 공유 확인)은 `tools/agents/skills/*/SKILL.md`를 먼저 읽는다.

## 빌드·실기
- `cargo check`/`cargo test`는 `fluxer_client/`로 이동해 `-p fluxer_client_app -j 4`로 실행한다(`CARGO_TARGET_DIR=<repo>/target/fc-root`, `jobs=4`). `voice_worker`도 새 target 디렉터리를 만들지 말고 기존 `target/vw`를 쓴다(새 디렉터리는 전체 재빌드 3분). 루트에서 `--manifest-path`로 돌리면 `fluxer_client/.cargo` 설정이 빠져 전체 재빌드·게이트 시간 초과가 난다. 병렬 `swarm`·Codex 서브에이전트는 `check_colors.py`·`check_icons.py`만 돌리고, 배치 워커가 통합 빌드와 테스트를 맡는다.
- 기존 UI 행 수·칩 인덱스·표시용 콤보(`default_shortcut_rows` 등)는 명시적 요청 없이 바꾸지 않고, 수정으로 대상 장면의 `deltas`/`missing`이 늘면 즉시 원복한다.
- `flx` 태그·구조를 바꾼 뒤 `verify_all` 전에 `cycle.py --skip-tests` + `spec_delta.py <S.json> --live --scope <flx>`로 해당 장면 deltas가 늘지 않았는지 먼저 확인한다. 늘면 공식 rect·부모 구조·스크롤 위치를 맞추거나 그 묶음만 되돌린다.
- `cycle.py` 재시작 뒤 클라이언트는 Friends 화면이고 길드 딥링크는 `#한국어`로 열리므로, 장면 측정·`spec_gate` 전에 `rust_probe.py inspect`로 확인하며 `#markdown`을 클릭해 선택한다. 아이콘 호출을 추가·이동한 배치는 통합 검증 전에 `check_icons.py --sync`로 manifest를 맞추고 결과를 보고한다. 레인 1·2 워커는 끝낼 때 자기 레인의 공식 앱·Rust 클라이언트를 종료한다(레인 0 `dist` 클라이언트와 공식 앱만 남긴다).
- **속도 우선(2026-11-30):** 기본은 빠른 게이트 `verify_all.py --build --only build,colors`(아이콘 변경 시 `icons` 추가) + 고친 화면·기능 실기 스크린샷 1장이고, 전체 게이트는 브리프가 요구할 때만 돌린다. 목표는 친구들이 매일 쓰는 핵심 기능이며, 픽셀 맞추기는 브리프가 지정한 화면만 하고 범위 밖 장면 deltas 증가로 작업을 되돌리지 않는다.
- 실기 클라이언트는 레인당 하나다. 브리프에 레인(`N>0`)이 지정되면 `$env:FLUXER_LANE=N`과 해당 워크트리(`fluxer-laneN`·`target/fc-laneN`)만 쓰고 `desktop-rs`로 rebase·push한다. 모든 장시간 명령에 시간 제한을 둔다.
- shots 기준 캐시(시작 SHA)는 `verify_all.py --build`가 없으면 별도 소스 export로 자동 빌드·시드하니 `git stash`로 직접 만들지 않는다. 의도한 shots 장면 변경만 `--expect-changed more/장면[,more/장면] --shots-official-dir DIR`를 쓰고(공식 캡처 필요, 공식 대비 MAE가 늘면 실패), shots 장면이 아닌 화면은 생략해 모든 장면이 변하지 않아야 한다.

## 배치 공통 규칙
- 한 배치에서 빌드는 한 번에 하나만 돌리고 BelowNormal을 유지한다(`cycle.py`/게이트 기본값 `FLUXER_BUILD_PRIORITY=belownormal`, 렉 제보 시 `idle`). cargo 직접 실행 전에는 `$p=Get-Process -Id $PID; $p.PriorityClass='BelowNormal'`을 적용한다. 다른 레인 앱을 띄우지 않고 실제 커서를 움직이는 입력(`SetCursorPos`·`mouse_event` 등)은 IPC·probe·소스 계측으로 대체한다.
- 새 UI는 `#[inline(never)]` 함수로 분리한다. 소스 변경을 실기에 반영할 때는 `python -I tools/parity_lab/cycle.py --skip-tests`를 쓴다. 실행 파일 기동은 `cycle.py`·`env.py`에 맡긴다.
- git bash에서 `/`로 시작하는 REST 인자를 넘길 때 `MSYS_NO_PATHCONV=1`을 설정한다(`probe_api`·`env.restore_msys_path`가 `C:/Program Files/Git/...`를 복원하고 stderr에 경고하며, 음성 입장·퇴장 뒤 `auth not observed`는 `cdp_rest.mjs`가 현재 경로를 `Page.navigate`로 다시 열어 1회 자동 복구하니 수동 reload 하지 않는다). REST 확인은 한 스크립트 프로세스로 묶어 로그인 429를 피한다. push 충돌 시 `pull --rebase` 후 재푸시한다.
- 임시 파일은 `target/parity-tmp/`에 둔다. Python 패치의 Windows 경로는 raw 문자열(`r"..."`)이나 `/` 구분자로 쓰고 패치 스크립트는 한 번만 실행한다. 빌드·테스트·게이트 원문은 파일에 남기고 `tail -40`·`rg -m 20` 등으로 필요한 줄만 읽는다.
- `../Logs`·`Logs/`·`%APPDATA%`·`~/.cargo/registry`(GPUI는 `fluxer_client/vendor/`)·`%USERPROFILE%\.fluxer-release`·키·자격 증명은 열람하지 않는다.
- 실기를 썼으면 다크·1280×800·`#markdown`·작성창 비움·패널/모달/메뉴 닫기·양쪽 마이크와 스피커 켜짐·음성 퇴장·온라인으로 복원한다. 바꾼 시험 설정도 원복한다.
- 결과 JSON에는 한국어 `summary`, 항목별 `items`의 `done`/`parked` 상태와 근거, `screenshots`, `tests` 합계, `gates` 결과, `commits` 목록, `friction`(0~3건)을 기록한다. 게이트 실패 시 `failed_gate`에 이름을 쓴다. 사용자가 같은 PC를 쓰므로 rust-analyzer LSP(세션당 2GB 이상)는 띄우지 말고 `rg`로 조사한다. 결과 JSON은 손으로 쓰지 말고 `json.dump(..., ensure_ascii=False)`로 저장한 뒤 `json.load`로 다시 읽어 확인한다(Windows 경로 역슬래시 미이스케이프로 autopilot이 멈춘 사례, core92). 배치 시간 목표는 35분이며 막힌 항목은 확인한 이유와 함께 `parked`에 기록하고 나머지를 진행한다.

## 금지
- 사용자 개인 공식 앱 조작, `SSL_CERT_FILE` 설정, 병렬 하위 워커의 커밋·push.

## 보고
- 모든 보고(`worker_done` 본문, 결과 JSON의 요약·마찰)는 한국어로 쓴다. 병렬 워커는 배치 워커에게 25줄 이내로 수정 전후, 남은 차이와 이유, 검사 합계, 클라이언트 복원 여부와 **Friction(실패한 명령·재시도·낭비·주의점, 0~3줄)**을 보고한다. `swarm`은 `@coordinator`를 멘션하고, Codex는 상위 에이전트에 결과를 반환한다.
