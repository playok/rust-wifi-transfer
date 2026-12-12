# 전송 랩(Transport Lab) 설계

> 상태: **1단계 구현 완료** (TCP + Noise / TCP plain 실측, 결과 적용)  
> 대상 버전: Rust WiFi Transfer 0.1.x  
> 관련 코드: `src/noise.rs`, `src/client.rs`, `src/server.rs`, `src/runtime.rs`, `src/config.rs`, `src/ui.rs`, `src/proto.rs`, `tests/benchmark.rs`

## 1. 목적

같은 두 PC 사이에서 **여러 전송 방식과 튜닝 파라미터를 실제로 측정**하고,
결과를 바탕으로 현재 전송에 사용할 방식을 **직접 선택하거나 자동 선택**할 수 있게 한다.

핵심 원칙:

1. **실제 상대 PC와 측정**한다. 루프백 측정은 보조 수단으로만 사용한다.
2. 벤치마크 데이터는 **디스크에 쓰지 않고 메모리에서 버린다**. 전송 계층 자체를 측정한다.
3. 비교는 **같은 바이트 수, 같은 시간 조건, 같은 상대**에서 수행한다.
4. 암호화/평문, TCP/UDP, 애플리케이션 프로토콜을 **구분해서** 표시한다.
5. 자동 선택은 **안전한 방식만** 후보로 삼고, 평문은 명시적 동의 없이는 선택하지 않는다.

## 2. 용어와 공정성

| 구분 | 예 | 설명 |
|---|---|---|
| 전송 계층 | TCP, UDP, QUIC | 바이트/패킷을 실제로 나르는 계층 |
| 신뢰성 계층 | TCP, QUIC | 손실·순서·혼잡 제어 제공 |
| 애플리케이션 프로토콜 | FTP, WebSocket, HTTP | 전송 계층 위에서 제어/프레이밍을 추가 |
| 보안 계층 | Noise, TLS | 인증·암호화 |

따라서 **TCP vs UDP vs FTP vs WebSocket**을 한 줄에 놓고 "더 빠르다"고 말하면 공정하지 않다.

- **UDP raw**: 파일 전송에 그대로 쓸 수 없다. 손실/중복/순서 역전을 애플리케이션이 해결해야 한다.
  공정한 UDP 비교 대상은 **QUIC**이다.
- **WebSocket**: TCP 위에 HTTP 업그레이드와 프레임 헤더를 얹는다. 네이티브 앱 간 대용량 전송에서는
  TCP보다 느릴 가능성이 높다. 브라우저 클라이언트 지원이 필요할 때 가치가 있다.
- **FTP**: 제어 채널 + 데이터 채널, 서버 프로세스, 계정/패시브 포트 설정이 필요하다.
  P2P 드래그 앤 드롭 앱에 내장하기에는 부적합하고, 속도 우위도 없다.
- **TCP plain**: 인증은 유지하되 데이터 암호화만 끄는 실험 모드. 신뢰된 LAN 전용.

### 비교 매트릭스

| 방식 | 신뢰성 | 암호화 | 내장 난이도 | 실제 전송 지원 | 비고 |
|---|---|---|---|---|---|
| TCP + Noise | O | O | 이미 구현 | O | 기본값, 권장 |
| TCP plain | O | X | 낮음 | O (실험) | 인증 후 데이터만 평문 |
| QUIC (UDP) | O | O | 높음 | 2단계 | 신뢰성 있는 UDP |
| WebSocket | O | O (Noise/WSS) | 중간 | 3단계 | 브라우저 브리지 |
| UDP raw | X | X | 낮음 | X | 손실/지터 진단 전용 |
| FTP | O | FTPS 선택 | 매우 높음 | X | 외부 서버 어댑터만 검토 |

## 3. 사용자 경험

### 3.1 진입점

- 메인 헤더의 `전송 랩` 버튼
- `설정 → 전송 방식 / 전송 랩`
- 메인 화면의 현재 전송 방식 칩 클릭

### 3.2 전송 랩 화면

전송 랩은 **별도 창이 아니라 중앙 화면 모드**로 전환한다. 결과가 길어져도 메인 화면을 덮지 않는다.

```
┌──────────────────────────────────────────────────────────────┐
│ ← 전송으로   전송 랩   상대 PC와 실제 전송 경로를 측정합니다   │
├──────────────────────────────────────────────────────────────┤
│ 대상 PC    SECOND-PC (ARM64)                              ▾  │
│ 테스트 크기 128 MB                                        ▾  │
│ 방식       [x] TCP + Noise   [ ] TCP plain (실험)            │
│ 연결 수    [ ]1  [ ]2  [x]4  [x]8  [ ]16                     │
│ 범위       [ ]1 MiB [ ]4 MiB [x]8 MiB [ ]16 MiB              │
│ [측정 시작]  [취소]                                          │
│                                                              │
│ 결과  2개 · 상위 6개                          [전체 보기]     │
│ ┌─────────────┬──────┬───────┬──────────┬────────┬───────┐   │
│ │ 방식        │ 연결 │ 범위  │ 처리량   │ 시간   │       │   │
│ │ TCP+Noise   │ 8    │ 8 MiB │ 635 MB/s │ 201 ms │ 적용  │   │
│ │ TCP+Noise   │ 4    │ 8 MiB │ 633 MB/s │ 202 ms │ 적용  │   │
│ └─────────────┴──────┴───────┴──────────┴────────┴───────┘   │
│ [가장 빠른 안전 설정 적용]                                    │
└──────────────────────────────────────────────────────────────┘
```

- 결과는 **처리량 내림차순 상위 6개**만 기본 표시하고, 필요하면 `전체 보기`로 펼친다(내부 스크롤).
- 진행 중에는 현재 방식·연결 수·범위와 처리량, 전송량을 한 줄로 표시한다.

### 3.3 상태

- 상대 PC가 없거나 오프라인 → 측정 불가 안내 + `IP로 연결`
- 전송/대기열 진행 중 → 측정 시작 비활성화 + "전송/대기열 완료 후 측정 가능"
- 페어링 안 된 PC → "PIN 페어링 필요" 표시, 시작 거부
- 측정 중 → 진행률, 현재 방식·연결 수·범위, 처리량, 취소
- 결과 없음 → 안내 문구만 표시
- 평문 선택 시 → "상대 PC 설정의 '평문 데이터 허용'이 켜져 있어야 합니다" 경고

### 3.4 결과 적용

- 행 선택 → `현재 전송 설정에 적용`
  - `transport`, `parallel_conns`, `range_mb` 저장
- `Auto` 선택 시
  - 안전 후보(기본: TCP+Noise, QUIC, WebSocket) 중 최고 처리량
  - `TCP plain`은 사용자가 "평문 허용"을 켠 경우에만 후보
  - 네트워크 프로필이 `Public`이면 평문 제외
  - 히스테리시스: 기존 방식 대비 10% 이상 빨라야 교체, 3회 이상 표본
- 현재 전송 방식은 메인 화면 상단에 칩으로 표시

## 4. 아키텍처

### 4.1 현재 구조의 한계

현재 `noise::Conn`은 다음이 하나로 결합되어 있다.

- TCP 연결
- Noise XX 핸드셰이크
- 길이 프리픽스 프레이밍
- 암호화/복호화

다른 전송을 추가하려면 **바이트 스트림 / 메시지 전송 / 인증**을 분리해야 한다.

### 4.2 제안 계층

```
┌─────────────────────────────────────────────┐
│ file engine (manifest, ranges, progress)    │
├─────────────────────────────────────────────┤
│ MsgTransport (send_msg / recv_frame / data) │
├─────────────────────────────────────────────┤
│ SecureChannel (Noise or plain or TLS pin)   │
├─────────────────────────────────────────────┤
│ ByteStream (TCP / QUIC stream / WebSocket)  │
└─────────────────────────────────────────────┘
```

#### 핵심 트레이트

```rust
pub trait ByteStream: Send + Sync {
    async fn read_exact(&self, buf: &mut [u8]) -> Result<()>;
    async fn write_all(&self, buf: &[u8]) -> Result<()>;
    async fn close(&self) -> Result<()>;
}

pub trait MsgTransport: Send + Sync {
    async fn send_msg(&self, msg: &ControlMsg) -> Result<()>;
    async fn send_data(&self, seq: u32, data: &[u8]) -> Result<()>;
    async fn recv_frame(&self) -> Result<Frame>;
    fn kind(&self) -> TransportKind;
    fn peer_static(&self) -> Option<[u8; 32]>;
}

pub enum TransportKind {
    TcpNoise,
    TcpPlain,
    Quic,
    WebSocket,
    UdpDiagnostic,
}
```

- **ByteStream** 구현
  - `TcpStream` (tokio)
  - `quinn::{SendStream, RecvStream}`를 감싼 어댑터
  - `WebSocketStream` + 내부 수신 버퍼 어댑터
- **SecureChannel**
  - `NoiseChannel`: 현재 Noise XX/전송 모드 로직 이동
  - `PlainChannel`: 핸드셰이크 후 데이터만 평문 (인증은 Noise로 유지)
  - `TlsPinnedChannel`: QUIC/WebSocket에서 TLS를 쓰는 경우 (2차 최적화)
- 파일 엔진은 `Arc<dyn MsgTransport>`만 알면 된다.

### 4.3 전송 모드 협상

현재 `Hello`/`DataHello`에 모드를 추가한다.

```rust
pub enum TransportMode {
    TcpNoise,
    TcpPlain,
}
```

- TCP: Noise XX 핸드셰이크로 상호 인증·페어링을 먼저 수행
- `TcpPlain`: Hello/HelloAck까지는 암호화하고, **그 이후 데이터 프레임만 평문**
  - 핸드셰이크 해시는 페어링 증명에 그대로 사용
  - 양쪽이 같은 지점에서 모드를 전환
  - 데이터 연결도 `DataHello` 이후 전환
- QUIC/WS: 1차 구현에서는 **Noise를 스트림 위에 그대로** 올린다.
  - 인증 모델을 재사용할 수 있어 안전
  - TLS+Noise 이중 암호화 비용은 벤치마크로 확인
  - 2차에서 QUIC 인증서 지문 고정 + Noise 제거 최적화 검토

### 4.4 서버 엔드포인트

| 방식 | 포트 | 비고 |
|---|---|---|
| TCP+Noise / TCP plain | TCP 45899 (기본) | 기존 |
| QUIC | UDP 45899 | TCP와 번호 공유 가능 |
| WebSocket | TCP 45899 + HTTP Upgrade 또는 TCP 45900 | 구현 방식 결정 필요 |
| 벤치마크 | 임시 포트 (ephemeral) | 측정 후 즉시 닫음 |

- 일반 전송은 고정 포트 + 방화벽 프로그램 규칙으로 동작
- 벤치마크는 **제어 연결로 임시 엔드포인트를 요청**해 열고, 측정 후 닫는다.
  - 불필요한 상시 UDP/WS 포트 노출을 피함
  - 방화벽 규칙은 프로그램 단위라 임시 포트도 허용됨 (정책에 따라 확인 필요)

## 5. 벤치마크 프로토콜

### 5.1 원칙

- 기존 제어 연결(TCP+Noise, 페어링 완료)로 벤치마크를 오케스트레이션
- 측정 데이터는 **메모리 sink**로만 전송, 파일/디스크 없음
- 전송 데이터는 **비압축 난수** (0으로 채우면 압축/캐시 효과)
- 워밍업 1회 + 측정 3회, 중앙값/최고값/편차 기록
- 연결 수/범위 매트릭스는 동일 총 바이트로 정규화

### 5.2 메시지 (1단계 구현)

1단계는 **별도 엔드포인트/포트를 열지 않고 기존 제어 연결 위에서 오케스트레이션**한다.
연결 수는 수신측이 여는 데이터 연결(기존 `DataHello` 경로)로 만들고, 각 연결은 메모리 sink로 바이트를 버린다.

```rust
enum ControlMsg {
    // 기존 ...
    BenchRequest {
        bench_id: u64,
        bytes: u64,
        parallel: u16,
        range_mb: u32,
        plain: bool,
    },
    BenchPlan {
        accepted: bool,
        error: Option<String>,
        plain: bool,      // 수신측 정책 반영 후 실제 모드
        parallel: u16,    // clamp(1, 32)
        total_bytes: u64,
        ranges: u32,      // 수신측이 계산한 작업 범위 수
        token: [u8; 16],
    },
}
```

- `BenchRequest` → `BenchPlan(accepted=false, error)`로 거부 가능:
  평문 미허용, 크기 범위(1 MiB~8 GiB) 밖, 범위 수 과다, 다른 전송/벤치마크 진행 중(`transfer_lock`)
- 수락 시 수신측은 기존 `Session`(가상 파일 `__benchmark__`, `benchmark=true`)을 만들어
  데이터 연결을 받고, 디스크 대신 메모리로 읽어 버린다.
- 송신측은 `parallel` 개 워커로 `bytes`를 `range_mb` 단위로 나눠 전송하고 진행률을 집계한다.
- 완료/실패는 기존 `Done`/`Cancel` 흐름을 재사용한다.

### 5.2.1 2단계 이후 메시지 (설계 초안)

```rust
enum ControlMsg {
    // 기존 ...
    BenchRequest {
        bench_id: u64,
        bytes: u64,
        streams: u16,
        methods: Vec<TransportKind>,
        warmup: bool,
    },
    BenchPlan {
        bench_id: u64,
        endpoints: Vec<BenchEndpoint>,
    },
    BenchHello {
        bench_id: u64,
        token: [u8; 16],
        method: TransportKind,
        stream_index: u16,
    },
    BenchStart {
        bench_id: u64,
        stream_index: u16,
        bytes: u64,
    },
    BenchResult {
        bench_id: u64,
        method: TransportKind,
        stream_index: u16,
        bytes: u64,
        elapsed_ms: u64,
        cpu_ms: u32,
    },
    BenchDone {
        bench_id: u64,
        ok: bool,
        error: Option<String>,
    },
}

struct BenchEndpoint {
    method: TransportKind,
    port: u16,
    token: [u8; 16],
}
```

### 5.3 흐름

```
Sender                                  Receiver
  │── BenchRequest ───────────────────────▶│
  │◀───────────── BenchPlan(port, token) ──│
  │                                        │  임시 엔드포인트 open
  │── 방식별 연결 + BenchHello(token) ────▶│
  │── BenchStart ─────────────────────────▶│
  │── 난수 데이터 (bytes) ────────────────▶│  read & discard
  │◀───────────── BenchResult(ack) ────────│
  │── BenchDone ──────────────────────────▶│  엔드포인트 close
  │                                        │
  │ 결과 집계 → UI 표시                     │
```

- 제어 연결은 측정 대상이 아니므로 고정
- 각 방식의 데이터 경로만 측정
- `streams > 1`이면 연결/스트림을 N개 열고 동시에 전송
- 수신측은 `bytes`만 읽고 버린 뒤 ack
- 타임아웃(예: 30초)과 취소 토큰

### 5.4 측정 지표

| 지표 | 정의 |
|---|---|
| 처리량 | `bytes / (마지막 바이트 수신 - 첫 바이트 송신)` |
| 연결 시간 | transport connect + handshake 완료까지 |
| p95 지연 | 1 MiB 단위 ack RTT의 p95 (선택) |
| CPU | 프로세스 CPU 시간 / 경과 시간 (Windows `GetProcessTimes`) |
| 손실/지터 | UDP 진단 모드에서 seq 기반 손실률, 도착 간격 분산 |
| 안정성 | 3회 측정의 표준편차 / 중앙값 |

### 5.5 공정성 규칙

- 동일 PC, 동일 네트워크, 동일 시간대
- 워밍업 후 측정
- 백그라운드 전송/대기열이 없을 때
- Windows Defender/인덱서 영향 고려: 받기 폴더가 아닌 메모리 sink
- Wi-Fi 전원 절전, VPN, AP 격리 상태 기록
- 결과에 `bytes`, `streams`, `range`, `CPU`, `network` 메타데이터 저장

## 6. Auto 선택 정책

```text
candidates = [
  TcpNoise,
  Quic,        // 구현 후
  WebSocket,   // 구현 후
]
if user_allows_plain && network_profile == Private:
    candidates += TcpPlain

for candidate:
    samples >= 3
    median throughput
    error rate == 0
    connect_ms <= threshold

pick max(throughput)
if current exists and best < current * 1.10:
    keep current
```

- 네트워크 프로필이 `Public`이면 평문 제외
- QUIC/WS가 TCP+Noise보다 10% 이상 빠르지 않으면 기본 유지
- 측정 실패/표본 부족 시 **TCP+Noise로 폴백**
- Auto 변경은 다음 전송부터 적용 (진행 중 전송은 유지)
- 사용자 수동 선택은 Auto보다 우선

## 7. 설정 스키마

### 7.1 1단계 (구현됨)

기존 `Config`(JSON)에 필드를 그대로 추가했다. 모두 `#[serde(default)]` 성격이라 구버전 설정과 호환된다.

```json
{
  "transport_plain": false,
  "allow_plaintext": false,
  "parallel_conns": 8,
  "range_mb": 8
}
```

| 필드 | 의미 | 기본 |
|---|---|---|
| `transport_plain` | 발신 파일 데이터를 평문으로 전송 | `false` |
| `allow_plaintext` | 다른 PC의 평문 데이터 요청 허용 (수신) | `false` |
| `parallel_conns` | 동시 연결 수 (1~32) | `8` |
| `range_mb` | 작업 범위 크기 MiB (1~64) | `8` |

- `transport_plain`은 상대가 허용하지 않으면 자동으로 암호화 전송으로 폴백한다.
- 벤치마크 결과 적용 시 `transport_plain`, `parallel_conns`, `range_mb`를 저장한다.

### 7.2 2단계 이후 (설계 초안)

```json
{
  "transport": {
    "mode": "auto",
    "allow_plaintext": false,
    "parallel_conns": 8,
    "range_mb": 8,
    "auto_min_samples": 3,
    "auto_hysteresis": 0.10
  },
  "benchmark_history": [
    {
      "at_ms": 1760000000000,
      "peer_id": "1f50834ea1f5c7de",
      "method": "tcp-noise",
      "bytes": 536870912,
      "streams": 8,
      "range_mb": 8,
      "throughput_bps": 117000000,
      "connect_ms": 8,
      "cpu_pct": 18.0,
      "network": "private"
    }
  ]
}
```

- 벤치마크 이력은 최근 50개로 제한 (현재는 세션 메모리에만 유지)
- 이력은 로컬에만 저장 (피어 이름/IP 저장 최소화)

## 8. UI/UX 상세

### 8.1 메인 화면

- 헤더에 현재 방식 칩: `암호화 P2P`(기본) / `평문 실험`
- 왼쪽 사이드바에 `전송 랩 · 방식 벤치마크` 버튼
- 대기열/전송 중에는 벤치마크 시작 비활성화

### 8.2 전송 랩 화면 (중앙 모드)

- 대상 PC: 온라인·페어링된 피어만 콤보박스에 표시
- 방식 체크박스: `TCP + Noise`, `TCP plain (실험)`
- 테스트 크기: 64 / 128 / 256 / 512 MB
- 매트릭스: 연결 수 1/2/4/8/16, 범위 1/4/8/16 MiB (최대 40 조합)
- 결과 테이블: 처리량 내림차순 정렬, 상위 6개 + 전체 보기, 행별 `적용`
- `가장 빠른 안전 설정 적용`: 암호화(Noise) 결과 중 최고 처리량
- 경고: 평문은 상대 PC의 `평문 데이터 허용`이 필요
- 진행: 현재 방식·연결 수·범위, 처리량, 전송량, 취소
- `← 전송으로`로 메인 화면 복귀 (측정 중이면 취소)

### 8.3 결과 표기 예

```
TCP + Noise   8 streams   8 MiB   112.4 MB/s   ±2.1%   CPU 18%
TCP plain     8 streams   8 MiB   118.0 MB/s   ±1.7%   CPU 11%
QUIC          4 streams   -        96.2 MB/s   ±4.5%   CPU 22%
WebSocket     4 streams   -        70.8 MB/s   ±3.0%   CPU 25%
UDP 진단      -           -        손실 0.2% / 지터 1.8 ms
```

## 9. 구현 단계

### 1단계 — TCP 튜닝 랩 (완료)

- [x] `TcpNoise` / `TcpPlain` 구현 및 모드 협상 (`Hello.plain`, `HelloAck.plain`, `DataHello.plain`)
- [x] `BenchRequest`/`BenchPlan` 프로토콜과 수신측 정책 검증
- [x] 메모리 sink 벤치마크 (제어 연결 오케스트레이션, 디스크 쓰기 없음)
- [x] 연결 수·범위 매트릭스 (1/2/4/8/16 × 1/4/8/16 MiB)
- [x] 전송 랩 UI(중앙 화면), 진행 표시, 결과 상위 6개 + 전체 보기, 행별 적용 / 가장 빠른 안전 설정 적용
- [x] 평문 경고/확인 (`allow_plaintext` 수신측 동의 필요, 미허용 시 암호화 폴백)
- [x] 전송/대기열 중 측정 차단, 페어링된 피어만 측정
- [x] 테스트: 루프백 2 인스턴스에서 TCP+Noise / TCP plain 벤치마크 + 평문 파일 전송 (`tests/benchmark.rs`)
- [ ] `ByteStream` / `MsgTransport` 추상화 (2단계 QUIC/WebSocket 도입 시)
- [ ] Public 네트워크 프로필 차단 (프로필 판별은 2단계에서)
- [ ] Auto 모드(자동 선택·히스테리시스) — 현재는 수동 적용만

**완료 기준**: 두 PC에서 TCP+Noise vs TCP plain 및 파라미터 매트릭스를 측정하고,
결과 행을 실제 전송 설정에 적용할 수 있다. 기존 전송/큐/페어링 회귀 없음. ✅

**1단계 구현 메모**

- 벤치마크는 기존 제어 연결에서 시작하고, 수신측이 기존 데이터 연결 경로로 병렬 수신한다.
- 전송 설정(`transport_plain`, `parallel_conns`, `range_mb`)은 결과 적용 시 즉시 저장되며 다음 전송부터 사용된다.
- 실제 파일 전송도 `ManifestStart.parallel`/`range_mb`로 송신측 값을 전달하고 수신측이 clamp 한다(1~32, 1~64).

### 2단계 — QUIC (UDP)

- [ ] quinn 엔드포인트, 인증서/Noise-over-stream
- [ ] UDP 45899 방화벽/광고
- [ ] QUIC 벤치마크/선택
- [ ] 손실 Wi-Fi에서 TCP와 비교
- [ ] Auto 후보에 QUIC 추가 (10% 우위 시)

**완료 기준**: QUIC으로 실제 파일 전송과 벤치마크가 가능하고,
TCP+Noise 대비 손실 환경에서 이점이 측정으로 확인된다.

### 3단계 — WebSocket

- [ ] WS 서버/클라이언트, Noise-over-WS
- [ ] 브라우저 클라이언트용 프로토콜 문서
- [ ] 벤치마크/선택
- [ ] Auto 후보에 추가 (속도 우위가 없으면 기본 제외)

**완료 기준**: 네이티브 간 전송은 가능하지만, 기본 선택은 TCP+Noise 유지.
브라우저 브리지가 필요한 경우에만 사용.

### 4단계 — FTP (선택)

- FTP는 내장하지 않는 것을 권장
- 필요 시 "외부 FTP 서버에 대한 업로드 벤치마크" 어댑터만 제공
  - host/port/user/pass, passive mode, FTPS
  - 측정 결과는 참고용, 실제 전송 모드로는 사용하지 않음
- 이유: 서버/계정/포트/보안 부담, P2P 앱 컨셉과 불일치, 속도 우위 없음

## 10. 실패·예외 처리

| 상황 | 동작 |
|---|---|
| 피어 오프라인 | 측정 시작 거부, IP 연결 안내 |
| 벤치마크 중 연결 끊김 | 해당 행 실패, 나머지 방식 계속 |
| 타임아웃 | 30초 후 중단, 부분 결과 표시 |
| 전송/대기열 진행 중 | 시작 불가 안내 또는 큐 뒤로 |
| 평문 + Public 네트워크 | 시작 거부, 경고 |
| 방화벽 차단 | 방식별 실패 표시 + 방화벽 도움말 |
| 결과 표본 부족 | Auto 제외, 수동 선택만 허용 |
| 앱 종료 | 측정 취소, 임시 포트 close |

## 11. 보안 모델

- 벤치마크 엔드포인트는 **페어링된 피어만** 사용 가능
- `BenchPlan`의 토큰 + 기존 정적키로 데이터 연결 인증
- 임시 포트는 측정 동안만 open, 종료 시 close
- 평문 모드
  - 데이터만 평문, 제어/인증은 암호화
  - UI에 명시적 경고, Public 네트워크에서 금지
  - Auto 후보에서 기본 제외
- Raw UDP 진단
  - 파일 데이터 아님, 난수/타임스탬프만
  - 페어링된 피어만, rate limit
- WebSocket/QUIC
  - 1차: Noise over stream (인증 재사용)
  - 2차: TLS 지문 고정 최적화 시 별도 위협 모델 검토
- 벤치마크 결과에 파일 내용/경로를 저장하지 않음

## 12. 테스트 계획

### 단위

- ByteStream read/write 경계, 부분 읽기
- Noise/Plain 모드 전환 지점
- BenchRequest/Plan/Result 직렬화
- 토큰 검증, 타임아웃, 취소
- Auto 선택 정책 (동률, 표본 부족, 평문 차단)

### 통합

- 두 인스턴스 루프백/실제 LAN
- 64/256/512 MB, streams 1/2/4/8/16, range 1/4/8/16 MiB
- 기존 전송/대기열/페어링 회귀
- 측정 중 취소, 피어 종료, 네트워크 단절
- 평문 선택 시 경고/확인
- Windows x64/ARM64, 방화벽, Defender

### 성능/재현성

- 동일 조건 3회 측정 편차 ±10% 이내
- 벤치마크 자체 오버헤드가 처리량의 5% 미만
- 디스크 쓰기 0 (메모리 sink)
- CPU 측정값이 유효

### 보안

- 미페어링 피어의 벤치마크 거부
- 토큰 재사용/재전송 거부
- 평문 모드가 Public 네트워크에서 차단
- Auto가 평문을 임의 선택하지 않음

## 13. 위험과 대응

| 위험 | 대응 |
|---|---|
| 벤치마크가 실제 파일 전송과 다름 | 메모리 sink + 실제 네트워크, 디스크 영향 별도 표기 |
| 루프백 결과를 네트워크 성능으로 오해 | UI에 "이 PC 내부 측정" 명시, 기본값은 상대 PC |
| QUIC TLS/인증 복잡성 | 1차 Noise-over-stream, 2차 지문 고정 최적화 |
| 이중 암호화 CPU | 벤치마크에서 CPU 표시, 2.5GbE 이상에서 최적화 검토 |
| WebSocket/FTP가 더 느림 | 결과로 증명, 기본 선택은 TCP+Noise 유지 |
| Auto 선택 플래핑 | 10% 히스테리시스, 최소 3회 표본 |
| 평문 데이터 노출 | 명시적 동의, Public 차단, Auto 제외 |
| 방화벽/UDP 차단 | 방식별 실패 표시, TCP 폴백 |
| 대기열과 충돌 | 벤치마크도 큐에 넣거나 전송 완료 후 시작 |

## 14. 결정 사항 / 열린 질문

### 결정

- 비교는 **상대 PC 실측**을 기본으로 한다.
- 파일 엔진은 `MsgTransport` 뒤에 숨기고, 전송 방식만 교체한다.
- FTP는 내장하지 않고, 필요 시 외부 서버 벤치마크 어댑터만 둔다.
- Raw UDP는 전송 모드가 아니라 **진단 모드**로만 둔다.
- 1차 구현은 TCP+Noise / TCP plain + 파라미터 매트릭스.

### 열린 질문

1. `TCP plain`을 제품에 노출할 것인가, 실험 플래그로 숨길 것인가?
2. Auto의 1순위 기준: 처리량 vs CPU vs 지연?
3. WebSocket이 필요한 실제 시나리오(브라우저 클라이언트)가 있는가?
4. FTP를 정말 벤치마크해야 하는가? 외부 서버 정보를 받을 것인가?
5. 벤치마크 결과를 피어와 공유/동기화할 것인가?
6. 대기열이 길 때 벤치마크를 큐 뒤에 넣을지, 별도 우선순위로 둘지?

## 15. 예상 파일 변경

| 파일 | 변경 |
|---|---|
| `src/noise.rs` | `ByteStream`/`NoiseChannel` 분리, Plain 모드 |
| `src/transport.rs` (신규) | `MsgTransport`, `TransportKind`, 팩토리 |
| `src/proto.rs` | `Bench*` 메시지, `TransportMode` |
| `src/server.rs` | 임시 벤치마크 엔드포인트, sink |
| `src/client.rs` | 벤치마크 클라이언트, 방식 선택 |
| `src/runtime.rs` | `Command::Benchmark`, 진행 이벤트 |
| `src/config.rs` | `transport` 설정, 이력 |
| `src/ui.rs` | 전송 랩 다이얼로그, 결과/적용 |
| `tests/transport.rs` (신규) | 모드/벤치마크 통합 테스트 |
| `docs/TRANSPORT_LAB.md` | 본 문서 |

## 16. 참고: 현재 구현과의 관계

- 현재 실제 전송은 **TCP + Noise XX + 다중 연결 + 수신측 범위 스케줄링**이다.
- 현재도 UI에서 연결 수/범위를 바꿀 수 있으므로, 1단계 벤치마크는
  기존 엔진을 거의 그대로 재사용하면서 **암호화 on/off**와 **파라미터 스윕**을 추가하는 수준이다.
- QUIC/WebSocket은 `MsgTransport` 추상화 이후에만 안전하게 추가할 수 있다.
- FTP는 별도 제품/서버 영역이므로 이 앱의 전송 엔진에 넣지 않는 것을 권장한다.
