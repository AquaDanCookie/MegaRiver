//! Reads proxy lines and list links in every format MegaBasterd2 accepts.

use crate::config::ProxyProtocolHint;
use crate::mega::links::decode_base64_any;
use percent_encoding::{percent_encode, AsciiSet, NON_ALPHANUMERIC};

const USERINFO: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'_').remove(b'.');

fn scheme_of(name: &str) -> Option<&'static str> {
    Some(match name.to_ascii_lowercase().as_str() {
        "http" => "http",
        "https" => "https",
        // Names are resolved by the proxy, so DNS queries don't leak around it.
        "socks" | "socks5" | "socks5h" => "socks5h",
        "socks4" => "socks4",
        "socks4a" => "socks4a",
        _ => return None,
    })
}

/// `host:port` or `[ipv6]:port`, checked and lowercased.
fn authority(text: &str) -> Option<String> {
    let (host, port) = text.trim_end_matches('/').rsplit_once(':')?;
    let port: u16 = port.parse().ok().filter(|p| *p > 0)?;
    if let Some(v6) = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
        let addr: std::net::Ipv6Addr = v6.parse().ok()?;
        return Some(format!("[{addr}]:{port}"));
    }
    let ok = !host.is_empty()
        && host.len() <= 253
        && !host.starts_with(['.', '-'])
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-');
    ok.then(|| format!("{}:{port}", host.to_ascii_lowercase()))
}

fn build(scheme: &str, address: &str, user: &str, password: &str) -> Option<String> {
    // SOCKS4 carries a user id but has no password field.
    if user.is_empty() || (scheme.starts_with("socks4") && !password.is_empty()) {
        return None;
    }
    let enc = |s: &str| percent_encode(s.as_bytes(), USERINFO).to_string();
    Some(format!(
        "{scheme}://{}:{}@{address}",
        enc(user),
        enc(password)
    ))
}

/// Normalizes one proxy line to a URL, or `None` if it isn't one. Accepted forms, each with
/// an optional `scheme://` or `*` (SOCKS5) in front:
/// `host:port`, `host:port:user:password`, `user:password@host:port` and
/// `host:port@base64user:base64password`.
pub fn normalize_proxy_url_with_scheme(raw: &str, default_scheme: &str) -> Option<String> {
    let line = raw.trim();
    if line.is_empty() || line.starts_with('#') || is_remote_list_url(line) {
        return None;
    }
    let (scheme, body, explicit) = if let Some(rest) = line.strip_prefix('*') {
        ("socks5h", rest.trim(), false)
    } else if let Some((name, rest)) = line.split_once("://") {
        (scheme_of(name)?, rest, true)
    } else {
        (scheme_of(default_scheme)?, line, false)
    };
    if let Some(address) = authority(body) {
        return Some(format!("{scheme}://{address}"));
    }

    // host:port:user:password. The first two fields must look like an address.
    let host_end = if body.starts_with('[') {
        body.find(']')? + 1
    } else {
        body.find(':').unwrap_or(0)
    };
    let suffix = body
        .get(host_end + 1..)
        .and_then(|rest| rest.find(':'))
        .map(|i| host_end + 1 + i)
        .and_then(|end| Some((authority(&body[..end])?, body[end + 1..].split_once(':')?)));
    let prefix = body
        .rsplit_once('@')
        .and_then(|(login, address)| Some((authority(address)?, login)));
    match (suffix, prefix) {
        // Both ends could be the destination: guessing could leak credentials.
        (Some(_), Some((_, login))) if login.contains(':') => None,
        (Some((address, (user, password))), _) => build(scheme, &address, user, password),
        (None, Some((address, login))) => {
            let (user, password) = login.split_once(':').unwrap_or((login, ""));
            if explicit {
                let decode = |s: &str| {
                    percent_encoding::percent_decode_str(s)
                        .decode_utf8()
                        .ok()
                        .map(|s| s.into_owned())
                };
                return build(scheme, &address, &decode(user)?, &decode(password)?);
            }
            build(scheme, &address, user, password)
        }
        (None, None) => {
            let (address, encoded) = body.split_once('@')?;
            let (user, password) = encoded.split_once(':')?;
            let decode = |s: &str| String::from_utf8(decode_base64_any(s)?).ok();
            build(
                scheme,
                &authority(address)?,
                &decode(user)?,
                &decode(password)?,
            )
        }
    }
}

/// The proxy's address without its credentials, for display, logs and exports.
pub fn display_url(url: &str) -> String {
    match (url.split_once("://"), url.rsplit_once('@')) {
        (Some((scheme, _)), Some((_, address))) => format!("{scheme}://{address}"),
        _ => url.to_string(),
    }
}

pub fn is_remote_list_url(line: &str) -> bool {
    let line = line.trim();
    let web = line.starts_with("http://") || line.starts_with("https://");
    // A proxy address ends at its port; a list URL continues with a path.
    web && url::Url::parse(line).is_ok_and(|u| {
        !u.host_str().unwrap_or("").is_empty() && (u.path().len() > 1 || u.query().is_some())
    })
}

/// A list link with an optional protocol in front, such as `socks5h https://…/list.txt`.
pub fn parse_list_line(line: &str) -> Option<(String, ProxyProtocolHint)> {
    let line = line.trim();
    let line = line.strip_prefix("#PROXY_LIST_URL").unwrap_or(line).trim();
    let (hint, url) = match line.split_once(char::is_whitespace) {
        Some((name, url)) => (
            match scheme_of(name)? {
                "http" => ProxyProtocolHint::Http,
                "https" => ProxyProtocolHint::Https,
                "socks4" => ProxyProtocolHint::Socks4,
                "socks4a" => ProxyProtocolHint::Socks4a,
                _ => ProxyProtocolHint::Socks5,
            },
            url.trim(),
        ),
        None => (ProxyProtocolHint::Auto, line),
    };
    is_remote_list_url(url).then(|| (to_raw_list_url(url), hint))
}

/// The protocol for bare `host:port` entries in a list: the chosen one, or on Auto the one
/// its file name suggests (`socks5.txt`).
pub fn list_scheme(url: &str, hint: ProxyProtocolHint) -> &'static str {
    match hint {
        ProxyProtocolHint::Http => "http",
        ProxyProtocolHint::Https => "https",
        ProxyProtocolHint::Socks4 => "socks4",
        ProxyProtocolHint::Socks4a => "socks4a",
        ProxyProtocolHint::Socks5 => "socks5h",
        ProxyProtocolHint::Auto => {
            let lower = url.to_ascii_lowercase();
            let file = lower.rsplit('/').next().unwrap_or(&lower);
            if lower.contains("socks5") {
                "socks5h"
            } else if lower.contains("socks4") {
                "socks4"
            } else if lower.contains("socks") && !file.starts_with("http") {
                "socks5h"
            } else {
                "http"
            }
        }
    }
}

/// GitHub "blob" links (what you get copying the address bar on a file page) return the
/// HTML page that displays the file, which contains no proxies. Rewrites them to the raw
/// file; any other URL is returned trimmed.
pub fn to_raw_list_url(url: &str) -> String {
    let trimmed = url.trim();
    if let Ok(parsed) = url::Url::parse(trimmed) {
        if matches!(parsed.host_str(), Some("github.com" | "www.github.com")) {
            let segs: Vec<&str> = parsed.path().trim_start_matches('/').split('/').collect();
            if segs.len() >= 5 && matches!(segs[2], "blob" | "raw") {
                return format!(
                    "https://raw.githubusercontent.com/{}/{}/{}",
                    segs[0],
                    segs[1],
                    segs[3..].join("/")
                );
            }
        }
    }
    trimmed.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn norm(s: &str) -> Option<String> {
        normalize_proxy_url_with_scheme(s, "http")
    }

    #[test]
    fn reads_every_line_format() {
        for (line, want) in [
            ("192.168.1.5:8080", "http://192.168.1.5:8080"),
            ("192.168.1.5:8080\r", "http://192.168.1.5:8080"),
            ("https://Proxy.Example:443/", "https://proxy.example:443"),
            ("socks5://127.0.0.1:1080", "socks5h://127.0.0.1:1080"),
            ("socks://127.0.0.1:1080", "socks5h://127.0.0.1:1080"),
            ("*127.0.0.1:1080", "socks5h://127.0.0.1:1080"),
            ("socks4://127.0.0.1:1080", "socks4://127.0.0.1:1080"),
            ("socks4a://127.0.0.1:1080", "socks4a://127.0.0.1:1080"),
            ("[::1]:3128", "http://[::1]:3128"),
            (
                "10.0.0.2:3128:alice:s3cr3t",
                "http://alice:s3cr3t@10.0.0.2:3128",
            ),
            (
                "10.0.0.2:3128:al:p@ss:w",
                "http://al:p%40ss%3Aw@10.0.0.2:3128",
            ),
            (
                "alice:s3cr3t@10.0.0.2:3128",
                "http://alice:s3cr3t@10.0.0.2:3128",
            ),
            (
                "http://alice:s%40t@10.0.0.2:3128",
                "http://alice:s%40t@10.0.0.2:3128",
            ),
            (
                "10.0.0.2:3128@YWxpY2U=:czNjcjN0",
                "http://alice:s3cr3t@10.0.0.2:3128",
            ),
            (
                "socks4://10.0.0.2:1080@dXNlcg==:",
                "socks4://user:@10.0.0.2:1080",
            ),
        ] {
            assert_eq!(norm(line).as_deref(), Some(want), "{line}");
        }
        for bad in [
            "",
            "# comment",
            "nonsense",
            "10.0.0.1:0",
            "10.0.0.1:99999",
            "ftp://10.0.0.1:21",
            "socks4://10.0.0.2:1080:user:pass",
            "10.0.0.1:80:x:y@10.0.0.2:81",
            "https://raw.githubusercontent.com/o/r/main/socks5.txt",
        ] {
            assert_eq!(norm(bad), None, "{bad}");
        }
        assert_eq!(
            normalize_proxy_url_with_scheme("88.204.19.8:7080", "socks5h").as_deref(),
            Some("socks5h://88.204.19.8:7080")
        );
        assert_eq!(
            display_url("http://alice:s3cr3t@10.0.0.2:3128"),
            "http://10.0.0.2:3128"
        );
    }

    #[test]
    fn list_links_carry_an_optional_protocol() {
        assert_eq!(
            parse_list_line("socks5h https://example.org/list.txt"),
            Some((
                "https://example.org/list.txt".into(),
                ProxyProtocolHint::Socks5
            ))
        );
        assert_eq!(
            parse_list_line("#PROXY_LIST_URL https://github.com/o/r/blob/main/http.txt"),
            Some((
                "https://raw.githubusercontent.com/o/r/main/http.txt".into(),
                ProxyProtocolHint::Auto
            ))
        );
        assert_eq!(parse_list_line("http://10.0.0.1:8080"), None);
        assert_eq!(
            list_scheme(
                "https://x/SOCKS-List/master/socks4.txt",
                ProxyProtocolHint::Auto
            ),
            "socks4"
        );
        assert_eq!(
            list_scheme(
                "https://x/SOCKS-List/master/http.txt",
                ProxyProtocolHint::Auto
            ),
            "http"
        );
        assert_eq!(
            list_scheme("https://x/socks4.txt", ProxyProtocolHint::Socks5),
            "socks5h"
        );
    }
}
