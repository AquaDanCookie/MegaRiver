use aes::cipher::{BlockDecryptMut, BlockEncryptMut, KeyIvInit, StreamCipher, StreamCipherSeek};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use serde::{Deserialize, Serialize};

type Aes128CbcDec = cbc::Decryptor<aes::Aes128>;
type Aes128CbcEnc = cbc::Encryptor<aes::Aes128>;
type Aes128Ctr = ctr::Ctr128BE<aes::Aes128>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MegaFileKey {
    pub aes_key: [u8; 16],
    pub nonce: [u8; 8],
    pub meta_mac: [u8; 8],
}

#[derive(Debug, Clone, Deserialize)]
pub struct MegaFileAttributes {
    #[serde(rename = "n")]
    pub name: String,
}

pub fn decode_base64url(input: &str) -> Result<Vec<u8>, String> {
    let trimmed = input.trim().trim_end_matches('=');
    URL_SAFE_NO_PAD
        .decode(trimmed)
        .map_err(|e| format!("Invalid MEGA base64url key: {e}"))
}

pub fn encode_base64url(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

/// Derives the 128-bit AES key, 64-bit CTR nonce, and 64-bit meta MAC from a 32-byte MEGA file key.
pub fn parse_file_key(key_b64: &str) -> Result<MegaFileKey, String> {
    let raw = decode_base64url(key_b64)?;
    if raw.len() != 32 {
        return Err(format!(
            "Expected 32-byte MEGA file key, got {} bytes",
            raw.len()
        ));
    }

    // MEGA folds the upper and lower 16-byte halves with XOR to obtain the AES-128 key.
    let mut aes_key = [0u8; 16];
    for i in 0..16 {
        aes_key[i] = raw[i] ^ raw[i + 16];
    }

    let mut nonce = [0u8; 8];
    nonce.copy_from_slice(&raw[16..24]);

    let mut meta_mac = [0u8; 8];
    meta_mac.copy_from_slice(&raw[24..32]);

    Ok(MegaFileKey {
        aes_key,
        nonce,
        meta_mac,
    })
}

/// Builds the 16-byte big-endian AES-CTR IV from the 8-byte MEGA nonce and a byte offset.
pub fn make_ctr_iv(nonce: &[u8; 8]) -> [u8; 16] {
    let mut iv = [0u8; 16];
    iv[..8].copy_from_slice(nonce);
    iv
}

/// Decrypts or encrypts a slice of MEGA file data at an arbitrary byte offset using AES-128-CTR.
pub fn apply_file_ctr(key: &MegaFileKey, byte_offset: u64, data: &mut [u8]) {
    let iv = make_ctr_iv(&key.nonce);
    let mut cipher = Aes128Ctr::new(&key.aes_key.into(), &iv.into());
    cipher.seek(byte_offset);
    cipher.apply_keystream(data);
}

/// Decrypts MEGA's AES-128-CBC (zero IV) `MEGA{...}` attribute payload.
pub fn decrypt_attributes(at_b64: &str, aes_key: &[u8; 16]) -> Result<MegaFileAttributes, String> {
    let mut buf = decode_base64url(at_b64)?;
    if buf.is_empty() || buf.len() % 16 != 0 {
        return Err("Encrypted MEGA attributes must be a non-empty multiple of 16 bytes".into());
    }

    let zero_iv = [0u8; 16];
    let decryptor = Aes128CbcDec::new(aes_key.into(), &zero_iv.into());
    let decrypted = decryptor
        .decrypt_padded_mut::<aes::cipher::block_padding::NoPadding>(&mut buf)
        .map_err(|_| "Failed to decrypt MEGA attributes".to_string())?;

    if !decrypted.starts_with(b"MEGA") {
        return Err("Attribute payload does not start with MEGA header (wrong key?)".into());
    }

    let json_bytes = &decrypted[4..];
    let end = json_bytes
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(json_bytes.len());
    let json_str = std::str::from_utf8(&json_bytes[..end])
        .map_err(|e| format!("Invalid UTF-8 in MEGA attributes: {e}"))?;

    serde_json::from_str::<MegaFileAttributes>(json_str)
        .map_err(|e| format!("Failed to parse MEGA attribute JSON: {e}"))
}

/// Encrypts a filename into MEGA's `MEGA{"n":"..."}` zero-padded AES-128-CBC attribute format.
pub fn encrypt_attributes(file_name: &str, aes_key: &[u8; 16]) -> Result<String, String> {
    let payload = serde_json::json!({ "n": file_name }).to_string();
    let mut raw = Vec::with_capacity(4 + payload.len() + 16);
    raw.extend_from_slice(b"MEGA");
    raw.extend_from_slice(payload.as_bytes());
    let pad_len = (16 - (raw.len() % 16)) % 16;
    raw.resize(raw.len() + pad_len, 0);

    let zero_iv = [0u8; 16];
    let encryptor = Aes128CbcEnc::new(aes_key.into(), &zero_iv.into());
    let len = raw.len();
    encryptor
        .encrypt_padded_mut::<aes::cipher::block_padding::NoPadding>(&mut raw, len)
        .map_err(|_| "Failed to encrypt MEGA attributes".to_string())?;

    Ok(encode_base64url(&raw))
}

/// Decrypts a folder node key (32 bytes for files, 16 bytes for folders) using the folder master key.
pub fn decrypt_node_key(encrypted_key_b64: &str, folder_key: &[u8; 16]) -> Result<Vec<u8>, String> {
    let mut raw = decode_base64url(encrypted_key_b64)?;
    if raw.len() != 16 && raw.len() != 32 {
        return Err(format!("Unexpected MEGA node key length: {}", raw.len()));
    }

    let zero_iv = [0u8; 16];
    // MEGA encrypts node keys with AES-128-ECB (independent 16-byte blocks).
    for chunk in raw.chunks_exact_mut(16) {
        let dec = Aes128CbcDec::new(folder_key.into(), &zero_iv.into());
        dec.decrypt_padded_mut::<aes::cipher::block_padding::NoPadding>(chunk)
            .map_err(|_| "Failed to decrypt node key block".to_string())?;
    }
    Ok(raw)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_attributes_and_ctr() {
        let raw_key: [u8; 32] = [
            1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24,
            25, 26, 27, 28, 29, 30, 31, 32,
        ];
        let b64 = encode_base64url(&raw_key);
        let file_key = parse_file_key(&b64).expect("valid key");

        let enc_at = encrypt_attributes("archive_2026.tar.zst", &file_key.aes_key).unwrap();
        let dec_at = decrypt_attributes(&enc_at, &file_key.aes_key).unwrap();
        assert_eq!(dec_at.name, "archive_2026.tar.zst");

        let original = b"MegaRiver chunked stream test payload at non-zero offset!".to_vec();
        let mut buf = original.clone();
        apply_file_ctr(&file_key, 1024 * 64, &mut buf);
        assert_ne!(buf, original);
        apply_file_ctr(&file_key, 1024 * 64, &mut buf);
        assert_eq!(buf, original);
    }
}
