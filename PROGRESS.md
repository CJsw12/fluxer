# PROGRESS

현재 상태와 다음 작업 순서를 관리한다. 상세 아키텍처·로드맵은 `docs/UI_PARITY_ROADMAP.md`, 비공개 시험 환경·릴리스 키 정보는 `Logs/handoff/OPERATIONS.md`(로컬 전용)에 있다.

## 현재 상태 (2026-12-12)
- **Baseline:** 브랜치 `desktop-rs`, 최신 릴리스 `v0.1.3`(`efcf1ec57`).
- **개발 방향 전환 완료(2026-12-12):**
  - `core95`(오프라인 composer 가드·관계 알림)와 `core98`(화면 공유 `capture_pacing`·`libyuv`·simulcast)을 메인 `desktop-rs`에 통합·테스트·커밋했다.
  - 개발 환경을 단순화했다: 구 WebView2 셸(`fluxer_desktop_rs`), 다중 에이전트 관료제(`tools/agents`, `FluxerEnvBroker.cmd`), 픽셀 래칫·전수 크롤링 도구 48개, 불필요 워크트리 3개(`lane1`, `lane2`, `fluxer-f2`)와 유휴 `target/` 캐시(~35GB)를 제거했다.
  - 소스 기반 프론트엔드 자동화 파이프라인(`tools/client/`)을 도입했다: Electron/CDP 없이 `fluxer_app` 원본 소스에서 4개 테마 토큰(`theme_tokens_generated.rs`)과 GPUI 스타일 함수(`css_generated.rs`)를 직접 생성하고, `ui::primitives`(`Button`·`Switch` 시범) 및 `upstream_diff.py` 드리프트 리포트를 구축했다.

## Next Steps
1. **v0.1.4 배포 검토:** 통합된 `core95`·`core98` 변경분을 `fluxer-release-wt`에서 빌드하고 스모크 통과 시 릴리스 게시.
2. **공용 프리미티브 확대:** `Button`·`Switch` 시범 패턴을 검증한 뒤 수정하는 화면부터 `Checkbox`·`RadioGroup`·`Slider`·`Modal`·`Tooltip`·`ContextMenu`로 점진 확대.
3. **일상 사용 P0·P1 기능 및 실기 제보 대응:** `docs/UI_PARITY_ROADMAP.md` 우선순위에 따라 기능 보강 및 실기 검증 진행.
4. **T3 고위험 경로:** 알림 설정 덮어쓰기, 화면 공유 설정 영속화, 개인정보 설정은 교차 검토와 함께 진행.
