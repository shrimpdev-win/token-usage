//! Route refresh requests, start independent provider jobs and publish results.
//! Keep network and external CLI calls outside the backend lock.
use super::{
    agy,
    backend::{self, Refresh},
    http, live, lock, paths, prepare_codex_read, publish, PollWake, Provider, Shared, LOCAL_WORK, T,
};
use serde_json::{json, Value};
use std::{
    sync::{Arc, Mutex},
    thread,
};
use tauri::{AppHandle, Manager};

fn should_fetch_profile(live_usage: bool, job: &live::Job, usage_succeeded: bool) -> bool {
    live_usage
        && job.token.is_some()
        && (job.want_profile || job.want_email)
        && (!job.expired || (job.provider == Provider::Claude && usage_succeeded))
}

fn spawn_profile(
    app: &AppHandle,
    state: &Shared,
    http: &Arc<dyn http::Http>,
    userinfo: Option<String>,
    job: &live::Job,
    ticket: &backend::Ticket,
) {
    if !lock(&state.backend).start_profile(ticket) {
        return;
    }
    let (handle, shared, http, profile_job, profile_ticket) = (
        app.clone(),
        state.clone(),
        http.clone(),
        job.clone(),
        ticket.clone(),
    );
    let worker = thread::Builder::new()
        .name("quota-profile".into())
        .spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                match (profile_job.provider, userinfo.as_deref()) {
                    (Provider::Agy, Some(url)) => agy::fetch_email(http.as_ref(), url, &profile_job),
                    _ => live::fetch_profile(http.as_ref(), &profile_job),
                }
            }))
            .unwrap_or_else(|_| Err(live::FetchError::new("internal", T::ProfileInterrupted, true)));
            let Some(_operation) = LOCAL_WORK.enter() else {
                return;
            };
            let applied = lock(&shared.backend).finish_profile(profile_ticket, result);
            if applied {
                publish(&handle);
            }
        });
    if worker.is_err() {
        let failure = live::FetchError::new("internal", T::ProfileInterrupted, true);
        let applied = lock(&state.backend).finish_profile(ticket.clone(), Err(failure));
        if applied {
            publish(app);
        }
    }
}

/// Look up one provider in the background. Concurrent requests for the same provider are
/// merged by the backend into one follow-up; the result is published as soon as it lands.
pub(super) fn trigger(app: &AppHandle, provider: Provider, cause: Refresh) {
    let Some(state) = app.try_state::<Shared>() else {
        return;
    };
    if provider == Provider::Codex {
        prepare_codex_read(&state);
    }
    let job = lock(&state.backend).begin_for(provider, cause);
    if let Some(work) = job {
        publish(app);
        run_job(app, work);
    }
}

pub(super) fn run_job(app: &AppHandle, initial: (live::Job, backend::Ticket)) {
    let handle = app.clone();
    let ticket = initial.1.clone();
    let worker = thread::Builder::new()
        .name(format!("quota-{}", ticket.provider.id()))
        .spawn(move || {
            let app = handle;
            let state = app.state::<Shared>();
            let mut work = initial;
            loop {
                let Some(operation) = LOCAL_WORK.enter() else {
                    return;
                };
                let (job, ticket) = work;
                let (http, config) = {
                    let b = lock(&state.backend);
                    (b.http.clone(), b.config.clone())
                };
                // Binding an opaque credential to its Google subject changes its account key.
                // Finish the quota ticket before starting that identity transition.
                let profile_after_usage = job.expired || ticket.opaque_agy();
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    if !profile_after_usage && should_fetch_profile(config.live_usage, &job, false) {
                        spawn_profile(&app, &state, &http, config.userinfo_url.clone(), &job, &ticket);
                    }
                    drop(operation);
                    ticket.fetch(http.as_ref(), &config, &job)
                }))
                .unwrap_or_else(|_| Err(live::FetchError::new("internal", T::QuotaInterrupted, true)));
                let Some(_operation) = LOCAL_WORK.enter() else {
                    return;
                };
                let succeeded = result.is_ok();
                let next = lock(&state.backend).finish_and_continue(ticket.clone(), result);
                publish(&app);
                if profile_after_usage && should_fetch_profile(config.live_usage, &job, succeeded) {
                    spawn_profile(&app, &state, &http, config.userinfo_url.clone(), &job, &ticket);
                }
                let _ = state.wake.send(PollWake::Replan);
                let Some(next) = next else { return };
                work = next;
            }
        });
    if worker.is_err() {
        // Failure to create a worker must not leave the service permanently loading.
        let state = app.state::<Shared>();
        let failure = live::FetchError::new("internal", T::QuotaInterrupted, true);
        lock(&state.backend).finish(ticket, Err(failure));
        publish(app);
        let _ = state.wake.send(PollWake::Replan);
    }
}

const SAVED_CHECK_CONCURRENCY: usize = 4;

/// A slow account must not stall the rest of the queue. Workers take the next
/// eligible job as soon as they finish and never hold a lock across an HTTP call.
fn process_saved_jobs<Job: Send, Row: Send>(
    jobs: Vec<Job>,
    check: impl Fn(Job) -> Option<Row> + Sync,
) -> Vec<Row> {
    let count = jobs.len().min(SAVED_CHECK_CONCURRENCY);
    let queue = Mutex::new(jobs.into_iter());
    let worker = || {
        let mut results = Vec::new();
        loop {
            let Some(job) = lock(&queue).next() else {
                break;
            };
            if let Some(row) = check(job) {
                results.push(row);
            }
        }
        results
    };
    thread::scope(|scope| {
        // Use this thread as the first worker, even when helpers cannot start.
        let helpers: Vec<_> = (1..count)
            .filter_map(|_| {
                thread::Builder::new()
                    .name("saved-quota".into())
                    .spawn_scoped(scope, worker)
                    .ok()
            })
            .collect();
        let mut results = worker();
        for helper in helpers {
            if let Ok(rows) = helper.join() {
                results.extend(rows);
            }
        }
        results
    })
}

pub(super) fn run_saved_accounts_check(
    app: &AppHandle,
    provider: Provider,
    http: Arc<dyn http::Http>,
    config: paths::Config,
    saved_jobs: Vec<(String, live::Job)>,
) -> bool {
    let state = app.state::<Shared>().inner().clone();
    let app = app.clone();
    thread::Builder::new()
        .name("saved-check".into())
        .spawn(move || {
            let results = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                process_saved_jobs(saved_jobs, |(key, job)| {
                    let operation = LOCAL_WORK.enter()?;
                    if !lock(&state.backend).saved_job_pending(provider, &key) {
                        return None;
                    }
                    drop(operation);
                    let result = live::fetch_guarded(http.as_ref(), &config, &job, config.clock.now_ms());
                    Some((key, result))
                })
            }))
            .unwrap_or_default();

            let Some(_operation) = LOCAL_WORK.enter() else {
                return;
            };
            lock(&state.backend).finish_saved_accounts_check(provider, results);
            publish(&app);
            let _ = state.wake.send(PollWake::Replan);
        })
        .is_ok()
}

fn record_manual_refresh(last: &mut Option<Value>, attempted: usize, skipped: Option<&str>) -> Value {
    let outcome = json!({"attempted": attempted, "skippedReason": skipped});
    let duplicate = skipped == Some("in_flight")
        && last
            .as_ref()
            .is_some_and(|r| r["attempted"].as_u64().is_some_and(|n| n > 0));
    if !duplicate {
        *last = Some(outcome.clone());
    }
    outcome
}

/// A tray action or a second service can update the global result during publish.
/// Only the command reply belongs to this request. Leave the broadcast unchanged.
fn command_reply(mut status: Value, outcome: Option<Value>) -> Value {
    if let Some(outcome) = outcome {
        status["lastRefreshResult"] = outcome;
    }
    status
}

pub(super) fn refresh(app: &AppHandle, provider: Option<Provider>, cause: Refresh) -> Value {
    let state = app.state::<Shared>();
    if provider.is_none_or(|p| p == Provider::Codex) {
        prepare_codex_read(&state);
    }
    let (jobs, outcome) = {
        let mut backend = lock(&state.backend);
        let providers = provider.map_or_else(|| backend.visible_providers(), |p| vec![p]);
        let jobs = backend.begin_batch(&providers, cause);
        let outcome = matches!(cause, Refresh::Requested(true)).then(|| {
            let skipped = jobs.is_empty().then(|| backend.skip_reason(&providers));
            record_manual_refresh(&mut lock(&state.last_refresh), jobs.len(), skipped)
        });
        (jobs, outcome)
    };
    let status = command_reply(publish(app), outcome);
    for job in jobs {
        run_job(app, job);
    }
    status
}

pub(super) fn native_refresh(app: &AppHandle, cause: Refresh) {
    let app = app.clone();
    std::thread::spawn(move || {
        let Some(_operation) = LOCAL_WORK.enter() else {
            return;
        };
        if app.try_state::<Shared>().is_some() {
            refresh(&app, None, cause);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_queue_is_bounded_and_keeps_working_while_the_first_account_is_slow() {
        use std::sync::{
            atomic::{AtomicUsize, Ordering::SeqCst},
            mpsc,
        };
        let (unblock, wait) = mpsc::channel();
        let wait = Mutex::new(wait);
        let active = AtomicUsize::new(0);
        let peak = AtomicUsize::new(0);
        let mut rows = process_saved_jobs((0..12).collect(), |index| {
            peak.fetch_max(active.fetch_add(1, SeqCst) + 1, SeqCst);
            if index == 0 {
                // A chunked queue would wait for this request before starting the fifth.
                lock(&wait)
                    .recv_timeout(std::time::Duration::from_secs(10))
                    .ok()?;
            } else if index == SAVED_CHECK_CONCURRENCY {
                unblock.send(()).ok()?;
            }
            active.fetch_sub(1, SeqCst);
            (index != 3).then_some(index)
        });
        rows.sort_unstable();
        assert_eq!(rows, (0..12).filter(|i| *i != 3).collect::<Vec<_>>());
        assert!(peak.load(SeqCst) <= SAVED_CHECK_CONCURRENCY);
        assert_eq!(active.load(SeqCst), 0);
    }

    #[test]
    fn expired_tokens_wait_for_usage_success_before_fetching_profile() {
        let mut job = live::Job {
            provider: Provider::Claude,
            token: Some("t".into()),
            account_id: None,
            expired: true,
            want_profile: true,
            agy_project: None,
            want_email: false,
        };
        assert!(!should_fetch_profile(true, &job, false));
        assert!(should_fetch_profile(true, &job, true));
        assert!(!should_fetch_profile(false, &job, true));
        job.expired = false;
        assert!(should_fetch_profile(true, &job, false));

        // Expired agy token must NOT trigger Google userinfo even after `agy -p /usage` succeeds.
        let mut agy_job = live::Job {
            provider: Provider::Agy,
            token: Some("expired-agy".into()),
            account_id: None,
            expired: true,
            want_profile: false,
            agy_project: None,
            want_email: true,
        };
        assert!(!should_fetch_profile(true, &agy_job, false));
        assert!(!should_fetch_profile(true, &agy_job, true));
        agy_job.expired = false;
        assert!(should_fetch_profile(true, &agy_job, true));
    }

    #[test]
    fn duplicate_refresh_preserves_the_started_request() {
        let mut last = None;
        record_manual_refresh(&mut last, 2, None);
        let duplicate = record_manual_refresh(&mut last, 0, Some("in_flight"));
        assert_eq!(duplicate, json!({"attempted":0,"skippedReason":"in_flight"}));
        assert_eq!(last, Some(json!({"attempted":2,"skippedReason":null})));
        record_manual_refresh(&mut last, 0, Some("read_error"));
        assert_eq!(last.unwrap()["skippedReason"], "read_error");
    }

    #[test]
    fn overlapping_refresh_replies_keep_their_own_outcomes() {
        let shared = Mutex::new(None);
        let started = record_manual_refresh(&mut lock(&shared), 1, None);
        // Force this ordering without relying on thread scheduling or sleeps.
        let held = thread::scope(|scope| {
            scope
                .spawn(|| record_manual_refresh(&mut lock(&shared), 0, Some("backoff")))
                .join()
                .unwrap()
        });
        let broadcast = json!({"revision": 7, "lastRefreshResult": *lock(&shared)});
        let first = command_reply(broadcast.clone(), Some(started));
        let second = command_reply(broadcast.clone(), Some(held));
        assert_eq!(first["revision"], 7);
        assert_eq!(first["lastRefreshResult"]["attempted"], 1);
        assert_eq!(second["lastRefreshResult"]["skippedReason"], "backoff");
        assert_eq!(command_reply(broadcast, None), second);
    }
}
