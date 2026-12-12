# Rust WiFi Transfer 전송 프로토콜

> 프로토콜 버전: **5** (`PROTO_VERSION`, `src/proto.rs`)  
> 구현: `src/proto.rs`, `src/noise.rs`, `src/client.rs`, `src/server.rs`, `src/runtime.rs`  
> 설계 배경: [ARCHITECTURE.md](ARCHITECTURE.md) · 전송 방식 비교/벤치마크: [TRANSPORT_LAB.md](TRANSPORT_LAB.md)

이 문서는 두 PC 사이에서 실제로 오가는 바이트와 상태 전이를 설명한다. 버전이 다르면
`Hello`/`HelloAck` 단계에서 연결을 거부하므로, 두 PC는 같은 버전을 사용해야 한다.

## 1. 구성 요소

| 요소 | 내용 |
|---|---|
| 전송 계층 | TCP (기본 45899) |
| 보안 계층 | Noise XX (`Noise_XX_25519_ChaChaPoly_BLAKE2s`) |
| 직렬화 | `bincode`(제어 메시지), `serde_json`(UDP 검색) |
| 파일 무결성 | 범위별 **xxHash3 64-bit** |
| 발견 | mDNS `_rustwifi._tcp.local.` + UDP 브로드캐스트 45898 |
| 전송 단위 | 작업 범위(range) = 기본 8 MiB, 연결 수 = 기본 8 |

연결은 세 종류다.

1. **제어 연결** — 항상 하나. 매니페스트/계획/진행/완료를 주고받는다.
2. **데이터 연결** — 전송마다 N개. 수신측이 요청(Grant)하고 송신측이 바이트를 보낸다.
3. **연결 확인 연결** — 피어 목록의 `연결` 버튼용. 인증 후 `Ping`/`Pong`만 하고 닫는다.

세 연결 모두 Noise XX 핸드셰이크로 시작하며, 상대 정적 공개키(X25519)가 기기 ID의 근거다.

## 2. 피어 발견

### 2.1 mDNS

- 서비스 타입: `_rustwifi._tcp.local.`
- 인스턴스: `RustWiFiTransfer-<기기ID>`
- 호스트: `rustwifitransfer-<기기ID>.local.`
- TXT: `id`(16 hex), `name`, `arch`(`x64`/`ARM64`), `v`(프로토콜 버전)

### 2.2 UDP 브로드캐스트 (보조)

- 포트 **45898**, JSON 한 패킷:

```json
{"m":"RUSTWIFI1","k":"announce","id":"1f50…","name":"PC","arch":"ARM64","port":45899,"v":5}
```

- `k`: `announce` | `query`
- announce 3초 주기, query 30초 주기, 15초간 소식이 없으면 목록에서 제거
- `v`가 다르거나 자기 ID면 무시

발견은 **주소 힌트일 뿐 신뢰 경계가 아니다.** 실제 인증은 Noise + PIN/키 고정으로 한다.

## 3. 프레이밍

### 3.1 Noise 핸드셰이크

XX 패턴 3-메시지. 핸드셰이크 프레임도 아래와 같은 길이 프리픽스를 쓴다.

```text
[u16 BE 길이][Noise 핸드셰이크 메시지]
```

핸드셰이크가 끝나면 양쪽은 다음을 얻는다.

- `remote_static`: 상대 X25519 공개키 (32바이트)
- `handshake_hash`: XX 해시 (32바이트) — PIN 증명에 사용
- 전송 모드(`StatelessTransportState`)와 송/수신 nonce

### 3.2 전송 프레임

암호화 모드(기본):

```text
[u16 BE n][Noise transport ciphertext (평문 + 16B tag)]
n = 평문 길이 + 16,  최대 65535
```

평문 모드(`TCP plain`, 실험):

```text
[u16 BE n][평문 그대로]
n = 평문 길이, 최대 65519 (송신 구현 상한 65511)
```

모드 전환은 **양쪽이 같은 경계에서** 수행한다: 제어 연결은 인증(`PairRequest`/`PairResult`,
최초 페어링 포함)이 끝난 직후, 데이터 연결은 `DataHello`/`DataReady` 직후.

### 3.3 내부 프레임 종류

Noise 평문(또는 plain 모드 본문) 첫 바이트로 구분한다.

| 값 | 이름 | 형식 |
|---|---|---|
| `0x01` | 제어 | `[0x01][bincode(ControlMsg)]` |
| `0x02` | 데이터 | `[0x02][u32 LE seq][payload]` |

- 제어 메시지 최대 **60 KiB** (`MAX_CONTROL_MSG`)
- 데이터 청크 최대 **65,506 바이트** (`DATA_CHUNK`: Noise 상한 65,535 − tag 16 − 안전 여유 8 − 헤더 5)
- `seq`는 범위마다 수신측이 부여한 순번. 같은 범위의 모든 데이터 프레임은 같은 `seq`를 쓴다.

## 4. 인증과 세션

### 4.1 Hello / HelloAck

송신측이 제어 연결을 열고 `Hello`를 보낸다.

```text
Hello   { device: {id,name,arch,proto}, plain: bool }
HelloAck{ ok, error?, paired, allow_pairing, peer, plain }
```

수신측 검사:

1. `device.proto != PROTO_VERSION` → `ok=false`
2. `device.id != short_id(remote_static)` → `ok=false` (기기 ID 위조 차단)
3. `paired` = 저장된 공개키와 일치하는 페어링 존재 여부
4. `plain` = 요청했고 수신 설정 `allow_plaintext`가 켜져 있을 때만 true

### 4.2 PIN

수신 PC는 30초마다 바뀌는 6자리 PIN을 화면에 표시한다.

```text
window  = floor(수신측_가동시간 / 30초)
tag     = HMAC-SHA256(seed, "rust-wifi-transfer-pin-v1" || window(u64 BE))
PIN     = (u32 BE(tag[0..4]) % 1,000,000)을 6자리로
```

- `seed`는 서버 시작 시 난수 32바이트
- 검증은 **현재 창 + 직전 창**만 허용 (입력 중 회전 대비, 최대 60초 유효)
- 실패 제한: 공개키당 5회 / 전체 30회 / 10분

증명값은 PIN을 키로 하고 Noise 핸드셰이크 해시를 묶는다.

```text
proof = HMAC-SHA256(PIN, "rust-wifi-transfer-pair-v1" || handshake_hash)
```

중계자(MITM)는 PIN을 모르면 통과할 수 없고, 다른 연결의 proof를 재사용할 수도 없다.

### 4.3 PairRequest / PairResult

`PairRequest{ proof }`는 두 경우에 쓰인다.

| 상황 | 수신측 동작 |
|---|---|
| 미페어링 | PIN 검증 → 페어링 저장 → `PairResult{ok:true}` |
| 이미 페어링 | PIN 검증만 (세션 인증) → `PairResult{ok:true}` |

`PairResult{ok:false, error}`면 송신측은 연결을 중단하고 PIN 입력을 다시 받는다.

### 4.4 연결(세션) 의미

- 앱에서 `연결`을 누를 때마다 PIN 인증을 수행한다. **페어링 여부와 무관**하다.
- 연결 상태는 **앱 실행 중에만** 유효한 인메모리 세션이다. 재시작하면 다시 PIN을 묻는다.
- 이후 파일 전송/벤치마크는 새 연결을 열지만, 수신측은 저장된 공개키(페어링)로 수락한다.
- 키가 바뀌면 송신측의 `expected_pk_hex` 검사와 수신측 페어링 검사에서 거부된다.
- 연결 확인은 `Ping` → `Pong`(10초 타임아웃)으로 끝난다.
- 인증이 성공하면 **양쪽 모두** 해당 피어를 연결됨으로 표시한다. 수신측은 `PairRequest`
  검증 직후(첫 페어링 포함) 이벤트로 갱신하고, 파일 전송을 시작한 경우에도 동일하게 표시한다.
  표시 상태는 앱 실행 중에만 유지된다.

## 5. 제어 메시지

모든 제어 메시지는 `0x01` 프레임의 `bincode(ControlMsg)`다. 화살표는 방향이다.

### 5.1 연결/인증

| 메시지 | 방향 | 필드 |
|---|---|---|
| `Hello` | S→R | `device`, `plain` |
| `HelloAck` | R→S | `ok`, `error`, `paired`, `allow_pairing`, `peer`, `plain` |
| `PairRequest` | S→R | `proof: Vec<u8>` |
| `PairResult` | R→S | `ok`, `error` |
| `Ping` / `Pong` | S↔R | 없음 |

### 5.2 파일 전송

| 메시지 | 방향 | 필드 / 의미 |
|---|---|---|
| `ManifestStart` | S→R | `transfer_id`, `roots`, `parallel`, `range_mb` |
| `ManifestChunk` | S→R | `entries: Vec<Entry>` (약 45 KiB 단위) |
| `ManifestEnd` | S→R | `total_files`, `total_bytes`(전송 바이트), `total_logical`(논리 크기) |
| `Plan` | R→S | `accepted`, `error`, `root_names`, `skip`, `parallel`, `token`, `total_bytes`, `total_files`, `free_bytes` |
| `Progress` | R→S | `bytes_done`, `files_done`, `total_bytes`, `total_files` (500 ms 주기) |
| `Done` | R→S | `ok`, `error`, `target_dir`, `elapsed_ms`, `bytes` |
| `Cancel` | 양방향 | `reason` |

`Plan.skip`은 **엔트리 인덱스 구간**(`start` 포함, `end` 제외) 목록이다. 동일 파일/경로
충돌/심볼릭 링크 하위 등 전송하지 않는 항목을 알려준다.

### 5.3 데이터 연결

| 메시지 | 방향 | 필드 / 의미 |
|---|---|---|
| `DataHello` | S→R | `transfer_id`, `token`, `plain` |
| `DataReady` | R→S | 수락/모드 전환 지점 |
| `Grant` | R→S | `seq`, `file_id`, `offset`, `len` — 이 범위를 보내라는 요청. 연결당 최대 4개까지 미리 보낼 수 있다(파이프라이닝) |
| `RangeDone` | S→R | `seq`, `hash` — 범위 끝, xxHash3-64 |
| `RangeFailed` | S→R | `seq`, `error` — 읽기 실패 등 |
| `NoMoreWork` | R→S | 남은 범위 없음, 연결 종료 가능 |

`DataHello` 검증: `(transfer_id, token)`이 활성 세션과 일치하고, Noise 정적 키가
제어 연결과 같은 상대여야 한다. 토큰은 전송마다 난수 16바이트다.

### 5.4 벤치마크

| 메시지 | 방향 | 필드 |
|---|---|---|
| `BenchRequest` | S→R | `bench_id`, `bytes`, `parallel`, `range_mb`, `plain` |
| `BenchPlan` | R→S | `accepted`, `error`, `plain`, `parallel`, `total_bytes`, `ranges`, `token` |

이후 데이터 연결/`Grant`/`RangeDone`/`Done` 흐름은 파일 전송과 동일하며,
수신측은 바이트를 **메모리에서 버린다**(디스크 쓰기 없음). 송신측은 크기만 맞춘
0으로 채운 버퍼를 사용한다(압축은 하지 않음).

## 6. 파일 전송 절차

```text
송신(S)                                              수신(R)
  │── TCP + Noise XX ────────────────────────────────▶│
  │── Hello ─────────────────────────────────────────▶│
  │◀────────────────────────────── HelloAck ──────────│
  │── (미페어링/세션 인증) PairRequest ───────────────▶│
  │◀────────────────────────────── PairResult ────────│
  │── ManifestStart{transfer_id, parallel, range_mb} ▶│
  │── ManifestChunk × N ─────────────────────────────▶│  경로 검증/계획 생성
  │── ManifestEnd ───────────────────────────────────▶│
  │◀──────────────── Plan{token, skip, parallel} ─────│  (거부 시 error)
  │                                                    │
  │── 데이터 연결 1..N (Noise + DataHello{token}) ────▶│
  │◀────────────────────────────── DataReady ─────────│
  │◀──────────────── Grant{seq,file,off,len} ─────────│  수신측이 당겨가는 구조
  │── Data{seq, chunk} × M ──────────────────────────▶│  1 MiB 버퍼로 모아 쓰기
  │── RangeDone{seq, xxh3} ──────────────────────────▶│  해시/길이 검증 → 완료
  │◀──────────────── Grant{다음 범위} ────────────────│
  │        … 반복 (연결마다 독립적으로) …              │
  │◀────────────────────────────── NoMoreWork ────────│
  │◀────────────────────────────── Done{ok,bytes} ────│  .rwtpart → 최종 이름
```

- **전송은 수신측 주도**다. 수신측이 범위 큐에서 `Grant`하고, 송신측은 그 범위만 보낸다.
  연결 하나가 느리거나 끊겨도 다른 연결이 남은 범위를 이어받는다.
- **Grant 파이프라이닝**: 수신측은 `RangeDone`을 기다리지 않고 연결당 최대 4개(`GRANT_WINDOW`)의
  `Grant`를 미리 보낸다. 송신측은 순서대로 처리하므로 데이터 프레임 순서는 그대로다.
  연결이 끊기면 아직 끝나지 않은 범위는 전부 큐로 돌아간다. (왕복 대기 제거 → 단일 연결 +75%)
- 매니페스트는 `ManifestEnd`까지 스트리밍하며 받는다(최대 2,000,000 엔트리).
- 수신측은 매니페스트를 검증하고 계획을 만든 뒤에만 `Plan{accepted:true}`를 보낸다.
  이 단계에서 공간 부족/경로 오류/다른 전송 진행 중이면 `accepted:false` + `error`.
- `Progress`는 500 ms마다, UI 반영은 200 ms 스로틀로 집계된다.

### 6.1 매니페스트 구조

```text
RootInfo { name, kind, mtime_ms, attrs, link? }
Entry {
  root: u32,        // roots 인덱스
  rel: String,      // 루트 기준 상대 경로, '/' 구분
  kind: File|Dir|Symlink,
  size, mtime_ms, ctime_ms, attrs,
  link?: String,    // 심볼릭 링크 대상
  allocated?: [Extent{offset,len}]  // 스파스 파일의 실제 할당 구간
}
```

- 파일 1개 = `root` + `rel`. 루트 자체가 파일/링크면 `rel`은 빈 문자열.
- `allocated=null`이면 파일 전체를 보낸다. 값이 있으면 **할당된 구간만** 전송한다.
- `total_bytes`는 할당 구간 합(전송량), `total_logical`은 논리 크기 합이다.

## 7. 범위(range)와 검증

- 범위 크기: `range_mb`(1~64 MiB, 기본 8 MiB). 수신측이 clamp한다.
- 파일은 `offset`부터 `range_bytes`씩 잘라 범위 목록을 만든다. 마지막 범위는 남은 길이.
- `Grant.len`은 송신측이 요청한 `range_bytes`를 넘을 수 없다(수신측 clamp + 송신측 검증).
- 송신측은 범위를 **2 MiB 블록으로 스트리밍**하며 읽고(1블록 프리페치) 증분 xxHash3을 계산한다.
  범위 전체를 메모리에 올리지 않는다.
- 송신측은 범위 데이터를 `DATA_CHUNK`(60 KiB) 단위 프레임으로 보내고, 마지막에 `RangeDone{hash}`.
- 해시는 **보낸 바이트 전체에 대한 xxHash3-64**다. 수신측은 받은 바이트로 같은 해시를 계산해
  길이와 해시가 모두 맞을 때만 완료 처리한다.
- 실패 시 그 범위는 큐 맨 앞으로 되돌아가 **최대 3회** 재시도된다. 초과하면 전송 실패.
- 데이터 연결이 끊기면 범위는 자동 반환되고, 송신측 워커는 최대 3회 재접속한다(300 ms × 시도).

## 8. 수신 계획 규칙

`Plan`을 만들기 전에 수신측이 적용하는 규칙(프로토콜 관점의 결과만 `Plan`/`Done`에 반영된다).

- **경로 안전성**: `..`, 절대 경로, 예약 이름, 심볼릭 링크 상위 경로 차단. 위반 시 전송 거부.
- **중복/대소문자 충돌**: 같은 루트 안에서 소문자 기준 중복 경로는 뒤 항목을 skip.
- **충돌 정책**: 이름 바꿔 저장(기본)/덮어쓰기/건너뛰기.
- **동일 파일 건너뛰기**: 크기+수정 시간이 같으면 해당 엔트리를 `skip`에 넣는다.
- **스파스 파일**: NTFS 할당 범위만 요청하고, 수신 파일은 sparse로 생성.
- **임시 파일**: `*.rwtpart`에 쓰고 완료 후 최종 이름으로 rename. 실패 시 임시 파일 삭제.
- **메타데이터**: mtime/속성은 rename 이후 적용(읽기 전용 원본이 rename을 막지 않도록).
- **공간 확인**: 여유 공간이 `total_bytes`보다 작으면 계획 단계에서 거부.

## 9. 취소 / 오류 / 타임아웃

취소는 `Cancel{reason}`을 제어 연결로 보내고, 수신측은 세션을 중단하고 `.rwtpart`를 지운다.
데이터 연결은 다음 `Grant`/프레임에서 자연히 종료된다.

| 지점 | 타임아웃 | 비고 |
|---|---|---|
| TCP 연결 | 3 s (전송) / 4 s (벤치) / 6 s (데이터·probe) | 주소별 순차 시도 |
| `HelloAck` | 20 s | |
| PIN/`PairResult` | 30 s (송신) / 180 s 대기 (수신) | |
| `Plan` | 180 s | 매니페스트 스캔/계획 포함 |
| 매니페스트 프레임 | 300 s | |
| 데이터 프레임 | 300 s | 초과 시 범위 재시도 |
| 제어 수신 | 30 s | 진행 메시지 없으면 실패 |
| 진행 정지 | 120 s | 송신측 판정 |
| 연결 확인 `Pong` | 10 s | |

동시에 하나의 전송만 허용한다(`transfer_lock`). 벤치마크도 같은 잠금을 공유한다.

## 10. 버전과 호환성

- `PROTO_VERSION`은 `Hello`/`HelloAck`와 UDP `v`에서 비교한다. 다르면 연결/발견을 거부한다.
- 제어 메시지는 `bincode` enum이므로 **끝에 variant를 추가**하는 변경만 하위 호환이 가능하다.
  필드 추가/의미 변경은 버전을 올린다. (v4 → v5: 연결마다 PIN 인증)
- 저장된 페어링(공개키)은 버전과 무관하게 유지된다.

## 11. 상수와 한계

| 상수 | 값 |
|---|---|
| `PROTO_VERSION` | 5 |
| 기본 TCP 포트 | 45899 |
| UDP 발견 포트 | 45898 |
| `MAX_NOISE_MSG` / `MAX_PLAINTEXT` | 65535 / 65519 |
| `MAX_CONTROL_MSG` | 60 KiB |
| `DATA_CHUNK` | 60 KiB |
| 기본/최대 범위 | 8 MiB / 64 MiB |
| 연결당 미완료 Grant | 최대 4 (`GRANT_WINDOW`) |
| 수신 쓰기 집계 | 1 MiB |
| 동시 연결 | 기본 8, 최대 32 |
| 한 번에 루트 | 128개 |
| 매니페스트 엔트리 | 2,000,000 |
| 파일당 작업 범위 | 2,000,000 |
| `Grant.len` | ≤ 256 MiB |
| 벤치마크 크기 | 1 MiB ~ 8 GiB |
| 데이터 토큰 | 16바이트 난수 |

## 12. 보안 고려

- 기밀성/무결성: Noise XX (X25519 + ChaCha20-Poly1305 + BLAKE2s), 순방향 비밀성.
- 기기 신뢰: 최초 PIN 인증 후 공개키 고정(TOFU). 키가 바뀌면 거부.
- PIN은 30초 회전하며, proof는 핸드셰이크 해시에 묶여 재전송/중계 공격을 막는다.
- 검증 실패는 공개키당 5회/전체 30회/10분으로 제한.
- **평문 모드**(`allow_plaintext`)는 인증 후 데이터 프레임만 암호화하지 않는다.
  기본값은 꺼짐이며, 신뢰된 사설 LAN에서만 사용한다.
- 수신 경로는 받기 폴더 밖으로 나갈 수 없다(경로 탈출/심볼릭 링크 우회 차단).

## 13. 알려진 제한 / 향후

- 전송 재개(resume) 없음: 실패 시 임시 파일을 지우고 처음부터 다시 보낸다.
- 압축 없음: 이미 압축된 파일/대용량 미디어에 최적화되어 있다.
- 동시 전송 1개(대기열은 앱에서 순차 처리).
- QUIC/WebSocket/FTP는 아직 프로토콜에 포함되지 않는다. 비교 기준과 단계별 계획은
  [TRANSPORT_LAB.md](TRANSPORT_LAB.md) 참고.
