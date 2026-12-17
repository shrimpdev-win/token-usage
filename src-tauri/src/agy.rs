use crate::i18n::{
    window::{self, Part},
    Message as M, Text as T,
};
// Antigravity CLI (agy). Its login is a Windows Credential Manager generic credential
// (go-keyring: service "gemini", user "antigravity"), not a file. Quota comes from the
// Cloud Code `retrieveUserQuotaSummary` RPC, completed with agy's own `/usage` output
// (the RPC omits the Gemini group for some accounts).
use crate::{
    accounts::{text, timestamp, Login},
    http::{Http, Request},
    live::{send, FetchError, Fetched, Job},
    paths::Config,
};
use serde_json::{json, Value};
use std::time::{Duration, Instant};

const USER: &str = "antigravity";

/// Token fields from the stored blob: a marshalled oauth2.Token, possibly wrapped.
pub struct Token {
    pub access: Option<String>,
    pub refresh: Option<String>,
    pub expiry: Option<i64>,
    pub email: Option<String>,
    pub subject: Option<String>,
    /// Email read from the CLI credential wrapper itself.
    pub id_token_email: Option<String>,
}

impl Drop for Token {
    fn drop(&mut self) {
        if let Some(s) = &mut self.access {
            crate::secure::wipe_string(s);
        }
        if let Some(s) = &mut self.refresh {
            crate::secure::wipe_string(s);
        }
    }
}

pub fn parse_blob(blob: &[u8]) -> Result<Token, M> {
    let v: Value = serde_json::from_slice(blob).map_err(|_| T::InvalidAgySignIn)?;
    let t = if v["access_token"].is_string() || v["refresh_token"].is_string() {
        &v
    } else {
        &v["token"]
    };
    let claims = t["id_token"]
        .as_str()
        .or(v["id_token"].as_str())
        .and_then(|s| s.split('.').nth(1))
        .and_then(|s| {
            use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
            URL_SAFE_NO_PAD.decode(s.trim_end_matches('=')).ok()
        })
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .unwrap_or_default();
    let token = Token {
        access: text(&t["access_token"]),
        refresh: text(&t["refresh_token"]),
        expiry: timestamp(&t["expiry"]),
        email: text(&v["email"]).or_else(|| text(&claims["email"])),
        subject: match claims["iss"].as_str() {
            Some("accounts.google.com" | "https://accounts.google.com") => {
                text(&claims["sub"]).filter(|s| !s.trim().is_empty())
            }
            _ => None,
        },
        id_token_email: text(&v["id_token_email"]),
    };
    if token.access.is_none() && token.refresh.is_none() {
        return Err(T::AgyMissingToken.into());
    }
    Ok(token)
}

pub fn fill_login(blob: &[u8], login: &mut Login) -> Result<(), M> {
    fill_login_at(blob, login, crate::accounts::now_ms())
}

pub fn fill_login_at(blob: &[u8], login: &mut Login, now: i64) -> Result<(), M> {
    let mut t = parse_blob(blob)?;
    login.expired = t.expiry.is_some_and(|e| e < now);
    login.token = t.access.take();
    login.email = [t.email.take(), t.id_token_email.take()]
        .into_iter()
        .flatten()
        .find(|email| !email.trim().is_empty());
    login.key = t
        .subject
        .as_deref()
        .map(|sub| crate::accounts::subject_key("google", &[sub]))
        .or_else(|| {
            login
                .email
                .as_ref()
                .map(|e| format!("email:{}", e.trim().to_ascii_lowercase()))
        })
        .or_else(|| {
            t.refresh
                .as_deref()
                .map(|r| format!("refresh:{}", &crate::accounts::sha(r)[..16]))
        });
    Ok(())
}

/// "Gemini Models" + "Weekly Limit Remaining" -> "Gemini · 7일".
fn label_parts(group: Option<&str>, name: Option<&str>) -> Vec<Part> {
    let term = match name {
        Some("Weekly Limit Remaining") => Part::Term(T::SevenDays),
        Some("Five Hour Limit Remaining") => Part::Term(T::FiveHours),
        Some(other) => Part::Name(other.trim_end_matches(" Remaining").into()),
        None => Part::Term(T::Limit),
    };
    // GPT in these group names refers to GPT-OSS.
    let group = group.map(|g| {
        g.trim_end_matches(" Models")
            .trim_end_matches(" models")
            .replace(" and ", "·")
            .replace("Claude·GPT", "Claude·GPT-OSS")
    });
    group
        .filter(|g| g != &term.render(crate::i18n::Locale::Ko))
        .map(Part::Name)
        .into_iter()
        .chain([term])
        .collect()
}

/// Quota windows from a `retrieveUserQuotaSummary` response.
pub fn windows(body: &Value) -> Vec<Value> {
    summary_report(body).windows
}

fn stable_quota_id(base: &str, group: Option<&str>, name: &str, bucket: Option<&str>) -> String {
    let family = group.map(|g| g.trim().to_ascii_lowercase());
    let standard_group = match family.as_deref() {
        None => true,
        Some("gemini" | "gemini models") => base.starts_with("gemini-"),
        Some("claude" | "claude models" | "claude and gpt models") => base.starts_with("3p-"),
        _ => false,
    };
    if standard_group && matches!(base, "gemini-weekly" | "gemini-5h" | "3p-weekly" | "3p-5h") {
        return base.to_owned();
    }
    if group.is_none() && bucket.is_some_and(|id| id.eq_ignore_ascii_case(name)) {
        return base.to_owned();
    }
    let identity = json!([group, bucket, name]);
    format!("agy:{}", crate::accounts::sha(&identity.to_string()))
}

pub(crate) fn bucket_minutes(id: &str) -> Option<i64> {
    match id {
        "gemini-5h" | "3p-5h" => Some(300),
        "gemini-weekly" | "3p-weekly" => Some(10080),
        _ => None,
    }
}

fn reported_minutes(bucket: Option<&str>, name: Option<&str>) -> Option<i64> {
    let named = match name {
        Some("Five Hour Limit Remaining") => Some(300),
        Some("Weekly Limit Remaining") => Some(10080),
        _ => None,
    };
    match (bucket.and_then(bucket_minutes), named) {
        (Some(bucket), Some(label)) if bucket != label => None,
        (bucket, label) => bucket.or(label),
    }
}

fn summary_report(body: &Value) -> UsageReport {
    let mut out = vec![];
    let mut disabled = std::collections::HashSet::new();
    let mut push = |group: Option<&str>, b: &Value| {
        let bucket = b["bucketId"].as_str().filter(|id| !id.is_empty());
        let display_name = text(&b["displayName"]);
        let label = display_name.as_deref().or(bucket);
        let name = label.unwrap_or(T::Limit.at(crate::i18n::Locale::Ko));
        let base = bucket
            .map(str::to_owned)
            .unwrap_or_else(|| crate::live::slug(&format!("{} {name}", group.unwrap_or_default())));
        let id = stable_quota_id(&base, group, name, bucket);
        let remaining = if b["disabled"] == true {
            disabled.insert(id.clone());
            1.0
        } else if let Some(value) = b["remainingFraction"].as_f64().filter(|r| r.is_finite()) {
            value
        } else {
            return;
        };
        let end = crate::live::absolute_reset(&b["resetTime"]);
        let mut w = json!({
            "id": base, "_stableId": id, "_legacyBase": false,
            "utilization": ((1.0 - remaining) * 100.0).clamp(0.0, 100.0),
            "resetsAt": end, "cycleEnd": end,
            "windowMinutes": reported_minutes(bucket, label), "_legacyMinutes": null,
            "source": "live",
        });
        window::annotate(&mut w, label_parts(group, label));
        out.push(w);
    };
    for g in body["groups"].as_array().into_iter().flatten() {
        let name = g["displayName"].as_str();
        for b in g["buckets"].as_array().into_iter().flatten() {
            push(name, b);
        }
    }
    for b in body["buckets"].as_array().into_iter().flatten() {
        push(None, b);
    }
    UsageReport {
        windows: out,
        disabled,
    }
    .deduped()
}

/// Windows from `agy -p /usage` lines: "<group>\t<limit>\t<NN%|disabled>\t<reset>".
/// Ids follow the quota summary's bucket ids, so a taskbar choice survives either source.
pub fn usage_windows(stdout: &str) -> Vec<Value> {
    parse_usage(stdout)
        .map(|report| report.windows)
        .unwrap_or_default()
}

const GEMINI_LIMITS: [&str; 2] = ["gemini-weekly", "gemini-5h"];

#[derive(Clone, Default)]
struct UsageReport {
    windows: Vec<Value>,
    disabled: std::collections::HashSet<String>,
}
impl UsageReport {
    fn deduped(mut self) -> Self {
        // Disabled siblings also participate in resolving ambiguous old pins.
        crate::live::dedupe_ids(&mut self.windows);
        let mut aliases = vec![];
        self.windows.retain(|w| {
            if !w["id"].as_str().is_some_and(|id| self.disabled.contains(id)) {
                return true;
            }
            aliases.extend(
                w["legacyIds"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|id| id.as_str().map(str::to_owned)),
            );
            false
        });
        self.disabled.extend(aliases);
        self
    }

    fn covers(&self, ids: &[&str]) -> bool {
        ids.iter()
            .all(|id| self.disabled.contains(*id) || self.windows.iter().any(|w| w["id"] == *id))
    }
}

fn parse_usage(stdout: &str) -> Option<UsageReport> {
    let mut clean = String::with_capacity(stdout.len());
    let mut chars = stdout.trim_start_matches('\u{feff}').chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            if chars.next_if_eq(&'[').is_some() {
                // CSI sequence: ESC [ ... final byte in 0x40..=0x7E
                for c in chars.by_ref() {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
            } else if chars.next_if_eq(&']').is_some() {
                // OSC sequence: ESC ] ... BEL (\x07) or ST (ESC \)
                while let Some(oc) = chars.next() {
                    if oc == '\u{07}' {
                        break;
                    }
                    if oc == '\u{1b}' && chars.next_if_eq(&'\\').is_some() {
                        break;
                    }
                }
            }
        } else {
            clean.push(c);
        }
    }
    let mut report = UsageReport::default();
    let mut malformed_limits = std::collections::HashSet::new();
    for line in clean.lines() {
        let f: Vec<&str> = line.split('\t').map(str::trim).collect();
        let [group, name, value, rest @ ..] = f.as_slice() else {
            continue;
        };
        let prefix = if group.starts_with("Gemini") {
            "gemini".to_string()
        } else if group.starts_with("Claude") {
            "3p".to_string()
        } else {
            crate::live::slug(group)
        };
        let window = match *name {
            "Weekly Limit Remaining" => "weekly".to_string(),
            "Five Hour Limit Remaining" => "5h".to_string(),
            other => crate::live::slug(other),
        };
        let base = format!("{prefix}-{window}");
        let id = stable_quota_id(&base, Some(group), name, None);
        let looks_like_limit = name.ends_with(" Remaining") || name.contains("Limit");
        let remaining = if value.eq_ignore_ascii_case("disabled") {
            report.disabled.insert(id.clone());
            100.0
        } else if let Some(value) = value
            .strip_suffix('%')
            .and_then(|p| p.trim().replace(',', ".").parse::<f64>().ok())
            .filter(|p| p.is_finite())
        {
            value
        } else {
            if looks_like_limit {
                malformed_limits.insert(id);
            }
            continue;
        };
        let end = rest
            .first()
            .copied()
            .filter(|end| chrono::DateTime::parse_from_rfc3339(end).is_ok());
        let mut w = json!({
            "id": base, "_stableId": id, "_legacyBase": false,
            "utilization": (100.0 - remaining).clamp(0.0, 100.0),
            "resetsAt": end, "cycleEnd": end,
            "windowMinutes": reported_minutes(None, Some(name)), "_legacyMinutes": null,
            "source": "live",
        });
        window::annotate(&mut w, label_parts(Some(group), Some(name)));
        report.windows.push(w);
    }
    // Conflicting values for the same limit cannot be treated as a successful reading.
    if report.windows.iter().any(|row| {
        row["_stableId"]
            .as_str()
            .is_some_and(|id| malformed_limits.contains(id))
    }) {
        return None;
    }
    let report = report.deduped();
    (!report.windows.is_empty() || !report.disabled.is_empty()).then_some(report)
}

fn is_gemini(w: &Value) -> bool {
    w["id"].as_str().is_some_and(|id| id.starts_with("gemini"))
        || w["label"].as_str().is_some_and(|l| l.starts_with("Gemini"))
}

pub const CLI_UNAVAILABLE: &str = "cli_unavailable";

fn cli_unavailable_error() -> FetchError {
    FetchError::new(CLI_UNAVAILABLE, T::AgyCliNeeded, false)
}

fn auth_error() -> FetchError {
    FetchError::new("auth", T::AgyAuthRejected, false)
}

pub fn expired_error() -> FetchError {
    FetchError::new("expired", T::AgyTokenExpired, false)
}

/// Account-level identity used to verify that a CLI run did not switch accounts while
/// tolerating in-place token refreshes/rotations for the same account.
/// Priority matches `fill_login_at`: Google subject -> trimmed email/id_token_email -> refresh -> access.
fn login_identity(t: &Token) -> Option<String> {
    t.subject
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .map(|sub| crate::accounts::subject_key("google", &[sub]))
        .or_else(|| {
            [t.email.as_deref(), t.id_token_email.as_deref()]
                .into_iter()
                .flatten()
                .map(str::trim)
                .find(|e| !e.is_empty())
                .map(|e| format!("email:{}", e.to_ascii_lowercase()))
        })
        .or_else(|| {
            t.refresh
                .as_deref()
                .map(|r| format!("refresh:{}", crate::accounts::sha(r)))
        })
        .or_else(|| {
            t.access
                .as_deref()
                .map(|a| format!("access:{}", crate::accounts::sha(a)))
        })
}

fn same_account(before: &Token, after: &Token) -> bool {
    if let (Some(a), Some(b)) = (&before.subject, &after.subject) {
        return a == b;
    }
    matches!((login_identity(before), login_identity(after)), (Some(a), Some(b)) if a == b)
}

fn installed_cli_path() -> Option<std::path::PathBuf> {
    if let Some(default) = dirs::data_local_dir()
        .map(|d| d.join("agy/bin/agy.exe"))
        .filter(|p| p.is_file())
    {
        return Some(default);
    }
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join("agy.exe");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// All process/credential access is behind this injected boundary. Errors never contain stdout.
pub trait Runner: Send + Sync {
    fn run(&self, args: &[&str], token: Option<&str>, timeout: Duration) -> Result<String, FetchError>;
}

struct InstalledRunner {
    credential_target: String,
}
impl Runner for InstalledRunner {
    fn run(&self, args: &[&str], token: Option<&str>, timeout: Duration) -> Result<String, FetchError> {
        let Some(path) = installed_cli_path() else {
            return Err(cli_unavailable_error());
        };
        let check_login = args != ["--version"];
        let _cli_guard = if check_login {
            Some(
                CredentialGuard::enter(&self.credential_target, false)
                    .map_err(|m| FetchError::new("account_changed", m, true))?,
            )
        } else {
            None
        };
        let read_token = || {
            read_blob(&self.credential_target)
                .ok()
                .flatten()
                .and_then(|b| parse_blob(&b).ok())
        };
        let before = if check_login {
            Some(
                read_token()
                    .filter(|t| match token {
                        Some(expected) => t.access.as_deref() == Some(expected),
                        None => t.access.is_none() && t.refresh.is_some(),
                    })
                    .ok_or_else(|| FetchError::new("account_changed", T::AgyChangedBefore, true))?,
            )
        } else {
            None
        };
        let cwd = path.parent().unwrap_or_else(|| std::path::Path::new("."));
        let result = crate::process::run(&path, args, cwd, timeout).map_err(|e| match e {
            crate::process::RunError::Unavailable => cli_unavailable_error(),
            crate::process::RunError::Timeout => FetchError::new("timeout", T::AgyTimeout, true),
            _ => FetchError::new("cli", T::AgyUsageFailed, true),
        })?;
        if let Some(before) = &before {
            if !read_token().is_some_and(|after| same_account(before, &after)) {
                return Err(FetchError::new("account_changed", T::AgyChangedDuring, true));
            }
        }
        Ok(result)
    }
}

fn parse_version(out: &str) -> Option<String> {
    out.split_whitespace()
        .find(|w| {
            w.len() <= 32
                && (2..=4).contains(&w.split('.').count())
                && w.split('.')
                    .all(|p| !p.is_empty() && p.len() <= 6 && p.bytes().all(|c| c.is_ascii_digit()))
        })
        .map(String::from)
}

struct CachedUsage {
    key: String,
    at: i64,
    report: UsageReport,
}

/// Owned per app/config: tests do not share a global cache or launch installed executables.
pub struct Cli {
    runner: std::sync::Arc<dyn Runner>,
    clock: std::sync::Arc<dyn crate::clock::Clock>,
    version: std::sync::Mutex<Option<(String, i64)>>,
    cache: std::sync::Mutex<Option<CachedUsage>>,
}
impl Cli {
    pub fn new(runner: std::sync::Arc<dyn Runner>, clock: std::sync::Arc<dyn crate::clock::Clock>) -> Self {
        Self {
            runner,
            clock,
            version: std::sync::Mutex::new(None),
            cache: std::sync::Mutex::new(None),
        }
    }
    pub fn installed(clock: std::sync::Arc<dyn crate::clock::Clock>, credential_target: String) -> Self {
        Self::new(std::sync::Arc::new(InstalledRunner { credential_target }), clock)
    }
    fn version(&self, deadline: Instant) -> String {
        {
            let tick = self.clock.monotonic_ms();
            let cached = self.version.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((v, _)) = cached.as_ref().filter(|(_, until)| tick < *until) {
                return v.clone();
            }
        }
        let timeout = deadline
            .saturating_duration_since(Instant::now())
            .min(Duration::from_secs(3));
        let version = self
            .runner
            .run(&["--version"], None, timeout)
            .ok()
            .and_then(|out| parse_version(&out));
        let ttl = if version.is_some() { 3_600_000 } else { 30_000 };
        let version = version.unwrap_or_else(|| "1.3.3".into());
        let mut cached = self.version.lock().unwrap_or_else(|e| e.into_inner());
        let tick = self.clock.monotonic_ms();
        *cached = Some((version.clone(), tick.saturating_add(ttl)));
        version
    }
    fn cached_usage(&self, key: &str) -> Option<UsageReport> {
        let tick = self.clock.monotonic_ms();
        self.cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .filter(|c| c.key == key && (0..300_000).contains(&tick.saturating_sub(c.at)))
            .map(|c| c.report.clone())
    }

    pub fn usage(&self, token: &str, deadline: Instant) -> Result<Vec<Value>, FetchError> {
        self.usage_report(token, deadline, &GEMINI_LIMITS)
            .map(|report| report.windows)
    }

    fn usage_report(
        &self,
        token: &str,
        deadline: Instant,
        needed: &[&str],
    ) -> Result<UsageReport, FetchError> {
        self.usage_report_inner(Some(token), deadline, needed, true)
    }

    fn usage_report_uncached(
        &self,
        token: Option<&str>,
        deadline: Instant,
        needed: &[&str],
    ) -> Result<UsageReport, FetchError> {
        self.usage_report_inner(token, deadline, needed, false)
    }

    fn usage_report_inner(
        &self,
        token: Option<&str>,
        deadline: Instant,
        needed: &[&str],
        use_cache: bool,
    ) -> Result<UsageReport, FetchError> {
        let key = token.map(crate::accounts::sha);
        if use_cache {
            let now = self.clock.now_ms();
            if let Some(report) = key
                .as_deref()
                .and_then(|k| self.cached_usage(k))
                .filter(|report| {
                    report.covers(needed)
                        && !report.windows.iter().any(|w| {
                            let reset = crate::accounts::timestamp(&w["resetsAt"]);
                            w["id"].as_str().is_some_and(|id| needed.contains(&id))
                                && reset.is_some_and(|r| r <= now)
                                && reset > crate::accounts::timestamp(&w["observedAt"])
                        })
                })
            {
                return Ok(report);
            }
        }
        let timeout = deadline
            .saturating_duration_since(Instant::now())
            .min(Duration::from_secs(11));
        if timeout.is_zero() {
            return Err(FetchError::new("timeout", T::AgyTimeout, true));
        }
        let mut report = parse_usage(&self.runner.run(&["-p", "/usage"], token, timeout)?)
            .ok_or_else(|| FetchError::new("schema", T::AgyUsageFormat, true))?;
        let at = self.clock.now_ms();
        for w in &mut report.windows {
            w["observedAt"] = json!(crate::accounts::iso(at));
            w["origin"] = json!("cli");
        }
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        *cache = key.filter(|_| report.covers(needed)).map(|key| CachedUsage {
            key,
            at: self.clock.monotonic_ms(),
            report: report.clone(),
        });
        Ok(report)
    }
}

fn rpc(
    http: &dyn Http,
    host: &str,
    method: &str,
    token: &str,
    body: Value,
    deadline: Instant,
    version: &str,
) -> Result<Value, FetchError> {
    let url = format!("{}/v1internal:{method}", host.trim_end_matches('/'));
    send(
        http,
        Request::post(url, token, body).header("User-Agent", format!("antigravity/{version} windows/amd64")),
        deadline,
    )
    .map_err(|e| if e.code == "auth" { auth_error() } else { e })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CliCache {
    Reuse,
    Bypass,
}

/// Quota summary RPC (fresh every refresh) plus agy's /usage for what the RPC leaves out.
pub fn fetch(
    http: &dyn Http,
    config: &Config,
    job: &Job,
    token: &str,
    deadline: Instant,
    out: &mut Fetched,
) -> Result<(), FetchError> {
    fetch_with_cache(http, config, job, token, deadline, out, CliCache::Reuse)
}

pub(crate) fn fetch_with_cache(
    http: &dyn Http,
    config: &Config,
    job: &Job,
    token: &str,
    deadline: Instant,
    out: &mut Fetched,
    cache: CliCache,
) -> Result<(), FetchError> {
    let summary = fetch_summary(http, config, job, token, deadline, out);
    let supplied = |id: &str| out.disabled_ids.contains(id) || out.windows.iter().any(|w| w["id"] == id);
    let needed: Vec<_> = GEMINI_LIMITS.into_iter().filter(|id| !supplied(id)).collect();
    if summary.is_ok() && needed.is_empty() {
        return Ok(());
    }
    let cli = if config.allow_agy_cli {
        config.agy_cli.as_ref()
    } else {
        None
    };
    let Some(cli) = cli else {
        summary?;
        out.partial_error = Some(incomplete_usage());
        out.cli_failed = true;
        return Ok(());
    };
    // Give CLI fallback its own bounded budget so a slow/timed-out RPC host does not starve it.
    let cli_deadline = deadline.max(Instant::now() + Duration::from_secs(8));
    // A CLI launch may itself contact Cloud Code. Honor the server hold here too.
    let cli_result = match &summary {
        Err(e) if e.retry_after.is_some() || e.code == "rate_limited" => cli
            .cached_usage(&crate::accounts::sha(token))
            .ok_or_else(|| e.clone()),
        // Explicit refresh checks missing CLI-only windows immediately. Never
        // bypass the server's hold above, even when the user clicked refresh.
        _ if cache == CliCache::Bypass || matches!(&summary, Err(e) if e.code == "auth") => {
            cli.usage_report_uncached(Some(token), cli_deadline, &needed)
        }
        _ => cli.usage_report(token, cli_deadline, &needed),
    };
    match (summary, cli_result) {
        (Ok(()), Ok(report)) => {
            if !report.covers(&needed) {
                out.partial_error = Some(incomplete_usage());
                out.cli_failed = true;
            }
            let extra: Vec<_> = report
                .windows
                .into_iter()
                .filter(|w| is_gemini(w) && w["id"].as_str().is_some_and(|id| !supplied(id)))
                .collect();
            out.disabled_ids.extend(report.disabled.into_iter().filter(|id| {
                let base = id.split_once('~').map_or(id.as_str(), |(prefix, _)| prefix);
                needed.contains(&base)
            }));
            out.windows.splice(0..0, extra);
        }
        (Ok(()), Err(e)) => {
            out.partial_error = Some(if e.code == CLI_UNAVAILABLE {
                cli_unavailable_error()
            } else {
                e
            });
            out.cli_failed = true;
        }
        // The signed-in CLI can supply quota independently of the internal RPC.
        // A server hold can return cached data only and must remain visible.
        (Err(e), Ok(report)) if e.code == "forbidden" && e.retry_after.is_none() => {
            return apply_cli_report(report, out, e);
        }
        (Err(e), Ok(report)) => {
            let mut windows = report.windows;
            out.disabled_ids.extend(report.disabled);
            windows.retain(|w| !w["id"].as_str().is_some_and(|id| out.disabled_ids.contains(id)));
            if windows.is_empty() && out.disabled_ids.is_empty() {
                return Err(e);
            }
            out.windows = windows;
            out.partial_error = Some(e);
        }
        (Err(e), _) => return Err(e),
    }
    Ok(())
}

fn incomplete_usage() -> FetchError {
    FetchError::new("schema", T::AgyIncomplete, true)
}

fn apply_cli_report(report: UsageReport, out: &mut Fetched, empty: FetchError) -> Result<(), FetchError> {
    if !report.covers(&GEMINI_LIMITS) {
        out.partial_error = Some(incomplete_usage());
        out.cli_failed = true;
    }
    out.disabled_ids.extend(report.disabled);
    out.windows = report.windows;
    out.windows
        .retain(|w| !w["id"].as_str().is_some_and(|id| out.disabled_ids.contains(id)));
    if out.windows.is_empty() && out.disabled_ids.is_empty() {
        return Err(empty);
    }
    Ok(())
}

/// When the stored OAuth access token is expired, try `agy -p /usage` once if the CLI is
/// available: `agy` refreshes the token through its own official path and writes it back
/// to Credential Manager. Bypasses `Cli.cache` so a pre-expiry cached report never blocks
/// refresh, and keeps transient CLI errors (`timeout`/`cli`/`schema`) retryable.
pub fn fetch_expired(
    config: &Config,
    token: Option<&str>,
    deadline: Instant,
    out: &mut Fetched,
) -> Result<(), FetchError> {
    let cli = if config.allow_agy_cli {
        config.agy_cli.as_ref()
    } else {
        None
    };
    let Some(cli) = cli else {
        return Err(expired_error());
    };
    match cli.usage_report_uncached(token, deadline, &GEMINI_LIMITS) {
        Ok(report) => apply_cli_report(report, out, expired_error()),
        Err(e) if e.code == CLI_UNAVAILABLE => Err(expired_error()),
        Err(e) => Err(e),
    }
}

fn fetch_summary(
    http: &dyn Http,
    config: &Config,
    job: &Job,
    token: &str,
    deadline: Instant,
    out: &mut Fetched,
) -> Result<(), FetchError> {
    // Keep the first error: the first host is the ring agy itself uses here.
    let mut first: Option<FetchError> = None;
    let version = if config.allow_agy_cli {
        config
            .agy_cli
            .as_ref()
            .map(|c| c.version(deadline))
            .unwrap_or_else(|| "1.3.3".into())
    } else {
        "1.3.3".into()
    };
    let host_count = config.cloud_code_hosts.len().max(1);
    for (idx, host) in config.cloud_code_hosts.iter().enumerate() {
        // Reserve budget for failover host so a hung primary host does not starve secondary hosts.
        let host_deadline = if idx + 1 < host_count {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let share = (remaining / (host_count - idx) as u32).max(Duration::from_secs(4));
            (Instant::now() + share).min(deadline)
        } else {
            deadline
        };
        // Like agy: resolve the account's Code Assist project first (once per account).
        // Without it the quota RPC is treated as an enterprise call ("no valid license").
        let mut project = job.agy_project.clone();
        let mut plan: Option<String> = None;
        if project.is_none() {
            let v = &version;
            let metadata = json!({ "metadata": { "ideType": "ANTIGRAVITY", "ideName": "antigravity", "ideVersion": v,
                "pluginVersion": v, "platform": "WINDOWS_AMD64", "pluginType": "GEMINI" } });
            match rpc(
                http,
                host,
                "loadCodeAssist",
                token,
                metadata,
                host_deadline,
                &version,
            ) {
                Ok(a) => {
                    project = text(&a["cloudaicompanionProject"])
                        .or_else(|| text(&a["cloudaicompanionProject"]["id"]));
                    plan = text(&a["currentTier"]["name"]).or_else(|| text(&a["paidTier"]["name"]));
                }
                Err(e) => {
                    if e.retry_after.is_some() || e.code == "rate_limited" {
                        return Err(e);
                    }
                    first.get_or_insert(e);
                    continue;
                }
            }
        }
        let body = project
            .as_ref()
            .map(|p| json!({ "project": p }))
            .unwrap_or_else(|| json!({}));
        match rpc(
            http,
            host,
            "retrieveUserQuotaSummary",
            token,
            body,
            host_deadline,
            &version,
        ) {
            Ok(quota) => {
                let mut buckets = quota["groups"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .flat_map(|g| g["buckets"].as_array().into_iter().flatten())
                    .chain(quota["buckets"].as_array().into_iter().flatten());
                let all_disabled = buckets.all(|b| b["disabled"] == true);
                let mut report = summary_report(&quota);
                let valid = !report.windows.is_empty() || (all_disabled && !report.disabled.is_empty());
                if !valid {
                    first.get_or_insert_with(|| FetchError::new("schema", T::NoQuotaItems, true));
                    continue;
                }
                let observed = crate::accounts::iso(config.clock.now_ms());
                for w in &mut report.windows {
                    w["observedAt"] = json!(observed);
                    w["origin"] = json!("api");
                }
                if let Some(tier) = plan {
                    out.account["plan"] = json!(tier);
                }
                out.disabled_ids = report.disabled;
                out.windows = report.windows;
                out.agy_project = project;
                return Ok(());
            }
            Err(e) => {
                if e.retry_after.is_some() || e.code == "rate_limited" {
                    return Err(e);
                }
                first.get_or_insert(e);
            }
        }
    }
    Err(first.unwrap_or_else(|| FetchError::new("schema", T::NoQuotaItems, true)))
}

pub fn fetch_email(http: &dyn Http, url: &str, job: &Job) -> Result<Value, FetchError> {
    let token = job.token.as_deref().ok_or_else(auth_error)?;
    let info = send(
        http,
        Request::get(url, token),
        Instant::now() + crate::live::DEADLINE,
    )
    .map_err(|e| if e.code == "auth" { auth_error() } else { e })?;
    let email =
        text(&info["email"]).ok_or_else(|| FetchError::new("schema", T::AgyEmailUnavailable, true))?;
    let subject = text(&info["sub"]).filter(|s| !s.trim().is_empty());
    Ok(json!({"email":email,"subject":subject}))
}

/// CLI reads can overlap each other, while account changes are exclusive per target.
pub(crate) struct CredentialGuard {
    target: String,
}
#[derive(Default)]
struct Gate {
    readers: usize,
    writing: bool,
}
fn gates() -> &'static std::sync::Mutex<std::collections::HashMap<String, Gate>> {
    static GATES: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, Gate>>> =
        std::sync::OnceLock::new();
    GATES.get_or_init(Default::default)
}
impl CredentialGuard {
    pub(crate) fn enter(target: &str, write: bool) -> Result<Self, M> {
        let target = target.to_lowercase();
        let mut gates = gates().lock().map_err(|_| T::AgyStateUnavailable)?;
        let gate = gates.entry(target.clone()).or_default();
        if gate.writing || (write && gate.readers > 0) {
            return Err(T::AgyBusy.into());
        }
        if write {
            gate.writing = true;
        } else {
            gate.readers += 1;
        }
        Ok(Self { target })
    }
}
impl Drop for CredentialGuard {
    fn drop(&mut self) {
        let mut gates = gates().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(gate) = gates.get_mut(&self.target) {
            if gate.writing || gate.readers == 1 {
                gates.remove(&self.target);
            } else {
                gate.readers -= 1;
            }
        }
    }
}

#[derive(Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CredentialMetadata {
    pub flags: u32,
    pub persist: u32,
    pub user: Option<Vec<u16>>,
    pub comment: Option<Vec<u16>>,
    pub alias: Option<Vec<u16>>,
    pub attributes: Vec<CredentialAttribute>,
}
#[derive(Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CredentialAttribute {
    pub keyword: Vec<u16>,
    pub flags: u32,
    pub value: Vec<u8>,
}
impl Default for CredentialMetadata {
    fn default() -> Self {
        Self {
            flags: 0,
            persist: 2,
            user: Some(USER.encode_utf16().collect()),
            comment: None,
            alias: None,
            attributes: vec![],
        }
    }
}
#[derive(Clone)]
pub struct Credential {
    pub blob: Vec<u8>,
    pub metadata: CredentialMetadata,
}

impl Drop for Credential {
    fn drop(&mut self) {
        crate::secure::wipe_bytes(&mut self.blob);
    }
}

/// Whether a `language_server.exe` image path lives inside Antigravity's install folder.
fn is_antigravity_language_server(image_path: &std::path::Path, install_dir: &std::path::Path) -> bool {
    let norm = |p: &std::path::Path| -> String {
        let s = crate::paths::display(p).replace('/', "\\");
        let trimmed = s.trim_end_matches('\\');
        if cfg!(windows) {
            trimmed.to_lowercase()
        } else {
            trimmed.to_string()
        }
    };
    let dir = norm(install_dir);
    if dir.is_empty() {
        return false;
    }
    norm(image_path)
        .strip_prefix(&dir)
        .is_some_and(|rest| rest.starts_with('\\'))
}

fn is_antigravity_language_server_in(
    image_path: &std::path::Path,
    install_dirs: &[std::path::PathBuf],
) -> bool {
    install_dirs
        .iter()
        .any(|dir| is_antigravity_language_server(image_path, dir))
}

fn antigravity_install_dirs() -> Vec<std::path::PathBuf> {
    let mut dirs: Vec<std::path::PathBuf> = vec![];
    let mut push = |p: std::path::PathBuf| {
        if !p.is_dir() {
            return;
        }
        if let Ok(canon) = std::fs::canonicalize(&p) {
            if !dirs
                .iter()
                .any(|existing| crate::paths::same_path(existing, &canon))
            {
                dirs.push(canon);
            }
        }
        if !dirs.iter().any(|existing| crate::paths::same_path(existing, &p)) {
            dirs.push(p);
        }
    };
    if let Some(local) = dirs::data_local_dir() {
        push(local.join("Programs").join("antigravity"));
    }
    if let Some(program_files) = std::env::var_os("ProgramFiles") {
        push(std::path::PathBuf::from(program_files).join("Antigravity"));
    }
    #[cfg(windows)]
    for reg_dir in sys::uninstall_install_locations() {
        push(reg_dir);
    }
    dirs
}

#[cfg(windows)]
mod sys {
    use super::{is_antigravity_language_server_in, Credential, CredentialAttribute, CredentialMetadata};
    use super::{M, T};
    use std::{path::PathBuf, ptr::null_mut};
    use windows_sys::Win32::{
        Foundation::{
            CloseHandle, GetLastError, ERROR_ACCESS_DENIED, ERROR_NOT_FOUND, ERROR_NO_MORE_FILES,
            INVALID_HANDLE_VALUE,
        },
        Security::Credentials::{
            CredDeleteW, CredFree, CredReadW, CredWriteW, CREDENTIALW, CREDENTIAL_ATTRIBUTEW,
            CRED_TYPE_GENERIC,
        },
        System::{
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
                TH32CS_SNAPPROCESS,
            },
            Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION},
        },
    };

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }
    /// Ok(None) only when the credential does not exist; other failures are errors.
    pub fn read(target: &str) -> Result<Option<Credential>, M> {
        let name = wide(target);
        let _guard = crate::secure::wincred_lock()
            .read()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let mut p: *mut CREDENTIALW = null_mut();
            let ok = CredReadW(name.as_ptr(), CRED_TYPE_GENERIC, 0, &mut p);
            // Read the error before anything else can touch it.
            let code = GetLastError();
            if ok == 0 {
                return match code {
                    ERROR_NOT_FOUND => Ok(None),
                    code => Err(M::agy_read_credential(code.to_string())),
                };
            }
            if p.is_null() {
                return Err(T::AgyCredentialReadFailed.into());
            }
            let c = &*p;
            // All of these pointers live in the buffer owned by CredReadW.
            unsafe fn string(p: *const u16) -> Option<Vec<u16>> {
                if p.is_null() {
                    return None;
                }
                let mut n = 0;
                while *p.add(n) != 0 {
                    n += 1;
                }
                Some(std::slice::from_raw_parts(p, n).to_vec())
            }
            unsafe fn bytes(p: *const u8, n: u32) -> Vec<u8> {
                if n == 0 || p.is_null() {
                    vec![]
                } else {
                    std::slice::from_raw_parts(p, n as usize).to_vec()
                }
            }
            let mut attributes = vec![];
            if !c.Attributes.is_null() {
                for i in 0..c.AttributeCount as usize {
                    let a = &*c.Attributes.add(i);
                    attributes.push(CredentialAttribute {
                        keyword: string(a.Keyword).unwrap_or_default(),
                        flags: a.Flags,
                        value: bytes(a.Value, a.ValueSize),
                    });
                }
            }
            let (blob_ptr, blob_len) = (c.CredentialBlob, c.CredentialBlobSize as usize);
            let record = Credential {
                blob: bytes(blob_ptr, c.CredentialBlobSize),
                metadata: CredentialMetadata {
                    flags: c.Flags,
                    persist: c.Persist,
                    user: string(c.UserName),
                    comment: string(c.Comment),
                    alias: string(c.TargetAlias),
                    attributes,
                },
            };
            if blob_len > 0 && !blob_ptr.is_null() {
                crate::secure::wipe_bytes(std::slice::from_raw_parts_mut(blob_ptr, blob_len));
            }
            CredFree(p.cast());
            Ok(Some(record))
        }
    }
    pub fn write(target: &str, metadata: &CredentialMetadata, blob: &[u8]) -> Result<(), M> {
        fn terminated(s: &[u16]) -> Result<Vec<u16>, M> {
            if s.contains(&0) {
                return Err(T::DamagedMetadata.into());
            }
            Ok(s.iter().copied().chain(Some(0)).collect())
        }
        let optional = |s: &Option<Vec<u16>>| s.as_deref().map(terminated).transpose();
        let (mut user, mut comment, mut alias) = (
            optional(&metadata.user)?,
            optional(&metadata.comment)?,
            optional(&metadata.alias)?,
        );
        let pointer = |s: &mut Option<Vec<u16>>| s.as_mut().map_or(null_mut(), Vec::as_mut_ptr);
        let mut keys = metadata
            .attributes
            .iter()
            .map(|a| terminated(&a.keyword))
            .collect::<Result<Vec<_>, _>>()?;
        let mut attributes = vec![];
        for (a, k) in metadata.attributes.iter().zip(&mut keys) {
            attributes.push(CREDENTIAL_ATTRIBUTEW {
                Keyword: k.as_mut_ptr(),
                Flags: a.flags,
                ValueSize: a.value.len().try_into().map_err(|_| T::AttributeTooLarge)?,
                Value: if a.value.is_empty() {
                    null_mut()
                } else {
                    a.value.as_ptr().cast_mut()
                },
            });
        }
        let mut target = wide(target);
        let c = CREDENTIALW {
            Flags: metadata.flags,
            Type: CRED_TYPE_GENERIC,
            TargetName: target.as_mut_ptr(),
            Comment: pointer(&mut comment),
            LastWritten: unsafe { std::mem::zeroed() },
            CredentialBlobSize: blob.len().try_into().map_err(|_| T::CredentialTooLarge)?,
            CredentialBlob: if blob.is_empty() {
                null_mut()
            } else {
                blob.as_ptr().cast_mut()
            },
            Persist: metadata.persist,
            AttributeCount: attributes.len().try_into().map_err(|_| T::TooManyAttributes)?,
            Attributes: if attributes.is_empty() {
                null_mut()
            } else {
                attributes.as_mut_ptr()
            },
            TargetAlias: pointer(&mut alias),
            UserName: pointer(&mut user),
        };
        let _guard = crate::secure::wincred_lock()
            .write()
            .unwrap_or_else(|e| e.into_inner());
        if unsafe { CredWriteW(&c, 0) } == 0 {
            return Err(M::write_credential(std::io::Error::last_os_error()));
        }
        Ok(())
    }
    pub fn delete(target: &str) -> Result<(), M> {
        let name = wide(target);
        let _guard = crate::secure::wincred_lock()
            .write()
            .unwrap_or_else(|e| e.into_inner());
        let ok = unsafe { CredDeleteW(name.as_ptr(), CRED_TYPE_GENERIC, 0) };
        let code = unsafe { GetLastError() };
        if ok == 0 && code != ERROR_NOT_FOUND {
            return Err(M::delete_credential(code.to_string()));
        }
        Ok(())
    }
    pub(super) fn enumeration_end(code: u32) -> Result<bool, M> {
        if code == ERROR_NO_MORE_FILES {
            Ok(false)
        } else {
            Err(M::enumerate_processes(code.to_string()))
        }
    }
    enum ProcessImage {
        Path(PathBuf),
        AccessDenied,
        Unavailable,
    }

    unsafe fn process_image_path(pid: u32) -> ProcessImage {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return if GetLastError() == ERROR_ACCESS_DENIED {
                ProcessImage::AccessDenied
            } else {
                ProcessImage::Unavailable
            };
        }
        let mut buf = vec![0u16; 4096];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &mut len) != 0;
        let err = if ok { 0 } else { GetLastError() };
        CloseHandle(handle);
        if ok {
            ProcessImage::Path(PathBuf::from(String::from_utf16_lossy(&buf[..len as usize])))
        } else if err == ERROR_ACCESS_DENIED {
            ProcessImage::AccessDenied
        } else {
            ProcessImage::Unavailable
        }
    }
    /// Discover custom Antigravity install locations from Windows Uninstall registry keys.
    pub fn uninstall_install_locations() -> Vec<PathBuf> {
        use windows_sys::Win32::System::Registry::{
            RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER,
            HKEY_LOCAL_MACHINE, KEY_READ, REG_EXPAND_SZ, REG_SZ,
        };
        let mut found = Vec::new();
        let subkey = wide(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall");
        for root in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
            let mut key: HKEY = null_mut();
            if unsafe { RegOpenKeyExW(root, subkey.as_ptr(), 0, KEY_READ, &mut key) } != 0 {
                continue;
            }
            let mut idx = 0u32;
            loop {
                let mut name_buf = [0u16; 256];
                let mut name_len = name_buf.len() as u32;
                let res = unsafe {
                    RegEnumKeyExW(
                        key,
                        idx,
                        name_buf.as_mut_ptr(),
                        &mut name_len,
                        null_mut(),
                        null_mut(),
                        null_mut(),
                        null_mut(),
                    )
                };
                if res != 0 {
                    break;
                }
                idx += 1;
                let child_name = &name_buf[..name_len as usize];
                let mut child_wide = child_name.to_vec();
                child_wide.push(0);
                let mut child: HKEY = null_mut();
                if unsafe { RegOpenKeyExW(key, child_wide.as_ptr(), 0, KEY_READ, &mut child) } != 0 {
                    continue;
                }
                let read_str = |val_name: &str| -> Option<String> {
                    let vn = wide(val_name);
                    let mut ty = 0u32;
                    let mut size = 0u32;
                    if unsafe {
                        RegQueryValueExW(child, vn.as_ptr(), null_mut(), &mut ty, null_mut(), &mut size)
                    } != 0
                        || (ty != REG_SZ && ty != REG_EXPAND_SZ)
                        || size < 2
                    {
                        return None;
                    }
                    let mut buf = vec![0u16; (size as usize).div_ceil(2)];
                    if unsafe {
                        RegQueryValueExW(
                            child,
                            vn.as_ptr(),
                            null_mut(),
                            &mut ty,
                            buf.as_mut_ptr().cast(),
                            &mut size,
                        )
                    } != 0
                    {
                        return None;
                    }
                    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
                    Some(String::from_utf16_lossy(&buf[..end]))
                };
                if read_str("DisplayName").is_some_and(|n| n.to_ascii_lowercase().contains("antigravity")) {
                    if let Some(loc) = read_str("InstallLocation").filter(|s| !s.trim().is_empty()) {
                        found.push(PathBuf::from(loc.trim()));
                    }
                }
                unsafe {
                    RegCloseKey(child);
                }
            }
            unsafe {
                RegCloseKey(key);
            }
        }
        found
    }

    /// Whether agy CLI, Antigravity desktop app, or Antigravity's bundled language server is running.
    /// Err if process enumeration itself fails.
    pub fn running_antigravity(install_dirs: &[PathBuf]) -> Result<bool, M> {
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snap == INVALID_HANDLE_VALUE {
                return Err(T::CheckRunning.into());
            }
            let mut entry: PROCESSENTRY32W = std::mem::zeroed();
            entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            let mut found = false;
            let mut ok = Process32FirstW(snap, &mut entry) != 0;
            while ok {
                let len = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
                let is_target = name.eq_ignore_ascii_case("agy.exe")
                    || name.eq_ignore_ascii_case("Antigravity.exe")
                    || (name.eq_ignore_ascii_case("language_server.exe")
                        && !install_dirs.is_empty()
                        && match process_image_path(entry.th32ProcessID) {
                            ProcessImage::Path(img) => is_antigravity_language_server_in(&img, install_dirs),
                            // Do not false-positive on unrelated elevated third-party language_server.exe
                            // unless its parent process is inspectable as Antigravity.
                            ProcessImage::AccessDenied => match process_image_path(entry.th32ParentProcessID)
                            {
                                ProcessImage::Path(parent) => {
                                    is_antigravity_language_server_in(&parent, install_dirs)
                                }
                                _ => false,
                            },
                            ProcessImage::Unavailable => false,
                        });
                if is_target {
                    found = true;
                    break;
                }
                ok = Process32NextW(snap, &mut entry) != 0;
            }
            let end = if found {
                Ok(true)
            } else {
                enumeration_end(GetLastError())
            };
            CloseHandle(snap);
            end
        }
    }
}
#[cfg(not(windows))]
mod sys {
    use super::{M, T};
    pub fn read(_target: &str) -> Result<Option<super::Credential>, M> {
        Ok(None)
    }
    pub fn write(_target: &str, _metadata: &super::CredentialMetadata, _blob: &[u8]) -> Result<(), M> {
        Err(T::WindowsOnly.into())
    }
    pub fn delete(_target: &str) -> Result<(), M> {
        Ok(())
    }
    pub fn running_antigravity(_install_dirs: &[std::path::PathBuf]) -> Result<bool, M> {
        Ok(false)
    }
}

#[cfg(test)]
fn memory_creds() -> &'static std::sync::Mutex<std::collections::HashMap<String, Credential>> {
    static STORE: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, Credential>>> =
        std::sync::OnceLock::new();
    STORE.get_or_init(Default::default)
}

#[cfg(test)]
const MEMORY_FIXTURE_PREFIX: &str = "memory-fixture:";

pub fn read_blob(target: &str) -> Result<Option<Vec<u8>>, M> {
    Ok(read_credential(target)?.map(|c| c.blob.clone()))
}
pub fn read_credential(target: &str) -> Result<Option<Credential>, M> {
    #[cfg(test)]
    if target.starts_with(MEMORY_FIXTURE_PREFIX) {
        return Ok(memory_creds()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(target)
            .cloned());
    }
    sys::read(target)
}
pub fn write_credential(target: &str, blob: &[u8], meta: &CredentialMetadata) -> Result<(), M> {
    #[cfg(test)]
    if target.starts_with(MEMORY_FIXTURE_PREFIX) {
        memory_creds().lock().unwrap_or_else(|e| e.into_inner()).insert(
            target.to_string(),
            Credential {
                blob: blob.to_vec(),
                metadata: meta.clone(),
            },
        );
        return Ok(());
    }
    sys::write(target, meta, blob)
}
pub fn write_blob(target: &str, blob: &[u8]) -> Result<(), M> {
    let meta = read_credential(target)?
        .map(|c| c.metadata.clone())
        .unwrap_or_default();
    write_credential(target, blob, &meta)
}
pub fn delete_blob(target: &str) -> Result<(), M> {
    #[cfg(test)]
    if target.starts_with(MEMORY_FIXTURE_PREFIX) {
        memory_creds()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(target);
        return Ok(());
    }
    sys::delete(target)
}
#[cfg(all(test, windows))]
mod gate_tests {
    use super::*;
    #[test]
    fn cli_and_switch_exclude_each_other_in_both_orders() {
        let target = "fixture:gate-exclusive";
        let cli = CredentialGuard::enter(target, false).unwrap();
        assert!(CredentialGuard::enter(target, true).is_err());
        drop(cli);
        let change = CredentialGuard::enter(target, true).unwrap();
        assert!(CredentialGuard::enter(target, false).is_err());
        drop(change);
        assert!(CredentialGuard::enter(target, false).is_ok());
    }
    #[test]
    fn enumeration_only_treats_the_documented_end_as_absent() {
        assert_eq!(
            sys::enumeration_end(windows_sys::Win32::Foundation::ERROR_NO_MORE_FILES),
            Ok(false)
        );
        assert!(sys::enumeration_end(windows_sys::Win32::Foundation::ERROR_ACCESS_DENIED).is_err());
    }
}

/// Both Antigravity desktop app (`Antigravity.exe` / bundled `language_server.exe`) and
/// `agy.exe` rewrite `gemini:antigravity` on token refresh, so switching while any of them
/// runs could be undone. Callers refuse to switch while running.
pub fn running() -> Result<bool, M> {
    let install_dirs = antigravity_install_dirs();
    sys::running_antigravity(&install_dirs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        http::{Failure, Response},
        provider::Provider,
    };
    use std::{
        collections::BTreeMap,
        path::{Path, PathBuf},
        sync::{Arc, Mutex},
    };

    struct FixedClock(i64);
    impl crate::clock::Clock for FixedClock {
        fn now_ms(&self) -> i64 {
            self.0
        }
        fn monotonic_ms(&self) -> i64 {
            self.0
        }
    }

    struct StubRunner {
        version: Mutex<Result<String, FetchError>>,
        usage: Mutex<Result<String, FetchError>>,
        calls: Mutex<Vec<Vec<String>>>,
    }
    impl StubRunner {
        fn new(version: Result<String, FetchError>, usage: Result<String, FetchError>) -> Arc<Self> {
            Arc::new(Self {
                version: Mutex::new(version),
                usage: Mutex::new(usage),
                calls: Mutex::new(vec![]),
            })
        }
    }
    impl Runner for StubRunner {
        fn run(&self, args: &[&str], _token: Option<&str>, _timeout: Duration) -> Result<String, FetchError> {
            self.calls
                .lock()
                .unwrap()
                .push(args.iter().map(|s| (*s).to_string()).collect());
            if args == ["--version"] {
                self.version.lock().unwrap().clone()
            } else {
                self.usage.lock().unwrap().clone()
            }
        }
    }

    struct StubHttp {
        body: Option<Value>,
        calls: Mutex<usize>,
    }
    impl Http for StubHttp {
        fn send(&self, _request: Request) -> Result<Response, Failure> {
            *self.calls.lock().unwrap() += 1;
            match &self.body {
                Some(b) => Ok(Response {
                    status: 200,
                    retry_after: None,
                    body: Some(b.clone()),
                }),
                None => Err(Failure::Network),
            }
        }
    }

    fn test_config(cli: Option<Arc<Cli>>) -> Config {
        Config {
            claude: vec![],
            default_claude_home: None,
            codex: vec![],
            agy: vec![],
            live_usage: true,
            data: PathBuf::from("."),
            agy_target: "fixture:agy-unit".into(),
            agy_running: || Ok(false),
            cloud_code_hosts: vec!["https://cloudcode.invalid".into()],
            agy_cli: cli,
            clock: Arc::new(FixedClock(1_760_000_000_000)),
            userinfo_url: None,
            custom_homes: Default::default(),
            allow_agy_cli: true,
            auto_discover: false,
            login_settle_ms: 0,
        }
    }

    fn test_job(expired: bool, token: Option<&str>) -> Job {
        Job {
            provider: Provider::Agy,
            token: token.map(String::from),
            account_id: None,
            expired,
            want_profile: false,
            agy_project: Some("proj".into()),
            want_email: false,
        }
    }

    #[test]
    fn scoped_quota_ids_survive_missing_siblings_disabled_rows_and_unicode_names() {
        let group = |g: &str, name: &str, disabled| {
            json!({"displayName":g, "buckets":[{
            "bucketId":"limit","displayName":name,"remainingFraction":0.3,"disabled":disabled} ]})
        };
        let gemini = group("Gemini Models", "Weekly Limit Remaining", false);
        let claude = group("Claude Models", "Weekly Limit Remaining", false);
        let other = group("Claude Models", "Another Limit", false);
        let rows = windows(&json!({"groups":[gemini, claude, other]}));
        assert_eq!(rows.len(), 3);
        for (i, single) in [&gemini, &claude, &other].into_iter().enumerate() {
            let single = windows(&json!({"groups":[single]}));
            assert_eq!(single[0]["id"], rows[i]["id"]);
            assert!(crate::live::window_for_id(&single, "limit").is_none());
            let old_hash = rows[i]["legacyIds"][0].as_str().unwrap();
            assert_eq!(crate::live::window_for_id(&single, old_hash), single.first());
        }
        let mixed =
            summary_report(&json!({"groups":[gemini,group("Claude Models","Weekly Limit Remaining",true)]}));
        assert_eq!(mixed.windows.len(), 1);
        assert!(mixed.disabled.contains(rows[1]["id"].as_str().unwrap()));
        assert!(!mixed.disabled.contains(rows[0]["id"].as_str().unwrap()));
        assert!(!mixed.disabled.contains("limit"));
        let localized = windows(&json!({"buckets":[{"displayName":"주간","remainingFraction":0.8},
            {"displayName":"월간","remainingFraction":0.7},{"displayName":"주간","remainingFraction":0.5}]}));
        assert_eq!(localized.len(), 2);
        assert_ne!(localized[0]["id"], localized[1]["id"]);
        assert_eq!(localized[0]["utilization"], 50.0);
        let cli = usage_windows("한도\t주간\t50%\n한도\t월간\t30%");
        assert_eq!(cli.len(), 2);
        assert_ne!(cli[0]["id"], cli[1]["id"]);
    }

    #[test]
    fn cli_wrapper_email_identifies_the_account_after_refresh_rotation() {
        let blob = json!({
            "token": {
                "access_token": "acc-1",
                "token_type": "Bearer",
                "refresh_token": "ref-1",
                "expiry": "2099-01-01T00:00:00Z",
                "expires_in": 3599
            },
            "auth_method": "oauth",
            "id_token_email": "user@example.com",
            "writer_id": "writer-abc"
        })
        .to_string();
        let parsed = parse_blob(blob.as_bytes()).unwrap();
        assert_eq!(parsed.email, None);
        assert_eq!(parsed.id_token_email.as_deref(), Some("user@example.com"));

        use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
        let mut files = BTreeMap::new();
        files.insert(
            crate::accounts::WINCRED.to_string(),
            URL_SAFE_NO_PAD.encode(blob.as_bytes()),
        );
        let login = crate::accounts::parse_login(Provider::Agy, Path::new(""), &files, None).unwrap();
        assert_eq!(login.email.as_deref(), Some("user@example.com"));
        assert_eq!(login.key.as_deref(), Some("email:user@example.com"));
        let rotated = blob
            .replace("ref-1", "ref-2")
            .replace("user@example.com", " User@Example.COM ");
        files.insert(
            crate::accounts::WINCRED.to_string(),
            URL_SAFE_NO_PAD.encode(rotated.as_bytes()),
        );
        let again = crate::accounts::parse_login(Provider::Agy, Path::new(""), &files, None).unwrap();
        assert_eq!(again.key, login.key);
    }

    #[test]
    fn same_account_tolerates_refresh_rotation_and_detects_account_switch() {
        let tok = |a: Option<&str>, r: Option<&str>, e: Option<&str>, ide: Option<&str>| Token {
            access: a.map(String::from),
            refresh: r.map(String::from),
            expiry: None,
            email: e.map(String::from),
            id_token_email: ide.map(String::from),
            subject: None,
        };
        // Same email/id_token_email tolerates both access refresh and refresh-token rotation (aligned with fill_login_at).
        assert!(same_account(
            &tok(Some("a1"), Some("r1"), None, Some(" User@X.com ")),
            &tok(Some("a2"), Some("r2"), Some(" "), Some("user@x.com"))
        ));
        // Different email -> account changed even if refresh token happens to match.
        assert!(!same_account(
            &tok(Some("a1"), Some("r1"), Some("a@x.com"), None),
            &tok(Some("a2"), Some("r1"), Some("b@x.com"), None)
        ));
        // No email -> falls back to refresh token (tolerates access refresh, rejects different refresh).
        assert!(same_account(
            &tok(Some("a1"), Some("r1"), None, None),
            &tok(Some("a2"), Some("r1"), None, None)
        ));
        assert!(!same_account(
            &tok(Some("a1"), Some("r1"), None, None),
            &tok(Some("a2"), Some("r2"), None, None)
        ));
        // Neither email nor refresh -> falls back to access token.
        assert!(same_account(
            &tok(Some("a1"), None, None, None),
            &tok(Some("a1"), None, None, None)
        ));
        assert!(!same_account(
            &tok(Some("a1"), None, None, None),
            &tok(Some("a2"), None, None, None)
        ));
    }

    #[test]
    fn google_subject_survives_rotation_and_distinguishes_shared_email() {
        use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
        let parse = |issuer, sub, refresh| {
            let payload = json!({"iss":issuer,"sub":sub,"email":"shared@example.invalid"});
            let token = format!("e30.{}.test", URL_SAFE_NO_PAD.encode(payload.to_string()));
            parse_blob(
                json!({"refresh_token":refresh,"id_token":token})
                    .to_string()
                    .as_bytes(),
            )
            .unwrap()
        };
        let first = parse("accounts.google.com", "user-a", "r1");
        let rotated = parse("https://accounts.google.com", "user-a", "r2");
        assert!(same_account(&first, &rotated));
        assert!(!same_account(
            &first,
            &parse("accounts.google.com", "user-b", "r1")
        ));
        assert!(parse("example.invalid", "user-a", "r1").subject.is_none());
        assert!(parse("accounts.google.com", " ", "r1").subject.is_none());
    }

    #[test]
    fn cli_unavailable_reports_non_retryable_partial_notice_and_succeeds_for_complete_rpc() {
        let clock = Arc::new(FixedClock(1_760_000_000_000));
        let runner = StubRunner::new(Err(cli_unavailable_error()), Err(cli_unavailable_error()));
        let cfg = test_config(Some(Arc::new(Cli::new(runner.clone(), clock))));
        let job = test_job(false, Some("acc"));

        // Complete RPC skips `-p /usage` and produces no partial error.
        let complete = StubHttp {
            body: Some(json!({"buckets":[
                {"bucketId":"gemini-weekly","remainingFraction":0.8},
                {"bucketId":"gemini-5h","remainingFraction":0.9}
            ]})),
            calls: Mutex::new(0),
        };
        let fetched = crate::live::fetch(&complete, &cfg, &job, 1_760_000_000_000).unwrap();
        assert!(fetched.partial_error.is_none());
        assert_eq!(fetched.windows.len(), 2);

        // Missing Gemini bucket produces a non-retryable informational cli_unavailable notice without failing RPC windows.
        let partial_http = StubHttp {
            body: Some(
                json!({"groups":[{"displayName":"Claude and GPT models","buckets":[
                    {"bucketId":"3p-weekly","remainingFraction":0.7}
                ]}]}),
            ),
            calls: Mutex::new(0),
        };
        let fetched = crate::live::fetch(&partial_http, &cfg, &job, 1_760_000_000_000).unwrap();
        assert_eq!(fetched.windows.len(), 1);
        assert!(fetched.cli_failed);
        let err = fetched.partial_error.unwrap();
        assert_eq!(err.code, CLI_UNAVAILABLE);
        assert!(!err.retryable);
        assert!(err
            .message
            .at(crate::i18n::Locale::Ko)
            .contains("Antigravity CLI(agy)"));
    }

    #[test]
    fn agy_401_uses_app_and_cli_guidance_instead_of_cli_only_text() {
        struct UnauthorizedHttp;
        impl Http for UnauthorizedHttp {
            fn send(&self, _request: Request) -> Result<Response, Failure> {
                Ok(Response {
                    status: 401,
                    retry_after: None,
                    body: None,
                })
            }
        }
        let cfg = test_config(None);
        let job = test_job(false, Some("revoked-acc"));
        let err = crate::live::fetch(&UnauthorizedHttp, &cfg, &job, 1_760_000_000_000)
            .err()
            .unwrap();
        assert_eq!(err.code, "auth");
        assert!(!err.retryable);
        assert!(err
            .message
            .at(crate::i18n::Locale::Ko)
            .contains("Antigravity 앱 또는 agy CLI"));
        assert!(!err
            .message
            .at(crate::i18n::Locale::Ko)
            .contains("CLI를 한 번 실행"));
    }

    #[test]
    fn expired_token_bypasses_cli_cache_supports_refresh_only_and_keeps_transient_errors_retryable() {
        let clock = Arc::new(FixedClock(1_760_000_000_000));
        let http = StubHttp {
            body: None,
            calls: Mutex::new(0),
        };
        let usage_out = "Gemini Models\tWeekly Limit Remaining\t80%\t2099-01-01T00:00:00Z\nGemini Models\tFive Hour Limit Remaining\t90%\t2099-01-01T00:00:00Z\n";

        // 1) Pre-expiry CLI cache (<300s old) must be bypassed once expired so `agy -p /usage` actually runs.
        let ok_runner = StubRunner::new(Ok("1.5.20".into()), Ok(usage_out.into()));
        let cli = Arc::new(Cli::new(ok_runner.clone(), clock.clone()));
        let _ = cli
            .usage("expired-acc", Instant::now() + Duration::from_secs(5))
            .unwrap();
        assert_eq!(ok_runner.calls.lock().unwrap().len(), 1);
        let cfg = test_config(Some(cli));
        let job = test_job(true, Some("expired-acc"));
        let fetched = crate::live::fetch(&http, &cfg, &job, 1_760_000_000_000).unwrap();
        assert_eq!(*http.calls.lock().unwrap(), 0);
        assert_eq!(
            ok_runner.calls.lock().unwrap().len(),
            2,
            "expired fetch must bypass 300s Cli.cache"
        );
        assert_eq!(fetched.windows.len(), 2);
        assert_eq!(fetched.windows[0]["origin"], "cli");

        // 2) Refresh-only expired login (access token None) still tries `agy -p /usage` when CLI is available.
        let refresh_only_runner = StubRunner::new(Ok("1.5.20".into()), Ok(usage_out.into()));
        let cfg = test_config(Some(Arc::new(Cli::new(
            refresh_only_runner.clone(),
            clock.clone(),
        ))));
        let refresh_only_job = test_job(true, None);
        let fetched = crate::live::fetch(&http, &cfg, &refresh_only_job, 1_760_000_000_000).unwrap();
        assert_eq!(fetched.windows.len(), 2);
        assert_eq!(refresh_only_runner.calls.lock().unwrap().len(), 1);

        for (weekly, partial) in [
            ("", true),
            ("\nGemini Models\tWeekly Limit Remaining\tdisabled", false),
        ] {
            let report = format!("Gemini Models\tFive Hour Limit Remaining\t90%{weekly}");
            let runner = StubRunner::new(Ok("1.5.20".into()), Ok(report));
            let cfg = test_config(Some(Arc::new(Cli::new(runner, clock.clone()))));
            let fetched = crate::live::fetch(&http, &cfg, &job, 1_760_000_000_000).unwrap();
            assert_eq!(fetched.cli_failed, partial);
            assert_eq!(fetched.partial_error.is_some(), partial);
            assert_eq!(fetched.disabled_ids.contains("gemini-weekly"), !partial);
        }

        // 3) CLI unavailable -> returns expired error mentioning Antigravity app/CLI, retryable=false.
        let unavail_runner = StubRunner::new(Err(cli_unavailable_error()), Err(cli_unavailable_error()));
        let cfg = test_config(Some(Arc::new(Cli::new(unavail_runner, clock.clone()))));
        let err = crate::live::fetch(&http, &cfg, &job, 1_760_000_000_000)
            .err()
            .unwrap();
        assert_eq!(err.code, "expired");
        assert!(!err.retryable);
        assert!(err.message.at(crate::i18n::Locale::Ko).contains("Antigravity 앱"));

        // 4) Transient CLI failure (timeout) stays retryable=true instead of halting polling forever.
        let fail_runner = StubRunner::new(
            Ok("1.5.20".into()),
            Err(FetchError::new("timeout", "시간 초과", true)),
        );
        let cfg = test_config(Some(Arc::new(Cli::new(fail_runner, clock))));
        let err = crate::live::fetch(&http, &cfg, &job, 1_760_000_000_000)
            .err()
            .unwrap();
        assert_eq!(err.code, "timeout");
        assert!(err.retryable);

        // 5) agy_cli=None -> expired error, retryable=false.
        let cfg = test_config(None);
        let err = crate::live::fetch(&http, &cfg, &job, 1_760_000_000_000)
            .err()
            .unwrap();
        assert_eq!(err.code, "expired");
        assert!(!err.retryable);
    }

    #[test]
    fn desktop_app_only_scenario_recovers_after_expiry_and_credential_refresh() {
        use std::sync::atomic::{AtomicI64, Ordering};

        struct StepClock(AtomicI64);
        impl crate::clock::Clock for StepClock {
            fn now_ms(&self) -> i64 {
                self.0.load(Ordering::Relaxed)
            }
            fn monotonic_ms(&self) -> i64 {
                self.0.load(Ordering::Relaxed)
            }
        }
        struct Cleanup(String);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = delete_blob(&self.0);
            }
        }

        let tmp = tempfile::tempdir().unwrap();
        let app_home = tmp.path().join(".gemini/antigravity");
        std::fs::create_dir_all(&app_home).unwrap();
        let target = format!(
            "{MEMORY_FIXTURE_PREFIX}desktop-app-scenario-{}",
            std::process::id()
        );
        let _cleanup = Cleanup(target.clone());

        let t0 = 1_760_000_000_000_i64;
        let clock = Arc::new(StepClock(AtomicI64::new(t0)));
        let unavail_runner = StubRunner::new(Err(cli_unavailable_error()), Err(cli_unavailable_error()));
        let http = Arc::new(StubHttp {
            body: Some(json!({
                "cloudaicompanionProject": "proj-1",
                "groups": [{"displayName": "Claude and GPT models", "buckets": [
                    {"bucketId": "3p-weekly", "displayName": "Weekly Limit Remaining", "remainingFraction": 0.75, "resetTime": "2099-01-01T00:00:00Z"}
                ]}],
                "buckets": [
                    {"bucketId": "gemini-weekly", "displayName": "Weekly Limit Remaining", "remainingFraction": 0.85, "resetTime": "2099-01-01T00:00:00Z"},
                    {"bucketId": "gemini-5h", "displayName": "Five Hour Limit Remaining", "remainingFraction": 0.90, "resetTime": "2099-01-01T00:00:00Z"}
                ]
            })),
            calls: Mutex::new(0),
        });
        let cfg = Config {
            claude: vec![],
            default_claude_home: None,
            codex: vec![],
            agy: vec![app_home],
            live_usage: true,
            data: tmp.path().join("data"),
            agy_target: target.clone(),
            agy_running: || Ok(false),
            cloud_code_hosts: vec!["https://cloudcode.invalid".into()],
            agy_cli: Some(Arc::new(Cli::new(unavail_runner, clock.clone()))),
            clock: clock.clone(),
            userinfo_url: None,
            custom_homes: Default::default(),
            allow_agy_cli: true,
            auto_discover: false,
            login_settle_ms: 0,
        };

        let make_blob = |access: &str, expiry_ms: i64| {
            json!({
                "token": {
                    "access_token": access,
                    "token_type": "Bearer",
                    "refresh_token": "ref-desktop-1",
                    "expiry": crate::accounts::iso(expiry_ms),
                    "expires_in": 3599
                },
                "auth_method": "oauth",
                "id_token_email": "desktop@example.com",
                "writer_id": "antigravity-app"
            })
            .to_string()
        };

        // 1) Desktop app installed (no agy.exe): initial lookup succeeds via RPC.
        write_blob(&target, make_blob("acc-1", t0 + 3_600_000).as_bytes()).unwrap();
        let mut backend = crate::backend::Backend::new(cfg.clone(), http.clone());
        let (job, ticket) = backend.begin(Provider::Agy, false).unwrap();
        assert!(!job.expired);
        let res = crate::live::fetch(http.as_ref(), &cfg, &job, clock.0.load(Ordering::Relaxed));
        assert!(res.is_ok());
        backend.finish(ticket, res);
        let snap = backend.snapshot();
        let agy_row = snap["providers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["provider"] == "agy")
            .unwrap();
        assert_eq!(agy_row["installed"], true);
        assert_eq!(agy_row["authenticated"], true);
        assert_eq!(agy_row["account"]["email"], "desktop@example.com");
        assert!(agy_row["error"].is_null());
        assert_eq!(agy_row["windows"].as_array().unwrap().len(), 3);
        let http_calls_before_expiry = *http.calls.lock().unwrap();

        // 2) Clock advances past expiry (uses injected clock via fill_login_at): returns expired and halts auto-polling.
        clock.0.store(t0 + 7_200_000, Ordering::Relaxed);
        let (job, ticket) = backend.begin(Provider::Agy, false).unwrap();
        assert!(job.expired, "expiry must follow injected clock");
        let res = crate::live::fetch(http.as_ref(), &cfg, &job, clock.0.load(Ordering::Relaxed));
        let err = res.as_ref().err().unwrap();
        assert_eq!(err.code, "expired");
        assert!(!err.retryable);
        assert_eq!(
            *http.calls.lock().unwrap(),
            http_calls_before_expiry,
            "expired desktop-only lookup must not hit HTTP"
        );
        backend.finish(ticket, res);

        clock.0.store(
            t0 + 7_200_000 + crate::backend::CACHE_MS + 60_000,
            Ordering::Relaxed,
        );
        assert!(
            backend.begin(Provider::Agy, false).is_none(),
            "auto-polling stops while expired credential is unchanged"
        );

        // 3) User reuses Antigravity desktop app -> credential blob updates (new fingerprint) -> next poll recovers.
        write_blob(&target, make_blob("acc-2", t0 + 10_800_000).as_bytes()).unwrap();
        let snap = backend.snapshot();
        let agy_row = snap["providers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["provider"] == "agy")
            .unwrap();
        assert!(
            agy_row["error"].is_null(),
            "snapshot clears expired error once credential fingerprint changes"
        );

        let (job, ticket) = backend.begin(Provider::Agy, false).unwrap();
        assert!(!job.expired);
        assert_eq!(job.token.as_deref(), Some("acc-2"));
        let res = crate::live::fetch(http.as_ref(), &cfg, &job, clock.0.load(Ordering::Relaxed));
        assert!(res.is_ok());
        backend.finish(ticket, res);
        let snap = backend.snapshot();
        let agy_row = snap["providers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["provider"] == "agy")
            .unwrap();
        assert!(agy_row["error"].is_null());
        assert_eq!(agy_row["windows"].as_array().unwrap().len(), 3);
        assert!(agy_row["windows"]
            .as_array()
            .unwrap()
            .iter()
            .all(|w| w["freshness"] == "fresh"));
    }

    #[test]
    fn expired_cli_refresh_same_account_preserves_result_in_backend() {
        use std::sync::atomic::{AtomicI64, Ordering};

        struct StepClock(AtomicI64);
        impl crate::clock::Clock for StepClock {
            fn now_ms(&self) -> i64 {
                self.0.load(Ordering::Relaxed)
            }
            fn monotonic_ms(&self) -> i64 {
                self.0.load(Ordering::Relaxed)
            }
        }
        struct Cleanup(String);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = delete_blob(&self.0);
            }
        }
        struct RefreshingRunner {
            target: String,
            refreshed_blob: String,
            usage_out: String,
        }
        impl Runner for RefreshingRunner {
            fn run(
                &self,
                args: &[&str],
                _expected_token: Option<&str>,
                _timeout: Duration,
            ) -> Result<String, FetchError> {
                if args == ["--version"] {
                    return Ok("1.5.20".into());
                }
                // Simulate `agy -p /usage` refreshing the OAuth token in Credential Manager during execution.
                write_blob(&self.target, self.refreshed_blob.as_bytes()).unwrap();
                Ok(self.usage_out.clone())
            }
        }

        let tmp = tempfile::tempdir().unwrap();
        let app_home = tmp.path().join(".gemini/antigravity");
        std::fs::create_dir_all(&app_home).unwrap();
        let target = format!(
            "{MEMORY_FIXTURE_PREFIX}expired-cli-refresh-{}",
            std::process::id()
        );
        let _cleanup = Cleanup(target.clone());

        let t0 = 1_760_000_000_000_i64;
        let clock = Arc::new(StepClock(AtomicI64::new(t0)));
        let make_blob = |access: &str, refresh: &str, email: &str, expiry_ms: i64| {
            json!({
                "token": {
                    "access_token": access,
                    "token_type": "Bearer",
                    "refresh_token": refresh,
                    "expiry": crate::accounts::iso(expiry_ms),
                    "expires_in": 3599
                },
                "auth_method": "oauth",
                "id_token_email": email,
                "writer_id": "agy-cli"
            })
            .to_string()
        };

        let expired_blob = make_blob("acc-expired", "ref-1", "cli@example.com", t0 - 60_000);
        let refreshed_blob = make_blob("acc-fresh", "ref-2", "cli@example.com", t0 + 3_600_000);
        let usage_out = "Gemini Models\tWeekly Limit Remaining\t80%\t2099-01-01T00:00:00Z\nGemini Models\tFive Hour Limit Remaining\t90%\t2099-01-01T00:00:00Z\n";
        let runner = Arc::new(RefreshingRunner {
            target: target.clone(),
            refreshed_blob,
            usage_out: usage_out.into(),
        });
        let http = Arc::new(StubHttp {
            body: None,
            calls: Mutex::new(0),
        });
        let cfg = Config {
            claude: vec![],
            default_claude_home: None,
            codex: vec![],
            agy: vec![app_home],
            live_usage: true,
            data: tmp.path().join("data"),
            agy_target: target.clone(),
            agy_running: || Ok(false),
            cloud_code_hosts: vec!["https://cloudcode.invalid".into()],
            agy_cli: Some(Arc::new(Cli::new(runner, clock.clone()))),
            clock: clock.clone(),
            userinfo_url: None,
            custom_homes: Default::default(),
            allow_agy_cli: true,
            auto_discover: false,
            login_settle_ms: 0,
        };

        write_blob(&target, expired_blob.as_bytes()).unwrap();
        let mut backend = crate::backend::Backend::new(cfg.clone(), http.clone());
        let (job, ticket) = backend.begin(Provider::Agy, false).unwrap();
        assert!(job.expired);
        let res = crate::live::fetch(http.as_ref(), &cfg, &job, t0);
        assert!(res.is_ok());
        backend.finish(ticket, res);

        let snap = backend.snapshot();
        let agy_row = snap["providers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["provider"] == "agy")
            .unwrap();
        assert!(
            agy_row["error"].is_null(),
            "same-account refresh during agy -p /usage must preserve lookup result"
        );
        assert_eq!(agy_row["account"]["email"], "cli@example.com");
        assert_eq!(agy_row["windows"].as_array().unwrap().len(), 2);
        assert!(agy_row["windows"]
            .as_array()
            .unwrap()
            .iter()
            .all(|w| w["freshness"] == "fresh"));
    }

    #[test]
    fn language_server_match_requires_antigravity_install_folder() {
        let dirs = vec![
            PathBuf::from(r"C:\Users\user\AppData\Local\Programs\antigravity"),
            PathBuf::from(r"C:\Program Files\Antigravity"),
        ];
        assert!(is_antigravity_language_server_in(
            Path::new(r"C:\Users\user\AppData\Local\Programs\antigravity\resources\bin\language_server.exe"),
            &dirs
        ));
        assert!(is_antigravity_language_server_in(
            Path::new(
                r"\\?\C:\Users\user\AppData\Local\Programs\Antigravity\resources\bin\language_server.exe"
            ),
            &dirs
        ));
        assert!(is_antigravity_language_server_in(
            Path::new(r"C:\Program Files\Antigravity\resources\bin\language_server.exe"),
            &dirs
        ));
        assert!(!is_antigravity_language_server_in(
            Path::new(r"C:\Users\user\AppData\Local\Programs\antigravity-other\language_server.exe"),
            &dirs
        ));
        assert!(!is_antigravity_language_server_in(
            Path::new(r"C:\Program Files\Other\language_server.exe"),
            &dirs
        ));
    }

    #[test]
    fn parse_version_enforces_segment_count_and_length_bounds() {
        assert_eq!(parse_version("agy 1.3.3").as_deref(), Some("1.3.3"));
        assert_eq!(parse_version("1.2").as_deref(), Some("1.2"));
        assert_eq!(parse_version("1.2.3.4").as_deref(), Some("1.2.3.4"));
        assert_eq!(
            parse_version("123456.123456.123456.123456").as_deref(),
            Some("123456.123456.123456.123456")
        );
        assert_eq!(parse_version("1"), None);
        assert_eq!(parse_version("1.2.3.4.5"), None);
        assert_eq!(parse_version("1234567.1.1"), None);
        assert_eq!(parse_version(&format!("{}.1.1", "1".repeat(30))), None);
    }

    #[test]
    fn manual_refresh_updates_cli_only_windows_without_bypassing_permissions_or_rate_limits() {
        struct Throttled;
        impl Http for Throttled {
            fn send(&self, _: Request) -> Result<Response, Failure> {
                Ok(Response {
                    status: 429,
                    retry_after: Some(90),
                    body: None,
                })
            }
        }
        let report = |pct| {
            format!(
            "Gemini Models\tWeekly Limit Remaining\t{pct}%\t2099-01-01T00:00:00Z\nGemini Models\tFive Hour Limit Remaining\t90%\t2099-01-01T00:00:00Z\n"
        )
        };
        let runner = StubRunner::new(Ok("1.5.20".into()), Ok(report(80)));
        let cli = Arc::new(Cli::new(runner.clone(), Arc::new(FixedClock(1_760_000_000_000))));
        let cfg = test_config(Some(cli));
        let job = test_job(false, Some("fixture-access"));
        let partial = StubHttp {
            body: Some(json!({"buckets":[{"bucketId":"3p-weekly","remainingFraction":0.5}]})),
            calls: Mutex::new(0),
        };
        let read = |http: &dyn Http, config: &Config, cache| {
            crate::live::fetch_guarded_with_cli_cache(http, config, &job, config.clock.now_ms(), cache)
                .unwrap()
        };
        let used = |quota: &Fetched| {
            crate::live::window_for_id(&quota.windows, "gemini-weekly").unwrap()["utilization"]
                .as_f64()
                .unwrap()
        };
        let usage_calls = || {
            runner
                .calls
                .lock()
                .unwrap()
                .iter()
                .filter(|args| *args == &["-p", "/usage"])
                .count()
        };
        assert_eq!(used(&read(&partial, &cfg, CliCache::Reuse)), 20.0);
        *runner.usage.lock().unwrap() = Ok(report(60));
        assert_eq!(used(&read(&partial, &cfg, CliCache::Reuse)), 20.0);
        assert_eq!(usage_calls(), 1);
        assert_eq!(used(&read(&partial, &cfg, CliCache::Bypass)), 40.0);
        assert_eq!(used(&read(&partial, &cfg, CliCache::Reuse)), 40.0);
        assert_eq!(usage_calls(), 2);

        let held = read(&Throttled, &cfg, CliCache::Bypass);
        assert_eq!(held.partial_error.unwrap().retry_after, Some(90));
        let complete = StubHttp {
            body: Some(json!({"buckets":[
                {"bucketId":"gemini-weekly","remainingFraction":0.8},
                {"bucketId":"gemini-5h","remainingFraction":0.9}
            ]})),
            calls: Mutex::new(0),
        };
        assert!(read(&complete, &cfg, CliCache::Bypass).partial_error.is_none());
        assert_eq!(usage_calls(), 2);
        let mut disabled = cfg.clone();
        disabled.allow_agy_cli = false;
        let before = runner.calls.lock().unwrap().len();
        assert!(read(&partial, &disabled, CliCache::Bypass).cli_failed);
        assert_eq!(runner.calls.lock().unwrap().len(), before);
    }

    #[test]
    fn auth_rpc_error_bypasses_cli_cache_and_preserves_legacy_disabled_aliases() {
        let clock = Arc::new(FixedClock(1_760_000_000_000));
        let usage_out = "Gemini Models\tWeekly Limit Remaining\t80%\t2099-01-01T00:00:00Z\nGemini Models\tFive Hour Limit Remaining\t90%\t2099-01-01T00:00:00Z\n";
        let runner = StubRunner::new(Ok("1.5.20".into()), Ok(usage_out.into()));
        let cli = Arc::new(Cli::new(runner.clone(), clock.clone()));

        // Seed Cli.cache for token "tok-401" (< 300s old).
        let _ = cli
            .usage("tok-401", Instant::now() + Duration::from_secs(5))
            .unwrap();
        assert_eq!(
            runner
                .calls
                .lock()
                .unwrap()
                .iter()
                .filter(|a| *a == &["-p", "/usage"])
                .count(),
            1
        );

        // RPC returns 401 -> agy::fetch must bypass Cli.cache and invoke `agy -p /usage` again.
        struct AuthFailHttp;
        impl Http for AuthFailHttp {
            fn send(&self, _r: Request) -> Result<Response, Failure> {
                Ok(Response {
                    status: 401,
                    retry_after: None,
                    body: None,
                })
            }
        }
        let cfg = test_config(Some(cli.clone()));
        let job = test_job(false, Some("tok-401"));
        let fetched = crate::live::fetch(&AuthFailHttp, &cfg, &job, 1_760_000_000_000).unwrap();
        assert_eq!(
            runner
                .calls
                .lock()
                .unwrap()
                .iter()
                .filter(|a| *a == &["-p", "/usage"])
                .count(),
            2,
            "401 auth failure must bypass Cli.cache"
        );
        assert_eq!(
            fetched.partial_error.as_ref().map(|e| e.code.as_str()),
            Some("auth")
        );
        assert!(!fetched.cli_failed);

        // RPC succeeds with only 3p bucket; CLI reports Gemini disabled -> legacy `gemini-weekly~<hex>` alias is preserved.
        let disabled_runner = StubRunner::new(
            Ok("1.5.20".into()),
            Ok("Gemini Models\tWeekly Limit Remaining\tdisabled\t\nGemini Models\tFive Hour Limit Remaining\tdisabled\t\n".into()),
        );
        let cfg_disabled = test_config(Some(Arc::new(Cli::new(disabled_runner, clock))));
        let partial_http = StubHttp {
            body: Some(
                json!({"groups":[{"displayName":"Claude and GPT models","buckets":[
                    {"bucketId":"3p-weekly","remainingFraction":0.7}
                ]}]}),
            ),
            calls: Mutex::new(0),
        };
        let fetched = crate::live::fetch(
            &partial_http,
            &cfg_disabled,
            &test_job(false, Some("tok-ok")),
            1_760_000_000_000,
        )
        .unwrap();
        assert!(fetched.disabled_ids.contains("gemini-weekly"));
        assert!(fetched.disabled_ids.contains("gemini-5h"));
        assert!(
            fetched
                .disabled_ids
                .iter()
                .any(|id| id.starts_with("gemini-weekly~")),
            "expected legacy alias for gemini-weekly in {:?}",
            fetched.disabled_ids
        );
        assert!(
            fetched.disabled_ids.iter().any(|id| id.starts_with("gemini-5h~")),
            "expected legacy alias for gemini-5h in {:?}",
            fetched.disabled_ids
        );
    }

    #[test]
    fn host_failover_skips_empty_or_malformed_200_without_polluting_disabled_ids() {
        struct FailoverHttp {
            calls: Mutex<Vec<String>>,
        }
        impl Http for FailoverHttp {
            fn send(&self, r: Request) -> Result<Response, Failure> {
                self.calls.lock().unwrap().push(r.url.clone());
                if r.url.starts_with("https://first.invalid") {
                    // Malformed 200: one disabled bucket + one malformed bucket (no remainingFraction, not disabled).
                    Ok(Response {
                        status: 200,
                        retry_after: None,
                        body: Some(json!({"buckets":[
                            {"bucketId":"gemini-5h","disabled":true},
                            {"bucketId":"broken-row"}
                        ]})),
                    })
                } else {
                    // Fallback host returns valid windows including gemini-5h!
                    Ok(Response {
                        status: 200,
                        retry_after: None,
                        body: Some(json!({"buckets":[
                            {"bucketId":"gemini-5h","remainingFraction":0.6},
                            {"bucketId":"gemini-weekly","remainingFraction":0.8}
                        ]})),
                    })
                }
            }
        }
        let mut cfg = test_config(None);
        cfg.cloud_code_hosts = vec!["https://first.invalid".into(), "https://second.invalid".into()];
        let http = FailoverHttp {
            calls: Mutex::new(vec![]),
        };
        let fetched =
            crate::live::fetch(&http, &cfg, &test_job(false, Some("tok")), 1_760_000_000_000).unwrap();
        assert_eq!(
            http.calls.lock().unwrap().len(),
            2,
            "must fail over to second host after malformed 200"
        );
        assert!(
            fetched.disabled_ids.is_empty(),
            "malformed host 1 must not pollute disabled_ids"
        );
        assert_eq!(fetched.windows.len(), 2);
        assert!(fetched.windows.iter().any(|w| w["id"] == "gemini-5h"));

        // If all hosts return malformed 200, error is schema and out.disabled_ids stays empty.
        struct AllMalformedHttp;
        impl Http for AllMalformedHttp {
            fn send(&self, _r: Request) -> Result<Response, Failure> {
                Ok(Response {
                    status: 200,
                    retry_after: None,
                    body: Some(
                        json!({"buckets":[{"bucketId":"gemini-5h","disabled":true},{"bucketId":"broken"}]}),
                    ),
                })
            }
        }
        let mut out = Fetched {
            account: json!({}),
            ..Default::default()
        };
        let err = fetch(
            &AllMalformedHttp,
            &cfg,
            &test_job(false, Some("tok")),
            "tok",
            Instant::now() + Duration::from_secs(5),
            &mut out,
        )
        .err()
        .unwrap();
        assert_eq!(err.code, "schema");
        assert!(
            out.disabled_ids.is_empty(),
            "failed summary must leave disabled_ids empty"
        );
    }
}
