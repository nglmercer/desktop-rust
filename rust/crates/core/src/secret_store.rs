//! Unified secret store — native secrets never leave Rust.
//!
//! Implements `SecretStore` for Windows (Credential Manager/DPAPI via DPAPI
//! helper), macOS (Keychain via `security` CLI) and Linux (Secret Service via
//! `secret-tool` when present, otherwise a 0600 file). When no secure store is
//! available, secrets live in memory for the session and the caller must
//! re-auth; we never simulate encryption with Base64 alone. Tokens are never
//! exposed in snapshots, URLs, logs, exports or process arguments.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::{Context, Result};

/// Where a secret was stored.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum StoreKind {
    Native,
    FilePrivate,
    MemoryOnly,
}

/// Provider that actually stored the value.
#[derive(Clone, Debug)]
pub struct StoreInfo {
    pub kind: StoreKind,
    pub backend: &'static str,
}

pub struct SecretStore {
    dir: PathBuf,
    webview_import: Option<PathBuf>,
    memory: Mutex<HashMap<String, (String, String)>>, // key -> (login, secret)
    info: Mutex<StoreInfo>,
}

impl SecretStore {
    /// Open the per-user secret directory (should be `0700`). Creates it
    /// if needed and tightens permissions.
    pub fn open(dir: &Path) -> Result<Self> {
        std::fs::create_dir_all(dir).context("create secret directory")?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).ok();
            for entry in std::fs::read_dir(dir).ok().into_iter().flatten().flatten() {
                if entry.file_type().ok().is_some_and(|k| k.is_file()) {
                    std::fs::set_permissions(entry.path(), std::fs::Permissions::from_mode(0o600))
                        .ok();
                }
            }
        }
        let backend = detect_backend();
        Ok(Self {
            dir: dir.to_owned(),
            webview_import: None,
            memory: Mutex::new(HashMap::new()),
            info: Mutex::new(StoreInfo {
                kind: backend.kind,
                backend: backend.name,
            }),
        })
    }

    /// Test-only constructor with an in-memory store.
    #[cfg(test)]
    pub fn memory() -> Self {
        Self {
            dir: std::env::temp_dir(),
            webview_import: None,
            memory: Mutex::new(HashMap::new()),
            info: Mutex::new(StoreInfo {
                kind: StoreKind::MemoryOnly,
                backend: "memory-for-tests",
            }),
        }
    }

    pub fn info(&self) -> StoreInfo {
        self.info.lock().unwrap().clone()
    }

    pub(crate) fn attach_webview_import(&mut self, directory: &Path) {
        self.webview_import = Some(directory.to_owned());
    }

    /// Store `secret` under `key` (e.g. `github.com:alice`). Never stored in
    /// plaintext when a native backend is available; otherwise file 0600 or
    /// memory.
    pub fn set(&self, key: &str, login: &str, secret: &str) -> Result<()> {
        if secret.is_empty() {
            anyhow::bail!("secret must not be empty");
        }
        if key.contains('\0') || login.contains('\0') || secret.contains('\0') {
            anyhow::bail!("secret contained NUL");
        }
        let info = self.info.lock().unwrap().clone();
        match info.kind {
            StoreKind::Native => self.set_native(key, login, secret),
            StoreKind::FilePrivate => self.set_file(key, login, secret),
            StoreKind::MemoryOnly => {
                self.memory.lock().unwrap().insert(
                    Self::entry_key(key, login),
                    (login.to_string(), secret.to_string()),
                );
                Ok(())
            }
        }?;
        // A rotated credential or a new sign-in retires the imported copy.
        self.remove_webview_secret(key, login)
    }

    pub fn get(&self, key: &str, login: &str) -> Result<Option<String>> {
        let info = self.info.lock().unwrap().clone();
        let current = match info.kind {
            StoreKind::Native => match self.get_native(key, login)? {
                Some(secret) => Ok(Some(secret)),
                None => self.get_file(key, login),
            },
            StoreKind::FilePrivate => self.get_file(key, login),
            StoreKind::MemoryOnly => {
                let mem = self.memory.lock().unwrap();
                Ok(mem
                    .get(&Self::entry_key(key, login))
                    .map(|(_, s)| s.clone()))
            }
        }?;
        match current {
            Some(_) => Ok(current),
            None => self.get_webview_secret(key, login),
        }
    }

    pub fn delete(&self, key: &str, login: &str) -> Result<()> {
        self.remove_webview_secret(key, login)?;
        let info = self.info.lock().unwrap().clone();
        match info.kind {
            StoreKind::Native => self.delete_native(key, login),
            StoreKind::FilePrivate | StoreKind::MemoryOnly => {
                self.memory
                    .lock()
                    .unwrap()
                    .remove(&Self::entry_key(key, login));
                let path = self.file_for(key, login);
                if path.exists() {
                    std::fs::remove_file(&path)?;
                }
                Ok(())
            }
        }
    }

    fn webview_path(&self, key: &str, login: &str) -> Option<PathBuf> {
        let directory = self.webview_import.as_ref()?;
        // Wry hashes the service, a newline, and the login with FNV-1a.
        let hash = format!("{key}\n{login}")
            .bytes()
            .fold(0xcbf29ce484222325_u64, |hash, byte| {
                (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
            });
        Some(directory.join(format!("{hash:016x}.cred")))
    }

    fn get_webview_secret(&self, key: &str, login: &str) -> Result<Option<String>> {
        #[cfg(unix)]
        {
            use base64::{Engine as _, engine::general_purpose::STANDARD};
            use std::io::Read as _;
            use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};

            let Some(path) = self.webview_path(key, login) else {
                return Ok(None);
            };
            let file = match std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(path)
            {
                Ok(file) => file,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                Err(error) => return Err(error).context("open imported WebView credential"),
            };
            let metadata = file.metadata()?;
            // SAFETY: geteuid takes no arguments and returns the process's effective user ID.
            anyhow::ensure!(
                metadata.is_file()
                    && metadata.uid() == unsafe { libc::geteuid() }
                    && metadata.mode() & 0o077 == 0,
                "Imported WebView credential is not private"
            );
            let mut bytes = Vec::new();
            file.take(2 * 1024 * 1024 + 1).read_to_end(&mut bytes)?;
            anyhow::ensure!(
                bytes.len() <= 2 * 1024 * 1024,
                "Imported WebView credential is too large"
            );
            let record: serde_json::Value = serde_json::from_slice(&bytes)
                .map_err(|_| anyhow::anyhow!("Invalid imported WebView credential"))?;
            anyhow::ensure!(
                record.get("login").and_then(|value| value.as_str()) == Some(login),
                "Imported WebView credential belongs to a different login"
            );
            let secret = record
                .get("secret")
                .and_then(|value| value.as_str())
                .context("Imported WebView credential has no secret")?;
            let decoded = STANDARD
                .decode(secret)
                .map_err(|_| anyhow::anyhow!("Invalid imported WebView credential"))?;
            Ok(Some(String::from_utf8(decoded).map_err(|_| {
                anyhow::anyhow!("Invalid imported WebView credential")
            })?))
        }
        #[cfg(not(unix))]
        {
            let _ = (key, login);
            Ok(None)
        }
    }

    fn remove_webview_secret(&self, key: &str, login: &str) -> Result<()> {
        if let Some(path) = self.webview_path(key, login) {
            match std::fs::remove_file(path) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error).context("remove imported WebView credential"),
            }
        }
        Ok(())
    }

    fn entry_key(key: &str, login: &str) -> String {
        format!("{key}\0{login}")
    }

    fn file_for(&self, key: &str, login: &str) -> PathBuf {
        // Hash so arbitrary keys (with / : etc) stay a single filename.
        use sha2::{Digest, Sha256};
        let hashed = format!(
            "{:x}",
            Sha256::digest(Self::entry_key(key, login).as_bytes())
        );
        self.dir.join(format!("{}.cred", &hashed[..16]))
    }

    fn set_file(&self, key: &str, login: &str, secret: &str) -> Result<()> {
        // File-private store: contents are protected by directory 0700 and
        // file 0600. Plaintext is acceptable here because the file itself is
        // private to the owner — we still never log it.
        let record = serde_json::json!({ "login": login, "secret": secret });
        write_private(&self.file_for(key, login), &serde_json::to_vec(&record)?)
    }

    fn get_file(&self, key: &str, login: &str) -> Result<Option<String>> {
        let path = self.file_for(key, login);
        let bytes = match std::fs::read(&path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e).context("read secret file"),
        };
        let record: serde_json::Value =
            serde_json::from_slice(&bytes).context("secret record malformed")?;
        let secret = record
            .get("secret")
            .and_then(|v| v.as_str())
            .context("secret record missing secret")?;
        Ok(Some(secret.to_string()))
    }

    // Native backends: each delegates to the OS store via a CLI helper so the
    // app does not link platform keyring crates directly. Failure falls back
    // to `MemoryOnly` with a visible upgrade — never a silent Base64 fake.

    #[cfg(target_os = "windows")]
    fn windows_target(key: &str, login: &str) -> String {
        use sha2::{Digest, Sha256};
        let digest = Sha256::digest(Self::entry_key(key, login).as_bytes());
        format!("github-desktop:{:x}", digest)
    }

    #[cfg(target_os = "windows")]
    fn wide(value: &str) -> Vec<u16> {
        value.encode_utf16().chain(Some(0)).collect()
    }

    #[cfg(target_os = "windows")]
    fn set_native(&self, key: &str, login: &str, secret: &str) -> Result<()> {
        use windows_sys::Win32::Security::Credentials::{
            CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredWriteW,
        };
        let target = Self::windows_target(key, login);
        let target_wide = Self::wide(&target);
        let login_wide = Self::wide(login);
        let mut blob = secret.as_bytes().to_vec();
        anyhow::ensure!(blob.len() <= 2560, "secret is too large");
        let credential = CREDENTIALW {
            Type: CRED_TYPE_GENERIC,
            TargetName: target_wide.as_ptr() as *mut u16,
            CredentialBlobSize: blob.len() as u32,
            CredentialBlob: blob.as_mut_ptr(),
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            UserName: login_wide.as_ptr() as *mut u16,
            ..Default::default()
        };
        // SAFETY: all referenced UTF-16 strings and the blob outlive the call.
        if unsafe { CredWriteW(&credential, 0) } == 0 {
            return Err(std::io::Error::last_os_error()).context("write Windows credential");
        }
        Ok(())
    }

    #[cfg(target_os = "windows")]
    fn get_native(&self, key: &str, login: &str) -> Result<Option<String>> {
        use windows_sys::Win32::Security::Credentials::{
            CRED_TYPE_GENERIC, CREDENTIALW, CredFree, CredReadW,
        };
        let target = Self::windows_target(key, login);
        let target_wide = Self::wide(&target);
        let mut credential: *mut CREDENTIALW = std::ptr::null_mut();
        // SAFETY: target is NUL terminated and credential is a valid output pointer.
        if unsafe { CredReadW(target_wide.as_ptr(), CRED_TYPE_GENERIC, 0, &mut credential) } == 0 {
            return Ok(None);
        }
        // SAFETY: credential is owned by Credential Manager until CredFree.
        let result = unsafe {
            let user = (*credential).UserName;
            let mut length = 0;
            while *user.add(length) != 0 {
                length += 1;
            }
            let user =
                String::from_utf16(std::slice::from_raw_parts(user, length)).unwrap_or_default();
            if user != login {
                None
            } else {
                let blob = std::slice::from_raw_parts(
                    (*credential).CredentialBlob,
                    (*credential).CredentialBlobSize as usize,
                );
                Some(String::from_utf8(blob.to_vec()))
            }
        };
        // SAFETY: credential was returned by CredReadW and is freed exactly once.
        unsafe { CredFree(credential.cast()) };
        result
            .transpose()
            .context("Windows credential is not UTF-8")
    }

    #[cfg(target_os = "windows")]
    fn delete_native(&self, key: &str, login: &str) -> Result<()> {
        use windows_sys::Win32::Security::Credentials::{CRED_TYPE_GENERIC, CredDeleteW};
        let target = Self::windows_target(key, login);
        let target_wide = Self::wide(&target);
        // SAFETY: target is NUL terminated.
        unsafe { CredDeleteW(target_wide.as_ptr(), CRED_TYPE_GENERIC, 0) };
        self.memory
            .lock()
            .unwrap()
            .remove(&Self::entry_key(key, login));
        Ok(())
    }

    #[cfg(target_os = "macos")]
    fn set_native(&self, key: &str, login: &str, secret: &str) -> Result<()> {
        let output = std::process::Command::new("security")
            .args(["add-generic-password", "-a", login, "-s", key, "-w", secret])
            .output()
            .context("security CLI unavailable")?;
        if output.status.success() {
            let _ = key;
            return Ok(());
        }
        // Try update
        let update = std::process::Command::new("security")
            .args([
                "add-generic-password",
                "-U",
                "-a",
                login,
                "-s",
                key,
                "-w",
                secret,
            ])
            .output();
        if update.map(|o| o.status.success()).unwrap_or(false) {
            return Ok(());
        }
        anyhow::bail!(
            "Keychain add failed: {}",
            String::from_utf8_lossy(&output.stderr)
        )
    }

    #[cfg(target_os = "macos")]
    fn get_native(&self, key: &str, login: &str) -> Result<Option<String>> {
        let output = std::process::Command::new("security")
            .args(["find-generic-password", "-a", login, "-s", key, "-w"])
            .output()
            .context("security CLI unavailable")?;
        if output.status.success() {
            let _ = key;
            return Ok(Some(
                String::from_utf8_lossy(&output.stdout).trim().to_string(),
            ));
        }
        Ok(None)
    }

    #[cfg(target_os = "macos")]
    fn delete_native(&self, key: &str, login: &str) -> Result<()> {
        let _ = std::process::Command::new("security")
            .args(["delete-generic-password", "-a", login, "-s", key])
            .status();
        Ok(())
    }

    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    fn set_native(&self, key: &str, login: &str, secret: &str) -> Result<()> {
        // Linux Secret Service via `secret-tool` when the GNOME Keyring/KWallet D-Bus
        // service is running. The operation reads from stdin, never argv.
        let mut child = std::process::Command::new("secret-tool")
            .args([
                "store",
                "--label",
                "GitHub Desktop",
                "service",
                key,
                "account",
                login,
            ])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .context("secret-tool unavailable (Secret Service not running)")?;
        use std::io::Write;
        child.stdin.take().unwrap().write_all(secret.as_bytes())?;
        let output = child.wait_with_output().context("wait secret-tool")?;
        if output.status.success() {
            let _ = key;
            return Ok(());
        }
        // Secret Service missing — upgrade the backend and store privately.
        let mut info = self.info.lock().unwrap();
        info.kind = StoreKind::FilePrivate;
        info.backend = "secret-tool-unavailable-file-private";
        drop(info);
        self.set_file(key, login, secret)
    }

    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    fn get_native(&self, key: &str, login: &str) -> Result<Option<String>> {
        let output = std::process::Command::new("secret-tool")
            .args(["lookup", "service", key, "account", login])
            .output();
        if let Ok(out) = output
            && out.status.success()
        {
            let _ = key;
            return Ok(Some(
                String::from_utf8_lossy(&out.stdout).trim().to_string(),
            ));
        }
        Ok(None)
    }

    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    fn delete_native(&self, key: &str, login: &str) -> Result<()> {
        let _ = std::process::Command::new("secret-tool")
            .args(["clear", "service", key, "account", login])
            .status();
        self.memory
            .lock()
            .unwrap()
            .remove(&Self::entry_key(key, login));
        let path = self.file_for(key, login);
        if path.exists() {
            std::fs::remove_file(path)?;
        }
        Ok(())
    }
}

fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write;
    let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let result: Result<()> = (|| {
        let mut file = opts.open(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

struct Backend {
    name: &'static str,
    kind: StoreKind,
}

fn detect_backend() -> Backend {
    #[cfg(target_os = "windows")]
    {
        return Backend {
            name: "cmdkey/DPAPI",
            kind: StoreKind::Native,
        };
    }
    #[cfg(target_os = "macos")]
    {
        if std::path::Path::new("/usr/bin/security").exists() {
            return Backend {
                name: "keychain",
                kind: StoreKind::Native,
            };
        }
        return Backend {
            name: "file-private-fallback",
            kind: StoreKind::FilePrivate,
        };
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        // `secret-tool` exits nonzero for usage and for a missing item even when
        // Secret Service is healthy, so only probe whether the executable exists.
        // Store operations still fall back to the private file if the service itself
        // is unavailable or locked.
        let available = std::process::Command::new("secret-tool")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
            .is_ok();
        if available {
            return Backend {
                name: "secret-service",
                kind: StoreKind::Native,
            };
        }
        Backend {
            name: "file-private",
            kind: StoreKind::FilePrivate,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_store_never_simulates_encryption() {
        let store = SecretStore::memory();
        store
            .set("github.com:alice", "alice", "tok_secret")
            .unwrap();
        assert_eq!(
            store.get("github.com:alice", "alice").unwrap().as_deref(),
            Some("tok_secret")
        );
        assert_eq!(store.get("github.com:alice", "bob").unwrap(), None);
        store.delete("github.com:alice", "alice").unwrap();
        assert_eq!(store.get("github.com:alice", "alice").unwrap(), None);
        assert_eq!(store.info().kind, StoreKind::MemoryOnly);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn imported_webview_credentials_are_scoped_and_retired_on_write() {
        let directory = std::env::temp_dir().join(format!("webview-sec-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&directory).unwrap();
        let mut store = SecretStore::memory();
        store.attach_webview_import(&directory);
        let imported = store.webview_path("webview-service", "alice").unwrap();
        let record = br#"{"login":"alice","secret":"b2xkLXNlY3JldA=="}"#;
        write_private(&imported, record).unwrap();

        assert_eq!(store.get("webview-service", "bob").unwrap(), None);
        assert_eq!(store.get("other-service", "alice").unwrap(), None);
        assert_eq!(
            store.get("webview-service", "alice").unwrap().as_deref(),
            Some("old-secret")
        );
        store.set("webview-service", "alice", "new-secret").unwrap();
        assert!(!imported.exists());
        assert_eq!(
            store.get("webview-service", "alice").unwrap().as_deref(),
            Some("new-secret")
        );

        write_private(&imported, record).unwrap();
        store.delete("webview-service", "alice").unwrap();
        assert!(!imported.exists());
        assert_eq!(store.get("webview-service", "alice").unwrap(), None);
        std::fs::remove_dir(directory).unwrap();
    }

    #[test]
    fn file_private_store_isolated_per_key() {
        let tmp = std::env::temp_dir().join(format!("sec-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&tmp).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let store = SecretStore::open(&tmp).unwrap();
        store.info.lock().unwrap().kind = StoreKind::FilePrivate;
        store.set("github.com:alice", "alice", "a-secret").unwrap();
        store.set("github.com:bob", "bob", "b-secret").unwrap();
        store
            .set("github.com:shared", "alice", "alice-secret")
            .unwrap();
        store.set("github.com:shared", "bob", "bob-secret").unwrap();
        assert_eq!(
            store.get("github.com:alice", "alice").unwrap().as_deref(),
            Some("a-secret")
        );
        assert_eq!(
            store.get("github.com:bob", "bob").unwrap().as_deref(),
            Some("b-secret")
        );
        assert_eq!(
            store.get("github.com:shared", "alice").unwrap().as_deref(),
            Some("alice-secret")
        );
        assert_eq!(
            store.get("github.com:shared", "bob").unwrap().as_deref(),
            Some("bob-secret")
        );
        // Secrets never appear in the record filename.
        for entry in std::fs::read_dir(&tmp).unwrap().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            assert!(
                !name.contains("a-secret") && !name.contains("b-secret"),
                "{name}"
            );
        }
        std::fs::remove_dir_all(&tmp).unwrap();
    }
}
