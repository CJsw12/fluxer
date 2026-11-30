---
name: env-recover
description: 실기 측정·시나리오 전에 시험 환경(터널·공식 앱·Rust 클라이언트)을 점검하고 깨졌을 때 복구하며, 끝낼 때 표준 상태로 복원할 때 쓴다.
---

# env-recover: 실기 환경 점검·복구

## 언제 쓰나
- 실기 측정·`scenario.py`·`share_check.py`·`spec_gate.py` 직전 점검.
- precheck 실패, 공식 앱 오프라인, 클라이언트 창 소실, 작업을 마치고 복원할 때.

## 순서 (저장소 루트, 전부 `python -I`)
1. 점검: `tools/parity_lab/verify_all.py --only precheck`
   - 확인 항목: Rust `Online`, 멤버 목록 `Online—2`, 양쪽 마이크·스피커 켜짐, CDP 9334.
   - 실패하면 `env.py heal`을 한 번 자동 실행한 뒤 다시 점검한다(`--no-heal`로 끔).
2. 상세 표: `tools/parity_lab/env.py status` (`--json` 가능). 변경 없이 보려면 `--dry-run`.
3. 복구: `env.py heal` → 그래도 안 되면 `env.py restart-client`(Rust 클라이언트를 사용자 화면에 다시 띄움).
4. 공식 앱 게이트웨이가 끊겨 tester2가 오프라인이면 CDP `Page.reload`가 필요하며 `env.py heal`이 수행한다.
5. 터널은 브로커가 30초마다 감시하고 끊기면 약 1분 안에 복구한다. 복구 직후 Rust 화면의 오류 상태(탐색 등)를 다시 시도한 뒤 측정한다.

6. `restart-client`는 기본이 dist exe라 probe 신규 필드가 없다. 현재 소스 빌드를 쓰려면 `env.py restart-client --dev`(또는 `cycle.py`)를 쓴다.
7. 공식 앱 페이지가 `visibilityState: hidden`이면(다른 창에 가림) 부팅 완료 표시가 멈춰 `__FLUXER_DEBUG__`가 없고 멤버 목록이 반쪽이 된다. `env.py`는 이제 가림 감지를 끄는 플래그(`CalculateNativeWinOcclusion` 비활성)로 공식 앱을 띄우므로, 이전 방식으로 뜬 공식 앱은 프로세스를 종료하고 `env.py up`으로 다시 띄운다.

## 판정 기준
- `env: 3 PASS`(tunnel·official·rust)와 `verify: 1 PASS`이면 측정 가능하다.
- 측정이 이유 없이 깨지면 사용자 조작·공식 앱 창의 최소화·가림부터 의심한다.

## 작업 후 복원 상태 (끝낼 때 반드시)
- 길드 `#markdown` 채널 선택(`cycle.py` 재시작 뒤에는 Friends 화면이고 딥링크는 `#한국어`로 열리므로 `rust_probe.py inspect`로 확인하고 클릭).
- 다크 테마, 음성 채널 퇴장, 마이크 켜짐(`Mute microphone` 표시).

## 흔한 실패와 대처
- **공식 앱 음성 join 스크립트가 마이크를 음소거해 둔다** → precheck가 마이크 항목에서 실패한다. 사용자 영역의 마이크 버튼을 눌러 복원한다(`rust_probe.py inspect`로 flx 확인 후 `click`). 공식 쪽 상태는 `node tools/parity_lab/mic_state.mjs`.
- `voice_official.mjs` join은 `clickText` 때문에 입장하지 못할 수 있다. 음성 시나리오는 `voice_tone.mjs`(`realClick`, 입장 전 30초 게이트웨이 대기)를 쓴다.
- `env.py heal`은 Rust 클라이언트를 재기동한다. 이어서 `cycle.py`가 실행 중인 dist exe 때문에 복사에 실패하면 클라이언트를 종료하고 다시 실행한다.
- 숨은 데스크톱(Antigravity 등)에서 돌리면 브로커(`env_broker.py`)가 대신 실행한다. 끝낼 때 "클라이언트 재기동 필요"를 보고한다.
- 접속 설정은 저장소 밖 `../Logs/fluxer-dev/env.json`이고 열람 금지다. 공식 앱은 항상 `FLUXER_DISABLE_MODULE_UPDATES=1`로 띄운다.

## 하지 말 것
- 환경이 실패한 채 측정하지 않는다(먼저 고친다).
- 같은 `heal`을 2회 넘게 반복하지 않는다. 2회 연속 실패하면 원인(터널·계정·창 가림)을 조사한다.
- 운영 계정·친구 서버, 사용자 개인 공식 앱을 조작하지 않는다.
