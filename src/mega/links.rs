//! Finds MEGA and MegaCrypter links in any pasted text: plain and URL-encoded links,
//! browser extension links, redirect wrappers, MegaDownloader links and up to four layers
//! of Base64. Everything is decoded locally; no redirect service is contacted.

use aes::cipher::{BlockDecryptMut, KeyIvInit};
use base64::engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig};
use base64::engine::DecodePaddingMode;
use base64::{alphabet, Engine};
use regex::Regex;
use std::sync::LazyLock;

const MAX_TEXT: usize = 2 * 1024 * 1024;
const MAX_LINK: usize = 4096;
const MAX_DEPTH: usize = 4;

const LENIENT: GeneralPurposeConfig = GeneralPurposeConfig::new()
    .with_decode_padding_mode(DecodePaddingMode::Indifferent)
    .with_decode_allow_trailing_bits(true);
const B64: GeneralPurpose = GeneralPurpose::new(&alphabet::STANDARD, LENIENT);
const B64_URL: GeneralPurpose = GeneralPurpose::new(&alphabet::URL_SAFE, LENIENT);

pub fn decode_base64_any(text: &str) -> Option<Vec<u8>> {
    let clean: String = text.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    if clean.contains(['-', '_']) {
        B64_URL.decode(clean).ok()
    } else {
        B64.decode(clean).ok()
    }
}

static TOKENS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)(?:(?:https?|mega|moz-extension|chrome-extension)(?:://|%3a%2f%2f)|(?:www\.)?mega(?:\.nz|\.co\.nz|\.app)(?:/|%2f))[^\s<>"'()\[\]{},;]+|([a-z0-9+/_-]{52,}={0,2})"#,
    )
    .unwrap()
});
static FILE_LINK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^https://mega\.nz/(?:file/([\w-]{8})#|#!([\w-]{8})!)([\w-]{43})=?$").unwrap()
});
static FOLDER_LINK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^https://mega\.nz/(?:folder/([\w-]{8})#([\w-]{22})(?:/(file|folder)/([\w-]{8}))?|#F!([\w-]{8})(?:@([\w-]{8}))?!([\w-]{22})(?:[!?]([\w-]{8}))?|#F\*([\w-]{8})!([\w-]{8})!([\w-]{22}))$",
    )
    .unwrap()
});
/// MegaBasterd 8's saved reference to one file inside a shared folder.
static LEGACY_NODE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^https://mega\.nz/#N!([\w-]{8})!([\w-]{43})=?###n=([\w-]{8})$").unwrap()
});
static MEGACRYPTER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^![\w-]{16,}![a-fA-F0-9]{8}$").unwrap());

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MegaLink {
    File {
        handle: String,
        key_b64: String,
    },
    Folder {
        handle: String,
        key_b64: String,
        /// One file or subfolder picked out of the shared folder.
        selected: Option<Selected>,
    },
    /// A file inside a shared folder whose own key is known but not the folder's.
    FolderFile {
        handle: String,
        key_b64: String,
        folder: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Selected {
    File(String),
    Folder(String),
}

pub fn parse_mega_link(raw: &str) -> Result<MegaLink, String> {
    let link = canonical(raw.trim(), true)
        .ok_or_else(|| "This is not a complete MEGA file or folder link".to_string())?;
    let get = |c: &regex::Captures, i: usize| c.get(i).map(|m| m.as_str().to_string());
    if let Some(c) = FILE_LINK.captures(&link) {
        return Ok(MegaLink::File {
            handle: get(&c, 1).or_else(|| get(&c, 2)).unwrap(),
            key_b64: get(&c, 3).unwrap(),
        });
    }
    if let Some(c) = LEGACY_NODE.captures(&link) {
        return Ok(MegaLink::FolderFile {
            handle: get(&c, 1).unwrap(),
            key_b64: get(&c, 2).unwrap(),
            folder: get(&c, 3).unwrap(),
        });
    }
    if let Some(c) = FOLDER_LINK.captures(&link) {
        let (handle, key_b64, selected) = if let Some(handle) = get(&c, 1) {
            let selected = get(&c, 4).map(|h| match c.get(3).unwrap().as_str() {
                "file" => Selected::File(h),
                _ => Selected::Folder(h),
            });
            (handle, get(&c, 2).unwrap(), selected)
        } else if let Some(handle) = get(&c, 5) {
            let selected = get(&c, 6).or_else(|| get(&c, 8)).map(Selected::Folder);
            (handle, get(&c, 7).unwrap(), selected)
        } else {
            let selected = get(&c, 9).map(Selected::File);
            (get(&c, 10).unwrap(), get(&c, 11).unwrap(), selected)
        };
        return Ok(MegaLink::Folder {
            handle,
            key_b64,
            selected,
        });
    }
    Err("This is not a complete MEGA file or folder link".into())
}

pub fn is_megacrypter_link(raw: &str) -> bool {
    let Ok(url) = url::Url::parse(raw.trim()) else {
        return false;
    };
    let Some(host) = url.host_str() else {
        return false;
    };
    if !matches!(url.scheme(), "http" | "https") || is_mega_host(host) || !host.contains('.') {
        return false;
    }
    let tail = format!("{}{}", url.path(), url.fragment().unwrap_or("")).replace('/', "");
    MEGACRYPTER.is_match(&tail)
}

fn is_mega_host(host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    matches!(
        host.strip_prefix("www.").unwrap_or(&host),
        "mega.nz" | "mega.co.nz" | "mega.app"
    )
}

fn unescape(text: &str) -> String {
    percent_encoding::percent_decode_str(text)
        .decode_utf8_lossy()
        .into_owned()
}

/// `mega://enc?...` and `mega://fenc2?...` links made by MegaDownloader.
fn megadownloader(text: &str) -> Option<String> {
    static SCHEME: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)^mega://(f?)enc(2?)\?([\w-]+={0,2})$").unwrap());
    const KEY1: [u8; 32] = *b"k1o6Al-1kz?!z05yXXXXXXXXXXXXXXXX";
    const KEY2: [u8; 32] = [
        0xED, 0x1F, 0x4C, 0x20, 0x0B, 0x35, 0x13, 0x98, 0x06, 0xB2, 0x60, 0x56, 0x3B, 0x3D, 0x38,
        0x76, 0xF0, 0x11, 0xB4, 0x75, 0x0F, 0x3A, 0x1A, 0x4A, 0x5E, 0xFD, 0x0B, 0xBE, 0x67, 0x55,
        0x4B, 0x44,
    ];
    const IV: [u8; 16] = [
        0x79, 0xF1, 0x0A, 0x01, 0x84, 0x4A, 0x0B, 0x27, 0xFF, 0x5B, 0x2D, 0x4E, 0x0E, 0xD3, 0x16,
        0x3E,
    ];
    let c = SCHEME.captures(text)?;
    let folder = !c[1].is_empty();
    let key = if c[2].is_empty() { KEY1 } else { KEY2 };
    let mut data = B64_URL.decode(&c[3]).ok()?;
    let plain = cbc::Decryptor::<aes::Aes256>::new(&key.into(), &IV.into())
        .decrypt_padded_mut::<aes::cipher::block_padding::NoPadding>(&mut data)
        .ok()?;
    let body = std::str::from_utf8(plain)
        .ok()?
        .trim_matches(|c: char| c as u32 <= 32);
    let body = if folder {
        body.strip_prefix('F').unwrap_or(body)
    } else {
        body
    };
    body.starts_with('!').then(|| {
        let kind = if folder { "#F" } else { "#" };
        format!("https://mega.nz/{kind}{body}")
    })
}

fn mega_path(path: &str) -> String {
    let path = path.trim_start_matches('/').trim_start_matches('#');
    let path = path.trim_start_matches('/');
    let legacy = ["!", "F!", "f!", "F*", "N!"]
        .iter()
        .any(|p| path.starts_with(p));
    match path.strip_prefix("f!") {
        Some(rest) => format!("https://mega.nz/#F!{rest}"),
        None if legacy => format!("https://mega.nz/#{path}"),
        None => format!("https://mega.nz/{path}"),
    }
}

/// Rewrites a candidate to `https://mega.nz/...` or returns a MegaCrypter link unchanged.
/// `None` when it is neither.
fn canonical(text: &str, direct: bool) -> Option<String> {
    if text.is_empty() || text.len() > MAX_LINK {
        return None;
    }
    let lower = text.to_ascii_lowercase();
    let link = if let Some(body) = lower.strip_prefix("mega://") {
        if body.starts_with("enc") || body.starts_with("fenc") {
            megadownloader(text)?
        } else {
            mega_path(&text[7..])
        }
    } else if lower.starts_with("moz-extension://") || lower.starts_with("chrome-extension://") {
        mega_path(text.split_once('#')?.1)
    } else {
        let (scheme, rest) = match lower.find("://") {
            Some(i) => (&lower[..i], &text[i + 3..]),
            None => ("https", text),
        };
        if !matches!(scheme, "http" | "https") {
            return None;
        }
        let (host, path) = rest.split_once('/')?;
        if is_mega_host(host) {
            format!("https://mega.nz/{path}")
        } else {
            return (direct && is_megacrypter_link(text)).then(|| text.to_string());
        }
    };
    let link = link.replace("=###n=", "###n=");
    (FILE_LINK.is_match(&link) || FOLDER_LINK.is_match(&link) || LEGACY_NODE.is_match(&link))
        .then_some(link)
}

/// Every distinct link in `text`, in order.
pub fn extract_links(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    if text.len() <= MAX_TEXT {
        scan(text, 0, &mut out);
    }
    out
}

fn scan(text: &str, depth: usize, out: &mut Vec<String>) {
    const TARGETS: [&str; 11] = [
        "url",
        "link",
        "target",
        "destination",
        "redirect",
        "redirect_uri",
        "dest",
        "to",
        "q",
        "u",
        "r",
    ];
    let mut add = |link: Option<String>| {
        if let Some(l) = link {
            if !out.contains(&l) {
                out.push(l);
            }
        }
    };
    let mut nested = Vec::new();
    for c in TOKENS.captures_iter(text) {
        let whole = c.get(0).unwrap();
        // A match in the middle of a longer word is part of something else.
        let before = text[..whole.start()].chars().next_back();
        if before.is_some_and(|b| b.is_alphanumeric() || "._@/%+-".contains(b)) {
            continue;
        }
        if let Some(chunk) = c.get(1) {
            if depth < MAX_DEPTH {
                if let Some(plain) = decode_base64_any(chunk.as_str())
                    .and_then(|b| String::from_utf8(b).ok())
                    .filter(|s| !s.contains('\0'))
                {
                    nested.push(plain);
                }
            }
            continue;
        }
        let raw = whole.as_str().trim_end_matches(['.', ':']);
        let is_http = raw.len() > 8 && raw[..4].eq_ignore_ascii_case("http");
        if depth == 0 && is_http && raw.contains('?') {
            if let Ok(wrapper) = url::Url::parse(raw) {
                if let Some(query) = wrapper.query() {
                    for pair in query.split('&') {
                        let Some((name, value)) = pair.split_once('=') else {
                            continue;
                        };
                        if !TARGETS.contains(&name.to_ascii_lowercase().as_str()) {
                            continue;
                        }
                        let mut value = unescape(value);
                        if let (false, Some(f)) = (value.contains('#'), wrapper.fragment()) {
                            value = format!("{value}#{f}");
                        }
                        add(canonical(&value, false));
                    }
                    continue;
                }
            }
        }
        add(canonical(&unescape(raw), depth == 0));
    }
    for text in nested {
        scan(&text, depth + 1, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};

    const KEY: &str = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQ";
    const FKEY: &str = "abcdefghijklmnopqrstuv";

    fn file() -> String {
        format!("https://mega.nz/file/AbCd1234#{KEY}")
    }

    #[test]
    fn parses_every_mega_link_form() {
        let want = MegaLink::File {
            handle: "AbCd1234".into(),
            key_b64: KEY.into(),
        };
        for link in [
            file(),
            format!("https://mega.nz/#!AbCd1234!{KEY}"),
            format!("http://www.mega.co.nz/#!AbCd1234!{KEY}"),
            format!("https://mega.app/file/AbCd1234#{KEY}"),
            format!("mega://#!AbCd1234!{KEY}"),
            format!("chrome-extension://bigefpfhnfcobdlfbedofhhaibnlghod/mega/secure.html#!AbCd1234!{KEY}"),
        ] {
            assert_eq!(parse_mega_link(&link).as_ref(), Ok(&want), "{link}");
        }

        let folder = |selected| MegaLink::Folder {
            handle: "Fold1234".into(),
            key_b64: FKEY.into(),
            selected,
        };
        for (link, selected) in [
            (format!("https://mega.nz/folder/Fold1234#{FKEY}"), None),
            (
                format!("https://mega.nz/folder/Fold1234#{FKEY}/file/File1234"),
                Some(Selected::File("File1234".into())),
            ),
            (
                format!("https://mega.nz/folder/Fold1234#{FKEY}/folder/Sub12345"),
                Some(Selected::Folder("Sub12345".into())),
            ),
            (format!("https://mega.nz/#F!Fold1234!{FKEY}"), None),
            (
                format!("https://mega.nz/#F!Fold1234!{FKEY}!Sub12345"),
                Some(Selected::Folder("Sub12345".into())),
            ),
            (
                format!("https://mega.nz/#F!Fold1234@Sub12345!{FKEY}"),
                Some(Selected::Folder("Sub12345".into())),
            ),
            (
                format!("https://mega.nz/#F*File1234!Fold1234!{FKEY}"),
                Some(Selected::File("File1234".into())),
            ),
        ] {
            assert_eq!(parse_mega_link(&link), Ok(folder(selected)), "{link}");
        }

        assert_eq!(
            parse_mega_link(&format!("https://mega.nz/#N!File1234!{KEY}=###n=Fold1234")),
            Ok(MegaLink::FolderFile {
                handle: "File1234".into(),
                key_b64: KEY.into(),
                folder: "Fold1234".into(),
            })
        );
        assert!(parse_mega_link("https://mega.nz/file/AbCd1234#tooShort").is_err());
        assert!(parse_mega_link("https://example.com/file/x").is_err());
    }

    #[test]
    fn finds_links_in_messy_text() {
        let mc = "https://mc.example.com/!abcdefghijklmnop1234!0a1b2c3d";
        let text = format!(
            "Part 1: {}, part 2 (mega.nz/file/ZZZZ1234#{KEY}).\n{mc} and again {}",
            file(),
            file()
        );
        assert_eq!(
            extract_links(&text),
            [
                file(),
                format!("https://mega.nz/file/ZZZZ1234#{KEY}"),
                mc.to_string()
            ]
        );
    }

    #[test]
    fn unwraps_base64_redirects_and_percent_encoding() {
        let once = STANDARD.encode(file());
        let twice = URL_SAFE_NO_PAD.encode(&once);
        assert_eq!(extract_links(&once), [file()]);
        assert_eq!(extract_links(&format!("code: {twice}")), [file()]);

        let encoded: String = url::form_urlencoded::byte_serialize(file().as_bytes()).collect();
        assert_eq!(extract_links(&encoded), [file()]);
        assert_eq!(
            extract_links(&format!("https://out.example.com/go?x=1&url={encoded}")),
            [file()]
        );
        // Other sites wrapped in a redirect are ignored.
        assert!(
            extract_links("https://out.example.com/go?url=https%3A%2F%2Fevil.example").is_empty()
        );
    }

    /// Vectors from MegaBasterd2's own tests.
    #[test]
    fn decodes_megadownloader_links() {
        let enc = "mega://enc?8cLUgT4DDjKwURYf_yfCVuouhx7pIm8yw3u-9jOB-3whkguSr-0e3rtrcl1-cf2u6nNqFFJ3N1wEOJFRTlqvrQ";
        let enc2 = "mega://enc2?OmOabuzRoZMihYYPiJt6W8AVpcSQC0bUzLc8gPyCZon2aWkF5vx7W-A8u2x7-9Hu_YfOxxWpvebvv0MqG2EJ5w";
        let fenc = "mega://fenc?8cLUgT4DDjKwURYf_yfCVuouhx7pIm8yw3u-9jOB-3w";
        let fenc2 = "mega://fenc2?OmOabuzRoZMihYYPiJt6Ww5bRsH5w1iMN4nSYm1BIhg";
        assert_eq!(
            extract_links(&format!("{enc} {enc2}\n{fenc} {fenc2} {enc}")),
            [
                "https://mega.nz/#!AbCdEfgh!AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
                "https://mega.nz/#!12345678!BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBA",
                "https://mega.nz/#F!AbCdEfgh!AAAAAAAAAAAAAAAAAAAAAA",
                "https://mega.nz/#F!12345678!BBBBBBBBBBBBBBBBBBBBBA",
            ]
        );
        assert!(extract_links("mega://enc?broken mega://enc3?invalid mega://enc?%%%").is_empty());
        assert!(extract_links(&enc.replace("enc?", "fenc?")).is_empty());
    }

    #[test]
    fn megacrypter_needs_its_real_shape() {
        assert!(is_megacrypter_link(
            "https://mc.example.com/!abcdefghijklmnop!0a1b2c3d"
        ));
        assert!(!is_megacrypter_link("https://example.com/!short"));
        assert!(!is_megacrypter_link(&file()));
    }
}
