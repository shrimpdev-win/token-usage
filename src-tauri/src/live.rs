use crate::i18n::{
    self,
    window::{self, Part},
    Message as M, Text as T,
};
// Limit lookups for each service: request building, response parsing into windows with
// stable ids, and error classification. Network goes through `http::Http`.
use crate::{
    accounts::{iso, text, timestamp},
    http::{Http, Request, Response},
    provider::Provider,
};
use serde::Serialize;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

pub fn label(minutes: Option<i64>) -> String {
    window::period(minutes, i18n::current())
}

/// Lowercase ascii slug for building ids from service-provided names.
pub fn slug(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    out.trim_end_matches('-').to_string()
}

/// Rows without a distinct stable identity share a readout and alert at the highest utilization.
pub fn dedupe_ids(windows: &mut Vec<Value>) {
    use std::collections::{BTreeSet, HashSet};
    let mut positions = HashMap::new();
    let mut groups: Vec<(Value, BTreeSet<String>)> = Vec::new();
    let mut ambiguous = HashSet::new();
    let mut alias_owner = HashMap::new();
    for mut window in windows.drain(..) {
        let allow_base = window
            .as_object_mut()
            .and_then(|w| w.remove("_legacyBase"))
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let scope = window.as_object_mut().and_then(|w| w.remove("_scope"));
        let base = window["id"].as_str().unwrap_or_default().to_owned();
        // Old aliases used the duration that the older collector could resolve.
        let legacy_minutes = window.as_object_mut().and_then(|w| w.remove("_legacyMinutes"));
        let previous = json!([
            base,
            scope,
            window["label"],
            legacy_minutes.as_ref().unwrap_or(&window["windowMinutes"])
        ]);
        let hashed = format!("{base}~{}", &crate::accounts::sha(&previous.to_string())[..16]);
        let canonical = window
            .as_object_mut()
            .and_then(|obj| obj.remove("_stableId"))
            .and_then(|id| id.as_str().map(str::to_owned))
            .unwrap_or_else(|| base.clone());
        let index = *positions.entry(canonical.clone()).or_insert_with(|| {
            groups.push((Value::Null, BTreeSet::new()));
            groups.len() - 1
        });
        let (current, aliases) = &mut groups[index];
        for (alias, eligible) in [(base, allow_base), (hashed, true)] {
            if alias_owner
                .insert(alias.clone(), index)
                .is_some_and(|old| old != index)
            {
                ambiguous.insert(alias.clone());
            }
            if eligible && alias != canonical {
                aliases.insert(alias);
            }
        }
        let rank = |w: &Value| {
            (
                w["utilization"].as_f64().unwrap_or(-1.0),
                w["resetsAt"].as_str().map(str::to_owned),
            )
        };
        if rank(&window) > rank(current) {
            window["id"] = json!(canonical);
            *current = window;
        }
    }
    for (mut window, mut aliases) in groups {
        aliases.retain(|id| !ambiguous.contains(id) && !positions.contains_key(id));
        if !aliases.is_empty() {
            window["legacyIds"] = json!(aliases);
        }
        windows.push(window);
    }
}

/// Only a single explicitly advertised legacy match may stand in for a saved ID.
pub fn window_for_id<'a>(windows: &'a [Value], id: &str) -> Option<&'a Value> {
    if let Some(exact) = windows.iter().find(|w| w["id"] == id) {
        return Some(exact);
    }
    let mut matches = windows.iter().filter(|w| {
        w["legacyIds"]
            .as_array()
            .is_some_and(|ids| ids.iter().any(|v| v == id))
    });
    let candidate = matches.next()?;
    matches.next().is_none().then_some(candidate)
}

const MAX_WINDOW_MINUTES: i64 = 525_600; // 1 year

fn positive_i64(v: &Value) -> Option<i64> {
    v.as_i64().filter(|n| *n > 0).or_else(|| {
        v.as_f64()
            .filter(|f| f.is_finite() && *f > 0.0 && *f <= i64::MAX as f64)
            .map(|f| f.round() as i64)
            .filter(|n| *n > 0)
    })
}

pub fn codex_window(v: &Value, id: &str, prefix: Option<&str>, now: i64) -> Option<Value> {
    let used = v["used_percent"].as_f64().filter(|u| u.is_finite())?;
    let minutes = positive_i64(&v["window_minutes"])
        .or_else(|| {
            ["limit_window_seconds", "window_seconds"]
                .iter()
                .filter_map(|key| positive_i64(&v[*key]))
                .next()
                .map(|n| (n / 60 + i64::from(n % 60 >= 30)).max(1))
        })
        .filter(|m| *m <= MAX_WINDOW_MINUTES);
    let valid_time = |ts: &i64| chrono::DateTime::from_timestamp_millis(*ts).is_some();
    let absolute = ["resets_at", "reset_at"]
        .iter()
        .filter_map(|key| timestamp(&v[*key]))
        .find(valid_time);
    let reset = absolute.or_else(|| {
        ["resets_in_seconds", "reset_after_seconds"]
            .iter()
            .filter_map(|key| positive_i64(&v[*key]))
            .filter_map(|n| n.checked_mul(1000).and_then(|delta| now.checked_add(delta)))
            .find(valid_time)
    });
    let mut window = json!({
        "id": id,
        "utilization": used.clamp(0.0, 100.0),
        "resetsAt": reset.map(iso), "cycleEnd": absolute.map(iso),
        "windowMinutes": minutes,
        "source": "live",
    });
    let parts = prefix
        .map(|p| Part::Name(p.into()))
        .into_iter()
        .chain([Part::Period(minutes)])
        .collect();
    window::annotate(&mut window, parts);
    Some(window)
}

pub fn codex_windows(body: &Value, now: i64) -> Vec<Value> {
    let mut out = vec![];
    for id in ["primary", "secondary"] {
        if let Some(w) = codex_window(&body["rate_limit"][format!("{id}_window")], id, None, now) {
            out.push(w);
        }
    }
    for extra in body["additional_rate_limits"].as_array().into_iter().flatten() {
        let name = text(&extra["limit_name"])
            .or_else(|| text(&extra["normal_model_slug"]))
            .or_else(|| text(&extra["metered_feature"]).map(|s| s.trim_start_matches("codex_").into()));
        // Identify extras by what they are, not where they sit in the array.
        let key = text(&extra["metered_feature"])
            .or_else(|| text(&extra["normal_model_slug"]))
            .or_else(|| name.clone())
            .map(|s| {
                let key = slug(&s);
                if key.is_empty() {
                    format!("extra-{}", &crate::accounts::sha(&s)[..16])
                } else {
                    key
                }
            })
            .unwrap_or_else(|| {
                let periods: Vec<_> = ["primary_window", "secondary_window"]
                    .iter()
                    .map(|id| {
                        let w = &extra["rate_limit"][*id];
                        json!([
                            w["window_minutes"],
                            w["window_seconds"],
                            w["limit_window_seconds"]
                        ])
                    })
                    .collect();
                format!(
                    "extra-{}",
                    &crate::accounts::sha(&json!(periods).to_string())[..16]
                )
            });
        for id in ["primary", "secondary"] {
            if let Some(mut w) = codex_window(
                &extra["rate_limit"][format!("{id}_window")],
                &format!("{key}.{id}"),
                name.as_deref(),
                now,
            ) {
                if name.is_none() {
                    let minutes = w["windowMinutes"].as_i64();
                    window::annotate(
                        &mut w,
                        vec![Part::Term(T::AdditionalLimit), Part::Period(minutes)],
                    );
                }
                w["_scope"] = json!([extra["metered_feature"], extra["normal_model_slug"]]);
                // A bare old feature id contains no model identity. A lone remaining model
                // cannot prove it was the one the user pinned before its sibling disappeared.
                w["_legacyBase"] =
                    json!(extra["metered_feature"].is_null() || extra["normal_model_slug"].is_null());
                // Include the raw service identifiers, before slugging, and the period.
                let identity = json!([w["_scope"], extra["limit_name"], id, w["windowMinutes"]]);
                w["_stableId"] = json!(format!("extra:{}", crate::accounts::sha(&identity.to_string())));
                out.push(w);
            }
        }
    }
    if out.is_empty() {
        walk_windows(body, "", now, &mut out, 0);
    }
    dedupe_ids(&mut out);
    out
}

fn walk_windows(v: &Value, path: &str, now: i64, out: &mut Vec<Value>, depth: u8) {
    if depth > 12 {
        return;
    }
    if let Some(mut w) = codex_window(v, path, None, now) {
        w["_stableId"] = json!(format!(
            "path:{}",
            crate::accounts::sha(&json!([path, w["windowMinutes"]]).to_string())
        ));
        out.push(w);
        return;
    }
    if let Some(obj) = v.as_object() {
        for (key, child) in obj {
            walk_windows(child, &format!("{path}.{key}"), now, out, depth + 1);
        }
    }
    if let Some(arr) = v.as_array() {
        for child in arr {
            walk_windows(child, path, now, out, depth + 1);
        }
    }
}

/// Preserve a supplied RFC 3339 spelling and normalize numeric epoch timestamps.
pub(crate) fn absolute_reset(value: &Value) -> Option<String> {
    let ms = timestamp(value)?;
    chrono::DateTime::from_timestamp_millis(ms)?;
    Some(value.as_str().map_or_else(|| iso(ms), str::to_owned))
}

pub(crate) fn claude_minutes(period: &str) -> Option<i64> {
    match period {
        "five_hour" | "session" => Some(300),
        "seven_day" | "weekly" => Some(10080),
        other if other.starts_with("seven_day_") || other.starts_with("weekly_") => Some(10080),
        _ => None,
    }
}

pub fn claude_windows(body: &Value) -> Vec<Value> {
    if let Some(limits) = body["limits"].as_array() {
        let mut out: Vec<_> = limits
            .iter()
            .filter_map(|v| {
                let percent = v["percent"].as_f64().filter(|p| p.is_finite())?;
                let kind = v["kind"].as_str().unwrap_or("limit");
                let group = v["group"].as_str().unwrap_or(kind);
                let model = &v["scope"]["model"];
                let shown = text(&model["display_name"]).or_else(|| text(&model["id"])).or_else(|| text(&v["scope"]["surface"]));
                // Ids use the stable model id when present, not the translated display name.
                let scope_id = text(&model["id"]).or_else(|| text(&v["scope"]["surface"])).or_else(|| shown.clone());
                let base = match group {
                    "session" => Part::Term(T::FiveHours),
                    "weekly_all" => Part::Term(T::WeeklyAll),
                    "weekly" | "weekly_scoped" => Part::Term(T::SevenDays),
                    _ if v["kind"].as_str().is_none() => Part::Term(T::GenericLimit),
                    _ => Part::Name(kind.into()),
                };
                let base_id = scope_id.as_ref().map(|s| format!("{kind}:{s}")).unwrap_or_else(|| kind.into());
                let common_group = kind == group || (kind == "weekly_scoped" && group == "weekly");
                let stable_id = if common_group && !kind.contains(':') && !scope_id.as_ref().is_some_and(|s| s.contains(':'))
                    && v["scope"]["surface"].is_null() {
                    base_id.clone()
                } else {
                    let identity = json!([kind, group, scope_id, v["scope"]["surface"]]);
                    format!("limit:{}", crate::accounts::sha(&identity.to_string()))
                };
                let end = absolute_reset(&v["resets_at"]);
                let mut w = json!({
                    "id": base_id, "_stableId":stable_id,
                    "utilization": percent.clamp(0.0, 100.0),
                    "resetsAt": end, "cycleEnd": end,
                    "windowMinutes": claude_minutes(group).or_else(|| claude_minutes(kind)),
                    "_legacyMinutes": if group == "session" { Some(300) } else if group.starts_with("weekly") { Some(10080) } else { None },
                    "source": "live",
                });
                window::annotate(&mut w, [base].into_iter().chain(shown.map(Part::Name)).collect());
                Some(w)
            })
            .collect();
        if !out.is_empty() {
            dedupe_ids(&mut out);
            return out;
        }
    }
    let mut out = vec![];
    if let Some(obj) = body.as_object() {
        for (key, val) in obj {
            let Some(percent) = val["utilization"].as_f64().filter(|p| p.is_finite()) else {
                continue;
            };
            let end = absolute_reset(&val["resets_at"]);
            let name = match key.as_str() {
                "five_hour" => Part::Term(T::FiveHours),
                "seven_day" => Part::Term(T::SevenDays),
                "seven_day_opus" => Part::Term(T::WeeklyOpus),
                "seven_day_sonnet" => Part::Term(T::WeeklySonnet),
                "seven_day_oauth_apps" => Part::Term(T::WeeklyApps),
                "seven_day_cowork" => Part::Term(T::WeeklyCowork),
                _ => {
                    if end.is_none() {
                        continue;
                    }
                    Part::Name(key.clone())
                }
            };
            let mut w = json!({
                "id": key,
                "utilization": percent.clamp(0.0, 100.0),
                "resetsAt": end, "cycleEnd": end,
                "windowMinutes": claude_minutes(key),
                "source": "live",
            });
            window::annotate(&mut w, vec![name]);
            out.push(w);
        }
    }
    out.sort_by_key(|v| {
        ["five_hour", "seven_day", "seven_day_opus", "seven_day_sonnet"]
            .iter()
            .position(|k| v["id"] == *k)
            .unwrap_or(99)
    });
    out
}

/// Why a lookup failed, safe to show (no tokens, no URLs).
#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct FetchError {
    /// auth | forbidden | rate_limited | server | http | timeout | network | schema | expired | unsupported | disabled
    pub code: String,
    pub message: M,
    pub retryable: bool,
    /// Seconds the service asked us to wait (429 Retry-After).
    pub retry_after: Option<u64>,
}
impl FetchError {
    pub fn new(code: &str, message: impl Into<M>, retryable: bool) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            retryable,
            retry_after: None,
        }
    }
}

/// Only locally defined text may enter UI status; upstream errors can echo credentials.
pub fn classify(r: &Response) -> FetchError {
    match r.status {
        401 => FetchError::new("auth", T::ExpiredSignIn, false),
        403 => {
            let retry_after = r.retry_after.filter(|seconds| *seconds > 0);
            FetchError {
                retry_after,
                ..FetchError::new("forbidden", T::Forbidden, retry_after.is_some())
            }
        }
        429 => FetchError {
            retry_after: r.retry_after,
            ..FetchError::new("rate_limited", T::RateLimited, true)
        },
        500..=599 => FetchError {
            retry_after: r.retry_after,
            ..FetchError::new("server", M::server_error(r.status.to_string()), true)
        },
        s => FetchError::new("http", M::unexpected_http(s.to_string()), true),
    }
}

/// Per-provider budget across all requests of one lookup.
pub const DEADLINE: Duration = Duration::from_secs(12);

pub fn send(http: &dyn Http, mut request: Request, deadline: Instant) -> Result<Value, FetchError> {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        return Err(FetchError::new("timeout", T::QuotaTimeout, true));
    }
    request.timeout = request.timeout.min(left);
    let r = http.send(request).map_err(|f| match f {
        crate::http::Failure::Timeout => FetchError::new("timeout", T::QuotaTimeout, true),
        other => FetchError::new(other.code(), T::NetworkFailure, true),
    })?;
    if !(200..300).contains(&r.status) {
        return Err(classify(&r));
    }
    r.body
        .ok_or_else(|| FetchError::new("schema", T::UnreadableQuota, true))
}

/// What a lookup needs. Built under the backend lock, used without it.
#[derive(Clone)]
pub struct Job {
    pub provider: Provider,
    pub token: Option<String>,
    pub account_id: Option<String>,
    pub expired: bool,
    /// Claude: also fetch the profile (cached per account by the caller).
    pub want_profile: bool,
    /// agy: Code Assist project from an earlier lookup for this account.
    pub agy_project: Option<String>,
    /// agy: look up the account email (once per account).
    pub want_email: bool,
}

impl Drop for Job {
    fn drop(&mut self) {
        if let Some(t) = &mut self.token {
            crate::secure::wipe_string(t);
        }
    }
}

/// Build a read-only quota lookup job for a saved (possibly inactive) login snapshot.
pub fn job_for_saved(login: &crate::accounts::Login) -> Job {
    Job {
        provider: login.provider,
        token: login.token.clone(),
        account_id: login.account_id.clone(),
        expired: login.expired,
        want_profile: false,
        agy_project: None,
        want_email: false,
    }
}

#[derive(Default, Clone)]
pub struct Fetched {
    pub windows: Vec<Value>,
    /// email / organization / tier / plan, as far as the service told us.
    pub account: Value,
    pub agy_project: Option<String>,
    /// Useful values may coexist with a failed source. Preserve the error and its backoff.
    pub partial_error: Option<FetchError>,
    pub disabled_ids: std::collections::HashSet<String>,
    /// A supplemental CLI failure must not throttle the quota RPC.
    pub cli_failed: bool,
}

/// Profile is a separate, bounded job; it must never delay quota publication.
pub fn fetch_profile(http: &dyn Http, job: &Job) -> Result<Value, FetchError> {
    let token = job
        .token
        .as_deref()
        .ok_or_else(|| FetchError::new("unsupported", T::ProfileUnavailable, false))?;
    let profile = send(
        http,
        Request::get("https://api.anthropic.com/api/oauth/profile", token)
            .header("anthropic-beta", "oauth-2025-04-20"),
        Instant::now() + DEADLINE,
    )?;
    let mut out = json!({});
    for (target, source) in [
        ("accountId", &profile["account"]["uuid"]),
        ("organizationId", &profile["organization"]["uuid"]),
        ("email", &profile["account"]["email"]),
        ("organization", &profile["organization"]["name"]),
        ("tier", &profile["organization"]["rate_limit_tier"]),
    ] {
        if let Some(v) = text(source) {
            out[target] = json!(v);
        }
    }
    Ok(out)
}

/// `fetch` that turns a panic into an error, so the provider's in-flight slot is always
/// released by `finish`.
pub fn fetch_guarded(
    http: &dyn Http,
    config: &crate::paths::Config,
    job: &Job,
    now: i64,
) -> Result<Fetched, FetchError> {
    fetch_guarded_with_cli_cache(http, config, job, now, crate::agy::CliCache::Reuse)
}

pub(crate) fn fetch_guarded_with_cli_cache(
    http: &dyn Http,
    config: &crate::paths::Config,
    job: &Job,
    now: i64,
    cache: crate::agy::CliCache,
) -> Result<Fetched, FetchError> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        fetch_with_cli_cache(http, config, job, now, cache)
    }))
    .unwrap_or_else(|_| Err(FetchError::new("internal", T::InternalLookup, true)))
}

pub fn fetch(
    http: &dyn Http,
    config: &crate::paths::Config,
    job: &Job,
    now: i64,
) -> Result<Fetched, FetchError> {
    fetch_with_cli_cache(http, config, job, now, crate::agy::CliCache::Reuse)
}

fn fetch_with_cli_cache(
    http: &dyn Http,
    config: &crate::paths::Config,
    job: &Job,
    now: i64,
    cache: crate::agy::CliCache,
) -> Result<Fetched, FetchError> {
    if !config.live_usage {
        return Err(FetchError::new("disabled", T::LiveDisabled, false));
    }
    if job.expired && job.provider == Provider::Agy {
        let deadline = Instant::now() + DEADLINE;
        let mut out = Fetched {
            account: json!({}),
            ..Default::default()
        };
        crate::agy::fetch_expired(config, job.token.as_deref(), deadline, &mut out)?;
        let observed = config.clock.now_ms();
        for w in &mut out.windows {
            if w["observedAt"].is_null() {
                w["observedAt"] = json!(iso(observed));
            }
            if w["origin"].is_null() {
                w["origin"] = json!("cli");
            }
        }
        return Ok(out);
    }
    if job.expired && job.provider == Provider::Codex {
        return Err(FetchError::new("expired", T::CodexTokenExpired, false));
    }
    if job.expired && job.provider != Provider::Claude {
        return Err(FetchError::new(
            "expired",
            M::token_expired(job.provider.label()),
            false,
        ));
    }
    let Some(token) = job.token.as_deref() else {
        return Err(if job.provider == Provider::Agy {
            FetchError::new("auth", T::AgyNoAccessToken, false)
        } else {
            FetchError::new("unsupported", T::ApiKeyUnsupported, false)
        });
    };
    let deadline = Instant::now() + DEADLINE;
    let mut out = Fetched {
        account: json!({}),
        ..Default::default()
    };
    match job.provider {
        Provider::Claude => {
            let usage = send(
                http,
                Request::get("https://api.anthropic.com/api/oauth/usage", token)
                    .header("anthropic-beta", "oauth-2025-04-20"),
                deadline,
            )
            .map_err(|e| {
                if e.code == "auth" {
                    if job.expired {
                        FetchError::new("expired", T::ClaudeTokenExpired, false)
                    } else {
                        FetchError::new("auth", T::ClaudeAuthRejected, false)
                    }
                } else {
                    e
                }
            })?;
            out.windows = claude_windows(&usage);
        }
        Provider::Codex => {
            let mut request = Request::get("https://chatgpt.com/backend-api/wham/usage", token);
            if let Some(id) = &job.account_id {
                request = request.header("ChatGPT-Account-Id", id.clone());
            }
            let body = send(http, request, deadline).map_err(|e| {
                if e.code == "auth" {
                    FetchError::new("auth", T::CodexAuthRejected, false)
                } else {
                    e
                }
            })?;
            if let Some(p) = text(&body["plan_type"]) {
                out.account["plan"] = json!(p);
            }
            out.windows = codex_windows(&body, now);
        }
        Provider::Agy => crate::agy::fetch_with_cache(http, config, job, token, deadline, &mut out, cache)?,
    }
    if out.windows.is_empty() && out.disabled_ids.is_empty() {
        return Err(FetchError::new("schema", T::QuotaFormatChanged, true));
    }
    let observed = config.clock.now_ms();
    for w in &mut out.windows {
        if w["observedAt"].is_null() {
            w["observedAt"] = json!(iso(observed));
        }
        if w["origin"].is_null() {
            w["origin"] = json!("api");
        }
    }
    Ok(out)
}
