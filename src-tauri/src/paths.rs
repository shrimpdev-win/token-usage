use crate::provider::Provider;
use std::{
    collections::{BTreeMap, HashSet},
    env,
    path::PathBuf,
    sync::Arc,
};

/// Where each CLI keeps its login, where we keep ours, and which services we talk to.
/// Everything a test needs to isolate is a field here, so tests never depend on
/// environment variables or the build mode to stay away from the real profile.
#[derive(Clone)]
pub struct Config {
    pub claude: Vec<PathBuf>,
    /// Only the discovered default home uses the profile next to the directory.
    pub default_claude_home: Option<PathBuf>,
    pub codex: Vec<PathBuf>,
    pub agy: Vec<PathBuf>,
    /// User-registered custom CLI home folders persisted in settings.
    pub custom_homes: BTreeMap<Provider, Vec<PathBuf>>,
    pub live_usage: bool,
    /// Whether `agy.exe -p /usage` may be spawned when Cloud Code RPC omits Gemini limits or token expires.
    pub allow_agy_cli: bool,
    /// Saved account snapshots and recovery journals. Persistent, local (non-roaming).
    pub data: PathBuf,
    /// Credential Manager target holding agy's login.
    pub agy_target: String,
    pub agy_running: fn() -> Result<bool, crate::i18n::Message>,
    /// Cloud Code hosts tried in order for agy quota.
    pub cloud_code_hosts: Vec<String>,
    /// Entire CLI boundary, including version lookup. None never launches a process.
    pub agy_cli: Option<Arc<crate::agy::Cli>>,
    pub clock: Arc<dyn crate::clock::Clock>,
    /// Google userinfo endpoint (agy account email); None skips the lookup.
    pub userinfo_url: Option<String>,
    /// Re-scan the default CLI folders on every status (picks up CLIs installed later).
    /// Off for tests so injected folders stay the only ones.
    pub auto_discover: bool,
    /// A login whose files changed within this many ms is not saved yet (a CLI writes the
    /// token and the account profile one after the other).
    pub login_settle_ms: u64,
}

/// Test/development overrides. Release builds ignore them so a stray environment
/// variable cannot redirect where logins are read from, written to, or sent.
/// (The CLIs' own CLAUDE_CONFIG_DIR / CLAUDE_HOME / CODEX_HOME are always honoured.)
pub fn dev_env(name: &str) -> Option<String> {
    if cfg!(debug_assertions) {
        env::var(name).ok()
    } else {
        None
    }
}

fn roots(list: &str, vars: &[&str], defaults: Vec<PathBuf>) -> Vec<PathBuf> {
    let explicit: Vec<_> = dev_env(list)
        .into_iter()
        .flat_map(|s| {
            s.split([';', ','])
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .map(PathBuf::from)
                .collect::<Vec<_>>()
        })
        .collect();
    let candidates: Vec<PathBuf> = if explicit.is_empty() {
        vars.iter()
            .filter_map(env::var_os)
            .map(PathBuf::from)
            .chain(defaults)
            .collect()
    } else {
        explicit
    };
    let mut seen = HashSet::new();
    candidates
        .into_iter()
        .filter_map(|p| std::fs::canonicalize(p).ok())
        .filter(|p| p.is_dir())
        .filter(|p| {
            let key = p.to_string_lossy().into_owned();
            seen.insert(if cfg!(windows) { key.to_lowercase() } else { key })
        })
        .collect()
}

pub const AGY_TARGET: &str = "gemini:antigravity";
const AGY_UNIFIED_TARGET: &str = "gemini:antigravity-unified";

fn should_upgrade_agy<T, E>(current: &str, probe: impl FnOnce() -> Result<Option<T>, E>) -> bool {
    current == AGY_TARGET && matches!(probe(), Ok(Some(_)))
}

fn agy_recovery_allowed(current: &str, original: &str) -> bool {
    matches!(current, AGY_TARGET | AGY_UNIFIED_TARGET) && matches!(original, AGY_TARGET | AGY_UNIFIED_TARGET)
}

const CLOUD_CODE_HOSTS: [&str; 2] = [
    "https://daily-cloudcode-pa.googleapis.com",
    "https://cloudcode-pa.googleapis.com",
];
const USERINFO_URL: &str = "https://www.googleapis.com/oauth2/v3/userinfo";

/// Allow only `https://` URLs or loopback `http://` endpoints for debug overrides.
pub(crate) fn allowed_override_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let parsed = reqwest::Url::parse(trimmed).ok()?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return None;
    }
    match parsed.scheme() {
        "https" if parsed.has_host() => Some(trimmed.to_string()),
        "http" => {
            let loopback = match parsed.host_str() {
                Some(h) if h.eq_ignore_ascii_case("localhost") => true,
                Some("127.0.0.1" | "[::1]") => true,
                _ => false,
            };
            loopback.then(|| trimmed.to_string())
        }
        _ => None,
    }
}

impl Config {
    pub fn discover(data: PathBuf) -> Self {
        let clock: Arc<dyn crate::clock::Clock> = Arc::new(crate::clock::SystemClock);
        let agy_target = dev_env("AGY_CREDENTIAL_TARGET").unwrap_or_else(|| AGY_TARGET.into());
        let cloud_code_override = dev_env("CLOUD_CODE_URL");
        let mut config = Self {
            claude: vec![],
            default_claude_home: None,
            codex: vec![],
            agy: vec![],
            custom_homes: BTreeMap::new(),
            live_usage: dev_env("LIVE_USAGE").as_deref() != Some("0"),
            allow_agy_cli: true,
            data: dev_env("USAGE_DATA_DIR").map(PathBuf::from).unwrap_or(data),
            agy_target: agy_target.clone(),
            agy_running: crate::agy::running,
            // A test endpoint replaces the real hosts entirely: no fallback to production.
            cloud_code_hosts: match &cloud_code_override {
                Some(url) => allowed_override_url(url).into_iter().collect(),
                None => CLOUD_CODE_HOSTS.map(String::from).to_vec(),
            },
            agy_cli: if cloud_code_override.is_none()
                && dev_env("LIVE_USAGE").as_deref() != Some("0")
                && agy_target == AGY_TARGET
            {
                Some(Arc::new(crate::agy::Cli::installed(clock.clone(), agy_target)))
            } else {
                None
            },
            clock,
            userinfo_url: match &cloud_code_override {
                Some(_) => dev_env("USERINFO_URL").as_deref().and_then(allowed_override_url),
                None => Some(USERINFO_URL.into()),
            },
            auto_discover: true,
            login_settle_ms: 2_000,
        };
        config.rediscover();
        config
    }

    /// Refresh the CLI folders (cheap: a few canonicalize calls).
    pub fn rediscover(&mut self) {
        if !self.auto_discover {
            return;
        }
        let home = dirs::home_dir();
        let mut codex_defaults = Vec::new();
        if let Some(home) = &home {
            codex_defaults.push(home.join(".codex"));
        }
        // GUI launches do not inherit the CLI's CODEX_HOME. Also discover Orca's known runtime.
        if let Some(roaming) = dirs::config_dir() {
            codex_defaults.push(roaming.join("orca/codex-runtime-home/home"));
        }
        let claude_default = home.as_ref().map(|h| h.join(".claude"));
        self.claude = roots(
            "CLAUDE_HOMES",
            &["CLAUDE_HOME", "CLAUDE_CONFIG_DIR"],
            claude_default.iter().cloned().collect(),
        );
        self.default_claude_home = if dev_env("CLAUDE_HOMES").is_some_and(|s| !s.trim().is_empty()) {
            None
        } else {
            claude_default
                .and_then(|d| std::fs::canonicalize(d).ok())
                .filter(|d| {
                    !["CLAUDE_HOME", "CLAUDE_CONFIG_DIR"]
                        .into_iter()
                        .filter_map(env::var_os)
                        .filter_map(|p| std::fs::canonicalize(p).ok())
                        .any(|custom| custom == *d)
                })
        };
        self.codex = roots("CODEX_HOMES", &["CODEX_HOME"], codex_defaults);
        // Keep one default installation marker ahead of the user's selectable folders.
        self.agy = discover_agy(
            dev_env("AGY_HOMES").as_deref(),
            home.as_deref(),
            dirs::config_dir().as_deref(),
        );
        self.merge_custom_homes();
        if !self.agy.is_empty()
            && dev_env("AGY_CREDENTIAL_TARGET").is_none()
            && should_upgrade_agy(&self.agy_target, || {
                crate::agy::read_credential(AGY_UNIFIED_TARGET)
            })
        {
            // Stay on unified through logout or token rotation. Never revive a stale account.
            self.agy_target = AGY_UNIFIED_TARGET.into();
            if self.agy_cli.is_some() {
                self.agy_cli = Some(Arc::new(crate::agy::Cli::installed(
                    self.clock.clone(),
                    self.agy_target.clone(),
                )));
            }
        }
    }

    pub(crate) fn allow_agy_recovery(&self, original: &str) -> bool {
        self.auto_discover
            && agy_recovery_allowed(&self.agy_target, original)
            && dev_env("AGY_CREDENTIAL_TARGET").is_none()
    }

    pub fn merge_custom_homes(&mut self) {
        let merge = |target: &mut Vec<PathBuf>, extras: Option<&Vec<PathBuf>>| {
            let Some(extras) = extras else { return };
            for raw in extras {
                let Ok(canon) = std::fs::canonicalize(raw) else {
                    continue;
                };
                if canon.is_dir() && !target.iter().any(|existing| same_path(existing, &canon)) {
                    target.push(canon);
                }
            }
        };
        merge(&mut self.claude, self.custom_homes.get(&Provider::Claude));
        merge(&mut self.codex, self.custom_homes.get(&Provider::Codex));
        merge(&mut self.agy, self.custom_homes.get(&Provider::Agy));
    }

    pub(crate) fn resolve_pinned_agy(&self, pin: &std::path::Path) -> Option<PathBuf> {
        if let Some(found) = self.agy.iter().find(|h| same_path(h, pin) && h.is_dir()) {
            return Some(found.clone());
        }
        // A registered folder may have come back online since discovery.
        let registered = self
            .custom_homes
            .get(&Provider::Agy)
            .and_then(|paths| paths.iter().find(|path| same_path(path, pin)));
        if let Some(found) = registered
            .and_then(|path| path.canonicalize().ok())
            .filter(|path| path.is_dir())
        {
            return Some(found);
        }
        if !self.auto_discover {
            return None;
        }
        valid_agy_candidate_dirs(
            dev_env("AGY_HOMES").as_deref(),
            dirs::home_dir().as_deref(),
            dirs::config_dir().as_deref(),
        )
        .into_iter()
        .find(|h| same_path(h, pin) && h.is_dir())
    }

    pub(crate) fn ensure_pinned_agy(&mut self, pin: Option<&std::path::Path>) {
        let Some(pin) = pin else { return };
        if let Some(resolved) = self.resolve_pinned_agy(pin) {
            if !self.agy.iter().any(|h| same_path(h, &resolved)) {
                self.agy.push(resolved);
            }
        }
    }

    pub fn claude_profile(&self, home: &std::path::Path) -> PathBuf {
        if self
            .default_claude_home
            .as_deref()
            .is_some_and(|d| same_path(d, home))
        {
            if let Some(profile) = dirs::home_dir().and_then(|user| default_claude_profile(&user, home)) {
                return profile;
            }
            if let Some(parent) = home.parent() {
                return parent.join(".claude.json");
            }
        }
        home.join(".claude.json")
    }

    pub fn homes(&self, provider: Provider) -> &[PathBuf] {
        match provider {
            Provider::Claude => &self.claude,
            Provider::Codex => &self.codex,
            Provider::Agy => &self.agy,
        }
    }
}

pub(crate) fn default_claude_profile(user_home: &std::path::Path, home: &std::path::Path) -> Option<PathBuf> {
    let default = user_home.join(".claude");
    let matches =
        same_path(&default, home) || default.canonicalize().ok().is_some_and(|d| same_path(&d, home));
    matches.then(|| user_home.join(".claude.json"))
}

pub fn display(path: &std::path::Path) -> String {
    let raw = path.to_string_lossy();
    if let Some(unc) = raw
        .strip_prefix(r"\\?\UNC\")
        .or_else(|| raw.strip_prefix(r"\\?\unc\"))
    {
        return format!(r"\\{unc}");
    }
    raw.strip_prefix(r"\\?\").unwrap_or(&raw).to_string()
}

pub fn same_display(a: &str, b: &str) -> bool {
    if cfg!(windows) {
        a.to_lowercase() == b.to_lowercase()
    } else {
        a == b
    }
}

pub fn same_path(a: &std::path::Path, b: &std::path::Path) -> bool {
    same_display(&display(a), &display(b))
}

/// Same path, with the user's profile folder replaced by %USERPROFILE% (for diagnostics).
pub fn masked(path: &std::path::Path) -> String {
    let shown = display(path);
    let Some(home) = dirs::home_dir().map(|h| display(&h)).filter(|h| !h.is_empty()) else {
        return shown;
    };
    mask_with_home(&shown, &home)
}

fn match_prefix_ci<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let mut t_chars = text.char_indices();
    let mut p_chars = prefix.chars();
    let mut byte_end = 0usize;
    loop {
        match p_chars.next() {
            None => return Some(&text[byte_end..]),
            Some(pc) => {
                let (idx, tc) = t_chars.next()?;
                if tc.to_lowercase().ne(pc.to_lowercase()) {
                    return None;
                }
                byte_end = idx + tc.len_utf8();
            }
        }
    }
}

fn mask_with_home(shown: &str, home: &str) -> String {
    let home = home.trim_end_matches(['\\', '/']);
    if home.is_empty() {
        return shown.to_string();
    }
    match match_prefix_ci(shown, home) {
        Some(rest) if rest.is_empty() || rest.starts_with(['\\', '/']) => format!("%USERPROFILE%{rest}"),
        _ => shown.to_string(),
    }
}

/// Mask any embedded user profile path (`C:\Users\<name>...`), `%USERPROFILE%`, and email addresses
/// inside arbitrary error or diagnostic strings.
pub fn mask_text(input: &str) -> String {
    let mut out = input.to_string();
    if let Some(home) = dirs::home_dir().map(|h| display(&h)).filter(|h| !h.is_empty()) {
        let trimmed = home.trim_end_matches(['\\', '/']);
        if !trimmed.is_empty() {
            out = replace_path_ci(&out, trimmed, "%USERPROFILE%");
            let slash = trimmed.replace('\\', "/");
            if slash != trimmed {
                out = replace_path_ci(&out, &slash, "%USERPROFILE%");
            }
        }
    }
    out = mask_generic_windows_users(&out);
    mask_emails_in_text(&out)
}

fn replace_path_ci(text: &str, needle: &str, replacement: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while !rest.is_empty() {
        if let Some(after) = match_prefix_ci(rest, needle) {
            let boundary =
                after.is_empty() || after.starts_with(['\\', '/', ' ', '"', '\'', ')', ']', ',', ';', ':']);
            if boundary {
                out.push_str(replacement);
                rest = after;
                continue;
            }
        }
        let ch = rest.chars().next().unwrap();
        out.push(ch);
        rest = &rest[ch.len_utf8()..];
    }
    out
}

fn mask_generic_windows_users(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while !rest.is_empty() {
        if rest.as_bytes().first().is_some_and(u8::is_ascii_alphabetic) {
            for prefix in [r":\Users\", ":/Users/"] {
                if let Some(after) = match_prefix_ci(&rest[1..], prefix) {
                    let end = after
                        .find(['\\', '/', '"', '\'', ')', ']', ',', ';', '\r', '\n'])
                        .unwrap_or(after.len());
                    out.push_str("%USERPROFILE%");
                    rest = &after[end..];
                    break;
                }
            }
        }
        if let Some(ch) = rest.chars().next() {
            out.push(ch);
            rest = &rest[ch.len_utf8()..];
        }
    }
    out
}

pub fn mask_email_address(email: &str) -> String {
    let Some((local, domain)) = email.split_once('@') else {
        return "***".to_string();
    };
    let head = local.chars().next().map(|c| c.to_string()).unwrap_or_default();
    let masked_domain = match domain.rsplit_once('.') {
        Some((host, tld)) if !host.is_empty() && !tld.is_empty() => {
            let dh = host.chars().next().map(|c| c.to_string()).unwrap_or_default();
            format!("{dh}***.{tld}")
        }
        _ => "***".to_string(),
    };
    format!("{head}***@{masked_domain}")
}

fn mask_emails_in_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if let Some(at_rel) = text[i..].find('@') {
            let at = i + at_rel;
            let local_start = text[i..at]
                .rmatch_indices(|c: char| !(c.is_alphanumeric() || matches!(c, '.' | '_' | '%' | '+' | '-')))
                .next()
                .map_or(i, |(pos, delimiter)| i + pos + delimiter.len());
            let domain_end = text[at + 1..]
                .find(|c: char| !(c.is_alphanumeric() || matches!(c, '.' | '-')))
                .map_or(bytes.len(), |pos| at + 1 + pos);
            let local = &text[local_start..at];
            let domain = text[at + 1..domain_end].trim_end_matches('.');
            let domain_end = at + 1 + domain.len();
            if !local.is_empty() && domain.contains('.') && !domain.starts_with('.') && !domain.ends_with('.')
            {
                out.push_str(&text[i..local_start]);
                out.push_str(&mask_email_address(&text[local_start..domain_end]));
                i = domain_end;
                continue;
            }
            out.push_str(&text[i..=at]);
            i = at + 1;
        } else {
            out.push_str(&text[i..]);
            break;
        }
    }
    out
}

/// All existing candidate Antigravity data folders, ordered from CLI to desktop app.
pub(crate) fn valid_agy_candidate_dirs(
    explicit: Option<&str>,
    home: Option<&std::path::Path>,
    roaming: Option<&std::path::Path>,
) -> Vec<PathBuf> {
    let explicit_paths: Vec<PathBuf> = explicit
        .into_iter()
        .flat_map(|s| {
            s.split([';', ','])
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .map(PathBuf::from)
        })
        .collect();
    let candidates = if explicit_paths.is_empty() {
        let mut defaults = Vec::new();
        if let Some(home) = home {
            defaults.push(home.join(".gemini/antigravity-cli"));
            defaults.push(home.join(".gemini/antigravity"));
        }
        if let Some(roaming) = roaming {
            defaults.push(roaming.join("Antigravity"));
        }
        defaults
    } else {
        explicit_paths
    };
    let mut seen = HashSet::new();
    candidates
        .into_iter()
        .filter_map(|p| std::fs::canonicalize(p).ok())
        .filter(|p| p.is_dir())
        .filter(|p| {
            let key = p.to_string_lossy().into_owned();
            seen.insert(if cfg!(windows) { key.to_lowercase() } else { key })
        })
        .collect()
}

/// Candidate Antigravity data folders, ordered from CLI to desktop app.
/// Credential Manager holds a single login, so keep only the first default directory.
/// Explicitly registered directories are merged separately.
fn discover_agy(
    explicit: Option<&str>,
    home: Option<&std::path::Path>,
    roaming: Option<&std::path::Path>,
) -> Vec<PathBuf> {
    valid_agy_candidate_dirs(explicit, home, roaming)
        .into_iter()
        .take(1)
        .collect()
}

#[cfg(test)]
mod agy_discovery_tests {
    use super::*;

    #[test]
    fn agy_upgrades_after_login_and_does_not_revert_on_logout() {
        assert!(!should_upgrade_agy::<(), ()>(AGY_TARGET, || Ok(None)));
        assert!(!should_upgrade_agy::<(), ()>(AGY_TARGET, || Err(())));
        assert!(should_upgrade_agy::<(), ()>(AGY_TARGET, || Ok(Some(()))));
        assert!(!should_upgrade_agy::<(), ()>(AGY_UNIFIED_TARGET, || panic!(
            "already unified"
        )));
        assert!(!should_upgrade_agy::<(), ()>("custom", || panic!(
            "custom target"
        )));
    }

    #[test]
    fn agy_recovery_only_crosses_known_targets() {
        assert!(agy_recovery_allowed(AGY_TARGET, AGY_UNIFIED_TARGET));
        assert!(agy_recovery_allowed(AGY_UNIFIED_TARGET, AGY_TARGET));
        assert!(!agy_recovery_allowed("custom", AGY_TARGET));
        assert!(!agy_recovery_allowed(AGY_UNIFIED_TARGET, "custom"));
    }

    #[test]
    fn discovers_desktop_app_folders_and_keeps_at_most_one_agy_home() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let roaming = tmp.path().join("roaming");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&roaming).unwrap();

        assert!(discover_agy(None, Some(&home), Some(&roaming)).is_empty());
        assert!(discover_agy(None, None, None).is_empty());

        // Roaming Antigravity folder alone marks Antigravity desktop app as installed.
        let app_roaming = roaming.join("Antigravity");
        std::fs::create_dir_all(&app_roaming).unwrap();
        assert_eq!(
            discover_agy(None, Some(&home), Some(&roaming)),
            vec![std::fs::canonicalize(&app_roaming).unwrap()]
        );
        assert_eq!(
            discover_agy(None, None, Some(&roaming)),
            vec![std::fs::canonicalize(&app_roaming).unwrap()]
        );

        // ~/.gemini/antigravity takes precedence over %APPDATA%\Antigravity, still returning 1 home.
        let app_home = home.join(".gemini/antigravity");
        std::fs::create_dir_all(&app_home).unwrap();
        assert_eq!(
            discover_agy(None, Some(&home), Some(&roaming)),
            vec![std::fs::canonicalize(&app_home).unwrap()]
        );

        // ~/.gemini/antigravity-cli takes precedence when both CLI and desktop app exist.
        let cli_home = home.join(".gemini/antigravity-cli");
        std::fs::create_dir_all(&cli_home).unwrap();
        assert_eq!(
            discover_agy(None, Some(&home), Some(&roaming)),
            vec![std::fs::canonicalize(&cli_home).unwrap()]
        );
        // All three existing folders remain valid candidates for pre-existing pinned homes.
        let all_candidates = valid_agy_candidate_dirs(None, Some(&home), Some(&roaming));
        assert_eq!(all_candidates.len(), 3);
        assert!(all_candidates
            .iter()
            .any(|p| same_path(p, &std::fs::canonicalize(&app_home).unwrap())));
        assert!(all_candidates
            .iter()
            .any(|p| same_path(p, &std::fs::canonicalize(&app_roaming).unwrap())));

        // Explicit override (AGY_HOMES) ignores defaults and still keeps at most 1 home.
        let custom_a = tmp.path().join("custom-a");
        let custom_b = tmp.path().join("custom-b");
        std::fs::create_dir_all(&custom_a).unwrap();
        std::fs::create_dir_all(&custom_b).unwrap();
        let raw = format!("{};{}", custom_a.display(), custom_b.display());
        assert_eq!(
            discover_agy(Some(&raw), Some(&home), Some(&roaming)),
            vec![std::fs::canonicalize(&custom_a).unwrap()]
        );
    }

    #[test]
    fn registered_agy_homes_are_selectable_alongside_the_default() {
        let tmp = tempfile::tempdir().unwrap();
        let create_home = |name| {
            let path = tmp.path().join(name);
            std::fs::create_dir(&path).unwrap();
            path.canonicalize().unwrap()
        };
        let default = create_home("default");
        let first = create_home("first");
        let second = create_home("second");
        let missing = tmp.path().join("missing");
        let mut config = Config {
            agy: vec![default.clone()],
            custom_homes: BTreeMap::from([(
                Provider::Agy,
                vec![
                    first.clone(),
                    default.clone(),
                    missing.clone(),
                    second.clone(),
                    first.clone(),
                ],
            )]),
            claude: vec![],
            codex: vec![],
            default_claude_home: None,
            data: tmp.path().join("data"),
            clock: Arc::new(crate::clock::SystemClock),
            live_usage: false,
            allow_agy_cli: false,
            agy_cli: None,
            agy_running: || Ok(false),
            agy_target: "fixture:custom-homes".into(),
            userinfo_url: None,
            cloud_code_hosts: vec![],
            auto_discover: false,
            login_settle_ms: 0,
        };
        config.merge_custom_homes();
        config.ensure_pinned_agy(Some(&second));
        assert_eq!(config.agy, [default.clone(), first.clone(), second.clone()]);
        assert_eq!(
            crate::accounts::active_home(&config, Provider::Agy, None),
            Some(default)
        );
        assert_eq!(
            crate::accounts::active_home(&config, Provider::Agy, Some(&first)),
            Some(first)
        );
        assert_eq!(config.resolve_pinned_agy(&second), Some(second));
        assert_eq!(config.resolve_pinned_agy(&missing), None);
        std::fs::create_dir(&missing).unwrap();
        config.ensure_pinned_agy(Some(&missing));
        assert_eq!(config.agy.last(), Some(&missing.canonicalize().unwrap()));
    }

    #[test]
    fn display_unc_masked_separator_boundary_and_override_url_validation() {
        assert_eq!(
            display(std::path::Path::new(r"\\?\UNC\fileserver\share\.codex")),
            r"\\fileserver\share\.codex"
        );
        assert_eq!(
            display(std::path::Path::new(r"\\?\unc\fileserver\share")),
            r"\\fileserver\share"
        );
        assert_eq!(
            display(std::path::Path::new(r"\\?\C:\Users\alice\.codex")),
            r"C:\Users\alice\.codex"
        );

        assert_eq!(
            mask_with_home(r"C:\Users\alice", r"C:\Users\alice"),
            "%USERPROFILE%"
        );
        assert_eq!(
            mask_with_home(r"C:\Users\alice\.codex", r"C:\Users\alice"),
            r"%USERPROFILE%\.codex"
        );
        assert_eq!(
            mask_with_home(r"C:\Users\alice\.codex", r"C:\Users\alice\"),
            r"%USERPROFILE%\.codex"
        );
        assert_eq!(
            mask_with_home(r"C:\Users\alice2\.codex", r"C:\Users\alice"),
            r"C:\Users\alice2\.codex"
        );
        assert_eq!(
            mask_with_home(r"C:\Users\alice-backup\.codex", r"C:\Users\alice"),
            r"C:\Users\alice-backup\.codex"
        );

        assert_eq!(
            allowed_override_url("https://daily-cloudcode-pa.googleapis.com").as_deref(),
            Some("https://daily-cloudcode-pa.googleapis.com")
        );
        assert_eq!(
            allowed_override_url("http://127.0.0.1:8080/v1").as_deref(),
            Some("http://127.0.0.1:8080/v1")
        );
        assert_eq!(
            allowed_override_url("http://localhost:3000").as_deref(),
            Some("http://localhost:3000")
        );
        assert_eq!(
            allowed_override_url("http://[::1]:9000/userinfo").as_deref(),
            Some("http://[::1]:9000/userinfo")
        );
        for rejected in [
            "",
            "http://example.com",
            "http://127.0.0.1.evil.test",
            "http://localhost.evil.test",
            "http://localhost@evil.test",
            "http://127.0.0.1@evil.test",
            "http://127.0.0.2:8080",
            "file:///etc/passwd",
            "javascript:alert(1)",
        ] {
            assert!(allowed_override_url(rejected).is_none(), "must reject {rejected}");
        }
    }
}

#[cfg(windows)]
#[cfg(test)]
mod profile_tests {
    use super::*;

    #[test]
    fn linked_default_claude_directory_keeps_the_original_profile_parent() {
        let temp = tempfile::tempdir().unwrap();
        let actual = temp.path().join("other");
        let user = temp.path().join("profile");
        std::fs::create_dir(&actual).unwrap();
        std::fs::create_dir(&user).unwrap();
        let alias = user.join(".claude");
        let status = std::process::Command::new("cmd.exe")
            .current_dir(&user)
            .args(["/d", "/c", "mklink", "/J", ".claude", r"..\other"])
            .output()
            .unwrap();
        assert!(status.status.success());
        let resolved = alias.canonicalize().unwrap();
        assert_eq!(
            default_claude_profile(&user, &resolved),
            Some(user.join(".claude.json"))
        );
        assert!(same_display(r"C:\Änne\길", r"c:\änne\길"));
    }
}
