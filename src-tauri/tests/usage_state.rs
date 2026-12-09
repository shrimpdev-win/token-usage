use std::{fs, path::Path, sync::Arc};

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde_json::{json, Value};
use token_usage_lib::{
    i18n::{with_locale, Locale, Text},
    accounts::{iso, now_ms}, backend::Backend, clock::SystemClock, http::{Failure, Http, Request, Response},
    live::{codex_windows, window_for_id, FetchError, Fetched}, monitor::Monitor, paths::Config, provider::Provider,
};

struct NoNetwork;
impl Http for NoNetwork {
    fn send(&self, _: Request) -> Result<Response, Failure> { panic!("unexpected network request") }
}

fn backend(root: &Path) -> Backend {
    let home = root.join("codex");
    fs::create_dir(&home).unwrap();
    let config = Config {
        codex: vec![home], claude: vec![], default_claude_home: None, agy: vec![], live_usage: true,
        data: root.join("data"), agy_target: "unused-fixture".into(), agy_running: || Ok(false), cloud_code_hosts: vec![],
        agy_cli: None, clock: Arc::new(SystemClock), userinfo_url: None, custom_homes: Default::default(), allow_agy_cli: true, auto_discover: false, login_settle_ms: 0,
    };
    Backend::new(config, Arc::new(NoNetwork))
}

fn login(backend: &Backend, subject: &str) {
    let claims = json!({"sub":subject,"email":format!("{subject}@example.invalid")});
    let id_token = format!("e30.{}.test", URL_SAFE_NO_PAD.encode(claims.to_string()));
    let bytes = json!({"tokens":{"id_token":id_token,"access_token":"fixture","account_id":"workspace"}});
    fs::write(backend.config.codex[0].join("auth.json"), bytes.to_string()).unwrap();
}

fn codex(snapshot: &Value) -> &Value {
    snapshot["providers"].as_array().unwrap().iter().find(|p| p["provider"] == "codex").unwrap()
}

#[test]
fn saved_view_joins_an_active_quota_request_without_queueing_another() {
    let root = tempfile::tempdir().unwrap();
    let mut backend = backend(root.path());
    login(&backend, "active");
    assert!(backend.begin_current_saved_check(Provider::Codex).is_none());
    backend.saving = true;
    backend.remote_enabled = false;
    assert!(backend.begin_current_saved_check(Provider::Codex).is_none());
    backend.remote_enabled = true;
    let (_, ticket) = backend.begin(Provider::Codex, true).unwrap();
    assert!(backend.begin_current_saved_check(Provider::Codex).is_none());
    assert_eq!(codex(&backend.snapshot())["checkingSavedAccounts"], true);
    assert!(backend.finish(ticket, Err(FetchError::new("network", "fixture", true))).is_none());
    assert_eq!(codex(&backend.snapshot())["checkingSavedAccounts"], false);
}

#[test]
fn monitor_save_reports_a_failed_write_and_can_be_retried() {
    let root = tempfile::tempdir().unwrap();
    let parent = root.path().join("data");
    let path = parent.join("monitor.json");
    let monitor = Monitor::default();
    fs::write(&parent, b"occupied").unwrap();
    assert!(monitor.save(&path).is_err());
    fs::remove_file(&parent).unwrap();
    fs::create_dir(&parent).unwrap();
    monitor.save(&path).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&fs::read(path).unwrap()).unwrap(), serde_json::to_value(&monitor).unwrap());
}

#[test]
fn account_round_trip_keeps_the_failed_observation_stale_until_success() {
    let dir = tempfile::tempdir().unwrap();
    let mut b = backend(dir.path());
    login(&b, "first");
    let at = iso(now_ms());
    let fetched = || Fetched {
        windows: vec![json!({"id":"primary","label":"한도","source":"live","utilization":99,"observedAt":at})],
        account: json!({"plan":"service-tier"}), ..Default::default()
    };
    let (_, ticket) = b.begin(Provider::Codex, true).unwrap();
    b.finish(ticket, Ok(fetched()));
    assert_eq!(codex(&b.snapshot())["windows"][0]["freshness"], "fresh");
    let (_, ticket) = b.begin(Provider::Codex, true).unwrap();
    b.finish(ticket, Err(FetchError::new("schema", "fixture", false)));
    assert_eq!(codex(&b.snapshot())["windows"][0]["freshness"], "stale");
    login(&b, "other");
    assert!(codex(&b.snapshot())["windows"].as_array().unwrap().is_empty());
    login(&b, "first");
    let returned = b.snapshot();
    assert_eq!(codex(&returned)["windows"][0]["freshness"], "stale");
    assert_eq!(codex(&returned)["windows"][0]["observedAt"], at);
    assert!(Monitor::default().check(&returned["providers"]).is_empty());
    let (_, ticket) = b.begin(Provider::Codex, true).unwrap();
    b.finish(ticket, Ok(fetched()));
    assert_eq!(codex(&b.snapshot())["windows"][0]["freshness"], "fresh");
}

#[test]
fn invalid_codex_store_keeps_one_issue_id_and_localizes_the_write_restriction() {
    let dir = tempfile::tempdir().unwrap();
    let mut b = backend(dir.path());
    login(&b, "first");
    fs::write(b.config.codex[0].join("config.toml"), "cli_auth_credentials_store = 'unknown'").unwrap();
    let snapshot = |b: &mut Backend, locale| with_locale(locale, || codex(&b.snapshot()).clone());
    let baseline = snapshot(&mut b, Locale::Ko);
    assert!(baseline["issueIds"]["auth"].is_string());
    for locale in [Locale::Ko, Locale::En, Locale::Zh, Locale::Ja] {
        let state = snapshot(&mut b, locale);
        assert_eq!(state["issueIds"]["auth"], baseline["issueIds"]["auth"]);
        assert_eq!(state["authError"], Text::CodexModeUnsupported.at(locale));
        let actions = &state["accountActions"];
        assert_eq!(actions["reason"], state["authError"]);
        assert_eq!((actions["save"].as_bool(), actions["switch"].as_bool(), actions["remove"].as_bool()),
            (Some(false), Some(false), Some(false)));
    }
}

#[test]
fn service_plan_survives_late_capture_and_empty_responses() {
    let dir = tempfile::tempdir().unwrap();
    let mut b = backend(dir.path());
    login(&b, "first");
    let (_, ticket) = b.begin(Provider::Codex, true).unwrap();
    b.finish(ticket, Ok(Fetched { account: json!({"plan":"original"}), ..Default::default() }));
    b.saving = true;
    assert_eq!(codex(&b.snapshot())["accounts"][0]["plan"], "original");
    for plan in [json!("updated"), json!(""), Value::Null] {
        let (_, ticket) = b.begin(Provider::Codex, true).unwrap();
        b.finish(ticket, Ok(Fetched { account: json!({"plan":plan}), ..Default::default() }));
        assert_eq!(codex(&b.snapshot())["accounts"][0]["plan"], "updated");
    }
}

#[test]
fn a_quota_keeps_its_id_when_its_sibling_disappears() {
    let row = |model| json!({"metered_feature":"shared","normal_model_slug":model,"limit_name":"Review",
        "rate_limit":{"primary_window":{"used_percent":50,"window_minutes":300}}});
    let both = codex_windows(&json!({"additional_rate_limits":[row("one"),row("two")]}), 0);
    let single = codex_windows(&json!({"additional_rate_limits":[row("two")]}), 0);
    assert_eq!(both[1]["id"], single[0]["id"]);
    assert_ne!(both[0]["id"], both[1]["id"]);
    assert!(window_for_id(&both, "shared.primary").is_none());
    assert!(window_for_id(&single, "shared.primary").is_none());
    let old = both[1]["legacyIds"][0].as_str().unwrap();
    assert_eq!(window_for_id(&single, old), single.first());
}

#[test]
fn disabled_notifications_track_recovery_without_consuming_the_next_alert() {
    let mut monitor = Monitor::default();
    let sample = |remaining| json!([{"provider":"codex","activeAccountId":"a","windows":[{
        "id":"week","freshness":"fresh","utilization":100 - remaining}]}]);
    assert_eq!(monitor.check(&sample(4)).len(), 1);
    for remaining in [40, 4] {
        assert!(monitor.observe_at(&sample(remaining), now_ms(), &chrono::Utc, false, |_| panic!("muted")).is_none());
    }
    assert_eq!(monitor.check(&sample(4)).len(), 1);
    assert!(monitor.check(&sample(4)).is_empty());
    let exhausted = with_locale(Locale::Ko, || Monitor::default().check(&sample(0)));
    assert!(exhausted[0].title.starts_with("한도 소진"));
}

#[test]
fn tray_failures_are_cleared_by_the_corresponding_setting_only() {
    let dir = tempfile::tempdir().unwrap();
    let mut b = backend(dir.path());
    b.set_setting_error("interval", Some("polling".into()));
    b.set_setting_error("autostart", Some("startup".into()));
    b.set_setting_error("interval", None);
    let status = b.snapshot();
    assert_eq!(status["notices"].as_array().unwrap().len(), 1);
    assert_eq!(status["notices"][0]["message"], "startup");
    b.set_setting_error("autostart", None);
    assert!(b.snapshot()["notices"].as_array().unwrap().is_empty());
}

#[test]
fn autostart_tray_and_read_errors_share_one_source_and_stay_synced() {
    let dir = tempfile::tempdir().unwrap();
    let mut b = backend(dir.path());
    b.set_setting_error("interval", Some("interval-fail".into()));
    b.set_setting_error("autostart", Some("read-fail".into()));
    // Repeated publish with the same error must not duplicate the notice or change its id.
    let first_id = b.snapshot()["notices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["source"] == "setting:autostart")
        .unwrap()["id"]
        .as_u64()
        .unwrap();
    b.update_autostart_error(Some("read-fail".into()));
    let after_same = b.snapshot();
    let autostart_notices: Vec<_> = after_same["notices"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|n| n["source"] == "setting:autostart")
        .collect();
    assert_eq!(autostart_notices.len(), 1);
    assert_eq!(autostart_notices[0]["id"].as_u64().unwrap(), first_id);

    // Succeeding autostart read clears the tray autostart notice while preserving interval notice.
    b.update_autostart_error(None);
    let after_clear = b.snapshot();
    let notices = after_clear["notices"].as_array().unwrap();
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0]["source"], "setting:interval");

    // Clearing via set_setting_error("autostart", None) also resets autostart_error so a later error reappears.
    b.update_autostart_error(Some("later-fail".into()));
    assert_eq!(b.snapshot()["notices"].as_array().unwrap().len(), 2);
    b.set_setting_error("autostart", None);
    assert_eq!(b.snapshot()["notices"].as_array().unwrap().len(), 1);
    b.update_autostart_error(Some("later-fail".into()));
    assert_eq!(b.snapshot()["notices"].as_array().unwrap().len(), 2);
}

#[cfg(windows)]
struct TemporaryCredential(String);

#[cfg(windows)]
impl Drop for TemporaryCredential {
    fn drop(&mut self) { let _ = token_usage_lib::agy::delete_blob(&self.0); }
}

#[cfg(windows)]
impl TemporaryCredential {
    fn rotate(&self, n: u32) {
        let token = json!({"access_token":format!("access-{n}"),"refresh_token":format!("refresh-{n}")});
        token_usage_lib::agy::write_blob(&self.0, token.to_string().as_bytes()).unwrap();
    }
}

#[cfg(windows)]
fn opaque_backend(dir: &Path) -> (Backend, TemporaryCredential) {
    let mut b = backend(dir);
    b.config.agy = vec![dir.to_owned()];
    b.config.userinfo_url = Some("https://fixture.invalid/userinfo".into());
    b.config.agy_target = format!("token-usage-test:{}", dir.file_name().unwrap().to_string_lossy());
    assert!(token_usage_lib::agy::read_blob(&b.config.agy_target).unwrap().is_none());
    let target = TemporaryCredential(b.config.agy_target.clone());
    (b, target)
}

#[cfg(windows)]
#[test]
fn opaque_agy_requires_current_userinfo_and_reuses_the_confirmed_account_after_rotation() {
    use token_usage_lib::accounts::subject_key;
    let dir = tempfile::tempdir().unwrap();
    let (mut b, target) = opaque_backend(dir.path());
    let info = || Ok(json!({"email":"sample@example.invalid","subject":"same-google-user"}));
    let key = subject_key("google", &["same-google-user"]);
    target.rotate(1);
    let (_, off) = b.begin(Provider::Agy, true).unwrap();
    b.finish(off.clone(), Ok(Fetched::default()));
    assert!(b.finish_profile(off, info()));
    b.saving = true;
    let pending_status = b.snapshot();
    let actions = &pending_status["providers"][2]["accountActions"];
    assert_eq!((actions["save"].as_bool(), actions["switch"].as_bool(), actions["remove"].as_bool()), (Some(false), Some(false), Some(true)));
    assert!(b.switch(Provider::Agy, "fixture").unwrap_err().message.at(Locale::Ko).contains("현재 계정을 확인"));
    let (job, pending) = b.begin(Provider::Agy, true).unwrap();
    assert!(job.want_email, "opt-in rechecks a previously displayed email");
    target.rotate(2);
    assert!(!b.finish_profile(pending.clone(), info()), "old credential cannot bind a new one");
    b.finish(pending, Ok(Fetched::default()));
    for n in [2, 3] {
        target.rotate(n);
        let (_, ticket) = b.begin(Provider::Agy, true).unwrap();
        b.finish(ticket.clone(), Ok(Fetched { account: json!({"plan":"fixture-plan"}), ..Default::default() }));
        assert!(b.finish_profile(ticket, info()));
        let state = b.snapshot();
        let agy = state["providers"].as_array().unwrap().iter().find(|p| p["provider"] == "agy").unwrap();
        assert_eq!(agy["activeAccountId"], key);
        assert_eq!(agy["commandSource"]["activeAccountId"], key);
        assert_eq!(agy["accounts"].as_array().unwrap().len(), 1);
        assert_eq!(agy["accounts"][0]["plan"], "fixture-plan");
        b = Backend::new(b.config.clone(), Arc::new(NoNetwork));
        b.saving = true;
    }
    let state = b.snapshot();
    assert_eq!(state["providers"][2]["activeAccountId"], key);
    assert_eq!(state["providers"][2]["accounts"].as_array().unwrap().len(), 1);
}

#[cfg(windows)]
#[test]
fn agy_confirmation_preserves_quota_history_failure_and_alert_delivery() {
    let dir = tempfile::tempdir().unwrap();
    let (mut b, target) = opaque_backend(dir.path());
    b.saving = true;
    let info = || Ok(json!({"email":"sample@example.invalid","subject":"fixture-google-user"}));
    let mut monitor = Monitor::default();
    let mut deliveries = 0;
    let at = now_ms() - 4_000;
    let row = |id: &str, used: u32, when| json!({"id":id,"label":id,"source":"live","origin":"api","utilization":used,"observedAt":iso(when)});
    target.rotate(1);
    let (_, t) = b.begin(Provider::Agy, true).unwrap();
    b.finish(t.clone(), Ok(Fetched { windows: vec![row("5h", 96, at), row("week", 30, at), row("old", 20, at)], ..Default::default() }));
    let pending = b.snapshot();
    assert_eq!(pending["providers"][2]["windows"][0]["utilization"], 96);
    assert!(pending["providers"][2]["activeAccountId"].is_null());
    assert!(pending["providers"][2]["commandSource"]["activeAccountId"].as_str().unwrap().starts_with("refresh:"));
    assert!(b.finish_profile(t, info()));
    for state in [pending, b.snapshot(), b.snapshot()] {
        monitor.deliver_at(&state["providers"], now_ms(), &chrono::Utc, |_| { deliveries += 1; Ok(()) });
    }
    assert_eq!(deliveries, 1);

    // First recover disk-only history during promotion, then on a regular partial read after restart.
    for (round, rotation) in [true, false].into_iter().enumerate() {
        b = Backend::new(b.config.clone(), Arc::new(NoNetwork));
        b.saving = true;
        if rotation { target.rotate(2); }
        let (_, t) = b.begin(Provider::Agy, true).unwrap();
        let when = at + 1000 * (round as i64 + 1);
        b.finish(t.clone(), Ok(Fetched {
            windows: vec![row("5h", 40, when)], partial_error: Some(FetchError::new("partial", "fixture", false)),
            disabled_ids: ["old".to_owned()].into_iter().collect(), ..Default::default()
        }));
        if rotation {
            assert_eq!(b.snapshot()["providers"][2]["windows"].as_array().unwrap().len(), 1);
            assert!(b.finish_profile(t, info()));
        }
        let state = b.snapshot();
        let agy = &state["providers"][2];
        assert_eq!(agy["error"]["code"], "partial");
        for windows in [&agy["windows"], &agy["accounts"][0]["windows"]] {
            let rows = windows.as_array().unwrap();
            assert_eq!(rows.len(), 2);
            let weekly = window_for_id(rows, "week").unwrap();
            assert_eq!(weekly["observedAt"], iso(at));
            assert_eq!(weekly["freshness"], "stale");
            assert_eq!(window_for_id(rows, "5h").unwrap()["observedAt"], iso(when));
            assert!(window_for_id(rows, "old").is_none());
        }
    }

    target.rotate(3);
    let (_, t) = b.begin(Provider::Agy, true).unwrap();
    b.finish(t.clone(), Err(FetchError::new("auth", "fixture", false)));
    let attempt = b.snapshot()["providers"][2]["lastAttemptAt"].clone();
    assert!(b.finish_profile(t, info()));
    let state = b.snapshot();
    let agy = &state["providers"][2];
    assert_eq!(agy["lastAttemptAt"], attempt);
    assert_eq!(agy["error"]["code"], "auth");
    assert!(agy["windows"].as_array().unwrap().iter().all(|w| w["freshness"] == "stale"));
    let (_, t) = b.begin(Provider::Agy, true).unwrap();
    b.finish(t, Ok(Fetched { windows: vec![row("5h", 10, now_ms())], ..Default::default() }));
    let state = b.snapshot();
    assert!(state["providers"][2]["error"].is_null());
    assert_eq!(state["providers"][2]["windows"][0]["freshness"], "fresh");
}
