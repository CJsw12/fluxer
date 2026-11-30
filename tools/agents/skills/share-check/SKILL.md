---
name: share-check
description: 화면 공유와 음성 오디오가 Rust 클라이언트와 공식 앱 사이에서 양방향으로 동작하는지 실기로 확인하고, 썸네일이 검게 나올 때 원인을 좁힐 때 쓴다.
---

# share-check: 화면 공유 양방향 확인

## 언제 쓰나
- 화면 공유·음성 관련 코드(`backend/voice`, `voice_worker`, 피커 UI)를 바꾼 뒤.
- 공유 썸네일이 검거나 영상이 멈춰 보일 때.

## 전제
- 릴리스 클라이언트와 voice_worker가 있어야 한다: `python -I tools/parity_lab/cycle.py --release --worker` (`package-release` 스킬 참조). debug `cycle.py`는 워커를 다시 빌드하지 않는다.
- 환경 점검 통과(`verify_all.py --only precheck`, `env-recover` 스킬). 시험 서버·계정 전용이며 실행 중에는 실기 클라이언트를 다른 에이전트가 쓰지 않는다.

## 실행
`python -I tools/parity_lab/share_check.py --guild <G> --channel <C> --out <DIR> [--attach 9334] [--launch-rust <exe>] [--restore-channel <CH>] [--source <REGEX>]`
- `--help`가 없어 인자 없이 실행하면 `KeyError: '--guild'`로 끝난다(정상 거동). `--guild`·`--channel`은 음성 채널 ID, `--out`은 결과 폴더다.
- 결과: `DIR/share_check.json`. 순서는 양쪽 음성 입장(마이크 음소거) → Rust가 새 피커에서 소스·화질 선택 후 시작 → 공식 앱이 움직이는 영상을 받는지 → 반대 방향(공식이 Rust 창을 공유, Rust가 시청) → 음성 송수신 구조 점검 → 정리.

## 판정 기준
- 양방향 모두 영상이 움직이고 색 틀어짐이 없다.
- 시청 헤더는 `<이름>'s screen`이며 `user_` 원문이 보이면 실패다.
- JSON의 각 항목이 PASS여야 하고, 육안 스크린샷 1장도 확인한다. 끝난 뒤 `env-recover`의 복원 상태를 점검한다.

## 썸네일이 검게 나올 때 점검 순서
1. 실행 중인 `fluxer_voice_worker.exe`가 현재 코드의 빌드인지 확인한다. 아니면 워커를 종료하고 `cycle.py --release --worker`로 다시 빌드한다.
2. 앱 쪽 IPC 크기 상한(320x180)을 확인한다. 썸네일 해상도가 상한에 걸리면 검게 오므로 상한 변경이 필요한지 본다.
3. 새 피커의 소스 선택 경로를 확인한다. 옛 피커 `flx`·`Go Live` 버튼 가정은 틀렸으므로 `rust_probe.py inspect`로 현재 `flx`를 보고 `share_check.py`와 맞춘다.
4. 피커에서 창 소스와 화면 소스를 모두 바꿔 시험해 소스 의존 여부를 가린다.

## 흔한 실패와 대처
- 공식 앱 음성 join이 마이크를 음소거해 두어 끝난 뒤 precheck가 실패한다 → 사용자 영역 마이크 버튼으로 복원.
- 가려지거나 최소화된 창은 캡처·입력이 거부된다. 거부를 우회하지 말고 창을 복원한다.

## 하지 말 것
- 사용자 개인 공식 앱·운영 서버에서 실행하지 않는다.
- 워커 재빌드 없이 debug 빌드 결과로 공유 동작을 판정하지 않는다.
