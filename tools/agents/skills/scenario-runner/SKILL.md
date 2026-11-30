---
name: scenario-runner
description: 핵심 기능(메시지·DM·초대·채널·음성 등)을 실기로 끝까지 시험하는 시나리오를 실행·추가하거나 probe_api 코드 모드 스크립트로 실기 조작을 묶을 때 쓴다.
---

# scenario-runner: 실기 시나리오 실행·추가

## 언제 쓰나
- 기능이 실제로 동작하는지 tester1(Rust 클라이언트)과 tester2(공식 앱 세션)로 확인할 때.
- 새 기능에 시나리오를 추가하거나 여러 단계 조작을 스크립트 하나로 묶을 때.

## 실행 (저장소 루트, `python -I`)
1. 환경 점검: `tools/parity_lab/verify_all.py --only precheck` (`env-recover` 스킬 참조).
2. 목록: `tools/parity_lab/scenario.py --list`
3. 실행: `scenario.py run <이름>` · 전부 `scenario.py run all --timeout 90`
4. 결과는 `name STATUS sec detail` 한 줄씩과 `target/parity-tmp/scenario/<시각>/summary.json`(스크린샷 포함). 끝나면 다크·`#markdown`·음성 퇴장으로 자동 복원된다.

- `scenario.py run all`은 시나리오 사이마다 공식 앱 상태(`official_health.mjs`: `__FLUXER_DEBUG__`·fetch 가드·REST GET)를 점검하고, 비정상이면 가드 제거 또는 `env.py heal` 1회 뒤 이어 간다(`heal` 줄이 출력된다).
- 신규 probe 필드를 쓰는 시나리오·측정은 `env.py restart-client`가 기본으로 dist exe를 띄우므로 반드시 `restart-client --dev`(또는 `cycle.py`)로 현재 소스 빌드를 띄운다.

## 코드 모드 (`probe_api.py`)
여러 단계를 명령 왕복 없이 스크립트 하나로 묶고 요약만 출력한다. 스크립트는 파일 작성 도구로 만든다(bash heredoc은 역슬래시를 깨뜨린다).
```python
import sys; sys.path.insert(0, "tools/parity_lab")
import probe_api as p
p.open_channel("general")
p.set_text("scn-test"); p.submit()
rest = p.rest()   # tester2 REST (CDP 9334)
last = rest.get(f"/channels/{p.channel_id('general')}/messages?limit=1").json[0]
print(last["content"]); p.shot("target/parity-tmp/x.png")
```
- 주요 함수: `inspect` `click` `hover` `key` `link` `shot` `texts` `wait` `state` `app` `set_text` `submit` `attach`.
- 클라이언트 모델은 `p.state(channels=[...])`, 화면은 `texts`·스크린샷으로 판정한다(inspect에 메시지 본문은 없다).

## 새 시나리오 등록
1. `scenario.py`에 `def sc_<이름>(ctx: Ctx) -> str`을 쓴다. 반환 문자열이 detail이고, 실패는 `must(cond, "이유")`, 판정 불가는 `raise Skip("이유")`.
2. 파일 아래 `SCENARIOS` 딕셔너리에 `"<이름>": (sc_<이름>, "한글 설명")`을 추가한다.
3. `scenario.py --list`에 보이는지 확인한 뒤 `run <이름>`을 실행한다.

## 원칙
- tester2 동작(REST·초대·메시지)은 `cdp_rest.mjs`를 `p.rest()`로 쓴다. 토큰은 출력·저장하지 않는다.
- 만드는 서버 객체(채널·초대)는 `scn-` 접두사 이름으로 만들고 **재사용**한다(실행마다 새로 쌓지 않고 있으면 쓰고, 정리는 시작 시 점검).
- 시험 서버·계정(`general`, `Voice Room`)에서만 실행한다.
- T3 동작(삭제·권한 변경·그룹 DM 수신자 제거·나가기)은 확인 모달이 뜨는 데까지만 하고 실제 실행하지 않는다.
- 채널·초대 모달은 `flx`가 없고 `debug_selector`만 있다. 이때는 `p.app("modal_set", field="name", text=...)`와 `p.app("modal_submit")` IPC를 쓰며, 실제 클릭·입력 경로는 미확인임을 보고에 적는다.

## 흔한 실패와 대처
- 공식 앱 localStorage에 토큰이 없다 → `cdp_rest.mjs`가 CDP 요청 헤더에서 관찰하므로 첫 호출이 느리다(10초 제한). 재시도 전에 precheck 확인.
- 공식 앱 오프라인이면 tester2 수신 검증이 실패한다 → `env.py heal`.
- 스크립트·편집에 역슬래시가 있으면 bash heredoc·`python -c` 대신 Write·Edit 도구를 쓴다.

## 하지 말 것
- 실행 후 환경을 임의 상태로 두지 않는다. 비정상 종료했으면 `rust_probe.py inspect`로 확인하고 복원한다.
- 운영 계정·친구 서버에서 실행하지 않는다.
