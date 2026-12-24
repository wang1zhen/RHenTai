//! Account session storage: cookies are encrypted on disk with a random key held by the system
//! keyring. Without a working keyring the session stays in memory; it is never stored in plain text.
use crate::failure::{Failure, Outcome};
use crate::files;
use crate::i18n::{tr, trf};
use chacha20poly1305::{
    XChaCha20Poly1305, XNonce,
    aead::{Aead, KeyInit},
};
use rhentai_core::site::{ALLOWED_SESSION_COOKIE_NAMES, StoredCookie};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const FILE: &str = "session.v2.enc";
/// Written by the retired Electron version; its key is unreadable here, so signing out removes it.
const LEGACY_FILE: &str = "session-cookies.v1.enc";
const NONCE_BYTES: usize = 24;

type Key = [u8; 32];

pub trait KeyStore: Send + Sync {
    /// `Ok(None)` when no key exists yet.
    fn load(&self) -> Result<Option<Key>, String>;
    fn store(&self, key: &Key) -> Result<(), String>;
}

pub struct SystemKeyring;

impl SystemKeyring {
    fn entry() -> Result<keyring::Entry, String> {
        keyring::Entry::new("rhentai", "session-key").map_err(|error| error.to_string())
    }
}

impl KeyStore for SystemKeyring {
    fn load(&self) -> Result<Option<Key>, String> {
        match Self::entry()?.get_secret() {
            Ok(secret) => Ok(secret.try_into().ok()),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(error) => Err(error.to_string()),
        }
    }
    fn store(&self, key: &Key) -> Result<(), String> {
        Self::entry()?
            .set_secret(key)
            .map_err(|error| error.to_string())
    }
}

pub struct SessionStore {
    path: PathBuf,
    legacy: PathBuf,
    keys: Box<dyn KeyStore>,
}

impl SessionStore {
    pub fn new(directory: &Path, keys: Box<dyn KeyStore>) -> Self {
        Self {
            path: directory.join(FILE),
            legacy: directory.join(LEGACY_FILE),
            keys,
        }
    }

    /// Stores another account.
    pub fn replace(&self, cookies: &[StoredCookie]) -> Outcome<()> {
        let result = self.save(cookies);
        if result.is_err() {
            // The previous account must not come back on the next start.
            let _ = files::remove(&self.path);
        }
        result
    }

    /// Stores renewed cookies of the same account; the stored ones stay if this fails.
    pub fn save(&self, cookies: &[StoredCookie]) -> Outcome<()> {
        let unavailable = |_| {
            Failure::new(tr(
                "系统钥匙串不可用，登录仅在本次运行有效，关闭应用后需要重新登录。",
            ))
        };
        let key = match self.keys.load().map_err(unavailable)? {
            Some(key) => key,
            None => {
                let mut key = Key::default();
                getrandom::fill(&mut key).map_err(|_| Failure::new(tr("系统随机数不可用。")))?;
                self.keys.store(&key).map_err(unavailable)?;
                key
            }
        };
        let mut nonce = [0u8; NONCE_BYTES];
        getrandom::fill(&mut nonce).map_err(|_| Failure::new(tr("系统随机数不可用。")))?;
        let plain = serde_json::to_vec(cookies).map_err(|_| Failure::new(tr("会话无法编码。")))?;
        let sealed = XChaCha20Poly1305::new(&key.into())
            .encrypt(XNonce::from_slice(&nonce), plain.as_slice())
            .map_err(|_| Failure::new(tr("会话加密失败。")))?;
        let mut bytes = nonce.to_vec();
        bytes.extend(sealed);
        files::write(&self.path, &bytes)
            .map_err(|_| Failure::new(tr("登录信息无法写入磁盘，仅在本次运行有效。")))
    }

    /// The stored, unexpired cookies; empty when nobody is signed in.
    pub fn load(&self) -> Outcome<Vec<StoredCookie>> {
        let Some(bytes) = files::read(&self.path)
            .map_err(|_| Failure::new(tr("已保存的登录信息无法读取，请重新登录。")))?
        else {
            return Ok(Vec::new());
        };
        // A locked keyring may work next time, so the file is kept in that case.
        let key = self.keys.load().map_err(|_| {
            Failure::new(tr(
                "系统钥匙串不可用，暂时无法恢复登录。解锁后重启，或重新登录。",
            ))
        })?;
        let cookies = key.and_then(|key| open(&key, &bytes));
        let Some(cookies) = cookies else {
            let _ = files::remove(&self.path);
            return Err(Failure::new(tr(
                "已保存的登录信息损坏，已清除，请重新登录。",
            )));
        };
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_secs() as i64);
        Ok(cookies
            .into_iter()
            .filter(|cookie| cookie.expiration_date.is_none_or(|at| at > now))
            .collect())
    }

    /// Whether a login is stored on disk, readable or not.
    pub fn exists(&self) -> bool {
        self.path.exists() || self.legacy.exists()
    }

    pub fn clear(&self) -> Outcome<()> {
        files::remove(&self.path)
            .and(files::remove(&self.legacy))
            .map_err(|_| Failure::new(tr("登录文件未能删除，请检查配置目录权限后再次退出登录。")))
    }
}

fn open(key: &Key, bytes: &[u8]) -> Option<Vec<StoredCookie>> {
    let (nonce, sealed) = bytes.split_at_checked(NONCE_BYTES)?;
    let plain = XChaCha20Poly1305::new(key.into())
        .decrypt(XNonce::from_slice(nonce), sealed)
        .ok()?;
    serde_json::from_slice(&plain).ok()
}

fn cookie(name: &str, value: &str, domain: &str) -> StoredCookie {
    StoredCookie {
        name: name.into(),
        value: value.into(),
        domain: domain.into(),
        path: "/".into(),
        secure: true,
        host_only: false,
        expiration_date: None,
    }
}

/// Parses cookies copied from a browser: `name=value` or `name: value`, separated by `;` or lines.
pub fn parse_pasted(text: &str) -> Outcome<Vec<StoredCookie>> {
    let mut cookies = Vec::new();
    for part in text.split([';', '\n', '\r']) {
        let part = part.trim();
        let part = part.strip_prefix("Cookie:").unwrap_or(part);
        let Some((name, value)) = part.split_once(['=', ':']) else {
            continue;
        };
        let (name, value) = (name.trim(), value.trim());
        if !ALLOWED_SESSION_COOKIE_NAMES.contains(&name) || value.is_empty() {
            continue;
        }
        if !value.bytes().all(|b| b.is_ascii_graphic() && b != b',') {
            return Err(Failure::new(trf!("{} 的内容含有无效字符。", name)));
        }
        let domain = if name == "igneous" {
            "exhentai.org"
        } else {
            "e-hentai.org"
        };
        cookies.push(cookie(name, value, domain));
    }
    accept(cookies)
}

/// Requires both identity cookies and makes them usable on `e-hentai.org` even when the browser
/// only received them for the forum host.
pub fn accept(mut cookies: Vec<StoredCookie>) -> Outcome<Vec<StoredCookie>> {
    for name in ["ipb_member_id", "ipb_pass_hash"] {
        let Some(found) = cookies.iter().find(|cookie| cookie.name == name) else {
            return Err(Failure::new(tr(
                "没有找到 ipb_member_id 和 ipb_pass_hash。登录时请勾选 Remember me。",
            )));
        };
        let value = found.value.clone();
        if !cookies
            .iter()
            .any(|cookie| cookie.name == name && cookie.domain == "e-hentai.org")
        {
            cookies.push(self::cookie(name, &value, "e-hentai.org"));
        }
    }
    Ok(cookies)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Default)]
    struct Memory {
        key: Arc<Mutex<Option<Key>>>,
        broken: bool,
    }
    impl KeyStore for Memory {
        fn load(&self) -> Result<Option<Key>, String> {
            if self.broken {
                return Err("locked".into());
            }
            Ok(*self.key.lock().unwrap())
        }
        fn store(&self, key: &Key) -> Result<(), String> {
            *self.key.lock().unwrap() = Some(*key);
            Ok(())
        }
    }

    #[test]
    fn sessions_are_encrypted_survive_a_restart_and_drop_expired_cookies() {
        let directory = tempfile::tempdir().unwrap();
        let keys = Memory::default();
        let store = SessionStore::new(directory.path(), Box::new(keys.clone()));
        assert!(store.load().unwrap().is_empty());
        let mut cookies = parse_pasted("ipb_member_id=100; ipb_pass_hash=TOPSECRET").unwrap();
        let mut expired = cookie("igneous", "old", "exhentai.org");
        expired.expiration_date = Some(1);
        cookies.push(expired);
        store.save(&cookies).unwrap();

        let path = directory.path().join(FILE);
        let raw = std::fs::read(&path).unwrap();
        assert!(!raw.windows(9).any(|window| window == b"TOPSECRET"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        let again = SessionStore::new(directory.path(), Box::new(keys));
        let loaded = again.load().unwrap();
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded[1].value, "TOPSECRET");

        std::fs::write(directory.path().join(LEGACY_FILE), "old").unwrap();
        again.clear().unwrap();
        assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 0);
        assert!(again.load().unwrap().is_empty());
    }

    #[test]
    fn tampering_is_rejected_and_cleared_but_a_locked_keyring_keeps_the_file() {
        let directory = tempfile::tempdir().unwrap();
        let keys = Memory::default();
        let store = SessionStore::new(directory.path(), Box::new(keys));
        let cookies = parse_pasted("ipb_member_id=1; ipb_pass_hash=2").unwrap();
        store.save(&cookies).unwrap();
        let path = directory.path().join(FILE);

        let locked = SessionStore::new(
            directory.path(),
            Box::new(Memory {
                broken: true,
                ..Default::default()
            }),
        );
        assert!(locked.load().is_err());
        assert!(path.exists());

        let mut raw = std::fs::read(&path).unwrap();
        *raw.last_mut().unwrap() ^= 1;
        std::fs::write(&path, raw).unwrap();
        assert!(store.load().is_err());
        assert!(!path.exists());

        store.save(&cookies).unwrap();
        assert!(locked.save(&cookies).is_err());
        assert!(path.exists(), "a failed renewal keeps the stored login");
        assert!(locked.replace(&cookies).is_err());
        assert!(!path.exists(), "a previous account must not be restored");
    }

    #[test]
    fn pasted_cookies_accept_common_formats_and_need_both_identities() {
        let lines = parse_pasted("Cookie: ipb_member_id=1; other=x\nipb_pass_hash: ab\nigneous=ff")
            .unwrap();
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[2].domain, "exhentai.org");
        assert!(parse_pasted("ipb_member_id=1").is_err());
        assert!(parse_pasted("ipb_member_id=1; ipb_pass_hash=a b").is_err());
        assert!(parse_pasted("").is_err());
    }

    #[test]
    fn forum_only_identities_become_usable_on_the_gallery_site() {
        let forum =
            ["ipb_member_id", "ipb_pass_hash"].map(|name| cookie(name, "v", "forums.e-hentai.org"));
        let accepted = accept(forum.to_vec()).unwrap();
        assert_eq!(
            accepted
                .iter()
                .filter(|c| c.domain == "e-hentai.org")
                .count(),
            2
        );
    }
}
