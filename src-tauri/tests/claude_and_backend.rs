use serde_json::json;
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicI64, AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use token_usage_lib::{
    accounts::{active_login, Store},
    agy,
    backend::{Backend, CACHE_MS},
    clock::Clock,
    http::{Failure, Http, Request, Response},
    i18n::Locale,
    live::{fetch, fetch_profile, FetchError, Fetched, Job},
    paths::{display, Config, AGY_TARGET},
    provider::Provider,
};

struct TestClock(AtomicI64);
impl TestClock {
    fn new(ms: i64) -> Arc<Self> {
        Arc::new(Self(AtomicI64::new(ms)))
    }
    fn set(&self, ms: i64) {
        self.0.store(ms, Ordering::Relaxed);
    }
}
impl Clock for TestClock {
    fn now_ms(&self) -> i64 {
        self.0.load(Ordering::Relaxed)
    }
    fn monotonic_ms(&self) -> i64 {
        self.0.load(Ordering::Relaxed)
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

fn isolated_config(root: &Path, clock: Arc<TestClock>) -> Config {
    let claude = root.join("claude/.claude");
    let codex = root.join("codex");
    let agy = root.join("agy");
    for d in [&claude, &codex, &agy] {
        fs::create_dir_all(d).unwrap();
    }
    let target = format!(
        "session-manager-claude-test:{}",
        root.file_name().unwrap().to_string_lossy()
    );
    assert_ne!(target, AGY_TARGET);
    Config {
        claude: vec![claude],
        default_claude_home: None,
        codex: vec![codex],
        agy: vec![agy],
        live_usage: true,
        data: root.join("data"),
        agy_target: target,
        agy_running: || Ok(false),
        cloud_code_hosts: vec!["https://mock.invalid".into()],
        agy_cli: None,
        clock,
        userinfo_url: None,
        custom_homes: Default::default(),
        allow_agy_cli: true,
        auto_discover: false,
        login_settle_ms: 0,
    }
}

fn write_claude(home: &Path, token: &str, expires_at: i64, with_profile: bool) {
    fs::write(
        home.join(".credentials.json"),
        json!({
            "claudeAiOauth": {
                "accessToken": token,
                "refreshToken": format!("{token}-refresh"),
                "expiresAt": expires_at,
                "subscriptionType": "max",
                "accountUuid": "uuid-cred",
                "organizationUuid": "org-cred"
            }
        })
        .to_string(),
    )
    .unwrap();
    if with_profile {
        fs::write(
            home.join(".claude.json"),
            json!({
                "oauthAccount": {
                    "emailAddress": "u@example.com",
                    "accountUuid": "uuid-1",
                    "organizationUuid": "org-1",
                    "organizationName": "Org 1"
                }
            })
            .to_string(),
        )
        .unwrap();
    }
}

#[test]
fn an_old_profile_cannot_hold_or_release_a_new_credentials_slot() {
    let tmp = tempfile::tempdir().unwrap();
    let start = 1_700_000_000_000;
    let cfg = isolated_config(tmp.path(), TestClock::new(start));
    let p = Provider::Claude;
    let mut backend = Backend::new(cfg.clone(), mock(|_| panic!("unexpected network request")));
    write_claude(&cfg.claude[0], "old", start + 60_000, true);
    let (_, old) = backend.begin(p, true).unwrap();
    assert!(backend.start_profile(&old));
    assert!(backend.finish(old.clone(), Ok(Fetched::default())).is_none());

    write_claude(&cfg.claude[0], "new", start + 60_000, true);
    let (_, current) = backend.begin(p, true).unwrap();
    assert!(backend.start_profile(&current));
    let profile = json!({"accountId":"uuid-1", "organizationId":"org-1", "email":"u@example.com"});
    assert!(!backend.finish_profile(old, Ok(profile.clone())));
    assert!(
        !backend.start_profile(&current),
        "the newer profile is still in flight"
    );
    assert!(backend.finish_profile(current.clone(), Ok(profile)));
    backend.finish(current, Ok(Fetched::default()));
    let (job, _) = backend.begin(p, true).unwrap();
    assert!(!job.want_profile);
}

#[test]
fn claude_expired_token_uses_injected_clock_still_queries_and_accepts_200() {
    let tmp = tempfile::tempdir().unwrap();
    // Far in the past relative to real wall clock (Nov 2023) so this fails if SystemClock/now_ms() is used.
    let clock = TestClock::new(1_700_002_000_000);
    let cfg = isolated_config(tmp.path(), clock.clone());
    write_claude(&cfg.claude[0], "TOKEN-PAST", 1_700_001_000_000, true);

    let login = active_login(&cfg, Provider::Claude, None).unwrap().unwrap();
    assert!(
        login.expired,
        "expiresAt < injected clock must mark login expired"
    );

    let http = mock(|r| {
        assert!(r.url.contains("api.anthropic.com/api/oauth/usage"));
        Ok(Response {
            status: 200,
            retry_after: None,
            body: Some(json!({"five_hour": {"utilization": 25.0, "resets_at": "2026-12-01T00:00:00Z"}})),
        })
    });
    let job = Job {
        provider: Provider::Claude,
        token: login.token.clone(),
        account_id: None,
        expired: login.expired,
        want_profile: true,
        agy_project: None,
        want_email: false,
    };
    let fetched = fetch(http.as_ref(), &cfg, &job, clock.now_ms()).unwrap();
    assert_eq!(http.calls.lock().unwrap().len(), 1);
    assert_eq!(fetched.windows.len(), 1);
    assert_eq!(fetched.windows[0]["id"], "five_hour");
}

#[test]
fn claude_401_splits_expired_and_auth_by_expiry_flag() {
    let tmp = tempfile::tempdir().unwrap();
    let clock = TestClock::new(2_000_000);
    let cfg = isolated_config(tmp.path(), clock.clone());
    let http = mock(|_| {
        Ok(Response {
            status: 401,
            retry_after: None,
            body: None,
        })
    });

    let expired_job = Job {
        provider: Provider::Claude,
        token: Some("EXPIRED-TOK".into()),
        account_id: None,
        expired: true,
        want_profile: false,
        agy_project: None,
        want_email: false,
    };
    let err = fetch(http.as_ref(), &cfg, &expired_job, clock.now_ms())
        .err()
        .unwrap();
    assert_eq!(err.code, "expired");
    assert!(!err.retryable);
    assert!(err.message.at(Locale::Ko).contains("Claude Code"));

    let mut fresh_job = expired_job;
    fresh_job.expired = false;
    let err = fetch(http.as_ref(), &cfg, &fresh_job, clock.now_ms())
        .err()
        .unwrap();
    assert_eq!(err.code, "auth");
    assert!(!err.retryable);
    assert!(err.message.at(Locale::Ko).contains("Claude Code"));
    assert_eq!(http.calls.lock().unwrap().len(), 2);
}

#[test]
fn backend_stops_auto_polling_after_non_retryable_error_until_login_changes_or_forced() {
    let tmp = tempfile::tempdir().unwrap();
    let clock = TestClock::new(1_700_002_000_000);
    let cfg = isolated_config(tmp.path(), clock.clone());
    write_claude(&cfg.claude[0], "TOK-1", 1_700_001_000_000, true);

    let http = mock(|_| {
        Ok(Response {
            status: 401,
            retry_after: None,
            body: None,
        })
    });
    let mut backend = Backend::new(cfg.clone(), http.clone());

    let (job, ticket) = backend.begin(Provider::Claude, false).unwrap();
    let res = fetch(http.as_ref(), &cfg, &job, clock.now_ms());
    assert_eq!(res.as_ref().err().unwrap().code, "expired");
    backend.finish(ticket, res);

    // Even well after CACHE_MS, automatic polling must not re-hit the server for the same credentials.
    clock.set(1_700_002_000_000 + CACHE_MS + 60_000);
    assert!(backend.begin(Provider::Claude, false).is_none());

    assert_eq!(backend.schedule(Provider::Claude).0, None);
    assert_eq!(
        provider_entry(&backend.snapshot(), "claude")["resetAlertsPaused"],
        true
    );
    // Forced refresh is still allowed immediately.
    let (forced_job, forced_ticket) = backend.begin(Provider::Claude, true).unwrap();
    let res = fetch(http.as_ref(), &cfg, &forced_job, clock.now_ms());
    backend.finish(forced_ticket, res);
    assert!(backend.begin(Provider::Claude, false).is_none());

    let (_, ticket) = backend.begin(Provider::Claude, true).unwrap();
    backend.finish(ticket, Err(FetchError::new("forbidden", "Denied", false)));
    assert!(backend.begin(Provider::Claude, false).is_none());
    let snapshot = backend.snapshot();
    let claude = provider_entry(&snapshot, "claude");
    assert_eq!(claude["error"]["code"], "forbidden");
    assert_eq!(claude["resetAlertsPaused"], false);

    // Updating the credential file changes login_revision and immediately resumes auto-polling.
    write_claude(&cfg.claude[0], "TOK-2", 1_700_009_000_000, true);
    let (next_job, _) = backend.begin(Provider::Claude, false).unwrap();
    assert!(!next_job.expired);
    assert_eq!(next_job.token.as_deref(), Some("TOK-2"));
}

#[test]
fn partial_non_retryable_error_does_not_halt_automatic_polling() {
    let tmp = tempfile::tempdir().unwrap();
    let clock = TestClock::new(2_000_000);
    let cfg = isolated_config(tmp.path(), clock.clone());
    write_claude(&cfg.claude[0], "TOK-1", 9_000_000, true);

    let http = mock(|_| {
        Ok(Response {
            status: 200,
            retry_after: None,
            body: Some(json!({})),
        })
    });
    let mut backend = Backend::new(cfg, http);

    let (_, ticket) = backend.begin(Provider::Claude, false).unwrap();
    let partial = Fetched {
        windows: vec![json!({"id": "five_hour", "label": "5시간", "utilization": 10.0, "source": "live"})],
        account: json!({}),
        agy_project: None,
        partial_error: Some(FetchError::new("cli_unavailable", "CLI 없음", false)),
        disabled_ids: Default::default(),
        cli_failed: true,
    };
    backend.finish(ticket, Ok(partial));

    clock.set(2_000_000 + CACHE_MS + 1_000);
    assert!(backend.begin(Provider::Claude, false).is_some());
}

#[test]
fn claude_credentials_uuid_fallback_identifies_login_without_allowing_profileless_capture() {
    let tmp = tempfile::tempdir().unwrap();
    let clock = TestClock::new(2_000_000);
    let cfg = isolated_config(tmp.path(), clock);
    write_claude(&cfg.claude[0], "TOK-ONLY", 9_000_000, false);

    let login = active_login(&cfg, Provider::Claude, None).unwrap().unwrap();
    assert_eq!(login.key.as_deref(), Some("uuid-cred:org-cred"));
    assert!(login.claude_account.is_none());

    let store = Store::new(&cfg.data);
    assert!(
        store.capture(&login).is_err(),
        "capture/switch still requires .claude.json oauthAccount"
    );

    let mut backend = Backend::new(cfg, mock(|_| Err(Failure::Network)));
    let snap = backend.snapshot();
    let claude = snap["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["provider"] == "claude")
        .unwrap();
    assert_eq!(claude["authState"], "ok");
}

#[test]
fn agy_expired_job_without_cli_still_returns_expired_without_http() {
    let tmp = tempfile::tempdir().unwrap();
    let clock = TestClock::new(2_000_000);
    let cfg = isolated_config(tmp.path(), clock.clone());
    let http = mock(|_| panic!("HTTP must not be called for expired agy without CLI"));
    let job = Job {
        provider: Provider::Agy,
        token: Some("EXPIRED-AGY".into()),
        account_id: None,
        expired: true,
        want_profile: false,
        agy_project: None,
        want_email: false,
    };
    let err = fetch(http.as_ref(), &cfg, &job, clock.now_ms()).err().unwrap();
    assert_eq!(err.code, "expired");
    assert!(!err.retryable);
    assert_eq!(http.calls.lock().unwrap().len(), 0);
}

#[test]
fn provider_labels_match_app_and_cli_naming() {
    assert_eq!(Provider::Claude.label(), "Claude Code");
    assert_eq!(Provider::Codex.label(), "Codex");
    assert_eq!(Provider::Agy.label(), "Antigravity");
}

fn provider_entry<'a>(snap: &'a serde_json::Value, id: &str) -> &'a serde_json::Value {
    snap["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["provider"] == id)
        .unwrap()
}

#[test]
fn claude_profileless_login_verifies_via_credentials_uuids_and_promotes_usage() {
    let tmp = tempfile::tempdir().unwrap();
    let clock = TestClock::new(2_000_000);
    let cfg = isolated_config(tmp.path(), clock.clone());
    // No `.claude.json`; only `.credentials.json` with accountUuid + organizationUuid.
    write_claude(&cfg.claude[0], "TOK-PROFILELESS", 9_000_000, false);

    let http = mock(|r| {
        if r.url.contains("/api/oauth/usage") {
            Ok(Response {
                status: 200,
                retry_after: None,
                body: Some(json!({"five_hour": {"utilization": 33.0, "resets_at": "2026-12-01T00:00:00Z"}})),
            })
        } else if r.url.contains("/api/oauth/profile") {
            Ok(Response {
                status: 200,
                retry_after: None,
                body: Some(json!({
                    "account": {"uuid": "uuid-cred", "email": "cred@example.com"},
                    "organization": {"uuid": "org-cred", "name": "Cred Org", "rate_limit_tier": "max_5x"}
                })),
            })
        } else {
            Err(Failure::Network)
        }
    });

    let mut backend = Backend::new(cfg.clone(), http.clone());
    let (job, ticket) = backend.begin(Provider::Claude, false).unwrap();
    assert!(job.want_profile);

    let usage_res = fetch(http.as_ref(), &cfg, &job, clock.now_ms());
    assert!(usage_res.is_ok());
    backend.finish(ticket.clone(), usage_res);

    // Before profile verification: usage is still unverified (activeAccountId hidden).
    let pre = backend.snapshot();
    let pre_claude = provider_entry(&pre, "claude");
    assert!(pre_claude["activeAccountId"].is_null());
    assert_eq!(pre_claude["windows"].as_array().unwrap().len(), 1);

    // Mismatched profile must still fail verification.
    assert!(backend.start_profile(&ticket));
    assert!(!backend.finish_profile(
        ticket.clone(),
        Ok(json!({"accountId": "wrong-uuid", "organizationId": "org-cred", "email": "wrong@example.com"}))
    ));

    // Matching profile verifies via `.credentials.json` fallback UUIDs.
    assert!(backend.start_profile(&ticket));
    let prof_res = fetch_profile(http.as_ref(), &job);
    assert!(backend.finish_profile(ticket.clone(), prof_res));

    let post = backend.snapshot();
    let post_claude = provider_entry(&post, "claude");
    assert_eq!(post_claude["activeAccountId"], "uuid-cred:org-cred");
    assert_eq!(post_claude["account"]["email"], "cred@example.com");
    assert_eq!(post_claude["windows"][0]["utilization"], 33.0);
    assert!(post_claude["storageError"].is_null());

    // Verified profile is cached for these bytes: next lookup must NOT keep polling `/api/oauth/profile`.
    let (next_job, _) = backend.begin(Provider::Claude, true).unwrap();
    assert!(
        !next_job.want_profile,
        "verified profile must be cached to prevent infinite profile polling"
    );

    // Enabling account saving reports a clear `.claude.json` absence message without writing a broken snapshot.
    backend.saving = true;
    let saved_snap = backend.snapshot();
    let saved_claude = provider_entry(&saved_snap, "claude");
    assert!(
        saved_claude["storageError"]
            .as_str()
            .is_some_and(|s| s.contains(".claude.json")),
        "expected clear .claude.json storageError, got {:?}",
        saved_claude["storageError"]
    );
    assert!(Store::new(&cfg.data).list(Provider::Claude).unwrap().is_empty());
}

#[test]
fn claude_end_to_end_lifecycle_succeeds_expires_pauses_then_recovers_on_external_update() {
    let tmp = tempfile::tempdir().unwrap();
    let clock = TestClock::new(1_700_002_000_000);
    let cfg = isolated_config(tmp.path(), clock.clone());
    write_claude(&cfg.claude[0], "TOK-V1", 1_700_005_000_000, true);

    let phase = Arc::new(AtomicUsize::new(0));
    let phase_ref = phase.clone();
    let http = mock(move |r| {
        if r.url.contains("/api/oauth/usage") {
            match phase_ref.load(Ordering::Relaxed) {
                0 => Ok(Response {
                    status: 200,
                    retry_after: None,
                    body: Some(
                        json!({"five_hour": {"utilization": 30.0, "resets_at": "2026-12-01T00:00:00Z"}}),
                    ),
                }),
                1 => Ok(Response {
                    status: 401,
                    retry_after: None,
                    body: None,
                }),
                _ => Ok(Response {
                    status: 200,
                    retry_after: None,
                    body: Some(
                        json!({"five_hour": {"utilization": 12.0, "resets_at": "2026-12-01T05:00:00Z"}}),
                    ),
                }),
            }
        } else {
            Ok(Response {
                status: 200,
                retry_after: None,
                body: Some(json!({
                    "account": {"uuid": "uuid-1", "email": "u@example.com"},
                    "organization": {"uuid": "org-1", "name": "Org 1"}
                })),
            })
        }
    });

    let mut backend = Backend::new(cfg.clone(), http.clone());

    // 1. Initial lookup succeeds.
    let (job1, ticket1) = backend.begin(Provider::Claude, false).unwrap();
    let res1 = fetch(http.as_ref(), &cfg, &job1, clock.now_ms());
    backend.finish(ticket1.clone(), res1);
    assert!(backend.start_profile(&ticket1));
    let prof1 = fetch_profile(http.as_ref(), &job1);
    backend.finish_profile(ticket1, prof1);
    let snap1 = backend.snapshot();
    assert_eq!(
        provider_entry(&snap1, "claude")["windows"][0]["utilization"],
        30.0
    );
    assert!(provider_entry(&snap1, "claude")["error"].is_null());

    // 2. Token expires, server returns 401 -> `expired`, automatic polling stops.
    clock.set(1_700_006_000_000);
    phase.store(1, Ordering::Relaxed);
    let (job2, ticket2) = backend.begin(Provider::Claude, false).unwrap();
    assert!(job2.expired);
    let res2 = fetch(http.as_ref(), &cfg, &job2, clock.now_ms());
    assert_eq!(res2.as_ref().err().unwrap().code, "expired");
    backend.finish(ticket2, res2);
    let snap2 = backend.snapshot();
    assert_eq!(provider_entry(&snap2, "claude")["error"]["code"], "expired");
    assert_eq!(provider_entry(&snap2, "claude")["error"]["retryable"], false);

    clock.set(1_700_006_000_000 + CACHE_MS + 120_000);
    assert!(
        backend.begin(Provider::Claude, false).is_none(),
        "auto-polling must stay paused on expired token"
    );

    // 3. External CLI updates `.credentials.json` (new fingerprint) -> next non-forced poll recovers automatically.
    phase.store(2, Ordering::Relaxed);
    write_claude(&cfg.claude[0], "TOK-V2", 1_700_090_000_000, true);
    let (job3, ticket3) = backend.begin(Provider::Claude, false).unwrap();
    assert!(!job3.expired);
    assert_eq!(job3.token.as_deref(), Some("TOK-V2"));
    let res3 = fetch(http.as_ref(), &cfg, &job3, clock.now_ms());
    backend.finish(ticket3.clone(), res3);
    assert!(backend.start_profile(&ticket3));
    let prof3 = fetch_profile(http.as_ref(), &job3);
    backend.finish_profile(ticket3, prof3);
    let snap3 = backend.snapshot();
    let c3 = provider_entry(&snap3, "claude");
    assert!(c3["error"].is_null());
    assert_eq!(c3["windows"][0]["utilization"], 12.0);
    assert_eq!(c3["activeAccountId"], "uuid-1:org-1");
}

#[test]
fn claude_expires_at_accepts_seconds_and_rfc3339_timestamps() {
    let tmp = tempfile::tempdir().unwrap();
    let clock = TestClock::new(1_700_000_000_000); // 1.7e12 ms = 1.7e9 s
    let cfg = isolated_config(tmp.path(), clock);

    // Unix seconds in the past (< 1_700_000_000).
    fs::write(
        cfg.claude[0].join(".credentials.json"),
        json!({"claudeAiOauth": {"accessToken": "T1", "expiresAt": 1_699_000_000}}).to_string(),
    )
    .unwrap();
    assert!(
        active_login(&cfg, Provider::Claude, None)
            .unwrap()
            .unwrap()
            .expired
    );

    // Unix seconds in the future (> 1_700_000_000).
    fs::write(
        cfg.claude[0].join(".credentials.json"),
        json!({"claudeAiOauth": {"accessToken": "T2", "expiresAt": 1_701_000_000}}).to_string(),
    )
    .unwrap();
    assert!(
        !active_login(&cfg, Provider::Claude, None)
            .unwrap()
            .unwrap()
            .expired
    );

    // RFC3339 string in the past.
    fs::write(
        cfg.claude[0].join(".credentials.json"),
        json!({"claudeAiOauth": {"accessToken": "T3", "expiresAt": "2020-01-01T00:00:00Z"}}).to_string(),
    )
    .unwrap();
    assert!(
        active_login(&cfg, Provider::Claude, None)
            .unwrap()
            .unwrap()
            .expired
    );
}

#[cfg(windows)]
fn wincred_test_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(windows)]
#[test]
fn agy_expired_refresh_during_fetch_preserves_windows_and_rejects_account_switch() {
    let _wincred_lock = wincred_test_lock();
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};

    struct Cleanup(String);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = agy::delete_blob(&self.0);
        }
    }

    fn jwt_google(sub: &str, email: &str) -> String {
        let claims = json!({"iss": "https://accounts.google.com", "sub": sub, "email": email});
        format!("e30.{}.sig", URL_SAFE_NO_PAD.encode(claims.to_string()))
    }
    fn agy_blob(sub: &str, email: &str, access: &str, expiry_rfc3339: &str) -> Vec<u8> {
        json!({
            "access_token": access,
            "refresh_token": format!("rt-{sub}"),
            "expiry": expiry_rfc3339,
            "id_token": jwt_google(sub, email),
            "email": email
        })
        .to_string()
        .into_bytes()
    }

    struct RefreshingRunner {
        target: String,
        new_blob: Mutex<Option<Vec<u8>>>,
    }
    impl agy::Runner for RefreshingRunner {
        fn run(&self, args: &[&str], _token: Option<&str>, _timeout: Duration) -> Result<String, FetchError> {
            if args == ["--version"] {
                return Ok("agy 1.3.3".into());
            }
            if let Some(blob) = self.new_blob.lock().unwrap().take() {
                agy::write_blob(&self.target, &blob).unwrap();
            }
            Ok(concat!(
                "Gemini Models\tFive Hour Limit Remaining\t80%\t2026-12-01T05:00:00Z\n",
                "Gemini Models\tWeekly Limit Remaining\t90%\t2026-12-07T00:00:00Z\n"
            )
            .into())
        }
    }

    let tmp = tempfile::tempdir().unwrap();
    // 2026-12-01T00:00:00Z in ms
    let now_ms = 1_796_083_200_000_i64;
    let clock = TestClock::new(now_ms);
    let mut cfg = isolated_config(tmp.path(), clock.clone());
    let target = format!(
        "session-manager-agy-refresh-test:{}",
        tmp.path().file_name().unwrap().to_string_lossy()
    );
    assert_ne!(target, AGY_TARGET);
    let _cleanup = Cleanup(target.clone());
    cfg.agy_target = target.clone();

    // Seed expired credential for user-A (fingerprint F1).
    let expired_a = agy_blob("sub-a", "a@example.com", "ACCESS-A-OLD", "2020-01-01T00:00:00Z");
    let fresh_a = agy_blob("sub-a", "a@example.com", "ACCESS-A-NEW", "2030-01-01T00:00:00Z");
    agy::write_blob(&target, &expired_a).unwrap();

    let runner = Arc::new(RefreshingRunner {
        target: target.clone(),
        new_blob: Mutex::new(Some(fresh_a.clone())),
    });
    cfg.agy_cli = Some(Arc::new(agy::Cli::new(runner.clone(), clock.clone())));

    let http = mock(|_| panic!("HTTP must not be called for expired agy path"));
    let mut backend = Backend::new(cfg.clone(), http.clone());

    let (job, ticket) = backend.begin(Provider::Agy, false).unwrap();
    assert!(job.expired);
    let res = fetch(http.as_ref(), &cfg, &job, clock.now_ms());
    assert!(res.is_ok(), "expected agy -p /usage success, got {:?}", res.err());

    // Even if snapshot() runs mid-flight after Credential Manager updated F1 -> F2,
    // finish() must preserve the same-account result under F2!
    let _mid = backend.snapshot();
    backend.finish(ticket, res);

    let snap = backend.snapshot();
    let agy_state = provider_entry(&snap, "agy");
    assert!(
        agy_state["error"].is_null(),
        "unexpected error: {:?}",
        agy_state["error"]
    );
    let windows = agy_state["windows"].as_array().unwrap();
    assert_eq!(windows.len(), 2);
    assert!(windows
        .iter()
        .any(|w| w["id"] == "gemini-5h" && w["utilization"] == 20.0));
    assert!(windows
        .iter()
        .any(|w| w["id"] == "gemini-weekly" && w["utilization"] == 10.0));

    // Security check: if a DIFFERENT account (sub-b) is written while lookup is in flight,
    // finish() MUST discard the result so sub-b never gets sub-a's windows.
    agy::write_blob(&target, &expired_a).unwrap();
    let (job_switch, ticket_switch) = backend.begin(Provider::Agy, true).unwrap();
    assert!(job_switch.expired);
    let fresh_b = agy_blob("sub-b", "b@example.com", "ACCESS-B", "2030-01-01T00:00:00Z");
    *runner.new_blob.lock().unwrap() = Some(fresh_b);
    let res_switch = fetch(http.as_ref(), &cfg, &job_switch, clock.now_ms());
    assert!(res_switch.is_ok());
    backend.finish(ticket_switch, res_switch);
    let snap_b = backend.snapshot();
    let agy_b = provider_entry(&snap_b, "agy");
    assert_eq!(agy_b["account"]["email"], "b@example.com");
    assert!(
        agy_b["windows"].as_array().unwrap().is_empty(),
        "windows from sub-a must never leak into sub-b"
    );

    // A -> B -> A mid-flight switch bumps account_generation and also discards the stale ticket.
    agy::write_blob(&target, &expired_a).unwrap();
    let (job_aba, ticket_aba) = backend.begin(Provider::Agy, true).unwrap();
    let res_aba = fetch(http.as_ref(), &cfg, &job_aba, clock.now_ms());
    assert!(res_aba.is_ok());
    agy::write_blob(
        &target,
        &agy_blob("sub-b", "b@example.com", "ACCESS-B2", "2030-01-01T00:00:00Z"),
    )
    .unwrap();
    let _saw_b = backend.snapshot();
    agy::write_blob(&target, &fresh_a).unwrap();
    let _back_to_a = backend.snapshot();
    let mut fresh_backend_check = res_aba.unwrap();
    fresh_backend_check.windows[0]["utilization"] = json!(99.0);
    backend.finish(ticket_aba, Ok(fresh_backend_check));
    let snap_aba = backend.snapshot();
    assert!(
        !provider_entry(&snap_aba, "agy")["windows"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w["utilization"] == 99.0),
        "A -> B -> A transition must bump account_generation and discard the stale ticket"
    );
}

#[cfg(windows)]
#[test]
fn windows_paths_match_case_insensitively_for_pin_and_claude_profile() {
    let tmp = tempfile::tempdir().unwrap();
    let clock = TestClock::new(2_000_000);
    let mut cfg = isolated_config(tmp.path(), clock);
    let home = cfg.claude[0].clone();
    let upper = PathBuf::from(display(&home).to_ascii_uppercase());
    let lower = PathBuf::from(display(&home).to_ascii_lowercase());

    cfg.default_claude_home = Some(upper.clone());
    assert_eq!(
        cfg.claude_profile(&lower),
        lower.parent().unwrap().join(".claude.json")
    );

    let mut backend = Backend::new(cfg, mock(|_| Err(Failure::Network)));
    let flipped = display(&home).to_ascii_uppercase();
    backend.set_pin(Provider::Claude, Some(&flipped)).unwrap();
    let snap = backend.snapshot();
    let claude = provider_entry(&snap, "claude");
    assert_eq!(claude["homes"][0]["pinned"], true);
    assert_eq!(claude["homes"][0]["active"], true);
}

#[test]
fn claude_verified_refreshed_token_switches_and_profile_first_captures() {
    let tmp = tempfile::tempdir().unwrap();
    let clock = TestClock::new(2_000_000);
    let cfg = isolated_config(tmp.path(), clock.clone());
    let home = cfg.claude[0].clone();

    let write_account = |token: &str, email: &str, uid: &str, org: &str| {
        fs::write(
            home.join(".credentials.json"),
            json!({
                "claudeAiOauth": {
                    "accessToken": token,
                    "refreshToken": format!("{token}-ref"),
                    "expiresAt": 9_000_000,
                    "subscriptionType": "max"
                }
            })
            .to_string(),
        )
        .unwrap();
        fs::write(
            home.join(".claude.json"),
            json!({
                "oauthAccount": {
                    "emailAddress": email,
                    "accountUuid": uid,
                    "organizationUuid": org,
                    "organizationName": format!("{email} org")
                }
            })
            .to_string(),
        )
        .unwrap();
    };

    // Save account B first via Store.
    write_account("TOK-B1", "b@example.com", "uuid-b", "org-b");
    let store = Store::new(&cfg.data);
    let mut login_b = active_login(&cfg, Provider::Claude, None).unwrap().unwrap();
    assert!(login_b.verify_claude_profile(&json!({"accountId": "uuid-b", "organizationId": "org-b"})));
    store.capture(&login_b).unwrap();

    // Log in as account A with initial token A1 and save it.
    write_account("TOK-A1", "a@example.com", "uuid-a", "org-a");
    let mut login_a1 = active_login(&cfg, Provider::Claude, None).unwrap().unwrap();
    assert!(login_a1.verify_claude_profile(&json!({"accountId": "uuid-a", "organizationId": "org-a"})));
    store.capture(&login_a1).unwrap();

    // Refresh A's token in place to A2. Before verification, Backend::switch must refuse.
    write_account("TOK-A2", "a@example.com", "uuid-a", "org-a");
    let http = mock(|r| {
        if r.url.contains("/api/oauth/profile") {
            Ok(Response {
                status: 200,
                retry_after: None,
                body: Some(json!({
                    "account": {"uuid": "uuid-a", "email": "a@example.com"},
                    "organization": {"uuid": "org-a", "name": "a@example.com org"}
                })),
            })
        } else {
            Err(Failure::Network)
        }
    });
    let mut backend = Backend::new(cfg.clone(), http.clone());
    backend.saving = true;
    assert!(
        backend.switch(Provider::Claude, "uuid-b:org-b").is_err(),
        "unverified refreshed Claude token must not switch"
    );

    // Verify A2 via finish_profile BEFORE any usage finishes (unverified_usage is None):
    // finish_profile itself must capture A2 into Store, AND Backend::switch to B must succeed!
    let (job, ticket) = backend.begin(Provider::Claude, true).unwrap();
    assert!(job.want_profile);
    assert!(backend.start_profile(&ticket));
    let prof = fetch_profile(http.as_ref(), &job);
    assert!(backend.finish_profile(ticket.clone(), prof));
    backend.finish(ticket, Err(FetchError::new("network", "offline", true)));

    let saved_a = store.get(Provider::Claude, "uuid-a:org-a").unwrap();
    assert!(
        saved_a.files[".credentials.json"].contains("TOK-A2"),
        "finish_profile must capture newly verified Claude login even when unverified_usage is None"
    );

    // Now even if A2 wasn't yet saved on disk (simulate by reverting store to A1 while verified_profiles holds A2):
    store.capture(&login_a1).unwrap();
    assert!(
        store.get(Provider::Claude, "uuid-a:org-a").unwrap().files[".credentials.json"].contains("TOK-A1")
    );

    // Backend::switch passes verified_profiles to switch_from_verified, saving A2 and switching cleanly to B!
    backend.switch(Provider::Claude, "uuid-b:org-b").unwrap();
    assert!(fs::read_to_string(home.join(".credentials.json"))
        .unwrap()
        .contains("TOK-B1"));
    assert!(
        store.get(Provider::Claude, "uuid-a:org-a").unwrap().files[".credentials.json"].contains("TOK-A2"),
        "switch_from_verified must capture the verified refreshed A2 token before switching to B"
    );
}

#[cfg(windows)]
#[test]
fn agy_rpc_401_403_halts_auto_polling_unless_cli_refreshes_token() {
    let _wincred_lock = wincred_test_lock();
    struct Cleanup(String);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = agy::delete_blob(&self.0);
        }
    }
    struct ConditionalRefreshRunner {
        target: String,
        next_blob: Mutex<Option<Vec<u8>>>,
        usage_calls: AtomicUsize,
    }
    impl agy::Runner for ConditionalRefreshRunner {
        fn run(&self, args: &[&str], _token: Option<&str>, _timeout: Duration) -> Result<String, FetchError> {
            if args == ["--version"] {
                return Ok("agy 1.5.0".into());
            }
            self.usage_calls.fetch_add(1, Ordering::SeqCst);
            if let Some(blob) = self.next_blob.lock().unwrap().take() {
                agy::write_blob(&self.target, &blob).unwrap();
            }
            Ok(concat!(
                "Gemini Models\tFive Hour Limit Remaining\t80%\t2099-01-01T05:00:00Z\n",
                "Gemini Models\tWeekly Limit Remaining\t90%\t2099-01-07T00:00:00Z\n"
            )
            .into())
        }
    }

    let tmp = tempfile::tempdir().unwrap();
    let now_ms = 1_796_083_200_000_i64;
    let clock = TestClock::new(now_ms);
    let mut cfg = isolated_config(tmp.path(), clock.clone());
    let target = format!(
        "session-manager-agy-401-test:{}",
        tmp.path().file_name().unwrap().to_string_lossy()
    );
    let _cleanup = Cleanup(target.clone());
    cfg.agy_target = target.clone();

    let make_blob = |access: &str| {
        json!({
            "access_token": access,
            "refresh_token": "rt-stable",
            "expiry": "2099-01-01T00:00:00Z",
            "email": "user@example.com"
        })
        .to_string()
        .into_bytes()
    };
    agy::write_blob(&target, &make_blob("ACCESS-1")).unwrap();

    let runner = Arc::new(ConditionalRefreshRunner {
        target: target.clone(),
        next_blob: Mutex::new(None),
        usage_calls: AtomicUsize::new(0),
    });
    cfg.agy_cli = Some(Arc::new(agy::Cli::new(runner.clone(), clock.clone())));

    // 1) RPC returns 403 (forbidden, non-retryable), CLI returns fallback windows without refreshing token ->
    //    auto-polling MUST stop (must NOT loop every CACHE_MS).
    let http_403 = mock(|_| {
        Ok(Response {
            status: 403,
            retry_after: None,
            body: None,
        })
    });
    let mut backend = Backend::new(cfg.clone(), http_403.clone());
    let (job, ticket) = backend.begin(Provider::Agy, false).unwrap();
    let res = fetch(http_403.as_ref(), &cfg, &job, clock.now_ms()).unwrap();
    assert_eq!(
        res.partial_error.as_ref().map(|e| e.code.as_str()),
        Some("forbidden")
    );
    assert!(!res.cli_failed);
    assert_eq!(backend.finish(ticket, Ok(res)), None);

    clock.set(now_ms + CACHE_MS + 60_000);
    assert!(
        backend.begin(Provider::Agy, false).is_none(),
        "403 RPC partial failure must halt automatic polling"
    );

    // 2) RPC returns 401 (auth), CLI does NOT refresh token -> auto-polling MUST stop.
    let http_401 = mock(|_| {
        Ok(Response {
            status: 401,
            retry_after: None,
            body: None,
        })
    });
    let mut backend_401 = Backend::new(cfg.clone(), http_401.clone());
    let (job, ticket) = backend_401.begin(Provider::Agy, false).unwrap();
    let res = fetch(http_401.as_ref(), &cfg, &job, clock.now_ms()).unwrap();
    assert_eq!(res.partial_error.as_ref().map(|e| e.code.as_str()), Some("auth"));
    assert_eq!(backend_401.finish(ticket, Ok(res)), None);

    clock.set(now_ms + CACHE_MS * 3 + 120_000);
    assert!(
        backend_401.begin(Provider::Agy, false).is_none(),
        "un-refreshed 401 RPC partial failure must halt automatic polling"
    );

    // 3) RPC returns 401 (auth), CLI runs uncached AND refreshes token in Credential Manager ->
    //    finish() MUST clear stale auth error, return Some(false), and immediate begin(false) uses ACCESS-2!
    let calls_before = runner.usage_calls.load(Ordering::SeqCst);
    *runner.next_blob.lock().unwrap() = Some(make_blob("ACCESS-2"));
    let (job, ticket) = backend_401.begin(Provider::Agy, true).unwrap();
    let res = fetch(http_401.as_ref(), &cfg, &job, clock.now_ms()).unwrap();
    assert_eq!(
        runner.usage_calls.load(Ordering::SeqCst),
        calls_before + 1,
        "401 must bypass Cli.cache to refresh token"
    );
    assert_eq!(res.partial_error.as_ref().map(|e| e.code.as_str()), Some("auth"));
    assert_eq!(
        backend_401.finish(ticket, Ok(res)),
        Some(false),
        "refreshed token after 401 must schedule a clean follow-up poll"
    );

    let snap = backend_401.snapshot();
    let agy_row = provider_entry(&snap, "agy");
    assert!(
        agy_row["error"].is_null(),
        "stale pre-refresh auth error must not attach to refreshed token"
    );
    let (next_job, _next_ticket) = backend_401
        .begin(Provider::Agy, false)
        .expect("follow-up poll must start immediately for refreshed token");
    assert_eq!(next_job.token.as_deref(), Some("ACCESS-2"));
}

#[cfg(windows)]
#[test]
fn confirmed_opaque_agy_refresh_preserves_windows_and_schedules_reconfirmation() {
    let _wincred_lock = wincred_test_lock();
    use token_usage_lib::accounts::subject_key;

    struct Cleanup(String);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = agy::delete_blob(&self.0);
        }
    }
    struct OpaqueRefreshRunner {
        target: String,
        next_blob: Mutex<Option<Vec<u8>>>,
    }
    impl agy::Runner for OpaqueRefreshRunner {
        fn run(&self, args: &[&str], _token: Option<&str>, _timeout: Duration) -> Result<String, FetchError> {
            if args == ["--version"] {
                return Ok("agy 1.5.0".into());
            }
            if let Some(blob) = self.next_blob.lock().unwrap().take() {
                agy::write_blob(&self.target, &blob).unwrap();
            }
            Ok(concat!(
                "Gemini Models\tFive Hour Limit Remaining\t75%\t2099-01-01T05:00:00Z\n",
                "Gemini Models\tWeekly Limit Remaining\t85%\t2099-01-07T00:00:00Z\n"
            )
            .into())
        }
    }

    let tmp = tempfile::tempdir().unwrap();
    let now_ms = 1_796_083_200_000_i64;
    let clock = TestClock::new(now_ms);
    let mut cfg = isolated_config(tmp.path(), clock.clone());
    let target = format!(
        "session-manager-agy-opaque-refresh:{}",
        tmp.path().file_name().unwrap().to_string_lossy()
    );
    let _cleanup = Cleanup(target.clone());
    cfg.agy_target = target.clone();
    cfg.userinfo_url = Some("https://userinfo.invalid".into());

    let opaque_blob = |access: &str, refresh: &str, expiry: &str| {
        json!({
            "access_token": access,
            "refresh_token": refresh,
            "expiry": expiry
        })
        .to_string()
        .into_bytes()
    };

    // Confirm opaque credential with refresh token "rt-opaque-1" under Google subject "sub-opaque".
    let initial = opaque_blob("ACCESS-OLD", "rt-opaque-1", "2020-01-01T00:00:00Z");
    agy::write_blob(&target, &initial).unwrap();
    let login = active_login(&cfg, Provider::Agy, None).unwrap().unwrap();
    Store::new(&cfg.data)
        .confirm_agy_subject(&login, "sub-opaque", "opaque@example.com")
        .unwrap();
    let confirmed_key = subject_key("google", &["sub-opaque"]);

    let runner = Arc::new(OpaqueRefreshRunner {
        target: target.clone(),
        next_blob: Mutex::new(Some(opaque_blob(
            "ACCESS-FRESH",
            "rt-opaque-1",
            "2099-01-01T00:00:00Z",
        ))),
    });
    cfg.agy_cli = Some(Arc::new(agy::Cli::new(runner.clone(), clock.clone())));

    let http = mock(|_| panic!("expired agy fetch must not call HTTP"));
    let mut backend = Backend::new(cfg.clone(), http.clone());
    backend.saving = true;

    let (job, ticket) = backend.begin(Provider::Agy, false).unwrap();
    assert!(job.expired);
    let res = fetch(http.as_ref(), &cfg, &job, clock.now_ms()).unwrap();

    // Even if snapshot() runs mid-flight after Credential Manager rotated to ACCESS-FRESH
    // (temporarily yielding "refresh:..."), finish() must preserve the CLI windows and schedule follow-up!
    let _mid = backend.snapshot();
    let again = backend.finish(ticket, Ok(res));
    assert_eq!(
        again,
        Some(false),
        "opaque demotion during refresh must schedule follow-up poll"
    );

    let snap = backend.snapshot();
    let agy_row = provider_entry(&snap, "agy");
    assert!(agy_row["error"].is_null());
    assert_eq!(
        agy_row["windows"].as_array().unwrap().len(),
        2,
        "CLI quota windows must be preserved"
    );
    assert!(agy_row["windows"]
        .as_array()
        .unwrap()
        .iter()
        .any(|w| w["id"] == "gemini-5h" && w["utilization"] == 25.0));

    // Follow-up poll runs immediately with want_email=true to re-confirm the rotated blob!
    let (next_job, next_ticket) = backend
        .begin(Provider::Agy, false)
        .expect("follow-up poll must start immediately");
    assert!(!next_job.expired);
    assert_eq!(next_job.token.as_deref(), Some("ACCESS-FRESH"));
    assert!(
        next_job.want_email,
        "follow-up poll must request userinfo re-confirmation"
    );
    backend.finish(next_ticket.clone(), Ok(Fetched {
        windows: vec![json!({"id":"gemini-5h","label":"Gemini · 5시간","utilization":25.0,"source":"live","origin":"api","observedAt":"2026-12-01T00:00:00.000Z"})],
        ..Default::default()
    }));
    assert!(backend.finish_profile(
        next_ticket,
        Ok(json!({"email":"opaque@example.com","subject":"sub-opaque"}))
    ));
    let reconfirmed = backend.snapshot();
    assert_eq!(
        provider_entry(&reconfirmed, "agy")["activeAccountId"],
        confirmed_key
    );

    // Security check: if a DIFFERENT refresh token is written mid-flight, finish() MUST discard the result!
    agy::write_blob(&target, &initial).unwrap();
    let login_again = active_login(&cfg, Provider::Agy, None).unwrap().unwrap();
    Store::new(&cfg.data)
        .confirm_agy_subject(&login_again, "sub-opaque", "opaque@example.com")
        .unwrap();
    let (job_other, ticket_other) = backend.begin(Provider::Agy, true).unwrap();
    *runner.next_blob.lock().unwrap() = Some(opaque_blob(
        "ACCESS-OTHER",
        "rt-different-user",
        "2099-01-01T00:00:00Z",
    ));
    let res_other = fetch(http.as_ref(), &cfg, &job_other, clock.now_ms()).unwrap();
    backend.finish(ticket_other, Ok(res_other));
    let snap_other = backend.snapshot();
    assert!(
        provider_entry(&snap_other, "agy")["windows"]
            .as_array()
            .unwrap()
            .is_empty(),
        "different refresh token must not inherit previous account's windows"
    );
}
