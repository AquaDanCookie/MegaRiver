use aes::cipher::{
    BlockDecryptMut, BlockEncrypt, BlockEncryptMut, KeyInit, KeyIvInit, StreamCipher,
    StreamCipherSeek,
};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use serde::{Deserialize, Serialize};

type Aes128CbcDec = cbc::Decryptor<aes::Aes128>;
type Aes128CbcEnc = cbc::Encryptor<aes::Aes128>;
type Aes128Ctr = ctr::Ctr128BE<aes::Aes128>;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MegaFileKey {
    pub aes_key: [u8; 16],
    pub nonce: [u8; 8],
    pub meta_mac: [u8; 8],
}

impl MegaFileKey {
    /// A new random key for an upload. `meta_mac` is filled in once the data is read.
    pub fn random() -> Self {
        let mut raw = [0u8; 24];
        rand::RngCore::fill_bytes(&mut rand::thread_rng(), &mut raw);
        Self {
            aes_key: raw[..16].try_into().unwrap(),
            nonce: raw[16..].try_into().unwrap(),
            meta_mac: [0; 8],
        }
    }

    /// The 32-byte form used in links and node keys (inverse of `parse_file_key`).
    pub fn to_raw(&self) -> [u8; 32] {
        let mut raw = [0u8; 32];
        raw[16..24].copy_from_slice(&self.nonce);
        raw[24..].copy_from_slice(&self.meta_mac);
        for i in 0..16 {
            raw[i] = self.aes_key[i] ^ raw[i + 16];
        }
        raw
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct MegaFileAttributes {
    #[serde(rename = "n")]
    pub name: String,
    /// Everything else in the attribute JSON, kept so a rename doesn't drop it.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// End of the MEGA MAC chunk that starts at `start`: 128 KiB, then 256 KiB, ... up to 1 MiB.
pub fn chunk_end(start: u64, size: u64) -> u64 {
    const SEG: u64 = 128 * 1024;
    let mut pos = 0;
    for i in 1..=8 {
        let next = pos + i * SEG;
        if start < next {
            return next.min(size);
        }
        pos = next;
    }
    (pos + ((start - pos) / (8 * SEG) + 1) * 8 * SEG).min(size)
}

/// CBC-MAC of one plaintext chunk.
pub fn chunk_mac(key: &MegaFileKey, plain: &[u8]) -> [u8; 16] {
    let cipher = aes::Aes128::new(&key.aes_key.into());
    let mut mac = [0u8; 16];
    mac[..8].copy_from_slice(&key.nonce);
    mac[8..].copy_from_slice(&key.nonce);
    for block in plain.chunks(16) {
        for (m, b) in mac.iter_mut().zip(block) {
            *m ^= b;
        }
        cipher.encrypt_block((&mut mac).into());
    }
    mac
}

/// Folds the chunk MACs, in file order, into the 8-byte MAC stored in the file key.
pub fn meta_mac<'a>(aes_key: &[u8; 16], macs: impl Iterator<Item = &'a [u8; 16]>) -> [u8; 8] {
    let cipher = aes::Aes128::new(aes_key.into());
    let mut acc = [0u8; 16];
    for mac in macs {
        for (a, b) in acc.iter_mut().zip(mac) {
            *a ^= b;
        }
        cipher.encrypt_block((&mut acc).into());
    }
    let mut out = [0u8; 8];
    for i in 0..4 {
        out[i] = acc[i] ^ acc[i + 4];
        out[i + 4] = acc[i + 8] ^ acc[i + 12];
    }
    out
}

/// AES-128-ECB over whole blocks, the way MEGA wraps keys.
pub fn encrypt_key(data: &[u8], key: &[u8; 16]) -> Vec<u8> {
    let cipher = aes::Aes128::new(key.into());
    let mut out = data.to_vec();
    for block in out.chunks_exact_mut(16) {
        cipher.encrypt_block(block.into());
    }
    out
}

pub fn decrypt_key(data: &[u8], key: &[u8; 16]) -> Vec<u8> {
    use aes::cipher::BlockDecrypt;
    let cipher = aes::Aes128::new(key.into());
    let mut out = data.to_vec();
    for block in out.chunks_exact_mut(16) {
        cipher.decrypt_block(block.into());
    }
    out
}

/// Zero-IV, zero-padded AES-128-CBC, used for thumbnails and previews.
pub fn encrypt_file_attribute(data: &[u8], key: &[u8; 16]) -> Vec<u8> {
    let mut buf = data.to_vec();
    buf.resize(data.len().div_ceil(16) * 16, 0);
    let len = buf.len();
    Aes128CbcEnc::new(key.into(), &[0u8; 16].into())
        .encrypt_padded_mut::<aes::cipher::block_padding::NoPadding>(&mut buf, len)
        .expect("buffer is block aligned");
    buf
}

/// Password key and login hash of a version 1 (pre-2018) MEGA account.
pub fn login_keys_v1(email: &str, password: &str) -> ([u8; 16], String) {
    let mut key = [
        0x93, 0xC4, 0x67, 0xE3, 0x7D, 0xB0, 0xC7, 0xA4, 0xD1, 0xBE, 0x3F, 0x81, 0x01, 0x52, 0xCB,
        0x56,
    ];
    let ciphers: Vec<aes::Aes128> = password
        .as_bytes()
        .chunks(16)
        .map(|part| {
            let mut k = [0u8; 16];
            k[..part.len()].copy_from_slice(part);
            aes::Aes128::new(&k.into())
        })
        .collect();
    for _ in 0..0x10000 {
        for c in &ciphers {
            c.encrypt_block((&mut key).into());
        }
    }
    let mut hash = [0u8; 16];
    for (i, b) in email.to_lowercase().bytes().enumerate() {
        hash[i % 16] ^= b;
    }
    let cipher = aes::Aes128::new(&key.into());
    for _ in 0..0x4000 {
        cipher.encrypt_block((&mut hash).into());
    }
    let mut short = [0u8; 8];
    short[..4].copy_from_slice(&hash[..4]);
    short[4..].copy_from_slice(&hash[8..12]);
    (key, encode_base64url(&short))
}

/// Password key and login hash of a version 2 account.
pub fn login_keys_v2(password: &str, salt: &[u8]) -> ([u8; 16], String) {
    let mut out = [0u8; 32];
    pbkdf2::pbkdf2_hmac::<sha2::Sha512>(password.as_bytes(), salt, 100_000, &mut out);
    (out[..16].try_into().unwrap(), encode_base64url(&out[16..]))
}

/// Reads MEGA's length-prefixed big integers (`MPI`: 16-bit bit count, then bytes).
fn read_mpi(data: &mut &[u8]) -> Result<num_bigint::BigUint, String> {
    let bad = || "Malformed RSA value from MEGA".to_string();
    let bits = u16::from_be_bytes(data.get(..2).ok_or_else(bad)?.try_into().unwrap()) as usize;
    let len = bits.div_ceil(8);
    let body = data.get(2..2 + len).ok_or_else(bad)?;
    let value = num_bigint::BigUint::from_bytes_be(body);
    *data = &data[2 + len..];
    Ok(value)
}

/// Decrypts the session id MEGA returns at login with the account's RSA key.
pub fn decrypt_session_id(
    csid_b64: &str,
    private_key_b64: &str,
    master_key: &[u8; 16],
) -> Result<String, String> {
    let private = decrypt_key(&decode_base64url(private_key_b64)?, master_key);
    let mut rest = private.as_slice();
    let p = read_mpi(&mut rest)?;
    let q = read_mpi(&mut rest)?;
    let d = read_mpi(&mut rest)?;
    let n = p * q;
    if n == num_bigint::BigUint::default() {
        return Err("Malformed RSA key from MEGA".into());
    }
    let csid = decode_base64url(csid_b64)?;
    let plain = read_mpi(&mut csid.as_slice())?.modpow(&d, &n).to_bytes_be();
    plain
        .get(..43)
        .map(encode_base64url)
        .ok_or_else(|| "MEGA returned a session id that is too short".into())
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
    encrypt_attribute_map(file_name, &Default::default(), aes_key)
}

pub fn encrypt_attribute_map(
    file_name: &str,
    extra: &serde_json::Map<String, serde_json::Value>,
    aes_key: &[u8; 16],
) -> Result<String, String> {
    let mut map = extra.clone();
    map.insert("n".into(), file_name.into());
    let payload = serde_json::Value::Object(map).to_string();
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
    let raw = decode_base64url(encrypted_key_b64)?;
    if raw.len() != 16 && raw.len() != 32 {
        return Err(format!("Unexpected MEGA node key length: {}", raw.len()));
    }
    Ok(decrypt_key(&raw, folder_key))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mac_chunks_grow_to_one_mebibyte() {
        const K: u64 = 1024;
        let size = 10_000 * K;
        let mut ends = Vec::new();
        let mut pos = 0;
        while pos < size {
            pos = chunk_end(pos, size);
            ends.push(pos / K);
        }
        assert_eq!(
            &ends[..10],
            &[128, 384, 768, 1280, 1920, 2688, 3584, 4608, 5632, 6656]
        );
        assert_eq!(*ends.last().unwrap(), 10_000);
        // Any offset inside a chunk maps to the end of that chunk.
        assert_eq!(chunk_end(5000 * K, size), 5632 * K);
        assert_eq!(chunk_end(0, 5), 5);
    }

    #[test]
    fn file_key_packs_and_unpacks() {
        let mut key = MegaFileKey::random();
        key.meta_mac = [7; 8];
        assert_eq!(
            parse_file_key(&encode_base64url(&key.to_raw())).unwrap(),
            key
        );
    }

    #[test]
    fn renaming_keeps_other_attributes() {
        let key = [3u8; 16];
        let mut extra = serde_json::Map::new();
        extra.insert("c".into(), "fingerprint".into());
        let at = encrypt_attribute_map("new name", &extra, &key).unwrap();
        let back = decrypt_attributes(&at, &key).unwrap();
        assert_eq!(back.name, "new name");
        assert_eq!(back.extra["c"], "fingerprint");
        assert_eq!(back.extra.len(), 1);
    }

    #[test]
    fn decrypts_a_session_id_with_the_account_rsa_key() {
        use num_bigint::BigUint;
        let mpi = |n: &BigUint| {
            let mut v = (n.bits() as u16).to_be_bytes().to_vec();
            v.extend(n.to_bytes_be());
            v
        };
        // Mersenne primes keep the key readable; any RSA key works the same way.
        let p = (BigUint::from(1u8) << 607) - 1u8;
        let q = (BigUint::from(1u8) << 521) - 1u8;
        let e = BigUint::from(65537u32);
        let d = e.modinv(&((&p - 1u8) * (&q - 1u8))).unwrap();
        let master = [9u8; 16];
        let mut private = [mpi(&p), mpi(&q), mpi(&d)].concat();
        private.resize(private.len().div_ceil(16) * 16, 0);
        let privk = encode_base64url(&encrypt_key(&private, &master));

        let mut message = vec![0x41u8; 43];
        message.extend([0u8; 60]);
        let cipher = BigUint::from_bytes_be(&message).modpow(&e, &(&p * &q));
        let sid = decrypt_session_id(&encode_base64url(&mpi(&cipher)), &privk, &master).unwrap();
        assert_eq!(sid, encode_base64url(&[0x41; 43]));
    }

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
