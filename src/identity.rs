use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use subtle::ConstantTimeEq;
use x25519_dalek::{PublicKey, StaticSecret};

use crate::util;

type HmacSha256 = Hmac<Sha256>;

const PAIR_CONTEXT: &[u8] = b"rust-wifi-transfer-pair-v1";

#[derive(Clone)]
pub struct Identity {
    pub secret: [u8; 32],
    pub public: [u8; 32],
    pub id: String,
}

impl Identity {
    pub fn load_or_create(dir: &Path) -> Result<Self> {
        fs::create_dir_all(dir)
            .with_context(|| format!("설정 폴더 생성 실패: {}", dir.display()))?;
        let path = dir.join("identity.json");
        if path.exists() {
            let raw = fs::read_to_string(&path)
                .with_context(|| format!("신원 파일 읽기 실패: {}", path.display()))?;
            #[derive(serde::Deserialize)]
            struct Stored {
                secret: String,
                public: String,
            }
            let stored: Stored = serde_json::from_str(&raw).context("신원 파일 형식 오류")?;
            let secret = hex::decode(&stored.secret).context("신원 secret 형식 오류")?;
            let public = hex::decode(&stored.public).context("신원 public 형식 오류")?;
            if secret.len() != 32 || public.len() != 32 {
                anyhow::bail!("신원 키 길이가 올바르지 않습니다");
            }
            let mut s = [0u8; 32];
            s.copy_from_slice(&secret);
            let identity = Self::from_secret(s);
            if identity.public.as_slice() != public.as_slice() {
                // Stored public key does not match the secret; repair it.
                tracing::warn!("신원 공개키가 비밀키와 일치하지 않아 재계산했습니다");
                identity.save(dir)?;
            }
            Ok(identity)
        } else {
            let mut s = [0u8; 32];
            rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut s);
            let identity = Self::from_secret(s);
            identity.save(dir)?;
            Ok(identity)
        }
    }

    pub fn from_secret(secret: [u8; 32]) -> Self {
        let sk = StaticSecret::from(secret);
        let pk = PublicKey::from(&sk);
        let public = pk.to_bytes();
        let id = util::short_id(&public);
        Self { secret, public, id }
    }

    fn save(&self, dir: &Path) -> Result<()> {
        #[derive(serde::Serialize)]
        struct Stored<'a> {
            secret: &'a str,
            public: &'a str,
        }
        let secret = hex::encode(self.secret);
        let public = hex::encode(self.public);
        let raw = serde_json::to_string_pretty(&Stored {
            secret: &secret,
            public: &public,
        })?;
        let path = dir.join("identity.json");
        let tmp = dir.join("identity.json.tmp");
        fs::write(&tmp, raw)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
        }
        fs::rename(&tmp, &path)?;
        Ok(())
    }

    pub fn pk_hex(&self) -> String {
        hex::encode(self.public)
    }

    pub fn fingerprint(&self) -> String {
        util::fingerprint(&self.public)
    }
}

/// HMAC-SHA256 over the Noise handshake hash, keyed by the 6 digit PIN.
/// Binding to the handshake hash prevents a relay/MITM from forwarding the proof.
pub fn pair_proof(pin: &str, handshake_hash: &[u8]) -> Vec<u8> {
    let mut mac = HmacSha256::new_from_slice(pin.as_bytes()).expect("HMAC accepts any key");
    mac.update(PAIR_CONTEXT);
    mac.update(handshake_hash);
    mac.finalize().into_bytes().to_vec()
}

pub fn verify_proof(pin: &str, handshake_hash: &[u8], proof: &[u8]) -> bool {
    let expected = pair_proof(pin, handshake_hash);
    expected.len() == proof.len() && expected.ct_eq(proof).into()
}

/// Rotating PIN period. The receiver shows a new PIN every 30 seconds.
pub const PIN_WINDOW_SECS: u64 = 30;

/// Derive the 6 digit PIN for a time window from the per-server seed.
/// Receivers accept the current and previous window so a PIN typed right
/// before the rotation still works.
pub fn derive_pin(seed: &[u8; 32], window: u64) -> String {
    let mut mac = HmacSha256::new_from_slice(seed).expect("HMAC accepts any key");
    mac.update(b"rust-wifi-transfer-pin-v1");
    mac.update(&window.to_be_bytes());
    let tag = mac.finalize().into_bytes();
    let n = u32::from_be_bytes([tag[0], tag[1], tag[2], tag[3]]) % 1_000_000;
    format!("{n:06}")
}

pub fn generate_pin_seed() -> [u8; 32] {
    rand::random()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotating_pin_changes_every_window() {
        let seed = [9u8; 32];
        let a = derive_pin(&seed, 100);
        assert_eq!(a.len(), 6);
        assert!(a.chars().all(|c| c.is_ascii_digit()));
        assert_ne!(a, derive_pin(&seed, 101));
        assert_ne!(a, derive_pin(&[8u8; 32], 100));
        assert_eq!(a, derive_pin(&seed, 100));
    }

    #[test]
    fn proof_roundtrip() {
        let h = [7u8; 32];
        let p = pair_proof("123456", &h);
        assert!(verify_proof("123456", &h, &p));
        assert!(!verify_proof("123457", &h, &p));
        assert!(!verify_proof("123456", &[8u8; 32], &p));
    }

    #[test]
    fn identity_stable() {
        let a = Identity::from_secret([1u8; 32]);
        let b = Identity::from_secret([1u8; 32]);
        assert_eq!(a.public, b.public);
        assert_eq!(a.id, b.id);
        assert_eq!(a.id.len(), 16);
    }
}
