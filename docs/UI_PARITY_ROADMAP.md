# Fluxer GPUI 개발 로드맵

`fluxer_client/`(Rust GPUI + `gpui-kit`)의 개발 목표, 소스 기반 프론트엔드 자동화 규칙, 우선순위를 정리한 문서입니다.

---

## 1. 목표와 원칙

- **목표:** 개인 호스팅 서버에서 친구들이 매일 불편 없이 쓰는 가볍고 빠른 네이티브 데스크톱 클라이언트.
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

- **P0 (매일 사용):** 메시지 송수신·스크롤·한글 IME, 이미지·파일 첨부·클립보드 붙여넣기, 반응·이모지·멘션·안읽음, 데스크톱 알림·소리, 음성 채널·장치 선택, 화면 공유(송수신·시스템 오디오·미리보기), 재연결·장시간 안정성.
- **P1 (함께 사용):** DM·친구·그룹 DM, 초대 참가, 채널 생성·편집, 기본 역할·권한, 설치 패키지·자동 업데이트, 트레이·자동 시작.
- **P2 (편의):** 검색, 테마, 기본 설정 화면.
- **보류(필요 시 재개):** 패스키·보안 키, 다중 계정, 포럼 채널, 서버 탐색, 프리미엄, Quick CSS·테마 공유, 인게임 오버레이.
- **서버 미지원 제외:** 서버 애플리케이션 슬래시 명령(내장 명령만 지원).

---

## 4. 검증 및 릴리스 기준

- **일상 개발 검증:** `python -I tools/client/dev.py check` + 관련 `dev.py test`.
- **릴리스 배포:** 깨끗한 `fluxer-release-wt`에서 `scripts/publish_github_release.ps1`로 빌드·zip 검사·스모크(`dev.py smoke`)·Ed25519 서명·GitHub 릴리스 게시.
- **T3 고위험 경로:** 삭제·밴·인증·저장 형식·알림 덮어쓰기·개인정보 설정은 다른 계열 독립 검토 필수.
