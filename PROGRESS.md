# 진행 현황

## Baseline (2026-12-12)
- 브랜치 `desktop-rs`, 기준 커밋 `ec3837f5d`; 공식 CSS 97개 모듈을 생성한다.
- 최신 릴리스는 `v0.1.4` (`013a41957`)이다.

## Done
- `audit-message-row`: `Message.module.css`와 `ChannelMessages.module.css`를 코드젠에 등록하고 `message_row.rs`의 아바타 거터, 작성자/타임스탬프 헤더, 실패 푸터, 답장 미리보기, cozy/compact 간격을 공식 청사진에 정렬했다. 정적 검사와 메시지(64건)·답장(12건)·컴팩트(2건) 테스트가 통과했다. 러너 커밋 대기.
- 미디어·이모지 재감사는 `ec3837f5d`, 프로필 팝업은 `f3c5150bc`, 고급 설정은 `7ab36d32a`에 반영됐다.

## Decisions
- 공식 CSS 기반 코드 생성(`ThemeVariableManifest.ts` 레이아웃 토큰 포함)과 공용 프리미티브를 우선한다.
- 커밋과 푸시는 자율 실행 러너가 담당한다.

## Blockers / WIP
- `t3-notify-overrides`는 보류 상태이며 별도 교차 검토가 필요하다.
- 실기 GUI 스모크와 릴리스 패키징은 검증하지 않았다.

## Next Steps
- 실기 스모크와 `t3-notify-overrides` 교차 검토를 진행한다.
