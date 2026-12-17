use super::*;

#[test]
fn resume_requires_consent_an_interval_and_provider_opt_in() {
    let root = tempfile::tempdir().unwrap();
    let mut backend = Backend::new(test_codex_config(root.path()), Arc::new(TokenMockHttp::new(&[])));
    let provider = Provider::Codex;
    backend.remote_enabled = false;
    assert!(!backend.auto_poll_enabled(provider));
    backend.remote_enabled = true;
    backend.interval_secs = 0;
    assert!(!backend.auto_poll_enabled(provider));
    backend.interval_secs = 60;
    backend.polling_disabled.insert(provider);
    assert!(!backend.auto_poll_enabled(provider));
    assert!(backend.auto_poll_enabled(Provider::Claude));
    backend.polling_disabled.remove(&provider);
    assert!(backend.auto_poll_enabled(provider));
}

#[test]
fn only_explicit_refresh_bypasses_the_agy_cli_cache() {
    use crate::agy::CliCache;
    for cause in [
        Refresh::Open,
        Refresh::Scheduled,
        Refresh::Resume,
        Refresh::Requested(false),
    ] {
        assert_eq!(cause.cli_cache(), CliCache::Reuse);
    }
    assert_eq!(Refresh::Requested(true).cli_cache(), CliCache::Bypass);
}

#[test]
fn a_saved_check_joins_the_new_account_when_the_previous_job_is_still_running() {
    assert_saved_check_restarts_with("two");
}

#[test]
fn a_saved_check_uses_rotated_credentials_even_before_the_next_snapshot() {
    assert_saved_check_restarts_with("one");
}

fn assert_saved_check_restarts_with(next_subject: &str) {
    let root = tempfile::tempdir().unwrap();
    let cfg = test_codex_config(root.path());
    let store = Store::new(&cfg.data);
    let first = save_codex_account(&cfg, &store, "one", "old");
    let p = Provider::Codex;
    let mut backend = Backend::new(cfg.clone(), Arc::new(TokenMockHttp::new(&[])));
    backend.saving = true;
    let (_, ticket) = backend.begin(p, true).unwrap();
    let second = save_codex_account(&cfg, &store, next_subject, "new");
    assert_eq!(backend.active_in_flight_key(p), Some(first.as_str()));
    assert!(backend.begin_current_saved_check(p).is_none());
    assert!(backend
        .begin_saved_accounts_check_except(p, Some(&first))
        .is_empty());
    let (job, next) = backend
        .finish_and_continue(ticket, Ok(Fetched::default()))
        .unwrap();
    assert_eq!(job.token.as_deref(), Some("new"));
    assert_eq!(next.account(), second);
    assert_eq!(codex_provider(&backend.snapshot())["checkingSavedAccounts"], true);
    assert!(backend
        .finish_and_continue(next, Ok(Fetched::default()))
        .is_none());
    assert_eq!(
        codex_provider(&backend.snapshot())["checkingSavedAccounts"],
        false
    );
}

#[test]
fn hidden_providers_are_excluded_from_global_refresh_and_keep_their_polling_choice() {
    let root = tempfile::tempdir().unwrap();
    let cfg = test_codex_config(root.path());
    save_codex_account(&cfg, &Store::new(&cfg.data), "one", "fixture-token");
    let http = Arc::new(TokenMockHttp::new(&[]));
    let mut backend = Backend::new(cfg, http.clone());
    let p = Provider::Codex;
    let mut settings = crate::Settings::default();
    settings.hidden_providers.insert(p.id().into());
    settings.apply_refresh_preferences(&mut backend);
    assert_eq!(backend.visible_providers(), [Provider::Claude, Provider::Agy]);
    for cause in [Refresh::Open, Refresh::Scheduled, Refresh::Resume] {
        assert!(backend.begin_for(p, cause).is_none());
    }
    backend.refresh_now(true);
    assert!(http.recorded_tokens().is_empty());
    assert_eq!(backend.schedule(p).0, None);

    settings.hidden_providers.clear();
    settings.polling_disabled.insert(p.id().into());
    settings.apply_refresh_preferences(&mut backend);
    assert_eq!(backend.visible_providers(), Provider::ALL);
    assert!(backend.begin_for(p, Refresh::Resume).is_none());
    backend.refresh_now(true);
    assert_eq!(http.recorded_tokens(), ["fixture-token"]);
    assert_eq!(backend.schedule(p).0, None);
    settings.polling_disabled.clear();
    settings.interval_secs = 0;
    settings.apply_refresh_preferences(&mut backend);
    assert!(backend.begin_for(p, Refresh::Open).is_none());
    assert!(backend.begin(p, true).is_some());
}

#[test]
fn repeated_resume_broadcasts_neither_queue_nor_retry_within_the_cache_window() {
    let root = tempfile::tempdir().unwrap();
    let cfg = test_codex_config(root.path());
    save_codex_account(&cfg, &Store::new(&cfg.data), "one", "token");
    let mut backend = Backend::new(cfg, Arc::new(TokenMockHttp::new(&[])));
    let p = Provider::Codex;
    let (_, ticket) = backend.begin_for(p, Refresh::Resume).unwrap();
    assert!(backend.begin_for(p, Refresh::Resume).is_none());
    assert!(backend.finish(ticket, Ok(Fetched::default())).is_none());
    assert!(backend.begin_for(p, Refresh::Resume).is_none());
    assert!(backend.begin(p, true).is_some(), "manual refresh stays available");
}

#[test]
fn a_coalesced_manual_request_stays_busy_until_its_follow_up_finishes() {
    let root = tempfile::tempdir().unwrap();
    let cfg = test_codex_config(root.path());
    save_codex_account(&cfg, &Store::new(&cfg.data), "one", "token");
    let mut backend = Backend::new(cfg, Arc::new(TokenMockHttp::new(&[])));
    let p = Provider::Codex;
    let (_, ticket) = backend.begin(p, true).unwrap();
    for _ in 0..20 {
        assert!(backend.begin(p, true).is_none());
    }
    let (_, next) = backend
        .finish_and_continue(ticket, Ok(Fetched::default()))
        .unwrap();
    assert_eq!(codex_provider(&backend.snapshot())["fetchState"], "loading");
    assert!(backend
        .finish_and_continue(next, Ok(Fetched::default()))
        .is_none());
    assert_eq!(codex_provider(&backend.snapshot())["fetchState"], "idle");
}

struct TestClock(std::sync::atomic::AtomicI64);

impl crate::clock::Clock for TestClock {
    fn now_ms(&self) -> i64 {
        self.0.load(std::sync::atomic::Ordering::Relaxed)
    }
}

#[test]
fn an_unadorned_429_blocks_manual_saved_and_resume_requests_but_not_forever() {
    let root = tempfile::tempdir().unwrap();
    let mut cfg = test_codex_config(root.path());
    let start = 1_700_000_000_000;
    let clock = Arc::new(TestClock(start.into()));
    cfg.clock = clock.clone();
    save_codex_account(&cfg, &Store::new(&cfg.data), "one", "token");
    let mut backend = Backend::new(cfg, Arc::new(TokenMockHttp::new(&[])));
    backend.saving = true;
    let p = Provider::Codex;
    let (_, ticket) = backend.begin(p, true).unwrap();
    assert!(backend.begin(p, true).is_none());
    let limited = FetchError::new("rate_limited", T::RateLimited, true);
    assert!(backend.finish_and_continue(ticket, Err(limited)).is_none());
    assert_eq!(backend.skip_reason(&[p]), "backoff");
    assert!(backend.begin(p, true).is_none());
    assert!(backend.begin_for(p, Refresh::Resume).is_none());
    assert!(backend.begin_current_saved_check(p).is_none());
    assert!(backend.begin_saved_accounts_check(p).is_empty());
    let delay = backend.schedule(p).0.unwrap();
    assert!((30_000..=36_000).contains(&delay));
    clock.0.store(start + delay, std::sync::atomic::Ordering::Relaxed);
    assert!(backend.begin_for(p, Refresh::Scheduled).is_some());
}

#[test]
fn enabling_the_cli_makes_an_expired_agy_login_eligible_without_losing_backoff() {
    let root = tempfile::tempdir().unwrap();
    let mut backend = Backend::new(test_codex_config(root.path()), Arc::new(TokenMockHttp::new(&[])));
    let p = Provider::Agy;
    let tick = backend.config.clock.monotonic_ms();
    let st = backend.state(p);
    st.account = Some("account".into());
    st.attempt_account = st.account.clone();
    st.last_attempt_tick = Some(tick);
    st.error = Some(crate::agy::expired_error());
    st.server_holds.insert("account".into(), tick + 600_000);
    assert_eq!(backend.schedule(p).0, None);
    backend.set_allow_agy_cli(true);
    assert!(backend.schedule(p).0.is_some_and(|ms| ms > 0));
    backend.state(p).server_holds.clear();
    assert_eq!(backend.schedule(p).0, Some(0));
}

#[test]
fn resume_retries_an_enabled_provider_without_a_scheduled_deadline() {
    let root = tempfile::tempdir().unwrap();
    let mut cfg = test_codex_config(root.path());
    let clock = Arc::new(TestClock(1_700_000_000_000.into()));
    cfg.clock = clock.clone();
    let provider = Provider::Codex;
    let auth = json!({"tokens":{"account_id":"fixture-account","access_token":"fixture-token"}});
    std::fs::write(cfg.codex[0].join("auth.json"), auth.to_string()).unwrap();
    let mut backend = Backend::new(cfg, Arc::new(TokenMockHttp::new(&[])));
    let (_, mut ticket) = backend.begin_for(provider, Refresh::Requested(true)).unwrap();
    for code in ["disabled", "auth", "expired"] {
        backend.finish(ticket, Err(FetchError::new(code, "fixture", false)));
        assert_eq!(backend.schedule(provider).0, None, "{code}");
        assert!(backend.auto_poll_enabled(provider), "{code}");
        clock.0.fetch_add(CACHE_MS, std::sync::atomic::Ordering::Relaxed);
        (_, ticket) = backend.begin_for(provider, Refresh::Resume).unwrap();
    }
}

#[test]
fn manual_refresh_distinguishes_an_unreadable_login_from_a_missing_login() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("claude");
    std::fs::create_dir(&home).unwrap();
    let config = Config {
        claude: vec![home.clone()],
        default_claude_home: None,
        codex: vec![],
        agy: vec![],
        custom_homes: Default::default(),
        live_usage: false,
        allow_agy_cli: false,
        data: root.path().join("data"),
        agy_target: "unused-fixture".into(),
        agy_running: || Ok(false),
        cloud_code_hosts: vec![],
        agy_cli: None,
        clock: Arc::new(crate::clock::SystemClock),
        userinfo_url: None,
        auto_discover: false,
        login_settle_ms: 0,
    };
    let mut backend = Backend::new(config, Arc::new(crate::http::Reqwest::default()));
    let file = home.join(".credentials.json");
    std::fs::write(&file, b"{").unwrap();
    assert!(backend.begin(Provider::Claude, true).is_none());
    assert_eq!(backend.skip_reason(&[Provider::Claude]), "read_error");
    std::fs::remove_file(file).unwrap();
    assert!(backend.begin(Provider::Claude, true).is_none());
    assert_eq!(backend.skip_reason(&[Provider::Claude]), "no_login");
}

#[test]
fn cached_alias_arrays_must_only_contain_strings() {
    let mut saved = crate::accounts::Snapshot::default();
    for (legacy, valid) in [
        (json!(["v1"]), true),
        (json!(["v1", 1]), true),
        (json!([42]), false),
        (json!([]), false),
        (json!("v1"), false),
    ] {
        saved.windows = vec![json!({"id":"w", "label":"week", "utilization":23, "legacyIds":legacy})];
        let cached = local_windows(&saved, Provider::Codex, 100, 60);
        assert_eq!(cached[0].get("legacyIds").cloned(), valid.then(|| json!(["v1"])));
        assert_eq!(
            crate::live::window_for_id(&cached, "v1"),
            valid.then(|| &cached[0])
        );
    }
}

#[test]
fn server_hold_is_bounded_to_one_hour() {
    let mut holds = HashMap::new();
    assert_eq!(remember_hold(&mut holds, "a", 123, u64::MAX), 3_600_123);
}

struct TokenMockHttp {
    tokens: std::sync::Mutex<Vec<String>>,
    usage_by_token: HashMap<String, f64>,
}

impl TokenMockHttp {
    fn new(entries: &[(&str, f64)]) -> Self {
        Self {
            tokens: std::sync::Mutex::new(Vec::new()),
            usage_by_token: entries.iter().map(|(k, v)| ((*k).to_owned(), *v)).collect(),
        }
    }

    fn recorded_tokens(&self) -> Vec<String> {
        self.tokens.lock().unwrap().clone()
    }
}

impl Http for TokenMockHttp {
    fn send(&self, request: crate::http::Request) -> Result<crate::http::Response, crate::http::Failure> {
        let token = request.bearer.clone();
        self.tokens.lock().unwrap().push(token.clone());
        let used = *self.usage_by_token.get(&token).unwrap_or(&0.0);
        Ok(crate::http::Response {
            status: 200,
            retry_after: None,
            body: Some(json!({
                "plan_type": "plus",
                "rate_limit": {
                    "primary_window": {
                        "used_percent": used,
                        "window_minutes": 300,
                        "resets_at": "2099-01-01T00:00:00Z"
                    }
                }
            })),
        })
    }
}

fn test_codex_config(root: &std::path::Path) -> Config {
    let home = root.join("codex");
    std::fs::create_dir_all(&home).unwrap();
    Config {
        claude: vec![],
        default_claude_home: None,
        codex: vec![home],
        agy: vec![],
        custom_homes: Default::default(),
        live_usage: true,
        allow_agy_cli: false,
        data: root.join("data"),
        agy_target: "unused-fixture".into(),
        agy_running: || Ok(false),
        cloud_code_hosts: vec![],
        agy_cli: None,
        clock: Arc::new(crate::clock::SystemClock),
        userinfo_url: None,
        auto_discover: false,
        login_settle_ms: 0,
    }
}

fn save_codex_account(cfg: &Config, store: &Store, subject: &str, token: &str) -> String {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    let claims = json!({
        "sub": subject,
        "email": format!("{subject}@example.invalid")
    });
    let id_token = format!("e30.{}.test", URL_SAFE_NO_PAD.encode(claims.to_string()));
    let auth = json!({
        "tokens": {
            "id_token": id_token,
            "access_token": token,
            "account_id": format!("ws-{subject}")
        }
    });
    let home = &cfg.codex[0];
    std::fs::write(home.join("auth.json"), auth.to_string()).unwrap();
    let login = crate::accounts::read_login(Provider::Codex, home, cfg)
        .unwrap()
        .unwrap();
    let key = login.key.clone().unwrap();
    store.capture(&login).unwrap();
    key
}

fn codex_provider(snapshot: &Value) -> &Value {
    snapshot["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["provider"] == "codex")
        .unwrap()
}

#[test]
fn saved_accounts_check_except_updates_inactive_account_without_duplicating_active() {
    let root = tempfile::tempdir().unwrap();
    let cfg = test_codex_config(root.path());
    let store = Store::new(&cfg.data);
    let inactive_key = save_codex_account(&cfg, &store, "inactive", "tok-inactive");
    let active_key = save_codex_account(&cfg, &store, "active", "tok-active");

    let http = Arc::new(TokenMockHttp::new(&[
        ("tok-inactive", 42.5),
        ("tok-active", 15.0),
    ]));
    let mut backend = Backend::new(cfg.clone(), http.clone());
    backend.saving = true;

    let (active_job, active_ticket) = backend.begin_current_saved_check(Provider::Codex).unwrap();
    assert_eq!(active_ticket.account(), active_key);
    assert_eq!(
        backend.active_in_flight_key(Provider::Codex),
        Some(active_key.as_str())
    );

    let saved_jobs =
        backend.begin_saved_accounts_check_except(Provider::Codex, Some(active_ticket.account()));
    assert_eq!(saved_jobs.len(), 1);
    assert_eq!(saved_jobs[0].0, inactive_key);
    assert!(backend
        .begin_saved_accounts_check_except(Provider::Codex, Some(active_ticket.account()))
        .is_empty());
    assert_eq!(codex_provider(&backend.snapshot())["checkingSavedAccounts"], true);

    let saved_results: Vec<_> = saved_jobs
        .into_iter()
        .map(|(key, job)| {
            (
                key,
                crate::live::fetch_guarded(http.as_ref(), &cfg, &job, cfg.clock.now_ms()),
            )
        })
        .collect();
    backend.finish_saved_accounts_check(Provider::Codex, saved_results);
    assert_eq!(http.recorded_tokens(), vec!["tok-inactive"]);
    assert_eq!(codex_provider(&backend.snapshot())["checkingSavedAccounts"], true);

    let active_result = crate::live::fetch_guarded(http.as_ref(), &cfg, &active_job, cfg.clock.now_ms());
    assert!(backend.finish(active_ticket, active_result).is_none());

    let snap = backend.snapshot();
    let codex = codex_provider(&snap);
    assert_eq!(codex["checkingSavedAccounts"], false);
    assert_eq!(http.recorded_tokens(), vec!["tok-inactive", "tok-active"]);

    let accounts = codex["accounts"].as_array().unwrap();
    assert_eq!(accounts.len(), 2);
    let inactive = accounts.iter().find(|a| a["id"] == inactive_key).unwrap();
    assert_eq!(inactive["current"], false);
    assert!(inactive["checkedAt"].as_str().is_some_and(|s| !s.is_empty()));
    assert_eq!(inactive["plan"], "plus");
    assert_eq!(inactive["windows"][0]["utilization"], 42.5);

    let active = accounts.iter().find(|a| a["id"] == active_key).unwrap();
    assert_eq!(active["current"], true);
    assert_eq!(active["windows"][0]["utilization"], 15.0);
}

#[test]
fn finish_saved_accounts_check_respects_saving_off_and_removed_accounts() {
    // Case 1: account saving disabled + store cleared while saved check is in flight.
    let root = tempfile::tempdir().unwrap();
    let cfg = test_codex_config(root.path());
    let store = Store::new(&cfg.data);
    let inactive_key = save_codex_account(&cfg, &store, "inactive", "tok-inactive");
    let active_key = save_codex_account(&cfg, &store, "active", "tok-active");

    let http = Arc::new(TokenMockHttp::new(&[("tok-inactive", 63.0)]));
    let mut backend = Backend::new(cfg.clone(), http.clone());
    backend.saving = true;

    let saved_jobs = backend.begin_saved_accounts_check_except(Provider::Codex, Some(&active_key));
    assert_eq!(saved_jobs.len(), 1);
    assert_eq!(saved_jobs[0].0, inactive_key);
    assert_eq!(codex_provider(&backend.snapshot())["checkingSavedAccounts"], true);

    let results: Vec<_> = saved_jobs
        .into_iter()
        .map(|(key, job)| {
            (
                key,
                crate::live::fetch_guarded(http.as_ref(), &cfg, &job, cfg.clock.now_ms()),
            )
        })
        .collect();

    backend.saving = false;
    backend.clear_accounts().unwrap();
    assert_eq!(backend.saved_count().unwrap(), 0);

    backend.finish_saved_accounts_check(Provider::Codex, results);
    let snap = backend.snapshot();
    assert_eq!(codex_provider(&snap)["checkingSavedAccounts"], false);
    assert_eq!(backend.saved_count().unwrap(), 0);
    assert!(codex_provider(&snap)["accounts"].as_array().unwrap().is_empty());

    // Case 2: one inactive account removed while saving stays enabled; removed account is not resurrected.
    let root2 = tempfile::tempdir().unwrap();
    let cfg2 = test_codex_config(root2.path());
    let store2 = Store::new(&cfg2.data);
    let removed_key = save_codex_account(&cfg2, &store2, "removed", "tok-removed");
    let kept_key = save_codex_account(&cfg2, &store2, "kept", "tok-kept");
    let active_key2 = save_codex_account(&cfg2, &store2, "active", "tok-active");

    let http2 = Arc::new(TokenMockHttp::new(&[("tok-removed", 88.0), ("tok-kept", 27.5)]));
    let mut backend2 = Backend::new(cfg2.clone(), http2.clone());
    backend2.saving = true;

    let saved_jobs2 = backend2.begin_saved_accounts_check_except(Provider::Codex, Some(&active_key2));
    assert_eq!(saved_jobs2.len(), 2);

    let results2: Vec<_> = saved_jobs2
        .into_iter()
        .map(|(key, job)| {
            (
                key,
                crate::live::fetch_guarded(http2.as_ref(), &cfg2, &job, cfg2.clock.now_ms()),
            )
        })
        .collect();

    backend2.remove(Provider::Codex, &removed_key).unwrap();
    assert_eq!(backend2.saved_count().unwrap(), 2);

    backend2.finish_saved_accounts_check(Provider::Codex, results2);
    let snap2 = backend2.snapshot();
    let codex2 = codex_provider(&snap2);
    assert_eq!(codex2["checkingSavedAccounts"], false);
    assert_eq!(backend2.saved_count().unwrap(), 2);
    let accounts2 = codex2["accounts"].as_array().unwrap();
    assert_eq!(accounts2.len(), 2);
    assert!(accounts2.iter().all(|a| a["id"] != removed_key));
    let kept = accounts2.iter().find(|a| a["id"] == kept_key).unwrap();
    assert!(kept["checkedAt"].as_str().is_some_and(|s| !s.is_empty()));
    assert_eq!(kept["windows"][0]["utilization"], 27.5);
}
