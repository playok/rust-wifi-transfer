# Rust WiFi Transfer

Windows PC ↔ PC **끌어다 놓기(drag & drop)** 파일 전송 도구. 같은 네트워크에서 자동으로 상대 PC를 찾고, 6자리 PIN으로 한 번만 페어링하면 이후에는 파일을 창에 끌어다 놓는 즉시 **암호화된 다중 스트림**으로 전송합니다.

새 PC를 세팅할 때 기존 PC의 파일/폴더를 그대로 옮기는 용도로 설계했습니다.

- **x64 ↔ ARM64 상호 전송**: 두 아키텍처용 네이티브 빌드, 동일 와이어 프로토콜
- **실시간 스트리밍**: 압축 파일을 만들지 않고 파일을 읽는 즉시 전송
- **자동 검색**: mDNS + UDP 브로드캐스트 이중화 (한쪽이 막혀도 동작)
- **두 가지 전송 통로**: 창에 끌어다 놓기 + 탐색기 우클릭 **보내기 → Rust WiFi Transfer**
- **연속 전송 대기열**: 전송 중 추가한 파일/폴더는 자동으로 큐에 쌓이고 순서대로 전송
- **PIN 인증 연결**: 주변 PC는 목록에만 표시됩니다. 카드의 **연결**을 눌러 상대 화면의 PIN을 입력해야 연결되고, 그 연결은 앱을 켜 둔 동안 유지됩니다. 파일 전송마다 다시 묻지는 않습니다.
- **30초 회전 PIN**: 수신 PC의 6자리 PIN은 30초마다 자동으로 바뀌며, PIN 박스 테두리가 남은 시간에 맞춰 한 바퀴씩 차오릅니다
- **빠른 전송**: 8개(설정 가능) 병렬 TCP 연결, 수신측 범위 스케줄링, Grant 파이프라이닝, 2 MiB 스트리밍 읽기
- **안전한 저장**: 수신측이 지정한 폴더에만 저장, 경로 탈출/예약 이름/심볼릭 링크 우회 차단
- **Windows 세부 처리**: 긴 경로(`\\?\`), 스파스 파일, 수정 시간/속성 보존, 충돌 시 이름 변경
- **다국어 UI**: 기본 한국어, 설정에서 English로 전환 (실행 중 즉시 적용)
- **전송 랩**: 상대 PC와 실제 전송 경로를 측정해 연결 수·작업 범위를 비교하고, 결과를 전송 설정에 바로 적용
- **실험: 평문 데이터 전송**: 인증(Noise)은 유지한 채 파일 내용만 평문으로 보내는 모드 (양쪽 설정에서 명시적으로 허용해야 동작)

---

## 요구 사항

- **Windows 10 (1809+) / 11** — `x64` 또는 `ARM64`
- **macOS 14+** — Apple Silicon (`arm64`)
- **Linux** — `x64` 또는 `arm64` (X11/Wayland, OpenGL)
- 두 PC가 같은 서브넷에 있거나, 수동 IP로 연결 가능해야 함
- 32비트는 지원하지 않습니다

> 와이어 프로토콜과 전송 엔진은 모든 플랫폼에서 동일합니다. 탐색기 `보내기` 메뉴,
> 긴 경로(`\\?\`)·스파스 파일·NTFS 속성 최적화, Windows 방화벽 규칙은 **Windows 전용**입니다.
> macOS/Linux 빌드는 GUI + CLI와 동일한 프로토콜을 제공합니다.

## 빠른 시작

1. 두 PC에서 앱을 실행합니다. Windows는 `rust-wifi-transfer.exe`, macOS/Linux는 압축을 푼 뒤 `./rust-wifi-transfer`입니다. (Windows에서 관리자 권한으로 실행하지 마세요 — 드래그 앤 드롭이 막힙니다.)
2. 처음 실행 시 Windows 방화벽 허용 창이 뜨면 **개인 네트워크**를 허용합니다. 창이 뜨지 않으면 앱의 `설정 → 방화벽 규칙 추가`를 누르거나 아래 명령을 관리자 PowerShell에서 실행합니다.
   ```powershell
   netsh advfirewall firewall add rule name="RustWiFiTransfer" dir=in action=allow program="C:\path\to\rust-wifi-transfer.exe" enable=yes profile=private,domain
   ```
3. 받는 PC의 상단에 표시되는 **페어링 PIN 6자리**를 확인합니다. (30초마다 자동 갱신, 직전 구간 값도 인정)
4. 보내는 PC 왼쪽 **주변 PC** 목록에서 상대 PC 카드의 **연결**을 누르고 PIN을 입력합니다. (목록만으로는 연결되지 않습니다.)
5. `● 연결됨`으로 바뀌면 파일/폴더를 창에 **끌어다 놓습니다**. 연결은 앱을 켜 둔 동안 유지되고, 파일마다 PIN을 다시 묻지 않습니다.
6. 연결 전 PC에 파일을 놓으면 PIN 입력 창이 먼저 뜨고, 연결이 끝난 뒤 전송이 이어집니다.
7. 앱을 다시 켜면 연결이 초기화되므로 PIN을 한 번 더 입력합니다. (페어링된 키는 유지되어 키가 바뀌면 거부합니다.)

> 같은 네트워크(같은 공유기/스위치)에 있어야 자동 검색이 됩니다. 자동 검색이 안 되면 왼쪽의 **IP로 연결**로 상대 IP를 입력하세요.

## 사용법

### GUI

- **받는 PC**: 앱이 실행 중이면 항상 수신 대기합니다. 저장 위치는 `설정 → 받기 폴더`(기본 `%USERPROFILE%\Downloads\RustWiFiTransfer`)입니다. (트레이 상주/자동 시작은 로드맵이며, 지금은 창을 닫으면 수신이 중단됩니다.)
- **보내는 PC**: 상대 PC 카드를 선택하고 파일/폴더를 창 어디에나 놓으면 됩니다. 여러 PC가 검색되면 선택 창이 뜹니다.
- **진행 상황**: 전송별 속도/남은 시간/파일 수, 취소 버튼.
- **전송 랩**: 왼쪽의 **전송 랩 · 방식 벤치마크**에서 상대 PC를 고르고 테스트 크기(64/128/256/512 MB), 방식(TCP+Noise·TCP plain), 연결 수(1/2/4/8/16), 작업 범위(1/4/8/16 MiB)를 조합해 측정합니다. 측정 데이터는 메모리에서 버려 디스크에 쓰지 않으며, 전송/대기열이 없을 때만 실행됩니다. 결과는 처리량 순으로 상위 6개를 보여주고(전체 보기 가능), 행별 **적용** 또는 **가장 빠른 안전 설정 적용**(암호화 방식 중 최고)으로 `전송 방식·동시 연결 수·작업 범위`를 저장합니다.
- **대기열**: 전송 중에 파일을 더 놓거나 '보내기'로 추가하면 자동으로 대기열에 쌓입니다. 현재 전송이 끝나면 순서대로 시작하며, 대기열 카드에서 개별 취소 또는 **모두 비우기**를 할 수 있습니다. 대기열은 앱 실행 중에만 유지됩니다.
- **충돌 정책**: `이름 바꿔 저장`(기본) / `덮어쓰기` / `건너뛰기`. `크기+수정 시간이 같으면 건너뛰기`가 기본이라 같은 폴더를 다시 보낼 때 이미 전송된 파일은 즉시 건너뜁니다.
- **연결 상태**: 카드의 점/문구로 `연결됨`·`미연결`·`연결 중`·`오프라인`을 구분합니다. 연결된 PC만 전송 대상이 되며, PIN 인증이 성공하면 **연결한 쪽과 받는 쪽 모두** `연결됨`으로 바뀝니다.
- **페어링 관리**: `설정 → 페어링된 기기`에서 기기를 삭제할 수 있습니다. 삭제하면 다음 연결에서 새 기기로 취급되어 PIN을 다시 입력합니다.
- **자동 시작(선택)**: `Win+R` → `shell:startup`에 `rust-wifi-transfer.exe` 바로가기를 넣으면 로그인 시 수신 대기합니다.
- **로그**: `설정` 하단의 로그, 파일 로그는 `%LOCALAPPDATA%\RustWiFiTransfer\logs`.
- **평문 실험 모드**: `설정 → 실험 기능`에서 **파일 데이터를 평문으로 전송**(발신)과 **다른 PC의 평문 데이터 요청 허용**(수신)을 켤 수 있습니다. 인증·페어링은 그대로 Noise로 수행하고 데이터 프레임만 암호화하지 않습니다. 수신측이 허용하지 않으면 자동으로 암호화 전송으로 되돌아갑니다. 신뢰된 사설 LAN에서만 사용하세요.

### 탐색기 '보내기' 메뉴

파일/폴더를 우클릭해 **보내기 → Rust WiFi Transfer**로도 전송할 수 있습니다.

1. 메인 화면 왼쪽의 **탐색기 '보내기' 메뉴** 카드에서 **추가**를 누릅니다. (관리자 권한 불필요, 현재 사용자에게만 적용)
2. 탐색기에서 파일/폴더를 선택하고 우클릭 → **보내기 → Rust WiFi Transfer**.
3. Rust WiFi Transfer가 실행 중이면 선택한 PC(또는 유일한 온라인 PC)로 바로 전송되고, 여러 PC가 있으면 선택 창이 뜹니다. 꺼져 있으면 Rust WiFi Transfer가 새로 실행됩니다.
4. 여러 파일을 한 번에 선택해도 됩니다. Windows 11에서는 **추가 옵션 보기** 안에 '보내기'가 있을 수 있습니다.
5. 마이그레이션 등으로 잠깐만 쓸 경우, 같은 카드의 **제거** 버튼으로 바로 정리할 수 있습니다. 영구 설치가 아닙니다.

> 수천 개 파일을 한 번에 보내는 경우 Windows 명령줄 길이 제한이 있으므로, 상위 폴더를 통째로 드래그하는 편이 안전합니다.

### CLI (헤드리스 수신/스크립트)

```powershell
# 받기 전용 (GUI 없이)
rust-wifi-transfer-cli recv --dir D:\Migration --port 45899

# 보내기
rust-wifi-transfer-cli send 192.168.0.20:45899 --pin 123456 C:\Users\me\Documents

# 상대 정보 확인
rust-wifi-transfer-cli probe 192.168.0.20:45899
```

`RUSTWIFI_CONFIG` 환경 변수로 설정 파일 위치를 바꿀 수 있습니다.

## 성능

측정값은 개발 머신의 **루프백**(127.0.0.1, 8 연결, 8 MiB 범위) 기준입니다. 실제 네트워크에서는 링크 속도가 상한입니다.

| 시나리오 | 결과 |
|---|---|
| 256 MiB 단일 파일 | 0.21 s (약 1.2 GB/s, 루프백 상한) |
| 5,000개 소형 파일 (약 20 MB) | 0.69 s (페어링 포함) |

일반적인 기대치:

- **1GbE**: 약 110 MB/s (라인 레이트)
- **2.5GbE**: 약 280 MB/s
- **Wi-Fi 6**: 환경에 따라 30~100 MB/s

### 더 빠르게

1. **유선 연결**을 사용하고, 가능하면 2.5GbE/10GbE를 사용합니다.
2. Windows Defender **실시간 검사 예외**에 받기 폴더와 `rust-wifi-transfer.exe`를 추가합니다. (소형 파일 전송에서 가장 큰 차이)
3. VPN, AP 격리(client isolation), 절전형 Wi-Fi를 끕니다.
4. `설정 → 동시 연결 수`(기본 8)와 `작업 범위`(기본 8 MiB)를 조정합니다. 10GbE·NVMe에서는 12~16 연결도 시도해 볼 만하고, 수신 디스크가 HDD라면 2~4로 줄이는 편이 빠를 수 있습니다.
5. 10GbE 이상에서 수십 GB 단일 파일만 옮긴다면 SMB/robocopy(커널 SMB, RDMA)가 더 빠를 수 있습니다. Rust WiFi Transfer는 **설정 없는 편의성 + 암호화 + 혼합 파일**에 최적화되어 있습니다.

## 지원 범위 / 엣지 케이스

- **아키텍처**: `x86_64-pc-windows-msvc` ↔ `aarch64-pc-windows-msvc` 양방향. 와이어 프로토콜은 리틀엔디언 고정, 아키텍처 종속 코드 없음.
- **긴 경로**: `\\?\` 확장 경로로 32,000자까지 처리.
- **스파스 파일**: NTFS 할당 범위를 질의해 구멍은 건너뛰고 실제 데이터만 전송.
- **심볼릭 링크/정션**: 링크로 재현(Windows는 개발자 모드/권한 필요). 링크를 통한 경로 우회는 차단.
- **메타데이터**: 수정/생성 시각, 읽기 전용·숨김·시스템·아카이브 속성 보존. ACL, ADS(Zone.Identifier), 하드링크는 아직 복제하지 않습니다.
- **충돌**: 대소문자 무시 충돌, 예약 이름(`CON`, `NUL`…), 끝 공백/점, 잘못된 문자 처리.
- **보내기 메뉴**: 현재 사용자 단위 바로가기 방식(설치 프로그램/관리자 불필요). 최상위 우클릭 메뉴에 직접 넣는 COM 셸 확장은 포함하지 않았습니다.
- **대량 전송**: 한 번에 루트 128개까지(폴더를 통째로 선택 권장), 매니페스트 최대 2,000,000 엔트리.
- **디스크 부족**: 매니페스트 단계에서 수신측이 여유 공간을 확인하고 거부합니다.
- **시계 오차**: 인증서/시간 검증을 사용하지 않으므로 새 PC의 시계가 틀려도 연결됩니다.
- **OneDrive/클라우드 자리표시자**: 내용을 읽을 수 없는 재분석 지점은 경고 후 건너뜁니다.

## 보안 모델

- 전송 구간은 기본적으로 **Noise XX (X25519 + ChaCha20-Poly1305 + BLAKE2s)** 로 암호화·상호 인증됩니다. 순방향 비밀성 제공.
- **평문 실험 모드**를 양쪽에서 켠 경우에만 데이터 프레임이 암호화되지 않습니다. 인증·페어링·키 고정은 그대로 적용되며, 기본값은 꺼짐입니다.
- 연결할 때마다 받는 PC 화면의 **6자리 PIN**으로 인증합니다. PIN은 30초마다 회전하며(HMAC 기반 파생), Noise 핸드셰이크 해시에 HMAC으로 묶여 중계 공격을 막습니다. 직전 30초 구간의 PIN만 추가로 인정하고, 실패는 5회/10분으로 제한됩니다.
- 최초 인증 시 상대 공개키를 저장해 두고, 이후 연결에서는 키가 바뀌면 거부합니다.
- 페어링 후에는 상대 **정적 공개키를 고정**합니다. 키가 바뀌면 전송을 거부합니다.
- 수신 경로는 `..`, 절대 경로, 예약 이름, 심볼릭 링크 상위 경로를 검증해 수신 폴더 밖으로 쓰지 않습니다.
- 받는 PC는 **페어링된 기기만** 자동 수락합니다. 새 기기는 PIN이 필요합니다.
- 서명되지 않은 실행 파일이므로 SmartScreen 경고가 뜰 수 있습니다. 배포 시 코드 서명을 권장합니다.

## 빌드

`v*` 태그를 푸시하면 GitHub Actions가 5개 플랫폼 바이너리를 만들어 릴리스에 첨부합니다.

| 플랫폼 | 러너 | 타깃 | 패키지 |
|---|---|---|---|
| Windows x64 | `windows-latest` | `x86_64-pc-windows-msvc` | `rust-wifi-transfer-windows-x64.zip` |
| Windows ARM64 | `windows-latest` | `aarch64-pc-windows-msvc` | `rust-wifi-transfer-windows-arm64.zip` |
| Linux x64 | `ubuntu-22.04` | `x86_64-unknown-linux-gnu` | `rust-wifi-transfer-linux-x64.tar.gz` |
| Linux ARM64 | `ubuntu-24.04-arm` | `aarch64-unknown-linux-gnu` | `rust-wifi-transfer-linux-arm64.tar.gz` |
| macOS Apple Silicon | `macos-15` | `aarch64-apple-darwin` | `rust-wifi-transfer-macos-arm64.tar.gz` |

릴리스에는 `SHA256SUMS.txt`도 함께 첨부됩니다. 서명되지 않은 바이너리이므로 macOS는
Gatekeeper, Windows는 SmartScreen 경고가 뜰 수 있습니다. macOS 러너는 GitHub의 Apple Silicon
용량에 따라 일시적으로 빌드가 취소될 수 있으며, 이 경우 다음 실행에서 다시 시도합니다.

### 로컬 빌드

```bash
# 현재 플랫폼
cargo build --release --bins

# Windows (Visual Studio Build Tools + ARM64 구성 요소 필요)
rustup target add x86_64-pc-windows-msvc aarch64-pc-windows-msvc
cargo build --release --target x86_64-pc-windows-msvc --bins
cargo build --release --target aarch64-pc-windows-msvc --bins

# macOS (Apple Silicon)
rustup target add aarch64-apple-darwin
cargo build --release --target aarch64-apple-darwin --bins
```

Linux GUI 빌드에는 개발 패키지가 필요합니다:
`libxkbcommon-dev libx11-dev libxcursor-dev libxrandr-dev libxi-dev libgl1-mesa-dev libwayland-dev`.

### macOS/Linux에서 크로스 컴파일

```bash
cargo install cargo-xwin
rustup target add x86_64-pc-windows-msvc aarch64-pc-windows-msvc
cargo xwin build --release --target x86_64-pc-windows-msvc --bins
cargo xwin build --release --target aarch64-pc-windows-msvc --bins
```

### 테스트

```bash
cargo test --lib --test transfer
```

통합 테스트는 실제 루프백 전송(페어링 → 3 MiB 병렬 범위 → 재전송 건너뛰기)을 검증합니다.

## 문제 해결

| 증상 | 확인 |
|---|---|
| 상대 PC가 안 보임 | 같은 서브넷인지, 방화벽/AP 격리, VPN 여부. `IP로 연결` 시도 |
| 연결은 되는데 전송이 안 됨 | 상대 PIN 확인, 받기 폴더 쓰기 권한, 디스크 여유 공간 |
| 속도가 느림 | 유선 사용, Defender 예외, Wi-Fi 절전, 동시 연결 수 상향 |
| 드래그 앤 드롭이 안 됨 | 앱을 **관리자 권한으로 실행하지 않았는지** 확인 (UIPI 제한) |
| '보내기' 메뉴에 Rust WiFi Transfer가 없음 | 메인 화면 왼쪽 카드에서 **추가** 클릭. Windows 11은 **추가 옵션 보기** 확인 |
| '보내기'로 전달이 실패함 | Rust WiFi Transfer가 실행 중인지, 같은 버전인지 확인. 메뉴를 제거 후 다시 추가 |
| ARM64 PC에서 느림 | x64 에뮬레이션 대신 ARM64 네이티브 `rust-wifi-transfer.exe` 사용 |
| 포트 충돌 | `설정 → 수신 포트` 변경 후 서버 재시작 |

## 설계 문서

프로토콜, 스케줄링, Windows 파일 처리, 성능 분석, 로드맵은 [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)를 참고하세요.

실제 와이어 프로토콜(프레이밍, 인증/세션, 메시지 레퍼런스, 범위·검증, 타임아웃)은 [docs/PROTOCOL.md](docs/PROTOCOL.md)에 정리되어 있습니다.

속도 병목 분석과 개선 우선순위는 [docs/PERFORMANCE_REVIEW.md](docs/PERFORMANCE_REVIEW.md)를 참고하세요.

전송 방식 벤치마크·선택 기능은 [docs/TRANSPORT_LAB.md](docs/TRANSPORT_LAB.md)에 정리되어 있습니다. 1단계(TCP+Noise / TCP plain 실측과 결과 적용)는 구현되어 있고, QUIC/WebSocket/FTP 비교 기준과 Auto 선택 정책, 단계별 계획이 함께 들어 있습니다.

## 라이선스

MIT
