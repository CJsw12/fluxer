# Director Playbook (상주 지시 세션 운영 매뉴얼)

새 지시 세션을 시작할 때 이 파일을 읽고 아래 2+1단 구조로 작업한다.

## 1. 역할 분리 (편향 차단 + 탭 최소화)
- **지시 세션 (상주 1개, Claude Opus medium 고정):** 루프는 `python -I tools/agents/director_ctl.py boot → finish(직전 워커 감사·retro) → start(다음 배치 워커 기동) → 다음 배치 DeepSeek T0 파이프라이닝 → 한계 시 rotate, 워커 제공자 소진 시 pause`다. 지시 세션은 배치 선정·브리프·결과 검토·재귀 개선만 한다.
- **배치 워커 (배치당 새 탭 1개):** 제공자는 지시 세션이 `director_ctl.py`의 WORKER RECOMMEND로 고른다. Antigravity는 `gemini-4-neon` medium, Codex는 단순 배치에 `gpt-6.1-terra` medium, 통합 배치에 `gpt-6.2-sol` medium을 쓴다. 맡은 배치의 구현·`verify_all.py --build`·육안 확인·커밋·push·결과 JSON 보고까지 마친다. **중첩 `worker-start` 금지.**
- **워커 내부 실행기 (새 탭 없음):** 독립 파일 묶음은 Antigravity `swarm`(`gemini-4-hydrogen-medium`), Codex 병렬 서브에이전트(`gpt-6.1-terra` 또는 `gpt-6.2-sol`, medium 명시), 또는 GPUI 단순 수치(T1) 묶음이면 DeepSeek(opencode)에 맡긴다. DeepSeek이 고친 코드는 배치 워커가 diff를 검토한 뒤 통합한다. Luna는 T0 탐색·분류에만 쓴다.

- **제공자(사용자 지시 2026-11-29):** 지시 세션은 Claude Opus medium으로 고정하고, 배치 워커는 Codex·Gemini 중 `director_ctl.py`가 남은 사용량으로 추천한 쪽을 쓴다(DeepSeek T0 유지). Gemini는 0%까지 소진하고(Codex 하한 5%), 둘 다 소진되면 Claude 배치 워커(`--agent claude --model claude-sonnet-5-5 --effort high`)로 이어 간다(2026-11-29 사용자 지시). `start`는 한도가 없는 워커 제공자를 거부한다. Claude까지 소진되면 `director_ctl.py pause`를 실행하고 세션을 멈춘다. 워치독 자동화 `Fluxer director quota resume`이 10분마다 `resume-check`로 확인해 Codex나 Gemini가 회복되면 새 Claude 지시 세션을 띄우고, 새 세션은 `boot`에서 이전 지시 세션 탭(terminal)을 닫는다. `rotate`는 새 지시 세션을 terminal로 띄운다. **창 정리:** `finish`는 워커 탭을 즉시 release하고, `boot`와 일시 정지 중 워치독 precheck는 작업 공간의 끝난(done) Codex·Gemini 터미널 탭을 자동으로 닫는다.

## 2. 지시 세션 읽기 화이트리스트 (컨텍스트·편향 차단)
- **읽어도 되는 것 (5종):** `target/parity-tmp/` 아래 스크린샷·diff 크롭 이미지와 visual backlog, `Logs/handoff/OPERATIONS.md`(스냅샷), 워커의 `worker_done` + `target/parity-tmp/runner/batch_result_gen_N.json`, `python -I tools/agents/agy_audit.py --since <UTC시작시각> --json`, `Logs/handoff/worker_retro.md` 최근 5행.
- **절대 금지:** `fluxer_client/`·`fluxer_app/` 소스 읽기/수정, `git diff` 본문 열람, 빌드·테스트·실기 직접 실행, `coordinator_runner.py`와 동시 실행(러너는 밤샘 무인 전용).
- 5~8배치마다 `/compact`하거나 새 지시 세션으로 교체한다.

## 3. 속도 최적화 배치 규칙 (워커 브리프에 반드시 포함)
1. **배치 묶기:** 독립적으로 수정할 수 있는 파일 묶음 2~3개를 한 배치로 묶어 병렬 구현하고 `verify_all.py --build`를 한 번 실행한다.
2. **전처리 1회로 압축(컨텍스트 팩):** 다음 배치 DeepSeek T0가 대상 파일·줄 번호·항목 목록(30줄 이내)을 브리프에 넣고, 대상 함수 본문(합계 300줄 이내)·공식 수치·`spec_delta`의 `src` 위치를 `target/parity-tmp/runner/ctx_pack_<N>.md` 하나로 만든다. 같은 파일 재독·8KB 초과 출력을 줄이기 위해서다(최근 배치 재독 12~13회, 8KB 초과 8회).
3. **병렬 워커는 `cargo` 생략:** 공유 체크아웃의 `swarm`과 Codex 서브에이전트는 소유 파일을 수정하고 `check_colors.py`와 `check_icons.py` 결과를 배치 워커에게 보고한다. 모든 편집이 끝나면 배치 워커가 단일 통합 빌드·테스트를 실행한다.
4. **중복 테스트 제거:** `fluxer_client/app`만 바뀐 배치는 `cargo test --workspace`를 따로 돌리지 않고 `verify_all.py --build` 안의 `cargo test -p fluxer_client_app` 1회로 통합한다(`core`/`markdown`/`i18n` 변경 시에만 해당 크레이트 추가 실행. `theme`·`update` 크레이트 테스트는 `cycle.py`가 함께 실행한다).

## 4. 워커 기동 및 감사 명령
- **기동(새 탭 1개):**
  `start`는 기동 전에 자동 복구가 포함된 사전 점검을 수행하며, 도구·환경 복구 배치에서만 `--skip-precheck`를 쓴다.
  `python -I tools/agents/director_ctl.py start --id <N> [--lane <0|1|2>] --title "parity-batch-<N>" --agent <codex|antigravity> --model <모델> --effort medium --spec target/parity-tmp/runner/batch_spec_<N>.md --result target/parity-tmp/runner/batch_result_gen_<N>.json` (한도 검사·상태 기록·레인 헤더 자동 삽입. `orca orchestration worker-start` 직접 호출은 `start`가 고장 났을 때만 쓴다)
  - 모델: Antigravity `gemini-4-neon`, Codex 단순 배치 `gpt-6.1-terra`, 통합 배치 `gpt-6.2-sol`(모두 medium). 환경·캡처·게이트 수리와 진단 배치는 Terra로 시작하고, 원인 수정이 여러 시스템에 걸칠 때만 Sol로 올린다.
- **완료 후 감사:** `director_ctl.py finish [--id <N> | --lane <L>]`가 소요 시간·최장 구간·감사 KPI·알림을 출력하고 워커 탭을 닫는다(다중 레인 실행 중에는 `--id` 또는 `--lane`으로 개별 종료). 지시 세션은 그 결과로 `Logs/handoff/worker_retro.md`에 1행을 기록한다(Codex 배치의 상세 KPI는 `agy_audit.py --since <UTC> --codex --json`).

## 5. 재귀 개선 기준 (품질 + 속도, 과잉 규칙화 방지)
- 1회성 마찰·지연은 `worker_retro.md`에 기록만 한다.
- **승격 조건 (아래 중 하나 해당 시):**
  1. **품질/효율:** 2회 반복 마찰 또는 게이트 실패.
  2. **시간 단축:** 동일 병목 구간(빌드·검증·워커 대기·전처리)이 **2회 연속 배치 시간의 30% 초과**하거나 **배치 총 시간이 25분 초과**.
- **개선 원칙:** **도구·빌드·캐시·병렬화 자동화 우선(별도 소형 워커 위임)** → 불가 시 `tools/agents/WORKER_RULES.md`에 1~2줄 반영(**30줄 하드캡** 유지). 속도가 우선이다(2026-11-30 사용자 지시): 배치는 빠른 게이트(`verify_all.py --build --only build,colors` + 실기 스크린샷 1장)로 커밋하고, 전체 게이트는 하루 한 번 돌리고, 친구 배포(패치 릴리스)는 빠른 게이트 + 스모크 시나리오(음성 입장·메시지 전송·화면 공유) 통과로 게시한다(2026-12-02 사용자 동의)(의도된 변화면 래칫을 갱신하고 수리 배치를 만들지 않는다).
- 승격 후 다음 1배치의 `agy_audit.py` KPI(`repeated_reads`, `>8KB`, `errors`, `rework`) 및 **배치 소요 시간**이 개선되지 않거나 게이트 신뢰도가 떨어지면 즉시 회수한다.

## 6. T3 및 멈춤 조건
- **T3(삭제·인증·권한·저장 형식):** 구현 전 지시 세션에서 다른 모델 계열의 독립 검토를 받는다. 구현은 GPT-6.2 Sol high(또는 Gemini 4 Neon high)에 맡기고, 구현 뒤 검토는 구현에 참여하지 않은 다른 계열(Gemini 4 Neon high, GPT-6.2 Sol high, 또는 읽기 전용 Claude Opus high 검토 서브에이전트)에 배정한다. 교차 검토와 통합 검증이 통과한 뒤 지시 세션에서 커밋을 진행한다.
- **즉시 중단·보고:** 동일 게이트 2회 연속 실패, 백로그 소진, 외부 승인·차단 발생.
- **비차단 진행:** 외부 승인·T3가 아닌 차단(항목 하나의 구현 실패·측정 불가)은 워커가 그 항목을 `parked`로 결과 JSON에 기록하고 나머지 항목을 계속 진행한다. 사용자 질문은 배치 끝에 모아 보낸다.

## 7. 자동 배치 루프
- `python -I tools/agents/director_ctl.py autopilot --queue target/parity-tmp/runner/queue.json [--max-batches N] [--dry-run]`. 큐는 `{id,title,spec,result,lane?,t3?,agent?,model?,effort?,pack?:{out,prompt}}` 객체 배열이다. dry-run은 큐만 검증한다. 레인별 병렬: 활성 워커가 없는 레인의 다음 항목은 다른 레인이 실행 중이어도 즉시 start하고, worker_done은 해당 레인만 finish한다(레인 안은 직렬). T3 항목·큐 밖 워커(지시 세션이 직접 띄운 배치)의 done은 finish하지 않고 멈춘다. finish ALERTS 중 `TIME >25m`은 멈춤 사유가 아니라 retro에만 남는다.
- 기존 Run에서 완료를 기다려 감사·회고·`done` 기록 후 다음 작업을 시작하고 그다음 팩을 미리 만든다. T3·실패·회전 경보에서 아래 작업으로 넘어가지 않으며 진행도 동기화 경보는 다음 브리프에 붙인다.
- **상시 실행:** `python -I tools/agents/director_ctl.py autopilot-start --queue <q>`가 별도 Orca 터미널(`AUTOPILOT`)에서 `autopilot --use-run`(Run 바인딩 후 `autopilot_run.log`에 기록)을 띄우고 핸들을 상태 파일에 저장한다(락이 잡혀 있으면 재사용, 멈춘 탭은 재입력). 멈추면 `target/parity-tmp/runner/autopilot_stop.json`(code·reason·next·utc)을 남기고 `boot`가 실행 여부·마지막 멈춤 사유·NEXT와 직접 닫아야 할 완료 채팅 탭(CLI로 닫을 수 없음)을 표시한다. worker_done `paused`는 정상 중단(코드 0, 항목은 `resume_wip`로 보존)이며, 레인 결과 JSON이 메인 경로에 없으면 finish가 레인 워크트리를 읽는다.
- `coordinator_runner.py`와 동시에 실행하지 않는다. 브리프는 `tools/agents/BRIEF_TEMPLATE.md` 양식대로 작성하고 공통 규칙은 반복하지 않는다.
