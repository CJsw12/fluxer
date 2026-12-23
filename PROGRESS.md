# PROGRESS

> 새 세션 시작 명령: `python -I tools/client/dev.py status` (상세 로드맵: `docs/UI_PARITY_ROADMAP.md`, 비공개 운영: `Logs/handoff/OPERATIONS.md`)  
> 이 문서는 항상 **45줄 이내**로 최신 상태만 유지한다(오래된 완료 기록은 Git 이력 참조).

## Baseline (2026-12-23)
- `desktop-rs` · 릴리스 `v0.1.7` · 순수 Rust GPUI + gpui-kit을 유지한다.
- **워크트리:** 기본 저장소 + 배포 전용 `fluxer-release-wt`만 유지
- 불필요한 기능을 제외하고 원본 Fluxer와 중요 기능·디자인에서 각각 90% 이상 일치를 목표로 한다.
- 음성 채널과 화면 공유의 세부 동작·화면을 원본과 최우선으로 비교한다.

## Done (최근 핵심)
- Waves 9–21 완료: 리액션 역검색/Twemoji URL, 저장 미디어 단축키, 서버 탈퇴 sudo/세대 가드, AV1/H.265 코덱 설정, 임베드 저장, 길드 기능 토글/스티커 벌크/드래그 업로드, DM 통화 E2EE 표시, Vanity URL, 감사 로그, 웹훅 CRUD/이름 변경, 모더레이션 설정, `fluxer_client_core` 경고 0건.
- 실기 스모크·미디어 검증(2026-12-23): `rust_probe.py` 캡처 복구(`1ab0ddc38`), `fluxer_client_app` 경고 17건 정리 및 임베드 `×` 버튼 호버·배치 정렬(`4fee4bcc6`), `share_check.py` `probe IPC`·`undefined--4` 선택자·연결 대기 수정(`a635155aa`).
- 최신 릴리스 실기 전수 검증 완료(`fluxer_client.exe` + `fluxer_voice_worker.exe` 재빌드):
  - `dev.py smoke` **3/3 PASS**(`voice`, `message`, `screen-share`).
  - `share_check.py`: `rust_to_official`(1920×1080, 120프레임/2초)·송출 중지·`voice_audio` **PASS**.
  - Batch A(7/7)·Batch B(11/11)·Batch C(12/12, 2 expected SKIP)·`ptt-gate`(1/1) **PASS, 0 FAIL**.
- `parity layout` 원인 확인: 사이드바 `-5px`는 실행 프로필 너비(기본값 320px), `hover-affordance` `-29px`는 시험 계정 권한 차이(설정 버튼 20px+간격 4px)로 인한 정상 차이.

## Decisions
- `USER_SETTINGS_UPDATE`에 서버 버전/출처 ID가 없으므로 `PATCH` 대기 중 동일 `prior` 값 원격 복귀는 지연 에코와 구분 불가(원본과 동일 제약).
- MP4 GIFv 임베드는 인라인 포스터 렌더를 위해 `source: None`을 유지하되, 저장/즐겨찾기용 `MediaView::save_url`을 별도 전달한다.
- 캐시 누락만으로 즐겨찾기를 일괄 삭제하는 기능은 보관 스레드 오삭제 위험이 있어 보류한다.
- `parity actions`/`layout`은 `python -I tools/client/dev.py`로 실행한다.

## Blockers / WIP
- 서버 측 Cassandra CAS 원자성(`fluxer_api`)은 클라이언트 범위 밖이다.
- `FavoriteMeme` API 응답에 원본 페이지 URL이 없어 서버 복사본 CDN URL과 원본 임베드 URL 매칭은 상위 API 제약이다.
- `share_check.py` `official_to_rust` 방향은 공식 앱 `2026.1221` 화면 공유 모달 DOM 선택자 불일치(`picked: false`)로 미검증 상태다.
- `danger-confirm`의 길드 소유자 탈퇴와 `group-dm` 구 시나리오는 시험 조건상 SKIP(`group-dm-create`는 PASS).

## Next Steps
1. `v0.1.7` 릴리스 배포 후 필요 시 `official_to_rust` 모달 선택자 갱신 및 T3 선택 기능(웹훅 삭제·즐겨찾기 순서·`PrivacySetupModal`) 검토.
