use crate::mega::crypto::{decode_base64url, parse_file_key};
use crate::mega::ResolvedMegaFile;
use reqwest::Client;
use serde_json::{json, Value};
use std::path::Path;

pub fn is_megacrypter_link(raw: &str) -> bool {
    let lower = raw.trim().to_ascii_lowercase();
    (lower.starts_with("http://") || lower.starts_with("https://"))
        && (lower.contains("megacrypter") || lower.contains("/!"))
        && !lower.contains("mega.nz")
        && !lower.contains("mega.co.nz")
}

/// Resolves a MegaCrypter protected link via its JSON API (`m=info` and `m=dl`).
pub async fn resolve_megacrypter_link(
    client: &Client,
    raw_link: &str,
    password: Option<&str>,
) -> Result<ResolvedMegaFile, String> {
    let parsed_url =
        url::Url::parse(raw_link.trim()).map_err(|e| format!("Invalid MegaCrypter URL: {e}"))?;
    let api_base = format!(
        "{}://{}/api",
        parsed_url.scheme(),
        parsed_url
            .host_str()
            .ok_or_else(|| "MegaCrypter URL missing host".to_string())?
    );

    let info_resp = client
        .post(&api_base)
        .json(&json!({
            "m": "info",
            "link": raw_link.trim(),
            "pass": password.unwrap_or("")
        }))
        .send()
        .await
        .map_err(|e| format!("MegaCrypter info request failed: {e}"))?;

    if !info_resp.status().is_success() {
        return Err(format!(
            "MegaCrypter API returned HTTP {}",
            info_resp.status()
        ));
    }

    let info: Value = info_resp
        .json()
        .await
        .map_err(|e| format!("Invalid MegaCrypter info JSON: {e}"))?;

    if let Some(err) = info["error"].as_i64() {
        return Err(format!("MegaCrypter returned error code {err}"));
    }

    let name = info["name"]
        .as_str()
        .unwrap_or("megacrypter_file.bin")
        .to_string();
    let size = info["size"].as_u64().unwrap_or(0);
    let key_b64 = info["key"]
        .as_str()
        .ok_or_else(|| "MegaCrypter response missing decryption key".to_string())?;
    let file_key = parse_file_key(key_b64)?;

    let dl_resp = client
        .post(&api_base)
        .json(&json!({
            "m": "dl",
            "link": raw_link.trim(),
            "pass": password.unwrap_or("")
        }))
        .send()
        .await
        .map_err(|e| format!("MegaCrypter dl request failed: {e}"))?;

    let dl_json: Value = dl_resp
        .json()
        .await
        .map_err(|e| format!("Invalid MegaCrypter dl JSON: {e}"))?;

    let download_url = dl_json["url"]
        .as_str()
        .map(ToString::to_string)
        .ok_or_else(|| "MegaCrypter did not return a download URL".to_string())?;

    Ok(ResolvedMegaFile {
        handle: format!("mc-{}", raw_link.len()),
        parent_folder_handle: None,
        name,
        size,
        file_key,
        download_url: Some(download_url),
        source_link: raw_link.trim().to_string(),
        folder_path: Vec::new(),
    })
}

/// Parses a `.dlc` container file via the standard dcrypt.it service or extracts embedded MEGA links.
pub async fn load_dlc_file(client: &Client, path: &Path) -> Result<Vec<String>, String> {
    let raw = tokio::fs::read_to_string(path)
        .await
        .map_err(|e| format!("Failed to read DLC file: {e}"))?;

    // Check if the file already contains plain MEGA links.
    let direct = extract_mega_urls_from_text(&raw);
    if !direct.is_empty() {
        return Ok(direct);
    }

    let resp = client
        .post("http://dcrypt.it/decrypt/paste")
        .form(&[("content", raw.trim())])
        .send()
        .await
        .map_err(|e| format!("DLC decrypt service request failed: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!(
            "DLC decrypt service returned HTTP {}",
            resp.status()
        ));
    }

    let body: Value = resp
        .json()
        .await
        .map_err(|e| format!("Invalid DLC decrypt JSON: {e}"))?;

    let mut links = Vec::new();
    if let Some(arr) = body["success"]["links"].as_array() {
        for v in arr {
            if let Some(s) = v.as_str() {
                links.push(s.to_string());
            }
        }
    }

    if links.is_empty() {
        return Err("No links found inside DLC container".into());
    }
    Ok(links)
}

/// Parses an ELC (Encrypted Link Container) or plain text link file.
pub fn parse_elc_or_text_container(raw: &str) -> Result<Vec<String>, String> {
    let direct = extract_mega_urls_from_text(raw);
    if !direct.is_empty() {
        return Ok(direct);
    }

    // Attempt base64url decode for simple ELC payloads.
    let cleaned: String = raw.chars().filter(|c| !c.is_whitespace()).collect();
    if let Ok(decoded) = decode_base64url(&cleaned) {
        if let Ok(text) = String::from_utf8(decoded) {
            let found = extract_mega_urls_from_text(&text);
            if !found.is_empty() {
                return Ok(found);
            }
        }
    }

    Err("No MEGA or MegaCrypter links found in container".into())
}

pub fn extract_mega_urls_from_text(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    for token in text.split_whitespace() {
        let cleaned = token.trim_matches(|c: char| matches!(c, '"' | '\'' | '<' | '>' | ',' | ';'));
        let lower = cleaned.to_ascii_lowercase();
        if (lower.starts_with("https://mega.nz/")
            || lower.starts_with("http://mega.nz/")
            || lower.starts_with("https://mega.co.nz/")
            || is_megacrypter_link(cleaned))
            && !found.iter().any(|existing| existing == cleaned)
        {
            found.push(cleaned.to_string());
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_mega_and_megacrypter_links_from_text() {
        let blob = "Check https://mega.nz/file/AbCd#1234 and https://megacrypter.com/!xyz999 now.";
        let links = extract_mega_urls_from_text(blob);
        assert_eq!(links.len(), 2);
        assert!(links[0].contains("mega.nz/file/AbCd#1234"));
        assert!(links[1].contains("megacrypter.com/!xyz999"));
    }
}
