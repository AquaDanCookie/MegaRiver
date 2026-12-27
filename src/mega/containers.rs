//! MegaCrypter links and DLC/ELC link containers.

use crate::mega::crypto::{encode_base64url, parse_file_key};
use crate::mega::links::{decode_base64_any, extract_links};
use crate::mega::{McAccess, ResolvedMegaFile};
use aes::cipher::{BlockDecrypt, BlockDecryptMut, KeyInit, KeyIvInit};
use reqwest::Client;
use serde_json::{json, Value};
use std::time::Duration;

pub const PASSWORD_REQUIRED: &str = "This MegaCrypter link needs a password";
pub const WRONG_PASSWORD: &str = "Wrong MegaCrypter password";

/// What a MegaCrypter `info` reply contains once it is unlocked.
struct McInfo {
    name: String,
    size: u64,
    key: Vec<u8>,
    password_key: Option<[u8; 32]>,
    expiry: Option<String>,
}

fn mc_error(code: i64) -> String {
    let text = match code {
        21 => "internal error",
        22 => "the link is not valid",
        23 => "the link was blocked",
        24 => "the link has expired",
        _ => return format!("MegaCrypter returned error {code}"),
    };
    format!("MegaCrypter: {text} ({code})")
}

async fn mc_call(client: &Client, link: &str, body: Value) -> Result<Value, String> {
    let url = url::Url::parse(link).map_err(|e| format!("Invalid MegaCrypter link: {e}"))?;
    let api = url
        .join("/api")
        .map_err(|e| format!("Invalid MegaCrypter link: {e}"))?;
    let resp = client
        .post(api)
        .timeout(Duration::from_secs(45))
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("MegaCrypter request failed: {}", e.without_url()))?;
    if resp.status().as_u16() == 429 {
        return Err("MegaCrypter is rate limiting requests (HTTP 429)".into());
    }
    if !resp.status().is_success() {
        return Err(format!("MegaCrypter returned HTTP {}", resp.status()));
    }
    let reply: Value = resp
        .json()
        .await
        .map_err(|_| "MegaCrypter sent an unreadable reply".to_string())?;
    let code = &reply["error"];
    match code.as_i64().or_else(|| code.as_str()?.parse().ok()) {
        Some(0) => Ok(reply),
        Some(code) => Err(mc_error(code)),
        None if code.is_null() => Ok(reply),
        None => Err("MegaCrypter returned an unknown error".into()),
    }
}

fn aes256_cbc(data: &[u8], key: &[u8; 32], iv: &[u8]) -> Option<Vec<u8>> {
    let mut buf = data.to_vec();
    let iv: &[u8; 16] = iv.try_into().ok()?;
    cbc::Decryptor::<aes::Aes256>::new(key.into(), iv.into())
        .decrypt_padded_mut::<aes::cipher::block_padding::Pkcs7>(&mut buf)
        .ok()
        .map(<[u8]>::to_vec)
}

fn parse_mc_info(reply: &Value, password: Option<&str>) -> Result<McInfo, String> {
    let bad = || "MegaCrypter sent an unreadable reply".to_string();
    let size = &reply["size"];
    let size = size
        .as_u64()
        .or_else(|| size.as_str()?.parse().ok())
        .ok_or_else(bad)?;
    let expiry = reply["expire"]
        .as_str()
        .and_then(|e| e.split_once('#'))
        .map(|(_, token)| token.to_string());
    let name = reply["name"].as_str().ok_or_else(bad)?;
    let key = reply["key"].as_str().ok_or_else(bad)?;

    let Some(pass) = reply["pass"].as_str() else {
        return Ok(McInfo {
            name: name.to_string(),
            size,
            key: decode_base64_any(key).ok_or_else(bad)?,
            password_key: None,
            expiry,
        });
    };
    // Protected link: "log2(iterations)#check#salt#iv".
    let parts: Vec<&str> = pass.split('#').collect();
    let [log, check, salt, iv] = parts[..] else {
        return Err(bad());
    };
    let log: u32 = log
        .parse()
        .ok()
        .filter(|l| (1..=21).contains(l))
        .ok_or_else(bad)?;
    let decode = |s| decode_base64_any(s).ok_or_else(bad);
    let (check, salt, iv) = (decode(check)?, decode(salt)?, decode(iv)?);
    let password = password
        .filter(|p| !p.is_empty())
        .ok_or(PASSWORD_REQUIRED)?;
    let mut derived = [0u8; 32];
    pbkdf2::pbkdf2_hmac::<sha2::Sha256>(password.as_bytes(), &salt, 1 << log, &mut derived);
    if aes256_cbc(&check, &derived, &iv).as_deref() != Some(&derived[..]) {
        return Err(WRONG_PASSWORD.into());
    }
    let open = |s: &str| aes256_cbc(&decode_base64_any(s)?, &derived, &iv);
    Ok(McInfo {
        name: String::from_utf8(open(name).ok_or_else(bad)?).map_err(|_| bad())?,
        size,
        key: open(key).ok_or_else(bad)?,
        password_key: Some(derived),
        expiry,
    })
}

fn parse_mc_url(reply: &Value, key: Option<&[u8; 32]>) -> Result<String, String> {
    let bad = || "MegaCrypter did not return a download address".to_string();
    let raw = reply["url"].as_str().ok_or_else(bad)?;
    let Some(key) = key else {
        return Ok(raw.trim_end_matches('/').to_string());
    };
    let iv = reply["pass"]
        .as_str()
        .and_then(decode_base64_any)
        .ok_or_else(bad)?;
    let plain = aes256_cbc(&decode_base64_any(raw).ok_or_else(bad)?, key, &iv).ok_or_else(bad)?;
    let url = String::from_utf8(plain).map_err(|_| bad())?;
    Ok(url.trim_end_matches('/').to_string())
}

/// Looks up a MegaCrypter link. `sid` shares a MEGA session with the service and must only
/// be passed for hosts the user authorized.
pub async fn resolve_megacrypter_link(
    client: &Client,
    raw_link: &str,
    password: Option<&str>,
    sid: Option<&str>,
) -> Result<ResolvedMegaFile, String> {
    let link = raw_link.trim();
    let reply = mc_call(client, link, json!({ "m": "info", "link": link })).await?;
    let info = parse_mc_info(&reply, password)?;
    let file_key = parse_file_key(&encode_base64url(&info.key))?;

    let mut file = ResolvedMegaFile {
        handle: format!("mc-{}", link.rsplit('!').next().unwrap_or("link")),
        name: info.name,
        size: info.size,
        file_key,
        source_link: link.to_string(),
        mc_access: McAccess {
            token: info.expiry,
            key: info.password_key,
        },
        ..Default::default()
    };
    file.download_url = Some(megacrypter_url(client, &file, sid).await?);
    Ok(file)
}

/// Asks for a fresh download address of a file resolved before.
pub async fn megacrypter_url(
    client: &Client,
    file: &ResolvedMegaFile,
    sid: Option<&str>,
) -> Result<String, String> {
    let link = &file.source_link;
    let mut request = json!({ "m": "dl", "link": link, "ssl": true });
    if let Some(token) = &file.mc_access.token {
        request["noexpire"] = token.as_str().into();
    }
    if let Some(sid) = sid {
        request["sid"] = sid.into();
    }
    let reply = mc_call(client, link, request).await?;
    parse_mc_url(&reply, file.mc_access.key.as_ref())
}

const DLC_ID_LEN: usize = 88;

/// Splits a DLC file into its encrypted body and the key identifier at the end.
fn split_dlc(raw: &str) -> Result<(Vec<u8>, String), String> {
    let bad = || "This is not a valid DLC container".to_string();
    let text: String = raw
        .trim_start_matches('\u{feff}')
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    if !text.is_ascii() || text.len() <= DLC_ID_LEN {
        return Err(bad());
    }
    let (body, id) = text.split_at(text.len() - DLC_ID_LEN);
    let body = decode_base64_any(body)
        .filter(|b| !b.is_empty() && b.len() % 16 == 0)
        .ok_or_else(bad)?;
    Ok((body, id.to_string()))
}

fn trim_padding(data: &[u8]) -> &str {
    std::str::from_utf8(data)
        .unwrap_or("")
        .trim_matches(|c: char| c as u32 <= 32)
}

fn dlc_key(reply: &str) -> Option<[u8; 16]> {
    const SERVICE_KEY: [u8; 16] = [
        0x44, 0x7E, 0x78, 0x73, 0x51, 0xE6, 0x0E, 0x2C, 0x6A, 0x96, 0xB3, 0x96, 0x4B, 0xE0, 0xC9,
        0xBD,
    ];
    let encoded = reply.split_once("<rc>")?.1.split_once("</rc>")?.0;
    let mut data = decode_base64_any(encoded).filter(|d| !d.is_empty() && d.len() % 16 == 0)?;
    let cipher = aes::Aes128::new(&SERVICE_KEY.into());
    for block in data.chunks_exact_mut(16) {
        cipher.decrypt_block(block.into());
    }
    decode_base64_any(trim_padding(&data))?.try_into().ok()
}

fn dlc_links(body: &[u8], key: &[u8; 16]) -> Option<Vec<String>> {
    let mut data = body.to_vec();
    let plain = cbc::Decryptor::<aes::Aes128>::new(key.into(), key.into())
        .decrypt_padded_mut::<aes::cipher::block_padding::NoPadding>(&mut data)
        .ok()?;
    let xml = String::from_utf8(decode_base64_any(trim_padding(plain))?).ok()?;
    let mut links = Vec::new();
    for part in xml.split("<url>").skip(1) {
        let url = decode_base64_any(part.split_once("</url>")?.0)?;
        for link in extract_links(&String::from_utf8(url).ok()?) {
            if !links.contains(&link) {
                links.push(link);
            }
        }
    }
    Some(links)
}

/// Opens a DLC container. Only its key identifier is sent to JDownloader's key service.
pub async fn open_dlc(
    client: &Client,
    key_service: &str,
    raw: &str,
) -> Result<Vec<String>, String> {
    // Some tools save plain link lists with a .dlc extension.
    let direct = extract_links(raw);
    if !direct.is_empty() {
        return Ok(direct);
    }
    let (body, id) = split_dlc(raw)?;
    let resp = client
        .post(key_service)
        .timeout(Duration::from_secs(20))
        .header("rev", "34065")
        .form(&[
            ("destType", "jdtc6"),
            ("b", "JD"),
            ("srcType", "dlc"),
            ("data", id.as_str()),
            ("v", "34065"),
        ])
        .send()
        .await
        .map_err(|e| format!("The DLC key service did not answer: {}", e.without_url()))?;
    if !resp.status().is_success() {
        return Err(format!(
            "The DLC key service returned HTTP {}",
            resp.status()
        ));
    }
    let reply = resp.text().await.map_err(|e| e.to_string())?;
    let key = dlc_key(&reply).ok_or("The DLC key service did not return a key")?;
    match dlc_links(&body, &key) {
        Some(links) if !links.is_empty() => Ok(links),
        Some(_) => Err("The container has no MEGA or MegaCrypter links".into()),
        None => Err("The DLC container could not be decrypted".into()),
    }
}

/// `dlc://` entries pasted among links.
pub fn inline_dlc(text: &str) -> Vec<String> {
    text.split_whitespace()
        .filter(|t| t.len() > 6 && t.is_char_boundary(6) && t[..6].eq_ignore_ascii_case("dlc://"))
        .map(|t| t[6..].to_string())
        .collect()
}

/// Parses an ELC container or any text file with links in it.
pub fn parse_elc_or_text_container(raw: &str) -> Result<Vec<String>, String> {
    let direct = extract_links(raw);
    if !direct.is_empty() {
        return Ok(direct);
    }
    let decoded = decode_base64_any(raw)
        .and_then(|b| String::from_utf8(b).ok())
        .map(|t| extract_links(&t))
        .unwrap_or_default();
    if decoded.is_empty() {
        return Err("No MEGA or MegaCrypter links found in this file".into());
    }
    Ok(decoded)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aes::cipher::BlockEncryptMut;
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine;

    // Synthetic container and service reply from MegaBasterd2's tests.
    const DLC: &str = concat!(
        "z4v00n4jJv+h7vPjemJhaIEznz34kSIIXfhqfGfzB4+2q1n0Nrb2njE708YiTmRH0wj9CKLqxaSbeRjjPygTjO3Lv0Lp",
        "x/T+Y6SMjTz37S+1F8arNF6QbE0BIltxqsOhycCQEc/XDmrR0DIz2aIYEdMJ+IL+MUQ7dIae0zHfOWHtLIgrES58AalO",
        "RHpb6g8onBNrtn+bxIVyVhi4QNwAe98BRLBqkzLQGa5vFSLBxCr1Clvi5dOF5UgTkhCOSpsL2XdJknhmlkv+yXXa8Akw",
        "VX0ToNAx5MiElzyrqZooci/NYxUpAK6vm04CVR7IDib/UsypuBDA8bVISU1gmDKHH/l7BV6rYFRk56r0BCvHkOCeoNuP",
        "1El3oNXZ5Lf/EkhAPRB6yIPlkv8QYetXqpcSEgF7XRPtykkf94k8E/roqfyzL+iIcAbyCDw2pmE+jt9DjiHK8WMW0Lth",
        "zDdlBgXL4TvWl9Q/DytxRluc9HqMUGhX6rZ+XOdlwFuHGAIOldwYNt7qHhW0XlaxJ1UVsxTH3g9v2ImNvRDnAuLZmBRd",
        "N6uhgwLaIAi6hI+ecJ0Iauk0Qy+EwjJFRnMBFG3GtJQS7ssxKM65KRISjtADdK5Wa593szifHSm9wnHOULDd0wDojA8i",
        "2GKooTH/FLv30FP4S3k542i+9ofTF0O/hXBop/6wiOL4/LJMjAt36MDsNsFyVkZvQqFXhQDh09dggmEfkNOnNL/3++qn",
        "7b8rDrb499hZtKGx6T17ARMuRATzQrgeK4L7BwBIx2z+LkP41umHfw==",
    );
    const REPLY: &str =
        "<response><rc>k3xiZg+8lv5rZRD4/0bw1LJmN248m5FqjzMmG7lGnYA=</rc></response>";

    #[test]
    fn opens_a_dlc_container() {
        let id = STANDARD.encode([0xfbu8; 64]);
        let raw = format!("\u{feff}{}\r\n{}{id}\r\n", &DLC[..80], &DLC[80..]);
        let (body, found) = split_dlc(&raw).unwrap();
        assert_eq!(found, id);
        let key = dlc_key(REPLY).unwrap();
        assert_eq!(&key, b"0123456789ABCDEF");
        assert_eq!(
            dlc_links(&body, &key).unwrap(),
            [
                format!("https://mega.nz/file/AbCdEfgh#{}", "A".repeat(43)),
                format!("https://mega.nz/#F!AAAAAAAA!{}", "A".repeat(22)),
            ]
        );
        assert_eq!(inline_dlc(&format!("a DLC://{DLC}{id} b")).len(), 1);
        assert!(split_dlc("nonsense").is_err());
    }

    #[test]
    fn unlocks_a_password_protected_megacrypter_link() {
        let (salt, iv) = ([1u8; 16], [2u8; 16]);
        let mut key = [0u8; 32];
        pbkdf2::pbkdf2_hmac::<sha2::Sha256>(b"hunter2", &salt, 1 << 4, &mut key);
        let seal = |data: &[u8]| {
            let mut buf = data.to_vec();
            buf.resize(data.len() + 16, 0);
            let out = cbc::Encryptor::<aes::Aes256>::new(&key.into(), &iv.into())
                .encrypt_padded_mut::<aes::cipher::block_padding::Pkcs7>(&mut buf, data.len())
                .unwrap();
            STANDARD.encode(out)
        };
        let reply = json!({
            "name": seal(b"movie.mkv"),
            "size": "1234",
            "key": seal(&[7u8; 32]),
            "pass": format!("4#{}#{}#{}", seal(&key), STANDARD.encode(salt), STANDARD.encode(iv)),
            "expire": "1700000000#token",
        });
        let info = parse_mc_info(&reply, Some("hunter2")).unwrap();
        assert_eq!((info.name.as_str(), info.size), ("movie.mkv", 1234));
        assert_eq!(info.key, [7u8; 32]);
        assert_eq!(info.expiry.as_deref(), Some("token"));
        let dl = json!({ "url": seal(b"https://gfs1.userstorage.mega.co.nz/dl/x"), "pass": STANDARD.encode(iv) });
        assert_eq!(
            parse_mc_url(&dl, info.password_key.as_ref()).unwrap(),
            "https://gfs1.userstorage.mega.co.nz/dl/x"
        );
        assert_eq!(
            parse_mc_info(&reply, Some("nope")).err().as_deref(),
            Some(WRONG_PASSWORD)
        );
        assert_eq!(
            parse_mc_info(&reply, None).err().as_deref(),
            Some(PASSWORD_REQUIRED)
        );
    }
}
