//! Encrypted storage for everything secret: accounts, sessions, the queue, history and
//! automation commands. Records are sealed with one random key, which lives in the system
//! keyring, in a private file, or wrapped by a master password.

use crate::config::write_private;
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use crypto_secretbox::aead::{Aead, KeyInit};
use crypto_secretbox::XSalsa20Poly1305;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::RwLock;

const MAGIC: &[u8] = b"MRV1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum KeyStore {
    Keyring,
    File,
    Password,
}

#[derive(Serialize, Deserialize)]
struct KeyFile {
    store: KeyStore,
    id: String,
    /// The key itself (`File`) or salt, nonce and wrapped key (`Password`).
    #[serde(default)]
    data: String,
}

pub struct Vault {
    dir: PathBuf,
    key: RwLock<Option<[u8; 32]>>,
    store: RwLock<KeyStore>,
}

/// Argon2id with the parameters MegaBasterd2 uses for its backups.
pub fn password_key(password: &str, salt: &[u8]) -> Result<[u8; 32], String> {
    let params = argon2::Params::new(64 * 1024, 3, 1, Some(32)).map_err(|e| e.to_string())?;
    let mut key = [0u8; 32];
    argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params)
        .hash_password_into(password.as_bytes(), salt, &mut key)
        .map_err(|e| e.to_string())?;
    Ok(key)
}

pub fn seal_with(key: &[u8; 32], plain: &[u8]) -> Vec<u8> {
    let nonce: [u8; 24] = rand::random();
    let mut out = nonce.to_vec();
    out.extend(
        XSalsa20Poly1305::new(key.into())
            .encrypt(&nonce.into(), plain)
            .expect("in-memory encryption"),
    );
    out
}

pub fn open_with(key: &[u8; 32], sealed: &[u8]) -> Option<Vec<u8>> {
    let (nonce, body) = sealed.split_at_checked(24)?;
    XSalsa20Poly1305::new(key.into())
        .decrypt(nonce.into(), body)
        .ok()
}

#[cfg(not(test))]
use keyring::*;
#[cfg(test)]
use memory::*;

#[cfg(unix)]
#[cfg_attr(test, allow(dead_code))]
mod keyring {
    use std::time::Duration;

    async fn with_keyring<T>(
        work: impl std::future::Future<Output = Result<T, secret_service::Error>>,
    ) -> Result<T, String> {
        match tokio::time::timeout(Duration::from_secs(60), work).await {
            Ok(Ok(v)) => Ok(v),
            Ok(Err(secret_service::Error::Prompt)) => {
                Err("The system keyring was not unlocked".into())
            }
            Ok(Err(e)) => Err(format!("System keyring: {e}")),
            Err(_) => Err("The system keyring did not answer".into()),
        }
    }

    /// Stores the key in the default keyring collection. With `prompt` false it gives up
    /// rather than asking the user to unlock anything.
    pub async fn keyring_store(id: &str, key: &[u8; 32], prompt: bool) -> Result<(), String> {
        let (id, secret) = (id.to_string(), key.to_vec());
        with_keyring(async move {
            let service =
                secret_service::SecretService::connect(secret_service::EncryptionType::Dh).await?;
            let collection = service.get_default_collection().await?;
            if collection.is_locked().await? {
                if !prompt {
                    return Err(secret_service::Error::Locked);
                }
                collection.unlock().await?;
            }
            let attributes = [("application", "megariver"), ("vault", id.as_str())].into();
            collection
                .create_item(
                    "MegaRiver vault key",
                    attributes,
                    &secret,
                    true,
                    "application/octet-stream",
                )
                .await?;
            Ok(())
        })
        .await
    }

    pub async fn keyring_load(id: &str) -> Result<[u8; 32], String> {
        let id = id.to_string();
        let secret = with_keyring(async move {
            let service =
                secret_service::SecretService::connect(secret_service::EncryptionType::Dh).await?;
            let found = service
                .search_items([("application", "megariver"), ("vault", id.as_str())].into())
                .await?;
            let item = match (found.unlocked.first(), found.locked.first()) {
                (Some(item), _) => item,
                (None, Some(item)) => {
                    item.unlock().await?;
                    item
                }
                _ => return Err(secret_service::Error::NoResult),
            };
            item.get_secret().await
        })
        .await?;
        secret
            .try_into()
            .map_err(|_| "The system keyring returned a damaged key".into())
    }

    pub async fn keyring_delete(id: &str) {
        let id = id.to_string();
        let _ = with_keyring(async move {
            let service =
                secret_service::SecretService::connect(secret_service::EncryptionType::Dh).await?;
            let found = service
                .search_items([("application", "megariver"), ("vault", id.as_str())].into())
                .await?;
            for item in found.unlocked {
                item.delete().await?;
            }
            Ok(())
        })
        .await;
    }
}

/// Windows Credential Manager, which encrypts entries for the signed-in user.
#[cfg(windows)]
#[cfg_attr(test, allow(dead_code))]
mod keyring {
    use crate::platform::wide;
    use std::io::Error;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Security::Credentials::{
        CredDeleteW, CredFree, CredReadW, CredWriteW, CREDENTIALW, CRED_PERSIST_LOCAL_MACHINE,
        CRED_TYPE_GENERIC,
    };

    fn target(id: &str) -> Vec<u16> {
        wide(format!("MegaRiver/vault/{id}"))
    }

    fn failed() -> String {
        format!("Windows Credential Manager: {}", Error::last_os_error())
    }

    pub async fn keyring_store(id: &str, key: &[u8; 32], _prompt: bool) -> Result<(), String> {
        let (mut target, mut user, mut blob) = (target(id), wide("MegaRiver vault key"), *key);
        let entry = CREDENTIALW {
            Type: CRED_TYPE_GENERIC,
            TargetName: target.as_mut_ptr(),
            CredentialBlobSize: blob.len() as u32,
            CredentialBlob: blob.as_mut_ptr(),
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            UserName: user.as_mut_ptr(),
            Flags: 0,
            Comment: null_mut(),
            LastWritten: Default::default(),
            AttributeCount: 0,
            Attributes: null_mut(),
            TargetAlias: null_mut(),
        };
        // SAFETY: everything the entry points to outlives the call.
        if unsafe { CredWriteW(&entry, 0) } == 0 {
            return Err(failed());
        }
        Ok(())
    }

    pub async fn keyring_load(id: &str) -> Result<[u8; 32], String> {
        let mut entry = null_mut::<CREDENTIALW>();
        // SAFETY: on success the entry is valid until it is freed, after the copy.
        unsafe {
            if CredReadW(target(id).as_ptr(), CRED_TYPE_GENERIC, 0, &mut entry) == 0 {
                return Err(failed());
            }
            let (blob, len) = ((*entry).CredentialBlob, (*entry).CredentialBlobSize);
            let key = (len == 32 && blob.cast_const() != null())
                .then(|| *blob.cast_const().cast::<[u8; 32]>());
            CredFree(entry.cast());
            key.ok_or_else(|| "Windows Credential Manager returned a damaged key".into())
        }
    }

    pub async fn keyring_delete(id: &str) {
        // SAFETY: the name ends in a zero.
        unsafe { CredDeleteW(target(id).as_ptr(), CRED_TYPE_GENERIC, 0) };
    }
}

/// Stands in for the keyring, so tests never touch the one of the desktop.
#[cfg(test)]
mod memory {
    use std::collections::HashMap;
    use std::sync::{LazyLock, Mutex};

    pub static HIDDEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    static KEYS: LazyLock<Mutex<HashMap<String, [u8; 32]>>> = LazyLock::new(Mutex::default);

    pub async fn keyring_store(id: &str, key: &[u8; 32], _prompt: bool) -> Result<(), String> {
        KEYS.lock().unwrap().insert(id.into(), *key);
        Ok(())
    }

    pub async fn keyring_load(id: &str) -> Result<[u8; 32], String> {
        if HIDDEN.load(std::sync::atomic::Ordering::Relaxed) {
            return Err("The system keyring was not unlocked".into());
        }
        let key = KEYS.lock().unwrap().get(id).copied();
        key.ok_or_else(|| "No key in the keyring".into())
    }

    pub async fn keyring_delete(id: &str) {
        KEYS.lock().unwrap().remove(id);
    }
}

/// Makes the stand-in keyring look locked.
#[cfg(test)]
pub fn hide_keyring(hidden: bool) -> bool {
    memory::HIDDEN.store(hidden, std::sync::atomic::Ordering::Relaxed);
    hidden
}

impl Vault {
    fn key_path(&self) -> PathBuf {
        self.dir.join("vault.key")
    }

    fn read_key_file(&self) -> Option<KeyFile> {
        serde_json::from_slice(&std::fs::read(self.key_path()).ok()?).ok()
    }

    fn write_key_file(&self, file: &KeyFile) -> Result<(), String> {
        let body = serde_json::to_vec_pretty(file).map_err(|e| e.to_string())?;
        write_private(&self.key_path(), &body)
    }

    /// Opens the vault in `dir`, creating it on first use. A vault behind a master password
    /// or an unreachable keyring comes back locked.
    pub async fn open(dir: &Path) -> (Self, Option<String>) {
        let vault = Self {
            dir: dir.to_path_buf(),
            key: RwLock::new(None),
            store: RwLock::new(KeyStore::File),
        };
        let mut problem = None;
        if let Some(file) = vault.read_key_file() {
            *vault.store.write().unwrap() = file.store;
            let key = match file.store {
                KeyStore::Password => None,
                KeyStore::File => STANDARD
                    .decode(&file.data)
                    .ok()
                    .and_then(|k| k.try_into().ok()),
                KeyStore::Keyring => match keyring_load(&file.id).await {
                    Ok(k) => Some(k),
                    Err(e) => {
                        problem = Some(e);
                        None
                    }
                },
            };
            *vault.key.write().unwrap() = key;
        } else {
            let key: [u8; 32] = rand::random();
            let id = uuid::Uuid::new_v4().to_string();
            let keyring = !cfg!(test) && keyring_store(&id, &key, false).await.is_ok();
            let file = KeyFile {
                store: if keyring {
                    KeyStore::Keyring
                } else {
                    KeyStore::File
                },
                id,
                data: if keyring {
                    String::new()
                } else {
                    STANDARD.encode(key)
                },
            };
            match vault.write_key_file(&file) {
                Ok(()) => {
                    *vault.store.write().unwrap() = file.store;
                    *vault.key.write().unwrap() = Some(key);
                }
                Err(e) => problem = Some(e),
            }
        }
        (vault, problem)
    }

    pub fn is_locked(&self) -> bool {
        self.key.read().unwrap().is_none()
    }

    pub fn store(&self) -> KeyStore {
        *self.store.read().unwrap()
    }

    /// Unlocks with the master password, or retries the keyring.
    pub async fn unlock(&self, password: &str) -> Result<(), String> {
        let file = self
            .read_key_file()
            .ok_or("The vault key file is missing")?;
        let key = match file.store {
            KeyStore::Keyring => keyring_load(&file.id).await?,
            KeyStore::File => return Ok(()),
            KeyStore::Password => {
                let raw = STANDARD.decode(&file.data).map_err(|e| e.to_string())?;
                let (salt, sealed) = raw.split_at_checked(16).ok_or("Damaged vault key")?;
                let wrap = password_key(password, salt)?;
                open_with(&wrap, sealed)
                    .and_then(|k| k.try_into().ok())
                    .ok_or("Wrong master password")?
            }
        };
        *self.key.write().unwrap() = Some(key);
        Ok(())
    }

    /// Moves the key to another place. The records themselves don't change.
    pub async fn set_store(&self, store: KeyStore, password: &str) -> Result<(), String> {
        let key = self.key.read().unwrap().ok_or("Unlock the vault first")?;
        let previous = self.read_key_file();
        let id = uuid::Uuid::new_v4().to_string();
        let data = match store {
            KeyStore::File => STANDARD.encode(key),
            KeyStore::Keyring => {
                keyring_store(&id, &key, true).await?;
                String::new()
            }
            KeyStore::Password => {
                if password.chars().count() < 8 {
                    return Err("Use at least 8 characters for the master password".into());
                }
                let salt: [u8; 16] = rand::random();
                let mut raw = salt.to_vec();
                raw.extend(seal_with(&password_key(password, &salt)?, &key));
                STANDARD.encode(raw)
            }
        };
        self.write_key_file(&KeyFile { store, id, data })?;
        *self.store.write().unwrap() = store;
        if let Some(old) = previous.filter(|f| f.store == KeyStore::Keyring) {
            keyring_delete(&old.id).await;
        }
        Ok(())
    }

    fn record_path(&self, name: &str) -> PathBuf {
        self.dir.join(format!("{name}.sealed"))
    }

    pub fn save<T: Serialize>(&self, name: &str, value: &T) -> Result<(), String> {
        let key = self.key.read().unwrap().ok_or("The vault is locked")?;
        let plain = serde_json::to_vec(value).map_err(|e| e.to_string())?;
        let mut out = MAGIC.to_vec();
        out.extend(seal_with(&key, &plain));
        write_private(&self.record_path(name), &out)
    }

    pub fn load<T: DeserializeOwned>(&self, name: &str) -> Option<T> {
        let key = (*self.key.read().unwrap())?;
        let raw = std::fs::read(self.record_path(name)).ok()?;
        let plain = open_with(&key, raw.strip_prefix(MAGIC)?)?;
        serde_json::from_slice(&plain).ok()
    }

    pub fn remove(&self, name: &str) {
        let _ = std::fs::remove_file(self.record_path(name));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn records_survive_a_master_password_change() {
        let dir = std::env::temp_dir().join(format!("megariver_vault_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (vault, problem) = Vault::open(&dir).await;
        assert_eq!((problem, vault.is_locked()), (None, false));
        vault.save("notes", &vec!["secret"]).unwrap();
        let raw = std::fs::read(dir.join("notes.sealed")).unwrap();
        assert!(!raw.windows(6).any(|w| w == b"secret"));
        assert!(vault.set_store(KeyStore::Password, "short").await.is_err());
        vault
            .set_store(KeyStore::Password, "long enough")
            .await
            .unwrap();

        let (vault, _) = Vault::open(&dir).await;
        assert!(vault.is_locked() && vault.load::<Vec<String>>("notes").is_none());
        assert!(vault.unlock("wrong password").await.is_err());
        vault.unlock("long enough").await.unwrap();
        assert_eq!(vault.load::<Vec<String>>("notes").unwrap(), ["secret"]);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.join("vault.key"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        #[cfg(windows)]
        {
            let list = std::process::Command::new("icacls")
                .arg(dir.join("vault.key"))
                .output()
                .unwrap();
            let list = String::from_utf8_lossy(&list.stdout).into_owned();
            // One line for this user, one for Windows itself, nothing inherited.
            assert_eq!(list.matches(":(F)").count(), 2, "{list}");
            assert!(
                list.contains("SYSTEM:(F)") && !list.contains("(I)"),
                "{list}"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn credential_manager_keeps_the_key() {
        let id = format!("test-{}", uuid::Uuid::new_v4());
        assert!(keyring::keyring_load(&id).await.is_err());
        keyring::keyring_store(&id, &[7; 32], true).await.unwrap();
        assert_eq!(keyring::keyring_load(&id).await.unwrap(), [7; 32]);
        keyring::keyring_delete(&id).await;
        assert!(keyring::keyring_load(&id).await.is_err());
    }
}
