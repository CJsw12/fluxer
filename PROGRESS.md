# PROGRESS

> 새 세션 시작 명령: `python -I tools/client/dev.py status` (상세 로드맵: `docs/UI_PARITY_ROADMAP.md`, 비공개 운영: `Logs/handoff/OPERATIONS.md`)  
> 이 문서는 항상 **45줄 이내**로 최신 상태만 유지한다(오래된 완료 기록은 Git 이력 참조).

## Baseline (2026-12-17)
- `desktop-rs` · 릴리스 `v0.1.6` · 순수 Rust GPUI + gpui-kit을 유지한다.
- **워크트리:** 기본 저장소 + 배포 전용 `fluxer-release-wt`만 유지
- 불필요한 기능을 제외하고 원본 Fluxer와 중요 기능·디자인에서 각각 90% 이상 일치를 목표로 한다. 원본 CSS·토큰·TSX와 기존 검증을 재사용한다.
- 음성 채널과 화면 공유의 세부 동작·화면을 원본과 최우선으로 비교한다.

## Done (최근 핵심)
- `chat-settings-strip-tracking`을 `syncedPreferences.sanitizeUrls`와 연결하고, TrackingUrlSanitizer 규칙·AMP·리디렉트·디코드 핸들러를 Rust로 이식해 발신 메시지 URL에서 추적 파라미터를 제거한다(고정 입력 패리티 테스트 포함). synced preferences 쓰기는 공유 잠금 아래 최신 스냅샷으로 패치를 생성한다((커밋됨)).
- `chat-settings-save-gif-favorites`를 `favoriteGifs.saveAsSavedMedia` 번들에 연결하고, 직렬화된 RMW로 번들 쓰기를 처리한다. GIF 픽커·미디어 뷰어의 별표가 설정에 따라 URL 전용 항목 또는 저장 미디어를 사용하고, 로컬 항목을 우선 미리보기한다((커밋됨)).
- 통화 제어 막대 버튼의 상태별 호버 배경·`aria-toggled`와 로컬 참가자 제어 권한/카메라 제한을 원본과 맞췄다(`f2d6ef5d8`).
- `chat-settings-hide-muted-channels` 기본값·길드 일괄 적용과 HTTP `204` 뒤 역순 Gateway 동기화를 수정하고 커밋했다(`f13695142`). AGY 한도 초과로 DeepSeek 계열 교차 검토로 대체했다. 코어 377개·앱 795개 테스트, `dev.py check`, `parity actions` `empty=13` 통과.
- `chat-settings-strip-tracking`·`chat-settings-save-gif-favorites` Codex 교차 검토 2라운드 지적(정규식 lookahead 패닉, 직렬화 stale CAS, 계정 전환 요청, pending 범위, 한글 인접 URL)을 모두 수정했다. 최종 재검토는 Codex 사용 한도(01:39 해제 예정)·AGY 한도(약 94시간)로 대기 중이다.
- 화면 공유 선택창 장치 유지, 의존성 보안 갱신, 음성 UI·레이아웃 계약 정리는 Git 이력 참조.

## Decisions
- `parity actions`/`layout`은 `python -I tools/client/dev.py`로 실행하며 `--json`을 지원한다(종료값 1=차이, 2=입력/도구 오류).
- T3 교차 검토는 구현 계열과 다른 계열만 사용한다. 모델 라우팅 T0는 DeepSeek, T1/T2는 codex/agy, T3 검토는 codex/agy를 기본으로 한다.
- 발신 URL 정규화은 원본 `TrackingUrlSanitizer.ts`/`UrlSanitizationUtils.ts`의 정규식 경계(ASCII `\b`), 코드 스팬 제외, 끝 문장부호 보존을 따른다.
- GIF 즐겨찾기는 `saveAsSavedMedia`가 꺼져 있으면 로컬 `favoriteGifs.entries`를 쓰고, 켜져 있으면 저장 미디어(`/users/@me/memes`)를 쓰며 기존 URL 전용 항목은 먼저 제거한다.

## Blockers / WIP
- `chat-settings-strip-tracking`·`save-gif-favorites`의 최종 Codex 재검토가 사용 한도 초과로 실행되지 않았다(reset 01:39). 로컬 검증과 수정은 완료되어 커밋했으며, 한도 회복 후 재검토 결과를 확인해야 한다.
- 골든 4종(프로필·표현 선택기·설정 등) 웹 `DOM_DUMP` 대 네이티브 `probe_inspect` 실측(`parity layout`)이 아직 미실행이다.
- 실서버 2계정 음성·화면 공유 검증은 시험 터널이 내려가 있어 대기 중이다. `t3-notify-overrides` 1건 보류(패치 `Logs/auto/parked_t3-notify-overrides.patch` 보존).

## Next Steps
1. Codex 한도 회복 후 두 T3 설정 변경의 최종 교차 검토를 재실행하고, 지적이 있으면 수정한다.
2. 시험 터널 복구 후 `--rust-window`와 `--source`로 2계정 미디어 검증과 골든 `parity layout`을 실측한다.
3. `t3-notify-overrides` 보류 패치를 검토해 재적용할지 결정한다.
