use crate::i18n::{issue_id, Message as M, Text as T};
// Shared state behind the UI: which login each CLI uses, the last limits we know for each
// account and how fresh they are, saved accounts, and switching.
//
// Network lookups never run under the backend lock. A refresh is `begin` (decide, build a
// job) → `live::fetch` (no lock) → `finish` (store the result if it still applies).
use crate::{
    accounts::{active_home, active_login, iso, summary, timestamp, unreadable_summary, Entry, Login, Migration, Store, SwitchError},
    http::Http,
    live::{FetchError, Fetched, Job},
    paths::{display, masked, Config},
    provider::Provider,
};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    hash::{BuildHasher, RandomState},
    path::PathBuf,
    sync::Arc,
};

/// A provider's answer is reused for this long unless a refresh is forced.
pub const CACHE_MS: i64 = 25_000;
/// Claude profile (email, organization) is looked up at most this often per account.
const PROFILE_MS: i64 = 3_600_000;
const BACKOFF_START_MS: i64 = 30_000;
const BACKOFF_MAX_MS: i64 = 15 * 60_000;
/// Cap server-requested Retry-After holds so a misbehaving proxy or skewed clock cannot lock out refresh forever.
const MAX_SERVER_HOLD_SECS: u64 = 3600;

const OPEN_AGE_MS: i64 = 5 * 60_000;

#[derive(Clone, Copy)]
pub enum Refresh {
    Requested(bool),
    Scheduled,
    Open,
}

/// How much a limit reading can be trusted right now.
///
/// - expired: its reset time has passed, so the old number no longer means anything.
///   Shown as "확인 필요", never as a number.
/// - stale: older than max(2 × refresh interval, 120 s), a lookup failed after it, or it
///   comes from disk. Still shown (muted, "이전 값"): a weekly figure from an hour ago is
///   useful, e.g. while a CLI token is expired and nothing can be looked up.
/// - fresh: otherwise. Only fresh values raise alerts.
///
/// Judged per window, so a passed 5-hour reset does not expire the weekly window.
pub fn freshness(window: &Value, success_at: i64, now: i64, interval_secs: u64, failed_since: bool, from_disk: bool) -> &'static str {
    let reset_passed = timestamp(&window["resetsAt"]).is_some_and(|r| r <= now);
    let max_age = (interval_secs as i64 * 2_000).max(120_000);
    if reset_passed {
        "expired"
    } else if failed_since || from_disk || now < success_at || now.saturating_sub(success_at) > max_age {
        "stale"
    } else {
        "fresh"
    }
}

struct Success {
    fingerprint: String,
    windows: Vec<Value>,
    at: i64,
    partial_disabled: Option<HashSet<String>>,
}

impl Success {
    fn retain_missing(&mut self, previous: Option<&Self>, store: &Store, provider: Provider, key: &str) {
        let Some(disabled) = &mut self.partial_disabled else { return; };
        let disk;
        let (history, checked) = if let Some(previous) = previous {
            if let Some(earlier) = &previous.partial_disabled {
                disabled.extend(earlier.iter().filter(|id| crate::live::window_for_id(&self.windows, id).is_none()).cloned());
            }
            (&previous.windows, previous.at)
        } else {
            let Some(saved) = store.list(provider).ok().and_then(|rows| rows.into_iter().find(|s| s.key == key)) else { return; };
            let checked = saved.checked_at.as_ref().and_then(|t| timestamp(&json!(t))).unwrap_or(0);
            disk = local_windows(&saved, provider, self.at, 0);
            (&disk, checked)
        };
        for old in history {
            let Some(id) = old["id"].as_str() else { continue; };
            if disabled.contains(id) || crate::live::window_for_id(&self.windows, id).is_some() { continue; }
            let mut retained = old.clone();
            if retained["observedAt"].is_null() && checked > 0 { retained["observedAt"] = json!(iso(checked)); }
            retained["freshness"] = json!("stale");
            self.windows.push(retained);
        }
    }
}

#[derive(Default)]
struct ProviderState {
    /// Account the CLI had at the last snapshot; a change bumps `generation`.
    account: Option<String>,
    home: Option<PathBuf>,
    login_revision: Option<String>,
    anonymous_slot: Option<String>,
    profile_in_flight: bool,
    metadata_holds: HashMap<String, i64>,
    /// Lookups started under an older generation are discarded when they finish.
    generation: u64,
    /// Bumped only on account/home changes, switches, recovery, or pin changes (not same-account token refresh).
    account_generation: u64,
    in_flight: bool,
    /// The saved-account view is waiting for this provider's active session lookup.
    checking_current_saved: bool,
    /// A refresh asked for while one was running (true = forced). At most one is kept.
    pending: Option<bool>,
    next_reset_at: Option<i64>,
    last_attempt_at: Option<i64>,
    last_attempt_tick: Option<i64>,
    attempt_account: Option<String>,
    partial: bool,
    partial_cli_only: bool,
    error: Option<FetchError>,
    backoff_until: Option<i64>,
    /// True when `backoff_until` came from a server 429/Retry-After hold (not local timeout/network backoff).
    backoff_from_server: bool,
    server_holds: HashMap<String, i64>,
    failures: u32,
    /// Last successful lookup per account. In memory only, independent of saving logins.
    successes: HashMap<String, Success>,
    // Kept only for the current credential generation, until Claude proves the account.
    unverified_usage: Option<Success>,
    /// What the service told us about each account (email, organization, tier, plan).
    details: HashMap<String, Value>,
    profile_at: HashMap<String, i64>,
    /// A profile result is bound to exact login bytes, including Claude's local profile.
    verified_profiles: HashMap<String, (String, Value)>,
    agy_projects: HashMap<String, String>,
    emails_looked_up: HashSet<String>,
    identity_error: Option<M>,
    agy_alert_account: Option<String>,
    agy_refresh_hash: Option<String>,
    read_error: Option<M>,
    storage_error: Option<M>,
    history_error: Option<M>,
}

impl ProviderState {
    fn usage(&self) -> Option<&Success> {
        self.unverified_usage.as_ref().or_else(|| self.successes.get(self.account.as_ref()?))
    }

    fn automatic_refresh_blocked(&self) -> bool {
        !self.partial_cli_only && self.error.as_ref().is_some_and(|e| !e.retryable) && self.attempt_account == self.account
    }

    fn delay_ms(&self, now: i64, tick: i64, interval_secs: u64, jitter_ms: i64) -> Option<i64> {
        if self.in_flight || self.account.is_none() || self.automatic_refresh_blocked() || interval_secs == 0 { return None; }
        if let Some(until) = self.backoff_until { return Some(until.saturating_sub(tick).max(0)); }
        let Some(last) = self.last_attempt_tick else { return Some(0) };
        let regular = last.saturating_add(interval_secs as i64 * 1000).saturating_sub(tick);
        let reset = self.next_reset_at.filter(|r| Some(*r) > self.last_attempt_at)
            .map(|r| r.saturating_add(jitter_ms).saturating_sub(now));
        Some(reset.map_or(regular, |reset| regular.min(reset)).max(0))
    }

    fn due_on_open(&self, now: i64, tick: i64) -> bool {
        let Some(last) = self.last_attempt_tick else { return true };
        if tick.saturating_sub(last) < OPEN_AGE_MS {
            return false;
        }
        self.usage().is_none_or(|usage| {
            let oldest = usage.windows.iter().filter_map(|w| timestamp(&w["observedAt"])).min().unwrap_or(usage.at);
            now < oldest || now.saturating_sub(oldest) >= OPEN_AGE_MS
        })
    }
}

/// Identifies the lookup a result belongs to.
#[derive(Clone)]
pub struct Ticket {
    pub provider: Provider,
    generation: u64,
    account_generation: u64,
    account: String,
    home: PathBuf,
    fingerprint: String,
    agy_refresh_hash: Option<String>,
    wanted_email: bool,
}

impl Ticket {
    pub fn account(&self) -> &str { &self.account }
    pub(crate) fn opaque_agy(&self) -> bool { self.provider == Provider::Agy && self.account.starts_with("refresh:") }
}

#[derive(serde::Serialize)]
struct Notice {
    id: u64,
    level: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<String>,
    message: M,
}

pub struct Backend {
    pub config: Config,
    store: Store,
    legacy_data: Option<PathBuf>,
    pub http: Arc<dyn Http>,
    /// Logins are only saved (and switchable) after the user opts in.
    pub saving: bool,
    /// Remote lookups stay paused until initial onboarding consent is completed.
    pub remote_enabled: bool,
    /// Providers for which automatic background polling is disabled by the user.
    pub polling_disabled: HashSet<Provider>,
    pub interval_secs: u64,
    /// CLI folder to use per provider when several exist.
    pub pins: BTreeMap<Provider, PathBuf>,
    states: [ProviderState; 3],
    checking_saved: [bool; 3],
    last_migration: Option<Migration>,
    reset_jitter: RandomState,
    revision: u64,
    /// Messages for the user that are not tied to one request (e.g. a recovered switch).
    notices: Vec<Notice>,
    next_notice_id: u64,
    autostart_error: Option<M>,
}

fn index(p: Provider) -> usize {
    Provider::ALL.iter().position(|x| *x == p).unwrap_or(0)
}

/// Account key used for in-memory state; logins we cannot identify share one slot.
fn slot(login: &Login) -> String {
    login.key.clone().unwrap_or_else(|| format!("unidentified:{}", login.fingerprint))
}

impl Backend {
    pub fn new(config: Config, http: Arc<dyn Http>) -> Self {
        Self {
            store: Store::new(&config.data),
            legacy_data: None,
            config,
            http,
            saving: false,
            remote_enabled: true,
            polling_disabled: HashSet::new(),
            interval_secs: crate::DEFAULT_INTERVAL_SECS,
            reset_jitter: RandomState::new(),
            pins: BTreeMap::new(),
            states: Default::default(),
            checking_saved: [false; 3],
            last_migration: None,
            revision: 0,
            notices: vec![],
            next_notice_id: 0,
            autostart_error: None,
        }
    }

    fn state(&mut self, p: Provider) -> &mut ProviderState {
        &mut self.states[index(p)]
    }
    fn pin(&self, p: Provider) -> Option<PathBuf> {
        self.pins.get(&p).cloned()
    }
    fn rediscover(&mut self) {
        self.config.rediscover();
        let agy_pin = self.pin(Provider::Agy);
        self.config.ensure_pinned_agy(agy_pin.as_deref());
    }

    fn awaiting_agy_backup(&self, login: Option<&Login>) -> bool {
        self.saving && login.is_some_and(|l| l.provider == Provider::Agy && l.key.as_deref()
            .is_some_and(|key| key.starts_with("refresh:") && self.store.get(Provider::Agy, key).is_none()))
    }

    /// Seal plaintext snapshots and move them out of an older data folder.
    pub fn migrate(&mut self, old_data: &std::path::Path) -> Migration {
        let report = self.store.migrate(old_data);
        if report.failed > 0 {
            self.push_notice("error", None, M::migrate_sign_ins(report.failed.to_string()));
        }
        self.last_migration = Some(report.clone());
        report
    }

    /// Replay journals left by a switch that did not finish (crash, power loss), and
    /// remove temp files a crash may have left next to CLI credentials.
    pub fn recover_interrupted(&mut self) {
        crate::accounts::clean_temp_files(&self.config);
        for p in Provider::ALL {
            if self.store.recovery_pending(p) {
                let (level, message) = match self.store.recover(&self.config, p) {
                    Ok(()) => ("info", M::recovery_finished(p.label())),
                    Err(e) => ("error", M::recovery_failed(p.label(), e)),
                };
                self.push_notice(level, None, message);
            }
        }
    }

    pub fn saved_count(&self) -> Result<usize, M> { self.store.count() }
    fn leftover_count(&self) -> Result<usize, M> {
        let local = self.store.count()?;
        let old = self.legacy_data.as_ref().map(|p| Store::new(p).count()).transpose()?.unwrap_or(0);
        Ok(local + old)
    }

    pub fn initialize_saving(&mut self, roaming: &std::path::Path, choice: Option<bool>, load_error: Option<&M>) {
        self.legacy_data = (roaming != self.config.data).then(|| roaming.to_path_buf());
        if let Some(e) = load_error { self.notice(e.clone()); return; }
        if choice == Some(false) {
            // A previous OFF or a safe fallback after damaged settings must never import logins.
            // Only the explicit cleanup command authorizes deleting remaining files.
            return;
        }
        self.migrate(roaming);
        self.saving = choice.unwrap_or_else(|| match self.store.count() {
            Ok(n) => n > 0,
            Err(e) => { self.notice(e); false }
        });
    }
    pub fn clear_accounts(&mut self) -> Result<(), M> {
        let local = self.store.clear();
        let old = self.legacy_data.as_ref().map(|p| Store::new(p).clear()).transpose();
        let errors: Vec<_> = [local.err(), old.err()].into_iter().flatten().collect();
        if let Some(error) = errors.into_iter().reduce(M::joined) { return Err(error); }
        for state in &mut self.states { state.history_error = None; state.storage_error = None; }
        Ok(())
    }

    // Stable for a given service and boundary, staggered across app instances.
    fn reset_jitter_ms(&self, provider: Provider) -> i64 {
        1000 + (self.reset_jitter.hash_one((provider, self.states[index(provider)].next_reset_at)) % 4001) as i64
    }

    pub fn auto_poll_enabled(&self, provider: Provider) -> bool {
        self.remote_enabled && self.interval_secs > 0 && !self.polling_disabled.contains(&provider)
    }

    /// After a snapshot, milliseconds until the next request and the next visible expiry.
    pub fn schedule(&self, provider: Provider) -> (Option<i64>, Option<i64>) {
        let st = &self.states[index(provider)];
        let now = self.config.clock.now_ms();
        let delay = if self.auto_poll_enabled(provider) {
            st.delay_ms(now, self.config.clock.monotonic_ms(), self.interval_secs, self.reset_jitter_ms(provider))
        } else {
            None
        };
        let expiry = st.next_reset_at.filter(|reset| *reset > now).map(|reset| reset.saturating_sub(now));
        (delay, expiry)
    }

    /// Earliest timestamp (epoch ms) when any currently fresh reading will age into `stale`.
    pub fn next_stale_at(&self) -> Option<i64> {
        let now = self.config.clock.now_ms();
        let max_age = (self.interval_secs as i64 * 2_000).max(120_000);
        self.states
            .iter()
            .filter_map(|st| st.usage())
            .flat_map(|s| s.windows.iter().map(move |w| timestamp(&w["observedAt"]).unwrap_or(s.at)))
            .map(|at| at.saturating_add(max_age).saturating_add(1))
            .filter(|deadline| *deadline > now)
            .min()
    }

    /// Decide whether to look up `provider` now and build the job. None: nothing to do
    /// (no login, already running — then it is queued once —, cached, or backing off).
    pub(crate) fn skip_reason(&self, providers: &[Provider]) -> &'static str {
        if !self.remote_enabled { return "onboarding"; }
        if providers.iter().any(|p| self.states[index(*p)].in_flight) { return "in_flight"; }
        if providers.iter().any(|p| self.states[index(*p)].read_error.is_some()) { return "read_error"; }
        let tick = self.config.clock.monotonic_ms();
        if providers.iter().any(|p| self.states[index(*p)].backoff_until.is_some_and(|t| t > tick)) { return "backoff"; }
        "no_login"
    }

    pub fn begin(&mut self, provider: Provider, force: bool) -> Option<(Job, Ticket)> {
        self.begin_for(provider, Refresh::Requested(force))
    }

    pub fn begin_for(&mut self, provider: Provider, cause: Refresh) -> Option<(Job, Ticket)> {
        if !self.remote_enabled {
            return None;
        }
        if (self.polling_disabled.contains(&provider) || self.interval_secs == 0) && !matches!(cause, Refresh::Requested(true)) {
            return None;
        }
        if matches!(cause, Refresh::Requested(true) | Refresh::Open) {
            self.rediscover();
        }
        let now = self.config.clock.now_ms();
        let tick = self.config.clock.monotonic_ms();
        let jitter = self.reset_jitter_ms(provider);
        if self.states[index(provider)].in_flight {
            let Refresh::Requested(force) = cause else { return None };
            let st = self.state(provider);
            st.pending = Some(st.pending.unwrap_or(false) || force);
            return None;
        }
        let read = active_login(&self.config, provider, self.pin(provider).as_deref());
        self.state(provider).read_error = read.as_ref().err().cloned();
        let login = read.ok().flatten()?;
        let key = slot(&login);
        let st = &mut self.states[index(provider)];
        note_account(st, Some(&key), Some(&login));
        // Forced manual refresh honors server 429 Retry-After holds, but bypasses local network/timeout backoff.
        if st.backoff_until.is_some_and(|t| t > tick) {
            if matches!(cause, Refresh::Requested(true)) && !st.backoff_from_server {
                st.backoff_until = None;
            } else {
                return None;
            }
        }
        // After a non-retryable failure (expired/auth/forbidden…), do not re-poll the same
        // credentials automatically until they change or the user forces a refresh.
        // Only RPC-succeeded partial reads (supplemental CLI unavailable) stay on auto-polling.
        if !matches!(cause, Refresh::Requested(true)) && st.automatic_refresh_blocked() {
            return None;
        }
        let recent = st.last_attempt_tick.is_some_and(|t| (0..CACHE_MS).contains(&tick.saturating_sub(t))) && st.attempt_account.as_deref() == Some(&key);
        let due = match cause {
            Refresh::Requested(force) => force || !recent,
            Refresh::Open => st.due_on_open(now, tick),
            Refresh::Scheduled => st.delay_ms(now, tick, self.interval_secs, jitter) == Some(0),
        };
        if !due {
            return None;
        }
        let metadata_ready = st.metadata_holds.get(&key).is_none_or(|until| tick >= *until);
        let wanted_profile = metadata_ready && provider == Provider::Claude
            && (st.verified_profiles.get(&key).is_none_or(|(fingerprint, _)| fingerprint != &login.fingerprint) || st.profile_at.get(&key).is_none_or(|t| tick.saturating_sub(*t) > PROFILE_MS));
        let needs_subject = self.saving && key.starts_with("refresh:");
        let wanted_email = metadata_ready && self.config.userinfo_url.is_some() && provider == Provider::Agy
            && (needs_subject || (login.email.is_none() && !st.emails_looked_up.contains(&key)));
        let job = Job {
            provider,
            token: login.token.clone(),
            account_id: login.account_id.clone(),
            expired: login.expired,
            want_profile: wanted_profile,
            agy_project: st.agy_projects.get(&key).cloned(),
            want_email: wanted_email,
        };
        st.in_flight = true;
        st.last_attempt_at = Some(now);
        st.last_attempt_tick = Some(tick);
        st.attempt_account = Some(key.clone());
        Some((job, Ticket {
            provider,
            generation: st.generation,
            account_generation: st.account_generation,
            account: key,
            home: login.home.clone(),
            fingerprint: login.fingerprint.clone(),
            agy_refresh_hash: login.agy_refresh_hash.clone(),
            wanted_email,
        }))
    }

    /// Store a lookup result if it still applies. Returns Some(force) when another refresh
    /// was queued meanwhile.
    pub fn finish(&mut self, ticket: Ticket, result: Result<Fetched, FetchError>) -> Option<bool> {
        let now = self.config.clock.now_ms();
        let tick = self.config.clock.monotonic_ms();
        let saving = self.saving;
        let st = self.state(ticket.provider);
        st.in_flight = false;
        st.checking_current_saved = false;
        let mut pending = st.pending.take();
        let (current, refreshed_agy) = match self.ticket_login(&ticket) {
            Some(l) => (Some(l), false),
            None if result.is_ok() => match self.refreshed_agy_login(&ticket) {
                Some(l) => (Some(l), true),
                None => (None, false),
            },
            None => (None, false),
        };
        let effective_fingerprint = current.as_ref().map(|l| l.fingerprint.clone()).unwrap_or_else(|| ticket.fingerprint.clone());
        let effective_account = current.as_ref().map(slot).unwrap_or_else(|| ticket.account.clone());
        let opaque_demoted = refreshed_agy && effective_account != ticket.account;
        let effective_opaque = ticket.provider == Provider::Agy && effective_account.starts_with("refresh:");
        let refreshed_home = current.as_ref().map(|l| l.home.clone());
        let refreshed_hash = current.as_ref().and_then(|l| l.agy_refresh_hash.clone());
        let can_save = saving && current.as_ref().is_some_and(|login| {
            crate::accounts::account_actions(&self.config, ticket.provider, Some(&login.home), Some(login)).save
        });
        let st = &mut self.states[index(ticket.provider)];
        if current.is_none() {
            // A late response can still specify a deadline for the account that made the request.
            let error = match &result {
                Ok(fetched) => fetched.partial_error.as_ref(),
                Err(error) => Some(error),
            };
            if let Some(seconds) = error.and_then(|error| error.retry_after) {
                let until = remember_hold(&mut st.server_holds, &ticket.account, tick, seconds);
                if st.account.as_ref() == Some(&ticket.account) {
                    st.backoff_until = Some(st.backoff_until.unwrap_or(until).max(until));
                    st.backoff_from_server = true;
                }
            }
            return pending;
        }
        if refreshed_agy {
            if let Some(home) = refreshed_home {
                st.login_revision = Some(format!("{}:{}", display(&home), effective_fingerprint));
                st.home = Some(home);
            }
            st.account = Some(effective_account.clone());
            st.agy_refresh_hash = refreshed_hash;
            if st.last_attempt_at.is_none() { st.last_attempt_at = Some(now); }
            if st.last_attempt_tick.is_none() { st.last_attempt_tick = Some(tick); }
            if st.attempt_account.is_none() || opaque_demoted { st.attempt_account = Some(effective_account.clone()); }
            if opaque_demoted {
                if let Some(proj) = st.agy_projects.get(&ticket.account).cloned() {
                    st.agy_projects.entry(effective_account.clone()).or_insert(proj);
                }
            }
        }
        match result {
            Ok(mut fetched) => {
                let cleared_stale_auth = refreshed_agy
                    && fetched.partial_error.as_ref().is_some_and(|e| e.code == "auth");
                if cleared_stale_auth {
                    fetched.partial_error = None;
                }
                if cleared_stale_auth || opaque_demoted || (refreshed_agy && effective_opaque) {
                    st.last_attempt_tick = None;
                    pending = Some(pending.unwrap_or(false));
                }
                let details = st.details.entry(effective_account.clone()).or_insert_with(|| json!({}));
                if let Some(obj) = fetched.account.as_object() {
                    for (k, v) in obj {
                        if k != "plan" || v.as_str().is_some_and(|s| !s.trim().is_empty()) { details[k] = v.clone(); }
                    }
                }
                let plan = details["plan"].as_str().map(String::from);
                let (email, org) = (details["email"].as_str().map(String::from), details["organization"].as_str().map(String::from));
                if ticket.wanted_email && fetched.account["email"].is_string() {
                    st.emails_looked_up.insert(effective_account.clone());
                }
                if let Some(p) = fetched.agy_project {
                    st.agy_projects.insert(effective_account.clone(), p);
                }
                for window in &mut fetched.windows {
                    if window["origin"] == "cli" {
                        let cached_after_failure = fetched.partial_error.is_some() && timestamp(&window["observedAt"]) < st.last_attempt_at;
                        let still_same_observation = st.successes.get(&effective_account).is_some_and(|previous| previous.windows.iter().any(|old|
                            old["id"] == window["id"] && old["origin"] == "cli" && old["freshness"] == "stale" && old["observedAt"] == window["observedAt"]));
                        if cached_after_failure || still_same_observation { window["freshness"] = json!("stale"); }
                    }
                }
                let observed = fetched.windows.iter().filter_map(|w| timestamp(&w["observedAt"])).max().unwrap_or(now);
                let verified = ticket.provider != Provider::Claude || st.verified_profiles.get(&effective_account)
                    .is_some_and(|(fingerprint, _)| fingerprint == &effective_fingerprint);
                let mut success = Success { fingerprint: effective_fingerprint.clone(), windows: fetched.windows, at: observed,
                    partial_disabled: fetched.partial_error.is_some().then_some(fetched.disabled_ids) };
                if verified {
                    if !effective_opaque {
                        success.retain_missing(st.successes.get(&effective_account), &self.store, ticket.provider, &effective_account);
                    } else if let Some(previous) = st.successes.get(&effective_account).filter(|p| p.fingerprint == effective_fingerprint) {
                        success.retain_missing(Some(previous), &self.store, ticket.provider, &effective_account);
                    }
                    if can_save && !effective_opaque {
                        st.history_error = self.store.record_success(ticket.provider, &effective_account, &success.windows, &iso(observed)).err()
                            .or_else(|| self.store.set_details(ticket.provider, &effective_account, email.as_deref(), org.as_deref(), plan.as_deref()).err());
                    }
                    st.successes.insert(effective_account.clone(), success);
                } else {
                    st.unverified_usage = Some(success);
                }
                st.partial = fetched.partial_error.is_some();
                st.partial_cli_only = fetched.partial_error.is_some() && fetched.cli_failed;
                if let Some(e) = fetched.partial_error {
                    if fetched.cli_failed {
                        st.error = Some(e);
                        st.backoff_until = None;
                        st.backoff_from_server = false;
                        st.failures = 0;
                    } else {
                        record_failure(st, e, tick, &effective_account);
                    }
                } else {
                    st.error = None;
                    st.failures = 0;
                    st.backoff_until = None;
                    st.backoff_from_server = false;
                }
            }
            Err(e) => {
                st.partial = false;
                st.partial_cli_only = false;
                // This observation remains stale across account switches and cached CLI replies.
                for success in st.successes.get_mut(&ticket.account).into_iter().chain(st.unverified_usage.as_mut()) {
                    for window in &mut success.windows { window["freshness"] = json!("stale"); }
                }
                record_failure(st, e, tick, &ticket.account);
            }
        }
        pending
    }

    fn matches_ticket(&self, ticket: &Ticket) -> bool {
        self.ticket_login(ticket).is_some()
    }

    fn ticket_login(&self, ticket: &Ticket) -> Option<Login> {
        if self.states[index(ticket.provider)].generation != ticket.generation {
            return None;
        }
        active_login(&self.config, ticket.provider, self.pin(ticket.provider).as_deref())
            .ok()
            .flatten()
            .filter(|l| slot(l) == ticket.account && crate::paths::same_path(&l.home, &ticket.home) && l.fingerprint == ticket.fingerprint)
    }

    /// `agy -p /usage` may refresh the same account's OAuth token in Credential Manager during
    /// a lookup, changing `fingerprint`. Accept the result if the same identified account and
    /// home remain active with no account switch, pin change, or recovery in between.
    /// Also accept a confirmed opaque account (`google:...`) that temporarily yields `refresh:...`
    /// with the exact same refresh token until userinfo re-confirms the new blob.
    fn refreshed_agy_login(&self, ticket: &Ticket) -> Option<Login> {
        if ticket.provider != Provider::Agy
            || self.states[index(ticket.provider)].account_generation != ticket.account_generation
        {
            return None;
        }
        active_login(&self.config, ticket.provider, self.pin(ticket.provider).as_deref())
            .ok()
            .flatten()
            .filter(|l| {
                if l.key.is_none() || !crate::paths::same_path(&l.home, &ticket.home) {
                    return false;
                }
                let new_slot = slot(l);
                if new_slot == ticket.account {
                    return true;
                }
                ticket.account.starts_with("google:")
                    && new_slot.starts_with("refresh:")
                    && ticket.agy_refresh_hash.is_some()
                    && l.agy_refresh_hash == ticket.agy_refresh_hash
            })
    }

    pub fn start_profile(&mut self, ticket: &Ticket) -> bool {
        if !self.matches_ticket(ticket) {
            return false;
        }
        let st = self.state(ticket.provider);
        if st.profile_in_flight {
            return false;
        }
        st.profile_in_flight = true;
        true
    }

    /// A late profile only updates the exact account/home/credential generation that requested it.
    pub fn finish_profile(&mut self, ticket: Ticket, result: Result<Value, FetchError>) -> bool {
        self.state(ticket.provider).profile_in_flight = false;
        let tick = self.config.clock.monotonic_ms();
        let Some(current) = self.ticket_login(&ticket) else {
            if let Err(error) = result {
                if let Some(seconds) = error.retry_after {
                    remember_hold(&mut self.state(ticket.provider).metadata_holds, &ticket.account, tick, seconds);
                }
            }
            return false;
        };
        let account = match result {
            Ok(account) => account,
            Err(e) => {
                let needs_identity = self.saving && ticket.opaque_agy();
                if needs_identity {
                    self.state(ticket.provider).identity_error = Some(M::agy_identity_check_failed(e.message.clone()));
                }
                remember_hold(&mut self.state(ticket.provider).metadata_holds, &ticket.account, tick, e.retry_after.unwrap_or(30));
                return needs_identity;
            }
        };
        self.state(ticket.provider).metadata_holds.remove(&ticket.account);
        if ticket.provider == Provider::Agy {
            let Some(email) = account["email"].as_str() else { return false; };
            let st = self.state(ticket.provider);
            let subject = account["subject"].as_str().filter(|s| !s.trim().is_empty());
            if ticket.opaque_agy() {
                st.agy_alert_account = subject.map(|sub| crate::accounts::subject_key("google", &[sub]));
            }
            st.emails_looked_up.insert(ticket.account.clone());
            st.details.entry(ticket.account.clone()).or_insert_with(|| json!({}))["email"] = json!(email);
            if self.saving {
                if ticket.account.starts_with("refresh:") {
                    let result = subject.ok_or(M::from(T::AgyNoAccountId))
                        .and_then(|sub| self.store.confirm_agy_subject(&current, sub, email));
                    if let Err(error) = result {
                        let st = self.state(ticket.provider);
                        st.identity_error = Some(error);
                        remember_hold(&mut st.metadata_holds, &ticket.account, tick, 30);
                    } else if let Some(sub) = subject {
                        let key = crate::accounts::subject_key("google", &[sub]);
                        let st = &mut self.states[index(ticket.provider)];
                        // Quota may have finished before userinfo. Promote only the reading of these exact bytes.
                        if let Some(details) = st.details.remove(&ticket.account) {
                            let plan = details["plan"].as_str();
                            st.history_error = self.store.set_details(ticket.provider, &key, Some(email), None, plan).err();
                            st.details.insert(key.clone(), details);
                        }
                        if let Some(mut usage) = st.successes.remove(&ticket.account).filter(|s| s.fingerprint == ticket.fingerprint) {
                            if st.successes.get(&key).is_none_or(|known| usage.at >= known.at) {
                                usage.retain_missing(st.successes.get(&key), &self.store, ticket.provider, &key);
                                if let Err(e) = self.store.record_success(ticket.provider, &key, &usage.windows, &iso(usage.at)) {
                                    st.history_error = Some(e);
                                }
                                st.successes.insert(key.clone(), usage);
                            }
                        }
                        if st.error.is_some() && !st.partial {
                            if let Some(known) = st.successes.get_mut(&key) {
                                for window in &mut known.windows { window["freshness"] = json!("stale"); }
                            }
                        }
                        st.account = Some(key.clone());
                        st.agy_refresh_hash = current.agy_refresh_hash.clone();
                        if st.attempt_account.as_ref() == Some(&ticket.account) { st.attempt_account = Some(key.clone()); }
                        st.identity_error = None;
                        if let Some(until) = st.server_holds.remove(&ticket.account) {
                            let hold = st.server_holds.entry(key.clone()).or_default();
                            *hold = (*hold).max(until);
                        }
                        if let Some(until) = st.server_holds.get(&key).copied() {
                            if st.backoff_until.is_none_or(|b| until >= b) {
                                st.backoff_until = Some(until);
                                st.backoff_from_server = true;
                            }
                        }
                        if st.in_flight && st.pending.is_none() { st.pending = Some(false); }
                    }
                } else if let Err(e) = self.store.set_details(ticket.provider, &ticket.account, Some(email), None, None) {
                    self.state(ticket.provider).history_error = Some(e);
                }
            }
            return true;
        }
        let Some(mut login) = active_login(&self.config, ticket.provider, self.pin(ticket.provider).as_deref()).ok().flatten() else {
            return false;
        };
        if !crate::paths::same_path(&login.home, &ticket.home) || login.fingerprint != ticket.fingerprint || slot(&login) != ticket.account {
            return false;
        }
        if !login.verify_claude_profile(&account) {
            return false;
        }
        let now = self.config.clock.monotonic_ms();
        let st = &mut self.states[index(ticket.provider)];
        st.profile_at.insert(ticket.account.clone(), now);
        st.verified_profiles.insert(ticket.account.clone(), (ticket.fingerprint.clone(), account.clone()));
        let details = st.details.entry(ticket.account.clone()).or_insert_with(|| json!({}));
        if let Some(fields) = account.as_object() {
            for (k, v) in fields {
                if !matches!(k.as_str(), "accountId" | "organizationId") {
                    details[k] = v.clone();
                }
            }
        }
        let newly_verified = st.unverified_usage.take();
        if let Some(mut usage) = newly_verified {
            usage.retain_missing(st.successes.get(&ticket.account), &self.store, ticket.provider, &ticket.account);
            st.successes.insert(ticket.account.clone(), usage);
            if self.saving {
                let usage = &self.states[index(ticket.provider)].successes[&ticket.account];
                let saved = self.store.capture_with_history(&login, Some((&usage.windows, usage.at)));
                let result = match saved {
                    Ok(true) => Ok(()),
                    Ok(false) => self.store.record_success(ticket.provider, &ticket.account, &usage.windows, &iso(usage.at)),
                    Err(e) => Err(e),
                };
                if let Err(e) = result {
                    if !crate::accounts::is_unsettled(&e) { self.state(ticket.provider).history_error = Some(e); }
                }
            }
        } else if self.saving {
            if let Err(e) = self.store.capture_with_history(&login, None) {
                if !crate::accounts::is_unsettled(&e) {
                    self.state(ticket.provider).history_error = Some(e);
                }
            }
        }
        if self.saving {
            let error = self.store.set_details(ticket.provider, &ticket.account, account["email"].as_str(), account["organization"].as_str(), account["plan"].as_str()).err();
            if error.is_some() { self.state(ticket.provider).history_error = error; }
        }
        true
    }

    /// Lookups without the scheduler (tests, simple callers): all providers, then a snapshot.
    pub fn refresh_now(&mut self, force: bool) -> Value {
        let jobs: Vec<_> = Provider::ALL.iter().filter_map(|p| self.begin(*p, force)).collect();
        let (http, config) = (self.http.clone(), self.config.clone());
        let results: Vec<_> = std::thread::scope(|s| {
            let handles: Vec<_> = jobs
                .into_iter()
                .map(|(job, ticket)| {
                    let (http, config) = (&http, &config);
                    s.spawn(move || (crate::live::fetch_guarded(http.as_ref(), config, &job, config.clock.now_ms()), ticket))
                })
                .collect();
            handles.into_iter().filter_map(|h| h.join().ok()).collect()
        });
        for (result, ticket) in results {
            self.finish(ticket, result);
        }
        self.snapshot()
    }

    /// Current state for the UI, tray and taskbar. Reads logins (no network). Never
    /// contains credentials.
    pub fn snapshot(&mut self) -> Value {
        self.revision += 1;
        if !self.remote_enabled {
            return json!({"revision":self.revision, "generatedAt":iso(self.config.clock.now_ms()), "accountSaving":false,
                "accountSavingLeftover":0, "providers":[], "notices":self.notices});
        }
        self.rediscover();
        let now = self.config.clock.now_ms();
        let tick = self.config.clock.monotonic_ms();
        let mut providers = vec![];
        for provider in Provider::ALL {
            let pin = self.pin(provider);
            let mut read = active_login(&self.config, provider, pin.as_deref());
            if let Ok(Some(l)) = &mut read {
                if let Some((fingerprint, profile)) = self.states[index(provider)].verified_profiles.get(&slot(l)) {
                    if fingerprint == &l.fingerprint {
                        l.verify_claude_profile(profile);
                    }
                }
            }
            let login = read.as_ref().ok().and_then(|l| l.as_ref());
            let active = login.map(|l| l.home.clone()).or_else(|| active_home(&self.config, provider, pin.as_deref()));
            let mut actions = crate::accounts::account_actions(&self.config, provider, active.as_deref(), login);
            if read.is_err() {
                // Removal must be able to rule out deleting the current account.
                actions.remove = false;
            }
            let awaiting_backup = self.awaiting_agy_backup(login);
            if awaiting_backup {
                actions.save = false;
                actions.switch = false;
            }
            let key = login.map(slot);
            note_account(&mut self.states[index(provider)], key.as_deref(), login);
            let mut storage_error = None;
            if awaiting_backup {
                storage_error = Some(self.states[index(provider)].identity_error.clone().unwrap_or_else(|| {
                    if self.config.userinfo_url.is_some() && self.config.live_usage {
                        T::AgyWaitingForIdentity.into()
                    } else { T::AgyIdentityOffline.into() }
                }));
            } else if let (true, Some(l)) = (self.saving && actions.save, login) {
                if let Some(account_key) = l.key.as_deref() {
                    // "Just changed" is not an error: it is saved on a later snapshot.
                    let history = self.states[index(provider)].successes.get(&slot(l)).filter(|s| s.fingerprint == l.fingerprint
                        && !(provider == Provider::Agy && account_key.starts_with("refresh:")))
                        .map(|s| (s.windows.as_slice(), s.at));
                    let capture = self.store.capture_with_history(l, history).and_then(|created| {
                        if created {
                            if let Some(details) = self.states[index(provider)].details.get(&slot(l)) {
                                self.store.set_details(provider, account_key, details["email"].as_str(),
                                    details["organization"].as_str(), details["plan"].as_str())?;
                            }
                        }
                        Ok(())
                    });
                    if let Err(e) = capture {
                        let waiting_claude_profile = matches!(e, M::Text(T::VerifyClaudeBeforeSaving))
                            && (self.states[index(provider)].profile_in_flight || self.states[index(provider)].in_flight);
                        if !crate::accounts::is_unsettled(&e) && !waiting_claude_profile {
                            storage_error = Some(e);
                        }
                    }
                } else {
                    storage_error = Some(T::UnknownAccountSave.into());
                }
            }
            let interval = self.interval_secs;
            let st = &mut self.states[index(provider)];
            st.read_error = read.as_ref().err().cloned();
            st.storage_error = storage_error.or_else(|| st.history_error.clone());
            let entries = match self.store.entries(provider) {
                Ok(entries) => entries,
                Err(e) => {
                    st.storage_error = Some(match st.storage_error.take() { Some(other) => M::joined(other, e), None => e });
                    vec![]
                }
            };
            let saved = entries.iter().find_map(|entry| match entry {
                Entry::Ok(saved) if Some(&saved.key) == key.as_ref() => Some(saved.as_ref()),
                _ => None,
            });
            let mut windows = vec![];
            let mut last_success = None;
            if let Some(k) = &key {
                if let Some(s) = st.unverified_usage.as_ref().or_else(|| st.successes.get(k)) {
                    windows = s
                        .windows
                        .iter()
                        .map(|w| with_freshness(w, w["source"].as_str().unwrap_or("live"), freshness(w, timestamp(&w["observedAt"]).unwrap_or(s.at), now, interval, w["freshness"] == "stale", false)))
                        .collect();
                    last_success = Some(s.at);
                } else if let Some(saved) = saved.as_ref().filter(|s| !s.windows.is_empty()) {
                    // Nothing this run yet: the last reading saved for this account, marked as such.
                    let at = saved.checked_at.as_ref().and_then(|t| timestamp(&json!(t))).unwrap_or(0);
                    windows = local_windows(saved, provider, now, interval);
                    last_success = Some(at);
                }
            }
            // The active windows include disk history when the first live lookup failed.
            // A request begun after a boundary already covers it, even if the server repeats it.
            st.next_reset_at = windows.iter().filter_map(|w| timestamp(&w["resetsAt"]))
                .filter(|reset| Some(*reset) > st.last_attempt_at).min();
            let mut account = json!({});
            if let Some(l) = login {
                for (field, value) in [("email", &l.email), ("plan", &l.plan), ("tier", &l.tier), ("organization", &l.organization)] {
                    if let Some(v) = value {
                        account[field] = json!(v);
                    }
                }
                if let Some(d) = key.as_ref().and_then(|k| st.details.get(k)).and_then(|d| d.as_object()) {
                    for (k, v) in d {
                        if account[k].is_null() || (k == "plan" && v.as_str().is_some_and(|s| !s.trim().is_empty())) {
                            account[k] = v.clone();
                        }
                    }
                }
            }
            if login.is_some_and(|l| l.key.as_deref().is_some_and(|k| k.starts_with("apikey:"))) {
                account["email"] = json!(T::ApiKey.get());
            }
            let anonymous_usage = st.unverified_usage.is_some();
            let fetch_state = if st.in_flight {
                "loading"
            } else if st.backoff_until.is_some_and(|t| t > tick) {
                "backoff"
            } else {
                "idle"
            };
            let auth_state = match (&read, login) {
                (Err(_), _) => "unreadable",
                (Ok(None), _) if actions.is_ephemeral() => "ephemeral",
                (Ok(None), _) => "missing",
                (Ok(Some(_)), Some(l)) if l.key.is_none() => "unidentified",
                _ => "ok",
            };
            let localize_windows = |rows: &mut [Value]| {
                for row in rows { crate::i18n::window::localize(row, provider, crate::i18n::current()); }
            };
            let accounts: Vec<Value> = entries.iter()
                .map(|e| match e {
                    Entry::Ok(s) => {
                        let mut account = summary(s, login.and_then(|l| l.key.as_deref()) == Some(s.key.as_str()));
                        localize_api_key(&mut account);
                        let mut history = local_windows(s, provider, now, interval);
                        normalize_history_ids(&mut history, &windows);
                        localize_windows(&mut history);
                        account["windows"] = json!(history);
                        account
                    }
                    Entry::Unreadable { id, reason } => unreadable_summary(id, reason),
                })
                .collect();
            let st = &self.states[index(provider)];
            let alert_account = login.filter(|_| !anonymous_usage).and_then(|l| l.key.as_deref()).and_then(|id| {
                if provider == Provider::Agy && id.starts_with("refresh:") { st.agy_alert_account.as_deref() } else { Some(id) }
            });
            localize_windows(&mut windows);
            let homes = self.config.homes(provider);
            let cli_running = if self.config.auto_discover {
                crate::accounts::cli_running(&self.config, provider).unwrap_or(false)
            } else {
                false
            };
            let auth_error = if auth_state == "unidentified" { Some(T::UnknownAccountSignIn.into()) } else { st.read_error.clone() };
            providers.push(json!({
                "provider": provider.id(),
                "label": provider.label(),
                "installed": !homes.is_empty(),
                "authenticated": login.is_some(),
                "authState": auth_state,
                "accountActions": actions,
                "authError": auth_error,
                "issueIds": {
                    "auth": auth_error.as_ref().map(issue_id),
                    "fetch": st.error.as_ref().map(|e| issue_id(&e.message)),
                    "storage": st.storage_error.as_ref().map(issue_id),
                },
                "activeAccountId": alert_account,
                "commandSource": {
                    "home": login.map(|l| l.home.as_path()).or(active.as_deref()).map(display),
                    "activeAccountId": login.and_then(|l| l.key.as_ref()),
                },
                "account": if login.is_some() && !anonymous_usage { account } else { Value::Null },
                "windows": windows,
                "fetchState": fetch_state,
                "lastAttemptAt": st.last_attempt_at.map(iso),
                "lastSuccessAt": last_success.filter(|t| *t > 0).map(iso),
                "retryAt": st.backoff_until.filter(|t| *t > tick).map(|t| iso(now.saturating_add(t.saturating_sub(tick)).min(chrono::DateTime::<chrono::Utc>::MAX_UTC.timestamp_millis()))),
                "error": st.error,
                "storageError": st.storage_error,
                "recoveryPending": self.store.recovery_pending(provider),
                "checkingSavedAccounts": self.checking_saved[index(provider)] || (self.saving && st.checking_current_saved),
                "resetAlertsPaused": st.automatic_refresh_blocked()
                    && st.error.as_ref().is_some_and(|e| matches!(e.code.as_str(), "expired" | "auth")),
                "cliRunning": cli_running,
                "pollingEnabled": !self.polling_disabled.contains(&provider),
                "pinnedHome": pin.as_deref().map(display),
                "home": active.as_ref().map(|h| display(h)),
                "homes": homes.iter().map(|h| json!({
                    "id": display(h),
                    "path": display(h),
                    "masked": masked(h),
                    "active": active.as_deref().is_some_and(|a| crate::paths::same_path(a, h)),
                    "pinned": pin.as_deref().is_some_and(|p| crate::paths::same_path(p, h)),
                })).collect::<Vec<_>>(),
                "accounts": accounts,
            }));
        }
        json!({
            "revision": self.revision,
            "generatedAt": iso(now),
            "accountSaving": self.saving,
            "accountSavingLeftover": if self.saving { Some(0) } else { self.leftover_count().ok() },
            "providers": providers,
            "notices": self.notices,
        })
    }

    pub(crate) fn notice(&mut self, message: M) {
        self.push_notice("error", None, message);
    }

    pub fn set_tray_error(&mut self, error: Option<M>) {
        self.set_setting_error("interval", error);
    }

    pub fn set_setting_error(&mut self, key: &str, error: Option<M>) {
        self.replace_error_notice(&format!("setting:{key}"), error.clone());
        if key == "autostart" {
            self.autostart_error = error;
        }
    }

    pub fn update_autostart_error(&mut self, error: Option<M>) {
        if self.autostart_error != error {
            self.replace_error_notice("setting:autostart", error.clone());
            self.autostart_error = error;
        }
    }

    fn replace_error_notice(&mut self, source: &str, error: Option<M>) {
        self.notices.retain(|n| n.source.as_deref() != Some(source));
        if let Some(message) = error { self.push_notice("error", Some(source), message); }
    }

    fn push_notice(&mut self, level: &'static str, source: Option<&str>, message: M) {
        self.next_notice_id += 1;
        self.notices.push(Notice { id: self.next_notice_id, level, source: source.map(str::to_owned), message });
    }

    pub fn dismiss_notices(&mut self, ids: Option<&[u64]>) {
        match ids {
            Some(selected) => self.notices.retain(|n| !selected.contains(&n.id)),
            None => self.notices.clear(),
        }
    }

    /// Swap in a saved login. The account generation changes, so lookups still running for
    /// the previous account are discarded when they finish.
    pub fn switch(&mut self, provider: Provider, key: &str) -> Result<(), SwitchError> {
        self.switch_from(provider, key, None)
    }

    pub fn switch_from(&mut self, provider: Provider, key: &str, expected: Option<&crate::accounts::ExpectedLogin>) -> Result<(), SwitchError> {
        if !self.saving {
            return Err(SwitchError { message: T::SavingOff.into(), recovery_needed: false });
        }
        let pin = self.pin(provider);
        self.rediscover();
        if provider == Provider::Agy {
            let current = active_login(&self.config, provider, pin.as_deref()).map_err(|message| SwitchError { message, recovery_needed: false })?;
            if self.awaiting_agy_backup(current.as_ref()) {
                return Err(SwitchError { message: T::AgyVerifyBeforeSwitch.into(), recovery_needed: false });
            }
        }
        let verified_claude = if provider == Provider::Claude {
            active_login(&self.config, provider, pin.as_deref()).ok().flatten().and_then(|l| {
                self.states[index(provider)]
                    .verified_profiles
                    .get(&slot(&l))
                    .filter(|(fp, _)| fp == &l.fingerprint)
                    .cloned()
            })
        } else {
            None
        };
        let result = self.store.switch_from_verified(
            &self.config,
            provider,
            key,
            pin.as_deref(),
            expected,
            verified_claude.as_ref().map(|(fp, profile)| (fp.as_str(), profile)),
        );
        if result.is_ok() {
            let st = self.state(provider);
            st.generation += 1;
            st.account_generation += 1;
            st.account = Some(key.to_string());
            st.agy_refresh_hash = None;
            st.partial = false;
            st.partial_cli_only = false;
            st.error = None;
            st.backoff_until = st.server_holds.get(key).copied();
            st.backoff_from_server = st.backoff_until.is_some();
            st.failures = 0;
        }
        result
    }

    pub fn recover(&mut self, provider: Provider) -> Result<(), M> {
        self.store.recover(&self.config, provider)?;
        let st = self.state(provider);
        st.generation += 1;
        st.account_generation += 1;
        st.agy_refresh_hash = None;
        Ok(())
    }

    pub fn discard_recovery(&mut self, provider: Provider) -> Result<(), M> {
        self.store.discard_recovery(provider)?;
        let st = self.state(provider);
        st.generation += 1;
        st.account_generation += 1;
        st.agy_refresh_hash = None;
        Ok(())
    }

    /// Refresh the active CLI session from the saved accounts view. Its normal lookup
    /// persists the observation and verifies the current login before accepting results.
    pub fn begin_current_saved_check(&mut self, provider: Provider) -> Option<(Job, Ticket)> {
        if !self.remote_enabled || !self.saving { return None; }
        if self.states[index(provider)].in_flight {
            self.state(provider).checking_current_saved = true;
            return None;
        }
        let job = self.begin(provider, true)?;
        self.state(provider).checking_current_saved = true;
        Some(job)
    }

    /// Active account key currently being refreshed in flight for `provider`, if any.
    pub fn active_in_flight_key(&self, provider: Provider) -> Option<&str> {
        let st = &self.states[index(provider)];
        if st.in_flight { st.attempt_account.as_deref() } else { None }
    }

    /// Build read-only quota jobs for all saved readable accounts of `provider`.
    pub fn begin_saved_accounts_check(&mut self, provider: Provider) -> Vec<(String, Job)> {
        self.begin_saved_accounts_check_except(provider, None)
    }

    /// Build read-only quota jobs for saved readable accounts of `provider`,
    /// optionally excluding one account key (e.g., an active account already being refreshed).
    pub fn begin_saved_accounts_check_except(&mut self, provider: Provider, skip_key: Option<&str>) -> Vec<(String, Job)> {
        if !self.remote_enabled || !self.saving || self.checking_saved[index(provider)] {
            return vec![];
        }
        self.rediscover();
        let Ok(entries) = self.store.entries(provider) else { return vec![]; };
        let mut jobs = Vec::new();
        for entry in entries {
            let Entry::Ok(snap) = entry else { continue };
            if skip_key == Some(snap.key.as_str()) {
                continue;
            }
            if let Ok(Some(login)) = self.store.saved_login(provider, &snap.key) {
                if login.token.is_some() && !login.expired {
                    jobs.push((snap.key.clone(), crate::live::job_for_saved(&login)));
                }
            }
        }
        if !jobs.is_empty() {
            self.checking_saved[index(provider)] = true;
        }
        jobs
    }

    pub fn finish_saved_accounts_check(&mut self, provider: Provider, results: Vec<(String, Result<Fetched, FetchError>)>) {
        self.checking_saved[index(provider)] = false;
        if !self.saving {
            return;
        }
        let now = self.config.clock.now_ms();
        for (key, result) in results {
            let Ok(fetched) = result else { continue };
            if fetched.windows.is_empty() { continue; }
            if self.store.get(provider, &key).is_none() { continue; }
            let observed = fetched.windows.iter().filter_map(|w| timestamp(&w["observedAt"])).max().unwrap_or(now);
            let _ = self.store.record_success(provider, &key, &fetched.windows, &iso(observed));
            let plan = fetched.account["plan"].as_str();
            let email = fetched.account["email"].as_str();
            let org = fetched.account["organization"].as_str();
            if plan.is_some() || email.is_some() || org.is_some() {
                let _ = self.store.set_details(provider, &key, email, org, plan);
            }
        }
    }

    pub fn remove(&mut self, provider: Provider, id: &str) -> Result<(), M> {
        self.remove_from(provider, id, None)
    }

    pub fn remove_from(&mut self, provider: Provider, id: &str, expected: Option<&crate::accounts::ExpectedLogin>) -> Result<(), M> {
        self.rediscover();
        let (_, login) = crate::accounts::command_source_for_remove(&self.config, provider, self.pin(provider).as_deref(), expected)?;
        let current = login.map(|mut l| l.key.take().ok_or(T::UnknownAccountDelete)).transpose()?;
        if current.as_deref() == Some(id) {
            return Err(T::CannotDeleteCurrent.into());
        }
        self.store.remove(provider, id, current.as_deref())
    }

    /// Use one CLI folder for `provider` (None: the most recently written one).
    pub fn set_pin(&mut self, provider: Provider, home: Option<&str>) -> Result<(), M> {
        match home {
            None => {
                self.pins.remove(&provider);
            }
            Some(h) => {
                let found = self.config.homes(provider).iter().find(|p| crate::paths::same_display(&display(p), h)).cloned()
                    .or_else(|| (provider == Provider::Agy).then(|| self.config.resolve_pinned_agy(std::path::Path::new(h))).flatten())
                    .ok_or(T::FolderMissing)?;
                self.pins.insert(provider, found);
            }
        }
        let st = self.state(provider);
        st.generation += 1;
        st.account_generation += 1;
        st.agy_refresh_hash = None;
        Ok(())
    }

    /// Diagnostics text with emails and the profile path masked; no tokens or raw files.
    pub fn diagnostics(&mut self) -> Value {
        let snap = self.snapshot();
        let mask_opt = |v: &Value| v.as_str().map(crate::paths::mask_text);
        let mut out = vec![];
        for p in snap["providers"].as_array().into_iter().flatten() {
            out.push(json!({
                "provider": p["provider"],
                "authState": p["authState"],
                "authError": mask_opt(&p["authError"]),
                "home": p["homes"].as_array().and_then(|h| h.iter().position(|x| x["active"] == true)).map(|i| M::cli_folder((i + 1).to_string()).to_string()),
                "homes": p["homes"].as_array().map(|h| h.len()).unwrap_or(0),
                "account": p["account"]["email"].as_str().map(mask_email),
                "fetchState": p["fetchState"],
                "lastAttemptAt": p["lastAttemptAt"],
                "lastSuccessAt": p["lastSuccessAt"],
                "retryAt": p["retryAt"],
                "error": p["error"]["code"],
                "windows": p["windows"].as_array().map(|w| w.iter().map(|w| json!({"id": w["id"], "freshness": w["freshness"]})).collect::<Vec<_>>()),
                "savedAccounts": p["accounts"].as_array().map(|a| a.len()).unwrap_or(0),
                "unreadableSaved": p["accounts"].as_array().map(|a| a.iter().filter(|x| x["storageState"] == "unreadable").count()).unwrap_or(0),
                "storageError": mask_opt(&p["storageError"]),
                "recoveryPending": p["recoveryPending"],
            }));
        }
        let migration = self.last_migration.as_ref().map(|m| json!({
            "moved": m.moved,
            "keptNewer": m.kept_newer,
            "failed": m.failed,
        }));
        json!({
            "accountSaving": self.saving,
            "savedLogins": self.store.count().ok(),
            "migration": migration,
            "providers": out,
        })
    }
}

fn remember_hold(holds: &mut HashMap<String, i64>, account: &str, now: i64, seconds: u64) -> i64 {
    holds.retain(|_, until| *until > now);
    let wait = seconds.min(MAX_SERVER_HOLD_SECS).saturating_mul(1000).min(i64::MAX as u64) as i64;
    let until = holds.entry(account.to_owned()).or_default();
    *until = (*until).max(now.saturating_add(wait));
    *until
}

fn record_failure(st: &mut ProviderState, e: FetchError, now: i64, account: &str) {
    if matches!(e.code.as_str(), "auth" | "forbidden") {
        st.agy_projects.remove(account);
    }
    if e.retryable {
        st.failures = st.failures.saturating_add(1);
        let (until, from_server) = match e.retry_after {
            Some(seconds) if seconds > 0 => (remember_hold(&mut st.server_holds, account, now, seconds), true),
            _ => {
                let base = (BACKOFF_START_MS << (st.failures - 1).min(5)).min(BACKOFF_MAX_MS);
                (now.saturating_add((base + now.rem_euclid(1000) * base / 5000).min(BACKOFF_MAX_MS)), false)
            }
        };
        st.backoff_until = Some(until);
        st.backoff_from_server = from_server;
    } else {
        st.backoff_until = None;
        st.backoff_from_server = false;
    }
    st.error = Some(e);
}

/// The CLI's account changed (switch, re-login, logout): results still in flight for the
/// previous one are discarded and its error/backoff no longer applies.
fn note_account(st: &mut ProviderState, key: Option<&str>, login: Option<&Login>) {
    let anonymous = login.filter(|l| l.key.is_none()).and(key);
    if st.anonymous_slot.as_deref() != anonymous {
        if let Some(old) = st.anonymous_slot.take() {
            st.successes.remove(&old);
            st.details.remove(&old);
            st.profile_at.remove(&old);
            st.verified_profiles.remove(&old);
            st.agy_projects.remove(&old);
            st.emails_looked_up.remove(&old);
        }
        st.anonymous_slot = anonymous.map(String::from);
    }
    let home_changed = match (st.home.as_deref(), login.map(|l| l.home.as_path())) {
        (Some(a), Some(b)) => !crate::paths::same_path(a, b),
        (None, None) => false,
        _ => true,
    };
    let same_opaque_refresh = login.is_some_and(|l| {
        l.provider == Provider::Agy
            && !home_changed
            && st.account.as_deref().is_some_and(|a| a.starts_with("google:"))
            && key.is_some_and(|k| k.starts_with("refresh:"))
            && st.agy_refresh_hash.is_some()
            && st.agy_refresh_hash == l.agy_refresh_hash
    });
    let account_changed = (st.account.as_deref() != key && !same_opaque_refresh) || home_changed;
    let revision = login.map(|l| format!("{}:{}", display(&l.home), l.fingerprint));
    if account_changed || st.login_revision != revision {
        st.next_reset_at = None;
        st.last_attempt_at = None;
        st.last_attempt_tick = None;
        st.attempt_account = None;
        st.partial = false;
        st.partial_cli_only = false;
        st.history_error = None;
        st.identity_error = None;
        st.agy_alert_account = None;
        st.agy_refresh_hash = login.and_then(|l| l.agy_refresh_hash.clone());
        st.storage_error = None;
        st.unverified_usage = None;
        st.login_revision = revision;
        st.account = key.map(String::from);
        st.home = login.map(|l| l.home.clone());
        st.generation += 1;
        if account_changed {
            st.account_generation += 1;
        }
        st.error = None;
        st.backoff_until = key.and_then(|k| st.server_holds.get(k).copied());
        st.backoff_from_server = st.backoff_until.is_some();
        st.failures = 0;
    }
}

fn localize_api_key(account: &mut Value) {
    if account["id"].as_str().is_some_and(|id| id.starts_with("apikey:")) {
        account["email"] = json!(T::ApiKey.get());
    }
}

fn stored_window_minutes(row: &Value, provider: Provider) -> Option<i64> {
    if let Some(minutes) = row["windowMinutes"].as_i64().filter(|n| *n > 0) { return Some(minutes); }
    let id = row["id"].as_str()?;
    let parts = row["labelParts"].as_array();
    match provider {
        Provider::Claude => crate::live::claude_minutes(id.split(':').next()?).or_else(|| {
            match parts?.first()?["term"].as_str()? {
                "FiveHours" => Some(300),
                "SevenDays" | "WeeklyAll" | "WeeklyOpus" | "WeeklySonnet" | "WeeklyApps" | "WeeklyCowork" => Some(10080),
                _ => None,
            }
        }),
        Provider::Agy => {
            let period = parts.and_then(|p| p.last()).and_then(|term| term["term"].as_str());
            let bucket = crate::agy::bucket_minutes(id);
            let label = match period { Some("FiveHours") => Some(300), Some("SevenDays") => Some(10080), _ => None };
            if bucket.is_some() && label.is_some() && bucket != label { None } else { bucket.or(label) }
        }
        Provider::Codex => parts?.last()?["period"].as_i64().filter(|n| *n > 0),
    }
}

fn local_windows(saved: &crate::accounts::Snapshot, provider: Provider, now: i64, interval: u64) -> Vec<Value> {
    let checked = saved.checked_at.as_ref().and_then(|t| timestamp(&json!(t))).unwrap_or(0);
    saved.windows.iter().filter(|w| w["id"].is_string() && w["label"].is_string() && w["utilization"].as_f64().is_some_and(|v| (0.0..=100.0).contains(&v)))
        .map(|w| {
            let mut item = w.clone();
            for field in ["observedAt", "resetsAt", "cycleEnd"] {
                let valid = timestamp(&w[field]).filter(|t| chrono::DateTime::from_timestamp_millis(*t).is_some());
                item[field] = json!(valid.map(iso));
            }
            // Claude and agy return absolute deadlines. Codex can also report a countdown.
            if provider != Provider::Codex && item["cycleEnd"].is_null() {
                item["cycleEnd"] = item["resetsAt"].clone();
            }
            if item["resetsAt"].is_null() { item["resetsAt"] = item["cycleEnd"].clone(); }
            item["windowMinutes"] = json!(stored_window_minutes(w, provider));
            if !matches!(item["origin"].as_str(), Some("api" | "cli")) {
                item.as_object_mut().unwrap().remove("origin");
            }
            if let Some(ids) = item.get_mut("legacyIds") {
                if let Some(aliases) = ids.as_array_mut() { aliases.retain(Value::is_string); }
                if ids.as_array().is_none_or(Vec::is_empty) {
                    item.as_object_mut().unwrap().remove("legacyIds");
                }
            }
            let at = timestamp(&item["observedAt"]).unwrap_or(checked);
            let state = freshness(&item, at, now, interval, false, true);
            with_freshness(&item, "local", state)
        }).collect()
}

fn normalize_history_ids(history: &mut [Value], windows: &[Value]) {
    // Never collapse two saved readings or match a different period.
    let resolved: Vec<_> = history.iter().map(|row| {
        let current = crate::live::window_for_id(windows, row["id"].as_str()?)?;
        if current["label"] != row["label"] || current["windowMinutes"] != row["windowMinutes"] { return None; }
        current["id"].as_str().map(str::to_owned)
    }).collect();
    let mut counts = HashMap::new();
    for (row, mapped) in history.iter().zip(&resolved) {
        if let Some(id) = mapped.as_deref().or_else(|| row["id"].as_str()) {
            *counts.entry(id.to_owned()).or_insert(0) += 1;
        }
    }
    for (row, id) in history.iter_mut().zip(resolved) {
        if let Some(id) = id.filter(|id| counts.get(id) == Some(&1)) { row["id"] = json!(id); }
    }
}

fn with_freshness(w: &Value, source: &str, freshness: &str) -> Value {
    let mut w = w.clone();
    w["source"] = json!(source);
    w["freshness"] = json!(freshness);
    w
}

/// "someone@example.com" -> "s***@e***.com".
pub fn mask_email(email: &str) -> String {
    crate::paths::mask_email_address(email)
}

#[cfg(test)]
mod regression_tests {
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
    fn resume_retries_an_enabled_provider_without_a_scheduled_deadline() {
        let root = tempfile::tempdir().unwrap();
        let cfg = test_codex_config(root.path());
        let provider = Provider::Codex;
        let auth = json!({"tokens":{"account_id":"fixture-account","access_token":"fixture-token"}});
        std::fs::write(cfg.codex[0].join("auth.json"), auth.to_string()).unwrap();
        let mut backend = Backend::new(cfg, Arc::new(TokenMockHttp::new(&[])));
        let (_, mut ticket) = backend.begin_for(provider, Refresh::Requested(true)).unwrap();
        for code in ["disabled", "auth", "expired"] {
            backend.finish(ticket, Err(FetchError::new(code, "fixture", false)));
            assert_eq!(backend.schedule(provider).0, None, "{code}");
            assert!(backend.auto_poll_enabled(provider), "{code}");
            (_, ticket) = backend.begin_for(provider, Refresh::Requested(true)).unwrap();
        }
    }

    #[test]
    fn manual_refresh_distinguishes_an_unreadable_login_from_a_missing_login() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("claude");
        std::fs::create_dir(&home).unwrap();
        let config = Config {
            claude: vec![home.clone()], default_claude_home: None, codex: vec![], agy: vec![],
            custom_homes: Default::default(), live_usage: false, allow_agy_cli: false, data: root.path().join("data"),
            agy_target: "unused-fixture".into(), agy_running: || Ok(false), cloud_code_hosts: vec![], agy_cli: None,
            clock: Arc::new(crate::clock::SystemClock), userinfo_url: None, auto_discover: false, login_settle_ms: 0,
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
        for (legacy, valid) in [(json!(["v1"]), true), (json!(["v1", 1]), true),
            (json!([42]), false), (json!([]), false), (json!("v1"), false)] {
            saved.windows = vec![json!({"id":"w", "label":"week", "utilization":23, "legacyIds":legacy})];
            let cached = local_windows(&saved, Provider::Codex, 100, 60);
            assert_eq!(cached[0].get("legacyIds").cloned(), valid.then(|| json!(["v1"])));
            assert_eq!(crate::live::window_for_id(&cached, "v1"), valid.then(|| &cached[0]));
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

        let http = Arc::new(TokenMockHttp::new(&[("tok-inactive", 42.5), ("tok-active", 15.0)]));
        let mut backend = Backend::new(cfg.clone(), http.clone());
        backend.saving = true;

        let (active_job, active_ticket) = backend.begin_current_saved_check(Provider::Codex).unwrap();
        assert_eq!(active_ticket.account(), active_key);
        assert_eq!(backend.active_in_flight_key(Provider::Codex), Some(active_key.as_str()));

        let saved_jobs = backend.begin_saved_accounts_check_except(Provider::Codex, Some(active_ticket.account()));
        assert_eq!(saved_jobs.len(), 1);
        assert_eq!(saved_jobs[0].0, inactive_key);
        assert!(backend.begin_saved_accounts_check_except(Provider::Codex, Some(active_ticket.account())).is_empty());
        assert_eq!(codex_provider(&backend.snapshot())["checkingSavedAccounts"], true);

        let saved_results: Vec<_> = saved_jobs
            .into_iter()
            .map(|(key, job)| (key, crate::live::fetch_guarded(http.as_ref(), &cfg, &job, cfg.clock.now_ms())))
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
            .map(|(key, job)| (key, crate::live::fetch_guarded(http.as_ref(), &cfg, &job, cfg.clock.now_ms())))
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
            .map(|(key, job)| (key, crate::live::fetch_guarded(http2.as_ref(), &cfg2, &job, cfg2.clock.now_ms())))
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
}
