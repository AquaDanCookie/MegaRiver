//! Imports accounts from the older Java program MegaDoctor. Its files are serialized Java
//! collections, optionally encrypted with a master password. Only the few classes those
//! files contain are understood, and nothing in them is ever executed.

use aes::cipher::{BlockDecryptMut, KeyInit};
use std::collections::HashSet;
use std::path::Path;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct DoctorProfile {
    pub accounts: Vec<(String, String)>,
    pub excluded: Vec<String>,
}

pub const PASSWORD_NEEDED: &str = "This MegaDoctor profile needs its master password";

#[derive(Clone)]
struct Class {
    name: String,
    /// Field type codes, in stream order.
    fields: Vec<u8>,
    has_data: bool,
    parent: Option<usize>,
}

#[derive(Clone)]
enum Item {
    Class(usize),
    Text(String),
    Object,
}

#[derive(Clone, PartialEq)]
enum Val {
    Null,
    Text(String),
    Other,
}

struct Reader<'a> {
    data: &'a [u8],
    items: Vec<Item>,
    classes: Vec<Class>,
    depth: usize,
}

type Res<T> = Result<T, ()>;

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Res<&'a [u8]> {
        let (a, b) = self.data.split_at_checked(n).ok_or(())?;
        self.data = b;
        Ok(a)
    }

    fn u8(&mut self) -> Res<u8> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Res<usize> {
        Ok(u16::from_be_bytes(self.take(2)?.try_into().unwrap()) as usize)
    }

    fn u32(&mut self) -> Res<usize> {
        Ok(u32::from_be_bytes(self.take(4)?.try_into().unwrap()) as usize)
    }

    /// Java's modified UTF-8: surrogate pairs are stored as two 3-byte characters.
    fn text(&mut self) -> Res<String> {
        let len = self.u16()?;
        let raw = self.take(len)?;
        let mut units = Vec::with_capacity(len);
        let mut i = 0;
        while i < raw.len() {
            let c = raw[i] as u16;
            let next = |k: usize| raw.get(i + k).map(|b| (b & 0x3F) as u16).ok_or(());
            let (unit, step) = match c {
                0x01..=0x7F => (c, 1),
                0xC0..=0xDF => ((c & 0x1F) << 6 | next(1)?, 2),
                0xE0..=0xEF => ((c & 0x0F) << 12 | next(1)? << 6 | next(2)?, 3),
                _ => return Err(()),
            };
            units.push(unit);
            i += step;
        }
        String::from_utf16(&units).map_err(|_| ())
    }

    fn back_reference(&mut self) -> Res<Item> {
        let n = self.u32()?.checked_sub(0x7E_0000).ok_or(())?;
        self.items.get(n).cloned().ok_or(())
    }

    fn class(&mut self) -> Res<Option<usize>> {
        match self.u8()? {
            0x70 => Ok(None),
            0x71 => match self.back_reference()? {
                Item::Class(c) => Ok(Some(c)),
                _ => Err(()),
            },
            0x72 => {
                let name = self.text()?;
                let known = ["java.lang.", "java.util.concurrent.", "[Ljava."];
                if self.classes.len() >= 64 || !known.iter().any(|k| name.starts_with(k)) {
                    return Err(());
                }
                self.take(8)?;
                let id = self.classes.len();
                self.items.push(Item::Class(id));
                let flags = self.u8()?;
                if flags != 2 && flags != 3 {
                    return Err(());
                }
                self.classes.push(Class {
                    name,
                    fields: Vec::new(),
                    has_data: flags == 3,
                    parent: None,
                });
                for _ in 0..self.u16()? {
                    let kind = self.u8()?;
                    self.text()?;
                    if matches!(kind, b'L' | b'[') {
                        self.value()?;
                    }
                    self.classes[id].fields.push(kind);
                }
                if self.u8()? != 0x78 {
                    return Err(());
                }
                self.classes[id].parent = self.class()?;
                Ok(Some(id))
            }
            _ => Err(()),
        }
    }

    /// Reads an object's fields, base class first, and returns what its custom data holds.
    fn fields(&mut self, class: usize) -> Res<Vec<Val>> {
        let c = self.classes[class].clone();
        let mut out = match c.parent {
            Some(p) => self.fields(p)?,
            None => Vec::new(),
        };
        for f in c.fields {
            match f {
                b'L' | b'[' => {
                    self.value()?;
                }
                b'J' | b'D' => {
                    self.take(8)?;
                }
                b'I' | b'F' => {
                    self.take(4)?;
                }
                b'S' | b'C' => {
                    self.take(2)?;
                }
                b'Z' | b'B' => {
                    self.take(1)?;
                }
                _ => return Err(()),
            }
        }
        if c.has_data {
            while self.data.first() != Some(&0x78) {
                out.push(self.value()?);
                if out.len() > 1_000_000 {
                    return Err(());
                }
            }
            self.take(1)?;
        }
        Ok(out)
    }

    fn value(&mut self) -> Res<Val> {
        self.depth += 1;
        if self.depth > 32 {
            return Err(());
        }
        let v = self.value_inner().map(|(v, _)| v);
        self.depth -= 1;
        v
    }

    fn value_inner(&mut self) -> Res<(Val, Vec<Val>)> {
        let plain = |v| Ok((v, Vec::new()));
        match self.u8()? {
            0x70 => plain(Val::Null),
            0x71 => match self.back_reference()? {
                Item::Text(t) => plain(Val::Text(t)),
                _ => plain(Val::Other),
            },
            0x74 => {
                let t = self.text()?;
                self.items.push(Item::Text(t.clone()));
                plain(Val::Text(t))
            }
            tag @ (0x73 | 0x75) => {
                let class = self.class()?.ok_or(())?;
                self.items.push(Item::Object);
                if tag == 0x75 {
                    let n = self.u32()?;
                    if n > 4096 || !self.classes[class].name.starts_with('[') {
                        return Err(());
                    }
                    for _ in 0..n {
                        self.value()?;
                    }
                    return plain(Val::Other);
                }
                Ok((Val::Other, self.fields(class)?))
            }
            _ => Err(()),
        }
    }

    /// The elements a serialized collection wrote, up to its closing null.
    fn collection(data: &'a [u8]) -> Res<Vec<Val>> {
        let mut r = Reader {
            data: data.strip_prefix(&[0xAC, 0xED, 0x00, 0x05]).ok_or(())?,
            items: Vec::new(),
            classes: Vec::new(),
            depth: 0,
        };
        let (_, values) = r.value_inner()?;
        if !r.data.is_empty() {
            return Err(());
        }
        Ok(values)
    }
}

fn open_file(path: &Path, password: Option<&str>) -> Result<Option<Vec<u8>>, String> {
    let Ok(mut raw) = std::fs::read(path) else {
        return Ok(None);
    };
    if raw.starts_with(&[0xAC, 0xED]) {
        return Ok(Some(raw));
    }
    let password = password.filter(|p| !p.is_empty()).ok_or(PASSWORD_NEEDED)?;
    let salt = crate::mega::links::decode_base64_any("megadoctor").unwrap_or_default();
    let mut key = [0u8; 32];
    pbkdf2::pbkdf2_hmac::<sha2::Sha256>(password.as_bytes(), &salt, 65_536, &mut key);
    let plain = ecb_open(&key, &mut raw).ok_or("Wrong MegaDoctor master password")?;
    if !plain.starts_with(&[0xAC, 0xED]) {
        return Err("Wrong MegaDoctor master password".into());
    }
    Ok(Some(plain))
}

fn ecb_open(key: &[u8; 32], data: &mut [u8]) -> Option<Vec<u8>> {
    if data.is_empty() || data.len() % 16 != 0 {
        return None;
    }
    let mut cipher = aes::Aes256Dec::new(key.into());
    for block in data.chunks_exact_mut(16) {
        cipher.decrypt_block_mut(block.into());
    }
    let pad = *data.last()? as usize;
    let body = data.len().checked_sub(pad)?;
    let padded = (1..=16).contains(&pad) && data[body..].iter().all(|b| *b as usize == pad);
    padded.then(|| data[..body].to_vec())
}

/// Reads `megadoctor_accounts` and `megadoctor_excluded_accounts` from a folder.
pub fn read(dir: &Path, password: Option<&str>) -> Result<DoctorProfile, String> {
    let damaged = |_| "The MegaDoctor files are damaged or from an unknown version".to_string();
    let raw = open_file(&dir.join("megadoctor_accounts"), password)?
        .ok_or("This folder has no megadoctor_accounts file")?;
    let mut out = DoctorProfile::default();
    let mut seen = HashSet::new();
    for pair in Reader::collection(&raw).map_err(damaged)?.chunks_exact(2) {
        if let [Val::Text(email), Val::Text(secret)] = pair {
            let email = email.trim().to_lowercase();
            let ok = super::accounts::valid_email(&email) && !secret.is_empty();
            if ok && seen.insert(email.clone()) {
                out.accounts.push((email, secret.clone()));
            }
        }
    }
    if let Some(raw) = open_file(&dir.join("megadoctor_excluded_accounts"), password)? {
        for v in Reader::collection(&raw).map_err(damaged)? {
            if let Val::Text(email) = v {
                out.excluded.push(email.trim().to_lowercase());
            }
        }
    }
    if out.accounts.is_empty() {
        return Err("No accounts were found in this MegaDoctor profile".into());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine;

    // Written by a real Java runtime: a ConcurrentHashMap with three entries, a
    // ConcurrentLinkedQueue, and the map again encrypted with the password "master".
    const ACCOUNTS: &str = concat!(
        "rO0ABXNyACZqYXZhLnV0aWwuY29uY3VycmVudC5Db25jdXJyZW50SGFzaE1hcGSZ3hKdhyk9AwADSQALc2VnbWVu",
        "dE1hc2tJAAxzZWdtZW50U2hpZnRbAAhzZWdtZW50c3QAMVtMamF2YS91dGlsL2NvbmN1cnJlbnQvQ29uY3VycmVu",
        "dEhhc2hNYXAkU2VnbWVudDt4cAAAAA8AAAAcdXIAMVtMamF2YS51dGlsLmNvbmN1cnJlbnQuQ29uY3VycmVudEhh",
        "c2hNYXAkU2VnbWVudDtSdz9BMps5dAIAAHhwAAAAEHNyAC5qYXZhLnV0aWwuY29uY3VycmVudC5Db25jdXJyZW50",
        "SGFzaE1hcCRTZWdtZW50HzZMkFiTKT0CAAFGAApsb2FkRmFjdG9yeHIAKGphdmEudXRpbC5jb25jdXJyZW50Lmxv",
        "Y2tzLlJlZW50cmFudExvY2tmVagsLMhq6wIAAUwABHN5bmN0AC9MamF2YS91dGlsL2NvbmN1cnJlbnQvbG9ja3Mv",
        "UmVlbnRyYW50TG9jayRTeW5jO3hwc3IANGphdmEudXRpbC5jb25jdXJyZW50LmxvY2tzLlJlZW50cmFudExvY2sk",
        "Tm9uZmFpclN5bmNliDLnU3u/CwIAAHhyAC1qYXZhLnV0aWwuY29uY3VycmVudC5sb2Nrcy5SZWVudHJhbnRMb2Nr",
        "JFN5bmO4HqKUqkRafAIAAHhyADVqYXZhLnV0aWwuY29uY3VycmVudC5sb2Nrcy5BYnN0cmFjdFF1ZXVlZFN5bmNo",
        "cm9uaXplcmZVqEN1P1LjAgABSQAFc3RhdGV4cgA2amF2YS51dGlsLmNvbmN1cnJlbnQubG9ja3MuQWJzdHJhY3RP",
        "d25hYmxlU3luY2hyb25pemVyM9+vua1tb6kCAAB4cAAAAAA/QAAAc3EAfgAFc3EAfgAJAAAAAD9AAABzcQB+AAVz",
        "cQB+AAkAAAAAP0AAAHNxAH4ABXNxAH4ACQAAAAA/QAAAc3EAfgAFc3EAfgAJAAAAAD9AAABzcQB+AAVzcQB+AAkA",
        "AAAAP0AAAHNxAH4ABXNxAH4ACQAAAAA/QAAAc3EAfgAFc3EAfgAJAAAAAD9AAABzcQB+AAVzcQB+AAkAAAAAP0AA",
        "AHNxAH4ABXNxAH4ACQAAAAA/QAAAc3EAfgAFc3EAfgAJAAAAAD9AAABzcQB+AAVzcQB+AAkAAAAAP0AAAHNxAH4A",
        "BXNxAH4ACQAAAAA/QAAAc3EAfgAFc3EAfgAJAAAAAD9AAABzcQB+AAVzcQB+AAkAAAAAP0AAAHNxAH4ABXNxAH4A",
        "CQAAAAA/QAAAdAAGYnJva2VudAABeXQAD3R3b0BleGFtcGxlLm9yZ3QAAXh0AA9PbmVARXhhbXBsZS5jb210ABJw",
        "YSNzcyB3w7ZyZCDtoL3tuIBwcHg=",
    );
    const EXCLUDED: &str = concat!(
        "rO0ABXNyACpqYXZhLnV0aWwuY29uY3VycmVudC5Db25jdXJyZW50TGlua2VkUXVldWUCuvsqZkxwjAMAAHhwdAAP",
        "dHdvQGV4YW1wbGUub3JncHg=",
    );
    const ENCRYPTED: &str = concat!(
        "ECap+TSk/ammKtU03o+c4Apjc043rr36d2/AjMwr57Sx+qjhajd4vAFY3IB9cGNrMti37yahZmTuzPHWjjnqhgm2",
        "Phbm/57iaZBAMA5MAYSEEYKCxaMbIZCn8AAcSbARBWw9TguaPntQ+6xttniHskCCnY0Ryc5GzyQgiIL8oakPr1Yu",
        "3wryegEh4UsKL38hPThHqbet7T3kfgJ5+ZClkbv8Pn+PxCjA+iKhzxewLpPfdHPcWRNthiT7vib1/wefQmPB5pGi",
        "Xknu5CysKQh+sBT8hrChTWsnA6LhgfDrnCMk5dBnTBJb38FooFjv7GqDiFMavtGDcW588vlICwM6hYVBlUlkBGuL",
        "ep8LU9plNMBAaW6hGX1YQuBLnb7j8/ntLoOziYOj0ZQXxMB6T5yrSMMROEZkoNotPoMoW7M8GITagbpnmofdkC9J",
        "SrdrJdwjsrUV8EriKcU+EIiDs9JIYuoIvezmrODF1ryXbaEz6md51b8QKIKjtkW95BzYaDru6j+BSfEVF3mMgk4p",
        "nSa31z+vSvewHcueEHoWliArt68wSQH6+XydbsvliC8FG8TZKXQSb5EXwpymKB1mJUKpzS+YDXM4Qmh0i2mqSDrI",
        "3+n1ThIcqk2ZFsC+Jh1xp1lwMdJ2m2BKrFiZedWEoykChxXZ43R/E+xn8lF7NNVl+0S/BU1vrQsaZfhUSMHzA161",
        "f4XMstIF51kCK1pvVbGkzUFv3T/7zR99/GIvW+SvmOGTmCtqaLHen+mjcfnFodYP0jg7uTv1C3b7Slctq1D6J5Hf",
        "U0bMV8yjs5hDrQG1LIJ0CRDmyZcFiVkyM64r9q7A3IwuiLstEY8iMGgaXipxBSF8keZNqcRlt/g47x5h1+YN5lbr",
        "T5Dz3PPscvX2BFth6xojIO1RTv7uFWgOCmboh6tZ5h/8AJShVboeLg2f3xAU9wbKeTzct3nd9CRF/5yJsVzlFofF",
        "Lhtuzu9yDXbFEv2HzAFPblxf/g2sjTycxJEK4925J1UL3Zo7NZ5q9CjJRmLvvDvMYw+Uw5QM8AlOThT3Bsp5PNy3",
        "ed30JEX/nImxXOUWh8UuG27O73INdsUS/YfMAU9uXF/+DayNPJzEkQrj3bknVQvdmjs1nmr0KMlGYu+8O8xjD5TD",
        "lAzwCU5OFPcGynk83Ld53fQkRf+cibFc5RaHxS4bbs7vcg12xRL9h8wBT25cX/4NrI08nMSRCuPduSdVC92aOzWe",
        "avQoyUZi77w7zGMPlMOUDPAJTk4U9wbKeTzct3nd9CRF/5yJsVzlFofFLhtuzu9yDXbFEv2HzAFPblxf/g2sjTyc",
        "xJHYhYSa1F0p2jZSyflIEMc2ufcZ0BG+nj3sUDreh1dXMZJHBqvEhh+NLctq/pN0+Ao5Wt+/XN6fIOYFXAas3Lpv",
        "2Hbo1ozr0K9acjFGqlxU2rWZ39QL026CmbreEQnUkNI=",
    );

    #[test]
    fn imports_plain_and_encrypted_profiles() {
        let dir = std::env::temp_dir().join(format!("megariver_doctor_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let put = |name: &str, b64: &str| {
            std::fs::write(dir.join(name), STANDARD.decode(b64).unwrap()).unwrap()
        };
        assert!(read(&dir, None).is_err());
        put("megadoctor_accounts", ACCOUNTS);
        put("megadoctor_excluded_accounts", EXCLUDED);
        let mut found = read(&dir, None).unwrap();
        found.accounts.sort();
        assert_eq!(
            found.accounts,
            [
                (
                    "one@example.com".to_string(),
                    "pa#ss w\u{f6}rd \u{1f600}".to_string()
                ),
                ("two@example.org".to_string(), "x".to_string()),
            ]
        );
        assert_eq!(found.excluded, ["two@example.org"]);

        std::fs::remove_file(dir.join("megadoctor_excluded_accounts")).unwrap();
        put("megadoctor_accounts", ENCRYPTED);
        assert_eq!(read(&dir, None).unwrap_err(), PASSWORD_NEEDED);
        assert!(read(&dir, Some("nope")).unwrap_err().starts_with("Wrong"));
        assert_eq!(read(&dir, Some("master")).unwrap().accounts.len(), 2);

        // Truncated input is refused rather than half read.
        let mut raw = STANDARD.decode(ACCOUNTS).unwrap();
        raw.truncate(raw.len() - 5);
        std::fs::write(dir.join("megadoctor_accounts"), raw).unwrap();
        assert!(read(&dir, None).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
