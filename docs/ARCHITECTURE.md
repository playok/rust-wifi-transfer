# Rust WiFi Transfer 아키텍처

## 1. 목표와 비목표

### 목표

- 같은 LAN의 Windows PC 두 대 사이에서 폴더/파일을 **끌어다 놓기만으로** 전송
- 새 PC 세팅(마이그레이션)에서 수십~수백 GB, 수만 개 파일을 안정적으로 처리
- x64 ↔ ARM64 양방향, 설치 프로그램·관리자 권한 없이 동작
- 자동 검색 목록 + 연결마다 PIN 인증(30초 회전 PIN), 연결 상태는 앱 실행 중에만 유지
- 암호화된 전송, 수신 폴더 밖으로의 쓰기 차단
- 1GbE/2.5GbE에서 병목이 네트워크가 되도록(디스크/CPU가 되지 않도록) 설계

### 비목표(현재)

- 양방향 실시간 동기화(삭제 전파, 버전 관리)
- ACL/ADS/하드링크/재분석 지점의 완전한 복제
- 인터넷 너머 전송(NAT 통과, 릴레이)
- Windows 서비스/드라이버 수준 통합

## 2. 구성 요소

```
┌──────────────────────────── rust-wifi-transfer (GUI) ────────────────────────────┐
│  egui UI ── 명령 채널 ──▶ runtime thread (tokio)                      │
│     ▲                         │                                       │
│     │ 이벤트 채널             ├─ server  (수신: control + data)       │
│     └─────────────────────────┤                                       │
│                               ├─ client  (송신: control + data N개)   │
│                               └─ discovery (mDNS + UDP broadcast)     │
└──────────────────────────────────────────────────────────────────────┘
```

| 모듈 | 책임 |
|---|---|
| `src/proto.rs` | 제어 메시지, 매니페스트 엔트리, 상수 |
| `src/noise.rs` | Noise XX 핸드셰이크, 길이 프리픽스 프레이밍, AEAD 전송 |
| `src/identity.rs` | X25519 정적 키, PIN 증명(HMAC), 지문 |
| `src/discovery.rs` | mDNS 광고/검색, UDP 브로드캐스트, 피어 만료 |
| `src/server.rs` | 수신 세션, 매니페스트 계획, 범위 스케줄러, 디스크 쓰기 |
| `src/client.rs` | 연결/페어링, 스캔, 매니페스트 전송, 데이터 워커 |
| `src/manifest.rs` | 파일 트리 스캔, 스파스 범위, 범위 분할 |
| `src/fsutil.rs` | 긴 경로, positional I/O, 스파스/속성/시각 |
| `src/runtime.rs` | GUI/CLI 공용 백그라운드 런타임 |
| `src/inbox.rs` | 실행 중인 인스턴스로 파일 목록을 넘기는 로컬 IPC (SendTo) |
| `src/sendto.rs` | 탐색기 '보내기' 바로가기 설치/제거 |
| `src/ui.rs` | egui UI, 드래그 앤 드롭, PIN/설정 다이얼로그 |

## 3. 검색(Discovery)

두 경로를 동시에 사용하고 결과를 하나의 피어 레지스트리로 합칩니다.

1. **mDNS**: `_rustwifi._tcp.local.` 서비스 광고.
   - TXT: `id`(공개키 해시 16 hex), `name`, `arch`, `v`
   - SRV: 수신 TCP 포트, A/AAAA: 로컬 IPv4 주소
   - `RustWiFiTransfer-{id}` 인스턴스 이름으로 충돌 방지
2. **UDP 브로드캐스트**: 포트 `45898`.
   - 3초마다 announce, 30초마다 query
   - 패킷: `{m:"RUSTWIFI1", k:"announce|query", id, name, arch, port, v}`
   - 수신측은 query에 unicast로 응답
   - 서브넷 브로드캐스트 주소를 인터페이스별로 계산

피어는 `id` 기준으로 병합되며, mDNS/ UDP 중 하나만 동작해도 검색됩니다. mDNS 피어는 서비스 제거 이벤트(TTL 만료/종료)로, UDP 전용 피어는 15초 무응답으로 제거됩니다.

> 검색은 편의 기능일 뿐 신뢰 경계가 아닙니다. 실제 인증은 Noise + PIN/키 고정으로 수행합니다.

## 4. 연결과 페어링

### 4.1 전송 계층

- TCP + **Noise XX** (`Noise_XX_25519_ChaChaPoly_BLAKE2s`)
- 각 메시지는 `u16 BE 길이 + Noise 메시지`로 프레이밍
- Noise 전송 모드에서 송/수신 nonce를 분리 관리하기 위해
  `into_stateless_transport_mode()`를 사용하고, 쓰기 잠금 안에서 nonce를
  할당해 **암호문이 nonce 순서대로 소켓에 나가도록** 보장
- 최대 평문 60 KiB (Noise 65,535 B 한계 - 16 B 태그)

장점:

- 인증서/CA/시계 문제 없음 → 새 PC의 시계가 틀려도 동작
- 상호 인증 + 순방향 비밀성
- 순수 Rust 의존성으로 x64/ARM64 크로스 컴파일이 단순

### 4.2 최초 페어링

```
Sender                                  Receiver
  │──── TCP + Noise XX ───────────────────▶│
  │◀──────────── HelloAck(paired=false) ───│
  │  PairRequest{ HMAC-SHA256(PIN,         │
  │     handshake_hash || "rust-wifi-transfer-pair-v1") } │
  │───────────────────────────────────────▶│  PIN 검증(5회/10분 제한)
  │◀──────────── PairResult(ok) ───────────│  양쪽 config에 공개키 저장
```

- PIN은 받는 PC 화면에 표시되는 6자리로, 서버 시작 시 만든 시드에서 30초 시간 창마다 HMAC으로 파생한다(직전 창까지 허용).
- 증명이 **핸드셰이크 해시**에 묶여 있어, 능동적 중계자는 PIN을 모르면 통과할 수 없습니다.
- 성공 시 양쪽 모두 `config.json`의 `paired[]`에 `(id, public_key, name, arch)`를 저장.
- 이후 연결은 공개키 고정으로 자동 승인. 상대 키가 바뀌면 거부.

### 4.3 데이터 연결 인증

제어 연결에서 발급한 16바이트 세션 토큰을 `DataHello`에 담아 전달합니다. 서버는
`토큰 일치 + DataHello의 Noise 정적키 == 제어 연결의 정적키`를 확인합니다.
따라서 LAN의 다른 기기가 데이터 포트에 붙어도 파일을 받아갈 수 없습니다.

## 4.5 탐색기 '보내기'와 단일 인스턴스 IPC

드래그 앤 드롭과 함께 Explorer의 **보내기(Send to)** 메뉴를 두 번째 전송 통로로
지원합니다.

```
[탐색기: 파일 선택 → 우클릭 → 보내기 → Rust WiFi Transfer]
        │  (Windows가 선택 경로를 인수로 전달)
        ▼
  rust-wifi-transfer.exe (두 번째 프로세스)
        │  단일 인스턴스 잠금 실패
        ▼
  127.0.0.1:<ephemeral>  ── token + paths ──▶  실행 중인 Rust WiFi Transfer (primary)
        │                                        │
        │◀────────────── ack ───────────────────│
        ▼
     즉시 종료                              UI에 PC 선택 창 표시
```

- primary는 시작 시 `%LOCALAPPDATA%\RustWiFiTransfer\inbox.json`에
  `{version, port, token, pid}`를 원자적으로 기록합니다.
- 두 번째 프로세스는 파일 경로들을 JSON으로 보내고 ack 후 종료합니다.
- primary는 경로를 `AppEvent::QueuedPaths`로 UI에 전달합니다. 드래그 앤 드롭과
  동일하게 **선택된 PC/유일한 온라인 PC로 바로 전송**하거나, 여러 PC가 있으면
  선택 창을 엽니다. 이미 열린 선택 창이 있으면 경로를 병합합니다(Windows가
  파일별로 여러 번 실행해도 동작).
- 보안: 리스너는 `127.0.0.1`에만 바인딩하고 32바이트 랜덤 토큰을 검사합니다.
  토큰 파일은 사용자 전용 데이터 디렉터리에 저장(Unix 0600)됩니다. 경로는
  실행되지 않고 UI의 전송 후보로만 사용됩니다.
- 바로가기는 `%APPDATA%\Microsoft\Windows\SendTo\Rust WiFi Transfer.lnk`에 생성하며
  관리자 권한/설치 프로그램이 필요 없습니다. Rust WiFi Transfer가 꺼져 있으면 두 번째
  프로세스가 primary가 되어 GUI를 띄웁니다. 추가/제거는 메인 화면 왼쪽의
  **탐색기 '보내기' 메뉴** 카드에서 즉시 수행할 수 있어, 마이그레이션 후
  바로 정리할 수 있습니다.
- Windows 11에서는 '보내기'가 **추가 옵션 보기** 안에 표시될 수 있습니다.
- 수천 개 파일을 한 번에 선택하면 Windows 명령줄 길이 제한에 걸릴 수 있으므로
  상위 폴더를 드래그하는 편이 안전합니다.
- 최상위 우클릭 메뉴에 직접 항목을 넣는 COM 셸 확장(`IExplorerCommand`)은
  설치/서명 부담이 커서 포함하지 않았습니다.

## 5. 프로토콜

> 바이트 단위 프레이밍, 인증/세션, 전체 메시지 레퍼런스와 타임아웃은 [PROTOCOL.md](PROTOCOL.md)를 참고하세요.

### 5.1 프레임

Noise 평문 내부:

```
제어:  [1][bincode(ControlMsg)]
데이터: [2][u32 seq LE][payload ≤ 60 KiB]
```

### 5.2 제어 메시지

| 메시지 | 방향 | 설명 |
|---|---|---|
| `Hello` | S→R | 기기 정보, 프로토콜 버전 |
| `HelloAck` | R→S | 페어링 여부, PIN 허용 여부, 수신자 정보 |
| `PairRequest/PairResult` | 양방향 | PIN 증명 |
| `ManifestStart` | S→R | 전송 ID, 루트 목록 |
| `ManifestChunk` | S→R | 엔트리 묶음(약 45 KiB 단위) |
| `ManifestEnd` | S→R | 파일 수/바이트 합계 |
| `Plan` | R→S | 수락 여부, 실제 루트 이름, 건너뛸 인덱스 범위, 토큰, 병렬 수 |
| `Progress` | R→S | 완료 바이트/파일 수 (500 ms) |
| `Done` | R→S | 성공/실패, 저장 경로, 소요 시간 |
| `Cancel` | 양방향 | 취소 |
| `DataHello/DataReady` | S→R | 데이터 연결 인증 |
| `Grant` | R→S | `(seq, file_id, offset, len)` 작업 할당 |
| `RangeDone` | S→R | `(seq, xxh3(range))` |
| `RangeFailed` | S→R | 원본 읽기 실패 |
| `NoMoreWork` | R→S | 작업 없음, 연결 종료 |

### 5.3 매니페스트

`Entry`:

```
root: u32            # 루트 인덱스
rel: String          # 루트 내 상대 경로, '/' 구분, 루트 파일은 ""
kind: File|Dir|Symlink
size, mtime_ms, ctime_ms, attrs
link: Option<String>
allocated: Option<Vec<{offset,len}>>   # 스파스 파일의 실제 할당 범위
```

- 파일 데이터는 보내지 않고 메타데이터만 먼저 스캔합니다(수십만 파일도 수 초).
- `ManifestChunk`는 bincode 크기가 45 KiB를 넘지 않도록 8개마다 검사해 분할합니다.
- 루트 개수는 128개, 압축된 건너뛰기 범위는 2,000개로 제한합니다
  (제어 메시지 60 KiB 한계 보호).

## 6. 수신 계획(Planning)

수신측은 매니페스트를 받은 뒤 **디스크 상태를 기준으로** 실제 저장 계획을 만듭니다.

1. 모든 `rel` 경로를 검증: 절대 경로, `..`, 예약 이름, 금지 문자, 255자 초과,
   끝 공백/점 거부. 하나라도 위반하면 전송 전체를 거부(경로 탈출 방지).
2. 같은 루트 내 대소문자 무시 중복, **심볼릭 링크 조상**을 통과하는 엔트리는 건너뜀.
   (링크를 만든 뒤 그 링크를 통해 파일을 쓰는 공격 차단)
3. 루트별 저장 이름 결정:
   - 디렉터리: 기존 실제 디렉터리면 병합, 파일/링크면 `이름 (2)`로 변경
   - 파일/링크: 충돌 정책(rename/overwrite/skip), 동일 파일이면 건너뜀
4. 디렉터리를 부모→자식 순으로 생성하고, 이름이 바뀐 디렉터리 매핑을 유지.
5. 파일별 최종 경로와 `.rwtpart` 임시 경로, 범위 목록을 계산.
6. 여유 공간 확인 후 `Plan` 전송. 건너뛴 엔트리는 `SkipRange{start,end}`로 압축해
   전송합니다(수만 개 스킵 시에도 메시지 크기 억제).

충돌 정책 기본값은 `Rename`이며, `skip_identical`이 켜져 있으면
`크기 동일 && |mtime 차이| ≤ 2초`인 파일을 건너뜁니다. 같은 폴더를 다시 보내는
마이그레이션 재시도에서 매우 유용합니다.

## 7. 전송 스케줄링

### 7.1 수신측 주도 작업 분배

```
Receiver                                      Sender worker × N
  pending: VecDeque<Range>  ── Grant × ≤4 ─▶  원본 범위 2 MiB 스트리밍 읽기
  (파일별 8 MiB, 스파스는 할당 구간만)         (1블록 프리페치, 증분 xxh3)
                                             ├─ 65,506 B Data × M
                                             └─ RangeDone(xxh3)

  디스크 쓰기(1 MiB 배치)  ◀───────────────────┘
  RangeDone 즉시 다음 Grant (파이프라이닝)
```

- **수신측이 작업을 할당**하므로 디스크가 느리면 자연스럽게 백프레셔가 걸립니다.
- 연결당 최대 4개 Grant를 미리 보내 왕복 대기를 없앱니다. 송신측은 범위를 순서대로 처리합니다.
- 송신측은 범위 전체를 메모리에 올리지 않고 2 MiB 블록으로 읽어 보냅니다.
- 여러 파일의 범위가 큐에 섞여 있어 작은 파일 수만 개도 병렬 처리됩니다.
- 수신측은 충돌/디스크 경합을 막기 위해 **한 번에 하나의 전송**만 수락합니다.
  송신 UI는 전송 중 추가된 작업을 **FIFO 대기열**에 넣고, 현재 전송이 끝나면
  자동으로 다음 작업을 시작합니다. 대기열은 현재 앱 세션에만 유지됩니다.
- 큰 단일 파일은 여러 연결이 서로 다른 오프셋을 동시에 받습니다.
- 각 범위는 xxh3로 검증하고, 불일치/시간 초과 시 최대 3회 재요청합니다.
- 데이터 연결이 끊기면 송신 워커가 최대 3회 재연결하고, 수신측은 미완료 범위를
  큐 앞에 되돌립니다.

### 7.2 파일 쓰기

- `.rwtpart` 임시 파일에 positional write (`seek_write`/`write_at`).
  연결별 파일 핸들 캐시 + 1 MiB 배치로 시스템 콜 감소.
- 스파스 파일은 `FSCTL_SET_SPARSE` 후 할당된 범위만 기록, 나머지는 구멍으로 유지.
- 전송 완료 후 파일 핸들이 모두 닫히면 한 번에 `rename`하여 최종 이름으로 교체.
  (Windows에서 열린 파일 rename 실패를 피하고, 실패 시 `.rwtpart`만 남김)
- 디렉터리 수정 시간은 자식보다 나중(깊은 순서 역순)에 적용.

## 8. Windows 파일 처리

| 항목 | 처리 |
|---|---|
| 긴 경로 | 모든 FS 호출에 `\\?\` / `\\?\UNC\` 확장 경로 |
| 스파스 | `GetFileInformationByHandleEx` + `FSCTL_QUERY_ALLOCATED_RANGES` |
| 수정/생성 시각 | `filetime`으로 mtime/atime, 생성 시각은 현재 미적용 |
| 속성 | 읽기 전용/숨김/시스템/아카이브만 안전하게 복원 |
| 심볼릭 링크 | `symlink_file`/`symlink_dir` 시도, 권한 없으면 경고 |
| 재분석 지점 | `read_link` 실패 시(클라우드 자리표시자 등) 경고 후 건너뜀 |
| 읽기 힌트 | 송신 파일은 `FILE_FLAG_SEQUENTIAL_SCAN` |
| 원자적 저장 | `.rwtpart` → `rename` (Windows `MoveFileEx(REPLACE_EXISTING)`) |
| 대소문자 충돌 | 소문자 경로 키로 충돌 감지, 두 번째 항목 이름 변경 |

## 9. 성능 설계

### 9.1 왜 TCP + 다중 연결인가

- QUIC은 스트림 다중화가 매력적이지만 Windows에서 UDP 처리/GSO 지원 편차,
  방화벽 정책, 사용자 공간 혼잡 제어 비용이 있습니다.
- TCP는 방화벽 통과가 쉽고 Windows autotuning을 그대로 활용할 수 있습니다.
- 다중 연결로 파일 단위/범위 단위 병렬성을 확보해 단일 스트림의 한계를 보완합니다.
- **소켓 버퍼를 직접 설정하지 않습니다.** Windows에서 `SO_RCVBUF`를 명시하면
  수신 윈도 자동 조정이 꺼져 오히려 느려질 수 있습니다.

### 9.2 왜 압축하지 않는가

- 마이그레이션 대상은 사진/동영상/압축 파일/이미 압축된 데이터가 많아
  압축 이득이 작고 CPU 비용이 큽니다.
- 1GbE에서는 디스크/네트워크가 병목이고, 2.5GbE에서도 ChaCha20-Poly1305
  (SIMD) 비용은 링크 대역폭보다 충분히 큽니다.
- 텍스트/로그 위주라면 향후 "자동 압축(샘플 엔트로피 검사 후 zstd)" 옵션을 추가할 수 있습니다.

### 9.3 처리량에 영향을 주는 것

1. Windows Defender 실시간 검사(소형 파일에서 최대 수 배 차이)
2. 디스크 쓰기(HDD/QLC, 조각난 NTFS)
3. Wi-Fi 절전/재전송, AP 격리, VPN
4. 파일 수(메타데이터·open/rename 비용)
5. 연결 수/범위 크기(기본 8 × 8 MiB)

## 10. 장애 처리

| 상황 | 동작 |
|---|---|
| 페어링 PIN 오류 | 거부 + 실패 횟수 제한, 양쪽에 이벤트 |
| 상대 키 변경 | 전송 거부(보안 경고) |
| 디스크 부족 | 매니페스트 단계에서 Plan 거부 |
| 데이터 연결 끊김 | 해당 범위 재할당, 송신 워커 재연결(3회) |
| 범위 해시 불일치 | 최대 3회 재전송 후 실패 |
| 제어 연결 끊김 | 수신 세션 취소, `.rwtpart` 삭제 |
| 앱 종료 | 진행 중 전송 취소, 다음 실행에서 처음부터(현재) |
| 같은 PC에서 중복 실행 | 파일 잠금으로 두 번째 인스턴스 차단 |

## 11. x64 ↔ ARM64

- 모든 의존성 pure Rust(Noise, tokio, mdns-sd, egui)로 크로스 컴파일 단순.
- 와이어 포맷은 명시적 리틀엔디언, `#[repr]` 구조체 직렬화를 사용하지 않음.
- ARM64 네이티브 빌드(`aarch64-pc-windows-msvc`)를 배포해야 에뮬레이션 비용이 없습니다.
- Windows ARM64에서도 Winsock/파일 API는 동일하므로 별도 분기 없음.
- 경로 문자열은 UTF-8로 전송하고 수신 시 UTF-16으로 변환합니다.
  (Windows에서 표현 불가능한 유니코드 대리쌍은 `to_string_lossy`로 대체)

## 12. 향후 로드맵

### 12.1 재시작 후 이어받기 (우선순위 높음)

현재는 실패 시 `.rwtpart`를 삭제합니다. 다음 설계로 안전한 재개를 추가할 수 있습니다.

- 파일별 sidecar `.rwtpart.pcjournal`
  - magic, 파일 크기, 범위 크기, 완료 비트맵, 완료 범위별 xxh3
- 재전송 시 크기+mtime+저널이 일치하면 완료 범위를 건너뛰고 나머지만 Grant
- 기본은 "저널 신뢰", 옵션으로 전체 재검증
- 1 TB 파일/8 MiB 범위 = 131,072 비트맵(16 KiB) + 해시(4 MiB) 수준

### 12.2 메타데이터 완전성

- ACL: `GetNamedSecurityInfo` → SDDL → 수신측 `SetNamedSecurityInfo`
- ADS: `FindFirstStreamW`/`FindNextStreamW`로 `Zone.Identifier` 등 복제
- 하드링크: `GetFileInformationByHandle`의 파일 인덱스로 그룹화 후 `CreateHardLink`
- 생성 시각(`SetFileTime`) 및 무결성 스트림

### 12.3 편의 기능

- 트레이 상주 + Windows 시작 시 자동 실행
- Explorer 우클릭 "Rust WiFi Transfer로 보내기" (Shell Extension)
- 전송 속도 제한, 예약 전송
- 수신 완료 토스트 알림
- 다중 수신자 브로드캐스트(1→N)
- 폴더 감시(자동 미러링) 모드
- 코드 서명 + 자동 업데이트

### 12.4 전송 최적화

- 자동 압축(엔트로피 샘플링 후 zstd level 1)
- 수신 디스크 종류/큐 깊이에 따른 동적 범위 크기
- `TransmitFile`/`splice`는 암호화 때문에 사용 불가 → 대신 대형 AEAD 레코드
  (Noise 키 분리 후 1 MiB 레코드)로 CPU/시스템 콜 절감
- 10GbE 이상을 위한 선택적 QUIC/`io_uring`(Linux) 백엔드

## 13. 검증

- 단위 테스트: 경로 검증(zip-slip), 예약 이름, HMAC, 범위 분할, positional I/O,
  고유 이름 생성
- 통합 테스트(`tests/transfer.rs`): 실제 TCP + Noise + 병렬 범위로
  3 MiB 파일/빈 파일/한글 이름/중첩 폴더/심볼릭 링크 전송, `.rwtpart` 잔여물 없음,
  동일 파일 재전송 시 건너뛰기, 단일 파일 루트/이름 충돌 검증
- IPC 테스트(`tests/inbox.rs`): SendTo 경로 전달, 토큰/ack, 종료 시 정보 파일 제거
- 수동: macOS 호스트에서 Windows x64/ARM64 크로스 빌드 및 PE 링크 확인
- CLI 루프백: 256 MiB 단일 파일, 5,000개 소형 파일 전송 확인

## 14. 알려진 제한

- 한 번에 **하나의 수신 전송**만 허용(디스크 경합/충돌 방지). 추가 요청은 Plan 거부.
- ACL/ADS/하드링크/생성 시각 미복제.
- 전송 중 앱 종료/네트워크 단절 시 해당 파일은 처음부터 재전송.
- 송신 대기열은 앱을 종료하면 사라집니다(세션 한정).
- 자동 검색은 같은 서브넷만. 라우터 너머는 `IP로 연결` 필요.
- 자동 검색/수신은 **IPv4** 기준입니다(수동 주소도 IPv4).
- Windows 방화벽 규칙은 사용자 승인(UAC) 필요.
