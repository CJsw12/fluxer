## Baseline
- 브랜치: `desktop-rs`, 기준 커밋 `997524562`.

## Done
- `VoiceControlBar`와 `VoiceConnectionStatus` CSS 모듈을 코드 생성에 등록하고 연결 상태 패널에 생성 스타일을 적용했다.
- `dev.py check`와 앱 음성 테스트 122개가 통과했다.

## Decisions
- 무대 컨트롤의 `voice_stage.rs`는 이번에 지정된 수정 범위 밖이므로 변경하지 않았다.

## Blockers / WIP
- 요청에 따라 커밋하지 않았으며 러너의 검증 및 커밋을 기다린다.
- 실제 앱 화면은 확인하지 않았다.

## Next Steps
1. 러너가 이번 변경을 검증하고 커밋한다.
2. 다음 대기 작업 `css-guild-rail`을 진행한다.
