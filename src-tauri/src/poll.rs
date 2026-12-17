//! Event-driven polling and display-only deadlines.
use super::{
    backend::{Backend, Refresh},
    lock, publish,
    refresh::run_job,
    Provider, Shared, LOCAL_WORK,
};
use std::{
    sync::mpsc::{self, RecvTimeoutError},
    time::Duration,
};
use tauri::{AppHandle, Manager};

/// Even with no signed-in accounts, look for changed CLI credentials every minute.
const DISCOVERY_MS: i64 = 60_000;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum PollWake {
    Replan,
    Widget,
    Resume,
    Quit,
}

struct Plan {
    providers: Vec<Provider>,
    cause: Refresh,
    stale_at: Option<i64>,
    wake_tick: i64,
}

impl Plan {
    fn new(backend: &Backend, event: Option<PollWake>) -> Self {
        let clock = &backend.config.clock;
        let tick = clock.monotonic_ms();
        let now = clock.now_ms();
        let resume = event == Some(PollWake::Resume);
        let stale_at = backend.next_stale_at();
        let mut wait_ms = DISCOVERY_MS;
        if let Some(at) = stale_at {
            wait_ms = wait_ms.min(at.saturating_sub(now).max(0));
        }
        let mut providers = Vec::new();
        for provider in Provider::ALL {
            let (due, expiry) = backend.schedule(provider);
            if due == Some(0) || (resume && backend.auto_poll_enabled(provider)) {
                providers.push(provider);
            }
            for delay in [due, expiry].into_iter().flatten().filter(|ms| *ms > 0) {
                wait_ms = wait_ms.min(delay);
            }
        }
        Self {
            providers,
            cause: if resume {
                Refresh::Resume
            } else {
                Refresh::Scheduled
            },
            stale_at,
            wake_tick: tick.saturating_add(wait_ms),
        }
    }

    /// Time spent finding accounts, publishing and starting workers counts against
    /// the wait. A slow snapshot must not push the next provider's deadline back.
    fn remaining(&self, tick: i64, now: i64, reset: Option<i64>) -> Duration {
        let mut ms = self.wake_tick.saturating_sub(tick);
        for deadline in [reset, self.stale_at].into_iter().flatten() {
            ms = ms.min(deadline.saturating_sub(now));
        }
        Duration::from_millis(ms.clamp(0, DISCOVERY_MS) as u64)
    }
}

pub(super) fn poll(app: AppHandle, wake: mpsc::Receiver<PollWake>) {
    std::thread::spawn(move || {
        let mut event = None;
        let mut stale_at = None;
        loop {
            let Some(operation) = LOCAL_WORK.enter() else {
                return;
            };
            let state = app.state::<Shared>();
            let clock = lock(&state.backend).config.clock.clone();
            let now = clock.now_ms();
            let reset = *lock(&state.next_reset);
            if event != Some(PollWake::Replan)
                || reset.is_some_and(|t| t <= now)
                || stale_at.is_some_and(|t| t <= now)
            {
                publish(&app);
            }
            let (plan, jobs) = {
                let mut backend = lock(&state.backend);
                let plan = Plan::new(&backend, event);
                let jobs = backend.begin_batch(&plan.providers, plan.cause);
                (plan, jobs)
            };
            stale_at = plan.stale_at;
            // One loading snapshot for the whole batch; results still arrive independently.
            if !jobs.is_empty() {
                publish(&app);
                for job in jobs {
                    run_job(&app, job);
                }
            }
            let reset = *lock(&state.next_reset);
            let wait = plan.remaining(clock.monotonic_ms(), clock.now_ms(), reset);
            drop(operation);
            event = match wake.recv_timeout(wait) {
                Ok(mut reason) => {
                    for queued in wake.try_iter() {
                        reason = reason.max(queued);
                    }
                    if reason == PollWake::Quit {
                        return;
                    }
                    Some(reason)
                }
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return,
            };
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn work_time_counts_against_poll_and_display_deadlines() {
        let plan = Plan {
            providers: vec![],
            cause: Refresh::Scheduled,
            stale_at: Some(120_000),
            wake_tick: 25_000,
        };
        assert_eq!(plan.remaining(19_000, 100_000, None), Duration::from_secs(6));
        assert_eq!(
            plan.remaining(19_000, 100_000, Some(103_000)),
            Duration::from_secs(3)
        );
        assert_eq!(plan.remaining(19_000, 119_000, None), Duration::from_secs(1));
        assert_eq!(plan.remaining(26_000, 100_000, None), Duration::ZERO);
        assert_eq!(plan.remaining(19_000, 121_000, None), Duration::ZERO);
    }
}
