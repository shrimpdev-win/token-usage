//! Read-only checks for saved sign-ins. A result belongs to the exact snapshot
//! from which the job was built. Only a small, localizable reason reaches the UI.
use super::{
    index, remember_hold, server_wait, Backend, Entry, FetchError, Fetched, Job, Provider, Store, Success,
    Ticket,
};
use crate::accounts::{iso, timestamp, Snapshot};
use serde_json::json;
use std::collections::HashMap;

#[derive(Clone, Copy, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum CheckError {
    Expired,
    RateLimited,
    Failed,
}

impl CheckError {
    fn from_fetch(error: &FetchError) -> Self {
        if error.retry_after.is_some_and(|seconds| seconds > 0) {
            return Self::RateLimited;
        }
        match error.code.as_str() {
            "expired" | "auth" => Self::Expired,
            "rate_limited" => Self::RateLimited,
            _ => Self::Failed,
        }
    }
}

struct Revision {
    fingerprint: String,
    saved_at: String,
}

impl Revision {
    fn new(snapshot: &Snapshot) -> Self {
        Self {
            fingerprint: snapshot.fingerprint.clone(),
            saved_at: snapshot.saved_at.clone(),
        }
    }

    fn matches(&self, snapshot: &Snapshot) -> bool {
        self.fingerprint == snapshot.fingerprint && self.saved_at == snapshot.saved_at
    }
}

#[derive(Default)]
pub(super) struct SavedChecks {
    // Keep the batch reserved, even if every entry was invalidated, until its
    // worker exits. A late worker cannot finish the next batch by mistake.
    pending: Option<HashMap<String, Revision>>,
    errors: HashMap<String, (Revision, CheckError)>,
}

impl SavedChecks {
    pub(super) fn running(&self) -> bool {
        self.pending.is_some()
    }

    pub(super) fn invalidate(&mut self) {
        if let Some(pending) = &mut self.pending {
            pending.clear();
        }
        self.errors.clear();
    }

    pub(super) fn forget(&mut self, key: &str) {
        if let Some(pending) = &mut self.pending {
            pending.remove(key);
        }
        self.errors.remove(key);
    }

    pub(super) fn error(&self, snapshot: &Snapshot) -> Option<CheckError> {
        let (revision, error) = self.errors.get(&snapshot.key)?;
        revision.matches(snapshot).then_some(*error)
    }
}

impl Backend {
    /// Join an active lookup without queuing a second network call.
    pub fn begin_current_saved_check(&mut self, provider: Provider) -> Option<(Job, Ticket)> {
        if !self.remote_enabled || !self.saving || self.state(provider).saved.running() {
            return None;
        }
        if self.state(provider).in_flight.is_some() {
            // A CLI may have rotated the token since the last published snapshot.
            self.rediscover();
            let current = self.request_login(provider).is_some();
            let state = self.state(provider);
            state.checking_current_saved = true;
            if current && (state.account != state.in_flight || state.attempt_account != state.account) {
                state.pending = Some(true);
            }
            return None;
        }
        let job = self.begin(provider, true)?;
        self.state(provider).checking_current_saved = true;
        Some(job)
    }

    pub fn active_in_flight_key(&self, provider: Provider) -> Option<&str> {
        self.states[index(provider)].in_flight.as_deref()
    }

    pub fn begin_saved_accounts_check(&mut self, provider: Provider) -> Vec<(String, Job)> {
        self.begin_saved_accounts_check_except(provider, None)
    }

    pub fn begin_saved_accounts_check_except(
        &mut self,
        provider: Provider,
        skip_key: Option<&str>,
    ) -> Vec<(String, Job)> {
        if !self.remote_enabled || !self.saving || self.state(provider).saved.running() {
            return vec![];
        }
        let Ok(entries) = self.store.entries(provider) else {
            return vec![];
        };
        let now = self.config.clock.monotonic_ms();
        let state = self.state(provider);
        state.saved.errors.clear();
        let mut pending = HashMap::new();
        let mut jobs = Vec::new();
        for entry in entries {
            let Entry::Ok(snapshot) = entry else { continue };
            let key = &snapshot.key;
            if skip_key == Some(key)
                || state.in_flight.as_ref() == Some(key)
                || (state.checking_current_saved && state.account.as_ref() == Some(key))
            {
                continue;
            }
            let revision = Revision::new(&snapshot);
            let error = if state.server_holds.get(key).is_some_and(|until| *until > now) {
                CheckError::RateLimited
            } else {
                // Parse the bytes already decrypted and checked by entries().
                match Store::snapshot_login(provider, &snapshot) {
                    Ok(login) if login.expired => CheckError::Expired,
                    Ok(login) if login.token.is_some() => {
                        pending.insert(key.clone(), revision);
                        jobs.push((key.clone(), crate::live::job_for_saved(&login)));
                        continue;
                    }
                    _ => CheckError::Failed,
                }
            };
            state.saved.errors.insert(key.clone(), (revision, error));
        }
        if !pending.is_empty() {
            state.saved.pending = Some(pending);
        }
        jobs
    }

    pub(crate) fn saved_job_pending(&self, provider: Provider, key: &str) -> bool {
        self.remote_enabled
            && self.saving
            && self.states[index(provider)]
                .saved
                .pending
                .as_ref()
                .is_some_and(|pending| pending.contains_key(key))
    }

    pub fn finish_saved_accounts_check(
        &mut self,
        provider: Provider,
        results: Vec<(String, Result<Fetched, FetchError>)>,
    ) {
        let Some(mut pending) = self.state(provider).saved.pending.take() else {
            return;
        };
        if !self.saving {
            return;
        }
        let now = self.config.clock.now_ms();
        let tick = self.config.clock.monotonic_ms();
        for (key, result) in results {
            let error = match &result {
                Ok(fetched) => fetched.partial_error.as_ref(),
                Err(error) => Some(error),
            };
            // Rate limits follow the account, even if it became active meanwhile.
            if let Some(seconds) = error.and_then(|e| server_wait(e, tick, 1)) {
                let state = self.state(provider);
                remember_hold(&mut state.server_holds, &key, tick, seconds);
            }
            let Some(revision) = pending.remove(&key) else {
                continue;
            };
            let Some(saved) = self.store.get(provider, &key).filter(|s| revision.matches(s)) else {
                continue;
            };
            let outcome = match result {
                Ok(fetched) => {
                    // Supplemental CLI failures may coexist with a valid fresh RPC
                    // reading. A cached CLI fallback cannot hide a failed RPC.
                    let failed_rpc = fetched
                        .partial_error
                        .as_ref()
                        .filter(|_| !fetched.cli_failed)
                        .map(CheckError::from_fetch);
                    self.apply_saved_reading(provider, &saved, fetched, now)
                        .and(failed_rpc.map_or(Ok(()), Err))
                }
                Err(error) => Err(CheckError::from_fetch(&error)),
            };
            if let Err(error) = outcome {
                self.state(provider).saved.errors.insert(key, (revision, error));
            }
        }
        // A worker that could not start or complete must not look successful.
        for (key, revision) in pending {
            self.state(provider)
                .saved
                .errors
                .insert(key, (revision, CheckError::Failed));
        }
    }

    fn apply_saved_reading(
        &mut self,
        provider: Provider,
        saved: &Snapshot,
        fetched: Fetched,
        now: i64,
    ) -> Result<(), CheckError> {
        if fetched.windows.is_empty() && fetched.disabled_ids.is_empty() {
            return Err(CheckError::Failed);
        }
        let key = &saved.key;
        let observed = fetched
            .windows
            .iter()
            .filter_map(|w| timestamp(&w["observedAt"]))
            .max()
            .unwrap_or(now);
        let previous = timestamp(&json!(saved.checked_at));
        if previous.is_some_and(|old| observed < old && old <= now.saturating_add(60_000)) {
            return Ok(());
        }
        let mut reading = Success {
            fingerprint: saved.fingerprint.clone(),
            windows: fetched.windows,
            at: observed,
            partial_disabled: fetched.partial_error.is_some().then_some(fetched.disabled_ids),
        };
        reading.retain_saved(provider, saved);
        self.store
            .record_success(provider, key, &reading.windows, &iso(observed))
            .map_err(|_| CheckError::Failed)?;

        // A later switch must not prefer an older in-memory reading to this newer
        // saved observation. The active login will revalidate it on its own.
        let state = self.state(provider);
        if state.account.as_ref() != Some(key)
            && state.successes.get(key).is_some_and(|old| old.at <= observed)
        {
            state.successes.remove(key);
        }
        let plan = fetched.account["plan"].as_str();
        let email = fetched.account["email"].as_str();
        let org = fetched.account["organization"].as_str();
        if plan.is_some() || email.is_some() || org.is_some() {
            self.store
                .set_details(provider, key, email, org, plan)
                .map_err(|_| CheckError::Failed)?;
        }
        Ok(())
    }
}
