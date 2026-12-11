# 진행 현황

## Baseline (2026-12-12)
- 브랜치 `desktop-rs`, 기준 커밋 `f3c5150bc`; 공식 CSS 95개 모듈을 생성한다.
- 최신 릴리스는 `v0.1.4` (`013a41957`)이다.

## Done
- `audit-media-viewer-emoji`: 미디어 모달과 표현 선택기 CSS 및 탭·그리드·도구 모음을 정렬했다. 정적 검사, 이모지 테스트 23건과 미디어 테스트 45건이 통과했다. 러너 커밋 대기.
- 프로필 팝업 재감사는 `f3c5150bc`, 고급 설정은 `7ab36d32a`, 알림 설정은 `d761923d4`에 반영됐다.

## Decisions
- 공식 CSS 기반 코드 생성과 공용 프리미티브를 우선한다.
- 커밋과 푸시는 자율 실행 러너가 담당한다.

## Blockers / WIP
- `t3-notify-overrides`는 보류 상태이며 별도 교차 검토가 필요하다.
- 실기 GUI 스모크와 릴리스 패키징은 검증하지 않았다.

## Next Steps
- `audit-message-row`를 진행한다.
- 실기 스모크와 `t3-notify-overrides` 교차 검토를 진행한다.
