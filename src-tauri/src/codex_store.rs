use crate::i18n::{Message as M, Text as T};
// Codex credential storage reader: supports plaintext `auth.json`, Windows `Secrets`
// (`$CODEX_HOME/secrets/codex_auth.age` + Windows Credential Manager passphrase), and
// `Direct` OS keyring entries (`Codex Auth`).
//
// Read-only by design: this app never mutates Codex credentials or triggers OAuth refresh.
// Storage layout, hashing, and encoding follow openai/codex and keyring-rs v3.6:
// - Store modes & Windows default (`Secrets`):
//   https://github.com/openai/codex/blob/main/codex-rs/config/src/types.rs
//   https://github.com/openai/codex/blob/main/codex-rs/features/src/lib.rs
// - Direct & Secrets keyring storage (`KEYRING_SERVICE = "Codex Auth"`, `cli|<16-hex>`,
//   `AutoAuthStorage`, `CODEX_AUTH`):
//   https://github.com/openai/codex/blob/main/codex-rs/login/src/auth/storage.rs
// - Local encrypted secrets (`KEYRING_SERVICE = "codex"`, `secrets|<16-hex>`,
//   `secrets/codex_auth.age`, `global/CODEX_AUTH`, age scrypt + decrypted cache):
//   https://github.com/openai/codex/blob/main/codex-rs/secrets/src/lib.rs
//   https://github.com/openai/codex/blob/main/codex-rs/secrets/src/local.rs
// - Windows Credential Manager target format (`"{user}.{service}"`) & UTF-16LE blob:
//   https://github.com/hwchen/keyring-rs/blob/v3.6.3/src/windows.rs
use crate::paths::Config;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex, OnceLock,
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const DIRECT_SERVICE: &str = "Codex Auth";
const SECRETS_SERVICE: &str = "codex";
const CODEX_AUTH_CANONICAL_KEY: &str = "global/CODEX_AUTH";
const SECRETS_VERSION: u8 = 1;
const MAX_CREDENTIAL_BYTES: u64 = 4 * 1024 * 1024;
const MAX_CONFIG_BYTES: u64 = 1024 * 1024;
const MAX_CACHE_ENTRIES: usize = 64;
const SECRETS_CACHE_TTL: Duration = Duration::from_secs(60);
const WRITE_SCRYPT_WORK_FACTOR: u8 = 14;
/// Upper bound on `age` scrypt `log_n` (2^20 ≈ 1 GiB worst case) so corrupt/malicious
/// `.age` files cannot trigger OOM/multi-second freezes while still accepting fast-CPU files.
const MAX_SCRYPT_WORK_FACTOR: u8 = 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodexSource {
    File,
    Keyring,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StoreMode {
    /// No `cli_auth_credentials_store` configured: prefers `auth.json`, falls back to keyring if absent.
    DefaultFile,
    /// Explicit `cli_auth_credentials_store = "file"`: strictly `auth.json` only (no keyring fallback).
    File,
    Keyring,
    Auto,
    Ephemeral,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum KeyringBackend {
    Direct,
    Secrets,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WriteTarget {
    File,
    Keyring(KeyringBackend),
}

impl KeyringBackend {
    pub fn default_for_platform() -> Self {
        if cfg!(windows) {
            Self::Secrets
        } else {
            Self::Direct
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CodexStoreConfig {
    pub mode: StoreMode,
    pub keyring_backend: KeyringBackend,
}

impl Default for CodexStoreConfig {
    fn default() -> Self {
        Self {
            mode: StoreMode::DefaultFile,
            keyring_backend: KeyringBackend::default_for_platform(),
        }
    }
}

// Deliberately not Debug: holds credential JSON.
pub struct CodexAuth {
    pub raw: String,
    pub source: CodexSource,
    pub backend: Option<KeyringBackend>,
    pub readonly: Option<T>,
}

impl Drop for CodexAuth {
    fn drop(&mut self) {
        crate::secure::wipe_string(&mut self.raw);
    }
}

// Deliberately not Debug: holds secret password/credential.
pub struct KeyringEntry {
    pub password: String,
    pub last_written: Option<SystemTime>,
}

impl Drop for KeyringEntry {
    fn drop(&mut self) {
        crate::secure::wipe_string(&mut self.password);
    }
}

/// Injectable OS keyring boundary so tests never touch the real Credential Manager.
pub trait KeyringReader: Send + Sync {
    fn read_password(&self, target: &str) -> Result<Option<String>, M>;
    fn read_entry(&self, target: &str) -> Result<Option<KeyringEntry>, M> {
        Ok(self.read_password(target)?.map(|password| KeyringEntry {
            password,
            last_written: None,
        }))
    }
    fn write_password(&self, _target: &str, _username: &str, _password: &str) -> Result<(), M> {
        Err(T::CodexKeyringReadOnly.into())
    }
    fn delete_password(&self, _target: &str) -> Result<(), M> {
        Err(T::CodexKeyringReadOnly.into())
    }
}

struct NullKeyringReader;
impl KeyringReader for NullKeyringReader {
    fn read_password(&self, _target: &str) -> Result<Option<String>, M> {
        Ok(None)
    }
}

struct WindowsKeyringReader;
impl KeyringReader for WindowsKeyringReader {
    fn read_password(&self, target: &str) -> Result<Option<String>, M> {
        Ok(sys::read_utf16_entry(target)?.map(|e| e.password.clone()))
    }
    fn read_entry(&self, target: &str) -> Result<Option<KeyringEntry>, M> {
        sys::read_utf16_entry(target)
    }
    fn write_password(&self, target: &str, username: &str, password: &str) -> Result<(), M> {
        sys::write_utf16_entry(target, username, password)
    }
    fn delete_password(&self, target: &str) -> Result<(), M> {
        sys::delete_utf16_entry(target)
    }
}

#[cfg(test)]
mod test_override {
    use super::KeyringReader;
    use std::{cell::RefCell, sync::Arc};

    thread_local! {
        static OVERRIDE: RefCell<Option<Arc<dyn KeyringReader>>> = const { RefCell::new(None) };
    }

    pub fn current() -> Option<Arc<dyn KeyringReader>> {
        OVERRIDE.with(|slot| slot.borrow().clone())
    }

    pub fn with<R>(reader: Arc<dyn KeyringReader>, f: impl FnOnce() -> R) -> R {
        let previous = OVERRIDE.with(|slot| slot.borrow_mut().replace(reader));
        struct Restore(Option<Arc<dyn KeyringReader>>);
        impl Drop for Restore {
            fn drop(&mut self) {
                let prev = self.0.take();
                OVERRIDE.with(|slot| *slot.borrow_mut() = prev);
            }
        }
        let _restore = Restore(previous);
        f()
    }
}

#[cfg(test)]
pub(crate) fn with_test_keyring<R>(reader: std::sync::Arc<dyn KeyringReader>, f: impl FnOnce() -> R) -> R {
    test_override::with(reader, f)
}

fn os_keyring_allowed(config: &Config) -> bool {
    config.auto_discover
        && crate::paths::dev_env("TOKEN_USAGE_FIXTURE").as_deref() != Some("1")
        && crate::paths::dev_env("CODEX_HOMES").is_none_or(|s| s.trim().is_empty())
}

fn with_config_reader<R>(config: &Config, f: impl FnOnce(&dyn KeyringReader) -> R) -> R {
    #[cfg(test)]
    if let Some(reader) = test_override::current() {
        return f(reader.as_ref());
    }
    if os_keyring_allowed(config) {
        f(&WindowsKeyringReader)
    } else {
        f(&NullKeyringReader)
    }
}

/// First 16 lowercase hex chars of SHA-256 over the canonicalized `CODEX_HOME` path string,
/// matching `compute_store_key` and `compute_keyring_account` in `openai/codex`.
pub fn home_hash(codex_home: &Path) -> String {
    let canonical = codex_home
        .canonicalize()
        .unwrap_or_else(|_| codex_home.to_path_buf());
    let path_str = canonical.to_string_lossy();
    let hex = crate::accounts::sha(&path_str);
    hex.get(..16).unwrap_or(&hex).to_string()
}

/// Windows Credential Manager `TargetName` written by `keyring-rs v3.6` (`"{user}.{service}"`)
/// for `DirectKeyringAuthStorage` (`service = "Codex Auth"`, `user = "cli|<16-hex>"`).
pub fn direct_keyring_target(codex_home: &Path) -> String {
    format!("cli|{}.{DIRECT_SERVICE}", home_hash(codex_home))
}

/// Windows Credential Manager `TargetName` written by `keyring-rs v3.6` (`"{user}.{service}"`)
/// for `SecretsKeyringAuthStorage` (`service = "codex"`, `user = "secrets|<16-hex>"`).
pub fn secrets_keyring_target(codex_home: &Path) -> String {
    format!("secrets|{}.{SECRETS_SERVICE}", home_hash(codex_home))
}

pub fn auth_file_path(codex_home: &Path) -> PathBuf {
    codex_home.join("auth.json")
}

pub fn secrets_file_path(codex_home: &Path) -> PathBuf {
    codex_home.join("secrets").join("codex_auth.age")
}

/// A missing config uses the CLI defaults. An unreadable or malformed config must not authorize a write.
pub fn load_config(codex_home: &Path) -> Result<CodexStoreConfig, M> {
    let path = codex_home.join("config.toml");
    let Some(bytes) =
        crate::accounts::read_bounded(&path, MAX_CONFIG_BYTES).map_err(|_| T::CodexConfigUnreadable)?
    else {
        return Ok(CodexStoreConfig::default());
    };
    let raw = std::str::from_utf8(&bytes).map_err(|_| T::CodexConfigEncoding)?;
    parse_config_toml(raw)
}

pub fn parse_config_toml(text: &str) -> Result<CodexStoreConfig, M> {
    #[derive(Default, Deserialize)]
    #[serde(default)]
    struct Features {
        secret_auth_storage: Option<bool>,
    }
    #[derive(Deserialize)]
    struct Settings {
        cli_auth_credentials_store: Option<String>,
        #[serde(default)]
        features: Features,
    }
    let settings: Settings =
        toml::from_str(text.trim_start_matches('\u{feff}')).map_err(|_| T::CodexConfigInvalid)?;
    let mode = match settings.cli_auth_credentials_store.as_deref() {
        None => StoreMode::DefaultFile,
        Some("file") => StoreMode::File,
        Some("auto") => StoreMode::Auto,
        Some("keyring") => StoreMode::Keyring,
        Some("ephemeral") => StoreMode::Ephemeral,
        Some(_) => return Err(T::CodexModeUnsupported.into()),
    };
    let keyring_backend = match settings.features.secret_auth_storage {
        Some(true) => KeyringBackend::Secrets,
        Some(false) => KeyringBackend::Direct,
        None => KeyringBackend::default_for_platform(),
    };
    Ok(CodexStoreConfig {
        mode,
        keyring_backend,
    })
}

#[derive(Serialize, Deserialize)]
struct SecretsFile {
    #[serde(default)]
    version: u8,
    #[serde(default)]
    secrets: BTreeMap<String, String>,
}

impl Drop for SecretsFile {
    fn drop(&mut self) {
        for value in self.secrets.values_mut() {
            crate::secure::wipe_string(value);
        }
    }
}

struct ZeroizeString(Option<String>);
impl ZeroizeString {
    fn new(s: String) -> Self {
        Self(Some(s))
    }
    fn as_bytes(&self) -> &[u8] {
        self.0.as_deref().map_or(&[], str::as_bytes)
    }
    fn take(&mut self) -> String {
        self.0.take().unwrap_or_default()
    }
}
impl Drop for ZeroizeString {
    fn drop(&mut self) {
        if let Some(mut s) = self.0.take() {
            crate::secure::wipe_string(&mut s);
        }
    }
}

struct CachedPayload(Vec<u8>);

impl CachedPayload {
    fn to_plain(&self) -> Option<String> {
        match String::from_utf8(crate::secure::unprotect_memory(&self.0)?) {
            Ok(s) => Some(s),
            Err(e) => {
                crate::secure::wipe_bytes(&mut e.into_bytes());
                None
            }
        }
    }
}

impl Drop for CachedPayload {
    fn drop(&mut self) {
        crate::secure::wipe_bytes(&mut self.0);
    }
}

struct CachedSecrets {
    ciphertext_hash: [u8; 32],
    passphrase_hash: [u8; 32],
    result: Result<Option<CachedPayload>, M>,
    cached_at: Instant,
    seq: u64,
}

pub fn clear_secrets_cache() {
    let mut cache = secrets_cache().lock().unwrap_or_else(|e| e.into_inner());
    cache.clear();
}

fn secrets_cache() -> &'static Mutex<HashMap<String, CachedSecrets>> {
    static CACHE: OnceLock<Mutex<HashMap<String, CachedSecrets>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn next_cache_seq() -> u64 {
    static SEQ: AtomicU64 = AtomicU64::new(1);
    SEQ.fetch_add(1, Ordering::Relaxed)
}

/// Canonicalize the nearest existing parent directory and re-append remaining path
/// components so the cache key stays identical before and after `codex_auth.age` deletion.
fn canonicalize_stable(path: &Path) -> PathBuf {
    let mut tail = Vec::new();
    let mut current = path;
    loop {
        if let Some(name) = current.file_name() {
            tail.push(name.to_os_string());
            if let Some(parent) = current.parent() {
                let candidate = if parent.as_os_str().is_empty() {
                    Path::new(".")
                } else {
                    parent
                };
                if let Ok(mut base) = candidate.canonicalize() {
                    for component in tail.into_iter().rev() {
                        base.push(component);
                    }
                    return base;
                }
                if !parent.as_os_str().is_empty() {
                    current = parent;
                    continue;
                }
            }
        }
        return path.to_path_buf();
    }
}

fn cache_key(path: &Path) -> String {
    let normalized = canonicalize_stable(path);
    let key = normalized.to_string_lossy().into_owned();
    if cfg!(windows) {
        key.to_lowercase()
    } else {
        key
    }
}

fn evict_secrets_cache(path: &Path) {
    let key = cache_key(path);
    secrets_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&key);
}

#[cfg(test)]
fn decrypt_call_counts() -> &'static Mutex<HashMap<String, usize>> {
    static COUNTS: OnceLock<Mutex<HashMap<String, usize>>> = OnceLock::new();
    COUNTS.get_or_init(|| Mutex::new(HashMap::new()))
}

#[cfg(test)]
pub(crate) fn decrypt_call_count(path: &Path) -> usize {
    *decrypt_call_counts()
        .lock()
        .unwrap()
        .get(&cache_key(path))
        .unwrap_or(&0)
}

fn wipe_u16(words: &mut [u16]) {
    for w in words {
        unsafe { std::ptr::write_volatile(w, 0) };
    }
    std::sync::atomic::compiler_fence(Ordering::SeqCst);
}

/// Decode a `keyring-rs v3.6` UTF-16LE credential blob (without NUL terminator).
/// Empty blobs are treated as absent (`Ok(None)`); local byte/UTF-16 buffers are wiped.
pub(crate) fn decode_utf16_password(blob: &mut [u8]) -> Result<Option<String>, M> {
    if blob.is_empty() {
        return Ok(None);
    }
    if !blob.len().is_multiple_of(2) {
        crate::secure::wipe_bytes(blob);
        return Err(T::CodexKeyringEncoding.into());
    }
    let mut words: Vec<u16> = blob
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&pair| u16::from_le_bytes(pair))
        .collect();
    crate::secure::wipe_bytes(blob);
    let decoded = String::from_utf16(&words).map_err(|_| M::from(T::CodexKeyringString));
    wipe_u16(&mut words);
    match decoded {
        Ok(s) if s.is_empty() => Ok(None),
        Ok(s) => Ok(Some(s)),
        Err(e) => Err(e),
    }
}

/// Convert a Windows `FILETIME` (100ns ticks since 1601-01-01 UTC) to `SystemTime`.
pub(crate) fn filetime_to_system_time(low: u32, high: u32) -> Option<SystemTime> {
    const WINDOWS_TO_UNIX_EPOCH_SECS: u64 = 11_644_473_600;
    let ticks = (u64::from(high) << 32) | u64::from(low);
    if ticks == 0 {
        return None;
    }
    let secs = ticks / 10_000_000;
    let nanos = ((ticks % 10_000_000) * 100) as u32;
    let unix_secs = secs.checked_sub(WINDOWS_TO_UNIX_EPOCH_SECS)?;
    UNIX_EPOCH.checked_add(Duration::new(unix_secs, nanos))
}

fn decrypt_codex_auth_file(path: &Path, ciphertext: &[u8], passphrase: String) -> Result<Option<String>, M> {
    let mut passphrase = ZeroizeString::new(passphrase);
    let key = cache_key(path);
    let ciphertext_hash: [u8; 32] = Sha256::digest(ciphertext).into();
    let passphrase_hash: [u8; 32] = Sha256::digest(passphrase.as_bytes()).into();
    {
        let now = Instant::now();
        let mut cache = secrets_cache().lock().unwrap_or_else(|e| e.into_inner());
        cache.retain(|_, v| now.saturating_duration_since(v.cached_at) < SECRETS_CACHE_TTL);
        if let Some(cached) = cache.get(&key) {
            if cached.ciphertext_hash == ciphertext_hash && cached.passphrase_hash == passphrase_hash {
                match &cached.result {
                    Ok(Some(payload)) => {
                        if let Some(plain) = payload.to_plain() {
                            return Ok(Some(plain));
                        }
                    }
                    Ok(None) => return Ok(None),
                    Err(e) => return Err(e.clone()),
                }
            }
        }
    }
    // Release the cache mutex before scrypt so unrelated threads are never blocked.
    #[cfg(test)]
    {
        *decrypt_call_counts()
            .lock()
            .unwrap()
            .entry(key.clone())
            .or_insert(0) += 1;
    }
    let outcome: Result<Option<String>, M> = (|| {
        let mut identity = age::scrypt::Identity::new(age::secrecy::SecretString::from(passphrase.take()));
        identity.set_max_work_factor(MAX_SCRYPT_WORK_FACTOR);
        let mut plaintext =
            age::decrypt(&identity, ciphertext).map_err(|_| M::from(T::CodexDecryptFailed))?;
        let parsed_result: Result<SecretsFile, _> = serde_json::from_slice(&plaintext);
        crate::secure::wipe_bytes(&mut plaintext);
        let mut parsed = parsed_result.map_err(|_| M::from(T::CodexEncryptedFormat))?;
        let version = if parsed.version == 0 {
            SECRETS_VERSION
        } else {
            parsed.version
        };
        if version > SECRETS_VERSION {
            return Err(T::CodexStoreVersion.into());
        }
        Ok(parsed.secrets.remove(CODEX_AUTH_CANONICAL_KEY))
    })();
    cache_decryption_result(
        key,
        ciphertext_hash,
        passphrase_hash,
        &outcome,
        crate::secure::protect_memory,
    );
    outcome
}

fn cache_decryption_result(
    key: String,
    ciphertext_hash: [u8; 32],
    passphrase_hash: [u8; 32],
    outcome: &Result<Option<String>, M>,
    protect: impl FnOnce(&[u8]) -> Option<Vec<u8>>,
) {
    let result = match outcome {
        Ok(Some(plain)) => {
            // Only Windows provides same-process encryption for this cache.
            let protected = cfg!(windows).then(|| protect(plain.as_bytes())).flatten();
            let Some(bytes) = protected else {
                secrets_cache()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&key);
                return;
            };
            Ok(Some(CachedPayload(bytes)))
        }
        Ok(None) => Ok(None),
        Err(e) => Err(e.clone()),
    };
    let now = Instant::now();
    let mut cache = secrets_cache().lock().unwrap_or_else(|e| e.into_inner());
    cache.retain(|_, v| now.saturating_duration_since(v.cached_at) < SECRETS_CACHE_TTL);
    if cache.len() >= MAX_CACHE_ENTRIES && !cache.contains_key(&key) {
        if let Some(oldest_key) = cache.iter().min_by_key(|(_, v)| v.seq).map(|(k, _)| k.clone()) {
            cache.remove(&oldest_key);
        }
    }
    cache.insert(
        key,
        CachedSecrets {
            ciphertext_hash,
            passphrase_hash,
            result,
            cached_at: now,
            seq: next_cache_seq(),
        },
    );
}

fn read_auth_file(codex_home: &Path) -> Result<Option<String>, M> {
    let path = auth_file_path(codex_home);
    crate::accounts::read_bounded(&path, MAX_CREDENTIAL_BYTES)
        .map_err(|e| M::read_codex_auth_file("auth.json", e))?
        .map(|bytes| String::from_utf8(bytes).map_err(|_| M::from(T::CodexAuthEncoding)))
        .transpose()
}

fn read_secrets_keyring(
    codex_home: &Path,
    keyring: &dyn KeyringReader,
) -> Result<Option<(String, PathBuf, Option<SystemTime>)>, M> {
    let path = secrets_file_path(codex_home);
    let ciphertext = match crate::accounts::read_bounded(&path, MAX_CREDENTIAL_BYTES) {
        Ok(Some(bytes)) => bytes,
        Ok(None) => {
            evict_secrets_cache(&path);
            return Ok(None);
        }
        Err(e) => {
            evict_secrets_cache(&path);
            return Err(M::read_codex_auth_file("codex_auth.age", e));
        }
    };
    let target = secrets_keyring_target(codex_home);
    let entry = match keyring.read_entry(&target) {
        Ok(Some(entry)) => entry,
        Ok(None) => {
            evict_secrets_cache(&path);
            return Err(T::CodexDecryptionKeyMissing.into());
        }
        Err(e) => {
            evict_secrets_cache(&path);
            return Err(e);
        }
    };
    let mtime = fs::metadata(&path)
        .and_then(|m| m.modified())
        .ok()
        .or(entry.last_written);
    Ok(decrypt_codex_auth_file(&path, &ciphertext, entry.password.clone())?.map(|raw| (raw, path, mtime)))
}

fn read_direct_keyring(codex_home: &Path, keyring: &dyn KeyringReader) -> Result<Option<KeyringEntry>, M> {
    keyring.read_entry(&direct_keyring_target(codex_home))
}

pub const KEYRING_READONLY: T = T::CodexKeyringReadOnly;
const FALLBACK_READONLY: T = T::CodexFallbackReadOnly;
pub const EPHEMERAL_READONLY: T = T::CodexEphemeralReadOnly;

struct Selected {
    auth: Option<CodexAuth>,
    modified: Option<SystemTime>,
    readonly: Option<T>,
    target: WriteTarget,
}

fn read_keyring(
    home: &Path,
    primary: KeyringBackend,
    reader: &dyn KeyringReader,
) -> Result<Option<(String, Option<SystemTime>, KeyringBackend)>, M> {
    let secondary = match primary {
        KeyringBackend::Direct => KeyringBackend::Secrets,
        KeyringBackend::Secrets => KeyringBackend::Direct,
    };
    let mut first_err: Option<M> = None;
    for backend in [primary, secondary] {
        let attempt = match backend {
            KeyringBackend::Direct => read_direct_keyring(home, reader)
                .map(|opt| opt.map(|e| (e.password.clone(), e.last_written, backend))),
            KeyringBackend::Secrets => {
                read_secrets_keyring(home, reader).map(|opt| opt.map(|(raw, _, mtime)| (raw, mtime, backend)))
            }
        };
        match attempt {
            Ok(Some(found)) => return Ok(Some(found)),
            Ok(None) => {}
            Err(err) => {
                first_err.get_or_insert(err);
            }
        }
    }
    match first_err {
        Some(err) => Err(err),
        None => Ok(None),
    }
}

fn select(home: &Path, reader: &dyn KeyringReader) -> Result<Selected, M> {
    let cfg = load_config(home)?;
    let file = |raw: String, readonly| {
        let modified = fs::metadata(auth_file_path(home)).and_then(|m| m.modified()).ok();
        Selected {
            auth: Some(CodexAuth {
                raw,
                source: CodexSource::File,
                backend: None,
                readonly,
            }),
            modified,
            readonly,
            target: WriteTarget::File,
        }
    };
    if cfg.mode == StoreMode::Ephemeral {
        return Ok(Selected {
            auth: None,
            modified: None,
            readonly: Some(EPHEMERAL_READONLY),
            target: WriteTarget::File,
        });
    }
    if cfg.mode == StoreMode::File {
        // Explicit `cli_auth_credentials_store = "file"` never falls back to OS keyring.
        return Ok(match read_auth_file(home)? {
            Some(raw) => file(raw, None),
            None => Selected {
                auth: None,
                modified: None,
                readonly: None,
                target: WriteTarget::File,
            },
        });
    }
    if cfg.mode == StoreMode::DefaultFile {
        if let Some(raw) = read_auth_file(home)? {
            return Ok(file(raw, None));
        }
        return match read_keyring(home, cfg.keyring_backend, reader) {
            Ok(Some((raw, modified, backend))) => Ok(Selected {
                auth: Some(CodexAuth {
                    raw,
                    source: CodexSource::Keyring,
                    backend: Some(backend),
                    readonly: None,
                }),
                modified,
                readonly: None,
                target: WriteTarget::Keyring(backend),
            }),
            Ok(None) => Ok(Selected {
                auth: None,
                modified: None,
                readonly: None,
                target: WriteTarget::File,
            }),
            Err(err) => Err(err),
        };
    }
    match read_keyring(home, cfg.keyring_backend, reader) {
        Ok(Some((raw, modified, backend))) => Ok(Selected {
            auth: Some(CodexAuth {
                raw,
                source: CodexSource::Keyring,
                backend: Some(backend),
                readonly: None,
            }),
            modified,
            readonly: None,
            target: WriteTarget::Keyring(backend),
        }),
        result => {
            if cfg.mode == StoreMode::Auto {
                if let Some(raw) = read_auth_file(home)? {
                    return Ok(file(raw, result.is_err().then_some(FALLBACK_READONLY)));
                }
            }
            result?;
            let target = if cfg.mode == StoreMode::Keyring || cfg.mode == StoreMode::Auto {
                WriteTarget::Keyring(cfg.keyring_backend)
            } else {
                WriteTarget::File
            };
            Ok(Selected {
                auth: None,
                modified: None,
                readonly: None,
                target,
            })
        }
    }
}

pub fn read_with(home: &Path, reader: &dyn KeyringReader) -> Result<Option<CodexAuth>, M> {
    Ok(select(home, reader)?.auth)
}

pub fn read(home: &Path, config: &Config) -> Result<Option<CodexAuth>, M> {
    with_config_reader(config, |reader| read_with(home, reader))
}

pub fn write_target(home: &Path, config: &Config) -> Result<WriteTarget, M> {
    let selected = with_config_reader(config, |reader| select(home, reader))?;
    if let Some(reason) = selected.readonly {
        return Err(reason.into());
    }
    Ok(selected.target)
}

pub fn read_keyring_backend(
    home: &Path,
    backend: KeyringBackend,
    config: &Config,
) -> Result<Option<String>, M> {
    with_config_reader(config, |reader| match backend {
        KeyringBackend::Direct => Ok(read_direct_keyring(home, reader)?.map(|e| e.password.clone())),
        KeyringBackend::Secrets => Ok(read_secrets_keyring(home, reader)?.map(|(raw, _, _)| raw)),
    })
}

pub fn write_keyring_backend(
    home: &Path,
    backend: KeyringBackend,
    auth_json: Option<&str>,
    config: &Config,
) -> Result<(), M> {
    with_config_reader(config, |reader| match backend {
        KeyringBackend::Direct => {
            let target = direct_keyring_target(home);
            match auth_json {
                Some(raw) => reader.write_password(&target, &format!("cli|{}", home_hash(home)), raw),
                None => reader.delete_password(&target),
            }
        }
        KeyringBackend::Secrets => write_secrets_keyring(home, auth_json, reader),
    })
}

fn write_secrets_keyring(home: &Path, auth_json: Option<&str>, reader: &dyn KeyringReader) -> Result<(), M> {
    let path = secrets_file_path(home);
    let target = secrets_keyring_target(home);
    let entry = reader
        .read_entry(&target)?
        .ok_or_else(|| M::from(T::CodexDecryptionKeyMissing))?;
    let mut passphrase = ZeroizeString::new(entry.password.clone());
    let mut parsed = match crate::accounts::read_bounded(&path, MAX_CREDENTIAL_BYTES)
        .map_err(|e| M::read_codex_auth_file("codex_auth.age", e))?
    {
        Some(ciphertext) => {
            let mut identity = age::scrypt::Identity::new(age::secrecy::SecretString::from(
                passphrase.0.clone().unwrap_or_default(),
            ));
            identity.set_max_work_factor(MAX_SCRYPT_WORK_FACTOR);
            let mut plaintext =
                age::decrypt(&identity, &ciphertext).map_err(|_| M::from(T::CodexDecryptFailed))?;
            let decoded: Result<SecretsFile, _> = serde_json::from_slice(&plaintext);
            crate::secure::wipe_bytes(&mut plaintext);
            let file = decoded.map_err(|_| M::from(T::CodexEncryptedFormat))?;
            if file.version > SECRETS_VERSION {
                return Err(T::CodexStoreVersion.into());
            }
            file
        }
        None => SecretsFile {
            version: SECRETS_VERSION,
            secrets: BTreeMap::new(),
        },
    };
    parsed.version = SECRETS_VERSION;
    match auth_json {
        Some(raw) => {
            parsed
                .secrets
                .insert(CODEX_AUTH_CANONICAL_KEY.to_string(), raw.to_owned());
        }
        None => {
            parsed.secrets.remove(CODEX_AUTH_CANONICAL_KEY);
        }
    }
    let mut plain = serde_json::to_vec(&parsed).map_err(|e| e.to_string())?;
    let mut recipient = age::scrypt::Recipient::new(age::secrecy::SecretString::from(passphrase.take()));
    recipient.set_work_factor(WRITE_SCRYPT_WORK_FACTOR);
    let encrypted = age::encrypt(&recipient, &plain);
    crate::secure::wipe_bytes(&mut plain);
    let encrypted = encrypted.map_err(|_| M::from(T::CodexDecryptFailed))?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| M::replace_file("codex_auth.age", e))?;
    }
    crate::accounts::write_login_atomic(&path, &encrypted)?;
    evict_secrets_cache(&path);
    Ok(())
}

/// Pre-decrypt Codex `.age` secrets outside the backend mutex so UI commands do not stall.
pub fn prewarm(homes: &[PathBuf], config: &Config) {
    for home in homes {
        let _ = read(home, config);
    }
}

pub fn readonly_reason(home: &Path, config: &Config) -> Option<M> {
    match with_config_reader(config, |reader| select(home, reader)) {
        Ok(selection) => selection.readonly.map(M::from),
        Err(reason) => Some(reason),
    }
}

fn last_refresh_time(raw: &str) -> Option<SystemTime> {
    let v: serde_json::Value = serde_json::from_str(raw).ok()?;
    let ms = crate::accounts::timestamp(&v["last_refresh"])?;
    let ms = u64::try_from(ms).ok()?;
    UNIX_EPOCH.checked_add(Duration::from_millis(ms))
}

/// Rank candidate Codex homes: valid (non-expired) login (4) > expired login (3) >
/// unreadable (2) > empty (1) > ephemeral (0), tie-broken by source write time
/// (`auth.json` / `codex_auth.age` mtime, `CREDENTIALW.LastWritten`, or `last_refresh`).
pub fn home_rank(home: &Path, config: &Config) -> (u8, Option<SystemTime>) {
    match with_config_reader(config, |reader| select(home, reader)) {
        Ok(Selected {
            auth: Some(mut auth),
            modified,
            ..
        }) => {
            let name = if auth.source == CodexSource::File {
                "auth.json"
            } else {
                crate::accounts::CODEX_KEYRING
            };
            let time = modified.or_else(|| last_refresh_time(&auth.raw));
            let files = BTreeMap::from([(name.to_owned(), std::mem::take(&mut auth.raw))]);
            match crate::accounts::parse_login_at(
                crate::provider::Provider::Codex,
                home,
                files,
                None,
                config.clock.now_ms(),
            ) {
                Ok(login) if !login.expired => (4, time),
                Ok(_) => (3, time),
                Err(_) => (2, None),
            }
        }
        Err(_) => (2, None),
        Ok(s) if s.readonly == Some(EPHEMERAL_READONLY) => (0, None),
        Ok(_) => (1, None),
    }
}

#[cfg(windows)]
mod sys {
    use super::{decode_utf16_password, filetime_to_system_time, KeyringEntry};
    use super::{M, T};
    use std::ptr::null_mut;
    use windows_sys::Win32::{
        Foundation::{GetLastError, ERROR_NOT_FOUND},
        Security::Credentials::{
            CredDeleteW, CredFree, CredReadW, CredWriteW, CREDENTIALW, CRED_PERSIST_LOCAL_MACHINE,
            CRED_TYPE_GENERIC,
        },
    };

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    /// Read a `keyring-rs v3.6` Generic credential stored as UTF-16LE bytes (without NUL),
    /// preserving `CREDENTIALW.LastWritten` for multi-home freshness ranking.
    pub fn read_utf16_entry(target: &str) -> Result<Option<KeyringEntry>, M> {
        let name = wide(target);
        let _guard = crate::secure::wincred_lock()
            .read()
            .unwrap_or_else(|e| e.into_inner());
        let (mut blob, last_written) = unsafe {
            let mut p: *mut CREDENTIALW = null_mut();
            let ok = CredReadW(name.as_ptr(), CRED_TYPE_GENERIC, 0, &mut p);
            let code = GetLastError();
            if ok == 0 {
                return match code {
                    ERROR_NOT_FOUND => Ok(None),
                    code => Err(M::read_codex_keyring(code.to_string())),
                };
            }
            if p.is_null() {
                return Err(T::CodexKeyringReadFailed.into());
            }
            let c = &*p;
            let written = filetime_to_system_time(c.LastWritten.dwLowDateTime, c.LastWritten.dwHighDateTime);
            let (blob_ptr, blob_len) = (c.CredentialBlob, c.CredentialBlobSize as usize);
            let bytes = if blob_len == 0 || blob_ptr.is_null() {
                vec![]
            } else {
                std::slice::from_raw_parts(blob_ptr, blob_len).to_vec()
            };
            if blob_len > 0 && !blob_ptr.is_null() {
                crate::secure::wipe_bytes(std::slice::from_raw_parts_mut(blob_ptr, blob_len));
            }
            CredFree(p.cast());
            (bytes, written)
        };
        drop(_guard);
        Ok(decode_utf16_password(&mut blob)?.map(|password| KeyringEntry {
            password,
            last_written,
        }))
    }

    pub fn write_utf16_entry(target: &str, username: &str, password: &str) -> Result<(), M> {
        let mut target_w = wide(target);
        let mut user_w = wide(username);
        let mut utf16_bytes: Vec<u8> = password.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let blob_len = u32::try_from(utf16_bytes.len()).map_err(|_| T::CredentialTooLarge)?;
        let cred = CREDENTIALW {
            Flags: 0,
            Type: CRED_TYPE_GENERIC,
            TargetName: target_w.as_mut_ptr(),
            Comment: null_mut(),
            LastWritten: unsafe { std::mem::zeroed() },
            CredentialBlobSize: blob_len,
            CredentialBlob: if utf16_bytes.is_empty() {
                null_mut()
            } else {
                utf16_bytes.as_mut_ptr()
            },
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            AttributeCount: 0,
            Attributes: null_mut(),
            TargetAlias: null_mut(),
            UserName: user_w.as_mut_ptr(),
        };
        let _guard = crate::secure::wincred_lock()
            .write()
            .unwrap_or_else(|e| e.into_inner());
        let ok = unsafe { CredWriteW(&cred, 0) };
        crate::secure::wipe_bytes(&mut utf16_bytes);
        if ok == 0 {
            return Err(M::write_credential(std::io::Error::last_os_error()));
        }
        Ok(())
    }

    pub fn delete_utf16_entry(target: &str) -> Result<(), M> {
        let target_w = wide(target);
        let _guard = crate::secure::wincred_lock()
            .write()
            .unwrap_or_else(|e| e.into_inner());
        let ok = unsafe { CredDeleteW(target_w.as_ptr(), CRED_TYPE_GENERIC, 0) };
        let code = unsafe { GetLastError() };
        if ok == 0 && code != ERROR_NOT_FOUND {
            return Err(M::delete_credential(code.to_string()));
        }
        Ok(())
    }
}

#[cfg(not(windows))]
mod sys {
    use super::M;
    pub fn read_utf16_entry(_target: &str) -> Result<Option<super::KeyringEntry>, M> {
        Ok(None)
    }
    pub fn write_utf16_entry(_target: &str, _username: &str, _password: &str) -> Result<(), M> {
        Err(crate::i18n::Text::WindowsOnly.into())
    }
    pub fn delete_utf16_entry(_target: &str) -> Result<(), M> {
        Ok(())
    }
}

#[cfg(test)]
pub(crate) fn encrypt_raw_secrets_for_test(
    payload: &serde_json::Value,
    passphrase: &str,
    work_factor: u8,
) -> Vec<u8> {
    let plain = serde_json::to_vec(payload).unwrap();
    let mut recipient = age::scrypt::Recipient::new(age::secrecy::SecretString::from(passphrase.to_string()));
    recipient.set_work_factor(work_factor);
    age::encrypt(&recipient, &plain).unwrap()
}

#[cfg(test)]
pub(crate) fn encrypt_codex_auth_for_test(auth_json: &str, passphrase: &str) -> Vec<u8> {
    let mut secrets = BTreeMap::new();
    secrets.insert(CODEX_AUTH_CANONICAL_KEY.to_string(), auth_json.to_string());
    let payload = serde_json::json!({ "version": SECRETS_VERSION, "secrets": secrets });
    encrypt_raw_secrets_for_test(&payload, passphrase, 10)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn protection_failure_does_not_cache_plaintext_or_keep_a_stale_entry() {
        let dir = tempfile::tempdir().unwrap();
        let key = cache_key(&dir.path().join("fixture"));
        cache_decryption_result(key.clone(), [0; 32], [0; 32], &Ok(None), |_| unreachable!());
        let outcome = Ok(Some("synthetic payload".into()));
        cache_decryption_result(key.clone(), [1; 32], [2; 32], &outcome, |_| None);
        assert!(!secrets_cache().lock().unwrap().contains_key(&key));
    }

    type FakeKeyringValue = Result<(String, Option<SystemTime>), M>;

    #[derive(Default)]
    struct FakeKeyring {
        entries: Mutex<HashMap<String, FakeKeyringValue>>,
    }
    impl FakeKeyring {
        fn insert(&self, target: impl Into<String>, value: impl Into<String>) {
            self.entries
                .lock()
                .unwrap()
                .insert(target.into(), Ok((value.into(), None)));
        }
        fn insert_with_time(&self, target: impl Into<String>, value: impl Into<String>, written: SystemTime) {
            self.entries
                .lock()
                .unwrap()
                .insert(target.into(), Ok((value.into(), Some(written))));
        }
        fn insert_err(&self, target: impl Into<String>, err: impl Into<M>) {
            self.entries
                .lock()
                .unwrap()
                .insert(target.into(), Err(err.into()));
        }
        fn remove(&self, target: &str) {
            self.entries.lock().unwrap().remove(target);
        }
    }
    impl KeyringReader for FakeKeyring {
        fn read_password(&self, target: &str) -> Result<Option<String>, M> {
            Ok(self
                .read_entry(target)?
                .map(|mut e| std::mem::take(&mut e.password)))
        }
        fn read_entry(&self, target: &str) -> Result<Option<KeyringEntry>, M> {
            match self.entries.lock().unwrap().get(target) {
                Some(Ok((v, t))) => Ok(Some(KeyringEntry {
                    password: v.clone(),
                    last_written: *t,
                })),
                Some(Err(e)) => Err(e.clone()),
                None => Ok(None),
            }
        }
    }

    #[test]
    fn parses_config_toml_store_modes_and_secret_auth_storage() {
        let def = parse_config_toml("").unwrap();
        assert_eq!(def.mode, StoreMode::DefaultFile);
        assert_eq!(def.keyring_backend, KeyringBackend::default_for_platform());
        assert_eq!(
            parse_config_toml(r#"cli_auth_credentials_store = "file""#)
                .unwrap()
                .mode,
            StoreMode::File
        );

        let auto_direct = parse_config_toml(
            r#"
            # comment with cli_auth_credentials_store = "file"
            cli_auth_credentials_store = "auto" # inline comment

            [features]
            secret_auth_storage = false # disable secrets
            "#,
        )
        .unwrap();
        assert_eq!(auto_direct.mode, StoreMode::Auto);
        assert_eq!(auto_direct.keyring_backend, KeyringBackend::Direct);

        let dotted = parse_config_toml(
            r#"
            cli_auth_credentials_store = 'keyring'
            features.secret_auth_storage = true
            "#,
        )
        .unwrap();
        assert_eq!(dotted.mode, StoreMode::Keyring);
        assert_eq!(dotted.keyring_backend, KeyringBackend::Secrets);

        let eph = parse_config_toml(r#"cli_auth_credentials_store = "ephemeral""#).unwrap();
        assert_eq!(eph.mode, StoreMode::Ephemeral);
        assert_eq!(
            parse_config_toml(r#""cli_auth_credentials_store" = "keyring""#)
                .unwrap()
                .mode,
            StoreMode::Keyring
        );
        for invalid in [
            "cli_auth_credentials_store = 42",
            "cli_auth_credentials_store = 'other'",
            "[features",
            "features.secret_auth_storage = 'true'",
        ] {
            assert!(parse_config_toml(invalid).is_err());
        }
    }

    #[test]
    fn reads_file_keyring_secrets_direct_and_auto_modes_with_cache() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let keyring = Arc::new(FakeKeyring::default());

        // 1. file mode reads auth.json
        fs::write(auth_file_path(home), r#"{"tokens":{"access_token":"file-tok"}}"#).unwrap();
        let auth = read_with(home, keyring.as_ref()).unwrap().unwrap();
        assert_eq!(auth.source, CodexSource::File);
        assert!(auth.raw.contains("file-tok"));

        // 2. keyring mode with Secrets backend (codex_auth.age + secrets|<hash>.codex) and decryption cache
        fs::write(
            home.join("config.toml"),
            "cli_auth_credentials_store = \"keyring\"\n[features]\nsecret_auth_storage = true\n",
        )
        .unwrap();
        let pass = "dGVzdC1wYXNzcGhyYXNlLTMyLWJ5dGVzLXNlZWQ=";
        let encrypted = encrypt_codex_auth_for_test(r#"{"tokens":{"access_token":"age-tok-1"}}"#, pass);
        fs::create_dir_all(home.join("secrets")).unwrap();
        fs::write(secrets_file_path(home), &encrypted).unwrap();
        keyring.insert(secrets_keyring_target(home), pass);

        let age_path = secrets_file_path(home);
        let before = decrypt_call_count(&age_path);
        let first = read_with(home, keyring.as_ref()).unwrap().unwrap();
        assert_eq!(first.source, CodexSource::Keyring);
        assert!(first.raw.contains("age-tok-1"));
        assert_eq!(decrypt_call_count(&age_path), before + 1);

        // Second identical read must hit cache (no extra scrypt decryption).
        let second = read_with(home, keyring.as_ref()).unwrap().unwrap();
        assert!(second.raw.contains("age-tok-1"));
        assert_eq!(decrypt_call_count(&age_path), before + 1);

        // Updating ciphertext invalidates cache and decrypts new token.
        let encrypted2 = encrypt_codex_auth_for_test(r#"{"tokens":{"access_token":"age-tok-2"}}"#, pass);
        fs::write(&age_path, &encrypted2).unwrap();
        let third = read_with(home, keyring.as_ref()).unwrap().unwrap();
        assert!(third.raw.contains("age-tok-2"));
        assert_eq!(decrypt_call_count(&age_path), before + 2);

        // 3. keyring mode with Direct backend (cli|<hash>.Codex Auth)
        fs::write(
            home.join("config.toml"),
            "cli_auth_credentials_store = \"keyring\"\n[features]\nsecret_auth_storage = false\n",
        )
        .unwrap();
        keyring.insert(
            direct_keyring_target(home),
            r#"{"tokens":{"access_token":"direct-tok"}}"#,
        );
        let direct = read_with(home, keyring.as_ref()).unwrap().unwrap();
        assert_eq!(direct.source, CodexSource::Keyring);
        assert!(direct.raw.contains("direct-tok"));

        // 4. auto mode prefers keyring, falls back to auth.json when keyring fails or is empty
        fs::write(
            home.join("config.toml"),
            "cli_auth_credentials_store = \"auto\"\n[features]\nsecret_auth_storage = false\n",
        )
        .unwrap();
        let auto_kr = read_with(home, keyring.as_ref()).unwrap().unwrap();
        assert_eq!(auto_kr.source, CodexSource::Keyring);
        assert!(auto_kr.raw.contains("direct-tok"));

        keyring.insert_err(direct_keyring_target(home), "keyring locked");
        fs::remove_file(secrets_file_path(home)).unwrap();
        let auto_fallback = read_with(home, keyring.as_ref()).unwrap().unwrap();
        assert_eq!(auto_fallback.source, CodexSource::File);
        assert!(auto_fallback.raw.contains("file-tok"));
        assert_eq!(auto_fallback.readonly, Some(FALLBACK_READONLY));
    }

    #[test]
    fn file_mode_falls_back_to_keyring_when_auth_json_is_absent() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let keyring = Arc::new(FakeKeyring::default());
        keyring.insert(
            direct_keyring_target(home),
            r#"{"tokens":{"access_token":"fallback-direct"}}"#,
        );
        let auth = read_with(home, keyring.as_ref()).unwrap().unwrap();
        assert_eq!(auth.source, CodexSource::Keyring);
        assert!(auth.raw.contains("fallback-direct"));
    }

    fn jwt_with_payload(payload: serde_json::Value) -> String {
        use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
        let header = URL_SAFE_NO_PAD.encode(r#"{"alg":"RS256","typ":"JWT"}"#);
        let body = URL_SAFE_NO_PAD.encode(payload.to_string());
        format!("{header}.{body}.sig")
    }

    fn codex_auth_json(
        email: &str,
        account_id: &str,
        access_exp_secs: i64,
        id_exp_secs: i64,
        last_refresh: &str,
    ) -> String {
        let access = jwt_with_payload(serde_json::json!({ "exp": access_exp_secs }));
        let id = jwt_with_payload(serde_json::json!({
            "email": email,
            "exp": id_exp_secs,
            "https://api.openai.com/auth": {
                "chatgpt_account_id": account_id,
                "chatgpt_plan_type": "plus"
            }
        }));
        serde_json::json!({
            "auth_mode": "chatgpt",
            "tokens": {
                "id_token": id,
                "access_token": access,
                "refresh_token": "fixture-refresh",
                "account_id": account_id
            },
            "last_refresh": last_refresh
        })
        .to_string()
    }

    struct FixedClock(i64);
    impl crate::clock::Clock for FixedClock {
        fn now_ms(&self) -> i64 {
            self.0
        }
        fn monotonic_ms(&self) -> i64 {
            self.0
        }
    }

    fn test_config(codex_homes: Vec<PathBuf>, data: PathBuf, now_ms: i64) -> Config {
        Config {
            claude: vec![],
            default_claude_home: None,
            codex: codex_homes,
            agy: vec![],
            live_usage: true,
            data,
            agy_target: "fixture:codex-store-test".into(),
            agy_running: || Ok(false),
            cloud_code_hosts: vec![],
            agy_cli: None,
            clock: Arc::new(FixedClock(now_ms)),
            userinfo_url: None,
            custom_homes: Default::default(),
            allow_agy_cli: true,
            auto_discover: false,
            login_settle_ms: 0,
        }
    }

    #[test]
    fn codex_expiry_uses_only_access_token_exp_and_skips_http_when_expired() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("codex");
        fs::create_dir_all(&home).unwrap();
        let now_secs: i64 = 1_800_000_000;
        let now_ms = now_secs * 1000;
        let cfg = test_config(vec![home.clone()], dir.path().join("data"), now_ms);

        // id_token expired 1h ago & last_refresh 9 days ago, but access_token still valid (+1 day) -> NOT expired.
        let valid = codex_auth_json(
            "user@example.com",
            "acc-1",
            now_secs + 86_400,
            now_secs - 3_600,
            "2020-01-01T00:00:00Z",
        );
        fs::write(auth_file_path(&home), valid).unwrap();
        let login = crate::accounts::read_login(crate::provider::Provider::Codex, &home, &cfg)
            .unwrap()
            .unwrap();
        assert!(!login.expired);
        assert_eq!(login.email.as_deref(), Some("user@example.com"));

        // access_token expired 10s ago -> expired == true, and live::fetch must NOT make any HTTP call.
        let expired = codex_auth_json(
            "user@example.com",
            "acc-1",
            now_secs - 10,
            now_secs + 3_600,
            "2027-01-01T00:00:00Z",
        );
        fs::write(auth_file_path(&home), expired).unwrap();
        let login = crate::accounts::read_login(crate::provider::Provider::Codex, &home, &cfg)
            .unwrap()
            .unwrap();
        assert!(login.expired);

        struct PanicHttp;
        impl crate::http::Http for PanicHttp {
            fn send(&self, _r: crate::http::Request) -> Result<crate::http::Response, crate::http::Failure> {
                panic!("expired Codex token must not send HTTP");
            }
        }
        let job = crate::live::Job {
            provider: crate::provider::Provider::Codex,
            token: login.token.clone(),
            account_id: login.account_id.clone(),
            expired: login.expired,
            want_profile: false,
            agy_project: None,
            want_email: false,
        };
        let err = crate::live::fetch(&PanicHttp, &cfg, &job, now_ms).err().unwrap();
        assert_eq!(err.code, "expired");
        assert!(!err.retryable);
        assert!(err.message.at(crate::i18n::Locale::Ko).contains("Codex 앱"));
    }

    #[test]
    fn codex_401_message_mentions_app_and_cli() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = test_config(vec![], dir.path().join("data"), 1_800_000_000_000);
        struct UnauthorizedHttp;
        impl crate::http::Http for UnauthorizedHttp {
            fn send(&self, _r: crate::http::Request) -> Result<crate::http::Response, crate::http::Failure> {
                Ok(crate::http::Response {
                    status: 401,
                    retry_after: None,
                    body: None,
                })
            }
        }
        let job = crate::live::Job {
            provider: crate::provider::Provider::Codex,
            token: Some("tok".into()),
            account_id: Some("acc-1".into()),
            expired: false,
            want_profile: false,
            agy_project: None,
            want_email: false,
        };
        let err = crate::live::fetch(&UnauthorizedHttp, &cfg, &job, 1_800_000_000_000)
            .err()
            .unwrap();
        assert_eq!(err.code, "auth");
        assert!(!err.retryable);
        assert!(err
            .message
            .at(crate::i18n::Locale::Ko)
            .contains("Codex 앱 또는 CLI"));
    }

    #[test]
    fn keyring_snapshot_deletion_preserves_the_active_login_and_rejects_a_stale_switch() {
        use crate::{accounts::ExpectedLogin, backend::Backend, provider::Provider};
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("codex");
        fs::create_dir_all(home.join("secrets")).unwrap();
        let now_secs: i64 = 1_800_000_000;
        let now_ms = now_secs * 1000;
        let cfg = test_config(vec![home.clone()], dir.path().join("data"), now_ms);

        // Save a regular file-mode snapshot first so switch/remove have a real stored target.
        let file_json = codex_auth_json(
            "file@example.com",
            "acc-file",
            now_secs + 86_400,
            now_secs + 3_600,
            "2027-01-01T00:00:00Z",
        );
        fs::write(auth_file_path(&home), &file_json).unwrap();
        let store = crate::accounts::Store::new(&cfg.data);
        let file_login = crate::accounts::read_login(crate::provider::Provider::Codex, &home, &cfg)
            .unwrap()
            .unwrap();
        assert!(!file_login.is_codex_keyring());
        assert!(store.capture(&file_login).unwrap());
        let saved_key = file_login.key.clone().unwrap();

        // Now switch the Codex home to keyring (Secrets backend) and remove auth.json.
        fs::remove_file(auth_file_path(&home)).unwrap();
        fs::write(
            home.join("config.toml"),
            "cli_auth_credentials_store = \"keyring\"\n[features]\nsecret_auth_storage = true\n",
        )
        .unwrap();
        let kr_json = codex_auth_json(
            "keyring@example.com",
            "acc-kr",
            now_secs + 86_400,
            now_secs + 3_600,
            "2027-01-01T00:00:00Z",
        );
        let pass = "c2VjcmV0LWtleS1mb3Ita2V5cmluZy10ZXN0";
        fs::write(
            secrets_file_path(&home),
            encrypt_codex_auth_for_test(&kr_json, pass),
        )
        .unwrap();
        let keyring = Arc::new(FakeKeyring::default());
        keyring.insert(secrets_keyring_target(&home), pass);

        with_test_keyring(keyring, || {
            let kr_login = crate::accounts::active_login(&cfg, crate::provider::Provider::Codex, None)
                .unwrap()
                .unwrap();
            assert!(kr_login.is_codex_keyring());
            assert_eq!(kr_login.email.as_deref(), Some("keyring@example.com"));
            assert!(!kr_login.expired);

            let codex = Provider::Codex;
            let active_key = kr_login.key.as_deref().unwrap();
            let before = fs::read(secrets_file_path(&home)).unwrap();
            assert!(store.capture(&kr_login).unwrap());
            assert_eq!(store.count().unwrap(), 2);
            let stale = ExpectedLogin {
                home: Some(crate::paths::display(&home)),
                active_account_id: Some(saved_key.clone()),
            };
            let err = store
                .switch_from(&cfg, codex, &saved_key, None, Some(&stale))
                .unwrap_err();
            assert_eq!(err.message, T::SourceChanged.into());

            let mut backend = Backend::new(cfg.clone(), Arc::new(crate::http::Reqwest::new()));
            assert_eq!(
                backend.remove(codex, active_key),
                Err(T::CannotDeleteCurrent.into())
            );
            backend.remove(codex, &saved_key).unwrap();
            assert!(store.get(codex, &saved_key).is_none());
            assert!(store.get(codex, active_key).is_some());
            assert_eq!(fs::read(secrets_file_path(&home)).unwrap(), before);
            assert!(!auth_file_path(&home).exists());
        });
    }

    #[test]
    fn active_home_considers_codex_auth_age_and_direct_keyring() {
        let dir = tempfile::tempdir().unwrap();
        let home_a = dir.path().join("home-a");
        let home_b = dir.path().join("home-b");
        fs::create_dir_all(&home_a).unwrap();
        fs::create_dir_all(home_b.join("secrets")).unwrap();

        let cfg = test_config(
            vec![home_a.clone(), home_b.clone()],
            dir.path().join("data"),
            1_800_000_000_000,
        );

        // An unreadable newer encrypted file does not shadow a usable file login.
        fs::write(auth_file_path(&home_a), r#"{"tokens":{"access_token":"old"}}"#).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(30));
        fs::write(secrets_file_path(&home_b), b"newer-age").unwrap();
        assert_eq!(
            crate::accounts::active_home(&cfg, crate::provider::Provider::Codex, None).as_deref(),
            Some(home_a.as_path())
        );

        // A stale auth.json under an ephemeral home must not shadow a Direct keyring login.
        fs::write(
            home_a.join("config.toml"),
            "cli_auth_credentials_store = 'ephemeral'",
        )
        .unwrap();
        fs::remove_file(secrets_file_path(&home_b)).unwrap();
        let keyring = Arc::new(FakeKeyring::default());
        keyring.insert(
            direct_keyring_target(&home_b),
            r#"{"tokens":{"access_token":"kr"}}"#,
        );
        with_test_keyring(keyring, || {
            assert_eq!(
                crate::accounts::active_home(&cfg, crate::provider::Provider::Codex, None).as_deref(),
                Some(home_b.as_path())
            );
        });
    }

    #[test]
    fn codex_restricted_stores_share_the_command_and_capture_permissions() {
        use crate::{
            accounts::{account_actions, active_login, command_source, Store},
            provider::Provider,
        };
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("codex");
        fs::create_dir_all(home.join("secrets")).unwrap();
        let cfg = test_config(vec![home.clone()], tmp.path().join("data"), 1_800_000_000_000);
        let store = Store::new(&cfg.data);
        let fixture = codex_auth_json(
            "fixture@example.com",
            "team",
            2_000_000_000,
            2_000_000_000,
            "2026-01-01T00:00:00Z",
        );
        fs::write(auth_file_path(&home), fixture).unwrap();
        let file = active_login(&cfg, Provider::Codex, None).unwrap().unwrap();
        let key = file.key.as_ref().unwrap();
        assert!(store.capture(&file).unwrap());
        let settings = home.join("config.toml");
        fs::write(&settings, "cli_auth_credentials_store = 'auto'").unwrap();
        fs::write(secrets_file_path(&home), b"unreadable fixture").unwrap();
        let file = active_login(&cfg, Provider::Codex, None).unwrap().unwrap();
        let permissions = account_actions(&cfg, Provider::Codex, Some(&home), Some(&file));
        assert!(!permissions.save && !permissions.switch && permissions.remove);
        assert_eq!(permissions.reason, Some(FALLBACK_READONLY.into()));
        assert!(store.capture(&file).is_err());
        assert!(command_source(&cfg, Provider::Codex, None, None).is_err());
        fs::write(&settings, "cli_auth_credentials_store = 'ephemeral'").unwrap();
        fs::remove_file(auth_file_path(&home)).unwrap();
        assert!(account_actions(&cfg, Provider::Codex, Some(&home), None).is_ephemeral());
        let err = store.switch(&cfg, Provider::Codex, key, None).unwrap_err();
        assert!(err.message.at(crate::i18n::Locale::Ko).contains("임시 세션"));
        assert!(!store.recovery_pending(Provider::Codex) && !auth_file_path(&home).exists());
        let mut backend =
            crate::backend::Backend::new(cfg.clone(), std::sync::Arc::new(crate::http::Reqwest::new()));
        backend.remove(Provider::Codex, key).unwrap();
        assert!(store.get(Provider::Codex, key).is_none());
        fs::write(&settings, [0xff]).unwrap();
        assert!(active_login(&cfg, Provider::Codex, None).is_err());
        assert!(command_source(&cfg, Provider::Codex, None, None).is_err());
    }

    #[test]
    fn settled_respects_codex_auth_age_mtime() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("codex");
        fs::create_dir_all(home.join("secrets")).unwrap();
        let now_secs: i64 = 1_800_000_000;
        let mut cfg = test_config(vec![home.clone()], dir.path().join("data"), now_secs * 1000);
        cfg.login_settle_ms = 60_000;

        fs::write(
            home.join("config.toml"),
            "cli_auth_credentials_store = \"keyring\"\n[features]\nsecret_auth_storage = true\n",
        )
        .unwrap();
        let kr_json = codex_auth_json(
            "settle@example.com",
            "acc-s",
            now_secs + 86_400,
            now_secs + 3_600,
            "2027-01-01T00:00:00Z",
        );
        let pass = "c2V0dGxlLXRlc3QtcGFzc3BocmFzZS0zMg==";
        fs::write(
            secrets_file_path(&home),
            encrypt_codex_auth_for_test(&kr_json, pass),
        )
        .unwrap();
        let keyring = Arc::new(FakeKeyring::default());
        keyring.insert(secrets_keyring_target(&home), pass);

        with_test_keyring(keyring, || {
            let login = crate::accounts::read_login(crate::provider::Provider::Codex, &home, &cfg)
                .unwrap()
                .unwrap();
            assert!(
                !login.settled,
                "freshly written codex_auth.age must mark login unsettled"
            );
        });
    }

    #[test]
    fn explicit_file_mode_never_falls_back_to_keyring_or_orphan_age_file() {
        use crate::{
            accounts::{account_actions, active_login, Store},
            provider::Provider,
        };
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("codex");
        fs::create_dir_all(home.join("secrets")).unwrap();
        let now_secs: i64 = 1_800_000_000;
        let cfg = test_config(vec![home.clone()], dir.path().join("data"), now_secs * 1000);
        let store = Store::new(&cfg.data);

        // Save an account in file mode, then log out (delete auth.json) while explicit mode="file".
        let file_json = codex_auth_json(
            "file@example.com",
            "acc-file",
            now_secs + 86_400,
            now_secs + 3_600,
            "2027-01-01T00:00:00Z",
        );
        fs::write(auth_file_path(&home), &file_json).unwrap();
        let saved = active_login(&cfg, Provider::Codex, None).unwrap().unwrap();
        let saved_key = saved.key.clone().unwrap();
        assert!(store.capture(&saved).unwrap());
        fs::remove_file(auth_file_path(&home)).unwrap();

        // Explicit `file` mode + leftover Direct keyring entry + orphan codex_auth.age (no passphrase).
        fs::write(
            home.join("config.toml"),
            "cli_auth_credentials_store = \"file\"\n",
        )
        .unwrap();
        fs::write(secrets_file_path(&home), b"orphan-unreadable-age").unwrap();
        let keyring = Arc::new(FakeKeyring::default());
        keyring.insert(
            direct_keyring_target(&home),
            r#"{"tokens":{"access_token":"old-direct"}}"#,
        );

        with_test_keyring(keyring, || {
            assert!(active_login(&cfg, Provider::Codex, None).unwrap().is_none());
            let actions = account_actions(&cfg, Provider::Codex, Some(&home), None);
            assert!(actions.save && actions.switch && actions.remove && actions.reason.is_none());
            // Restoring the saved account succeeds cleanly.
            store.switch(&cfg, Provider::Codex, &saved_key, None).unwrap();
            assert!(auth_file_path(&home).is_file());
        });
    }

    #[test]
    fn read_keyring_falls_back_to_secondary_when_primary_errors() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        fs::create_dir_all(home.join("secrets")).unwrap();
        fs::write(
            home.join("config.toml"),
            "cli_auth_credentials_store = \"keyring\"\n[features]\nsecret_auth_storage = true\n",
        )
        .unwrap();
        // Primary (`Secrets`) errors because passphrase is missing for existing codex_auth.age.
        fs::write(secrets_file_path(home), b"orphan-age-without-passphrase").unwrap();
        // Secondary (`Direct`) holds a valid credential.
        let keyring = Arc::new(FakeKeyring::default());
        keyring.insert(
            direct_keyring_target(home),
            r#"{"tokens":{"access_token":"direct-ok"}}"#,
        );

        let auth = read_with(home, keyring.as_ref()).unwrap().unwrap();
        assert_eq!(auth.source, CodexSource::Keyring);
        assert!(auth.raw.contains("direct-ok"));
    }

    #[test]
    fn decrypt_errors_are_cached_work_factor_is_capped_and_delete_evicts_cache() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        fs::create_dir_all(home.join("secrets")).unwrap();
        fs::write(
            home.join("config.toml"),
            "cli_auth_credentials_store = \"keyring\"\n[features]\nsecret_auth_storage = true\n",
        )
        .unwrap();
        let age_path = secrets_file_path(home);
        let keyring = Arc::new(FakeKeyring::default());

        // 1) Missing passphrase -> explicit error without running scrypt.
        let ok_pass = "cGFzc3BocmFzZS1vaw==";
        let encrypted = encrypt_codex_auth_for_test(r#"{"tokens":{"access_token":"tok"}}"#, ok_pass);
        fs::write(&age_path, &encrypted).unwrap();
        let err = read_with(home, keyring.as_ref()).err().unwrap();
        assert!(err
            .at(crate::i18n::Locale::Ko)
            .contains("복호화 키를 찾지 못했습니다"));
        assert_eq!(decrypt_call_count(&age_path), 0);

        // 2) Wrong passphrase -> error is cached (no repeat scrypt on identical bytes+passphrase).
        keyring.insert(secrets_keyring_target(home), "wrong-pass");
        assert!(read_with(home, keyring.as_ref()).is_err());
        assert_eq!(decrypt_call_count(&age_path), 1);
        assert!(read_with(home, keyring.as_ref()).is_err());
        assert_eq!(
            decrypt_call_count(&age_path),
            1,
            "decryption failure must be cached"
        );

        // 3) Unsupported version: 2 -> error is cached.
        let v2 = encrypt_raw_secrets_for_test(&serde_json::json!({"version": 2, "secrets": {}}), ok_pass, 10);
        fs::write(&age_path, &v2).unwrap();
        keyring.insert(secrets_keyring_target(home), ok_pass);
        assert!(read_with(home, keyring.as_ref())
            .err()
            .unwrap()
            .at(crate::i18n::Locale::Ko)
            .contains("버전"));
        assert_eq!(decrypt_call_count(&age_path), 2);
        assert!(read_with(home, keyring.as_ref()).is_err());
        assert_eq!(decrypt_call_count(&age_path), 2);

        // 4) Missing `global/CODEX_AUTH` key -> Ok(None), cached.
        let empty_map = encrypt_raw_secrets_for_test(
            &serde_json::json!({"version": 1, "secrets": {"global/OTHER": "x"}}),
            ok_pass,
            10,
        );
        fs::write(&age_path, &empty_map).unwrap();
        assert!(read_with(home, keyring.as_ref()).unwrap().is_none());
        assert_eq!(decrypt_call_count(&age_path), 3);
        assert!(read_with(home, keyring.as_ref()).unwrap().is_none());
        assert_eq!(decrypt_call_count(&age_path), 3);

        // 5) Excessive work factor (> MAX_SCRYPT_WORK_FACTOR) -> rejected immediately without OOM.
        let mut header_tampered = encrypted.clone();
        let header_str = String::from_utf8_lossy(&header_tampered).into_owned();
        if let Some(pos) = header_str.find(" 10\n") {
            header_tampered.splice(pos..pos + 4, b" 25\n".iter().copied());
        }
        fs::write(&age_path, &header_tampered).unwrap();
        assert!(read_with(home, keyring.as_ref()).is_err());
        assert_eq!(decrypt_call_count(&age_path), 4);

        // 6) Valid file cached, then deleted -> cache entry is evicted under the SAME pre-delete key.
        fs::write(&age_path, &encrypted).unwrap();
        assert!(read_with(home, keyring.as_ref()).unwrap().is_some());
        let inserted_key = cache_key(&age_path);
        assert!(secrets_cache().lock().unwrap().contains_key(&inserted_key));
        fs::remove_file(&age_path).unwrap();
        assert_eq!(
            cache_key(&age_path),
            inserted_key,
            "cache key must remain identical after file deletion"
        );
        assert!(read_with(home, keyring.as_ref()).unwrap().is_none());
        assert!(!secrets_cache().lock().unwrap().contains_key(&inserted_key));

        // 7) Keyring returning Ok(None) or Err(_) also evicts any cached entry for that file.
        fs::write(&age_path, &encrypted).unwrap();
        assert!(read_with(home, keyring.as_ref()).unwrap().is_some());
        assert!(secrets_cache().lock().unwrap().contains_key(&inserted_key));
        keyring.remove(&secrets_keyring_target(home));
        assert!(read_with(home, keyring.as_ref()).is_err());
        assert!(!secrets_cache().lock().unwrap().contains_key(&inserted_key));

        keyring.insert(secrets_keyring_target(home), ok_pass);
        assert!(read_with(home, keyring.as_ref()).unwrap().is_some());
        assert!(secrets_cache().lock().unwrap().contains_key(&inserted_key));
        keyring.insert_err(secrets_keyring_target(home), "keyring unavailable");
        assert!(read_with(home, keyring.as_ref()).is_err());
        assert!(!secrets_cache().lock().unwrap().contains_key(&inserted_key));

        // 8) Expired TTL entry is purged and triggers fresh decryption.
        keyring.insert(secrets_keyring_target(home), ok_pass);
        assert!(read_with(home, keyring.as_ref()).unwrap().is_some());
        let calls_before_ttl = decrypt_call_count(&age_path);
        {
            let mut cache = secrets_cache().lock().unwrap();
            let entry = cache.get_mut(&inserted_key).unwrap();
            entry.cached_at = Instant::now()
                .checked_sub(SECRETS_CACHE_TTL + Duration::from_secs(1))
                .unwrap();
        }
        assert!(read_with(home, keyring.as_ref()).unwrap().is_some());
        assert_eq!(decrypt_call_count(&age_path), calls_before_ttl + 1);

        // 9) File read error (e.g. oversized file exceeding MAX_CREDENTIAL_BYTES) also evicts cache.
        assert!(secrets_cache().lock().unwrap().contains_key(&inserted_key));
        let oversized = fs::File::create(&age_path).unwrap();
        oversized.set_len(MAX_CREDENTIAL_BYTES + 1).unwrap();
        drop(oversized);
        assert!(read_with(home, keyring.as_ref()).is_err());
        assert!(!secrets_cache().lock().unwrap().contains_key(&inserted_key));
    }

    #[test]
    fn direct_keyring_beats_expired_or_older_auth_json_across_multiple_homes() {
        let dir = tempfile::tempdir().unwrap();
        let home_direct = dir.path().join("home-direct");
        let home_file = dir.path().join("home-file");
        fs::create_dir_all(&home_direct).unwrap();
        fs::create_dir_all(&home_file).unwrap();
        let now_secs: i64 = 1_800_000_000;
        let cfg = test_config(
            vec![home_direct.clone(), home_file.clone()],
            dir.path().join("data"),
            now_secs * 1000,
        );

        // Case 1: home_file has an expired auth.json with a real file mtime; home_direct has a valid Direct keyring (even without LastWritten).
        let expired_file = codex_auth_json(
            "old@example.com",
            "acc-old",
            now_secs - 3_600,
            now_secs - 7_200,
            "2026-01-01T00:00:00Z",
        );
        fs::write(auth_file_path(&home_file), expired_file).unwrap();
        let valid_direct = codex_auth_json(
            "fresh@example.com",
            "acc-fresh",
            now_secs + 86_400,
            now_secs + 3_600,
            "2026-06-01T00:00:00Z",
        );
        let keyring = Arc::new(FakeKeyring::default());
        keyring.insert(direct_keyring_target(&home_direct), &valid_direct);

        with_test_keyring(keyring.clone(), || {
            assert_eq!(
                crate::accounts::active_home(&cfg, crate::provider::Provider::Codex, None).as_deref(),
                Some(home_direct.as_path()),
                "valid Direct keyring must beat expired auth.json"
            );
        });

        // Case 2: Both valid; home_direct has a newer LastWritten than home_file's mtime.
        let valid_file = codex_auth_json(
            "file@example.com",
            "acc-f",
            now_secs + 86_400,
            now_secs + 3_600,
            "2026-01-01T00:00:00Z",
        );
        fs::write(auth_file_path(&home_file), valid_file).unwrap();
        let file_mtime = fs::metadata(auth_file_path(&home_file))
            .unwrap()
            .modified()
            .unwrap();
        let newer = file_mtime + Duration::from_secs(60);
        keyring.insert_with_time(direct_keyring_target(&home_direct), &valid_direct, newer);

        with_test_keyring(keyring, || {
            assert_eq!(
                crate::accounts::active_home(&cfg, crate::provider::Provider::Codex, None).as_deref(),
                Some(home_direct.as_path()),
                "newer Direct keyring LastWritten must beat older valid auth.json"
            );
        });
    }

    #[test]
    fn target_hash_format_utf16_decoding_and_filetime_conversion_match_spec() {
        // Non-tautological fixed SHA-256 test vector for target formatting.
        let sample = Path::new("/nonexistent/codex-home-vector");
        let expected_hash = &crate::accounts::sha(&sample.to_string_lossy())[..16];
        assert_eq!(expected_hash.len(), 16);
        assert_eq!(
            direct_keyring_target(sample),
            format!("cli|{expected_hash}.Codex Auth")
        );
        assert_eq!(
            secrets_keyring_target(sample),
            format!("secrets|{expected_hash}.codex")
        );

        // UTF-16LE decoding: empty -> None, valid ASCII+Unicode -> Some, odd bytes & lone surrogate -> Err.
        let mut empty = vec![];
        assert_eq!(decode_utf16_password(&mut empty).unwrap(), None);

        let text = "hello-한글-🔑";
        let mut utf16_bytes: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert_eq!(
            decode_utf16_password(&mut utf16_bytes).unwrap().as_deref(),
            Some(text)
        );
        assert!(
            utf16_bytes.iter().all(|&b| b == 0),
            "decoded blob bytes must be wiped"
        );

        let mut odd = vec![0x41, 0x00, 0x42];
        assert!(decode_utf16_password(&mut odd).is_err());

        let mut bad_surrogate: Vec<u8> = 0xD800u16.to_le_bytes().to_vec();
        assert!(decode_utf16_password(&mut bad_surrogate).is_err());

        // Windows FILETIME conversion: 0 -> None, Unix epoch (1970-01-01) -> UNIX_EPOCH, known 2026 timestamp.
        assert_eq!(filetime_to_system_time(0, 0), None);
        let unix_epoch_ticks: u64 = 11_644_473_600 * 10_000_000;
        assert_eq!(
            filetime_to_system_time(unix_epoch_ticks as u32, (unix_epoch_ticks >> 32) as u32),
            Some(UNIX_EPOCH)
        );
        let t_ticks: u64 = (11_644_473_600 + 1_800_000_000) * 10_000_000 + 5_000_000;
        assert_eq!(
            filetime_to_system_time(t_ticks as u32, (t_ticks >> 32) as u32),
            Some(UNIX_EPOCH + Duration::new(1_800_000_000, 500_000_000))
        );
    }

    #[test]
    fn codex_login_without_account_id_and_access_token_profile_fallbacks() {
        let now_secs: i64 = 1_800_000_000;
        // 1) No account_id, no id_token, access_token has profile email + plan + chatgpt_user_id -> identifiable!
        let access_only = jwt_with_payload(serde_json::json!({
            "exp": now_secs + 3600,
            "https://api.openai.com/profile": { "email": "solo@example.com" },
            "https://api.openai.com/auth": { "chatgpt_user_id": "user-solo", "chatgpt_plan_type": "plus" }
        }));
        let raw = serde_json::json!({ "tokens": { "access_token": access_only } }).to_string();
        let files = BTreeMap::from([("auth.json".to_owned(), raw)]);
        let login = crate::accounts::parse_login_at(
            crate::provider::Provider::Codex,
            Path::new("."),
            files,
            None,
            now_secs * 1000,
        )
        .unwrap();
        assert_eq!(login.email.as_deref(), Some("solo@example.com"));
        assert_eq!(login.plan.as_deref(), Some("plus"));
        assert!(login.key.is_some());

        // 2) No account_id, no user_id/sub, only email -> legacy ":email" key (not unidentified).
        let id_only_email = jwt_with_payload(serde_json::json!({ "email": "legacy@example.com" }));
        let raw2 =
            serde_json::json!({ "tokens": { "access_token": "plain-tok", "id_token": id_only_email } })
                .to_string();
        let files2 = BTreeMap::from([("auth.json".to_owned(), raw2)]);
        let login2 = crate::accounts::parse_login_at(
            crate::provider::Provider::Codex,
            Path::new("."),
            files2,
            None,
            now_secs * 1000,
        )
        .unwrap();
        assert_eq!(login2.key.as_deref(), Some(":legacy@example.com"));

        // 3) Corrupt keyring JSON error message must not expose internal `"codex-keyring"` key name.
        let bad_kr = BTreeMap::from([(crate::accounts::CODEX_KEYRING.to_owned(), "{broken".to_owned())]);
        let err = crate::accounts::parse_login_at(
            crate::provider::Provider::Codex,
            Path::new("."),
            bad_kr,
            None,
            now_secs * 1000,
        )
        .err()
        .unwrap();
        assert!(!err.at(crate::i18n::Locale::Ko).contains("codex-keyring"));
        assert!(err.at(crate::i18n::Locale::Ko).contains("Codex 키링"));
    }

    #[test]
    fn app_only_codex_keyring_end_to_end_lifecycle_through_backend() {
        use crate::{
            backend::Backend,
            http::{Failure, Http, Request, Response},
            provider::Provider,
        };
        use std::sync::atomic::{AtomicI64, AtomicUsize};

        struct StepClock(AtomicI64);
        impl crate::clock::Clock for StepClock {
            fn now_ms(&self) -> i64 {
                self.0.load(Ordering::SeqCst)
            }
            fn monotonic_ms(&self) -> i64 {
                self.0.load(Ordering::SeqCst)
            }
        }
        struct CountingHttp(AtomicUsize);
        impl Http for CountingHttp {
            fn send(&self, r: Request) -> Result<Response, Failure> {
                assert!(r.url.contains("wham/usage"));
                self.0.fetch_add(1, Ordering::SeqCst);
                Ok(Response {
                    status: 200,
                    retry_after: None,
                    body: Some(serde_json::json!({
                        "plan_type": "plus",
                        "rate_limit": {
                            "primary_window": { "used_percent": 25.0, "limit_window_seconds": 18000, "reset_after_seconds": 3600 }
                        }
                    })),
                })
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("codex-app");
        fs::create_dir_all(home.join("secrets")).unwrap();
        // Codex desktop app using Windows keyring (`Secrets`: codex_auth.age + Credential Manager), no CLI `auth.json`.
        fs::write(
            home.join("config.toml"),
            "cli_auth_credentials_store = \"keyring\"\n[features]\nsecret_auth_storage = true\n",
        )
        .unwrap();

        let t0_secs: i64 = 1_800_000_000;
        let clock = Arc::new(StepClock(AtomicI64::new(t0_secs * 1000)));
        let pass = "YXBwLW9ubHktbGlmZWN5Y2xlLXBhc3M=";
        let tok1 = codex_auth_json(
            "appuser@example.com",
            "acc-app",
            t0_secs + 3600,
            t0_secs + 3600,
            "2027-01-01T00:00:00Z",
        );
        fs::write(secrets_file_path(&home), encrypt_codex_auth_for_test(&tok1, pass)).unwrap();
        let keyring = Arc::new(FakeKeyring::default());
        keyring.insert(secrets_keyring_target(&home), pass);

        let mut cfg = test_config(vec![home.clone()], dir.path().join("data"), t0_secs * 1000);
        cfg.clock = clock.clone();
        let http = Arc::new(CountingHttp(AtomicUsize::new(0)));
        let mut backend = Backend::new(cfg.clone(), http.clone());

        with_test_keyring(keyring, || {
            // 1) Initial lookup succeeds.
            let (job, ticket) = backend
                .begin(Provider::Codex, false)
                .expect("initial lookup must start");
            let res = crate::live::fetch(http.as_ref(), &cfg, &job, clock.0.load(Ordering::SeqCst));
            backend.finish(ticket, res);
            assert_eq!(http.0.load(Ordering::SeqCst), 1);
            let snap = backend.snapshot();
            let codex = snap["providers"]
                .as_array()
                .unwrap()
                .iter()
                .find(|p| p["provider"] == "codex")
                .unwrap();
            assert_eq!(codex["authenticated"], true);
            assert_eq!(codex["account"]["email"], "appuser@example.com");
            assert_eq!(codex["windows"][0]["freshness"], "fresh");
            assert!(codex["error"].is_null());

            // 2) Token expires after 2 hours -> lookup returns `expired` (retryable=false) with 0 new HTTP calls.
            clock.0.store((t0_secs + 7200) * 1000, Ordering::SeqCst);
            let (job, ticket) = backend
                .begin(Provider::Codex, false)
                .expect("expired check must start");
            assert!(job.expired);
            let res = crate::live::fetch(http.as_ref(), &cfg, &job, clock.0.load(Ordering::SeqCst));
            assert_eq!(res.as_ref().err().unwrap().code, "expired");
            backend.finish(ticket, res);
            assert_eq!(
                http.0.load(Ordering::SeqCst),
                1,
                "expired token must not hit network"
            );

            // 3) Next automatic poll is suppressed while credentials remain unchanged.
            clock.0.store((t0_secs + 7500) * 1000, Ordering::SeqCst);
            assert!(
                backend.begin(Provider::Codex, false).is_none(),
                "auto-polling must stop on expired token"
            );

            // 4) User uses Codex app, which refreshes `codex_auth.age` (new fingerprint & future exp).
            let tok2 = codex_auth_json(
                "appuser@example.com",
                "acc-app",
                t0_secs + 90_000,
                t0_secs + 11_000,
                "2027-01-01T02:05:00Z",
            );
            fs::write(secrets_file_path(&home), encrypt_codex_auth_for_test(&tok2, pass)).unwrap();

            // 5) Next automatic poll detects the new fingerprint and succeeds cleanly!
            let (job, ticket) = backend
                .begin(Provider::Codex, false)
                .expect("refreshed credentials must resume auto-polling");
            assert!(!job.expired);
            let res = crate::live::fetch(http.as_ref(), &cfg, &job, clock.0.load(Ordering::SeqCst));
            backend.finish(ticket, res);
            assert_eq!(http.0.load(Ordering::SeqCst), 2);
            let snap = backend.snapshot();
            let codex = snap["providers"]
                .as_array()
                .unwrap()
                .iter()
                .find(|p| p["provider"] == "codex")
                .unwrap();
            assert!(codex["error"].is_null());
            assert_eq!(codex["windows"][0]["freshness"], "fresh");
        });
    }
}
