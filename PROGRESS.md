# PROGRESS

> 새 세션 시작 명령: `python -I tools/client/dev.py status` (상세 로드맵: `docs/UI_PARITY_ROADMAP.md`, 비공개 운영: `Logs/handoff/OPERATIONS.md`)  
> 이 문서는 항상 **45줄 이내**로 최신 상태만 유지한다(오래된 완료 기록은 Git 이력 참조).

## Baseline (2026-12-12)
- **브랜치:** `desktop-rs` (`14c0cbb15`) · **최신 릴리스:** `v0.1.3` (`efcf1ec57`)
- **워크트리:** 기본 저장소 + 배포 전용 `fluxer-release-wt`만 유지

## Done (최근 핵심)
- `prim-switch-adopt-tabs`: 알림·외형·접근성 스위치 행에 공용 프리미티브 적용; 정적 검사와 설정 테스트 52건 통과, 러너 커밋 대기
- `prim-button-adopt`: 고급·단축키 설정에 버튼 프리미티브 적용, 버튼 미지원 선언 21→18; 정적 검사와 설정 테스트 52건 통과, 러너 커밋 대기
- `prim-modal-shell`: 설정 모달 셸에 생성 CSS 스타일과 확대 비율 적용; 정적 검사 및 설정 테스트 통과, 러너 커밋 대기
- `prim-checkbox-radio`: 생성 CSS 기반 체크박스 프리미티브와 설정 라디오 스타일 적용; 정적 검사 및 관련 테스트 통과
- `747a9c4f8` (`core95`), `ab6ff2af1` (`core98`): 오프라인 composer 가드·관계 알림 및 화면 공유 `capture_pacing`·`libyuv`·simulcast 통합
- `87ad7bcad`: `fluxer_desktop_rs`·`tools/agents`·픽셀 래칫 48개·여분 워크트리·`target/` ~35GB·`FluxerEnvBroker.cmd` 제거
- `910bf4d3b`: 소스 기반 4개 테마 토큰 생성(`codegen_tokens.py`), CSS→GPUI 스타일 생성(`codegen_css.py`, 179함수), `ui::primitives`(`Button`·`FormSwitch`), `upstream_diff.py`, 단일 CLI(`dev.py`)
- `335a77616` + `auto.py`: 1줄 세션 복구(`dev.py status`) 및 작업당 새 세션·5작업마다 자가 개선(`META`)하는 경량 자율 루프(`dev.py auto`)·대기열(`tools/client/backlog.json`) 구축

## Decisions
- 픽셀 전수 1:1·Electron CDP 의존을 폐기하고 원본 `fluxer_app` 소스 기반 규칙 자동화로 전환
- 647개 CSS 일괄 변환이나 TSX 트랜스파일러는 만들지 않고, 수정하는 화면부터 공용 프리미티브로 점진 이행
- 검증 기본값: `dev.py check` + 관련 `dev.py test`, 릴리스는 `fluxer-release-wt` + `smoke` 스위트 통과

## Blockers / WIP
- `prim-switch-adopt-tabs` 변경은 검증 완료; 러너가 커밋 예정
- 미검증: 전체 워크스페이스 748건 전수 테스트, 실기 스모크(`dev.py smoke`), `origin/desktop-rs` push

## Next Steps
1. 러너가 `prim-switch-adopt-tabs` 변경을 검증하고 커밋한다.
2. 수정하는 화면부터 공용 프리미티브 확대(`Slider`·`Modal`·`Tooltip`·`ContextMenu`).
3. P0·P1 일상 기능 및 사용자 제보 대응(`docs/UI_PARITY_ROADMAP.md`).
4. T3 고위험 경로(알림 덮어쓰기·화면 공유 설정 영속화·개인정보 설정)는 다른 계열 독립 검토와 함께 진행.
