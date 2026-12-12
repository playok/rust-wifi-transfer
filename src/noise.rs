//! Noise XX encrypted transport over TCP.
//!
//! Wire format after the handshake:
//! ```text
//! [u16 be ciphertext length][ciphertext]
//! ciphertext = Noise transport message (plaintext + 16 byte tag)
//! ```
//! Plaintext messages are length-limited to 60 KiB by the upper layer.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use snow::{params::NoiseParams, Builder, HandshakeState, StatelessTransportState};
use tokio::io::{AsyncReadExt, AsyncWriteExt, ReadHalf, WriteHalf};
use tokio::net::TcpStream;
use tokio::sync::Mutex;

use crate::identity::Identity;
use crate::proto::{ControlMsg, Frame, MAX_CONTROL_MSG};

pub const NOISE_PARAMS: &str = "Noise_XX_25519_ChaChaPoly_BLAKE2s";
pub const TAG_LEN: usize = 16;
pub const MAX_NOISE_MSG: usize = 65535;
pub const MAX_PLAINTEXT: usize = MAX_NOISE_MSG - TAG_LEN;

const KIND_MSG: u8 = 1;
const KIND_DATA: u8 = 2;

pub struct Conn {
    pub remote_static: [u8; 32],
    pub handshake_hash: [u8; 32],
    tx: Arc<StatelessTransportState>,
    write: Mutex<WriteHalf<TcpStream>>,
    read: Mutex<ReadHalf<TcpStream>>,
    send_nonce: AtomicU64,
    recv_nonce: AtomicU64,
    plain: AtomicBool,
}

impl Conn {
    pub fn is_initiator(&self) -> bool {
        self.tx.is_initiator()
    }

    /// Switch the data phase to plaintext. Both peers must call this at the
    /// same protocol boundary (after authentication).
    pub fn set_plain(&self, plain: bool) {
        self.plain.store(plain, Ordering::SeqCst);
    }

    pub fn is_plain(&self) -> bool {
        self.plain.load(Ordering::SeqCst)
    }

    pub async fn send(&self, payload: &[u8]) -> Result<()> {
        if payload.len() > MAX_PLAINTEXT - 8 {
            bail!("메시지가 너무 큽니다: {}", payload.len());
        }
        if self.plain.load(Ordering::SeqCst) {
            let mut frame = vec![0u8; payload.len() + 2];
            frame[..2].copy_from_slice(&(payload.len() as u16).to_be_bytes());
            frame[2..].copy_from_slice(payload);
            let mut guard = self.write.lock().await;
            guard.write_all(&frame).await.context("소켓 쓰기 실패")?;
            return Ok(());
        }
        let mut frame = vec![0u8; payload.len() + TAG_LEN + 2];
        let n = payload.len() + TAG_LEN;
        frame[..2].copy_from_slice(&(n as u16).to_be_bytes());

        // Hold the write lock while allocating the nonce: Noise requires that
        // ciphertext leaves the socket in nonce order.
        let mut guard = self.write.lock().await;
        let nonce = self.send_nonce.fetch_add(1, Ordering::Relaxed);
        self.tx
            .write_message(nonce, payload, &mut frame[2..])
            .map_err(|e| anyhow!("Noise 암호화 실패: {e}"))?;
        guard.write_all(&frame).await.context("소켓 쓰기 실패")?;
        Ok(())
    }

    pub async fn recv(&self) -> Result<Vec<u8>> {
        let mut guard = self.read.lock().await;
        let mut hdr = [0u8; 2];
        guard
            .read_exact(&mut hdr)
            .await
            .context("소켓 읽기 실패(헤더)")?;
        let n = u16::from_be_bytes(hdr) as usize;
        if self.plain.load(Ordering::SeqCst) {
            if n == 0 || n > MAX_PLAINTEXT {
                bail!("잘못된 평문 프레임 길이: {n}");
            }
            let mut payload = vec![0u8; n];
            guard
                .read_exact(&mut payload)
                .await
                .context("소켓 읽기 실패")?;
            return Ok(payload);
        }
        if !(TAG_LEN..=MAX_NOISE_MSG).contains(&n) {
            bail!("잘못된 프레임 길이: {n}");
        }
        let mut msg = vec![0u8; n];
        guard.read_exact(&mut msg).await.context("소켓 읽기 실패")?;
        drop(guard);

        let mut out = vec![0u8; n - TAG_LEN];
        let nonce = self.recv_nonce.fetch_add(1, Ordering::Relaxed);
        let len = self
            .tx
            .read_message(nonce, &msg, &mut out)
            .map_err(|e| anyhow!("Noise 복호화 실패: {e}"))?;
        out.truncate(len);
        Ok(out)
    }

    pub async fn send_msg(&self, msg: &ControlMsg) -> Result<()> {
        let body = bincode::serialize(msg).context("메시지 직렬화 실패")?;
        let mut buf = Vec::with_capacity(body.len() + 1);
        buf.push(KIND_MSG);
        buf.extend_from_slice(&body);
        if buf.len() > MAX_CONTROL_MSG {
            bail!("제어 메시지가 너무 큽니다: {} bytes", buf.len());
        }
        self.send(&buf).await
    }

    pub async fn send_data(&self, seq: u32, data: &[u8]) -> Result<()> {
        let mut buf = Vec::with_capacity(data.len() + 5);
        buf.push(KIND_DATA);
        buf.extend_from_slice(&seq.to_le_bytes());
        buf.extend_from_slice(data);
        self.send(&buf).await
    }

    pub async fn recv_frame(&self) -> Result<Frame> {
        let buf = self.recv().await?;
        let (kind, rest) = buf.split_first().ok_or_else(|| anyhow!("빈 프레임"))?;
        match *kind {
            KIND_MSG => {
                let msg: ControlMsg = bincode::deserialize(rest).context("메시지 역직렬화 실패")?;
                Ok(Frame::Msg(msg))
            }
            KIND_DATA => {
                if rest.len() < 4 {
                    bail!("데이터 프레임이 너무 짧습니다");
                }
                let seq = u32::from_le_bytes([rest[0], rest[1], rest[2], rest[3]]);
                Ok(Frame::Data {
                    seq,
                    data: rest[4..].to_vec(),
                })
            }
            other => bail!("알 수 없는 프레임 종류: {other}"),
        }
    }

    pub async fn recv_msg(&self) -> Result<ControlMsg> {
        match self.recv_frame().await? {
            Frame::Msg(m) => Ok(m),
            Frame::Data { .. } => bail!("예상치 못한 데이터 프레임"),
        }
    }
}

pub async fn connect(addr: SocketAddr, identity: &Identity, timeout: Duration) -> Result<Conn> {
    let stream = tokio::time::timeout(timeout, TcpStream::connect(addr))
        .await
        .with_context(|| format!("연결 시간 초과: {addr}"))?
        .with_context(|| format!("연결 실패: {addr}"))?;
    stream.set_nodelay(true).ok();
    handshake(stream, identity, true).await
}

pub async fn accept(stream: TcpStream, identity: &Identity, timeout: Duration) -> Result<Conn> {
    stream.set_nodelay(true).ok();
    tokio::time::timeout(timeout, handshake(stream, identity, false))
        .await
        .context("핸드셰이크 시간 초과")?
}

async fn handshake(mut stream: TcpStream, identity: &Identity, initiator: bool) -> Result<Conn> {
    let params: NoiseParams = NOISE_PARAMS.parse().expect("valid noise params");
    let builder = Builder::new(params)
        .local_private_key(&identity.secret)
        .context("Noise 로컬 키 오류")?;
    let mut hs: HandshakeState = if initiator {
        builder.build_initiator().context("Noise 초기화 실패")?
    } else {
        builder.build_responder().context("Noise 초기화 실패")?
    };

    let mut out = vec![0u8; MAX_NOISE_MSG];
    let mut payload = [0u8; 64];

    while !hs.is_handshake_finished() {
        if hs.is_my_turn() {
            let n = hs
                .write_message(&[], &mut out)
                .context("Noise 핸드셰이크 쓰기 실패")?;
            write_frame(&mut stream, &out[..n]).await?;
        } else {
            let msg = read_frame(&mut stream).await?;
            let n = hs
                .read_message(&msg, &mut payload)
                .context("Noise 핸드셰이크 읽기 실패")?;
            if n != 0 {
                bail!("핸드셰이크에 예상치 못한 페이로드가 있습니다");
            }
        }
    }

    let handshake_hash: [u8; 32] = hs
        .get_handshake_hash()
        .try_into()
        .map_err(|_| anyhow!("핸드셰이크 해시 길이 오류"))?;
    let remote = hs
        .get_remote_static()
        .ok_or_else(|| anyhow!("상대 공개키를 얻지 못했습니다"))?;
    let remote_static: [u8; 32] = remote
        .try_into()
        .map_err(|_| anyhow!("상대 공개키 길이 오류"))?;
    let transport = hs
        .into_stateless_transport_mode()
        .map_err(|e| anyhow!("Noise 전송 모드 전환 실패: {e}"))?;

    let (read, write) = tokio::io::split(stream);
    Ok(Conn {
        remote_static,
        handshake_hash,
        tx: Arc::new(transport),
        write: Mutex::new(write),
        read: Mutex::new(read),
        send_nonce: AtomicU64::new(0),
        recv_nonce: AtomicU64::new(0),
        plain: AtomicBool::new(false),
    })
}

async fn write_frame(stream: &mut TcpStream, msg: &[u8]) -> Result<()> {
    if msg.len() > MAX_NOISE_MSG {
        bail!("핸드셰이크 메시지가 너무 큽니다");
    }
    let mut out = Vec::with_capacity(msg.len() + 2);
    out.extend_from_slice(&(msg.len() as u16).to_be_bytes());
    out.extend_from_slice(msg);
    stream.write_all(&out).await?;
    Ok(())
}

async fn read_frame(stream: &mut TcpStream) -> Result<Vec<u8>> {
    let mut hdr = [0u8; 2];
    stream.read_exact(&mut hdr).await?;
    let n = u16::from_be_bytes(hdr) as usize;
    if n == 0 || n > MAX_NOISE_MSG {
        bail!("잘못된 핸드셰이크 프레임 길이: {n}");
    }
    let mut msg = vec![0u8; n];
    stream.read_exact(&mut msg).await?;
    Ok(msg)
}
