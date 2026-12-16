# Fluxer GPUI 개발 로드맵

`fluxer_client/`(Rust GPUI + `gpui-kit`)의 개발 목표, 소스 기반 프론트엔드 자동화 규칙, 우선순위를 정리한 문서입니다.

---

## 1. 목표와 원칙

- **목표:** 개인 호스팅 서버에서 쓸 네이티브 클라이언트를 완성한다. 대상에서 제외하기로 정한 기능을 빼고, 중요한 기능과 디자인을 원본 Fluxer와 각각 90% 이상 일치시키는 것을 목표로 한다.
- **토큰 효율:** 원본 CSS·토큰·TSX와 기존 검사 결과를 재사용한다. 변경과 관련된 소스 및 실패한 검사만 먼저 읽고, 마지막 검증에서 배포 기준을 확인한다.
- **업스트림 추종:** 지원 범위 안의 토큰·스타일·번역 변경은 원본 소스와 기존 생성기로 반영한다. 누락된 화면이나 동작은 기존 변경 리포트와 계약 검사에서 식별할 수 있게 한다. AI는 병합 충돌, 새 동작 계약, 미지원 선언, 검사 실패처럼 도구가 해결하지 못한 항목에만 개입한다.
- **전수 픽셀 1:1 대신 규칙 기반 자동화:** 실행 중인 Electron 앱을 CDP로 크롤링·비교하던 체계를 폐기하고, 같은 모노레포의 원본 `fluxer_app` 소스(색상 시스템, `globals.css`, CSS 모듈, `.po` 번역)에서 Rust 코드를 직접 생성합니다.
- **자동화 경계:**
  - **자동 생성:** 4개 테마 색상·토큰(`theme_tokens_generated.rs`), 선택된 CSS 모듈의 GPUI 스타일 함수(`css_generated.rs`), Lingui 번역(`fluxer_client_i18n`), 업스트림 변경 리포트(`upstream_diff.py`).
  - **수동 Rust 유지:** 컴포넌트 동작·상태 판정·이벤트·접근성·가상 스크롤. 647개 CSS 전수 변환이나 TSX→GPUI 트랜스파일러는 만들지 않습니다.
- **점진적 이행:** 기존 UI 파일의 `px()`를 한 번에 치환하지 않고, 수정하는 화면부터 공용 프리미티브(`ui::primitives`)와 생성 스타일로 교체합니다.

---

## 2. 소스 기반 프론트엔드 파이프라인 (`tools/client/`)

| 계층 | 도구 / 출력 | 역할 |
|---|---|---|
| **Layer 1 (토큰)** | `tools/client/codegen_tokens.py` → `fluxer_client/theme/src/theme_tokens_generated.rs` | `fluxer_app` 원본 `GenerateColorSystem.ts`·`globals.css`·`message-layout.css`에서 `dark`·`light`·`coal`·`dark_legacy` 4개 테마 토큰을 Electron/CDP 없이 생성 |
| **Layer 2 (CSS→GPUI)** | `tools/client/codegen_css.py` → `fluxer_client/theme/src/css_generated.rs` | 관리 대상 `.module.css`에서 치수 상수 + 상태별(`base`/`hover`/`disabled`/variant) GPUI 스타일 함수 생성(`Theme` 색상·`DisplayPrefs` `rem` 확대 연동, 미지원 CSS 명시 리포트) |
| **Layer 3 (프리미티브)** | `fluxer_client/app/src/ui/primitives/` | `Button`·`Switch` 시범 적용 후 `Checkbox`·`RadioGroup`·`Slider`·`Modal`·`Tooltip`·`ContextMenu`로 확대 |
| **Layer 4 (업스트림 동기화)** | `tools/client/upstream_diff.py` | `upstream/main` 병합 시 관리 토큰·CSS·미지원 선언·UI 컴포넌트 변경점을 1페이지로 요약 |

---

## 3. 기능 우선순위

- **최우선 비교 영역은 음성 채널과 화면 공유다.** 입장·퇴장과 장치 선택, 공유 대상 선택·미리보기·시작·중지, 상대 공유 보기, 포커스·타일·팝아웃 전환, 채팅 복귀와 재접속을 원본과 같은 순서로 검증한다. 각 단계의 컨트롤 배치·표시 조건·상태와 영상 크기·잘림을 비교하고 기본 창과 좁은 창에서도 확인한다. 이 영역의 결과는 전체 일치율과 별도로 기록하며, 자주 쓰는 흐름의 눈에 띄는 차이는 배포 전에 우선 해결한다.
- **P0 (매일 사용):** 메시지 송수신·스크롤·한글 IME, 이미지·파일 첨부·클립보드 붙여넣기, 반응·이모지·멘션·안읽음, 데스크톱 알림·소리, 음성 채널·장치 선택, 화면 공유(송수신·시스템 오디오·미리보기), 재연결·장시간 안정성.
- **P1 (함께 사용):** DM·친구·그룹 DM, 초대 참가, 채널 생성·편집, 기본 역할·권한, 설치 패키지·자동 업데이트, 트레이·자동 시작.
- **P2 (편의):** 검색, 테마, 기본 설정 화면.
- **보류(필요 시 재개):** 패스키·보안 키, 다중 계정, 포럼 채널, 서버 탐색, 프리미엄, Quick CSS·테마 공유, 인게임 오버레이.
- **서버 미지원 제외:** 서버 애플리케이션 슬래시 명령(내장 명령만 지원).

---

## 4. 검증 및 릴리스 기준

- **업스트림 갱신 검증:** 병합 전 기준 ref를 기록한다. 병합 후 `dev.py codegen`, `dev.py upstream-diff <이전_ref>`, `dev.py check`와 영향 범위의 계약 검사를 실행한다. 일반적인 지원 범위 변경은 같은 원본에서 같은 생성 결과가 나오고 수동 Rust 수정 없이 검사에 통과해야 한다. 반복되는 예외는 재현 가능한 규칙이나 검사로 보완한다.
- **일치율:** 원본 비교 기준 커밋과 대상 목록을 검증 전에 기록한다. 기능은 주요 사용자 시나리오의 동작·상태·결과를, 디자인은 같은 조건에서 화면의 배치·크기·색상·상태를 비교한다. 기능과 디자인 각각에서 `통과 항목 ÷ 대상 항목`을 계산한다. 미검증 항목은 통과로 세지 않고, 제외 항목은 이유를 별도로 남긴다. `parity actions`, `parity layout`, 기존 오프라인 및 실기 검증을 사용한다.
- **일상 개발 검증:** `python -I tools/client/dev.py check` + 관련 `dev.py test`.
- **릴리스 배포:** 깨끗한 `fluxer-release-wt`에서 `scripts/publish_github_release.ps1`로 빌드·zip 검사·스모크(`dev.py smoke`)·Ed25519 서명·GitHub 릴리스 게시.
- **T3 고위험 경로:** 삭제·밴·인증·저장 형식·알림 덮어쓰기·개인정보 설정은 다른 계열 독립 검토 필수.
