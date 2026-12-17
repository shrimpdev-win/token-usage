use crate::i18n::{Message as M, Text as T};
// CLI logins: reading the active one, saving snapshots, and switching by swapping the
// credentials each CLI reads. Credential contents never leave the native process.
//
// Integrity rules:
// - A `Login` carries the exact bytes it was identified from, so saving it can never pair
//   one account's name with another account's token.
// - "No login" (file absent) and "login unreadable" (I/O error, corrupt, mid-write) are
//   different: the second always stops a switch before anything is changed.
// - A switch writes a sealed recovery journal first; failures roll back from it, and a
//   journal left behind by a crash is replayed on the next start.
use crate::{paths::Config, provider::Provider};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    time::SystemTime,
};

pub fn text(v: &Value) -> Option<String> {
    v.as_str().filter(|s| !s.is_empty()).map(String::from)
}
/// RFC 3339 string, or positive epoch seconds/milliseconds (accepts float JSON numbers).
pub fn timestamp(v: &Value) -> Option<i64> {
    match v.as_str() {
        Some(s) => chrono::DateTime::parse_from_rfc3339(s)
            .ok()
            .map(|d| d.timestamp_millis()),
        None => v
            .as_i64()
            .filter(|n| *n > 0)
            .or_else(|| {
                v.as_f64()
                    .filter(|f| f.is_finite() && *f > 0.0 && *f <= i64::MAX as f64)
                    .map(|f| f.round() as i64)
                    .filter(|n| *n > 0)
            })
            .map(|n| {
                if n < 1_000_000_000_000 {
                    n.saturating_mul(1000)
                } else {
                    n
                }
            }),
    }
}
pub fn iso(ts: i64) -> String {
    chrono::DateTime::<chrono::Utc>::from_timestamp_millis(ts)
        .unwrap_or_default()
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}
pub fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}
pub fn sha(s: &str) -> String {
    format!("{:x}", Sha256::digest(s.as_bytes()))
}

/// Credential files the CLI reads from its home directory.
pub fn credential_files(provider: Provider) -> &'static [&'static str] {
    match provider {
        Provider::Claude => &[".credentials.json"],
        Provider::Codex => &["auth.json"],
        // Stored in Windows Credential Manager instead; see WINCRED.
        Provider::Agy => &[],
    }
}

/// Snapshot entry holding agy's Credential Manager blob (base64).
pub const WINCRED: &str = "wincred";
const WINCRED_META: &str = "wincred-metadata";
/// Synthetic entry key for Codex logins read from OS keyring / `secrets/codex_auth.age` (read-only).
pub const CODEX_KEYRING: &str = "codex-keyring";

/// Claude Code keeps the logged-in account profile in `.claude.json`: next to the
/// config dir when it is the default `~/.claude`, inside it when CLAUDE_CONFIG_DIR is used.
pub fn claude_config_file(home: &Path) -> PathBuf {
    dirs::home_dir()
        .and_then(|user| crate::paths::default_claude_profile(&user, home))
        .unwrap_or_else(|| home.join(".claude.json"))
}

/// Whether the provider's CLI/desktop process is currently running.
pub fn cli_running(config: &Config, provider: Provider) -> Result<bool, M> {
    match provider {
        Provider::Agy => (config.agy_running)(),
        Provider::Claude => Ok(crate::process::is_any_running(&["claude.exe"])),
        Provider::Codex => Ok(crate::process::is_any_running(&["codex.exe"])),
    }
}

// Deliberately not Serialize or Debug: holds tokens.
pub struct Login {
    pub provider: Provider,
    pub home: PathBuf,
    pub token: Option<String>,
    pub account_id: Option<String>,
    pub expired: bool,
    /// Stable per account; None when the account cannot be identified (not saved).
    pub key: Option<String>,
    pub email: Option<String>,
    pub plan: Option<String>,
    pub tier: Option<String>,
    pub organization: Option<String>,
    /// Changes whenever the credential bytes change (login, token refresh).
    pub fingerprint: String,
    /// Exact credential contents the fields above were derived from. Secret.
    pub files: BTreeMap<String, String>,
    /// Claude `.claude.json` `oauthAccount` from the same read.
    pub claude_account: Option<Value>,
    /// Claude `.credentials.json` `claudeAiOauth` UUIDs (fallback when `.claude.json` is absent).
    claude_cred_identity: Option<(String, Option<String>)>,
    /// No credential file changed within `Config::login_settle_ms` (a debounce only).
    pub settled: bool,
    /// An OAuth profile response for these exact bytes matched the local Claude identity.
    identity_verified: bool,
    legacy_key: Option<String>,
    agy_expired_without_refresh: bool,
    readonly: Option<T>,
    agy_subject: Option<String>,
    pub(crate) agy_refresh_hash: Option<String>,
    pub(crate) codex_backend: Option<crate::codex_store::KeyringBackend>,
}

impl Drop for Login {
    fn drop(&mut self) {
        if let Some(t) = &mut self.token {
            crate::secure::wipe_string(t);
        }
        for v in self.files.values_mut() {
            crate::secure::wipe_string(v);
        }
        if let Some(v) = &mut self.claude_account {
            crate::secure::wipe_value(v);
        }
    }
}

impl Login {
    pub fn is_codex_keyring(&self) -> bool {
        self.provider == Provider::Codex
            && (self.codex_backend.is_some() || self.files.contains_key(CODEX_KEYRING))
    }

    fn bind_agy_subject(&mut self, sub: &str) -> Result<(), M> {
        let key = subject_key("google", &[sub]);
        if self.provider != Provider::Agy
            || sub.trim().is_empty()
            || !self
                .key
                .as_deref()
                .is_some_and(|k| k.starts_with("refresh:") || k == key)
        {
            return Err(T::AgyCredentialMismatch.into());
        }
        self.key = Some(key);
        self.agy_subject = Some(sub.to_owned());
        Ok(())
    }

    pub fn verify_claude_profile(&mut self, profile: &Value) -> bool {
        if self.provider != Provider::Claude {
            self.identity_verified = false;
            return false;
        }
        self.identity_verified = match self.claude_account.as_ref() {
            Some(local) => {
                let account_ok = text(&local["accountUuid"])
                    .zip(text(&profile["accountId"]))
                    .is_some_and(|(a, b)| normalized_uuid(&a) == normalized_uuid(&b));
                let org_ok = match text(&local["organizationUuid"]) {
                    Some(local_org) => text(&profile["organizationId"]).is_some_and(|profile_org| {
                        normalized_uuid(&local_org) == normalized_uuid(&profile_org)
                    }),
                    None => text(&profile["organizationId"]).is_none(),
                };
                account_ok && org_ok
            }
            None => match self.claude_cred_identity.as_ref() {
                Some((account, Some(org))) => {
                    text(&profile["accountId"])
                        .is_some_and(|b| normalized_uuid(account) == normalized_uuid(&b))
                        && text(&profile["organizationId"])
                            .is_some_and(|b| normalized_uuid(org) == normalized_uuid(&b))
                }
                Some((account, None)) => text(&profile["accountId"])
                    .is_some_and(|b| normalized_uuid(account) == normalized_uuid(&b)),
                None => false,
            },
        };
        self.identity_verified
    }
}

fn jwt_claims(token: Option<&str>) -> Value {
    token
        .and_then(|t| t.split('.').nth(1))
        .and_then(|s| URL_SAFE_NO_PAD.decode(s.trim_end_matches('=')).ok())
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or(Value::Null)
}

/// Hash a length-delimited tuple so opaque provider IDs cannot collide at a separator.
pub fn subject_key(namespace: &str, ids: &[&str]) -> String {
    format!("{namespace}:{}", sha(&json!(ids).to_string()))
}

fn normalized_uuid(id: &str) -> String {
    let uuid = id.len() == 36
        && id.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        });
    if uuid {
        id.to_ascii_lowercase()
    } else {
        id.to_owned()
    }
}

fn fingerprint(files: &BTreeMap<String, String>) -> String {
    let mut digest = Sha256::new();
    for (index, (name, contents)) in files.iter().enumerate() {
        if index > 0 {
            digest.update([0]);
        }
        digest.update(name.as_bytes());
        digest.update([0]);
        digest.update(contents.as_bytes());
    }
    format!("{:x}", digest.finalize())
}

/// Derive a login from credential contents. Used both for what is on disk and to check
/// that a saved snapshot really is the account it claims to be.
pub fn parse_login(
    provider: Provider,
    home: &Path,
    files: &BTreeMap<String, String>,
    claude_account: Option<&Value>,
) -> Result<Login, M> {
    parse_login_at(provider, home, files.clone(), claude_account.cloned(), now_ms())
}

pub(crate) fn parse_login_at(
    provider: Provider,
    home: &Path,
    files: BTreeMap<String, String>,
    claude_account: Option<Value>,
    now: i64,
) -> Result<Login, M> {
    let mut login = Login {
        provider,
        home: home.to_path_buf(),
        token: None,
        account_id: None,
        expired: false,
        key: None,
        email: None,
        plan: None,
        tier: None,
        organization: None,
        fingerprint: fingerprint(&files),
        files,
        claude_account,
        claude_cred_identity: None,
        settled: true,
        identity_verified: provider != Provider::Claude,
        legacy_key: None,
        agy_expired_without_refresh: false,
        readonly: None,
        agy_subject: None,
        agy_refresh_hash: None,
        codex_backend: None,
    };
    let main = |name: &str| -> Result<Value, M> {
        let label = if name == CODEX_KEYRING {
            M::from(T::CodexKeyring)
        } else {
            M::from(name)
        };
        let raw = login
            .files
            .get(name)
            .ok_or_else(|| M::missing_file(label.clone()))?;
        serde_json::from_str(raw).map_err(|_| M::unreadable_file(label))
    };
    match provider {
        Provider::Claude => {
            // Include the separate profile in the request generation, not just the token file.
            login.fingerprint = sha(&format!(
                "{}:{}",
                login.fingerprint,
                login.claude_account.as_ref().unwrap_or(&Value::Null)
            ));
            let raw = main(".credentials.json")?;
            let v = &raw["claudeAiOauth"];
            login.token = Some(text(&v["accessToken"]).ok_or(T::ClaudeMissingToken)?);
            login.plan = text(&v["subscriptionType"]);
            login.tier = text(&v["rateLimitTier"]);
            login.expired = timestamp(&v["expiresAt"]).is_some_and(|t| t < now);
            login.claude_cred_identity =
                text(&v["accountUuid"]).map(|acc| (acc, text(&v["organizationUuid"])));
            if let Some(account) = &login.claude_account {
                login.email = text(&account["emailAddress"]);
                login.organization = text(&account["organizationName"]);
                if let Some(uuid) = text(&account["accountUuid"]) {
                    login.key = Some(format!(
                        "{uuid}:{}",
                        text(&account["organizationUuid"]).unwrap_or_default()
                    ));
                }
            }
            if login.key.is_none() {
                if let Some(uuid) = text(&v["accountUuid"]) {
                    login.key = Some(format!(
                        "{uuid}:{}",
                        text(&v["organizationUuid"]).unwrap_or_default()
                    ));
                }
            }
            login.legacy_key = login.key.clone();
            if let Some((user, org)) = login.key.as_deref().and_then(|k| k.split_once(':')) {
                login.key = Some(format!("{}:{}", normalized_uuid(user), normalized_uuid(org)));
            }
        }
        Provider::Codex => {
            let raw = if login.files.contains_key("auth.json") {
                main("auth.json")?
            } else {
                main(CODEX_KEYRING)?
            };
            let v = &raw["tokens"];
            if let Some(key) =
                text(&raw["OPENAI_API_KEY"]).filter(|_| !v.is_object() || text(&v["access_token"]).is_none())
            {
                login.key = Some(format!("apikey:{}", &sha(&key)[..12]));
                login.email = Some(T::ApiKey.at(crate::i18n::Locale::Ko).into());
                return Ok(login);
            }
            if !v.is_object() {
                return Err(T::CodexUnknownFormat.into());
            }
            let claims = jwt_claims(v["id_token"].as_str());
            let auth = &claims["https://api.openai.com/auth"];
            let access = text(&v["access_token"]).ok_or(T::CodexMissingToken)?;
            let access_claims = jwt_claims(Some(access.as_str()));
            let access_auth = &access_claims["https://api.openai.com/auth"];
            // Only `access_token` JWT `exp` decides expiry (10d); `id_token` expires in 1h.
            login.expired = timestamp(&access_claims["exp"]).is_some_and(|exp| exp <= now);
            login.token = Some(access);
            login.account_id = text(&v["account_id"]).or_else(|| text(&auth["chatgpt_account_id"]));
            // Schema 3 keys used only the ID token email and the original workspace.
            login.email = text(&claims["email"]);
            login.plan = text(&auth["chatgpt_plan_type"]).or_else(|| text(&access_auth["chatgpt_plan_type"]));
            if login.account_id.is_some() || login.email.is_some() {
                login.legacy_key = Some(format!(
                    "{}:{}",
                    login.account_id.as_deref().unwrap_or_default(),
                    login.email.as_deref().unwrap_or_default()
                ));
            }
            login.email = login
                .email
                .take()
                .or_else(|| text(&access_claims["https://api.openai.com/profile"]["email"]));
            login.account_id = login
                .account_id
                .take()
                .or_else(|| text(&access_auth["chatgpt_account_id"]));
            let consistent = |first: Option<String>, second: Option<String>| -> Result<Option<String>, M> {
                if first.is_some() && second.is_some() && first != second {
                    return Err(T::CodexTokenIdentityMismatch.into());
                }
                Ok(first.or(second))
            };
            let user_id = |auth: &Value| text(&auth["chatgpt_user_id"]).or_else(|| text(&auth["user_id"]));
            let member = consistent(user_id(auth), user_id(access_auth))?;
            let subject = consistent(text(&claims["sub"]), text(&access_claims["sub"]))?;
            // A workspace can have several users. Bind a member to the selected workspace,
            // and fall back when `account_id` is omitted so personal/legacy logins stay identifiable.
            let scope = login.account_id.as_deref().unwrap_or_default();
            login.key = if let Some(id) = member {
                Some(subject_key("codex-user", &[scope, &id]))
            } else if let Some(id) = subject {
                Some(subject_key("codex-sub", &[scope, &id]))
            } else if login.account_id.is_some() || login.email.is_some() {
                Some(format!("{scope}:{}", login.email.as_deref().unwrap_or_default()))
            } else {
                None
            };
        }
        Provider::Agy => {
            let blob = login
                .files
                .get(WINCRED)
                .and_then(|b| URL_SAFE_NO_PAD.decode(b).ok())
                .ok_or(T::AgyMissingLogin)?;
            crate::agy::fill_login_at(&blob, &mut login, now)?;
            let original = crate::agy::parse_blob(&blob)?;
            login.agy_expired_without_refresh = login.expired && original.refresh.is_none();
            login.agy_refresh_hash = original.refresh.as_deref().map(sha);
            login.legacy_key = original
                .email
                .as_ref()
                .map(|email| format!("email:{email}"))
                .or_else(|| {
                    original
                        .refresh
                        .as_deref()
                        .map(|refresh| format!("refresh:{}", &sha(refresh)[..16]))
                });
        }
    }
    Ok(login)
}

/// Ok(None) only when the file does not exist.
fn read_text(path: &Path) -> Result<Option<String>, M> {
    read_bytes(path)?
        .map(|bytes| String::from_utf8(bytes).map_err(|_| M::parse_file(file_name(path))))
        .transpose()
}
fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Claude `oauthAccount`, or None when `.claude.json` does not exist.
fn read_claude_account(profile: &Path) -> Result<Option<Value>, M> {
    match read_text(profile)? {
        None => Ok(None),
        Some(raw) => {
            let v: Value = serde_json::from_str(&raw).map_err(|_| T::ClaudeConfigBusy)?;
            Ok(Some(v["oauthAccount"].clone()).filter(|a| a.is_object()))
        }
    }
}

/// Credential file contents and the Claude account profile, from one read.
#[derive(Default, PartialEq)]
struct LoginFiles {
    files: BTreeMap<String, String>,
    account: Option<Value>,
    readonly: Option<T>,
    codex_backend: Option<crate::codex_store::KeyringBackend>,
}

impl Drop for LoginFiles {
    fn drop(&mut self) {
        for contents in self.files.values_mut() {
            crate::secure::wipe_string(contents);
        }
        if let Some(profile) = &mut self.account {
            crate::secure::wipe_value(profile);
        }
    }
}

/// One read of everything that identifies the login.
fn read_files(provider: Provider, home: &Path, config: &Config) -> Result<Option<LoginFiles>, M> {
    let mut read = LoginFiles::default();
    if provider == Provider::Agy {
        let Some(c) = crate::agy::read_credential(&config.agy_target)? else {
            return Ok(None);
        };
        read.files
            .insert(WINCRED.to_string(), URL_SAFE_NO_PAD.encode(&c.blob));
        read.files.insert(
            WINCRED_META.to_string(),
            serde_json::to_string(&c.metadata).map_err(|_| T::ReadCredentialMetadata)?,
        );
        return Ok(Some(read));
    }
    if provider == Provider::Codex {
        let Some(mut auth) = crate::codex_store::read(home, config)? else {
            return Ok(None);
        };
        // Normalize Codex payload under "auth.json" so snapshots work across File / Direct / Secrets backends.
        read.files
            .insert("auth.json".to_string(), std::mem::take(&mut auth.raw));
        read.readonly = auth.readonly;
        read.codex_backend = auth.backend;
        return Ok(Some(read));
    }
    for name in credential_files(provider) {
        match read_text(&home.join(name))? {
            Some(s) => {
                read.files.insert(name.to_string(), s);
            }
            None => return Ok(None),
        }
    }
    if provider == Provider::Claude {
        read.account = read_claude_account(&config.claude_profile(home))?;
    }
    Ok(Some(read))
}

/// Read the login in `home`. The token and the account profile live in different files
/// (Claude) and a CLI may be rewriting them, so the read is repeated until two
/// consecutive reads agree.
pub fn read_login(provider: Provider, home: &Path, config: &Config) -> Result<Option<Login>, M> {
    let mut previous = read_files(provider, home, config)?;
    for _ in 0..4 {
        let current = read_files(provider, home, config)?;
        if current == previous {
            return match current {
                None => Ok(None),
                Some(mut read) => {
                    let mut login = parse_login_at(
                        provider,
                        home,
                        std::mem::take(&mut read.files),
                        read.account.take(),
                        config.clock.now_ms(),
                    )?;
                    login.readonly = read.readonly;
                    login.codex_backend = read.codex_backend;
                    if provider == Provider::Agy
                        && login.key.as_deref().is_some_and(|k| k.starts_with("refresh:"))
                    {
                        Store::new(&config.data).restore_agy_subject(&mut login)?;
                    }
                    login.settled = settled(provider, home, config);
                    Ok(Some(login))
                }
            };
        }
        previous = current;
        std::thread::sleep(std::time::Duration::from_millis(40));
    }
    Err(M::provider_writing(provider.label()))
}

/// No credential file (or Claude profile) was written in the last `settle_ms`.
fn settled(provider: Provider, home: &Path, config: &Config) -> bool {
    let window = std::time::Duration::from_millis(config.login_settle_ms);
    let mut paths: Vec<PathBuf> = credential_files(provider).iter().map(|f| home.join(f)).collect();
    if provider == Provider::Claude {
        paths.push(config.claude_profile(home));
    }
    if provider == Provider::Codex {
        paths.push(crate::codex_store::secrets_file_path(home));
    }
    paths
        .iter()
        .all(|p| modified(p).is_none_or(|t| t.elapsed().map(|age| age >= window).unwrap_or(true)))
}

fn modified(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// The home whose login is in use: the pinned one, or among all the most recently
/// written credential file.
pub fn active_home(config: &Config, provider: Provider, pin: Option<&Path>) -> Option<PathBuf> {
    let homes = config.homes(provider);
    if let Some(pin) = pin {
        if let Some(found) = homes
            .iter()
            .find(|h| crate::paths::same_path(h, pin) && h.is_dir())
        {
            return Some(found.clone());
        }
        if provider == Provider::Agy {
            return config.resolve_pinned_agy(pin);
        }
        return None;
    }
    if provider == Provider::Agy {
        return homes.first().cloned();
    }
    if provider == Provider::Codex {
        if let [only] = homes {
            return only.is_dir().then(|| only.clone());
        }
        // Reverse iteration keeps discovery order for tied or unavailable timestamps.
        return homes
            .iter()
            .rev()
            .filter(|h| h.is_dir())
            .max_by_key(|h| crate::codex_store::home_rank(h, config))
            .cloned();
    }
    homes
        .iter()
        .filter_map(|h| modified(&h.join(credential_files(provider)[0])).map(|t| (t, h)))
        .max_by_key(|(t, _)| *t)
        .map(|(_, h)| h.clone())
        .or_else(|| homes.iter().find(|h| h.is_dir()).cloned())
}

/// The login in use. Err when it exists but cannot be read safely.
pub fn active_login(config: &Config, provider: Provider, pin: Option<&Path>) -> Result<Option<Login>, M> {
    match active_home(config, provider, pin) {
        Some(home) => read_login(provider, &home, config),
        None if pin.is_some() => Err(T::PinnedHomeUnavailable.into()),
        None => Ok(None),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExpectedLogin {
    pub home: Option<String>,
    pub active_account_id: Option<String>,
}

#[derive(Serialize)]
pub struct AccountActions {
    pub save: bool,
    pub switch: bool,
    pub remove: bool,
    pub reason: Option<M>,
}

impl AccountActions {
    pub fn is_ephemeral(&self) -> bool {
        self.reason == Some(crate::codex_store::EPHEMERAL_READONLY.into())
    }
}

pub fn account_actions(
    config: &Config,
    provider: Provider,
    home: Option<&Path>,
    login: Option<&Login>,
) -> AccountActions {
    let reason = if provider == Provider::Codex {
        match login {
            Some(l) => l.readonly.map(M::from),
            None => home.and_then(|h| crate::codex_store::readonly_reason(h, config)),
        }
    } else {
        None
    };
    let writable = reason.is_none();
    // Deleting local app snapshots never mutates CLI credentials, so `remove` stays enabled.
    AccountActions {
        save: writable,
        switch: writable,
        remove: true,
        reason,
    }
}

pub fn command_source(
    config: &Config,
    provider: Provider,
    pin: Option<&Path>,
    expected: Option<&ExpectedLogin>,
) -> Result<(Option<PathBuf>, Option<Login>), M> {
    command_source_checked(config, provider, pin, expected, true)
}

pub fn command_source_for_remove(
    config: &Config,
    provider: Provider,
    pin: Option<&Path>,
    expected: Option<&ExpectedLogin>,
) -> Result<(Option<PathBuf>, Option<Login>), M> {
    command_source_checked(config, provider, pin, expected, false)
}

fn command_source_checked(
    config: &Config,
    provider: Provider,
    pin: Option<&Path>,
    expected: Option<&ExpectedLogin>,
    require_writable: bool,
) -> Result<(Option<PathBuf>, Option<Login>), M> {
    let home = active_home(config, provider, pin);
    if pin.is_some() && home.is_none() {
        return Err(T::PinnedHomeUnavailable.into());
    }
    let login = home
        .as_deref()
        .map(|h| read_login(provider, h, config))
        .transpose()?
        .flatten();
    let home_matches = |expected_home: Option<&str>, actual_home: Option<&Path>| match (
        expected_home,
        actual_home.map(crate::paths::display),
    ) {
        (Some(a), Some(b)) => crate::paths::same_display(a, &b),
        (None, None) => true,
        _ => false,
    };
    if expected.is_some_and(|e| {
        !home_matches(e.home.as_deref(), home.as_deref())
            || e.active_account_id.as_deref() != login.as_ref().and_then(|l| l.key.as_deref())
    }) {
        return Err(T::SourceChanged.into());
    }
    if require_writable {
        if let Some(reason) = account_actions(config, provider, home.as_deref(), login.as_ref()).reason {
            return Err(reason);
        }
    }
    Ok((home, login))
}

/// Non-secret short id that tells accounts with the same email apart.
pub fn masked_id(key: &str) -> String {
    sha(key)[..6].to_string()
}

pub const SCHEMA_VERSION: u32 = 4;

#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    #[serde(default)]
    pub schema_version: u32,
    pub key: String,
    pub email: Option<String>,
    pub plan: Option<String>,
    #[serde(default)]
    pub organization: Option<String>,
    pub saved_at: String,
    pub fingerprint: String,
    /// File name -> exact contents. Secret: only ever in memory. On disk it is sealed
    /// into `sealed`; plaintext here only appears when reading pre-encryption snapshots.
    #[serde(default, skip_serializing)]
    pub files: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sealed: Option<String>,
    /// Claude `.claude.json` `oauthAccount`, restored on switch. Sealed with the files
    /// (schema 3); plaintext here only when reading older snapshots.
    #[serde(default, skip_serializing)]
    pub claude_account: Option<Value>,
    /// Only restored from an authenticated DPAPI envelope containing the same login bytes.
    #[serde(skip)]
    agy_subject: Option<String>,
    /// Last known limit windows (not secret), shown for inactive accounts.
    #[serde(default)]
    pub windows: Vec<Value>,
    #[serde(default)]
    pub checked_at: Option<String>,
}

impl Drop for Snapshot {
    fn drop(&mut self) {
        for v in self.files.values_mut() {
            crate::secure::wipe_string(v);
        }
        if let Some(v) = &mut self.claude_account {
            crate::secure::wipe_value(v);
        }
    }
}

/// A saved login as listed: readable, or a file we could not open.
pub enum Entry {
    Ok(Box<Snapshot>),
    /// `id` is "file:<name>", usable with `Store::remove`.
    Unreadable {
        id: String,
        reason: M,
    },
}

/// Account list entry sent to the UI. No credentials.
pub fn summary(s: &Snapshot, current: bool) -> Value {
    json!({
        "id": s.key, "email": s.email, "plan": s.plan, "organization": s.organization,
        "maskedId": masked_id(&s.key), "current": current, "savedAt": s.saved_at,
        "windows": s.windows, "checkedAt": s.checked_at, "storageState": "ok",
    })
}
pub fn unreadable_summary(id: &str, reason: &M) -> Value {
    // file:<stem>[:<content hash>]. Keep the visible tag stable when the same file changes.
    let stem = id.split(':').nth(1).unwrap_or(id);
    json!({ "id": id, "email": null, "plan": null, "organization": null, "maskedId": masked_id(stem),
        "current": false, "savedAt": null, "windows": [], "checkedAt": null, "storageState": "unreadable", "storageError": reason })
}

/// A temporary path becomes ours only after exclusive creation succeeds.
struct PreparedFile {
    path: PathBuf,
    renamed: bool,
    marked: bool,
    #[cfg(windows)]
    source_dacl: Option<Vec<u32>>,
    #[cfg(windows)]
    acl_supported: bool,
    target_path: PathBuf,
}

impl Drop for PreparedFile {
    fn drop(&mut self) {
        if !self.renamed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

#[cfg(windows)]
fn owner_stream(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(":token-usage-temp-owner");
    PathBuf::from(name)
}

fn resolve_target_path(path: &Path) -> PathBuf {
    if fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()) {
        if let Ok(resolved) = fs::canonicalize(path) {
            return resolved;
        }
    }
    path.to_path_buf()
}

impl PreparedFile {
    fn prepare(path: &Path, bytes: &[u8], login: bool) -> std::io::Result<Self> {
        Self::prepare_inner(path, bytes, login, login)
    }

    fn prepare_secure(path: &Path, bytes: &[u8]) -> std::io::Result<Self> {
        Self::prepare_inner(path, bytes, false, true)
    }

    fn prepare_inner(path: &Path, bytes: &[u8], login: bool, protect_dacl: bool) -> std::io::Result<Self> {
        use std::io::Write;
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let target = if login {
            resolve_target_path(path)
        } else {
            path.to_path_buf()
        };
        if !login {
            if let Some(dir) = target.parent() {
                fs::create_dir_all(dir)?;
            }
        }
        loop {
            let tmp = target.with_file_name(format!(
                "{}.token-usage-tmp-{}-{}",
                file_name(&target),
                std::process::id(),
                SEQ.fetch_add(1, Ordering::Relaxed)
            ));
            let mut file = match fs::OpenOptions::new().write(true).create_new(true).open(&tmp) {
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                other => other?,
            };
            let mut owned = Self {
                path: tmp,
                renamed: false,
                marked: false,
                #[cfg(windows)]
                source_dacl: None,
                #[cfg(windows)]
                acl_supported: true,
                target_path: target.clone(),
            };
            #[cfg(windows)]
            if protect_dacl {
                if login {
                    match crate::secure::login_dacl(&target) {
                        Ok(acl) => owned.source_dacl = acl,
                        Err(e) if crate::secure::is_acl_unsupported(&e) => owned.acl_supported = false,
                        Err(e) => return Err(e),
                    }
                }
                if owned.acl_supported {
                    let apply_res = match &owned.source_dacl {
                        Some(acl) => crate::secure::apply_login_dacl(acl, &owned.path),
                        None => crate::secure::apply_default_login_dacl(&owned.path),
                    };
                    if let Err(e) = apply_res {
                        if crate::secure::is_acl_unsupported(&e) {
                            owned.acl_supported = false;
                        } else {
                            return Err(e);
                        }
                    }
                }
                if login {
                    // An NTFS ownership marker lets startup identify our own crash leftovers.
                    owned.marked = fs::write(owner_stream(&owned.path), file_name(&owned.path)).is_ok();
                }
            }
            file.write_all(bytes)?;
            file.sync_all()?;
            return Ok(owned);
        }
    }
    fn replace_login(self, path: &Path, before: Option<&str>) -> Result<(), M> {
        if read_bytes(path)?.map(|b| URL_SAFE_NO_PAD.encode(b)).as_deref() != before {
            return Err(T::CliWriting.into());
        }
        self.commit_login(path)
    }

    fn commit_login(self, path: &Path) -> Result<(), M> {
        let target = self.target_path.clone();
        #[cfg(windows)]
        if self.acl_supported
            && crate::secure::login_dacl(&target).map_err(M::check_permissions)? != self.source_dacl
        {
            return Err(T::PermissionsChanged.into());
        }
        self.commit(&target)
            .map_err(|e| M::replace_file(file_name(path), e))
    }

    fn commit(mut self, path: &Path) -> std::io::Result<()> {
        fs::rename(&self.path, path)?;
        self.renamed = true;
        #[cfg(windows)]
        if self.marked
            && read_bounded(&owner_stream(path), 512).ok().flatten().as_deref()
                == Some(file_name(&self.path).as_bytes())
        {
            let _ = fs::remove_file(owner_stream(path));
        }
        Ok(())
    }
}

pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    PreparedFile::prepare(path, bytes, false)?.commit(path)
}

pub(crate) fn write_secure_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    PreparedFile::prepare_secure(path, bytes)?.commit(path)
}

pub(crate) fn write_login_atomic(path: &Path, bytes: &[u8]) -> Result<(), M> {
    PreparedFile::prepare(path, bytes, true)
        .map_err(|e| M::prepare_replacement(file_name(path), e))?
        .commit_login(path)
}

#[cfg(test)]
mod staging_tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn r1_08_staging_aborts_when_only_the_source_dacl_changes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("auth.json");
        fs::write(&path, "original").unwrap();
        let staged = PreparedFile::prepare(&path, b"replacement", true).unwrap();
        let tmp = staged.path.clone();
        assert!(std::process::Command::new("icacls.exe")
            .arg(&path)
            .args(["/deny", "*S-1-5-32-546:W"])
            .output()
            .unwrap()
            .status
            .success());
        assert!(staged
            .replace_login(&path, Some(&URL_SAFE_NO_PAD.encode("original")))
            .is_err());
        assert_eq!(fs::read(&path).unwrap(), b"original");
        assert!(!tmp.exists());
    }

    #[test]
    fn cli_changes_during_staging_survive_and_the_owned_temporary_file_is_removed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("auth.json");
        fs::write(&path, "initial").unwrap();
        let staged = PreparedFile::prepare(&path, b"target", true).unwrap();
        let owned = staged.path.clone();
        fs::write(&path, "external refresh").unwrap();
        assert!(staged
            .replace_login(&path, Some(&URL_SAFE_NO_PAD.encode("initial")))
            .is_err());
        assert_eq!(fs::read(&path).unwrap(), b"external refresh");
        assert!(!owned.exists());
    }
}

fn seal_json(v: &impl Serialize) -> Result<String, M> {
    let mut plain = serde_json::to_vec(v).map_err(|e| e.to_string())?;
    let sealed = crate::secure::seal(&plain);
    crate::secure::wipe_bytes(&mut plain);
    Ok(URL_SAFE_NO_PAD.encode(sealed?))
}
fn unseal_json<V: for<'de> Deserialize<'de>>(sealed: &str) -> Result<V, M> {
    let decoded = URL_SAFE_NO_PAD.decode(sealed).map_err(|_| T::DamagedData)?;
    let mut raw = crate::secure::unseal(&decoded)?;
    let parsed = serde_json::from_slice(&raw).map_err(|_| T::DamagedData.into());
    crate::secure::wipe_bytes(&mut raw);
    parsed
}

/// What a snapshot seals: the credential files and, for Claude, the account profile that
/// belongs to them (sealed together so one cannot be swapped without the other).
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Sealed {
    files: BTreeMap<String, String>,
    #[serde(default)]
    claude_account: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    agy_subject: Option<String>,
}

impl Drop for Sealed {
    fn drop(&mut self) {
        for v in self.files.values_mut() {
            crate::secure::wipe_string(v);
        }
        if let Some(v) = &mut self.claude_account {
            crate::secure::wipe_value(v);
        }
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum SealedEnvelope {
    Structured(Sealed),
    LegacyFiles(BTreeMap<String, String>),
}

fn sha_bytes(b: &[u8]) -> String {
    format!("{:x}", Sha256::digest(b))
}
fn decode(b: &str) -> Result<Vec<u8>, M> {
    URL_SAFE_NO_PAD.decode(b).map_err(|_| T::DamagedRecovery.into())
}
const CREDENTIAL_LIMIT: u64 = 4 * 1024 * 1024;
const PROFILE_LIMIT: u64 = 32 * 1024 * 1024;
const SNAPSHOT_LIMIT: u64 = 16 * 1024 * 1024;
// A Claude journal may contain a base64 profile, then is encrypted and base64 encoded again.
const JOURNAL_LIMIT: u64 = 128 * 1024 * 1024;

/// Check both the starting size and the bytes read if a writer grows the file.
pub(crate) fn read_bounded(path: &Path, limit: u64) -> std::io::Result<Option<Vec<u8>>> {
    use std::io::{Error, Read};
    let file = match fs::File::open(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        other => other?,
    };
    let too_large = || Error::new(ErrorKind::InvalidData, M::from(T::FileTooLarge));
    if file.metadata()?.len() > limit {
        return Err(too_large());
    }
    let mut bytes = vec![];
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(too_large());
    }
    Ok(Some(bytes))
}
fn read_limited(path: &Path, limit: u64) -> Result<Option<Vec<u8>>, M> {
    read_bounded(path, limit).map_err(|e| M::read_file(file_name(path), e))
}
fn login_file_limit(path: &Path) -> u64 {
    if path.file_name().is_some_and(|name| name == ".claude.json") {
        PROFILE_LIMIT
    } else {
        CREDENTIAL_LIMIT
    }
}
fn read_bytes(path: &Path) -> Result<Option<Vec<u8>>, M> {
    read_limited(path, login_file_limit(path))
}

/// One thing a switch changes: what it held before (None = did not exist) and a hash of
/// what the switch writes, so recovery only undoes our own write.
#[derive(Serialize, Deserialize, Clone)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum Change {
    File {
        path: PathBuf,
        before: Option<String>,
        after: String,
    },
    Wincred {
        target: String,
        before: Option<String>,
        after: String,
        #[serde(default)]
        before_meta: Option<Box<crate::agy::CredentialMetadata>>,
        #[serde(default)]
        after_meta: Option<Box<crate::agy::CredentialMetadata>>,
    },
    CodexKeyring {
        home: PathBuf,
        backend: crate::codex_store::KeyringBackend,
        before: Option<String>,
        after: String,
    },
}

impl Drop for Change {
    fn drop(&mut self) {
        match self {
            Change::File { before, .. }
            | Change::Wincred { before, .. }
            | Change::CodexKeyring { before, .. } => {
                if let Some(b) = before {
                    crate::secure::wipe_string(b);
                }
            }
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Journal {
    provider: String,
    target_key: String,
    created_at: String,
    #[serde(default)]
    attempted: Option<usize>, // Older journals could have attempted the whole plan.
    changes: Vec<Change>,
}

type ChangedState<'a> = (Option<Vec<u8>>, Option<&'a str>, &'a str, M, bool, bool);

fn current_state<'a>(change: &'a Change, config: &Config) -> Result<ChangedState<'a>, M> {
    Ok(match change {
        Change::File { path, before, after } => (
            read_bytes(path)?,
            before.as_deref(),
            after.as_str(),
            M::from(file_name(path)),
            true,
            true,
        ),
        Change::Wincred {
            target,
            before,
            after,
            before_meta,
            after_meta,
        } => {
            let c = crate::agy::read_credential(target)?;
            let matches = |expected: &Option<Box<crate::agy::CredentialMetadata>>| {
                expected
                    .as_deref()
                    .is_none_or(|m| c.as_ref().is_some_and(|c| &c.metadata == m))
            };
            let (orig, written) = (matches(before_meta), matches(after_meta));
            (
                c.map(|c| c.blob.clone()),
                before.as_deref(),
                after.as_str(),
                T::AgyLogin.into(),
                orig,
                written,
            )
        }
        Change::CodexKeyring {
            home,
            backend,
            before,
            after,
        } => {
            let raw = crate::codex_store::read_keyring_backend(home, *backend, config)?;
            (
                raw.map(String::into_bytes),
                before.as_deref(),
                after.as_str(),
                T::CodexKeyring.into(),
                true,
                true,
            )
        }
    })
}

/// Check the full transaction before altering either half of a Claude login.
fn needs_undo(change: &Change, config: &Config) -> Result<bool, M> {
    let (current, before, after, name, original_meta, written_meta) = current_state(change, config)?;
    if original_meta && current == before.map(decode).transpose()? {
        return Ok(false);
    }
    if !written_meta || current.as_deref().map(sha_bytes).as_deref() != Some(after) {
        return Err(M::external_change(name));
    }
    Ok(true)
}

/// For an untouched step in a partial switch, only detect whether our unattempted write somehow landed.
/// Legitimate external updates (e.g., CLI refreshing `.credentials.json`) must not block undoing earlier steps.
fn untouched_has_our_write(change: &Change, config: &Config) -> Result<bool, M> {
    let (current, before, after, _, original_meta, written_meta) = current_state(change, config)?;
    if original_meta && current == before.map(decode).transpose()? {
        return Ok(false);
    }
    Ok(written_meta && current.as_deref().map(sha_bytes).as_deref() == Some(after))
}

fn ensure_agy_stopped(config: &Config) -> Result<(), M> {
    if (config.agy_running)()? {
        Err(T::AgyRunning.into())
    } else {
        Ok(())
    }
}

fn undo(change: &Change, config: &Config) -> Result<(), M> {
    if !needs_undo(change, config)? {
        return Ok(());
    }
    match change {
        Change::File {
            path,
            before: Some(before),
            ..
        } => {
            let mut decoded = decode(before)?;
            let prepared = PreparedFile::prepare(path, &decoded, true)
                .map_err(|e| M::prepare_restore(file_name(path), e));
            crate::secure::wipe_bytes(&mut decoded);
            let prepared = prepared?;
            if !needs_undo(change, config)? {
                return Ok(());
            }
            prepared.commit_login(path)
        }
        Change::File {
            path, before: None, ..
        } => fs::remove_file(path).map_err(|e| M::restore_file(file_name(path), e)),
        Change::Wincred {
            target,
            before,
            before_meta,
            ..
        } => {
            ensure_agy_stopped(config)?;
            match (before, before_meta) {
                (Some(b), Some(meta)) => {
                    let mut decoded = decode(b)?;
                    let res = crate::agy::write_credential(target, &decoded, meta);
                    crate::secure::wipe_bytes(&mut decoded);
                    res
                }
                (Some(b), None) => {
                    let mut decoded = decode(b)?;
                    let res = crate::agy::write_blob(target, &decoded);
                    crate::secure::wipe_bytes(&mut decoded);
                    res
                }
                (None, _) => crate::agy::delete_blob(target),
            }
        }
        Change::CodexKeyring {
            home,
            backend,
            before,
            ..
        } => match before {
            Some(b) => {
                let mut bytes = decode(b)?;
                let raw = String::from_utf8(bytes.clone()).map_err(|_| T::DamagedRecovery)?;
                crate::secure::wipe_bytes(&mut bytes);
                let mut raw = raw;
                let res = crate::codex_store::write_keyring_backend(home, *backend, Some(&raw), config);
                crate::secure::wipe_string(&mut raw);
                res
            }
            None => crate::codex_store::write_keyring_backend(home, *backend, None, config),
        },
    }
}

/// A journal may only touch this provider's own credential files and targets, as
/// configured here. Anything else (e.g. a forged journal) is refused.
fn allowed(config: &Config, provider: Provider, change: &Change) -> bool {
    match change {
        Change::File { path, .. } => config.homes(provider).iter().any(|home| {
            credential_files(provider)
                .iter()
                .any(|f| crate::paths::same_path(&home.join(f), path))
                || (provider == Provider::Claude
                    && crate::paths::same_path(&config.claude_profile(home), path))
        }),
        Change::Wincred { target, .. } => {
            provider == Provider::Agy && target.eq_ignore_ascii_case(&config.agy_target)
        }
        Change::CodexKeyring { home, .. } => {
            provider == Provider::Codex
                && config
                    .homes(provider)
                    .iter()
                    .any(|h| crate::paths::same_path(h, home))
        }
    }
}

/// The live writer knows exactly which prefix committed. Later files can be locked by the CLI.
fn rollback(changes: &[Change], attempted: usize, config: &Config) -> Result<(), M> {
    let started = changes.get(..attempted).ok_or(T::DamagedProgress)?;
    for change in started {
        needs_undo(change, config)?;
    }
    for change in started.iter().rev() {
        undo(change, config)?;
    }
    Ok(())
}

#[derive(Debug, PartialEq)]
pub struct SwitchError {
    pub message: M,
    /// The original login could not be restored; a journal remains for `recover`.
    pub recovery_needed: bool,
}
impl SwitchError {
    fn stop(message: impl Into<M>) -> Self {
        Self {
            message: message.into(),
            recovery_needed: false,
        }
    }
}

/// Result of moving snapshots from an older store.
#[derive(Clone, Default, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Migration {
    pub moved: usize,
    /// Older copies dropped because the store already had a newer one.
    pub kept_newer: usize,
    pub failed: usize,
}

#[cfg(windows)]
fn process_alive(pid: u32) -> bool {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, STILL_ACTIVE},
        System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
    };
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return false;
        }
        let mut code = 0u32;
        let ok = GetExitCodeProcess(handle, &mut code) != 0;
        CloseHandle(handle);
        ok && code == STILL_ACTIVE as u32
    }
}

/// Remove only crash leftovers bearing the application's ownership marker.
pub fn clean_temp_files(config: &Config) {
    #[cfg(windows)]
    for provider in [Provider::Claude, Provider::Codex] {
        for home in config.homes(provider) {
            let paths = credential_files(provider)
                .iter()
                .map(|name| home.join(name))
                .chain((provider == Provider::Claude).then(|| config.claude_profile(home)));
            for path in paths {
                let target = resolve_target_path(&path);
                let Some(parent) = target.parent() else { continue };
                let prefix = format!("{}.token-usage-tmp-", file_name(&target));
                for entry in fs::read_dir(parent).into_iter().flatten().flatten() {
                    let tmp = entry.path();
                    let name = file_name(&tmp);
                    let Some((pid_str, seq)) = name.strip_prefix(&prefix).and_then(|s| s.split_once('-'))
                    else {
                        continue;
                    };
                    let Ok(pid) = pid_str.parse::<u32>() else { continue };
                    if seq.parse::<u64>().is_err() {
                        continue;
                    }
                    let marked_ours = read_bounded(&owner_stream(&tmp), 512).ok().flatten().as_deref()
                        == Some(name.as_bytes());
                    if marked_ours && pid != std::process::id() && !process_alive(pid) {
                        let _ = fs::remove_file(tmp);
                    }
                }
            }
        }
    }
}

/// Windows paths (including junctions and hard links) need not uniquely identify a file.
fn store_file_id(path: &Path) -> std::io::Result<Option<(u64, u128)>> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_BACKUP_SEMANTICS, FILE_READ_ATTRIBUTES};
        options
            .access_mode(FILE_READ_ATTRIBUTES)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS);
    }
    let file = match options.open(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        other => other?,
    };
    #[cfg(windows)]
    {
        use std::{
            mem::{size_of, MaybeUninit},
            os::windows::io::AsRawHandle,
        };
        use windows_sys::Win32::Storage::FileSystem::{
            FileIdInfo, GetFileInformationByHandleEx, FILE_ID_INFO,
        };
        let mut info = MaybeUninit::<FILE_ID_INFO>::uninit();
        if unsafe {
            GetFileInformationByHandleEx(
                file.as_raw_handle(),
                FileIdInfo,
                info.as_mut_ptr().cast(),
                size_of::<FILE_ID_INFO>() as u32,
            )
        } == 0
        {
            let err = std::io::Error::last_os_error();
            if crate::secure::is_acl_unsupported(&err) {
                // Fallback for filesystems without FileIdInfo (FAT32/exFAT/legacy SMB): hash canonical path.
                let canon = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
                let digest = Sha256::digest(crate::paths::display(&canon).to_lowercase().as_bytes());
                let vol = u64::from_le_bytes(digest[..8].try_into().unwrap_or([0; 8]));
                let fid = u128::from_le_bytes(digest[8..24].try_into().unwrap_or([0; 16])).max(1);
                return Ok(Some((vol, fid)));
            }
            return Err(err);
        }
        let info = unsafe { info.assume_init() };
        let id = u128::from_le_bytes(info.FileId.Identifier);
        if id == 0 {
            return Err(std::io::Error::other(M::from(T::UnknownFileId)));
        }
        Ok(Some((info.VolumeSerialNumber, id)))
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = file.metadata()?;
        Ok(Some((meta.dev(), u128::from(meta.ino()))))
    }
}

pub struct Store {
    dir: PathBuf,
    recovery: PathBuf,
}
impl Store {
    pub fn new(data: &Path) -> Self {
        Self {
            dir: data.join("accounts"),
            recovery: data.join("recovery"),
        }
    }
    fn path(&self, provider: Provider, key: &str) -> PathBuf {
        self.dir
            .join(provider.id())
            .join(format!("{}.json", &sha(key)[..24]))
    }
    fn load_optional(path: &Path) -> Result<Option<Snapshot>, M> {
        read_limited(path, SNAPSHOT_LIMIT)?
            .as_deref()
            .map(Self::decode_snapshot)
            .transpose()
    }
    fn decode_snapshot(raw: &[u8]) -> Result<Snapshot, M> {
        let snapshot = serde_json::from_slice(raw).map_err(|_| M::from(T::DamagedData))?;
        Self::open_snapshot(snapshot)
    }

    fn open_snapshot(mut s: Snapshot) -> Result<Snapshot, M> {
        if s.schema_version > SCHEMA_VERSION {
            return Err(T::NewerSnapshot.into());
        }
        if s.schema_version >= 2 && s.sealed.is_none() {
            return Err(T::UnencryptedSnapshot.into());
        }
        if let Some(sealed) = s.sealed.take() {
            // Deserialize directly into zeroized struct without passing through unzeroed serde_json::Value.
            match unseal_json::<SealedEnvelope>(&sealed).map_err(|_| T::SealedUnreadable)? {
                SealedEnvelope::Structured(sealed) => {
                    s.files = sealed.files.clone();
                    s.agy_subject = sealed.agy_subject.clone();
                    s.claude_account = if s.schema_version >= 3 {
                        sealed.claude_account.clone()
                    } else {
                        sealed.claude_account.clone().or_else(|| s.claude_account.clone())
                    };
                }
                SealedEnvelope::LegacyFiles(mut legacy_files) => {
                    if s.schema_version >= 3 {
                        for v in legacy_files.values_mut() {
                            crate::secure::wipe_string(v);
                        }
                        return Err(T::DamagedData.into());
                    }
                    s.files = legacy_files;
                }
            }
        }
        Ok(s)
    }
    fn get_checked(&self, provider: Provider, key: &str) -> Result<Option<Snapshot>, M> {
        let result = Self::load_optional(&self.path(provider, key))?;
        if result.as_ref().is_some_and(|s| s.key != key) {
            return Err(T::FileAccountMismatch.into());
        }
        Ok(result)
    }
    pub fn get(&self, provider: Provider, key: &str) -> Option<Snapshot> {
        self.get_checked(provider, key).ok().flatten()
    }
    pub fn saved_login(&self, provider: Provider, key: &str) -> Result<Option<Login>, M> {
        let Some(snapshot) = self.get_checked(provider, key)? else {
            return Ok(None);
        };
        Self::snapshot_login(provider, &snapshot).map(Some)
    }
    pub(crate) fn snapshot_login(provider: Provider, snapshot: &Snapshot) -> Result<Login, M> {
        let login = Self::snapshot_identity(provider, snapshot)?;
        if login.key.as_deref() != Some(&snapshot.key) {
            return Err(T::CredentialAccountMismatch.into());
        }
        Ok(login)
    }

    fn snapshot_identity(provider: Provider, snapshot: &Snapshot) -> Result<Login, M> {
        for name in credential_files(provider) {
            if snapshot
                .files
                .get(*name)
                .is_some_and(|raw| raw.len() as u64 > CREDENTIAL_LIMIT)
            {
                return Err(M::named_file_too_large(*name));
            }
        }
        let mut login = parse_login(
            provider,
            Path::new(""),
            &snapshot.files,
            snapshot.claude_account.as_ref(),
        )?;
        if let Some(sub) = &snapshot.agy_subject {
            login.bind_agy_subject(sub)?;
        }
        if login.key.as_deref() != Some(&snapshot.key) && login.legacy_key.as_deref() != Some(&snapshot.key) {
            return Err(T::CredentialAccountMismatch.into());
        }
        if provider == Provider::Agy {
            if let Some(meta) = snapshot.files.get(WINCRED_META) {
                serde_json::from_str::<crate::agy::CredentialMetadata>(meta)
                    .map_err(|_| T::SavedMetadataDamaged)?;
            }
        }
        Ok(login)
    }

    fn put(&self, provider: Provider, s: &Snapshot) -> Result<(), M> {
        let mut stored = s.clone();
        stored.schema_version = SCHEMA_VERSION;
        stored.sealed = Some(seal_json(&Sealed {
            files: s.files.clone(),
            claude_account: s.claude_account.clone(),
            agy_subject: s.agy_subject.clone(),
        })?);
        let bytes = serde_json::to_vec_pretty(&stored).map_err(|e| e.to_string())?;
        if bytes.len() as u64 > SNAPSHOT_LIMIT {
            return Err(T::AccountTooLarge.into());
        }
        write_secure_atomic(&self.path(provider, &s.key), &bytes).map_err(M::save_account)
    }
    fn files(&self, provider: Provider) -> Result<Vec<PathBuf>, M> {
        let dir = match fs::read_dir(self.dir.join(provider.id())) {
            Ok(dir) => dir,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(vec![]),
            Err(e) => return Err(M::list_sign_ins(e)),
        };
        let mut paths = vec![];
        for entry in dir {
            let path = entry.map_err(M::list_sign_ins)?.path();
            if path.extension().is_some_and(|x| x == "json") {
                paths.push(path);
            }
        }
        paths.sort();
        Ok(paths)
    }
    /// Return the account key as well for protecting a readable but misnamed active copy.
    fn listed_file(&self, provider: Provider, path: &Path) -> (Entry, Option<String>) {
        let stem = path.file_stem().unwrap_or_default().to_string_lossy();
        let loaded = read_limited(path, SNAPSHOT_LIMIT).and_then(|raw| {
            let raw = raw.ok_or(T::NoSavedFile)?;
            let s = Self::decode_snapshot(&raw)?;
            let identity = Self::snapshot_identity(provider, &s);
            if path == self.path(provider, &s.key)
                && identity.as_ref().is_ok_and(|l| l.key.as_ref() == Some(&s.key))
            {
                return Ok((Entry::Ok(Box::new(s)), None));
            }
            let id = format!("file:{stem}:{}", sha_bytes(&raw));
            let reason = identity
                .as_ref()
                .err()
                .cloned()
                .unwrap_or_else(|| T::FilenameAccountMismatch.into());
            let protected = identity
                .ok()
                .and_then(|mut l| l.key.take())
                .or_else(|| Some(s.key.clone()));
            Ok((Entry::Unreadable { id, reason }, protected))
        });
        loaded.unwrap_or_else(|reason| {
            (
                Entry::Unreadable {
                    id: format!("file:{stem}"),
                    reason,
                },
                None,
            )
        })
    }

    /// Every saved login, including ones that cannot be opened (so they are not silently lost).
    pub fn entries(&self, provider: Provider) -> Result<Vec<Entry>, M> {
        let mut out: Vec<Entry> = self
            .files(provider)?
            .into_iter()
            .map(|p| self.listed_file(provider, &p).0)
            .collect();
        out.sort_by(|a, b| match (a, b) {
            (Entry::Ok(a), Entry::Ok(b)) => a.email.cmp(&b.email).then(a.key.cmp(&b.key)),
            (Entry::Ok(_), _) => std::cmp::Ordering::Less,
            (_, Entry::Ok(_)) => std::cmp::Ordering::Greater,
            _ => std::cmp::Ordering::Equal,
        });
        Ok(out)
    }
    pub fn list(&self, provider: Provider) -> Result<Vec<Snapshot>, M> {
        Ok(self
            .entries(provider)?
            .into_iter()
            .filter_map(|e| match e {
                Entry::Ok(s) => Some(*s),
                Entry::Unreadable { .. } => None,
            })
            .collect())
    }
    pub fn count(&self) -> Result<usize, M> {
        Provider::ALL
            .iter()
            .map(|p| self.files(*p).map(|files| files.len()))
            .sum()
    }

    /// Move snapshots from an older store (plaintext, roaming profile) into this one,
    /// sealing them. A newer copy already here always wins; the old copy is removed only
    /// after the result here has been read back. Running it again changes nothing.
    /// Also re-seals snapshots stored in an older format here.
    pub fn migrate(&self, old_data: &Path) -> Migration {
        let old = Store::new(old_data);
        let mut report = Migration::default();
        let separate = match (store_file_id(&old.dir), store_file_id(&self.dir)) {
            (Ok(Some(old_id)), Ok(local)) => Some(old_id) != local,
            (Ok(None), Ok(_)) => false,
            _ => {
                report.failed += 1;
                return report;
            }
        };
        for provider in Provider::ALL {
            if self.recovery_pending(provider) || (separate && old.recovery_pending(provider)) {
                continue;
            }
            if separate {
                match old.files(provider) {
                    Ok(paths) => {
                        for path in paths {
                            self.migrate_file(provider, &path, &mut report);
                        }
                    }
                    Err(_) => report.failed += 1,
                }
                let _ = fs::remove_dir(old.dir.join(provider.id()));
            }
            let paths = match self.files(provider) {
                Ok(paths) => paths,
                Err(_) => {
                    report.failed += 1;
                    continue;
                }
            };
            for path in paths {
                let outdated = read_limited(&path, SNAPSHOT_LIMIT)
                    .ok()
                    .flatten()
                    .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
                    .is_some_and(|v| {
                        v["files"].is_object()
                            || v["schemaVersion"].as_u64().unwrap_or(0) < u64::from(SCHEMA_VERSION)
                    });
                if outdated {
                    self.migrate_file(provider, &path, &mut report);
                }
            }
        }
        if separate {
            let _ = fs::remove_dir(&old.dir);
        }
        report
    }

    fn migrate_file(&self, provider: Provider, source: &Path, report: &mut Migration) {
        match self.merge_file(provider, source, None) {
            Ok(true) => report.kept_newer += 1,
            Ok(false) => report.moved += 1,
            Err(_) => report.failed += 1,
        }
    }

    fn merge_file(
        &self,
        provider: Provider,
        source: &Path,
        confirmed: Option<(&str, &str)>,
    ) -> Result<bool, M> {
        let identify = |path: &Path| store_file_id(path).map_err(M::locate_saved_file);
        let source_id = identify(source)?.ok_or(T::NoSourceFile)?;
        let original = read_limited(source, SNAPSHOT_LIMIT)?.ok_or(T::NoSourceFile)?;
        let mut incoming = Self::decode_snapshot(&original)?;
        // Validate the original key against the actual credential before translating it.
        // Display metadata (including email learned later) never authorizes a merge.
        let mut login = Self::snapshot_identity(provider, &incoming)?;
        if let Some((blob, sub)) = confirmed {
            if login.files.get(WINCRED).map(String::as_str) != Some(blob) {
                return Err(T::AgySnapshotChanged.into());
            }
            login.bind_agy_subject(sub)?;
            incoming.agy_subject = Some(sub.to_owned());
        }
        incoming.key = login.key.clone().ok_or(T::SavedIdentityUnknown)?;
        incoming.fingerprint = login.fingerprint.clone();
        incoming.email = login.email.clone().or_else(|| incoming.email.take());
        let destination = self.path(provider, &incoming.key);
        if source == destination {
            Self::snapshot_login(provider, &incoming)?;
            self.put(provider, &incoming)?;
            return Ok(false);
        }
        if identify(&destination)? == Some(source_id) {
            return Err(T::SameFile.into());
        }
        let existing = self.get_checked(provider, &incoming.key)?;
        let identical = |a: &Snapshot, b: &Snapshot| {
            a.key == b.key
                && a.files == b.files
                && a.claude_account == b.claude_account
                && a.agy_subject == b.agy_subject
        };
        let keep = match &existing {
            None => false,
            Some(s) => {
                let saved_login = Self::snapshot_login(provider, s)?;
                let at = |v: &Snapshot| {
                    chrono::DateTime::parse_from_rfc3339(&v.saved_at).map_err(|_| T::UnknownSaveTime)
                };
                // A confirmed-expired access token with no refresh grant cannot restore the login.
                let saved_rank = (!saved_login.agy_expired_without_refresh, at(s)?);
                let incoming_rank = (!login.agy_expired_without_refresh, at(&incoming)?);
                match saved_rank.cmp(&incoming_rank) {
                    std::cmp::Ordering::Equal if !identical(s, &incoming) => {
                        return Err(T::ConflictingSignIns.into())
                    }
                    std::cmp::Ordering::Less => false,
                    _ => true,
                }
            }
        };
        let mut chosen = existing.as_ref().filter(|_| keep).unwrap_or(&incoming).clone();
        Self::snapshot_login(provider, &chosen)?;
        let mut update_history = false;
        if let Some(other) = existing.as_ref().map(|s| if keep { &incoming } else { s }) {
            for (field, fallback) in [
                (&mut chosen.email, &other.email),
                (&mut chosen.plan, &other.plan),
                (&mut chosen.organization, &other.organization),
            ] {
                if field.is_none() && fallback.is_some() {
                    field.clone_from(fallback);
                    update_history = true;
                }
            }
            if chosen.checked_at != other.checked_at || chosen.windows != other.windows {
                let checked = |s: &Snapshot| match s.checked_at.as_deref() {
                    Some(at) => chrono::DateTime::parse_from_rfc3339(at)
                        .map(Some)
                        .map_err(|_| T::InvalidCheckTime),
                    None if s.windows.is_empty() => Ok(None),
                    None => Err(T::MissingCheckTime),
                };
                match checked(other)?.cmp(&checked(&chosen)?) {
                    std::cmp::Ordering::Greater => {
                        chosen.checked_at = other.checked_at.clone();
                        chosen.windows = other.windows.clone();
                        update_history = true;
                    }
                    std::cmp::Ordering::Equal if chosen.windows != other.windows => {
                        return Err(T::ConflictingHistory.into())
                    }
                    _ => (),
                }
            }
        }
        if !keep || update_history {
            self.put(provider, &chosen)?;
        }
        // Keep the verified destination in place through removal of the separate source.
        let mut options = fs::OpenOptions::new();
        options.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
            options.share_mode(FILE_SHARE_READ);
        }
        let _destination_guard = options.open(&destination).map_err(M::verify_migration)?;
        let verified_id = identify(&destination)?.ok_or(T::MissingMigration)?;
        let stored = self
            .get_checked(provider, &incoming.key)?
            .ok_or(T::MissingMigration)?;
        if !identical(&stored, &chosen)
            || stored.saved_at != chosen.saved_at
            || stored.checked_at != chosen.checked_at
            || stored.windows != chosen.windows
            || stored.email != chosen.email
            || stored.plan != chosen.plan
            || stored.organization != chosen.organization
            || read_limited(source, SNAPSHOT_LIMIT)?.as_ref() != Some(&original)
        {
            return Err(T::SnapshotChanged.into());
        }
        if verified_id == source_id
            || identify(source)? != Some(source_id)
            || identify(&destination)? != Some(verified_id)
        {
            return Err(T::SnapshotMoved.into());
        }
        fs::remove_file(source).map_err(|e| e.to_string())?;
        Ok(keep)
    }

    /// Resolve an opaque login only against a userinfo identity sealed with the same credential.
    fn restore_agy_subject(&self, login: &mut Login) -> Result<(), M> {
        let mut proof = None;
        // A missing/unavailable history store cannot make the CLI login unreadable.
        // Only subject-keyed records can contain a usable proof. Old refresh-keyed
        // collections need no DPAPI decryptions on the quota path.
        let Ok(paths) = self.files(Provider::Agy) else {
            return Ok(());
        };
        for path in paths {
            let Ok(Some(raw)) = read_limited(&path, SNAPSHOT_LIMIT) else {
                continue;
            };
            let Ok(envelope) = serde_json::from_slice::<Snapshot>(&raw) else {
                continue;
            };
            if !envelope.key.starts_with("google:") || path != self.path(Provider::Agy, &envelope.key) {
                continue;
            }
            let Ok(saved) = Self::open_snapshot(envelope) else {
                continue;
            };
            let Some(sub) = saved.agy_subject.as_ref() else {
                continue;
            };
            if saved.files.get(WINCRED) != login.files.get(WINCRED)
                || Self::snapshot_login(Provider::Agy, &saved).is_err()
            {
                continue;
            }
            if proof.as_ref().is_some_and(|(seen, _)| seen != sub) {
                return Err(T::AgyConflictingIdentities.into());
            }
            proof = Some((sub.clone(), saved.email.clone()));
        }
        if let Some((sub, email)) = proof {
            login.bind_agy_subject(&sub)?;
            login.email = email;
        }
        Ok(())
    }

    /// The caller verifies the ticket and credential fingerprint before supplying userinfo.
    pub fn confirm_agy_subject(&self, login: &Login, sub: &str, email: &str) -> Result<(), M> {
        let provider = Provider::Agy;
        if self.recovery_pending(provider) {
            return Err(T::RecoverBeforeSaving.into());
        }
        let mut confirmed = parse_login(provider, &login.home, &login.files, None)?;
        if login.provider != provider || login.fingerprint != confirmed.fingerprint {
            return Err(T::AgyLoginChanged.into());
        }
        confirmed.settled = login.settled;
        confirmed.bind_agy_subject(sub)?;
        confirmed.email = Some(email.to_owned());
        if let Some(old_key) = &confirmed.legacy_key {
            let path = self.path(provider, old_key);
            if let Ok(Some(old)) = Self::load_optional(&path) {
                if old.key == *old_key && old.files.get(WINCRED) == confirmed.files.get(WINCRED) {
                    self.merge_file(provider, &path, Some((&confirmed.files[WINCRED], sub)))?;
                }
            }
        }
        self.capture(&confirmed)?;
        let key = confirmed.key.as_deref().ok_or(T::MissingVerifiedId)?;
        let mut saved = self
            .get_checked(provider, key)?
            .ok_or(T::MissingVerifiedAccount)?;
        if saved.email.as_deref() != Some(email) {
            saved.email = Some(email.to_owned());
            self.put(provider, &saved)?;
        }
        Ok(())
    }

    /// Save (or refresh) the snapshot of a login, from exactly the bytes it was read from.
    /// Returns whether anything was written. A login that changed moments ago is not saved
    /// yet: a CLI writes token and profile one after the other, and the pair may not match.
    pub fn capture(&self, login: &Login) -> Result<bool, M> {
        self.capture_with_history(login, None)
    }

    pub(crate) fn capture_with_history(
        &self,
        login: &Login,
        history: Option<(&[Value], i64)>,
    ) -> Result<bool, M> {
        if let Some(reason) = login.readonly {
            return Err(reason.into());
        }
        let key = login.key.as_ref().ok_or(T::UnknownAccount)?;
        if !login.settled {
            return Err(T::SignInSettling.into());
        }
        let previous = self.get_checked(login.provider, key)?;
        if let Some(saved) = &previous {
            let saved_login = Self::snapshot_login(login.provider, saved)?;
            if login.agy_expired_without_refresh && !saved_login.agy_expired_without_refresh {
                if let Some((windows, at)) = history {
                    let checked = saved
                        .checked_at
                        .as_deref()
                        .and_then(|time| timestamp(&json!(time)));
                    if checked.is_none_or(|old| at > old || (at == old && windows != saved.windows)) {
                        self.record_success(login.provider, key, windows, &iso(at))?;
                    }
                }
                return Ok(false);
            }
        }
        if login.provider == Provider::Agy && key.starts_with("refresh:") && previous.is_none() {
            return Err(T::AgyMissingIdentity.into());
        }
        if previous
            .as_ref()
            .is_some_and(|p| p.fingerprint == login.fingerprint && p.schema_version == SCHEMA_VERSION)
        {
            return Ok(false);
        }
        if login.provider == Provider::Claude && login.claude_account.is_none() {
            return Err(T::ClaudeNoProfileToSave.into());
        }
        if !login.identity_verified {
            return Err(T::VerifyClaudeBeforeSaving.into());
        }
        let mut previous = previous.unwrap_or_default();
        if let Some((windows, at)) = history {
            if previous
                .checked_at
                .as_ref()
                .and_then(|s| timestamp(&json!(s)))
                .is_none_or(|t| at >= t)
            {
                previous.windows = windows.to_vec();
                previous.checked_at = Some(iso(at));
            }
        }
        self.put(
            login.provider,
            &Snapshot {
                schema_version: SCHEMA_VERSION,
                key: key.clone(),
                email: login.email.clone().or(previous.email.clone()),
                plan: login.plan.clone().or(previous.plan.clone()),
                organization: login.organization.clone().or(previous.organization.clone()),
                saved_at: iso(now_ms()),
                fingerprint: login.fingerprint.clone(),
                files: login.files.clone(),
                sealed: None,
                claude_account: login.claude_account.clone(),
                agy_subject: login.agy_subject.clone(),
                windows: previous.windows.clone(),
                checked_at: previous.checked_at.clone(),
            },
        )?;
        Ok(true)
    }

    /// A fresh successful lookup for this account (also when the numbers did not change).
    pub fn record_success(
        &self,
        provider: Provider,
        key: &str,
        windows: &[Value],
        at: &str,
    ) -> Result<(), M> {
        if let Some(mut s) = self.get_checked(provider, key)? {
            Self::snapshot_login(provider, &s)?;
            let now = now_ms();
            let stale_future = s
                .checked_at
                .as_ref()
                .and_then(|t| timestamp(&json!(t)))
                .is_some_and(|old| old > now + 60_000);
            if !stale_future
                && timestamp(&json!(at))
                    .zip(s.checked_at.as_ref().and_then(|t| timestamp(&json!(t))))
                    .is_some_and(|(new, old)| new < old)
            {
                return Ok(());
            }
            s.windows = windows.to_vec();
            s.checked_at = Some(at.to_string());
            self.put(provider, &s)?;
        }
        Ok(())
    }

    /// Fill in details learned from the service (agy email, Claude organization).
    pub fn set_details(
        &self,
        provider: Provider,
        key: &str,
        email: Option<&str>,
        organization: Option<&str>,
        plan: Option<&str>,
    ) -> Result<(), M> {
        if let Some(mut s) = self.get_checked(provider, key)? {
            Self::snapshot_login(provider, &s)?;
            let mut changed = false;
            if let (None, Some(e)) = (&s.email, email) {
                s.email = Some(e.to_string());
                changed = true;
            }
            if let (None, Some(o)) = (&s.organization, organization) {
                s.organization = Some(o.to_string());
                changed = true;
            }
            if let Some(plan) = plan.filter(|p| !p.trim().is_empty() && s.plan.as_deref() != Some(*p)) {
                s.plan = Some(plan.to_owned());
                changed = true;
            }
            if changed {
                self.put(provider, &s)?;
            }
        }
        Ok(())
    }

    /// Remove one saved login by account key, or an unreadable entry by its "file:" id.
    pub fn remove(&self, provider: Provider, id: &str, current: Option<&str>) -> Result<(), M> {
        let path = if let Some(file_id) = id.strip_prefix("file:") {
            let stem = file_id.rsplit_once(':').map_or(file_id, |(name, _)| name);
            let path = self
                .files(provider)?
                .into_iter()
                .find(|p| p.file_stem().and_then(|s| s.to_str()) == Some(stem))
                .ok_or(T::NoFileToDelete)?;
            let (entry, key) = self.listed_file(provider, &path);
            if !matches!(entry, Entry::Unreadable { id: listed, .. } if listed == id) {
                return Err(T::SavedAccountChanged.into());
            }
            if key.is_some() && key.as_deref() == current {
                return Err(T::CannotDeleteCurrent.into());
            }
            path
        } else {
            let saved = self.get_checked(provider, id)?.ok_or(T::NoAccountToDelete)?;
            if current.is_some()
                && Self::snapshot_identity(provider, &saved)
                    .ok()
                    .and_then(|mut l| l.key.take())
                    .as_deref()
                    == current
            {
                return Err(T::CannotDeleteCurrent.into());
            }
            self.path(provider, id)
        };
        if current
            .is_some_and(|key| file_name(&self.path(provider, key)).eq_ignore_ascii_case(&file_name(&path)))
        {
            return Err(T::CannotDeleteCurrent.into());
        }
        fs::remove_file(path).map_err(M::delete_account)
    }

    /// Delete every saved login (best-effort so one locked file never skips deleting others).
    pub fn clear(&self) -> Result<(), M> {
        fn remove_best_effort(dir: &Path, first_err: &mut Option<std::io::Error>) {
            let entries = match fs::read_dir(dir) {
                Ok(e) => e,
                Err(e) if e.kind() == ErrorKind::NotFound => return,
                Err(e) => {
                    first_err.get_or_insert(e);
                    return;
                }
            };
            for entry in entries {
                match entry {
                    Ok(entry) => {
                        let path = entry.path();
                        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
                        if is_dir {
                            remove_best_effort(&path, first_err);
                            if let Err(e) = fs::remove_dir(&path) {
                                if e.kind() != ErrorKind::NotFound {
                                    first_err.get_or_insert(e);
                                }
                            }
                        } else if let Err(e) = fs::remove_file(&path) {
                            if e.kind() != ErrorKind::NotFound {
                                first_err.get_or_insert(e);
                            }
                        }
                    }
                    Err(e) => {
                        first_err.get_or_insert(e);
                    }
                }
            }
        }
        let mut first_err = None;
        remove_best_effort(&self.dir, &mut first_err);
        if let Err(e) = fs::remove_dir(&self.dir) {
            if e.kind() != ErrorKind::NotFound {
                first_err.get_or_insert(e);
            }
        }
        match first_err {
            Some(e) => Err(match self.count() {
                Ok(0) => return Ok(()),
                Ok(n) => M::remaining_sign_ins(n.to_string(), e),
                Err(reason) => M::cleanup_count_unknown(e, reason),
            }),
            None => Ok(()),
        }
    }

    pub fn discard_recovery(&self, provider: Provider) -> Result<(), M> {
        let path = self.journal_path(provider);
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(M::clear_recovery(e)),
        }
        let _ = fs::remove_file(path.with_extension("done"));
        Ok(())
    }

    fn journal_path(&self, provider: Provider) -> PathBuf {
        self.recovery.join(format!("{}.json", provider.id()))
    }
    pub fn recovery_pending(&self, provider: Provider) -> bool {
        self.journal_path(provider).try_exists().unwrap_or(true)
    }

    fn mark_complete(&self, provider: Provider, sealed_journal: &str) -> Result<(), M> {
        let marker = seal_json(&sha(sealed_journal.trim()))?;
        write_secure_atomic(
            &self.journal_path(provider).with_extension("done"),
            marker.as_bytes(),
        )
        .map_err(M::save_completion)
    }
    fn clear_journal(&self, provider: Provider) -> Result<(), M> {
        let path = self.journal_path(provider);
        fs::remove_file(&path).map_err(M::clear_recovery)?;
        // A leftover marker only identifies the exact (randomly sealed) old journal.
        let _ = fs::remove_file(path.with_extension("done"));
        Ok(())
    }

    /// Restore the login a switch replaced, from its journal (after a crash or a failed
    /// rollback). Only this provider's configured credential locations may be touched.
    /// The journal is removed only when everything is back.
    pub fn recover(&self, config: &Config, provider: Provider) -> Result<(), M> {
        let path = self.journal_path(provider);
        let Some(bytes) = read_limited(&path, JOURNAL_LIMIT)? else {
            return Ok(());
        };
        let raw = std::str::from_utf8(&bytes).map_err(|_| T::DamagedRecovery)?;
        if let Ok(Some(marker)) = read_text(&path.with_extension("done")) {
            if unseal_json::<String>(marker.trim()).ok().as_deref() == Some(sha(raw.trim()).as_str()) {
                return self.clear_journal(provider);
            }
        }
        let journal: Journal = unseal_json(raw.trim())?;
        // A CLI upgrade can change the live target after a crash. Validate and lock
        // the original target for this rollback only, without redirecting live reads.
        let mut recovery_config = config.clone();
        if provider == Provider::Agy {
            if let Some(original) = journal.changes.iter().find_map(|change| match change {
                Change::Wincred { target, .. } => Some(target),
                _ => None,
            }) {
                if config.allow_agy_recovery(original) {
                    recovery_config.agy_target.clone_from(original);
                }
            }
        }
        let config = &recovery_config;
        if journal.provider != provider.id() || !journal.changes.iter().all(|c| allowed(config, provider, c))
        {
            return Err(T::RecoveryPathMismatch.into());
        }
        let _guard = (provider == Provider::Agy)
            .then(|| crate::agy::CredentialGuard::enter(&config.agy_target, true))
            .transpose()?;
        if provider == Provider::Agy {
            ensure_agy_stopped(config)?;
        }
        let attempted = journal.attempted.unwrap_or(journal.changes.len());
        for change in journal.changes.get(attempted..).ok_or(T::DamagedProgress)? {
            if untouched_has_our_write(change, config)? {
                return Err(T::UnrelatedChange.into());
            }
        }
        rollback(&journal.changes, attempted, config)?;
        self.mark_complete(provider, raw)?;
        self.clear_journal(provider)
    }

    /// Swap a saved login into the CLI. Order: validate the target, save the current login
    /// (its latest tokens), journal what will change, change it (re-checking each item right
    /// before writing), then read it back.
    pub fn switch(
        &self,
        config: &Config,
        provider: Provider,
        key: &str,
        pin: Option<&Path>,
    ) -> Result<(), SwitchError> {
        self.switch_from(config, provider, key, pin, None)
    }

    pub fn switch_from(
        &self,
        config: &Config,
        provider: Provider,
        key: &str,
        pin: Option<&Path>,
        expected: Option<&ExpectedLogin>,
    ) -> Result<(), SwitchError> {
        self.switch_from_verified(config, provider, key, pin, expected, None)
    }

    pub fn switch_from_verified(
        &self,
        config: &Config,
        provider: Provider,
        key: &str,
        pin: Option<&Path>,
        expected: Option<&ExpectedLogin>,
        verified_claude_profile: Option<(&str, &Value)>,
    ) -> Result<(), SwitchError> {
        self.switch_inner(
            config,
            provider,
            key,
            pin,
            expected,
            verified_claude_profile,
            false,
        )
    }

    /// Test hook: stops right after the first change, as a crash would (journal left behind).
    #[doc(hidden)]
    pub fn switch_and_crash(
        &self,
        config: &Config,
        provider: Provider,
        key: &str,
    ) -> Result<(), SwitchError> {
        self.switch_inner(config, provider, key, None, None, None, true)
    }

    #[allow(clippy::too_many_arguments)]
    fn switch_inner(
        &self,
        config: &Config,
        provider: Provider,
        key: &str,
        pin: Option<&Path>,
        expected: Option<&ExpectedLogin>,
        verified_claude_profile: Option<(&str, &Value)>,
        crash: bool,
    ) -> Result<(), SwitchError> {
        if self.recovery_pending(provider) {
            return Err(SwitchError {
                message: T::RecoverFirst.into(),
                recovery_needed: true,
            });
        }
        let target = self
            .get_checked(provider, key)
            .map_err(|e| SwitchError::stop(M::damaged_sign_in(e)))?
            .ok_or_else(|| SwitchError::stop(T::SavedAccountUnavailable))?;
        // The snapshot must really be that account, with everything the CLI needs.
        let check =
            Self::snapshot_login(provider, &target).map_err(|e| SwitchError::stop(M::damaged_sign_in(e)))?;
        let _guard = (provider == Provider::Agy)
            .then(|| crate::agy::CredentialGuard::enter(&config.agy_target, true))
            .transpose()
            .map_err(SwitchError::stop)?;
        if provider == Provider::Agy {
            ensure_agy_stopped(config).map_err(SwitchError::stop)?;
        }
        let (home, mut current) =
            command_source(config, provider, pin, expected).map_err(SwitchError::stop)?;
        if let Some(login) = &mut current {
            if provider == Provider::Claude {
                if let Some((fp, profile)) = verified_claude_profile {
                    if fp == login.fingerprint {
                        login.verify_claude_profile(profile);
                    }
                }
            }
            if login.key.is_none() {
                return Err(SwitchError::stop(T::BackupUnknownAccount));
            }
            if login.key.as_deref() == Some(key) {
                if provider == Provider::Claude && login.fingerprint != check.fingerprint {
                    return Err(SwitchError::stop(T::ClaudeProfileMismatch));
                }
                return Ok(());
            }
        }
        let home = home.ok_or_else(|| SwitchError::stop(T::CliHomeMissing))?;

        // Work out every write up front: what is there now and exactly what will replace it.
        let busy = || SwitchError::stop(M::provider_updating(provider.label()));
        let mut plan: Vec<(Change, Vec<u8>)> = vec![];
        let mut target_fingerprint = check.fingerprint.clone();
        let claude_file = config.claude_profile(&home);
        if provider == Provider::Claude {
            let before = read_bytes(&claude_file).map_err(SwitchError::stop)?;
            // Keep every other Claude setting; only the account profile changes.
            let mut cfg: Value = match &before {
                Some(b) => serde_json::from_slice(b).map_err(|_| SwitchError::stop(T::ClaudeConfigSwitch))?,
                None => json!({}),
            };
            if current.as_ref().is_some_and(|login| {
                cfg.get("oauthAccount").filter(|v| v.is_object()) != login.claude_account.as_ref()
            }) {
                return Err(busy());
            }
            let account = target
                .claude_account
                .clone()
                .ok_or_else(|| SwitchError::stop(T::ClaudeProfileMissing))?;
            cfg.as_object_mut()
                .ok_or_else(|| SwitchError::stop(T::ClaudeConfigFormat))?
                .insert("oauthAccount".into(), account);
            let new = serde_json::to_vec_pretty(&cfg).map_err(|e| SwitchError::stop(e.to_string()))?;
            plan.push((
                Change::File {
                    path: claude_file.clone(),
                    before: before.map(|b| URL_SAFE_NO_PAD.encode(b)),
                    after: sha_bytes(&new),
                },
                new,
            ));
        }
        if provider == Provider::Codex {
            let codex_target = crate::codex_store::write_target(&home, config).map_err(SwitchError::stop)?;
            let new_raw = target
                .files
                .get("auth.json")
                .or_else(|| target.files.get(CODEX_KEYRING))
                .ok_or_else(|| SwitchError::stop(M::saved_field_missing("auth.json")))?;
            let new_bytes = new_raw.as_bytes().to_vec();
            target_fingerprint = fingerprint(&BTreeMap::from([("auth.json".to_string(), new_raw.clone())]));
            match codex_target {
                crate::codex_store::WriteTarget::File => {
                    let path = home.join("auth.json");
                    let before = read_bytes(&path).map_err(SwitchError::stop)?;
                    if before.as_deref()
                        != current
                            .as_ref()
                            .and_then(|l| l.files.get("auth.json"))
                            .map(|s| s.as_bytes())
                    {
                        return Err(busy());
                    }
                    plan.push((
                        Change::File {
                            path,
                            before: before.map(|b| URL_SAFE_NO_PAD.encode(b)),
                            after: sha_bytes(&new_bytes),
                        },
                        new_bytes,
                    ));
                }
                crate::codex_store::WriteTarget::Keyring(backend) => {
                    let before = crate::codex_store::read_keyring_backend(&home, backend, config)
                        .map_err(SwitchError::stop)?;
                    if before.as_deref()
                        != current
                            .as_ref()
                            .and_then(|l| l.files.get("auth.json"))
                            .map(String::as_str)
                    {
                        return Err(busy());
                    }
                    plan.push((
                        Change::CodexKeyring {
                            home: home.clone(),
                            backend,
                            before: before.map(|b| URL_SAFE_NO_PAD.encode(b.as_bytes())),
                            after: sha_bytes(&new_bytes),
                        },
                        new_bytes,
                    ));
                }
            }
        } else {
            for name in credential_files(provider) {
                let path = home.join(name);
                let before = read_bytes(&path).map_err(SwitchError::stop)?;
                if before.as_deref()
                    != current
                        .as_ref()
                        .and_then(|l| l.files.get(*name))
                        .map(|s| s.as_bytes())
                {
                    return Err(busy());
                }
                let new = target
                    .files
                    .get(*name)
                    .ok_or_else(|| SwitchError::stop(M::saved_field_missing(*name)))?
                    .as_bytes()
                    .to_vec();
                plan.push((
                    Change::File {
                        path,
                        before: before.map(|b| URL_SAFE_NO_PAD.encode(b)),
                        after: sha_bytes(&new),
                    },
                    new,
                ));
            }
        }
        if provider == Provider::Agy {
            let record = crate::agy::read_credential(&config.agy_target).map_err(SwitchError::stop)?;
            let before = record.as_ref().map(|c| URL_SAFE_NO_PAD.encode(&c.blob));
            let meta = record.map(|c| c.metadata.clone());
            let current_meta = current
                .as_ref()
                .and_then(|l| l.files.get(WINCRED_META))
                .map(|m| serde_json::from_str(m))
                .transpose()
                .map_err(|_| busy())?;
            if before.as_ref() != current.as_ref().and_then(|l| l.files.get(WINCRED)) || meta != current_meta
            {
                return Err(busy());
            }
            let new = target
                .files
                .get(WINCRED)
                .map(|b| decode(b))
                .transpose()
                .map_err(SwitchError::stop)?
                .ok_or_else(|| SwitchError::stop(T::NoSavedAgy))?;
            let target_meta = target
                .files
                .get(WINCRED_META)
                .map(|m| serde_json::from_str(m))
                .transpose()
                .map_err(|_| SwitchError::stop(T::SavedMetadataDamaged))?
                .or_else(|| meta.clone())
                .unwrap_or_default();
            let mut expected_files = target.files.clone();
            expected_files.insert(
                WINCRED_META.into(),
                serde_json::to_string(&target_meta).map_err(|_| SwitchError::stop(T::VerifyAgyMetadata))?,
            );
            target_fingerprint = fingerprint(&expected_files);
            plan.push((
                Change::Wincred {
                    target: config.agy_target.clone(),
                    before,
                    after: sha_bytes(&new),
                    before_meta: meta.map(Box::new),
                    after_meta: Some(Box::new(target_meta)),
                },
                new,
            ));
        }
        for (change, bytes) in &plan {
            if let Change::File { path, .. } = change {
                if bytes.len() as u64 > login_file_limit(path) {
                    return Err(SwitchError::stop(M::replacement_too_large(file_name(path))));
                }
            }
        }
        if provider == Provider::Codex {
            if let Some(reason) = crate::codex_store::readonly_reason(&home, config) {
                return Err(SwitchError::stop(reason));
            }
        }
        if let Some(login) = &current {
            self.capture(login)
                .map_err(|e| SwitchError::stop(M::save_before_switch(e)))?;
        }
        let changes: Vec<Change> = plan.iter().map(|(c, _)| c.clone()).collect();
        let mut journal = Journal {
            provider: provider.id().into(),
            target_key: key.to_string(),
            created_at: iso(now_ms()),
            attempted: Some(1),
            changes: changes.clone(),
        };
        let mut sealed =
            seal_json(&journal).map_err(|e| SwitchError::stop(M::create_recovery_before_switch(e)))?;
        write_secure_atomic(&self.journal_path(provider), sealed.as_bytes())
            .map_err(|e| SwitchError::stop(M::save_recovery_before_switch(e)))?;

        let mut applied = 0;
        let mut apply = || -> Result<(), M> {
            for (change, new) in &plan {
                if journal.attempted != Some(applied + 1) {
                    journal.attempted = Some(applied + 1);
                    let armed = seal_json(&journal)?;
                    write_secure_atomic(&self.journal_path(provider), armed.as_bytes())
                        .map_err(M::save_recovery_progress)?;
                    sealed = armed;
                }
                // Right before each write: still what we recorded? Otherwise the CLI is busy.
                match change {
                    Change::File { path, before, .. } => {
                        let prepared = PreparedFile::prepare(path, new, true)
                            .map_err(|e| M::prepare_replacement(file_name(path), e))?;
                        if provider == Provider::Codex {
                            if let Some(reason) = crate::codex_store::readonly_reason(&home, config) {
                                return Err(reason);
                            }
                        }
                        prepared.replace_login(path, before.as_deref())?;
                    }
                    Change::Wincred {
                        target,
                        before,
                        before_meta,
                        after_meta,
                        ..
                    } => {
                        let current = crate::agy::read_credential(target)?;
                        if current.as_ref().map(|c| URL_SAFE_NO_PAD.encode(&c.blob)) != *before
                            || current.as_ref().map(|c| &c.metadata) != before_meta.as_deref()
                        {
                            return Err(T::AgyUpdating.into());
                        }
                        ensure_agy_stopped(config)?;
                        crate::agy::write_credential(
                            target,
                            new,
                            after_meta.as_deref().ok_or(T::MissingAgyMetadata)?,
                        )?;
                    }
                    Change::CodexKeyring {
                        home,
                        backend,
                        before,
                        ..
                    } => {
                        let current = crate::codex_store::read_keyring_backend(home, *backend, config)?;
                        if current.as_ref().map(|s| URL_SAFE_NO_PAD.encode(s.as_bytes())) != *before {
                            return Err(T::CliWriting.into());
                        }
                        let raw = std::str::from_utf8(new).map_err(|_| T::CodexAuthEncoding)?;
                        crate::codex_store::write_keyring_backend(home, *backend, Some(raw), config)?;
                    }
                }
                applied += 1;
                if crash {
                    return Err("__crash__".into());
                }
            }
            // Read it back: the CLI must now see exactly the target account.
            match read_login(provider, &home, config)? {
                Some(l) if l.key.as_deref() == Some(key) && l.fingerprint == target_fingerprint => Ok(()),
                _ => Err(T::SwitchTargetMismatch.into()),
            }
        };
        let result = apply().and_then(|_| self.mark_complete(provider, &sealed));
        match result {
            Ok(()) => self.clear_journal(provider).map_err(|e| SwitchError {
                message: M::switch_completed_cleanup(e),
                recovery_needed: true,
            }),
            Err(e) if matches!(&e, M::Literal(code) if code == "__crash__") => Err(SwitchError {
                message: T::Interrupted.into(),
                recovery_needed: true,
            }),
            // Roll back from the changes in memory, not from the journal on disk.
            Err(e) => match rollback(&changes, applied, config) {
                Ok(()) => {
                    if let Err(cleanup) = self.clear_journal(provider) {
                        let marker = self.mark_complete(provider, &sealed);
                        let detail = marker.err().unwrap_or(cleanup);
                        let msg = if applied == 0 {
                            M::switch_needs_cleanup(e, detail)
                        } else {
                            M::restored_needs_cleanup(e, detail)
                        };
                        return Err(SwitchError {
                            message: msg,
                            recovery_needed: true,
                        });
                    }
                    let msg = if applied == 0 { e } else { M::restored_sign_in(e) };
                    Err(SwitchError::stop(msg))
                }
                Err(r) => {
                    // Once the live operation has reported failure, its applied prefix is known.
                    journal.attempted = Some(applied);
                    let narrowed = seal_json(&journal).and_then(|record| {
                        write_secure_atomic(&self.journal_path(provider), record.as_bytes()).map_err(M::from)
                    });
                    let detail = narrowed
                        .err()
                        .map(M::recovery_progress_detail)
                        .unwrap_or_else(|| "".into());
                    Err(SwitchError {
                        message: M::rollback_failed(e, r, detail),
                        recovery_needed: true,
                    })
                }
            },
        }
    }
}

/// Whether a capture error only means "try again in a moment".
pub fn is_unsettled(e: &M) -> bool {
    matches!(e, M::Text(T::SignInSettling))
}

#[cfg(test)]
#[path = "accounts/identity_tests.rs"]
mod identity_tests;
