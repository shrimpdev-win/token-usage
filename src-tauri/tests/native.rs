use token_usage_lib::i18n::{with_locale, Locale, Text};
// Regression tests for the PRD acceptance criteria. Everything is injected through
// `Config` and a mock `Http`: no real CLI folder, no real Credential Manager entry and
// no network, in debug and release alike.
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    thread::sleep,
    time::Duration,
};
use token_usage_lib::{
    accounts::{active_login, claude_config_file, iso, now_ms, timestamp, Store},
    agy,
    backend::{freshness, mask_email, Backend, Refresh},
    http::{Failure, Http, Request, Response},
    live::{claude_windows, codex_windows},
    monitor::{reset_text, Monitor},
    paths::{Config, AGY_TARGET},
    provider::Provider,
};

fn at(s: &str) -> i64 {
    timestamp(&json!(s)).unwrap()
}

/// Isolated config. The agy target is unique; only a test with explicit cleanup creates it.
fn config(root: &Path) -> Config {
    let dirs = ["claude/.claude", "codex", "orca-codex", "agy"].map(|d| root.join(d));
    for d in &dirs {
        fs::create_dir_all(d).unwrap();
    }
    let [claude, codex, orca, agy] = dirs;
    let target = format!(
        "session-manager-test:{}",
        root.file_name().unwrap().to_string_lossy()
    );
    assert_ne!(target, AGY_TARGET);
    Config {
        claude: vec![claude],
        default_claude_home: None,
        codex: vec![codex, orca],
        agy: vec![agy],
        live_usage: true,
        data: root.join("data"),
        agy_target: target,
        agy_running: || Ok(false),
        cloud_code_hosts: vec!["https://mock.invalid".into()],
        agy_cli: None,
        clock: Arc::new(token_usage_lib::clock::SystemClock),
        userinfo_url: None,
        custom_homes: Default::default(),
        allow_agy_cli: true,
        auto_discover: false,
        login_settle_ms: 0,
    }
}

type Handler = dyn Fn(&Request) -> Result<Response, Failure> + Send + Sync;
struct Mock {
    handler: Box<Handler>,
    calls: Mutex<Vec<String>>,
}
impl Http for Mock {
    fn send(&self, r: Request) -> Result<Response, Failure> {
        self.calls.lock().unwrap().push(r.url.clone());
        (self.handler)(&r)
    }
}
fn mock(f: impl Fn(&Request) -> Result<Response, Failure> + Send + Sync + 'static) -> Arc<Mock> {
    Arc::new(Mock {
        handler: Box::new(f),
        calls: Mutex::new(vec![]),
    })
}
fn ok(body: Value) -> Result<Response, Failure> {
    Ok(Response {
        status: 200,
        retry_after: None,
        body: Some(body),
    })
}
fn status(code: u16) -> Result<Response, Failure> {
    Ok(Response {
        status: code,
        retry_after: None,
        body: Some(json!({"error": {"message": "nope"}})),
    })
}
fn codex_usage(used: f64) -> Value {
    json!({"plan_type": "pro", "rate_limit": {"primary_window": {"used_percent": used, "limit_window_seconds": 604800, "reset_after_seconds": 3600}}})
}
/// Codex answers with `used`, everything else fails as a network error.
fn codex_only(used: f64) -> Arc<Mock> {
    mock(move |r| {
        if r.url.contains("wham") {
            ok(codex_usage(used))
        } else {
            Err(Failure::Network)
        }
    })
}
fn offline() -> Arc<Mock> {
    mock(|_| Err(Failure::Network))
}

fn jwt(claims: Value) -> String {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    format!("e30.{}.sig", URL_SAFE_NO_PAD.encode(claims.to_string()))
}
fn codex_auth(email: &str, account: &str, secret: &str) -> String {
    json!({"tokens":{"access_token":secret,"refresh_token":format!("{secret}-refresh"),"account_id":account,
        "id_token":jwt(json!({"email":email,"https://api.openai.com/auth":{"chatgpt_plan_type":"pro"}}))}})
    .to_string()
}
fn claude_login(home: &Path, email: &str, uuid: &str, secret: &str) {
    fs::write(home.join(".credentials.json"), json!({"claudeAiOauth":{"accessToken":secret,"refreshToken":format!("{secret}-refresh"),"subscriptionType":"max"}}).to_string())
        .unwrap();
    let file = claude_config_file(home);
    let mut cfg: Value = fs::read(&file)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or(json!({"numStartups": 3}));
    cfg["oauthAccount"] = json!({"emailAddress":email,"accountUuid":uuid,"organizationUuid":"org","organizationName":format!("{email} org")});
    fs::write(file, cfg.to_string()).unwrap();
}
fn save_current(cfg: &Config, store: &Store, p: Provider) {
    let mut login = active_login(cfg, p, None).unwrap().unwrap();
    if p == Provider::Claude {
        // Synthetic server proof; production gets these fields only from OAuth profile HTTP.
        let profile = login.claude_account.clone().unwrap();
        assert!(login.verify_claude_profile(
            &json!({"accountId": profile["accountUuid"], "organizationId": profile["organizationUuid"]})
        ));
    }
    store.capture(&login).unwrap();
}
fn provider<'a>(snap: &'a Value, id: &str) -> &'a Value {
    snap["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["provider"] == id)
        .unwrap()
}
fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut out = vec![];
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        if e.path().is_dir() {
            out.extend(walk(&e.path()));
        } else {
            out.push(e.path());
        }
    }
    out
}
fn fetch(
    backend: &Backend,
    cfg: &Config,
    job: &token_usage_lib::live::Job,
) -> Result<token_usage_lib::live::Fetched, token_usage_lib::live::FetchError> {
    token_usage_lib::live::fetch(backend.http.as_ref(), cfg, job, now_ms())
}

// ---------- R-09 provider contracts ----------

#[test]
fn live_limit_formats_and_relative_reset_are_preserved() {
    let now = at("2026-10-04T00:00:00Z");
    let codex = codex_windows(
        &json!({"rate_limit":{"primary_window":{"used_percent":25,"limit_window_seconds":18000,"reset_after_seconds":60}},"additional_rate_limits":[{"limit_name":"Review","rate_limit":{"secondary_window":{"used_percent":40,"window_minutes":10080}}}]}),
        now,
    );
    let aliases = token_usage_lib::live::codex_window(
        &json!({"used_percent":0,"resets_at":null,"reset_at":now,"limit_window_seconds":i64::MAX}),
        "x",
        None,
        now,
    )
    .unwrap();
    assert_eq!(aliases["resetsAt"], "2026-10-04T00:00:00.000Z");
    assert_eq!(aliases["cycleEnd"], aliases["resetsAt"]);
    for (absolute, expected_reset, expected_cycle) in [
        (
            json!(1767268800),
            "2026-01-01T12:00:00.000Z",
            json!("2026-01-01T12:00:00.000Z"),
        ),
        (json!("invalid"), "2026-10-04T00:01:00.000Z", Value::Null),
    ] {
        let w = token_usage_lib::live::codex_window(
            &json!({"used_percent": 1, "resets_at": null, "reset_at": absolute, "reset_after_seconds": 60}),
            "x",
            None,
            now,
        )
        .unwrap();
        assert_eq!(w["resetsAt"], expected_reset);
        assert_eq!(w["cycleEnd"], expected_cycle);
    }
    let malformed = token_usage_lib::live::codex_window(
        &json!({"used_percent":0,"resets_at":i64::MAX,"window_minutes":-1}),
        "x",
        None,
        now,
    )
    .unwrap();
    assert!(malformed["resetsAt"].is_null() && malformed["windowMinutes"].is_null());
    assert_eq!(codex.len(), 2);
    assert_eq!(codex[0]["resetsAt"], "2026-10-04T00:01:00.000Z");
    assert!(codex[0]["cycleEnd"].is_null());
    assert_eq!(codex[1]["label"], "Review · 7일");
    let claude = claude_windows(
        &json!({"limits":[{"kind":"weekly_scoped","group":"weekly","scope":{"model":{"display_name":"Sonnet","id":"claude-sonnet"}},"percent":120}]}),
    );
    assert_eq!(claude[0]["utilization"], 100.0);
    assert_eq!(claude[0]["label"], "7일 · Sonnet");
    assert_eq!(
        claude[0]["id"], "weekly_scoped:claude-sonnet",
        "ids use the model id, not the display name"
    );
    let legacy = claude_windows(&json!({"seven_day":{"utilization":20},"five_hour":{"utilization":10}}));
    assert_eq!(legacy[0]["id"], "five_hour");
}

#[test]
fn codex_extra_limit_ids_do_not_depend_on_array_order() {
    let extra = |name: &str, used: f64| json!({"limit_name": name, "metered_feature": format!("codex_{}", name.to_lowercase()), "rate_limit": {"primary_window": {"used_percent": used, "window_minutes": 300}}});
    let a = codex_windows(
        &json!({"additional_rate_limits": [extra("Review", 10.0), extra("Other", 20.0)]}),
        0,
    );
    let b = codex_windows(
        &json!({"additional_rate_limits": [extra("New", 5.0), extra("Other", 20.0), extra("Review", 10.0)]}),
        0,
    );
    let id = |ws: &[Value], name: &str| {
        ws.iter()
            .find(|w| w["label"].as_str().unwrap().starts_with(name))
            .unwrap()["id"]
            .clone()
    };
    assert_eq!(id(&a, "Review"), id(&b, "Review"));
    assert_eq!(id(&a, "Other"), id(&b, "Other"));
    // Indistinguishable rows represent one readout at the worst current level.
    let mut monitor = Monitor::default();
    let mut previous_id = None;
    for (rows, worst, sends) in [
        (vec![extra("Same", 10.0), extra("Same", 96.0)], 96.0, 1),
        (vec![extra("Same", 97.0), extra("Same", 9.0)], 97.0, 0),
        (vec![extra("Same", 98.0)], 98.0, 0),
    ] {
        let mut windows = codex_windows(&json!({"additional_rate_limits":rows}), 0);
        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0]["utilization"], worst);
        let id = windows[0]["id"].clone();
        assert_eq!(previous_id.get_or_insert(id.clone()), &id);
        windows[0]["freshness"] = json!("fresh");
        let mut input = alert_input("A", worst, "fresh");
        input[0]["windows"] = json!(windows);
        assert_eq!(monitor.check(&input).len(), sends);
    }
    let mut one = extra("Same", 10.0);
    one["normal_model_slug"] = json!("one");
    let mut two = extra("Same", 20.0);
    two["normal_model_slug"] = json!("two");
    let different = codex_windows(&json!({"additional_rate_limits":[one, two]}), 0);
    assert_ne!(different[0]["id"], different[1]["id"]);
    let korean = |s: &str| json!({"limit_name":s, "rate_limit":{"primary_window":{"used_percent":1}}});
    let x = codex_windows(&json!({"additional_rate_limits":[korean("가"), korean("나")]}), 0);
    let y = codex_windows(&json!({"additional_rate_limits":[korean("나"), korean("가")]}), 0);
    assert_eq!(x[0]["id"], y[1]["id"]);
}

#[test]
fn malformed_and_partial_responses_do_not_break_parsing() {
    assert!(codex_windows(&json!(null), 0).is_empty());
    assert!(codex_windows(
        &json!({"rate_limit": {"primary_window": {"used_percent": null}}}),
        0
    )
    .is_empty());
    assert!(claude_windows(&json!({"limits": [{"percent": "x"}, null, 3]})).is_empty());
    let w = agy::windows(
        &json!({"groups": [{"displayName": "Gemini", "buckets": [{"bucketId": "a", "remainingFraction": 0.5}, {"bucketId": "a", "remainingFraction": 0.4}, {"bucketId": "b"}]}]}),
    );
    assert_eq!(
        w.len(),
        1,
        "skip malformed buckets and group indistinguishable duplicates"
    );
    assert_eq!(w[0]["utilization"], 60.0);
    let single = |group: &str| {
        agy::windows(&json!({"groups": [{
            "displayName": group, "buckets": [{"bucketId": "a", "remainingFraction": 0.9}]
        }]}))
    };
    let id = w[0]["id"].as_str().expect("grouped bucket has an ID");
    assert_eq!(
        single("Gemini")[0]["id"],
        id,
        "the same bucket keeps its ID when received alone"
    );
    assert_ne!(
        single("Claude")[0]["id"],
        id,
        "reusing a bucket name in another group must not merge their readings"
    );
}

#[test]
fn agy_remaining_format_survives_the_fraction_to_utilization_round_trip() {
    for (fraction, expected) in [
        (0.41, "41%"),
        (0.4099, "40%"),
        (0.01, "1%"),
        (0.0099, Text::BelowOne.get()),
        (0.0, "0%"),
    ] {
        let windows = agy::windows(&json!({"buckets":[{"bucketId":"week", "remainingFraction":fraction}]}));
        let remaining = 100.0 - windows[0]["utilization"].as_f64().unwrap();
        assert_eq!(token_usage_lib::monitor::remaining_text(remaining), expected);
    }
}

#[test]
fn agy_token_blob_and_quota_summary_parse() {
    let blob = json!({"access_token":"tok","token_type":"Bearer","refresh_token":"ref","expiry":"2026-10-12T18:04:16+09:00"}).to_string();
    let t = agy::parse_blob(blob.as_bytes()).unwrap();
    assert_eq!(t.access.as_deref(), Some("tok"));
    assert_eq!(t.expiry, Some(at("2026-10-12T09:04:16Z")));
    let wrapped = json!({"token":{"refresh_token":"ref"},"email":"g@x.com"}).to_string();
    assert_eq!(
        agy::parse_blob(wrapped.as_bytes()).unwrap().email.as_deref(),
        Some("g@x.com")
    );
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    let mut job = agy_job();
    job.token = None;
    let err = token_usage_lib::live::fetch(offline().as_ref(), &cfg, &job, now_ms())
        .err()
        .unwrap();
    assert_eq!(err.code, "auth");
    assert!(err.message.to_string().contains("agy"));
    assert!(agy::parse_blob(b"not json").is_err());
    assert!(
        agy::parse_blob(b"{}").is_err(),
        "no token at all is an error, not 'logged out'"
    );
    let w = agy::windows(&json!({
        "groups":[{"displayName":"Claude and GPT models","buckets":[
            {"bucketId":"g-pro","displayName":"Weekly Limit Remaining","remainingFraction":0.25,"resetTime":"2026-10-12T10:00:00Z"},
            {"bucketId":"g-off","displayName":"Off","remainingFraction":1.0,"disabled":true}]}],
        "buckets":[{"bucketId":"flash","displayName":"Flash","remainingFraction":0.9}]}));
    assert_eq!(w.len(), 2);
    assert_eq!(w[0]["label"], "Claude·GPT-OSS · 7일");
    assert_eq!(w[0]["utilization"], 75.0);
    assert_eq!(w[0]["windowMinutes"], 10080);
    assert_eq!(w[0]["cycleEnd"], w[0]["resetsAt"]);
    assert!(w[1]["windowMinutes"].is_null() && w[1]["cycleEnd"].is_null());
    assert_eq!(w[1]["id"], "flash");
}

#[test]
fn quota_periods_require_provider_evidence_and_valid_absolute_resets() {
    let rows = agy::windows(&json!({"buckets":[
        {"bucketId":"gemini-5h","remainingFraction":0.1,"resetTime":1767268800},
        {"bucketId":"3p-weekly","remainingFraction":0.8,"resetTime":"soon"},
        {"bucketId":"special","remainingFraction":0.9,"displayName":"Model 5h"},
        {"bucketId":"gemini-weekly","remainingFraction":0.2,"displayName":"Five Hour Limit Remaining"}]}));
    assert_eq!(rows[0]["windowMinutes"], 300);
    assert_eq!(rows[0]["cycleEnd"], "2026-01-01T12:00:00.000Z");
    assert_eq!(rows[1]["windowMinutes"], 10080);
    assert!(rows[1]["cycleEnd"].is_null() && rows[1]["resetsAt"].is_null());
    assert!(rows[2]["windowMinutes"].is_null() && rows[3]["windowMinutes"].is_null());
    let row = agy::usage_windows("Gemini Models\tWeekly Limit Remaining\t20%\tunknown").remove(0);
    assert!(row["cycleEnd"].is_null() && row["resetsAt"].is_null());

    let rows = claude_windows(&json!({"limits":[
        {"kind":"weekly_all","group":"custom","percent":17,"resets_at":1767268800000_i64},
        {"kind":"unlabeled","percent":20,"resets_at":"tomorrow"}]}));
    assert_eq!(rows[0]["windowMinutes"], 10080);
    assert_eq!(rows[0]["resetsAt"], rows[0]["cycleEnd"]);
    assert_eq!(rows[0]["cycleEnd"], "2026-01-01T12:00:00.000Z");
    assert!(
        rows[1]["resetsAt"].is_null() && rows[1]["cycleEnd"].is_null() && rows[1]["windowMinutes"].is_null()
    );
}

#[test]
fn agy_usage_command_output_parses() {
    let out = "Gemini Models\tWeekly Limit Remaining\t79%\t2026-10-31T06:18:36Z\n\
               Gemini Models\tFive Hour Limit Remaining\t98%\t2026-10-27T12:44:05Z\n\
               Claude and GPT models\tWeekly Limit Remaining\t0%\t2026-10-28T10:43:16Z\n\
               Claude and GPT models\tFive Hour Limit Remaining\tdisabled\t\n\
               some banner line\n";
    let w = agy::usage_windows(out);
    assert_eq!(w.len(), 3, "disabled and non-table lines are skipped");
    assert_eq!(
        w[0]["id"], "gemini-weekly",
        "same ids as the quota summary buckets"
    );
    assert_eq!(w[0]["label"], "Gemini · 7일");
    assert!((w[0]["utilization"].as_f64().unwrap() - 21.0).abs() < 1e-9);
    assert_eq!(w[0]["resetsAt"], "2026-10-31T06:18:36Z");
    assert_eq!(w[1]["id"], "gemini-5h");
    assert_eq!(w[1]["label"], "Gemini · 5시간");
    assert_eq!(w[2]["id"], "3p-weekly");
    assert_eq!(w[2]["label"], "Claude·GPT-OSS · 7일");
    assert_eq!(w[2]["utilization"], 100.0);
    assert_eq!(
        (w[0]["windowMinutes"].as_i64(), w[1]["windowMinutes"].as_i64()),
        (Some(10080), Some(300))
    );
    assert_eq!(w[0]["cycleEnd"], w[0]["resetsAt"]);
    assert!(agy::usage_windows("").is_empty());
    assert!(agy::usage_windows(&format!("{out}Gemini Models\tFive Hour Limit Remaining\tbad%\n")).is_empty());
    let colored =
        agy::usage_windows("\u{feff}Gemini Models\tWeekly Limit Remaining\t\x1b[32m3,5%\x1b[0m\t\n");
    assert_eq!(colored[0]["utilization"], 96.5);
}

#[test]
fn http_errors_are_classified() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    fs::write(cfg.codex[0].join("auth.json"), codex_auth("c@x.com", "acct", "T")).unwrap();
    for (code, expected, retryable) in [
        (401, "auth", false),
        (403, "forbidden", false),
        (429, "rate_limited", true),
        (503, "server", true),
    ] {
        let mut b = Backend::new(cfg.clone(), mock(move |_| status(code)));
        let snap = b.refresh_now(true);
        let err = &provider(&snap, "codex")["error"];
        assert!(
            !err.to_string().contains("nope"),
            "upstream error text is private"
        );
        assert_eq!(err["code"], expected, "HTTP {code}");
        assert_eq!(err["retryable"], retryable);
    }
    let mut b = Backend::new(cfg.clone(), mock(|_| Err(Failure::Timeout)));
    assert_eq!(
        provider(&b.refresh_now(true), "codex")["error"]["code"],
        "timeout"
    );
    let mut b = Backend::new(cfg.clone(), mock(|_| ok(json!({"unexpected": true}))));
    assert_eq!(provider(&b.refresh_now(true), "codex")["error"]["code"], "schema");
}

#[test]
fn saved_account_check_publishes_progress_and_updates_active_quota() {
    let tmp = tempfile::tempdir().unwrap();
    let mut cfg = config(tmp.path());
    cfg.codex.truncate(1);
    let home = &cfg.codex[0];
    let store = Store::new(&cfg.data);
    for (email, id) in [("first@example.invalid", "a"), ("second@example.invalid", "b")] {
        fs::write(home.join("auth.json"), codex_auth(email, id, "synthetic")).unwrap();
        save_current(&cfg, &store, Provider::Codex);
    }
    let http = codex_only(71.4);
    let mut backend = Backend::new(cfg.clone(), http.clone());
    backend.saving = true;
    let (job, ticket) = backend.begin_current_saved_check(Provider::Codex).unwrap();
    assert!(backend.begin_current_saved_check(Provider::Codex).is_none());
    assert_eq!(
        provider(&backend.snapshot(), "codex")["checkingSavedAccounts"],
        true
    );
    let result = token_usage_lib::live::fetch_guarded(http.as_ref(), &cfg, &job, cfg.clock.now_ms());
    assert!(backend.finish(ticket, result).is_none());
    let snap = backend.snapshot();
    let codex = provider(&snap, "codex");
    assert_eq!(codex["checkingSavedAccounts"], false);
    assert_eq!(http.calls.lock().unwrap().len(), 1);
    let accounts = codex["accounts"].as_array().unwrap();
    assert_eq!(accounts.len(), 2);
    let current = accounts.iter().find(|a| a["current"] == true).unwrap();
    assert_eq!(current["windows"][0]["utilization"], 71.4);
    let inactive = accounts.iter().find(|a| a["current"] == false).unwrap();
    assert!(inactive["windows"].as_array().unwrap().is_empty());
}

// ---------- R-01 consistent reads ----------

#[test]
fn custom_dot_claude_uses_its_own_profile_even_when_it_is_absent() {
    let tmp = tempfile::tempdir().unwrap();
    let mut cfg = config(tmp.path());
    let home = cfg.claude[0].clone();
    let sibling = home.parent().unwrap().join(".claude.json");
    fs::write(&sibling, "unrelated").unwrap();
    assert_eq!(cfg.claude_profile(&home), home.join(".claude.json"));
    claude_login(&home, "a@x", "a", "A");
    let store = Store::new(&cfg.data);
    save_current(&cfg, &store, Provider::Claude);
    fs::remove_file(home.join(".credentials.json")).unwrap();
    fs::remove_file(home.join(".claude.json")).unwrap();
    store.switch(&cfg, Provider::Claude, "a:org", None).unwrap();
    assert_eq!(fs::read_to_string(&sibling).unwrap(), "unrelated");
    cfg.default_claude_home = Some(home.clone());
    assert_eq!(cfg.claude_profile(&home), sibling);
}

#[test]
fn a_saved_account_never_gets_another_accounts_token() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    let home = &cfg.codex[0];
    fs::write(home.join("auth.json"), codex_auth("a@x.com", "acct-a", "TOKEN-A")).unwrap();
    let login_a = active_login(&cfg, Provider::Codex, None).unwrap().unwrap();
    // The CLI logs in as B right after we identified A.
    fs::write(home.join("auth.json"), codex_auth("b@x.com", "acct-b", "TOKEN-B")).unwrap();
    let store = Store::new(&cfg.data);
    store.capture(&login_a).unwrap();
    let saved = store.get(Provider::Codex, "acct-a:a@x.com").unwrap();
    assert!(saved.files["auth.json"].contains("TOKEN-A"));
    assert!(!saved.files["auth.json"].contains("TOKEN-B"));
}

#[test]
fn unreadable_current_login_stops_a_switch_and_keeps_everything() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    let home = &cfg.codex[0];
    let store = Store::new(&cfg.data);
    fs::write(home.join("auth.json"), codex_auth("a@x.com", "acct-a", "A1")).unwrap();
    save_current(&cfg, &store, Provider::Codex);
    // B is half-written: corrupt, not absent.
    let broken = "{\"tokens\": {\"access_token\": \"B-PART";
    fs::write(home.join("auth.json"), broken).unwrap();
    assert!(
        active_login(&cfg, Provider::Codex, None).is_err(),
        "corrupt is an error, not 'logged out'"
    );
    let before = walk(&cfg.data).len();
    let err = store
        .switch(&cfg, Provider::Codex, "acct-a:a@x.com", None)
        .unwrap_err();
    assert!(!err.recovery_needed);
    assert_eq!(fs::read_to_string(home.join("auth.json")).unwrap(), broken);
    assert_eq!(walk(&cfg.data).len(), before);
}

#[test]
fn r1_03_switch_checks_final_bytes_before_writing() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    let store = Store::new(&cfg.data);
    let path = cfg.codex[0].join("auth.json");
    let key = "a:a@x";
    let dest = cfg
        .data
        .join("accounts/codex")
        .join(format!("{}.json", &token_usage_lib::accounts::sha(key)[..24]));
    fs::create_dir_all(dest.parent().unwrap()).unwrap();
    let limit = 4 * 1024 * 1024;
    let before = codex_auth("b@x", "b", "B");
    for size in [limit + 1, limit] {
        let mut target = codex_auth("a@x", "a", "A");
        target.extend(std::iter::repeat_n(' ', size - target.len()));
        let snap = json!({"key":key, "savedAt":"2026-01-01T00:00:00Z", "fingerprint":"f", "files":{"auth.json":target}});
        fs::write(&dest, snap.to_string()).unwrap();
        fs::write(&path, &before).unwrap();
        let result = store.switch(&cfg, Provider::Codex, key, None);
        if size > limit {
            assert!(!result.unwrap_err().recovery_needed);
            assert_eq!(fs::read_to_string(&path).unwrap(), before);
            assert!(!cfg.data.join("recovery").exists());
        } else {
            result.unwrap();
            assert_eq!(fs::metadata(&path).unwrap().len(), size as u64);
        }
    }
}

#[test]
fn r1_03_reformatted_claude_profile_over_limit_preserves_both_files() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    let home = &cfg.claude[0];
    let store = Store::new(&cfg.data);
    claude_login(home, "a@x", "a", "A");
    save_current(&cfg, &store, Provider::Claude);
    // Signed out, with unrelated CLI settings just below the read cap in compact form.
    let creds = home.join(".credentials.json");
    fs::remove_file(&creds).unwrap();
    let profile = cfg.claude_profile(home);
    let original = json!({"padding":"x".repeat(32 * 1024 * 1024 - 32)}).to_string();
    fs::write(&profile, &original).unwrap();
    assert!(
        !store
            .switch(&cfg, Provider::Claude, "a:org", None)
            .unwrap_err()
            .recovery_needed
    );
    assert_eq!(fs::metadata(&profile).unwrap().len(), original.len() as u64);
    assert!(fs::read(&profile).unwrap() == original.as_bytes());
    assert!(!creds.exists() && !cfg.data.join("recovery").exists());
}

#[test]
fn oversized_credential_is_rejected_before_parsing_or_replacement() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    let path = cfg.codex[0].join("auth.json");
    let file = fs::File::create(&path).unwrap();
    file.set_len(4 * 1024 * 1024 + 1).unwrap();
    drop(file);
    let error = active_login(&cfg, Provider::Codex, None).err().unwrap();
    assert!(error.at(Locale::Ko).contains("크기"));
    assert_eq!(fs::metadata(path).unwrap().len(), 4 * 1024 * 1024 + 1);
}

#[test]
fn a_missing_login_can_be_restored_from_a_saved_account() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    let home = &cfg.codex[0];
    let store = Store::new(&cfg.data);
    fs::write(home.join("auth.json"), codex_auth("a@x.com", "acct-a", "A1")).unwrap();
    save_current(&cfg, &store, Provider::Codex);
    fs::remove_file(home.join("auth.json")).unwrap(); // logged out
    store
        .switch(&cfg, Provider::Codex, "acct-a:a@x.com", None)
        .unwrap();
    assert!(fs::read_to_string(home.join("auth.json")).unwrap().contains("A1"));
}

#[test]
fn active_login_is_the_most_recently_written_home() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    fs::write(
        cfg.codex[0].join("auth.json"),
        codex_auth("old@x.com", "acct-old", "S1"),
    )
    .unwrap();
    sleep(Duration::from_millis(30));
    fs::write(
        cfg.codex[1].join("auth.json"),
        codex_auth("new@x.com", "acct-new", "S2"),
    )
    .unwrap();
    let login = active_login(&cfg, Provider::Codex, None).unwrap().unwrap();
    assert_eq!(login.email.as_deref(), Some("new@x.com"));
    assert_eq!(login.home, cfg.codex[1]);
}

// ---------- R-02 switch validation and recovery ----------

#[test]
fn switching_round_trip_keeps_refreshed_tokens() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    let home = &cfg.codex[0];
    let store = Store::new(&cfg.data);
    fs::write(home.join("auth.json"), codex_auth("a@x.com", "acct-a", "A1")).unwrap();
    save_current(&cfg, &store, Provider::Codex);
    fs::write(home.join("auth.json"), codex_auth("b@x.com", "acct-b", "B1")).unwrap();
    save_current(&cfg, &store, Provider::Codex);
    // The CLI refreshes B's tokens in place, then the user switches to A and back.
    fs::write(home.join("auth.json"), codex_auth("b@x.com", "acct-b", "B2")).unwrap();
    store
        .switch(&cfg, Provider::Codex, "acct-a:a@x.com", None)
        .unwrap();
    assert!(fs::read_to_string(home.join("auth.json")).unwrap().contains("A1"));
    store
        .switch(&cfg, Provider::Codex, "acct-b:b@x.com", None)
        .unwrap();
    assert!(fs::read_to_string(home.join("auth.json")).unwrap().contains("B2"));
    assert!(store.switch(&cfg, Provider::Codex, "missing", None).is_err());
}

#[cfg(windows)]
#[test]
fn switching_preserves_a_file_specific_protected_dacl() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    let path = cfg.codex[0].join("auth.json");
    let store = Store::new(&cfg.data);
    fs::write(&path, codex_auth("a@x", "a", "A")).unwrap();
    save_current(&cfg, &store, Provider::Codex);
    fs::write(&path, codex_auth("b@x", "b", "B")).unwrap();
    assert!(std::process::Command::new("icacls.exe")
        .arg(&path)
        .arg("/inheritance:d")
        .output()
        .unwrap()
        .status
        .success());
    // Built-in Guests has a stable SID, independent of the Windows display language.
    let deny = std::process::Command::new("icacls.exe")
        .arg(&path)
        .arg("/deny")
        .arg("*S-1-5-32-546:W")
        .output()
        .unwrap();
    assert!(deny.status.success(), "{}", String::from_utf8_lossy(&deny.stderr));
    let dacl = || {
        let acl = tmp.path().join("fixture-acl.txt");
        assert!(std::process::Command::new("icacls.exe")
            .arg(&path)
            .arg("/save")
            .arg(&acl)
            .output()
            .unwrap()
            .status
            .success());
        let bytes = fs::read(acl).unwrap();
        let units: Vec<_> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .copied()
            .map(u16::from_le_bytes)
            .collect();
        let text = String::from_utf16(&units).unwrap();
        let descriptor = text.lines().find(|l| l.starts_with("D:")).unwrap();
        let (control, entries) = descriptor.split_once('(').unwrap();
        // Windows can clear AI (previous auto-inheritance) when the DACL is set.
        // Compare protection, every ordered ACE, its inheritance flags and SID.
        assert!(control.contains('P') && entries.starts_with("D;"));
        (control.replace("AI", ""), entries.to_string())
    };
    let before = dacl();
    store.switch(&cfg, Provider::Codex, "a:a@x", None).unwrap();
    assert_eq!(dacl(), before);
}

#[test]
fn claude_switch_restores_profile_and_keeps_other_settings() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    let home = &cfg.claude[0];
    let store = Store::new(&cfg.data);
    claude_login(home, "a@x.com", "uuid-a", "CA");
    save_current(&cfg, &store, Provider::Claude);
    claude_login(home, "b@x.com", "uuid-b", "CB");
    save_current(&cfg, &store, Provider::Claude);
    store.switch(&cfg, Provider::Claude, "uuid-a:org", None).unwrap();
    let profile: Value = serde_json::from_slice(&fs::read(claude_config_file(home)).unwrap()).unwrap();
    assert_eq!(profile["oauthAccount"]["emailAddress"], "a@x.com");
    assert_eq!(profile["numStartups"], 3);
    assert!(fs::read_to_string(home.join(".credentials.json"))
        .unwrap()
        .contains("CA"));
    // No plaintext backup is left behind: the sealed journal held the original until done.
    assert!(!claude_config_file(home)
        .with_file_name(".claude.json.token-usage.bak")
        .exists());
    assert!(!store.recovery_pending(Provider::Claude));
    assert_eq!(
        store.list(Provider::Claude).unwrap().len(),
        2,
        "outgoing account saved on switch"
    );
}

/// Write old on-disk data directly to exercise validation independently of migration.
fn write_legacy(path: &Path, key: &str, files: Value, extra: Value) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut snap = json!({"key": key, "savedAt": "2026-10-12T00:00:00Z", "fingerprint": "f", "files": files});
    for (k, v) in extra.as_object().unwrap() {
        snap[k] = v.clone();
    }
    fs::write(path, snap.to_string()).unwrap();
}

fn plant_saved(cfg: &Config, provider: &str, key: &str, files: Value, extra: Value) {
    let path = cfg
        .data
        .join("accounts")
        .join(provider)
        .join(format!("{}.json", &token_usage_lib::accounts::sha(key)[..24]));
    write_legacy(&path, key, files, extra);
}

#[test]
fn invalid_switch_targets_are_refused_without_changes() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    let home = &cfg.codex[0];
    let store = Store::new(&cfg.data);
    // Corrupt JSON, missing token, a snapshot that is really another account, no files.
    plant_saved(
        &cfg,
        "codex",
        "acct-x:x@x.com",
        json!({"auth.json": "NOT JSON"}),
        json!({}),
    );
    plant_saved(
        &cfg,
        "codex",
        "acct-y:y@x.com",
        json!({"auth.json": "{\"tokens\": 5}"}),
        json!({}),
    );
    plant_saved(
        &cfg,
        "codex",
        "acct-z:z@x.com",
        json!({"auth.json": codex_auth("other@x.com", "acct-o", "O")}),
        json!({}),
    );
    plant_saved(&cfg, "codex", "acct-e:e@x.com", json!({}), json!({}));
    fs::write(home.join("auth.json"), codex_auth("c@x.com", "acct-c", "KEEP")).unwrap();
    for key in [
        "acct-x:x@x.com",
        "acct-y:y@x.com",
        "acct-z:z@x.com",
        "acct-e:e@x.com",
    ] {
        let err = store.switch(&cfg, Provider::Codex, key, None).unwrap_err();
        assert!(!err.recovery_needed, "{key}");
        assert!(
            fs::read_to_string(home.join("auth.json"))
                .unwrap()
                .contains("KEEP"),
            "{key}"
        );
    }
    // A Claude snapshot without its account profile would leave B's profile with A's token.
    let chome = &cfg.claude[0];
    claude_login(chome, "b@x.com", "uuid-b", "CB");
    let creds = json!({"claudeAiOauth": {"accessToken": "CA"}}).to_string();
    plant_saved(
        &cfg,
        "claude",
        "uuid-a:org",
        json!({".credentials.json": creds}),
        json!({}),
    );
    assert!(store.switch(&cfg, Provider::Claude, "uuid-a:org", None).is_err());
    assert!(fs::read_to_string(chome.join(".credentials.json"))
        .unwrap()
        .contains("CB"));
}

#[test]
fn a_failed_write_rolls_back_both_claude_files() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    let home = &cfg.claude[0];
    let store = Store::new(&cfg.data);
    claude_login(home, "a@x.com", "uuid-a", "CA");
    save_current(&cfg, &store, Provider::Claude);
    claude_login(home, "b@x.com", "uuid-b", "CB");
    save_current(&cfg, &store, Provider::Claude);
    let profile_before = fs::read(claude_config_file(home)).unwrap();
    // The credentials file cannot be replaced (locked / read-only).
    let creds = home.join(".credentials.json");
    let mut perms = fs::metadata(&creds).unwrap().permissions();
    perms.set_readonly(true);
    fs::set_permissions(&creds, perms.clone()).unwrap();
    let err = store
        .switch(&cfg, Provider::Claude, "uuid-a:org", None)
        .unwrap_err();
    #[allow(clippy::permissions_set_readonly_false)]
    perms.set_readonly(false);
    fs::set_permissions(&creds, perms).unwrap();
    assert!(!err.recovery_needed, "{}", err.message);
    assert!(
        err.message.at(Locale::Ko).contains("되돌렸습니다"),
        "{}",
        err.message
    );
    assert_eq!(fs::read(claude_config_file(home)).unwrap(), profile_before);
    assert!(fs::read_to_string(&creds).unwrap().contains("CB"));
    assert!(!store.recovery_pending(Provider::Claude));
}

#[test]
fn a_switch_interrupted_by_a_crash_is_recovered_on_next_start() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    let home = &cfg.claude[0];
    let store = Store::new(&cfg.data);
    claude_login(home, "a@x.com", "uuid-a", "CA");
    save_current(&cfg, &store, Provider::Claude);
    claude_login(home, "b@x.com", "uuid-b", "SECRET-B-SENTINEL");
    save_current(&cfg, &store, Provider::Claude);
    let profile_before = fs::read(claude_config_file(home)).unwrap();
    let creds_before = fs::read(home.join(".credentials.json")).unwrap();
    // Dies after the profile was replaced, before the token was.
    assert!(
        store
            .switch_and_crash(&cfg, Provider::Claude, "uuid-a:org")
            .unwrap_err()
            .recovery_needed
    );
    assert!(store.recovery_pending(Provider::Claude));
    let journal = fs::read_to_string(cfg.data.join("recovery/claude.json")).unwrap();
    assert!(
        !journal.contains("SECRET-B-SENTINEL") && !journal.contains("b@x.com"),
        "recovery data is sealed"
    );
    // Next start.
    let mut backend = Backend::new(cfg.clone(), offline());
    backend.recover_interrupted();
    assert_eq!(fs::read(claude_config_file(home)).unwrap(), profile_before);
    assert_eq!(fs::read(home.join(".credentials.json")).unwrap(), creds_before);
    assert!(!store.recovery_pending(Provider::Claude));
    assert_eq!(backend.snapshot()["notices"][0]["level"], "info");
}

#[cfg(windows)]
#[test]
fn agy_checks_running_at_write_and_restores_original_credential_metadata() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static CHECKS: AtomicUsize = AtomicUsize::new(0);
    let tmp = tempfile::tempdir().unwrap();
    let mut cfg = config(tmp.path());
    struct Cleanup(String);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = agy::delete_blob(&self.0);
        }
    }
    assert!(agy::read_blob(&cfg.agy_target).unwrap().is_none());
    let _cleanup = Cleanup(cfg.agy_target.clone());
    let store = Store::new(&cfg.data);
    let make = |name| json!({"email":name,"access_token":name}).to_string();
    let metadata = |name: &str| agy::CredentialMetadata {
        persist: 1,
        user: Some(name.encode_utf16().collect()),
        comment: Some("fixture".encode_utf16().collect()),
        attributes: vec![agy::CredentialAttribute {
            keyword: "fixture-key".encode_utf16().collect(),
            flags: 0,
            value: vec![1, 2, 3],
        }],
        ..Default::default()
    };
    agy::write_credential(&cfg.agy_target, make("a@x").as_bytes(), &metadata("first")).unwrap();
    save_current(&cfg, &store, Provider::Agy);
    agy::write_credential(&cfg.agy_target, make("b@x").as_bytes(), &metadata("second")).unwrap();
    save_current(&cfg, &store, Provider::Agy);
    cfg.agy_running = || Ok(CHECKS.fetch_add(1, Ordering::SeqCst) > 0);
    assert!(store.switch(&cfg, Provider::Agy, "email:a@x", None).is_err());
    assert_eq!(
        agy::read_blob(&cfg.agy_target).unwrap().unwrap(),
        make("b@x").as_bytes()
    );
    cfg.agy_running = || Ok(false);
    assert!(
        store
            .switch_and_crash(&cfg, Provider::Agy, "email:a@x")
            .unwrap_err()
            .recovery_needed
    );
    assert!(agy::read_credential(&cfg.agy_target).unwrap().unwrap().metadata == metadata("first"));
    cfg.agy_running = || Err("fixture enumeration failure".into());
    assert!(store.recover(&cfg, Provider::Agy).is_err());
    assert_eq!(
        agy::read_blob(&cfg.agy_target).unwrap().unwrap(),
        make("a@x").as_bytes()
    );
    cfg.agy_running = || Ok(false);
    store.recover(&cfg, Provider::Agy).unwrap();
    let restored = agy::read_credential(&cfg.agy_target).unwrap().unwrap();
    assert!(restored.metadata == metadata("second"));
    assert_eq!(restored.blob, make("b@x").as_bytes());
}

#[test]
fn switch_refuses_to_overwrite_a_login_it_cannot_identify() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    let home = &cfg.claude[0];
    let store = Store::new(&cfg.data);
    claude_login(home, "a@x.com", "uuid-a", "CA");
    save_current(&cfg, &store, Provider::Claude);
    fs::write(
        home.join(".credentials.json"),
        json!({"claudeAiOauth":{"accessToken":"UNSAVED"}}).to_string(),
    )
    .unwrap();
    fs::remove_file(claude_config_file(home)).unwrap();
    assert!(store.switch(&cfg, Provider::Claude, "uuid-a:org", None).is_err());
    assert!(fs::read_to_string(home.join(".credentials.json"))
        .unwrap()
        .contains("UNSAVED"));
}

// ---------- R-03 storage ----------

#[test]
fn saved_logins_are_sealed_and_saving_is_opt_in() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    fs::write(
        cfg.codex[0].join("auth.json"),
        codex_auth("a@x.com", "acct-a", "PLAINTEXT-SENTINEL"),
    )
    .unwrap();
    let mut backend = Backend::new(cfg.clone(), offline());
    backend.snapshot();
    assert!(
        !cfg.data.join("accounts").exists(),
        "off by default: nothing written"
    );
    backend.saving = true;
    backend.snapshot();
    let files = walk(&cfg.data.join("accounts"));
    assert_eq!(files.len(), 1);
    let raw = fs::read_to_string(&files[0]).unwrap();
    assert!(!raw.contains("PLAINTEXT-SENTINEL"));
    assert!(raw.contains("\"sealed\""));
    backend.clear_accounts().unwrap();
    assert!(!cfg.data.join("accounts").exists());
    backend.saving = false;
    backend.snapshot();
    assert!(!cfg.data.join("accounts").exists(), "off again: not recreated");
}

#[cfg(windows)]
#[test]
fn off_retries_local_and_roaming_leftovers_without_migrating_either() {
    use std::os::windows::fs::OpenOptionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    let old = tmp.path().join("roaming");
    let dir = old.join("accounts/codex");
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("old.json");
    fs::write(&path, "legacy fixture").unwrap();
    fs::write(cfg.codex[0].join("auth.json"), codex_auth("a@x", "a", "A")).unwrap();
    save_current(&cfg, &Store::new(&cfg.data), Provider::Codex);
    let lock = fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(&path)
        .unwrap();
    let mut b = Backend::new(cfg.clone(), offline());
    b.initialize_saving(&old, Some(false), None);
    assert_eq!(b.snapshot()["accountSavingLeftover"], 2);
    assert!(b.clear_accounts().is_err());
    let state = b.snapshot();
    assert_eq!(state["accountSaving"], false);
    assert_eq!(state["accountSavingLeftover"], 1);
    assert!(!cfg.data.join("accounts").exists());
    drop(lock);
    b.clear_accounts().unwrap();
    assert_eq!(b.snapshot()["accountSavingLeftover"], 0);
    let mut restarted = Backend::new(cfg.clone(), offline());
    restarted.initialize_saving(&old, Some(false), None);
    assert_eq!(restarted.snapshot()["accountSavingLeftover"], 0);
    assert!(!path.exists() && !cfg.data.join("accounts").exists());
}

#[test]
fn storage_enumeration_errors_are_visible_and_never_counted_as_zero() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    let dir = cfg.data.join("accounts");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("codex"), "not a directory").unwrap();
    let mut backend = Backend::new(cfg.clone(), offline());
    let snapshot = backend.snapshot();
    assert!(provider(&snapshot, "codex")["storageError"].is_string());
    assert!(snapshot["accountSavingLeftover"].is_null());
    assert!(Store::new(&cfg.data).count().is_err());
}

#[cfg(windows)]
#[test]
fn r1_01_migration_preserves_directory_aliases_and_hard_links() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    let store = Store::new(&cfg.data);
    fs::write(cfg.codex[0].join("auth.json"), codex_auth("a@x", "a", "A")).unwrap();
    save_current(&cfg, &store, Provider::Codex);
    let path = walk(&cfg.data.join("accounts")).pop().unwrap();
    let bytes = fs::read(&path).unwrap();
    assert_eq!(store.migrate(&tmp.path().join("DATA")).failed, 0);
    assert_eq!(fs::read(&path).ok().as_ref(), Some(&bytes));
    let old = tmp.path().join("roaming");
    let alias = old.join("accounts/codex/saved.json");
    fs::create_dir_all(alias.parent().unwrap()).unwrap();
    fs::hard_link(&path, &alias).unwrap();
    assert_eq!(store.migrate(&old).failed, 1);
    assert_eq!(fs::read(&alias).unwrap(), bytes);
    assert_eq!(fs::read(&path).unwrap(), bytes);
}

#[test]
fn dismissing_one_notice_preserves_later_notices() {
    let tmp = tempfile::tempdir().unwrap();
    let mut backend = Backend::new(config(tmp.path()), offline());
    let old = tmp.path().join("old");
    let accounts = old.join("accounts/codex");
    fs::create_dir_all(&accounts).unwrap();
    fs::write(accounts.join("bad.json"), "{").unwrap();
    backend.migrate(&old);
    let id = backend.snapshot()["notices"][0]["id"].as_u64().unwrap();
    backend.initialize_saving(&old, Some(false), Some(&"fixture settings error".into()));
    backend.dismiss_notices(Some(&[id]));
    let snap = backend.snapshot();
    let remaining = snap["notices"].as_array().unwrap();
    assert_eq!(remaining.len(), 1);
    let second_id = remaining[0]["id"].as_u64().unwrap();
    assert_ne!(second_id, id);
    assert_eq!(remaining[0]["message"], "fixture settings error");
    backend.dismiss_notices(Some(&[second_id]));
    assert!(backend.snapshot()["notices"].as_array().unwrap().is_empty());
}

#[test]
fn language_change_republishes_existing_notices_and_saved_quota_without_rewriting_history() {
    use token_usage_lib::i18n::Message;
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    let store = Store::new(&cfg.data);
    fs::write(cfg.codex[0].join("auth.json"), codex_auth("a@x", "a", "A")).unwrap();
    save_current(&cfg, &store, Provider::Codex);
    let legacy = json!({"id":"primary","label":"5시간","windowMinutes":300,"utilization":15});
    store
        .record_success(
            Provider::Codex,
            "a:a@x",
            std::slice::from_ref(&legacy),
            &iso(now_ms()),
        )
        .unwrap();
    let mut backend = Backend::new(cfg, offline());
    backend.set_tray_error(Some(Message::recovery_failed("Codex", Text::DamagedRecovery)));
    let notice_id = backend.snapshot()["notices"][0]["id"].clone();
    for locale in [Locale::En, Locale::Ko, Locale::Zh, Locale::Ja] {
        let state = with_locale(locale, || backend.snapshot());
        let notice = &state["notices"][0];
        assert_eq!(notice["id"], notice_id);
        assert!(notice["message"]
            .as_str()
            .unwrap()
            .contains(Text::DamagedRecovery.at(locale)));
        let p = provider(&state, "codex");
        for window in [&p["windows"][0], &p["accounts"][0]["windows"][0]] {
            assert_eq!(window["label"], Text::FiveHours.at(locale));
            assert_eq!(window["id"], "primary");
        }
    }
    assert_eq!(store.get(Provider::Codex, "a:a@x").unwrap().windows, vec![legacy]);
}

#[test]
fn selected_notice_ids_survive_reordered_tray_and_autostart_publications() {
    let tmp = tempfile::tempdir().unwrap();
    let mut backend = Backend::new(config(tmp.path()), offline());
    backend.set_tray_error(Some("one".into()));
    backend.update_autostart_error(Some("read".into()));
    let first = backend.snapshot();
    let tray = first["notices"][0]["id"].as_u64().unwrap();
    let read = first["notices"][1]["id"].as_u64().unwrap();

    backend.set_tray_error(Some("two".into()));
    backend.dismiss_notices(Some(&[tray, read]));
    backend.update_autostart_error(Some("read".into()));
    let next = backend.snapshot();
    assert!(next["revision"].as_u64() > first["revision"].as_u64());
    let notices = next["notices"].as_array().unwrap();
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0]["message"], "two");
    assert_ne!(notices[0]["id"], tray);

    backend.set_tray_error(None);
    backend.update_autostart_error(None);
    backend.update_autostart_error(Some("read".into()));
    let again = backend.snapshot();
    assert_ne!(again["notices"][0]["id"], read);
    backend.dismiss_notices(None);
    assert!(backend.snapshot()["notices"].as_array().unwrap().is_empty());
}

#[test]
fn migration_keeps_the_newer_copy_and_is_repeatable() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    let store = Store::new(&cfg.data);
    fs::write(
        cfg.codex[0].join("auth.json"),
        codex_auth("a@x.com", "acct-a", "NEW-TOKEN"),
    )
    .unwrap();
    save_current(&cfg, &store, Provider::Codex);
    let old = tmp.path().join("roaming");
    let legacy = old.join("accounts/codex/old.json");
    fs::create_dir_all(legacy.parent().unwrap()).unwrap();
    fs::write(&legacy, json!({"key":"acct-a:a@x.com","savedAt":"2020-01-01T00:00:00Z","fingerprint":"f","files":{"auth.json":codex_auth("a@x.com", "acct-a", "OLD-TOKEN")}}).to_string()).unwrap();
    let first = store.migrate(&old);
    assert_eq!(first.kept_newer, 1);
    assert!(store.get(Provider::Codex, "acct-a:a@x.com").unwrap().files["auth.json"].contains("NEW-TOKEN"));
    assert!(!legacy.exists());
    let second = store.migrate(&old);
    assert_eq!((second.moved, second.kept_newer, second.failed), (0, 0, 0));
    assert!(store.get(Provider::Codex, "acct-a:a@x.com").unwrap().files["auth.json"].contains("NEW-TOKEN"));
}

#[test]
fn r1_02_migration_requires_usable_credentials_in_the_chosen_copy() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    let local = cfg.data.join("accounts/codex");
    let old = tmp.path().join("roaming");
    let roaming = old.join("accounts/codex/incoming.json");
    fs::create_dir_all(&local).unwrap();
    fs::create_dir_all(roaming.parent().unwrap()).unwrap();
    let key = "a:a@x";
    let dest = local.join(format!("{}.json", &token_usage_lib::accounts::sha(key)[..24]));
    let incoming = json!({"key":key, "savedAt":"2025-01-01T00:00:00Z", "fingerprint":"f", "files":{"auth.json":codex_auth("a@x","a","A")}}).to_string();
    for auth in ["invalid".to_string(), codex_auth("b@x", "b", "B")] {
        let bad = json!({"key":key, "savedAt":"2026-01-01T00:00:00Z", "fingerprint":"f", "files":{"auth.json":auth}}).to_string();
        fs::write(&roaming, &incoming).unwrap();
        fs::write(&dest, &bad).unwrap();
        assert!(Store::new(&cfg.data).migrate(&old).failed > 0);
        assert_eq!(fs::read_to_string(&roaming).unwrap(), incoming);
        assert_eq!(fs::read_to_string(&dest).unwrap(), bad);
    }
}

#[test]
fn migration_compares_instants_and_keeps_ambiguous_or_unreadable_copies() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    let store = Store::new(&cfg.data);
    fs::write(cfg.codex[0].join("auth.json"), codex_auth("a@x", "a", "NEW")).unwrap();
    save_current(&cfg, &store, Provider::Codex);
    let dest = walk(&cfg.data.join("accounts")).pop().unwrap();
    let mut new: Value = serde_json::from_slice(&fs::read(&dest).unwrap()).unwrap();
    new["savedAt"] = json!("2026-01-01T00:00:00.500Z");
    fs::write(&dest, new.to_string()).unwrap();
    let alias = dest.with_file_name("restored.json");
    let mut old = json!({"key":"a:a@x","savedAt":"2026-01-01T09:00:00+09:00","fingerprint":"old","files":{"auth.json":codex_auth("a@x", "a", "OLD")}});
    fs::write(&alias, old.to_string()).unwrap();
    assert_eq!(store.migrate(&cfg.data).kept_newer, 1);
    assert!(!alias.exists());
    assert!(store.get(Provider::Codex, "a:a@x").unwrap().files["auth.json"].contains("NEW"));
    old["savedAt"] = json!("unknown");
    fs::write(&alias, old.to_string()).unwrap();
    assert_eq!(store.migrate(&cfg.data).failed, 1);
    assert!(alias.exists());
    old["files"]["auth.json"] = json!("unreadable");
    old["savedAt"] = json!("2027-01-01T00:00:00Z");
    fs::write(&alias, old.to_string()).unwrap();
    assert_eq!(
        store.migrate(&cfg.data).failed,
        1,
        "a newer timestamp cannot validate malformed credentials"
    );
    assert!(store.get(Provider::Codex, "a:a@x").unwrap().files["auth.json"].contains("NEW"));
    fs::write(&dest, "unreadable").unwrap();
    assert_eq!(store.migrate(&cfg.data).failed, 1);
    assert_eq!(fs::read_to_string(&dest).unwrap(), "unreadable");
    assert_eq!(fs::read_to_string(&alias).unwrap(), old.to_string());
}

#[test]
fn r1_06_migration_keeps_newest_history_for_identical_credentials() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    let store = Store::new(&cfg.data);
    fs::write(cfg.codex[0].join("auth.json"), codex_auth("a@x", "a", "A")).unwrap();
    save_current(&cfg, &store, Provider::Codex);
    let dest = walk(&cfg.data.join("accounts")).pop().unwrap();
    let old = tmp.path().join("roaming");
    let alias = old.join("accounts/codex/old.json");
    fs::create_dir_all(alias.parent().unwrap()).unwrap();
    store
        .record_success(
            Provider::Codex,
            "a:a@x",
            &[json!({"id":"old"})],
            "2026-01-02T00:00:00Z",
        )
        .unwrap();
    let mut newer: Value = serde_json::from_slice(&fs::read(&dest).unwrap()).unwrap();
    newer["checkedAt"] = json!("2026-01-03T00:00:00Z");
    newer["windows"] = json!([{"id":"new"}]);
    fs::write(&alias, newer.to_string()).unwrap();
    assert_eq!(store.migrate(&old).failed, 0);
    let saved = store.get(Provider::Codex, "a:a@x").unwrap();
    assert_eq!(saved.windows, vec![json!({"id":"new"})]);
    assert_eq!(saved.checked_at.as_deref(), Some("2026-01-03T00:00:00Z"));
    assert!(!alias.exists());
    fs::create_dir_all(alias.parent().unwrap()).unwrap();
    for at in ["2026-01-03T09:00:00+09:00", "unknown"] {
        newer["checkedAt"] = json!(at);
        newer["windows"] = json!([{"id":"conflict"}]);
        let original = fs::read(&dest).unwrap();
        fs::write(&alias, newer.to_string()).unwrap();
        assert!(store.migrate(&old).failed > 0);
        assert_eq!(fs::read(&dest).unwrap(), original);
        assert_eq!(fs::read_to_string(&alias).unwrap(), newer.to_string());
    }
}

#[test]
fn a_future_snapshot_is_never_rewritten_by_capture_history_or_migration() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    let store = Store::new(&cfg.data);
    fs::write(cfg.codex[0].join("auth.json"), codex_auth("a@x", "a", "TOKEN")).unwrap();
    save_current(&cfg, &store, Provider::Codex);
    let path = walk(&cfg.data.join("accounts")).pop().unwrap();
    let mut future: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    future["schemaVersion"] = json!(999);
    future["newField"] = json!("preserve");
    fs::write(&path, future.to_string()).unwrap();
    let login = active_login(&cfg, Provider::Codex, None).unwrap().unwrap();
    assert!(store.capture(&login).is_err());
    assert!(store
        .record_success(Provider::Codex, "a:a@x", &[], "now")
        .is_err());
    store.migrate(&cfg.data);
    assert_eq!(fs::read_to_string(&path).unwrap(), future.to_string());
}

#[test]
fn legacy_plaintext_snapshots_are_moved_and_sealed() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    let auth = codex_auth("l@x.com", "acct-l", "LEGACY-SECRET");
    let old = tmp.path().join("roaming");
    write_legacy(
        &old.join("accounts/codex/legacy.json"),
        "acct-l:l@x.com",
        json!({"auth.json": auth}),
        json!({"email": "l@x.com"}),
    );
    assert_eq!(Store::new(&cfg.data).migrate(&old).moved, 1);
    let moved = walk(&cfg.data.join("accounts"));
    assert_eq!(moved.len(), 1);
    assert!(!fs::read_to_string(&moved[0]).unwrap().contains("LEGACY-SECRET"));
    assert_eq!(
        Store::new(&cfg.data)
            .get(Provider::Codex, "acct-l:l@x.com")
            .unwrap()
            .files["auth.json"],
        auth
    );
}

#[test]
fn unreadable_saved_logins_are_listed_not_hidden() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    let dir = cfg.data.join("accounts/codex");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("0123456789abcdef01234567.json"), "garbage").unwrap();
    let mut backend = Backend::new(cfg.clone(), offline());
    let snap = backend.snapshot();
    let accounts = provider(&snap, "codex")["accounts"].as_array().unwrap().clone();
    assert_eq!(accounts.len(), 1);
    assert_eq!(accounts[0]["storageState"], "unreadable");
    backend
        .remove(Provider::Codex, accounts[0]["id"].as_str().unwrap())
        .unwrap();
    assert!(
        backend.remove(Provider::Codex, "file:../../escape").is_err(),
        "ids cannot point outside the store"
    );
}

#[test]
fn r1_05_renamed_snapshot_has_its_own_row_and_delete_target() {
    use token_usage_lib::accounts::Entry;
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    let store = Store::new(&cfg.data);
    fs::write(cfg.codex[0].join("auth.json"), codex_auth("a@x", "a", "A")).unwrap();
    save_current(&cfg, &store, Provider::Codex);
    let path = walk(&cfg.data.join("accounts")).pop().unwrap();
    let bytes = fs::read(&path).unwrap();
    let alias = path.with_file_name("renamed.json");
    fs::copy(&path, &alias).unwrap();
    let second_alias = path.with_file_name("renamed-copy.json");
    fs::copy(&path, &second_alias).unwrap();
    let mut backend = Backend::new(cfg.clone(), offline());
    backend.saving = true;
    let snap = backend.snapshot();
    let aliases: Vec<_> = provider(&snap, "codex")["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["storageState"] == "unreadable")
        .collect();
    assert_eq!(aliases.len(), 2);
    assert_ne!(
        aliases[0]["maskedId"], aliases[1]["maskedId"],
        "both deletion confirmations used the same filename prefix"
    );
    let rows = store.entries(Provider::Codex).unwrap();
    let id = rows
        .iter()
        .find_map(|e| match e {
            Entry::Unreadable { id, .. } if id.starts_with("file:renamed:") => Some(id.as_str()),
            _ => None,
        })
        .expect("the aliased file needs a distinct deletion ID");
    assert_eq!(rows.iter().filter(|e| matches!(e, Entry::Ok(_))).count(), 1);
    assert!(store.remove(Provider::Codex, id, Some("a:a@x")).is_err());
    assert!(alias.exists());
    // A different readable snapshot in the same slot needs a fresh confirmation.
    let mut edited: Value = serde_json::from_slice(&bytes).unwrap();
    edited["savedAt"] = json!("2030-01-01T00:00:00Z");
    fs::write(&alias, edited.to_string()).unwrap();
    assert!(store.remove(Provider::Codex, id, None).is_err());
    assert_eq!(fs::read_to_string(&alias).unwrap(), edited.to_string());
    fs::write(&alias, &bytes).unwrap();
    store.remove(Provider::Codex, id, None).unwrap();
    assert!(!alias.exists());
    assert_eq!(fs::read(second_alias).unwrap(), bytes);
    assert_eq!(fs::read(path).unwrap(), bytes);
}

#[test]
fn deletion_revalidates_the_listed_file_and_protects_the_active_snapshot() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    fs::write(cfg.codex[0].join("auth.json"), codex_auth("a@x", "a", "A")).unwrap();
    let store = Store::new(&cfg.data);
    save_current(&cfg, &store, Provider::Codex);
    let path = walk(&cfg.data.join("accounts")).pop().unwrap();
    let id = format!("file:{}", path.file_stem().unwrap().to_string_lossy());
    let mut b = Backend::new(cfg.clone(), offline());
    assert!(b.remove(Provider::Codex, &id).is_err());
    fs::write(&path, "locked or damaged").unwrap();
    assert!(b.remove(Provider::Codex, &id).is_err());
    assert!(path.exists());
    let alias = path.with_file_name("old backup.json");
    fs::write(&alias, "broken").unwrap();
    b.remove(Provider::Codex, "file:old backup").unwrap();
    assert!(!alias.exists());
}

// ---------- R-04 restore and targets ----------

#[test]
fn saved_accounts_stay_available_after_logout() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    fs::write(
        cfg.codex[0].join("auth.json"),
        codex_auth("a@x.com", "acct-a", "A1"),
    )
    .unwrap();
    let mut backend = Backend::new(cfg.clone(), offline());
    backend.saving = true;
    backend.snapshot();
    fs::remove_file(cfg.codex[0].join("auth.json")).unwrap();
    let snap = backend.snapshot();
    let codex = provider(&snap, "codex");
    assert_eq!(codex["authenticated"], false);
    assert_eq!(codex["authState"], "missing");
    assert_eq!(codex["accounts"].as_array().unwrap().len(), 1);
    backend.switch(Provider::Codex, "acct-a:a@x.com").unwrap();
    assert_eq!(provider(&backend.snapshot(), "codex")["authenticated"], true);
}

#[test]
fn a_pinned_home_is_the_only_one_changed() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    let (pinned, other) = (&cfg.codex[0], &cfg.codex[1]);
    fs::write(pinned.join("auth.json"), codex_auth("a@x.com", "acct-a", "A1")).unwrap();
    let mut backend = Backend::new(cfg.clone(), offline());
    backend.saving = true;
    backend
        .set_pin(Provider::Codex, Some(&token_usage_lib::paths::display(pinned)))
        .unwrap();
    backend.snapshot();
    fs::write(pinned.join("auth.json"), codex_auth("b@x.com", "acct-b", "B1")).unwrap();
    backend.snapshot();
    sleep(Duration::from_millis(30));
    // The other home is newer, but the pin wins and it is never touched.
    fs::write(other.join("auth.json"), codex_auth("o@x.com", "acct-o", "O1")).unwrap();
    let other_before = fs::read(other.join("auth.json")).unwrap();
    backend.switch(Provider::Codex, "acct-a:a@x.com").unwrap();
    assert!(fs::read_to_string(pinned.join("auth.json"))
        .unwrap()
        .contains("A1"));
    assert_eq!(fs::read(other.join("auth.json")).unwrap(), other_before);
}

#[test]
fn missing_pin_and_outdated_confirmation_never_change_another_home() {
    use token_usage_lib::accounts::ExpectedLogin;
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    let (a, b) = (&cfg.codex[0], &cfg.codex[1]);
    let mut backend = Backend::new(cfg.clone(), offline());
    backend.saving = true;
    fs::write(a.join("auth.json"), codex_auth("a@x", "a", "A")).unwrap();
    backend.snapshot();
    backend
        .set_pin(Provider::Codex, Some(&token_usage_lib::paths::display(a)))
        .unwrap();
    let expected = ExpectedLogin {
        home: Some(token_usage_lib::paths::display(a)),
        active_account_id: Some("a:a@x".into()),
    };
    let before = codex_auth("b@x", "b", "B");
    fs::write(b.join("auth.json"), &before).unwrap();
    fs::rename(a, tmp.path().join("detached")).unwrap();
    assert!(backend.switch(Provider::Codex, "a:a@x").is_err());
    assert_eq!(
        provider(&backend.snapshot(), "codex")["pinnedHome"],
        expected.home.as_deref().unwrap()
    );
    backend.set_pin(Provider::Codex, None).unwrap();
    assert!(backend
        .switch_from(Provider::Codex, "a:a@x", Some(&expected))
        .is_err());
    assert!(backend
        .remove_from(Provider::Codex, "a:a@x", Some(&expected))
        .is_err());
    assert_eq!(fs::read_to_string(b.join("auth.json")).unwrap(), before);
    assert!(!a.exists());
    let changed = ExpectedLogin {
        home: Some(token_usage_lib::paths::display(b)),
        active_account_id: None,
    };
    assert!(backend
        .switch_from(Provider::Codex, "a:a@x", Some(&changed))
        .is_err());
    assert!(Store::new(&cfg.data).get(Provider::Codex, "a:a@x").is_some());
}

#[test]
fn same_email_accounts_are_told_apart() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    let home = &cfg.claude[0];
    let mut backend = Backend::new(cfg.clone(), offline());
    backend.saving = true;
    claude_login(home, "same@x.com", "uuid-1", "T1");
    save_current(&cfg, &Store::new(&cfg.data), Provider::Claude);
    backend.snapshot();
    let mut v: Value = serde_json::from_slice(&fs::read(claude_config_file(home)).unwrap()).unwrap();
    v["oauthAccount"]["organizationUuid"] = json!("org-2");
    v["oauthAccount"]["organizationName"] = json!("Team Two");
    fs::write(claude_config_file(home), v.to_string()).unwrap();
    save_current(&cfg, &Store::new(&cfg.data), Provider::Claude);
    let snap = backend.snapshot();
    let accounts = provider(&snap, "claude")["accounts"].as_array().unwrap().clone();
    assert_eq!(accounts.len(), 2);
    assert_ne!(accounts[0]["maskedId"], accounts[1]["maskedId"]);
    assert!(accounts.iter().any(|a| a["organization"] == "Team Two"));
}

// ---------- R-06 last success and freshness ----------

#[test]
fn last_success_survives_a_failure_without_saving_logins() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    fs::write(
        cfg.codex[0].join("auth.json"),
        codex_auth("a@x.com", "acct-a", "A1"),
    )
    .unwrap();
    let fail = Arc::new(Mutex::new(false));
    let f = fail.clone();
    let mut backend = Backend::new(
        cfg.clone(),
        mock(move |r| {
            if *f.lock().unwrap() || !r.url.contains("wham") {
                Err(Failure::Network)
            } else {
                ok(codex_usage(40.0))
            }
        }),
    );
    let first = backend.refresh_now(true);
    let success_at = provider(&first, "codex")["lastSuccessAt"].clone();
    assert_eq!(provider(&first, "codex")["windows"][0]["freshness"], "fresh");
    *fail.lock().unwrap() = true;
    let after = backend.refresh_now(true);
    let codex = provider(&after, "codex");
    assert_eq!(codex["windows"][0]["utilization"], 40.0);
    assert_eq!(codex["windows"][0]["freshness"], "stale");
    assert_eq!(codex["lastSuccessAt"], success_at);
    assert_eq!(codex["error"]["code"], "network");
    assert!(!cfg.data.join("accounts").exists());
}

#[test]
fn anonymous_logins_only_keep_the_current_fingerprints_reading() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    let path = cfg.codex[0].join("auth.json");
    let mut backend = Backend::new(cfg.clone(), codex_only(42.0));
    let auth = |i| json!({"tokens":{"access_token":format!("synthetic-{i}")}}).to_string();
    for i in 0..5 {
        fs::write(&path, auth(i)).unwrap();
        assert!(provider(&backend.snapshot(), "codex")["windows"]
            .as_array()
            .unwrap()
            .is_empty());
        assert_eq!(
            provider(&backend.refresh_now(true), "codex")["windows"][0]["utilization"],
            42.0
        );
    }
    fs::write(&path, auth(0)).unwrap();
    assert!(provider(&backend.snapshot(), "codex")["windows"]
        .as_array()
        .unwrap()
        .is_empty());
}

#[test]
fn another_accounts_numbers_are_never_shown() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    let home = &cfg.codex[0];
    fs::write(home.join("auth.json"), codex_auth("a@x.com", "acct-a", "A1")).unwrap();
    let mut backend = Backend::new(cfg.clone(), codex_only(90.0));
    backend.refresh_now(true);
    fs::write(home.join("auth.json"), codex_auth("b@x.com", "acct-b", "B1")).unwrap();
    let snap = backend.snapshot();
    assert!(
        provider(&snap, "codex")["windows"].as_array().unwrap().is_empty(),
        "B has no reading yet"
    );
    assert!(provider(&snap, "codex")["lastAttemptAt"].is_null());
}

#[test]
fn success_time_moves_on_real_lookups_only() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    fs::write(
        cfg.codex[0].join("auth.json"),
        codex_auth("a@x.com", "acct-a", "A1"),
    )
    .unwrap();
    let mut backend = Backend::new(cfg.clone(), codex_only(10.0));
    let t1 = provider(&backend.refresh_now(true), "codex")["lastSuccessAt"].clone();
    sleep(Duration::from_millis(20));
    let cached = provider(&backend.refresh_now(false), "codex")["lastSuccessAt"].clone();
    assert_eq!(cached, t1, "a cached answer is not a new success");
    sleep(Duration::from_millis(20));
    let t2 = provider(&backend.refresh_now(true), "codex")["lastSuccessAt"].clone();
    assert_ne!(t2, t1, "same numbers, new success time");
}

#[test]
fn freshness_is_judged_per_window() {
    let now = at("2026-10-13T12:00:00Z");
    let five_hour = json!({"resetsAt": "2026-10-13T11:59:00Z"});
    let weekly = json!({"resetsAt": "2026-10-18T00:00:00Z"});
    let success = now - 30_000;
    assert_eq!(freshness(&five_hour, success, now, 60, false, false), "expired");
    assert_eq!(freshness(&weekly, success, now, 60, false, false), "fresh");
    assert_eq!(freshness(&weekly, success, now, 60, true, false), "stale");
    assert_eq!(freshness(&weekly, success, now, 60, false, true), "stale");
    // max(2 × interval, 120 s): older values are stale (still shown), not expired.
    assert_eq!(freshness(&weekly, now + 30_000, now, 60, false, false), "stale");
    assert_eq!(freshness(&weekly, now - 121_000, now, 60, false, false), "stale");
    assert_eq!(
        freshness(&weekly, now - 3_600_000, now, 60, false, false),
        "stale"
    );
    assert_eq!(freshness(&weekly, now - 500_000, now, 300, false, false), "fresh");
    // A later failure never makes an expired value look better.
    assert_eq!(freshness(&five_hour, success, now, 60, true, false), "expired");
    assert_eq!(
        freshness(&json!({"resetsAt": "not a date"}), success, now, 60, false, false),
        "fresh"
    );
}

// ---------- R-07 alerts ----------

fn alert_input(account: &str, used: f64, freshness: &str) -> Value {
    json!([{"provider":"claude","label":"Claude","activeAccountId":account,"account":{},
        "windows":[{"id":"five_hour","label":"5시간","utilization":used,"freshness":freshness}]}])
}

#[test]
fn alerts_are_per_account_and_only_from_fresh_values() {
    let mut m = Monitor::default();
    assert_eq!(m.check(&alert_input("A", 97.0, "fresh")).len(), 1, "A 3%");
    assert_eq!(
        m.check(&alert_input("B", 97.0, "fresh")).len(),
        1,
        "B 3% is its own alert"
    );
    assert!(m.check(&alert_input("B", 0.0, "fresh")).is_empty());
    assert!(
        m.check(&alert_input("A", 97.0, "fresh")).is_empty(),
        "B recovering does not re-arm A"
    );
    let mut fresh_start = Monitor::default();
    assert!(
        fresh_start.check(&alert_input("A", 99.0, "stale")).is_empty(),
        "old values never alert"
    );
    assert!(fresh_start.check(&alert_input("A", 99.0, "expired")).is_empty());
}

#[test]
fn new_absolute_cycle_rearms_without_an_intermediate_healthy_reading() {
    let mut monitor = Monitor::default();
    let mut sample = alert_input("a", 98.0, "fresh");
    let w = &mut sample[0]["windows"][0];
    w["cycleEnd"] = json!("2026-01-01T12:00:00Z");
    w["observedAt"] = json!("2026-01-01T11:59:00Z");
    assert_eq!(monitor.check(&sample).len(), 1);
    sample[0]["windows"][0]["observedAt"] = json!("2026-01-01T12:00:01Z");
    sample[0]["windows"][0]["cycleEnd"] = json!("2026-01-01T12:00:10Z");
    assert!(monitor.check(&sample).is_empty());
    sample[0]["windows"][0]["cycleEnd"] = json!("2026-01-01T17:00:00Z");
    sample[0]["windows"][0]["observedAt"] = json!("2026-01-01T12:00:02Z");
    let mut provisional = sample.clone();
    provisional[0]["activeAccountId"] = Value::Null;
    provisional[0]["commandSource"] = json!({"home": "fixture", "activeAccountId": "a"});
    assert!(monitor.check(&provisional).is_empty());
    let mut old = sample.clone();
    old[0]["windows"][0]["cycleEnd"] = json!("2026-01-01T12:00:00Z");
    assert!(monitor.check(&old).is_empty());
    assert_eq!(monitor.check(&sample).len(), 1);
    assert!(monitor.check(&sample).is_empty());
}

#[test]
fn extended_cycle_ignores_older_forecasts_and_rearms_once_after_the_new_boundary() {
    let mut monitor = Monitor::default();
    for (observed, end, count) in [
        (690, 720, 1),
        (705, 780, 0),
        (700, 720, 0),
        (721, 780, 0),
        (781, 840, 1),
        (782, 840, 0),
    ] {
        let mut sample = alert_input("a", 98.0, "fresh");
        let start = at("2026-01-01T00:00:00Z");
        sample[0]["windows"][0]["observedAt"] = json!(start + observed * 60_000);
        sample[0]["windows"][0]["cycleEnd"] = json!(start + end * 60_000);
        assert_eq!(monitor.check(&sample).len(), count);
    }
}

#[test]
fn alert_levels_escalate_once_and_rearm_after_recovery() {
    let mut m = Monitor::default();
    assert!(m.check(&alert_input("A", 50.0, "fresh")).is_empty());
    assert!(m.check(&alert_input("A", 79.9, "fresh")).is_empty(), "20.1% left");
    let warn = m.check(&alert_input("A", 80.0, "fresh"));
    assert!(warn[0].title.starts_with(Text::LowQuota.get()) && warn[0].body.contains("20%"));
    assert!(
        m.check(&alert_input("A", 90.0, "fresh")).is_empty(),
        "same level does not repeat"
    );
    assert!(m.check(&alert_input("A", 95.0, "fresh"))[0]
        .title
        .starts_with(Text::CriticalQuota.get()));
    assert!(m.check(&alert_input("A", 99.0, "fresh")).is_empty());
    assert!(
        m.check(&alert_input("A", 0.0, "fresh")).is_empty(),
        "recovery is silent"
    );
    assert_eq!(
        m.check(&alert_input("A", 81.0, "fresh")).len(),
        1,
        "re-armed after recovery"
    );
}

#[test]
fn failed_alerts_retry_without_resending_successful_ones() {
    let mut m = Monitor::default();
    let mut input = alert_input("A", 97.0, "fresh");
    input
        .as_array_mut()
        .unwrap()
        .push(alert_input("B", 97.0, "fresh")[0].clone());
    let mut calls = 0;
    let errors = m
        .deliver_at(&input, now_ms(), &chrono::Utc, |_| {
            calls += 1;
            if calls == 1 {
                Err("failed".into())
            } else {
                Ok(())
            }
        })
        .unwrap();
    assert_eq!(errors, ["failed"]);
    assert_eq!(m.check(&input).len(), 1);
    assert!(m.check(&input).is_empty());
}

#[test]
fn alerts_do_not_repeat_while_hovering_around_a_threshold() {
    let mut m = Monitor::default();
    assert_eq!(m.check(&alert_input("A", 80.0, "fresh")).len(), 1, "20% left");
    assert!(
        m.check(&alert_input("A", 78.0, "fresh")).is_empty(),
        "22%: not re-armed yet"
    );
    assert!(
        m.check(&alert_input("A", 80.5, "fresh")).is_empty(),
        "19.5%: no repeat"
    );
    assert!(
        m.check(&alert_input("A", 75.0, "fresh")).is_empty(),
        "25%: still within the margin"
    );
    assert!(m.check(&alert_input("A", 81.0, "fresh")).is_empty());
    assert!(
        m.check(&alert_input("A", 74.0, "fresh")).is_empty(),
        "26%: re-armed silently"
    );
    assert_eq!(
        m.check(&alert_input("A", 81.0, "fresh")).len(),
        1,
        "alerts again after re-arm"
    );
    // Critical re-arms past 5 + 5 = 10% into warn, without a new warn alert.
    assert_eq!(m.check(&alert_input("A", 96.0, "fresh")).len(), 1, "4% critical");
    assert!(
        m.check(&alert_input("A", 91.0, "fresh")).is_empty(),
        "9%: still critical"
    );
    assert!(m.check(&alert_input("A", 96.0, "fresh")).is_empty());
    assert!(
        m.check(&alert_input("A", 89.0, "fresh")).is_empty(),
        "11%: back to warn"
    );
    assert!(m.check(&alert_input("A", 96.0, "fresh"))[0]
        .title
        .starts_with(Text::CriticalQuota.get()));
}

#[test]
fn alert_body_names_the_reset_time() {
    with_locale(Locale::Ko, || {
        use chrono::FixedOffset;
        let kst = FixedOffset::east_opt(9 * 3600).unwrap();
        let now = at("2026-10-22T05:40:00Z"); // 14:40 KST
        let input = json!([{"provider":"claude","label":"Claude","activeAccountId":"A","account":{},
            "windows":[{"id":"five_hour","label":"5시간","utilization":85.0,"freshness":"fresh","resetsAt":"2026-10-22T08:10:00Z"}]}]);
        let alerts = Monitor::default().check_at(&input, now, &kst);
        assert_eq!(
            alerts[0].body,
            "5시간 남은 한도 15% · 리셋 오늘 17:10 (2시간 30분 후)"
        );
        assert_eq!(
            reset_text(at("2026-10-22T15:30:00Z"), now, &kst).unwrap(),
            "리셋 내일 00:30 (9시간 50분 후)"
        );
        assert_eq!(
            reset_text(at("2026-10-25T06:00:00Z"), now, &kst).unwrap(),
            "리셋 10월 25일 15:00 (3일 후)"
        );
        assert_eq!(
            reset_text(at("2026-10-22T05:40:30Z"), now, &kst).unwrap(),
            "리셋 오늘 14:40 (곧)"
        );
        assert_eq!(reset_text(now, now, &kst), None, "a passed reset is not shown");
    });
}

// ---------- R-08 scheduling ----------

#[test]
fn refreshes_are_coalesced_while_one_runs() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    fs::write(
        cfg.codex[0].join("auth.json"),
        codex_auth("a@x.com", "acct-a", "A1"),
    )
    .unwrap();
    let mut backend = Backend::new(cfg.clone(), codex_only(10.0));
    let (job, ticket) = backend.begin(Provider::Codex, true).unwrap();
    for _ in 0..20 {
        assert!(backend.begin(Provider::Codex, true).is_none());
    }
    let result = fetch(&backend, &cfg, &job);
    assert_eq!(
        backend.finish(ticket, result),
        Some(true),
        "20 requests became one follow-up"
    );
    let (job, ticket) = backend.begin(Provider::Codex, true).unwrap();
    let result = fetch(&backend, &cfg, &job);
    assert_eq!(backend.finish(ticket, result), None);
}

#[test]
fn persisted_custom_thresholds_survive_restart_and_clock_rebase() {
    use token_usage_lib::monitor::{AlertPreferences, Monitor};
    let reading = |remaining: u8, observed: i64| {
        json!([{"provider":"codex","activeAccountId":"a",
        "windows":[{"id":"week", "observedAt":observed, "cycleEnd":observed+500_000, "utilization":100-remaining, "freshness":"fresh"}]}])
    };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("monitor-state.json");
    let now = 1_800_000_000_000;
    let later = now + 300_000;
    let mut prefs = AlertPreferences::basic(true, false);
    prefs.warn_percent = 40.0;
    prefs.critical_percent = 10.0;
    let mut monitor = Monitor::load(&path);
    let mut count = 0;
    let first = reading(35, later);
    monitor.observe_with_alerts_at(&first, later, &chrono::Utc, prefs.clone(), |_| {
        count += 1;
        Ok(())
    });
    monitor.save(&path).unwrap();
    let mut restored = Monitor::load(&path);
    assert!(restored == monitor);
    restored.observe_with_alerts_at(&first, later, &chrono::Utc, prefs.clone(), |_| {
        count += 1;
        Ok(())
    });
    let earlier = reading(9, now);
    restored.observe_with_alerts_at(&earlier, now, &chrono::Utc, prefs, |_| {
        count += 1;
        Ok(())
    });
    assert_eq!(count, 2);
    restored.save(&path).unwrap();
    let state: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert!(state["cycle_ends"]
        .as_object()
        .unwrap()
        .values()
        .all(|pair| pair[1] == now));
}

#[test]
fn diagnostic_text_redacts_international_addresses_and_profile_paths() {
    let text = token_usage_lib::paths::mask_text(r"받는이：비밀@example.org. D:\Users\Some Name\notes");
    assert!(!text.contains("비밀@example.org") && !text.contains("Some Name"));
    assert!(text.contains("%USERPROFILE%"));
    assert!(token_usage_lib::paths::same_display(r"C:\Änne\길", r"c:\änne\길"));
}

#[test]
fn ephemeral_mode_can_remove_an_inactive_local_snapshot() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    let home = &cfg.codex[0];
    let auth = home.join("auth.json");
    fs::write(&auth, codex_auth("saved@example.invalid", "sample", "fixture")).unwrap();
    let store = Store::new(&cfg.data);
    let login = active_login(&cfg, Provider::Codex, None).unwrap().unwrap();
    let key = login.key.as_deref().unwrap();
    assert!(store.capture(&login).unwrap());
    fs::remove_file(&auth).unwrap();
    fs::write(
        home.join("config.toml"),
        "cli_auth_credentials_store = 'ephemeral'",
    )
    .unwrap();
    let mut backend = Backend::new(cfg.clone(), offline());
    assert!(backend.remove(Provider::Codex, key).is_ok());
    assert_eq!(store.count().unwrap(), 0);
    assert!(!auth.exists());
}

#[test]
fn unavailable_keyring_reports_the_read_error() {
    use token_usage_lib::{
        codex_store::{read_with, KeyringReader},
        i18n::{Message, Text},
    };
    struct Denied;
    impl KeyringReader for Denied {
        fn read_password(&self, _: &str) -> Result<Option<String>, Message> {
            Err(Text::CodexConfigUnreadable.into())
        }
    }
    let tmp = tempfile::tempdir().unwrap();
    fs::write(
        tmp.path().join("config.toml"),
        "cli_auth_credentials_store = 'keyring'",
    )
    .unwrap();
    let result = read_with(tmp.path(), &Denied);
    assert_eq!(result.err(), Some(Text::CodexConfigUnreadable.into()));
}

#[test]
fn manual_refresh_can_retry_a_local_network_failure_immediately() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    fs::write(
        cfg.codex[0].join("auth.json"),
        codex_auth("a@example.invalid", "acct-a", "fake"),
    )
    .unwrap();
    let mut backend = Backend::new(cfg, offline());
    let (_, ticket) = backend.begin(Provider::Codex, true).unwrap();
    backend.finish(
        ticket,
        Err(token_usage_lib::live::FetchError::new("offline", "fixture", true)),
    );
    assert!(backend.begin_for(Provider::Codex, Refresh::Scheduled).is_none());
    assert!(backend.begin(Provider::Codex, true).is_some());
}

#[test]
fn rate_limits_hold_off_even_forced_refreshes() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    fs::write(
        cfg.codex[0].join("auth.json"),
        codex_auth("a@x.com", "acct-a", "A1"),
    )
    .unwrap();
    let http = mock(|_| {
        Ok(Response {
            status: 429,
            retry_after: Some(120),
            body: None,
        })
    });
    let mut backend = Backend::new(cfg.clone(), http.clone());
    let snap = backend.refresh_now(true);
    assert_eq!(provider(&snap, "codex")["fetchState"], "backoff");
    assert!(provider(&snap, "codex")["retryAt"].is_string());
    let calls = http.calls.lock().unwrap().len();
    backend.refresh_now(true);
    assert_eq!(
        http.calls.lock().unwrap().len(),
        calls,
        "no request before Retry-After"
    );
    fs::write(
        cfg.codex[0].join("auth.json"),
        codex_auth("a@x.com", "acct-a", "A2"),
    )
    .unwrap();
    assert!(
        backend.begin(Provider::Codex, true).is_none(),
        "token renewal keeps the account deadline"
    );
    fs::write(
        cfg.codex[0].join("auth.json"),
        codex_auth("b@x.com", "acct-b", "B"),
    )
    .unwrap();
    backend.refresh_now(true);
    fs::write(
        cfg.codex[0].join("auth.json"),
        codex_auth("a@x.com", "acct-a", "A3"),
    )
    .unwrap();
    assert!(backend.begin(Provider::Codex, true).is_none());
    let error = token_usage_lib::live::classify(&Response {
        status: 503,
        retry_after: Some(3600),
        body: None,
    });
    assert_eq!(error.retry_after, Some(3600));
}

#[test]
fn reset_wakes_only_its_provider_once_and_retries_at_the_server_deadline() {
    use token_usage_lib::live::{FetchError, Fetched};
    let tmp = tempfile::tempdir().unwrap();
    let mut cfg = config(tmp.path());
    let start = at("2026-10-29T00:00:00Z");
    let clock = TestClock::new(start);
    cfg.clock = clock.clone();
    fs::write(cfg.codex[0].join("auth.json"), codex_auth("a@x.com", "A", "T")).unwrap();
    claude_login(&cfg.claude[0], "b@x.com", "B", "T2");
    let mut backend = Backend::new(cfg, offline());
    backend.snapshot();
    let codex = Provider::Codex;
    let claude = Provider::Claude;
    let reset = start + 10_000;
    let windows = || vec![json!({"id":"5h","label":"5h","utilization":10,"resetsAt":iso(reset)})];
    for provider in [codex, claude] {
        assert_eq!(backend.schedule(provider).0, Some(0));
        let (_, ticket) = backend.begin_for(provider, Refresh::Scheduled).unwrap();
        let windows = if provider == codex { windows() } else { vec![] };
        backend.finish(
            ticket,
            Ok(Fetched {
                windows,
                ..Default::default()
            }),
        );
    }
    backend.snapshot();
    let (due, expiry) = backend.schedule(codex);
    let due = due.unwrap();
    assert_eq!(expiry, Some(10_000));
    assert!((11_000..=15_000).contains(&due));
    clock.set(reset);
    assert_eq!(
        provider(&backend.snapshot(), "codex")["windows"][0]["freshness"],
        "expired"
    );
    assert!(backend.begin_for(codex, Refresh::Scheduled).is_none());
    clock.set(start + due);
    assert!(backend.begin_for(claude, Refresh::Scheduled).is_none());
    let (_, ticket) = backend.begin_for(codex, Refresh::Scheduled).unwrap();
    let mut err = FetchError::new("rate_limited", "test", true);
    err.retry_after = Some(110);
    backend.finish(ticket, Err(err));
    backend.snapshot();
    assert_eq!(backend.schedule(codex).0, Some(110_000));
    assert!(backend.begin_for(codex, Refresh::Requested(true)).is_none());
    clock.set(start + due + 110_000);
    assert!(backend.begin_for(claude, Refresh::Scheduled).is_none());
    let (_, ticket) = backend.begin_for(codex, Refresh::Scheduled).unwrap();
    backend.finish(
        ticket,
        Ok(Fetched {
            windows: windows(),
            ..Default::default()
        }),
    );
    backend.snapshot();
    assert_eq!(backend.schedule(codex), (Some(1_800_000), None));
    assert!(backend.begin_for(codex, Refresh::Scheduled).is_none());
}

#[test]
fn opening_reuses_recent_readings_and_coalesces_across_in_flight_requests() {
    use token_usage_lib::live::Fetched;
    let tmp = tempfile::tempdir().unwrap();
    let mut cfg = config(tmp.path());
    let start = at("2026-10-29T00:00:00Z");
    let clock = TestClock::new(start);
    cfg.clock = clock.clone();
    fs::write(cfg.codex[0].join("auth.json"), codex_auth("a@x.com", "A", "T")).unwrap();
    let mut backend = Backend::new(cfg, offline());
    let p = Provider::Codex;
    let (_, ticket) = backend.begin_for(p, Refresh::Open).unwrap();
    assert!(backend.begin_for(p, Refresh::Open).is_none());
    assert!(backend.finish(ticket, Ok(Fetched::default())).is_none());
    clock.set(start + 299_999);
    assert!(backend.begin_for(p, Refresh::Open).is_none());
    clock.set(start + 300_000);
    let (_, ticket) = backend.begin_for(p, Refresh::Open).unwrap();
    // Even if the provider repeats a cached observation, rapid opens cannot retry it.
    let old = json!({"id":"w","label":"w","utilization":10,"observedAt":iso(start)});
    assert!(backend.begin_for(p, Refresh::Scheduled).is_none());
    assert!(backend
        .finish(
            ticket,
            Ok(Fetched {
                windows: vec![old],
                ..Default::default()
            })
        )
        .is_none());
    assert!(backend.begin_for(p, Refresh::Open).is_none());
    let (_, manual) = backend.begin_for(p, Refresh::Requested(true)).unwrap();
    backend.finish(manual, Ok(Fetched::default()));
    let auth = backend.config.codex[0].join("auth.json");
    fs::write(&auth, codex_auth("b@x.com", "B", "T2")).unwrap();
    backend.snapshot();
    fs::write(auth, codex_auth("a@x.com", "A", "T3")).unwrap();
    assert!(
        backend.begin_for(p, Refresh::Open).is_some(),
        "new login generation checks even a recently seen account"
    );
}

#[test]
fn freshness_scales_for_every_supported_interval() {
    let now = at("2026-10-29T00:00:00Z");
    for interval in [300, 900, 1800, 3600] {
        let cutoff = now - interval as i64 * 2000;
        assert_eq!(
            freshness(&json!({}), cutoff, now, interval, false, false),
            "fresh"
        );
        assert_eq!(
            freshness(&json!({}), cutoff - 1, now, interval, false, false),
            "stale"
        );
    }
}

#[test]
fn client_backoff_with_jitter_never_exceeds_fifteen_minutes() {
    let tmp = tempfile::tempdir().unwrap();
    let mut cfg = config(tmp.path());
    let start = at("2026-10-29T00:00:00.999Z");
    let clock = TestClock::new(start);
    cfg.clock = clock.clone();
    fs::write(
        cfg.codex[0].join("auth.json"),
        codex_auth("a@x.com", "acct-a", "A"),
    )
    .unwrap();
    let mut backend = Backend::new(cfg, offline());
    for attempt in 0..7 {
        let now = start + attempt * 901_000;
        clock.set(now);
        let (_, ticket) = backend.begin(Provider::Codex, true).unwrap();
        let failure = token_usage_lib::live::FetchError::new("offline", "연결 실패", true);
        backend.finish(ticket, Err(failure));
        let snapshot = backend.snapshot();
        let due = at(provider(&snapshot, "codex")["retryAt"].as_str().unwrap());
        assert!((30_000..=900_000).contains(&(due - now)));
        if attempt == 6 {
            assert_eq!(due - now, 900_000);
        }
    }
}

#[test]
fn a_late_retry_after_still_applies_only_to_its_account() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    let auth = cfg.codex[0].join("auth.json");
    fs::write(&auth, codex_auth("a@x.com", "acct-a", "A1")).unwrap();
    let mut backend = Backend::new(cfg, offline());
    let (_, ticket) = backend.begin(Provider::Codex, true).unwrap();
    fs::write(&auth, codex_auth("b@x.com", "acct-b", "B")).unwrap();
    let error = token_usage_lib::live::classify(&Response {
        status: 503,
        retry_after: Some(900),
        body: None,
    });
    backend.finish(ticket, Err(error));
    let (_, ticket_b) = backend.begin(Provider::Codex, true).unwrap();
    backend.finish(ticket_b, Ok(Default::default()));
    fs::write(&auth, codex_auth("a@x.com", "acct-a", "A2")).unwrap();
    assert!(backend.begin(Provider::Codex, true).is_none());
}

#[test]
fn a_late_answer_for_the_previous_account_is_discarded() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    let home = &cfg.codex[0];
    fs::write(home.join("auth.json"), codex_auth("b@x.com", "acct-b", "B1")).unwrap();
    let mut backend = Backend::new(cfg.clone(), codex_only(99.0));
    backend.saving = true;
    backend.snapshot();
    fs::write(home.join("auth.json"), codex_auth("a@x.com", "acct-a", "A1")).unwrap();
    backend.snapshot();
    // A lookup for A starts, then the user switches to B before it answers.
    let (job, ticket) = backend.begin(Provider::Codex, true).unwrap();
    backend.switch(Provider::Codex, "acct-b:b@x.com").unwrap();
    let result = fetch(&backend, &cfg, &job);
    backend.finish(ticket, result);
    let snap = backend.snapshot();
    assert_eq!(provider(&snap, "codex")["activeAccountId"], "acct-b:b@x.com");
    assert!(
        provider(&snap, "codex")["windows"].as_array().unwrap().is_empty(),
        "A's 1% is not shown for B"
    );
    assert!(Monitor::default().check(&snap["providers"]).is_empty());
}

#[test]
fn a_slow_service_does_not_hold_back_the_others() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    fs::write(
        cfg.codex[0].join("auth.json"),
        codex_auth("a@x.com", "acct-a", "A1"),
    )
    .unwrap();
    claude_login(&cfg.claude[0], "c@x.com", "uuid-c", "C1");
    const WATCHDOG: Duration = Duration::from_secs(30);
    let (started, claude_request) = std::sync::mpsc::channel();
    let http = mock(move |r| {
        if r.url.contains("anthropic") {
            let (release, gate) = std::sync::mpsc::channel::<()>();
            started.send(release).map_err(|_| Failure::Network)?;
            gate.recv_timeout(WATCHDOG).map_err(|_| Failure::Timeout)?;
            ok(json!({"five_hour": {"utilization": 1.0}}))
        } else {
            ok(codex_usage(10.0))
        }
    });
    let backend = Arc::new(Mutex::new(Backend::new(cfg.clone(), http)));
    let slow = {
        let b = backend.clone();
        let cfg = cfg.clone();
        std::thread::spawn(move || {
            let (job, ticket) = b.lock().unwrap().begin(Provider::Claude, true).unwrap();
            let http = b.lock().unwrap().http.clone();
            let r = token_usage_lib::live::fetch(http.as_ref(), &cfg, &job, now_ms());
            b.lock().unwrap().finish(ticket, r);
        })
    };
    let release_claude = claude_request
        .recv_timeout(WATCHDOG)
        .expect("Claude did not enter the mock transport");
    let (job, ticket) = backend.lock().unwrap().begin(Provider::Codex, true).unwrap();
    let http = backend.lock().unwrap().http.clone();
    let r = token_usage_lib::live::fetch(http.as_ref(), &cfg, &job, now_ms());
    backend.lock().unwrap().finish(ticket, r);
    let snap = backend.lock().unwrap().snapshot();
    assert_eq!(provider(&snap, "codex")["windows"][0]["freshness"], "fresh");
    assert_eq!(provider(&snap, "claude")["fetchState"], "loading");
    release_claude
        .send(())
        .expect("Claude returned before its response was released");
    slow.join().unwrap();
    let finished = backend.lock().unwrap().snapshot();
    assert_eq!(provider(&finished, "claude")["fetchState"], "idle");
    assert_eq!(provider(&finished, "claude")["windows"][0]["freshness"], "fresh");
}

// ---------- R-12/R-13 no secrets anywhere ----------

#[test]
fn credentials_never_reach_status_or_diagnostics() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    claude_login(
        &cfg.claude[0],
        "person@example.com",
        "uuid-a",
        "SECRET-CLAUDE-SENTINEL",
    );
    fs::write(
        cfg.codex[0].join("auth.json"),
        codex_auth("c@x.com", "private-acct", "SECRET-CODEX-SENTINEL"),
    )
    .unwrap();
    let mut backend = Backend::new(cfg.clone(), offline());
    backend.saving = true;
    let snap = backend.refresh_now(true);
    let diag = backend.diagnostics();
    for text in [snap.to_string(), diag.to_string()] {
        assert!(!text.contains("SECRET-"));
        assert!(!text.contains("-refresh"));
    }
    assert!(
        !diag
            .to_string()
            .contains(&token_usage_lib::paths::display(&cfg.codex[0])),
        "custom home is private"
    );
    assert_eq!(
        provider(&json!({"providers":diag["providers"]}), "codex")["home"],
        token_usage_lib::i18n::Message::cli_folder("1").to_string()
    );
    assert!(
        !diag.to_string().contains("person@example.com"),
        "diagnostics mask emails"
    );
    assert!(diag.to_string().contains(&mask_email("person@example.com")));
    assert_eq!(
        provider(&snap, "claude")["account"]["email"],
        "person@example.com"
    );
    assert!(
        backend.remove(Provider::Codex, "private-acct:c@x.com").is_err(),
        "current account is protected"
    );
}

#[test]
fn status_contract_has_every_field_the_ui_reads() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    fs::write(
        cfg.codex[0].join("auth.json"),
        codex_auth("a@x.com", "acct-a", "A1"),
    )
    .unwrap();
    let mut backend = Backend::new(cfg.clone(), codex_only(10.0));
    backend.saving = true;
    let snap = backend.refresh_now(true);
    for key in [
        "revision",
        "generatedAt",
        "accountSaving",
        "accountSavingLeftover",
        "providers",
        "notices",
    ] {
        assert!(snap.get(key).is_some(), "status.{key}");
    }
    let p = provider(&snap, "codex");
    for key in [
        "provider",
        "label",
        "installed",
        "authenticated",
        "authState",
        "authError",
        "activeAccountId",
        "commandSource",
        "account",
        "windows",
        "fetchState",
        "lastAttemptAt",
        "lastSuccessAt",
        "retryAt",
        "error",
        "storageError",
        "recoveryPending",
        "home",
        "homes",
        "pinnedHome",
        "accounts",
    ] {
        assert!(p.get(key).is_some(), "provider.{key}");
    }
    for key in ["id", "label", "utilization", "resetsAt", "source", "freshness"] {
        assert!(p["windows"][0].get(key).is_some(), "window.{key}");
    }
    for key in [
        "id",
        "email",
        "plan",
        "organization",
        "maskedId",
        "current",
        "savedAt",
        "windows",
        "checkedAt",
        "storageState",
    ] {
        assert!(p["accounts"][0].get(key).is_some(), "account.{key}");
    }
    let account_id = p["activeAccountId"].as_str().unwrap();
    let store = Store::new(&cfg.data);
    let mut dirty = p["windows"].as_array().unwrap().clone();
    dirty[0]["observedAt"] = json!(1740000000000i64);
    dirty[0]["origin"] = json!(false);
    dirty[0]["cycleEnd"] = json!({});
    dirty.extend([json!("broken"), json!(42)]);
    store
        .record_success(
            Provider::Codex,
            account_id,
            &dirty,
            p["lastSuccessAt"].as_str().unwrap(),
        )
        .unwrap();
    let mut restarted = Backend::new(cfg.clone(), offline());
    let first = restarted.snapshot();
    let disk = provider(&first, "codex");
    for ws in [&disk["windows"], &disk["accounts"][0]["windows"]] {
        assert_eq!(ws.as_array().unwrap().len(), 1);
        assert_eq!(ws[0]["observedAt"], "2025-02-19T21:20:00.000Z");
        assert!(ws[0].get("origin").is_none() && ws[0]["cycleEnd"].is_null());
        assert_eq!(ws[0]["source"], "local");
        assert_eq!(ws[0]["freshness"], "stale");
    }
    assert!(restarted.begin(Provider::Codex, true).is_some());
    let next = backend.snapshot();
    assert!(
        next["revision"].as_u64() > snap["revision"].as_u64(),
        "revision increases"
    );
}

// ---------- security hardening ----------

fn forge_journal(cfg: &Config, provider: &str, journal: Value) {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    let sealed = token_usage_lib::secure::seal(journal.to_string().as_bytes()).unwrap();
    let path = cfg.data.join(format!("recovery/{provider}.json"));
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, URL_SAFE_NO_PAD.encode(sealed)).unwrap();
}

#[test]
fn a_journal_cannot_touch_files_outside_the_cli_folders() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    let victim = tmp.path().join("elsewhere.txt");
    fs::write(&victim, "KEEP ME").unwrap();
    forge_journal(
        &cfg,
        "codex",
        json!({"provider": "codex", "targetKey": "x", "createdAt": "now",
        "changes": [{"kind": "file", "path": victim, "before": null, "after": "00"}]}),
    );
    let mut backend = Backend::new(cfg.clone(), offline());
    backend.recover_interrupted();
    assert_eq!(fs::read_to_string(&victim).unwrap(), "KEEP ME");
    assert_eq!(backend.snapshot()["notices"][0]["level"], "error");
    // Another provider's journal name with a mismatched provider inside is refused too.
    forge_journal(
        &cfg,
        "claude",
        json!({"provider": "codex", "targetKey": "x", "createdAt": "now", "changes": []}),
    );
    assert!(Store::new(&cfg.data).recover(&cfg, Provider::Claude).is_err());
}

#[test]
fn recovery_preflights_both_claude_files_before_restoring_either() {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    use sha2::{Digest, Sha256};
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    let home = &cfg.claude[0];
    let profile = claude_config_file(home);
    let credentials = home.join(".credentials.json");
    claude_login(home, "a@x", "a", "TOKEN-A");
    let orig_profile = fs::read(&profile).unwrap();
    let orig_token = fs::read(&credentials).unwrap();
    claude_login(home, "b@x", "b", "TOKEN-B");
    let target_profile = fs::read(&profile).unwrap();
    let target_token = fs::read(&credentials).unwrap();
    let change = |path: &Path, before: &[u8], after: &[u8]| json!({"kind":"file","path":path,"before":URL_SAFE_NO_PAD.encode(before),"after":format!("{:x}", Sha256::digest(after))});
    forge_journal(
        &cfg,
        "claude",
        json!({"provider":"claude","targetKey":"b:org","createdAt":"now","changes":[
        change(&profile,&orig_profile,&target_profile), change(&credentials,&orig_token,&target_token)]}),
    );
    let edited = [target_profile.as_slice(), b" "].concat();
    fs::write(&profile, &edited).unwrap();
    assert!(Store::new(&cfg.data).recover(&cfg, Provider::Claude).is_err());
    assert_eq!(fs::read(profile).unwrap(), edited);
    assert_eq!(fs::read(credentials).unwrap(), target_token);
}

#[test]
fn partial_recovery_keeps_an_independent_update_to_the_unattempted_file() {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    use sha2::{Digest, Sha256};
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    let profile = cfg.claude_profile(&cfg.claude[0]);
    let credentials = cfg.claude[0].join(".credentials.json");
    fs::write(&profile, b"changed profile").unwrap();
    fs::write(&credentials, b"external update").unwrap();
    let change = |path: &Path, before: &[u8], after: &[u8]| {
        json!({"kind":"file","path":path,
        "before": URL_SAFE_NO_PAD.encode(before), "after": format!("{:x}", Sha256::digest(after))})
    };
    forge_journal(
        &cfg,
        "claude",
        json!({"provider":"claude","targetKey":"sample","createdAt":"now","attempted":1,
        "changes":[change(&profile,b"original",b"changed profile"), change(&credentials,b"old",b"pending")]}),
    );
    let store = Store::new(&cfg.data);
    store.recover(&cfg, Provider::Claude).unwrap();
    assert_eq!(fs::read(&profile).unwrap(), b"original");
    assert_eq!(fs::read(&credentials).unwrap(), b"external update");
    forge_journal(&cfg, "claude", json!({"invalid":true}));
    store.discard_recovery(Provider::Claude).unwrap();
    store.discard_recovery(Provider::Claude).unwrap();
    assert!(!store.recovery_pending(Provider::Claude));
    assert_eq!(fs::read(&credentials).unwrap(), b"external update");
}

#[test]
fn recovery_never_undoes_an_unattempted_matching_write() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    let home = &cfg.claude[0];
    let store = Store::new(&cfg.data);
    claude_login(home, "a@x", "a", "A");
    save_current(&cfg, &store, Provider::Claude);
    let creds = home.join(".credentials.json");
    let a = fs::read(&creds).unwrap();
    claude_login(home, "b@x", "b", "B");
    save_current(&cfg, &store, Provider::Claude);
    store
        .switch_and_crash(&cfg, Provider::Claude, "a:org")
        .unwrap_err();
    let profile = cfg.claude_profile(home);
    let changed = fs::read(&profile).unwrap();
    fs::write(&creds, &a).unwrap(); // independent writer, after the profile-only interruption
    assert!(store.recover(&cfg, Provider::Claude).is_err());
    assert_eq!(fs::read(creds).unwrap(), a);
    assert_eq!(fs::read(profile).unwrap(), changed);
}

#[test]
fn same_claude_profile_cannot_confirm_an_unverified_different_token() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    let store = Store::new(&cfg.data);
    claude_login(&cfg.claude[0], "a@x", "a", "A");
    save_current(&cfg, &store, Provider::Claude);
    claude_login(&cfg.claude[0], "a@x", "a", "OTHER");
    let before = fs::read(cfg.claude[0].join(".credentials.json")).unwrap();
    assert!(store.switch(&cfg, Provider::Claude, "a:org", None).is_err());
    assert_eq!(fs::read(cfg.claude[0].join(".credentials.json")).unwrap(), before);
}

#[test]
fn recovery_never_overwrites_a_login_made_after_the_crash() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    let home = &cfg.claude[0];
    let store = Store::new(&cfg.data);
    claude_login(home, "a@x.com", "uuid-a", "CA");
    save_current(&cfg, &store, Provider::Claude);
    claude_login(home, "b@x.com", "uuid-b", "CB");
    save_current(&cfg, &store, Provider::Claude);
    assert!(
        store
            .switch_and_crash(&cfg, Provider::Claude, "uuid-a:org")
            .unwrap_err()
            .recovery_needed
    );
    // Before the app restarts, the user logs in again as C.
    claude_login(home, "c@x.com", "uuid-c", "NEW-LOGIN-C");
    let mut backend = Backend::new(cfg.clone(), offline());
    backend.recover_interrupted();
    assert!(fs::read_to_string(home.join(".credentials.json"))
        .unwrap()
        .contains("NEW-LOGIN-C"));
    let profile: Value = serde_json::from_slice(&fs::read(claude_config_file(home)).unwrap()).unwrap();
    assert_eq!(profile["oauthAccount"]["emailAddress"], "c@x.com");
    assert!(
        store.recovery_pending(Provider::Claude),
        "conflict is reported, journal kept"
    );
    assert_eq!(backend.snapshot()["notices"][0]["level"], "error");
}

#[cfg(windows)]
#[test]
fn a_committed_journal_left_by_a_failed_cleanup_never_rolls_back() {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    use sha2::{Digest, Sha256};
    use std::os::windows::fs::OpenOptionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    let path = cfg.codex[0].join("auth.json");
    let switched = codex_auth("b@x", "b", "B");
    fs::write(&path, &switched).unwrap();
    forge_journal(
        &cfg,
        "codex",
        json!({"provider":"codex","targetKey":"b","createdAt":"now","changes":[{
            "kind":"file","path":path,"before":null,"after":format!("{:x}",Sha256::digest(switched.as_bytes()))
        }]}),
    );
    let journal = cfg.data.join("recovery/codex.json");
    let raw = fs::read_to_string(&journal).unwrap();
    let digest = token_usage_lib::accounts::sha(raw.trim());
    let marker = token_usage_lib::secure::seal(&serde_json::to_vec(&digest).unwrap()).unwrap();
    fs::write(journal.with_extension("done"), URL_SAFE_NO_PAD.encode(marker)).unwrap();
    let locked = fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(&journal)
        .unwrap();
    let store = Store::new(&cfg.data);
    assert!(store.recover(&cfg, Provider::Codex).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), switched);
    drop(locked);
    store.recover(&cfg, Provider::Codex).unwrap();
    assert!(!store.recovery_pending(Provider::Codex));
    assert_eq!(fs::read_to_string(path).unwrap(), switched);
}

#[test]
fn a_login_that_just_changed_is_not_saved_yet() {
    let tmp = tempfile::tempdir().unwrap();
    let mut cfg = config(tmp.path());
    cfg.login_settle_ms = 60_000;
    claude_login(&cfg.claude[0], "a@x.com", "uuid-a", "CA");
    let login = active_login(&cfg, Provider::Claude, None).unwrap().unwrap();
    assert!(!login.settled);
    assert!(token_usage_lib::accounts::is_unsettled(
        &Store::new(&cfg.data).capture(&login).unwrap_err()
    ));
    let mut backend = Backend::new(cfg.clone(), offline());
    backend.saving = true;
    let snap = backend.snapshot();
    assert!(
        provider(&snap, "claude")["storageError"].is_null(),
        "waiting is not an error"
    );
    assert!(!cfg.data.join("accounts").exists());
}

#[test]
fn crash_leftover_temp_files_are_cleaned_but_nothing_else() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    let home = &cfg.codex[0];
    let owned = home.join("auth.json.token-usage-tmp-123-4");
    fs::write(&owned, "secret leftover").unwrap();
    fs::write(
        home.join("auth.json.token-usage-tmp-123-4:token-usage-temp-owner"),
        "auth.json.token-usage-tmp-123-4",
    )
    .unwrap();
    fs::write(home.join("auth.json.token-usage-tmp-123-5"), "unowned collision").unwrap();
    fs::write(home.join("auth.tmp-123-4"), "legacy or unowned").unwrap();
    fs::write(home.join("auth.tmp-notours"), "keep").unwrap();
    fs::write(home.join("notes.tmp-1-2"), "keep").unwrap();
    token_usage_lib::accounts::clean_temp_files(&cfg);
    assert!(!owned.exists());
    assert!(home.join("auth.tmp-123-4").exists());
    assert!(home.join("auth.json.token-usage-tmp-123-5").exists());
    assert!(home.join("auth.tmp-notours").exists());
    assert!(home.join("notes.tmp-1-2").exists());
}

// ---------- 2026-10-29: request identity, time and process boundaries ----------

struct TestClock(std::sync::atomic::AtomicI64);
impl TestClock {
    fn new(now: i64) -> Arc<Self> {
        Arc::new(Self(std::sync::atomic::AtomicI64::new(now)))
    }
    fn set(&self, now: i64) {
        self.0.store(now, std::sync::atomic::Ordering::SeqCst);
    }
}
impl token_usage_lib::clock::Clock for TestClock {
    fn now_ms(&self) -> i64 {
        self.0.load(std::sync::atomic::Ordering::SeqCst)
    }
}

struct FakeCli {
    calls: Mutex<Vec<(Vec<String>, Option<String>)>>,
    version: Mutex<Result<String, token_usage_lib::live::FetchError>>,
    output: Mutex<Result<String, token_usage_lib::live::FetchError>>,
}
impl FakeCli {
    fn new() -> Arc<Self> {
        Arc::new(Self { calls: Mutex::new(vec![]), version: Mutex::new(Ok("agy 1.3.3".into())), output: Mutex::new(Ok("Gemini Models\tWeekly Limit Remaining\t3%\t2099-01-01T00:00:00Z\nGemini Models\tFive Hour Limit Remaining\tdisabled\n".into())) })
    }
}
impl agy::Runner for FakeCli {
    fn run(
        &self,
        args: &[&str],
        token: Option<&str>,
        timeout: Duration,
    ) -> Result<String, token_usage_lib::live::FetchError> {
        assert!(!timeout.is_zero() && timeout <= Duration::from_secs(11));
        self.calls.lock().unwrap().push((
            args.iter().map(|a| a.to_string()).collect(),
            token.map(String::from),
        ));
        if args == ["--version"] {
            self.version.lock().unwrap().clone()
        } else {
            self.output.lock().unwrap().clone()
        }
    }
}
fn agy_job() -> token_usage_lib::live::Job {
    token_usage_lib::live::Job {
        provider: Provider::Agy,
        token: Some("FAKE-AGY".into()),
        account_id: None,
        expired: false,
        want_profile: false,
        agy_project: Some("project".into()),
        want_email: false,
    }
}

#[test]
fn agy_server_wait_stops_the_next_host_and_a_new_cli_process() {
    let tmp = tempfile::tempdir().unwrap();
    let mut cfg = config(tmp.path());
    cfg.cloud_code_hosts.push("https://second.invalid".into());
    let runner = FakeCli::new();
    cfg.agy_cli = Some(Arc::new(agy::Cli::new(runner.clone(), cfg.clock.clone())));
    let http = mock(|_| {
        Ok(Response {
            status: 503,
            retry_after: Some(3600),
            body: None,
        })
    });
    let err = token_usage_lib::live::fetch(http.as_ref(), &cfg, &agy_job(), now_ms())
        .err()
        .unwrap();
    assert_eq!(err.retry_after, Some(3600));
    assert_eq!(http.calls.lock().unwrap().len(), 1);
    assert!(runner
        .calls
        .lock()
        .unwrap()
        .iter()
        .all(|(args, _)| args == &["--version"]));
}

#[test]
fn agy_cache_retains_observation_time_and_is_scoped_to_token_and_config() {
    let start = at("2026-10-29T00:00:00Z");
    let clock = TestClock::new(start);
    let runner = FakeCli::new();
    let cli = agy::Cli::new(runner.clone(), clock.clone());
    let deadline = || std::time::Instant::now() + Duration::from_secs(12);
    let first = cli.usage("A", deadline()).unwrap();
    clock.set(start + 299_999);
    assert_eq!(first, cli.usage("A", deadline()).unwrap());
    assert_eq!(runner.calls.lock().unwrap().len(), 1);
    assert_eq!(first[0]["observedAt"], "2026-10-29T00:00:00.000Z");
    assert_eq!(first[0]["origin"], "cli");
    clock.set(start + 300_000);
    assert_ne!(first, cli.usage("A", deadline()).unwrap());
    cli.usage("B", deadline()).unwrap();
    assert_eq!(runner.calls.lock().unwrap().len(), 3);
    let other = agy::Cli::new(runner.clone(), clock);
    other.usage("B", deadline()).unwrap();
    assert_eq!(runner.calls.lock().unwrap().len(), 4, "no process-global cache");
}

#[test]
fn agy_cli_rechecks_a_reset_inside_its_five_minute_cache() {
    let start = at("2026-10-29T00:00:00Z");
    let clock = TestClock::new(start);
    let runner = FakeCli::new();
    *runner.output.lock().unwrap() = Ok("Gemini Models\tWeekly Limit Remaining\t3%\t2026-10-29T00:01:00Z\nGemini Models\tFive Hour Limit Remaining\tdisabled".into());
    let cli = agy::Cli::new(runner.clone(), clock.clone());
    let deadline = || std::time::Instant::now() + Duration::from_secs(12);
    let first = cli.usage("A", deadline()).unwrap();
    clock.set(start + 59_999);
    assert_eq!(first, cli.usage("A", deadline()).unwrap());
    clock.set(start + 61_000);
    assert_ne!(first, cli.usage("A", deadline()).unwrap());
    assert_eq!(runner.calls.lock().unwrap().len(), 2);
}

#[test]
fn agy_retries_a_failed_version_probe() {
    let tmp = tempfile::tempdir().unwrap();
    let mut cfg = config(tmp.path());
    let clock = TestClock::new(now_ms());
    cfg.clock = clock.clone();
    let runner = FakeCli::new();
    *runner.version.lock().unwrap() = Err(token_usage_lib::live::FetchError::new("cli", "실패", true));
    cfg.agy_cli = Some(Arc::new(agy::Cli::new(runner.clone(), clock.clone())));
    let agents = Arc::new(Mutex::new(Vec::new()));
    let seen = agents.clone();
    let http = mock(move |r| {
        seen.lock().unwrap().push(
            r.headers
                .iter()
                .find(|(k, _)| *k == "User-Agent")
                .unwrap()
                .1
                .clone(),
        );
        ok(
            json!({"buckets":[{"bucketId":"gemini-weekly","remainingFraction":1.0},{"bucketId":"gemini-5h","remainingFraction":1.0}]}),
        )
    });
    let run = || token_usage_lib::live::fetch(http.as_ref(), &cfg, &agy_job(), now_ms()).unwrap();
    run();
    *runner.version.lock().unwrap() = Ok("agy 2.0.1".into());
    clock.set(now_ms() + 31_000);
    run();
    assert_eq!(
        *agents.lock().unwrap(),
        [
            "antigravity/1.3.3 windows/amd64",
            "antigravity/2.0.1 windows/amd64"
        ]
    );
}

#[test]
fn explicitly_disabled_rpc_limits_clear_cached_and_saved_readings() {
    let tmp = tempfile::tempdir().unwrap();
    let mut cfg = config(tmp.path());
    let runner = FakeCli::new();
    let cli = Arc::new(agy::Cli::new(runner.clone(), cfg.clock.clone()));
    let job = agy_job();
    cli.usage(
        job.token.as_deref().unwrap(),
        std::time::Instant::now() + Duration::from_secs(2),
    )
    .unwrap();
    let http = mock(|r| {
        assert_eq!(r.url, "https://mock.invalid/v1internal:retrieveUserQuotaSummary");
        ok(
            json!({"buckets":[{"bucketId":"gemini-5h","disabled":true},{"bucketId":"gemini-weekly","disabled":true}]}),
        )
    });
    // Historical collision IDs hash [bucketId, null, display label, null] for these ungrouped rows.
    let expected_ids = std::collections::HashSet::from([
        "gemini-5h",
        "gemini-weekly",
        "gemini-5h~4fb20928aa5dec37",
        "gemini-weekly~9ac12e5f0b687c52",
    ]);
    for installed in [Some(cli), None] {
        cfg.agy_cli = installed;
        let fetched = token_usage_lib::live::fetch(http.as_ref(), &cfg, &job, now_ms()).unwrap();
        assert!(fetched.windows.is_empty() && fetched.partial_error.is_none());
        let ids: std::collections::HashSet<_> = fetched.disabled_ids.iter().map(String::as_str).collect();
        assert_eq!(
            ids, expected_ids,
            "only the two disabled Gemini periods and their exact historical aliases"
        );
    }
    assert_eq!(
        runner
            .calls
            .lock()
            .unwrap()
            .iter()
            .filter(|(a, _)| a == &["-p", "/usage"])
            .count(),
        1
    );
}

#[test]
fn agy_fills_each_missing_gemini_window_and_skips_cli_for_complete_rpc() {
    let tmp = tempfile::tempdir().unwrap();
    let mut cfg = config(tmp.path());
    let runner = FakeCli::new();
    cfg.agy_cli = Some(Arc::new(agy::Cli::new(runner.clone(), cfg.clock.clone())));
    let quota = |disabled| {
        json!({"buckets":[{"bucketId":"gemini-5h","remainingFraction":0.5},
        {"bucketId":"gemini-weekly","disabled":disabled}]})
    };
    let complete = quota(true);
    let result = token_usage_lib::live::fetch(
        mock(move |_| ok(complete.clone())).as_ref(),
        &cfg,
        &agy_job(),
        now_ms(),
    )
    .unwrap();
    assert_eq!(result.windows.len(), 1);
    assert!(runner
        .calls
        .lock()
        .unwrap()
        .iter()
        .all(|(args, _)| args == &["--version"]));
    let partial = quota(false);
    let result = token_usage_lib::live::fetch(
        mock(move |_| ok(partial.clone())).as_ref(),
        &cfg,
        &agy_job(),
        now_ms(),
    )
    .unwrap();
    assert_eq!(result.windows.len(), 2);
}

#[test]
fn missing_gemini_cli_rows_are_partial_until_explicitly_disabled() {
    let tmp = tempfile::tempdir().unwrap();
    let mut cfg = config(tmp.path());
    let runner = FakeCli::new();
    cfg.agy_cli = Some(Arc::new(agy::Cli::new(runner.clone(), cfg.clock.clone())));
    let quota = mock(|_| ok(json!({"buckets":[{"bucketId":"3p-weekly","remainingFraction":0.7}]})));
    let fetch = || token_usage_lib::live::fetch(quota.as_ref(), &cfg, &agy_job(), now_ms()).unwrap();
    let claude = "Claude Models\tWeekly Limit Remaining\t90%";
    *runner.output.lock().unwrap() = Ok(claude.into());
    let incomplete = fetch();
    assert!(incomplete.cli_failed && incomplete.partial_error.is_some());
    assert_eq!(incomplete.windows.len(), 1);
    assert!(incomplete.disabled_ids.is_empty());
    *runner.output.lock().unwrap() = Ok(format!("{claude}\nGemini Models\tWeekly Limit Remaining\tdisabled\nGemini Models\tFive Hour Limit Remaining\tdisabled"));
    for _ in 0..2 {
        let complete = fetch();
        assert!(complete.partial_error.is_none());
        assert_eq!(complete.windows.len(), 1);
        assert!(
            complete.disabled_ids.contains("gemini-weekly") && complete.disabled_ids.contains("gemini-5h")
        );
    }
    assert_eq!(
        runner
            .calls
            .lock()
            .unwrap()
            .iter()
            .filter(|(a, _)| a == &["-p", "/usage"])
            .count(),
        2
    );
}

#[test]
fn agy_forbidden_summary_uses_signed_in_cli_without_masking_failures() {
    let tmp = tempfile::tempdir().unwrap();
    let mut cfg = config(tmp.path());
    let runner = FakeCli::new();
    cfg.agy_cli = Some(Arc::new(agy::Cli::new(runner.clone(), cfg.clock.clone())));
    let denied = mock(|_| {
        Ok(Response {
            status: 403,
            retry_after: None,
            body: None,
        })
    });
    let fetch = |cfg: &Config| token_usage_lib::live::fetch(denied.as_ref(), cfg, &agy_job(), now_ms());
    let hold = mock(|_| {
        Ok(Response {
            status: 403,
            retry_after: Some(120),
            body: None,
        })
    });
    let held = || token_usage_lib::live::fetch(hold.as_ref(), &cfg, &agy_job(), now_ms());
    let error = held().err().unwrap();
    assert_eq!(error.retry_after, Some(120));
    assert!(error.retryable);
    assert!(!runner
        .calls
        .lock()
        .unwrap()
        .iter()
        .any(|(args, _)| args == &["-p", "/usage"]));
    let weekly = "Gemini Models\tWeekly Limit Remaining\t80%\t2099-01-01T00:00:00Z\n";
    *runner.output.lock().unwrap() = Ok(weekly.into());
    let partial = fetch(&cfg).unwrap();
    assert_eq!(partial.windows.len(), 1);
    assert_eq!(partial.partial_error.unwrap().code, "schema");
    *runner.output.lock().unwrap() = Ok(format!(
        "{weekly}Gemini Models\tFive Hour Limit Remaining\t90%\t2099-01-01T00:00:00Z\n"
    ));
    for _ in 0..2 {
        let full = fetch(&cfg).unwrap();
        assert_eq!(full.windows.len(), 2);
        assert!(full.partial_error.is_none() && !full.cli_failed);
    }
    let calls = runner.calls.lock().unwrap().len();
    let cached = held().unwrap();
    assert_eq!(cached.partial_error.unwrap().retry_after, Some(120));
    assert_eq!(runner.calls.lock().unwrap().len(), calls);
    cfg.allow_agy_cli = false;
    assert_eq!(fetch(&cfg).err().unwrap().code, "forbidden");
}

#[test]
fn agy_mixed_sources_keep_times_and_rpc_failure_is_not_success() {
    use token_usage_lib::live::{fetch, FetchError};
    let tmp = tempfile::tempdir().unwrap();
    let mut cfg = config(tmp.path());
    let start = at("2026-10-29T00:00:00Z");
    let clock = TestClock::new(start);
    cfg.clock = clock.clone();
    let runner = FakeCli::new();
    cfg.agy_cli = Some(Arc::new(agy::Cli::new(runner.clone(), clock.clone())));
    let http = mock(|_| {
        ok(
            json!({"groups":[{"displayName":"Claude and GPT models","buckets":[{"bucketId":"3p-weekly","remainingFraction":0.8}]}]}),
        )
    });
    let first = fetch(http.as_ref(), &cfg, &agy_job(), start).unwrap();
    assert!(first.partial_error.is_none());
    clock.set(start + 180_000);
    let mixed = fetch(http.as_ref(), &cfg, &agy_job(), start + 180_000).unwrap();
    assert_eq!(mixed.windows[0]["observedAt"], first.windows[0]["observedAt"]);
    assert_ne!(mixed.windows[1]["observedAt"], first.windows[1]["observedAt"]);
    let fail = mock(|_| {
        Ok(Response {
            status: 429,
            retry_after: Some(3600),
            body: None,
        })
    });
    let partial = fetch(fail.as_ref(), &cfg, &agy_job(), start + 180_000).unwrap();
    assert_eq!(partial.windows[0]["observedAt"], first.windows[0]["observedAt"]);
    assert_eq!(partial.partial_error.unwrap().retry_after, Some(3600));
    // CLI failure remains visible when it was needed to fill missing Gemini limits.
    clock.set(start + 300_000);
    *runner.output.lock().unwrap() = Err(FetchError::new("timeout", "test timeout", true));
    let partial = fetch(http.as_ref(), &cfg, &agy_job(), start + 300_000).unwrap();
    assert_eq!(partial.partial_error.unwrap().code, "timeout");
    assert_eq!(partial.windows.len(), 1);
    assert_eq!(
        runner
            .calls
            .lock()
            .unwrap()
            .iter()
            .filter(|(a, _)| a == &["--version"])
            .count(),
        1
    );
}

#[test]
fn disabling_live_usage_prevents_every_cli_call_and_missing_cli_uses_only_http() {
    use token_usage_lib::live::fetch;
    let tmp = tempfile::tempdir().unwrap();
    let mut cfg = config(tmp.path());
    let runner = FakeCli::new();
    cfg.agy_cli = Some(Arc::new(agy::Cli::new(runner.clone(), cfg.clock.clone())));
    cfg.live_usage = false;
    let http = offline();
    assert_eq!(
        fetch(http.as_ref(), &cfg, &agy_job(), now_ms())
            .err()
            .unwrap()
            .code,
        "disabled"
    );
    assert!(runner.calls.lock().unwrap().is_empty());
    assert!(http.calls.lock().unwrap().is_empty());
    cfg.live_usage = true;
    cfg.agy_cli = None;
    let _ = fetch(http.as_ref(), &cfg, &agy_job(), now_ms());
    assert!(runner.calls.lock().unwrap().is_empty(), "includes --version");
    assert!(!http.calls.lock().unwrap().is_empty());
}

#[test]
fn malformed_cli_output_is_an_error_and_not_cached() {
    let runner = FakeCli::new();
    let cli = agy::Cli::new(runner.clone(), TestClock::new(0));
    for output in ["", "banner only", "Gemini Models\tWeekly Limit Remaining\tbad%\t"] {
        *runner.output.lock().unwrap() = Ok(output.into());
        let error = cli
            .usage("A", std::time::Instant::now() + Duration::from_secs(12))
            .err()
            .unwrap();
        assert_eq!(error.code, "schema");
    }
    assert_eq!(runner.calls.lock().unwrap().len(), 3);
    assert_eq!(
        cli.usage("A", std::time::Instant::now()).err().unwrap().code,
        "timeout"
    );
}

#[test]
fn partial_failure_distinguishes_current_and_retained_windows() {
    use token_usage_lib::live::{FetchError, Fetched};
    let tmp = tempfile::tempdir().unwrap();
    let mut cfg = config(tmp.path());
    let start = at("2026-10-29T00:00:00Z");
    let clock = TestClock::new(start);
    cfg.clock = clock.clone();
    fs::write(cfg.codex[0].join("auth.json"), codex_auth("a@x.com", "A", "T")).unwrap();
    let mut backend = Backend::new(cfg, codex_only(97.0));
    backend.refresh_now(true);
    clock.set(start + 30_000);
    let (_, ticket) = backend.begin(Provider::Codex, true).unwrap();
    clock.set(start + 31_000);
    let current = json!({"id":"other","label":"주간","utilization":10,"origin":"api","observedAt":"2026-10-29T00:00:31Z"});
    backend.finish(
        ticket,
        Ok(Fetched {
            windows: vec![current],
            partial_error: Some(FetchError::new("cli", "부분 실패", true)),
            cli_failed: true,
            ..Default::default()
        }),
    );
    let snap = backend.snapshot();
    let p = provider(&snap, "codex");
    assert_eq!(p["windows"][0]["freshness"], "fresh");
    assert_eq!(p["windows"][1]["freshness"], "stale");
    assert!(p["retryAt"].is_null());

    let auth = backend.config.codex[0].join("auth.json");
    fs::write(&auth, codex_auth("b@x.com", "B", "T2")).unwrap();
    backend.snapshot();
    fs::write(&auth, codex_auth("a@x.com", "A", "T3")).unwrap();
    let returned = backend.snapshot();
    let windows = &provider(&returned, "codex")["windows"];
    assert_eq!(windows[0]["freshness"], "fresh");
    assert_eq!(windows[1]["freshness"], "stale");
    assert!(Monitor::default().check(&returned["providers"]).is_empty());
    let fresh = backend.refresh_now(true);
    assert_eq!(provider(&fresh, "codex")["windows"][0]["freshness"], "fresh");
}

#[test]
fn partial_fetch_retains_error_backoff_and_original_success_time() {
    use token_usage_lib::live::{FetchError, Fetched};
    let tmp = tempfile::tempdir().unwrap();
    let mut cfg = config(tmp.path());
    let start = at("2026-10-29T00:00:00Z");
    let clock = TestClock::new(start);
    cfg.clock = clock.clone();
    fs::write(cfg.codex[0].join("auth.json"), codex_auth("c@x.com", "acct", "T")).unwrap();
    let mut b = Backend::new(cfg, codex_only(97.0));
    let first = b.refresh_now(true);
    clock.set(start + 180_000);
    let (_, ticket) = b.begin(Provider::Codex, true).unwrap();
    let mut error = FetchError::new("rate_limited", "test", true);
    error.retry_after = Some(3600);
    let mut cached = provider(&first, "codex")["windows"].as_array().unwrap().clone();
    cached[0]["origin"] = json!("cli");
    b.finish(
        ticket,
        Ok(Fetched {
            windows: cached,
            partial_error: Some(error),
            ..Default::default()
        }),
    );
    let snap = b.snapshot();
    let p = provider(&snap, "codex");
    assert_eq!(p["lastSuccessAt"], provider(&first, "codex")["lastSuccessAt"]);
    assert_eq!(p["windows"][0]["freshness"], "stale");
    assert_eq!(p["error"]["code"], "rate_limited");
    assert_eq!(p["retryAt"], "2026-10-29T01:03:00.000Z");
    assert!(b.begin(Provider::Codex, true).is_none());
    clock.set(start + 3_779_999);
    assert!(
        b.begin(Provider::Codex, true).is_none(),
        "server delay is not capped at 15 minutes"
    );
    clock.set(start + 3_780_000);
    assert!(b.begin(Provider::Codex, true).is_some());
}

#[test]
fn server_deadline_survives_wall_clock_changes() {
    struct Clocks {
        wall: Arc<TestClock>,
        tick: Arc<TestClock>,
    }
    impl token_usage_lib::clock::Clock for Clocks {
        fn now_ms(&self) -> i64 {
            token_usage_lib::clock::Clock::now_ms(self.wall.as_ref())
        }
        fn monotonic_ms(&self) -> i64 {
            token_usage_lib::clock::Clock::now_ms(self.tick.as_ref())
        }
    }
    let tmp = tempfile::tempdir().unwrap();
    let mut cfg = config(tmp.path());
    let start = at("2026-10-29T00:00:00Z");
    let wall = TestClock::new(start);
    let tick = TestClock::new(0);
    cfg.clock = Arc::new(Clocks {
        wall: wall.clone(),
        tick: tick.clone(),
    });
    fs::write(cfg.codex[0].join("auth.json"), codex_auth("a@x.com", "A", "T")).unwrap();
    let mut backend = Backend::new(
        cfg,
        mock(|_| {
            Ok(Response {
                status: 429,
                retry_after: Some(60),
                body: None,
            })
        }),
    );
    backend.refresh_now(true);
    wall.set(start + 3_600_000);
    assert!(backend.begin(Provider::Codex, true).is_none());
    wall.set(start - 3_600_000);
    tick.set(60_000);
    assert!(backend.begin(Provider::Codex, true).is_some());
}

#[test]
fn retry_after_accepts_seconds_http_dates_and_never_rounds_early() {
    use token_usage_lib::http::retry_after;
    let now = at("2026-10-29T00:00:00.500Z");
    assert_eq!(retry_after("3600", now), Some(3600));
    assert_eq!(retry_after("Thu, 29 Oct 2026 01:00:00 GMT", now), Some(3600));
    assert_eq!(retry_after("Wed, 28 Oct 2026 00:00:00 GMT", now), Some(0));
    assert_eq!(retry_after("nonsense", now), None);
    assert_eq!(retry_after("-1", now), None);
    assert_eq!(retry_after("18446744073709551615", now), Some(u64::MAX));
}

#[test]
fn profile_rate_limit_does_not_throttle_usage() {
    let tmp = tempfile::tempdir().unwrap();
    let mut cfg = config(tmp.path());
    cfg.clock = TestClock::new(now_ms());
    claude_login(&cfg.claude[0], "a@x.com", "uuid-a", "A");
    let mut b = Backend::new(cfg, offline());
    let (_, ticket) = b.begin(Provider::Claude, true).unwrap();
    assert!(b.start_profile(&ticket));
    let mut error = token_usage_lib::live::FetchError::new("rate_limited", "제한", true);
    error.retry_after = Some(3600);
    b.finish_profile(ticket.clone(), Err(error));
    b.finish(ticket, Ok(Default::default()));
    assert!(!b.begin(Provider::Claude, true).unwrap().0.want_profile);
}

#[test]
fn claude_usage_returns_before_profile_and_profile_is_bound_to_exact_login() {
    use std::sync::mpsc;
    use token_usage_lib::live::{fetch, fetch_profile};
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    claude_login(&cfg.claude[0], "a@x.com", "uuid-a", "A");
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let release_rx = Mutex::new(release_rx);
    let http = mock(move |r| {
        if r.url.ends_with("/profile") {
            entered_tx.send(()).unwrap();
            release_rx
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(5))
                .unwrap();
            ok(
                json!({"account":{"uuid":"uuid-a","email":"a@x.com"},"organization":{"uuid":"org","name":"Verified"}}),
            )
        } else {
            ok(json!({"five_hour":{"utilization":30}}))
        }
    });
    let mut b = Backend::new(cfg.clone(), http.clone());
    b.saving = true;
    let (job, ticket) = b.begin(Provider::Claude, true).unwrap();
    assert!(b.start_profile(&ticket));
    assert!(!b.start_profile(&ticket));
    std::thread::scope(|s| {
        let profile_job = job.clone();
        let profile_http = http.clone();
        let handle = s.spawn(move || fetch_profile(profile_http.as_ref(), &profile_job));
        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        // This would block under the old join; the profile is still waiting above.
        let usage = fetch(http.as_ref(), &cfg, &job, now_ms()).unwrap();
        b.finish(ticket.clone(), Ok(usage));
        assert_eq!(
            provider(&b.snapshot(), "claude")["windows"][0]["utilization"],
            30.0
        );
        let pending = b.snapshot();
        assert!(provider(&pending, "claude")["activeAccountId"].is_null());
        assert!(provider(&pending, "claude")["account"].is_null());
        assert!(Monitor::default().check(&pending["providers"]).is_empty());
        assert_eq!(b.saved_count().unwrap(), 0, "local profile alone is not proof");
        release_tx.send(()).unwrap();
        assert!(b.finish_profile(ticket, handle.join().unwrap()));
    });
    assert_eq!(
        provider(&b.snapshot(), "claude")["accounts"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let stored = Store::new(&cfg.data).get(Provider::Claude, "uuid-a:org").unwrap();
    assert_eq!(stored.windows[0]["utilization"], 30.0);
    assert!(stored.checked_at.is_some());
    // Same account id, newly rotated token: old quota and profile answers must be discarded.
    let (_, ticket) = b.begin(Provider::Claude, true).unwrap();
    claude_login(&cfg.claude[0], "a@x.com", "uuid-a", "NEW-TOKEN");
    assert!(!b.finish_profile(
        ticket.clone(),
        Ok(json!({"accountId":"uuid-a","organizationId":"org"}))
    ));
    b.finish(
        ticket,
        Ok(token_usage_lib::live::Fetched {
            windows: vec![json!({"id":"bad","utilization":99})],
            ..Default::default()
        }),
    );
    assert_eq!(provider(&b.snapshot(), "claude")["windows"][0]["id"], "five_hour");
    assert!(
        b.begin(Provider::Claude, true).unwrap().0.want_profile,
        "new token needs new profile proof"
    );
}

#[test]
fn unverified_quota_cannot_replace_a_saved_accounts_reading() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    let home = &cfg.claude[0];
    claude_login(home, "a@x.com", "uuid-a", "A");
    let store = Store::new(&cfg.data);
    save_current(&cfg, &store, Provider::Claude);
    let original = vec![json!({"id":"old","label":"이전","utilization":10})];
    store
        .record_success(Provider::Claude, "uuid-a:org", &original, "2026-10-29T00:00:00Z")
        .unwrap();
    fs::write(
        home.join(".credentials.json"),
        json!({"claudeAiOauth":{"accessToken":"B"}}).to_string(),
    )
    .unwrap();
    let mut b = Backend::new(cfg, mock(|_| ok(json!({"five_hour":{"utilization":99}}))));
    b.saving = true;
    let (job, ticket) = b.begin(Provider::Claude, true).unwrap();
    let result = fetch(&b, &b.config, &job);
    b.finish(ticket.clone(), result);
    assert!(!b.finish_profile(ticket, Ok(json!({"accountId":"uuid-b", "organizationId":"org"}))));
    let snap = b.snapshot();
    let claude = provider(&snap, "claude");
    assert!(claude["activeAccountId"].is_null());
    assert_eq!(
        claude["commandSource"],
        json!({"home": claude["home"], "activeAccountId": "uuid-a:org"})
    );
    let expected = serde_json::from_value(claude["commandSource"].clone()).unwrap();
    assert!(
        token_usage_lib::accounts::command_source(&b.config, Provider::Claude, None, Some(&expected)).is_ok()
    );
    assert!(Monitor::default().check(&snap["providers"]).is_empty());
    assert_eq!(
        store.get(Provider::Claude, "uuid-a:org").unwrap().windows,
        original
    );
}

#[test]
fn a_long_paused_claude_transition_cannot_overwrite_a_saved_account() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    let store = Store::new(&cfg.data);
    claude_login(&cfg.claude[0], "a@x.com", "uuid-a", "TOKEN-A");
    save_current(&cfg, &store, Provider::Claude);
    // Token B is written but the local profile still names A; settle_ms is already zero.
    fs::write(
        cfg.claude[0].join(".credentials.json"),
        json!({"claudeAiOauth":{"accessToken":"TOKEN-B"}}).to_string(),
    )
    .unwrap();
    let mut mixed = active_login(&cfg, Provider::Claude, None).unwrap().unwrap();
    assert!(mixed.settled);
    assert!(!mixed.verify_claude_profile(&json!({"accountId":"uuid-b","organizationId":"org"})));
    assert!(store.capture(&mixed).is_err());
    assert!(
        store.get(Provider::Claude, "uuid-a:org").unwrap().files[".credentials.json"].contains("TOKEN-A")
    );
    // It is safe to retain the refreshed token only after the same identity is confirmed.
    assert!(mixed.verify_claude_profile(&json!({"accountId":"uuid-a","organizationId":"org"})));
    store.capture(&mixed).unwrap();
    assert!(
        store.get(Provider::Claude, "uuid-a:org").unwrap().files[".credentials.json"].contains("TOKEN-B")
    );
}

#[test]
fn claude_capture_requires_a_matching_explicit_organization() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    let home = &cfg.claude[0];
    claude_login(home, "a@x", "a", "A");
    let store = Store::new(&cfg.data);
    save_current(&cfg, &store, Provider::Claude);
    let profile = claude_config_file(home);
    let mut raw: Value = serde_json::from_slice(&fs::read(&profile).unwrap()).unwrap();
    raw["oauthAccount"]
        .as_object_mut()
        .unwrap()
        .remove("organizationUuid");
    fs::write(profile, raw.to_string()).unwrap();
    let mut login = active_login(&cfg, Provider::Claude, None).unwrap().unwrap();
    assert!(!login.verify_claude_profile(&json!({"accountId":"a","organizationId":"other"})));
    assert!(store.capture(&login).is_err());
    assert_eq!(store.count().unwrap(), 1);
}

#[test]
fn missing_codex_token_is_not_a_switchable_account() {
    let files = [(
        "auth.json".into(),
        json!({"tokens":{"account_id":"a","id_token":jwt(json!({"email":"a@x.com"}))}}).to_string(),
    )]
    .into();
    assert!(token_usage_lib::accounts::parse_login(Provider::Codex, Path::new(""), &files, None).is_err());
}

#[cfg(windows)]
#[test]
fn thirty_second_agy_does_not_block_codex_publication_or_local_settings() {
    // This target belongs only to this TempDir; it is never gemini:antigravity.
    struct Credential(String);
    impl Drop for Credential {
        fn drop(&mut self) {
            let _ = agy::delete_blob(&self.0);
        }
    }
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    assert!(agy::read_blob(&cfg.agy_target).unwrap().is_none());
    let _credential = Credential(cfg.agy_target.clone());
    agy::write_blob(
        &cfg.agy_target,
        br#"{"access_token":"FAKE-AGY","refresh_token":"FAKE-REFRESH"}"#,
    )
    .unwrap();
    fs::write(cfg.codex[0].join("auth.json"), codex_auth("a@x.com", "a", "A")).unwrap();
    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let http = mock(move |r| {
        if r.url.contains("mock.invalid") {
            entered_tx.send(()).unwrap();
            // Deliberately hostile transport ignores its requested deadline.
            sleep(Duration::from_secs(30));
            Err(Failure::Timeout)
        } else {
            sleep(Duration::from_millis(100));
            ok(codex_usage(10.0))
        }
    });
    let backend = Arc::new(Mutex::new(Backend::new(cfg.clone(), http)));
    let slow = {
        let backend = backend.clone();
        let config = cfg.clone();
        std::thread::spawn(move || {
            let (job, ticket) = backend.lock().unwrap().begin(Provider::Agy, true).unwrap();
            let http = backend.lock().unwrap().http.clone();
            let result = token_usage_lib::live::fetch(http.as_ref(), &config, &job, now_ms());
            backend.lock().unwrap().finish(ticket, result);
        })
    };
    entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let (job, ticket) = backend.lock().unwrap().begin(Provider::Codex, true).unwrap();
    let http = backend.lock().unwrap().http.clone();
    let result = token_usage_lib::live::fetch(http.as_ref(), &cfg, &job, now_ms());
    let received = std::time::Instant::now();
    backend.lock().unwrap().finish(ticket, result);
    let snap = backend.lock().unwrap().snapshot();
    let publish_ms = received.elapsed().as_millis();
    assert!(publish_ms < 500);
    assert_eq!(provider(&snap, "agy")["fetchState"], "loading");
    assert_eq!(provider(&snap, "codex")["windows"][0]["freshness"], "fresh");
    let settings_start = std::time::Instant::now();
    {
        let mut backend = backend.lock().unwrap();
        backend.interval_secs = 30;
        backend
            .set_pin(
                Provider::Codex,
                Some(&token_usage_lib::paths::display(&cfg.codex[0])),
            )
            .unwrap();
        backend.snapshot();
    }
    let settings_ms = settings_start.elapsed().as_millis();
    assert!(settings_ms < 500);
    eprintln!("R08 timing: agy_delay_ms=30000 codex_http_ms=100 backend_publish_ms={publish_ms} backend_settings_ms={settings_ms}");
    slow.join().unwrap();
}

#[test]
fn failed_usage_history_write_is_reported_and_clears_after_retry() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    fs::write(cfg.codex[0].join("auth.json"), codex_auth("a@x.com", "a", "A")).unwrap();
    let mut backend = Backend::new(cfg.clone(), codex_only(20.0));
    backend.saving = true;
    backend.snapshot();
    let path = walk(&cfg.data.join("accounts")).pop().unwrap();
    let mut permissions = fs::metadata(&path).unwrap().permissions();
    permissions.set_readonly(true);
    fs::set_permissions(&path, permissions.clone()).unwrap();
    let failed = backend.refresh_now(true);
    #[allow(clippy::permissions_set_readonly_false)]
    permissions.set_readonly(false);
    fs::set_permissions(&path, permissions).unwrap();
    assert!(provider(&failed, "codex")["storageError"].is_string());
    assert_eq!(
        provider(&failed, "codex")["windows"][0]["utilization"],
        20.0,
        "live data remains useful"
    );
    let retried = backend.refresh_now(true);
    assert!(provider(&retried, "codex")["storageError"].is_null());
    assert_eq!(
        Store::new(&cfg.data)
            .get(Provider::Codex, "a:a@x.com")
            .unwrap()
            .windows
            .len(),
        1
    );
}

#[cfg(windows)]
#[test]
#[ignore = "subprocess fixture for the process runner"]
fn process_fixture() {
    use std::io::Write;
    use std::os::windows::process::CommandExt;
    use std::process::Command;
    match fs::read_to_string("fixture-mode").as_deref() {
        Ok("hello") => println!("fixture-hello"),
        Ok("large") => {
            let _ = std::io::stdout().write_all(&vec![b'x'; 1_100_000]);
            sleep(Duration::from_secs(60));
        }
        Ok(mode @ ("parent" | "failing-parent")) => {
            let mut command = Command::new(std::env::current_exe().unwrap());
            command
                .args(["--ignored", "--exact", "process_fixture", "--nocapture"])
                .env("TOKEN_USAGE_TEST_LEAF", "1")
                .creation_flags(0x0800_0000);
            if std::env::var_os("TOKEN_USAGE_TEST_LEAF").is_some() {
                sleep(Duration::from_secs(60));
            } else {
                let mut child = command.spawn().unwrap();
                fs::write("child.pid", child.id().to_string()).unwrap();
                if mode == "failing-parent" {
                    std::process::exit(7);
                }
                child.wait().unwrap();
            }
        }
        _ => {}
    }
}

#[cfg(windows)]
#[test]
fn process_runner_bounds_output_time_and_terminates_owned_descendants() {
    use token_usage_lib::process::{run, RunError};
    let tmp = tempfile::tempdir().unwrap();
    let exe = std::env::current_exe().unwrap();
    let args = ["--ignored", "--exact", "process_fixture", "--nocapture"];
    let invoke = |mode: &str, timeout| {
        fs::write(tmp.path().join("fixture-mode"), mode).unwrap();
        run(&exe, &args, tmp.path(), timeout)
    };
    assert!(invoke("hello", Duration::from_secs(10))
        .unwrap()
        .contains("fixture-hello"));
    assert_eq!(invoke("large", Duration::from_secs(10)), Err(RunError::Output));
    let start = std::time::Instant::now();
    let result = invoke("parent", Duration::from_secs(4));
    assert_eq!(result, Err(RunError::Timeout));
    assert!(start.elapsed() < Duration::from_secs(8));
    let assert_leaf_exited = || unsafe {
        let pid: u32 = fs::read_to_string(tmp.path().join("child.pid"))
            .unwrap()
            .parse()
            .unwrap();
        use windows_sys::Win32::{
            Foundation::{CloseHandle, WAIT_OBJECT_0},
            System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE},
        };
        let handle = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if !handle.is_null() {
            let exited = WaitForSingleObject(handle, 5000);
            CloseHandle(handle);
            assert_eq!(
                exited, WAIT_OBJECT_0,
                "owned descendant must not outlive the deadline"
            );
        }
    };
    assert_leaf_exited();
    fs::remove_file(tmp.path().join("child.pid")).unwrap();
    let start = std::time::Instant::now();
    assert_eq!(
        invoke("failing-parent", Duration::from_secs(15)),
        Err(RunError::Failed)
    );
    assert!(start.elapsed() < Duration::from_secs(10));
    assert_leaf_exited();
}

#[cfg(windows)]
#[test]
fn locked_saved_account_delete_fails_then_recovers_without_losing_recovery_journal() {
    use std::os::windows::fs::OpenOptionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    fs::write(cfg.codex[0].join("auth.json"), codex_auth("a@x.com", "a", "A")).unwrap();
    let store = Store::new(&cfg.data);
    save_current(&cfg, &store, Provider::Codex);
    forge_journal(
        &cfg,
        "codex",
        json!({"provider":"codex", "targetKey":"a", "createdAt":"now", "changes":[]}),
    );
    let path = walk(&cfg.data.join("accounts")).pop().unwrap();
    let locked = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(path)
        .unwrap();
    assert!(store.clear().is_err());
    assert_eq!(store.count().unwrap(), 1);
    drop(locked);
    store.clear().unwrap();
    assert_eq!(store.count().unwrap(), 0);
    assert!(
        store.recovery_pending(Provider::Codex),
        "OFF retains encrypted recovery until recovered"
    );
    store.recover(&cfg, Provider::Codex).unwrap();
    assert!(!store.recovery_pending(Provider::Codex));
}

#[test]
fn corrupt_done_marker_does_not_block_journal_recovery() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    let home = &cfg.claude[0];
    let store = Store::new(&cfg.data);
    claude_login(home, "a@x.com", "uuid-a", "CA");
    save_current(&cfg, &store, Provider::Claude);
    claude_login(home, "b@x.com", "uuid-b", "CB");
    save_current(&cfg, &store, Provider::Claude);
    let profile_before = fs::read(claude_config_file(home)).unwrap();
    let creds_before = fs::read(home.join(".credentials.json")).unwrap();

    assert!(
        store
            .switch_and_crash(&cfg, Provider::Claude, "uuid-a:org")
            .unwrap_err()
            .recovery_needed
    );
    let done_path = cfg.data.join("recovery/claude.done");
    // Corrupt non-UTF8 / non-DPAPI bytes in `.done` must be ignored so recovery still completes.
    fs::write(&done_path, [0xff, 0x00, 0xfe, 0x42]).unwrap();

    store.recover(&cfg, Provider::Claude).unwrap();
    assert!(!store.recovery_pending(Provider::Claude));
    assert!(!done_path.exists());
    assert_eq!(fs::read(claude_config_file(home)).unwrap(), profile_before);
    assert_eq!(fs::read(home.join(".credentials.json")).unwrap(), creds_before);
}

#[test]
fn open_snapshot_rejects_unsealed_v2_plus_and_ignores_unsealed_v3_claude_profile() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    let store = Store::new(&cfg.data);

    // 1) schemaVersion >= 2 without `sealed` must be rejected (never loaded as plaintext).
    for version in [2u32, 3, 4] {
        let key = format!("v{version}:u@x.com");
        plant_saved(
            &cfg,
            "codex",
            &key,
            json!({"auth.json": codex_auth("u@x.com", &format!("v{version}"), "PLAIN")}),
            json!({"schemaVersion": version}),
        );
        assert!(
            store.get(Provider::Codex, &key).is_none(),
            "schemaVersion {version} plaintext must be rejected"
        );
        assert!(store.switch(&cfg, Provider::Codex, &key, None).is_err());
    }
    let entries = store.entries(Provider::Codex).unwrap();
    assert_eq!(entries.len(), 3);
    assert!(entries
        .iter()
        .all(|e| matches!(e, token_usage_lib::accounts::Entry::Unreadable { .. })));

    // 2) schemaVersion >= 3 must NOT fall back to unsealed outer `claudeAccount`.
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    let claude_key = "uuid-forged:org";
    let creds = json!({"claudeAiOauth": {"accessToken": "TOK"}}).to_string();
    let sealed_payload = json!({"files": {".credentials.json": creds}, "claudeAccount": null});
    let sealed =
        URL_SAFE_NO_PAD.encode(token_usage_lib::secure::seal(sealed_payload.to_string().as_bytes()).unwrap());
    let path = cfg.data.join("accounts/claude").join(format!(
        "{}.json",
        &token_usage_lib::accounts::sha(claude_key)[..24]
    ));
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(
        &path,
        json!({
            "schemaVersion": 3,
            "key": claude_key,
            "savedAt": "2026-10-12T00:00:00Z",
            "fingerprint": "f",
            "sealed": sealed,
            "claudeAccount": {"emailAddress": "forged@x.com", "accountUuid": "uuid-forged", "organizationUuid": "org"}
        })
        .to_string(),
    )
    .unwrap();
    let opened = store.get(Provider::Claude, claude_key).unwrap();
    assert!(
        opened.claude_account.is_none(),
        "schema >= 3 must ignore outer unsealed claudeAccount"
    );
    assert!(store.switch(&cfg, Provider::Claude, claude_key, None).is_err());
}

#[cfg(windows)]
#[test]
fn recovery_allows_case_and_extended_prefix_paths_and_zero_applied_omits_rollback_suffix() {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    use sha2::{Digest, Sha256};

    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    let auth = cfg.codex[0].join("auth.json");
    let before = codex_auth("a@x.com", "a", "BEFORE");
    let after = codex_auth("b@x.com", "b", "AFTER");
    fs::write(&auth, &after).unwrap();

    // Journal path uses uppercase drive/path and \\?\ prefix; allowed() must match via same_path.
    let prefixed_upper = format!(
        r"\\?\{}",
        token_usage_lib::paths::display(&auth).to_ascii_uppercase()
    );
    forge_journal(
        &cfg,
        "codex",
        json!({
            "provider": "codex",
            "targetKey": "b:b@x.com",
            "createdAt": "2026-10-12T00:00:00Z",
            "changes": [{
                "kind": "file",
                "path": prefixed_upper,
                "before": URL_SAFE_NO_PAD.encode(before.as_bytes()),
                "after": format!("{:x}", Sha256::digest(after.as_bytes()))
            }]
        }),
    );
    let store = Store::new(&cfg.data);
    store.recover(&cfg, Provider::Codex).unwrap();
    assert_eq!(fs::read_to_string(&auth).unwrap(), before);

    // When the very first write fails (applied == 0), switch error must not falsely claim rollback.
    save_current(&cfg, &store, Provider::Codex);
    fs::write(&auth, &after).unwrap();
    save_current(&cfg, &store, Provider::Codex);
    let mut perms = fs::metadata(&auth).unwrap().permissions();
    perms.set_readonly(true);
    fs::set_permissions(&auth, perms.clone()).unwrap();
    let err = store
        .switch(&cfg, Provider::Codex, "a:a@x.com", None)
        .unwrap_err();
    #[allow(clippy::permissions_set_readonly_false)]
    perms.set_readonly(false);
    fs::set_permissions(&auth, perms).unwrap();
    assert!(!err.recovery_needed);
    assert!(
        !err.message.at(Locale::Ko).contains("되돌렸습니다"),
        "applied == 0 must not append rollback text: {}",
        err.message
    );
}

#[cfg(windows)]
#[path = "native/upgrade_v010.rs"]
mod upgrade_v010;
