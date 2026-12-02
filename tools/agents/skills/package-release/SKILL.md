---
name: package-release
description: 배포 zip·latest.json을 만들거나 voice_worker가 바뀐 클라이언트를 릴리스로 다시 패키징하고, 빠른 게이트를 거쳐 커밋·push할 때 쓴다.
---

# package-release: 패키징·릴리스

## 언제 쓰나
- 친구에게 배포할 zip·`latest.json`을 만들 때.
- `fluxer_voice_worker` 코드가 바뀐 뒤 실기에서 확인할 때.
- 기능 단위 변경을 게이트 통과 후 커밋·push할 때.

## 패키징 (저장소 루트)
`powershell -ExecutionPolicy Bypass -File scripts\package_fluxer_client.ps1 [스위치]`
| 스위치 | 효과 |
|---|---|
| (없음) | `fluxer_client/target/fc-release`에서 릴리스 빌드 후 `dist\fluxer_client\`에 exe·README 배치 |
| `-IncludeVoiceWorker` | 음성 워커를 먼저 빌드해 exe에 내장하고 `fluxer_voice_worker.exe`도 함께 배치. `-Zip`·`-Installer`에는 필수이며 내장·ZIP 목록 검사가 실패하면 중단 |
| `-Zip` | 배포 ZIP과 Ed25519 서명 매니페스트가 포함된 `latest.json` 생성. `-Fast`에서는 시험 ZIP만 생성 |
| `-FeedBaseUrl <https 폴더>` | `latest.json`의 `url` 기준. 없으면 url이 파일명뿐이라 게시 전 설정 필요 |
| `-Notes "<문구>"` | `latest.json` notes |
| `-Fast` | `target/fc-root`의 `parity` 프로파일(증분 빌드) 사용. 검증용이고 배포용이 아니다 |
| `-DistRoot <경로>` | 실행 중인 `dist` exe를 건드리지 않도록 다른 스테이징 폴더 사용 |
- 예(배포용): `scripts\package_fluxer_client.ps1 -IncludeVoiceWorker -Zip -FeedBaseUrl <https://...> -Notes "..."`. 끝에 exe SHA256이 출력된다.
- `FLUXER_UPDATE_SIGNING_KEY`에 저장소 밖 Ed25519 PKCS#8 PEM 파일의 절대 경로를 지정한다. PEM에서 SPKI DER 공개키를 추출하고 마지막 32바이트를 Base64로 인코딩해 `update_manifest.rs`의 `UPDATE_PUBLIC_KEY`에 넣은 뒤 빌드한다. 클라이언트는 다운로드와 적용 단계에서 서명 및 ZIP SHA-256을 검증한다.

## 개발 루프에서 voice_worker 변경
- `python -I tools/parity_lab/cycle.py --release --worker` (dist가 현재 git 상태와 같으면 빌드를 생략, `--force`로 강제, `--fast`는 증분 parity 프로파일).
- **debug `cycle.py`(옵션 없음)는 voice_worker를 다시 빌드하지 않는다.** 실행 중인 워커를 종료한 뒤 `--release --worker`를 쓰거나 voice_worker 폴더에서 `cargo build`를 따로 한다.
- 클라이언트 재시작 뒤 Friends 화면이므로 `#markdown`으로 복원한다(`env-recover` 참조).

## 게이트 → 커밋·push 순서
1. 빠른 게이트: `python -I tools/parity_lab/verify_all.py --build --only build,colors` (음성 변경 시 `--worker`, 아이콘 변경 시 `icons` 추가). 표만 읽고 실패 단계 로그만 `tail`.
2. 고친 기능을 실기로 확인하고 스크린샷 1장을 육안 확인한다.
3. PASS면 `desktop-rs`에 기능 단위로 커밋·push한다(병렬 하위 워커는 커밋하지 않는다). 전체 게이트는 브리프가 요구할 때만 돌린다(shots 기준 캐시 시딩에 약 30분).

## 흔한 실패와 대처
- PowerShell·Rust 편집에 역슬래시가 있으면 bash heredoc·인라인 `python -c`가 이스케이프를 벗긴다 → Write·Edit 도구를 쓴다.
- 실행 중인 dist exe 때문에 복사가 실패한다 → 클라이언트를 종료하거나 `-DistRoot`를 쓴다.
- UI 단위 테스트는 실제 업데이트 헬퍼를 실행하지 않는다. 적용 확인에는 임시 설치 폴더와 시험 키를 사용한다.

## 하지 말 것
- `-Fast` 산출물을 배포하지 않는다.
- 게이트가 PASS 전인 변경을 커밋·push하지 않는다. 비공개·`Logs/` 파일을 커밋하지 않는다.
- 사본 zip을 정리할 때 `../Logs` 경로를 열람하지 않는다.
