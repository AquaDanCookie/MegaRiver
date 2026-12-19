use aes::cipher::{BlockDecryptMut, BlockEncryptMut, KeyIvInit};
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use rand::RngCore;
use sha2::{Digest, Sha256};

type Aes128CbcEnc = cbc::Encryptor<aes::Aes128>;
type Aes128CbcDec = cbc::Decryptor<aes::Aes128>;

fn derive_key(password: &str, salt: &[u8; 16]) -> [u8; 16] {
    let mut hasher = Sha256::new();
    hasher.update(salt);
    hasher.update(password.as_bytes());
    let mut digest = hasher.finalize();
    // 10_000 rounds of SHA-256 key stretching keeps unlock fast while resisting brute-force.
    for _ in 0..10_000 {
        let mut h = Sha256::new();
        h.update(digest);
        h.update(salt);
        digest = h.finalize();
    }
    let mut key = [0u8; 16];
    key.copy_from_slice(&digest[..16]);
    key
}

pub fn hash_master_password(password: &str) -> String {
    let mut salt = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut salt);
    let key = derive_key(password, &salt);
    let mut out = Vec::with_capacity(32);
    out.extend_from_slice(&salt);
    out.extend_from_slice(&key);
    STANDARD.encode(out)
}

pub fn verify_master_password(password: &str, stored_hash: &str) -> bool {
    let Ok(raw) = STANDARD.decode(stored_hash.trim()) else {
        return false;
    };
    if raw.len() != 32 {
        return false;
    }
    let mut salt = [0u8; 16];
    salt.copy_from_slice(&raw[..16]);
    let derived = derive_key(password, &salt);
    derived.as_slice() == &raw[16..32]
}

/// Encrypts a secret string (e.g. MEGA session ID or password) with AES-128-CBC + PKCS7.
pub fn encrypt_secret(plaintext: &str, master_password: &str) -> Result<String, String> {
    let mut salt = [0u8; 16];
    let mut iv = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut salt);
    rand::thread_rng().fill_bytes(&mut iv);
    let key = derive_key(master_password, &salt);

    let data = plaintext.as_bytes();
    let mut buf = vec![0u8; data.len() + 16];
    buf[..data.len()].copy_from_slice(data);

    let enc = Aes128CbcEnc::new(&key.into(), &iv.into());
    let ct = enc
        .encrypt_padded_mut::<aes::cipher::block_padding::Pkcs7>(&mut buf, data.len())
        .map_err(|_| "Secret encryption failed".to_string())?;

    let mut payload = Vec::with_capacity(32 + ct.len());
    payload.extend_from_slice(&salt);
    payload.extend_from_slice(&iv);
    payload.extend_from_slice(ct);
    Ok(format!("enc:{}", STANDARD.encode(payload)))
}

pub fn decrypt_secret(stored: &str, master_password: &str) -> Result<String, String> {
    let Some(b64) = stored.strip_prefix("enc:") else {
        return Ok(stored.to_string());
    };
    let raw = STANDARD
        .decode(b64.trim())
        .map_err(|e| format!("Invalid encrypted secret: {e}"))?;
    if raw.len() < 48 {
        return Err("Encrypted secret payload is too short".into());
    }
    let mut salt = [0u8; 16];
    let mut iv = [0u8; 16];
    salt.copy_from_slice(&raw[..16]);
    iv.copy_from_slice(&raw[16..32]);
    let key = derive_key(master_password, &salt);

    let mut ct = raw[32..].to_vec();
    let dec = Aes128CbcDec::new(&key.into(), &iv.into());
    let pt = dec
        .decrypt_padded_mut::<aes::cipher::block_padding::Pkcs7>(&mut ct)
        .map_err(|_| "Wrong master password or corrupted secret".to_string())?;
    String::from_utf8(pt.to_vec()).map_err(|e| format!("Invalid UTF-8 in secret: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn master_password_and_secret_roundtrip() {
        let hash = hash_master_password("river-secret");
        assert!(verify_master_password("river-secret", &hash));
        assert!(!verify_master_password("wrong", &hash));

        let enc = encrypt_secret("my-mega-sid-12345", "river-secret").unwrap();
        assert!(enc.starts_with("enc:"));
        assert_eq!(
            decrypt_secret(&enc, "river-secret").unwrap(),
            "my-mega-sid-12345"
        );
        assert!(decrypt_secret(&enc, "wrong").is_err());
    }
}
