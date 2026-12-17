use crate::i18n::{Message as M, Text as T};
// OS notifications when remaining capacity crosses thresholds.
//
// State is kept per provider + account + window, so one account never silences or
// re-arms another. Only fresh readings count: a stale or expired value can neither raise
// a new alert nor re-arm one. An alert re-arms only once that account is seen recovering
// past the threshold plus a margin, so a value hovering around a threshold alerts once.
use chrono::{Datelike, Local, TimeZone};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeSet, HashMap},
    path::Path,
};

use crate::accounts::{now_ms, timestamp};

// Default remaining-capacity thresholds (percent). Keep in sync with src/config/alerts.ts and
// ALERT_REARM_MARGIN in src/lib/alerts.ts.
pub const REMAINING_WARN: f64 = 20.0;
pub const REMAINING_CRITICAL: f64 = 5.0;
pub const REARM_MARGIN: f64 = 5.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Level {
    Ok,
    Warn,
    Critical,
}

pub fn remaining_text(remaining: f64) -> String {
    let value = remaining.clamp(0.0, 100.0);
    // Percentage points, shared with src/lib/format.ts. Thresholds still use the raw value.
    const DISPLAY_EPSILON: f64 = 1e-9;
    let whole = (value + DISPLAY_EPSILON).floor() as u8;
    if value > 0.0 && whole == 0 {
        T::BelowOne.get().into()
    } else {
        format!("{whole}%")
    }
}

#[test]
fn remaining_percent_floors_without_reporting_false_zero() {
    assert_eq!(
        [0.0, 0.5, 1.0, 4.5, 20.9, 100.0].map(remaining_text),
        ["0%", T::BelowOne.get(), "1%", "4%", "20%", "100%"]
    );
}

pub fn level(remaining: f64) -> Level {
    level_with(remaining, REMAINING_WARN, REMAINING_CRITICAL)
}

pub fn level_with(remaining: f64, warn: f64, critical: f64) -> Level {
    if remaining <= critical {
        Level::Critical
    } else if remaining <= warn {
        Level::Warn
    } else {
        Level::Ok
    }
}

/// Level after a reading, given the last one: worse levels apply at once; better ones
/// only after clearing the threshold that was crossed by `REARM_MARGIN`.
pub fn next_level(before: Level, remaining: f64) -> Level {
    next_level_with(before, remaining, REMAINING_WARN, REMAINING_CRITICAL)
}

pub fn next_level_with(before: Level, remaining: f64, warn: f64, critical: f64) -> Level {
    let raw = level_with(remaining, warn, critical);
    if raw >= before {
        return raw;
    }
    match before {
        Level::Critical if remaining > warn + REARM_MARGIN => Level::Ok,
        Level::Critical if remaining > critical + REARM_MARGIN => Level::Warn,
        Level::Warn if remaining > warn + REARM_MARGIN => Level::Ok,
        _ => before,
    }
}

/// "리셋 오늘 17:10 (2시간 30분 후)" in `tz`; None when the reset is unknown or passed.
pub fn reset_text<Tz: TimeZone>(reset_ms: i64, now_ms: i64, tz: &Tz) -> Option<String>
where
    Tz::Offset: std::fmt::Display,
{
    if reset_ms <= now_ms {
        return None;
    }
    let left_min = (reset_ms - now_ms) / 60_000;
    let at = tz.timestamp_millis_opt(reset_ms).single()?;
    let now = tz.timestamp_millis_opt(now_ms).single()?;
    let days = (at.date_naive() - now.date_naive()).num_days();
    let day = match days {
        0 => T::Today.get().to_string(),
        1 => T::Tomorrow.get().to_string(),
        _ => M::month_day(at.month().to_string(), at.day().to_string()).to_string(),
    };
    let (d, h, m) = (left_min / 1440, left_min % 1440 / 60, left_min % 60);
    let left = match (d, h, m) {
        (0, 0, 0) => T::Soon.get().to_string(),
        (0, 0, m) => M::in_minutes(m.to_string()).to_string(),
        (0, h, 0) => M::in_hours(h.to_string()).to_string(),
        (0, h, m) => M::in_hours_minutes(h.to_string(), m.to_string()).to_string(),
        (d, 0, _) => M::in_days(d.to_string()).to_string(),
        (d, h, _) => M::in_days_hours(d.to_string(), h.to_string()).to_string(),
    };
    Some(M::reset_at(day, at.format("%H:%M").to_string(), left).to_string())
}

#[derive(Debug, PartialEq)]
pub struct Alert {
    pub title: String,
    pub body: String,
}

#[derive(Clone)]
pub struct AlertPreferences {
    pub low: bool,
    pub reset: bool,
    pub warn_percent: f64,
    pub critical_percent: f64,
    pub muted_providers: BTreeSet<String>,
}

impl AlertPreferences {
    pub fn basic(low: bool, reset: bool) -> Self {
        Self {
            low,
            reset,
            warn_percent: REMAINING_WARN,
            critical_percent: REMAINING_CRITICAL,
            muted_providers: BTreeSet::new(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum ResetWatch {
    Waiting,
    Retry,
}

#[derive(Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Monitor {
    #[serde(default)]
    seen: HashMap<String, Level>,
    #[serde(default)]
    resets: HashMap<String, ResetWatch>,
    #[serde(default)]
    cycle_ends: HashMap<String, (i64, i64)>,
}

const MONITOR_STATE_LIMIT: u64 = 1024 * 1024;

impl Monitor {
    pub fn load(path: &Path) -> Self {
        crate::accounts::read_bounded(path, MONITOR_STATE_LIMIT)
            .ok()
            .flatten()
            .and_then(|bytes| serde_json::from_slice::<Self>(&bytes).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let bytes = serde_json::to_vec(self)?;
        crate::accounts::write_secure_atomic(path, &bytes)
    }

    /// Alerts for fresh windows whose level got worse than last seen for that account.
    pub fn check(&mut self, providers: &Value) -> Vec<Alert> {
        self.check_at(providers, now_ms(), &Local)
    }

    pub fn check_at<Tz: TimeZone>(&mut self, providers: &Value, now: i64, tz: &Tz) -> Vec<Alert>
    where
        Tz::Offset: std::fmt::Display,
    {
        let mut alerts = vec![];
        self.deliver_at(providers, now, tz, |alert| {
            alerts.push(alert);
            Ok(())
        });
        alerts
    }

    /// None means no delivery was attempted. A failed threshold is retried on a fresh reading.
    pub fn deliver_at<Tz: TimeZone>(
        &mut self,
        providers: &Value,
        now: i64,
        tz: &Tz,
        send: impl FnMut(Alert) -> Result<(), String>,
    ) -> Option<Vec<String>>
    where
        Tz::Offset: std::fmt::Display,
    {
        self.observe_at(providers, now, tz, true, send)
    }

    pub fn observe_at<Tz: TimeZone>(
        &mut self,
        providers: &Value,
        now: i64,
        tz: &Tz,
        enabled: bool,
        send: impl FnMut(Alert) -> Result<(), String>,
    ) -> Option<Vec<String>>
    where
        Tz::Offset: std::fmt::Display,
    {
        self.observe_with_alerts_at(providers, now, tz, AlertPreferences::basic(enabled, false), send)
    }

    pub fn observe_with_alerts_at<Tz: TimeZone>(
        &mut self,
        providers: &Value,
        now: i64,
        tz: &Tz,
        prefs: AlertPreferences,
        mut send: impl FnMut(Alert) -> Result<(), String>,
    ) -> Option<Vec<String>>
    where
        Tz::Offset: std::fmt::Display,
    {
        let warn = prefs.warn_percent.clamp(2.0, 50.0);
        let critical = prefs.critical_percent.clamp(1.0, (warn - 1.0).max(1.0));
        let mut errors = None;
        for p in providers.as_array().into_iter().flatten() {
            let Some(account) = p["activeAccountId"].as_str() else {
                continue;
            };
            let provider = p["provider"].as_str().unwrap_or_default();
            let muted = prefs.muted_providers.contains(provider);
            let label = p["label"].as_str().unwrap_or_default();
            for w in p["windows"].as_array().into_iter().flatten() {
                if w["freshness"].as_str() != Some("fresh") {
                    continue;
                }
                let Some(used) = w["utilization"].as_f64() else {
                    continue;
                };
                let remaining = 100.0 - used.clamp(0.0, 100.0);
                let key = format!(
                    "{provider}\u{1f}{account}\u{1f}{}",
                    w["id"].as_str().unwrap_or_default()
                );
                let mut new_cycle = false;
                if let (Some(end), Some(observed)) = (timestamp(&w["cycleEnd"]), timestamp(&w["observedAt"]))
                {
                    let (previous_end, last_observed) =
                        self.cycle_ends.entry(key.clone()).or_insert((end, observed));
                    if observed < *last_observed {
                        if *last_observed > now.saturating_add(60_000) {
                            // Local clock rolled back from a future timestamp: rebase instead of wedging alerts.
                            *last_observed = observed;
                            *previous_end = end;
                        } else {
                            continue;
                        }
                    }
                    if end > observed && observed > *last_observed {
                        if observed < *previous_end {
                            *previous_end = end; // Updated forecast for the same cycle.
                        } else if end > previous_end.saturating_add(60_000) {
                            new_cycle = true;
                            self.seen.remove(&key);
                            *previous_end = end;
                        }
                        *last_observed = observed;
                    }
                }
                let who = || {
                    p["account"]["email"]
                        .as_str()
                        .map(|e| format!(" ({e})"))
                        .unwrap_or_default()
                };
                let name = w["label"].as_str().unwrap_or_default();
                let low = remaining <= warn;
                let recovered = remaining > warn + REARM_MARGIN;
                let reset_due = match self.resets.get(&key) {
                    Some(ResetWatch::Waiting) => new_cycle || recovered,
                    Some(ResetWatch::Retry) => true,
                    None => false,
                };
                if reset_due {
                    self.resets.remove(&key);
                    if prefs.reset && !muted {
                        let alert = Alert {
                            title: format!("{} · {label}{}", T::QuotaReset.get(), who()),
                            body: M::reset_available(name, remaining_text(remaining)).to_string(),
                        };
                        let failures = errors.get_or_insert_with(Vec::new);
                        if let Err(error) = send(alert) {
                            failures.push(error);
                            self.resets.insert(key.clone(), ResetWatch::Retry);
                        }
                    }
                }
                if low {
                    self.resets.entry(key.clone()).or_insert(ResetWatch::Waiting);
                }
                let before = self.seen.get(&key).copied().unwrap_or(Level::Ok);
                let now_level = next_level_with(before, remaining, warn, critical);
                if now_level > before {
                    if !prefs.low || muted {
                        continue;
                    }
                    let title = if remaining <= 0.0 {
                        T::ExhaustedQuota
                    } else if now_level == Level::Critical {
                        T::CriticalQuota
                    } else {
                        T::LowQuota
                    };
                    let title = title.get();
                    let mut body = M::alert_remaining(name, remaining_text(remaining)).to_string();
                    if let Some(reset) = timestamp(&w["resetsAt"]).and_then(|r| reset_text(r, now, tz)) {
                        body.push_str(" · ");
                        body.push_str(&reset);
                    }
                    let failures = errors.get_or_insert_with(Vec::new);
                    if let Err(error) = send(Alert {
                        title: format!("{title} · {label}{}", who()),
                        body,
                    }) {
                        failures.push(error);
                        continue;
                    }
                }
                self.seen.insert(key, now_level);
            }
        }
        errors
    }
}

#[cfg(test)]
mod reset_tests {
    use super::*;
    use serde_json::json;

    fn reading(account: &str, remaining: u8, observed: i64, end: i64, freshness: &str) -> Value {
        json!([{"provider":"codex","label":"Codex","activeAccountId":account,"account":{"email":"test@example.invalid"},
            "windows":[{"id":"week","label":"Weekly","observedAt":observed,"cycleEnd":end,"utilization":100-remaining,"freshness":freshness}]}])
    }

    fn sample(
        m: &mut Monitor,
        account: &str,
        remaining: u8,
        observed: i64,
        end: i64,
        freshness: &str,
        enabled: bool,
    ) -> Vec<Alert> {
        let data = reading(account, remaining, observed, end, freshness);
        let mut sent = Vec::new();
        m.observe_with_alerts_at(
            &data,
            observed,
            &chrono::Utc,
            AlertPreferences::basic(false, enabled),
            |a| {
                sent.push(a);
                Ok(())
            },
        );
        sent
    }

    #[test]
    fn reset_needs_a_previous_low_and_fresh_recovery_for_this_account() {
        let mut m = Monitor::default();
        assert!(sample(&mut m, "a", 85, 1, 300, "fresh", true).is_empty());
        assert!(sample(&mut m, "a", 20, 2, 300, "fresh", false).is_empty());
        for freshness in ["stale", "expired"] {
            assert!(sample(&mut m, "a", 90, 3, 300, freshness, true).is_empty());
        }
        assert!(sample(&mut m, "b", 100, 4, 300, "fresh", true).is_empty());
        assert!(sample(&mut m, "a", 25, 5, 300, "fresh", true).is_empty());
        let sent = sample(&mut m, "a", 26, 6, 300, "fresh", true);
        assert_eq!(sent.len(), 1);
        assert!(sent[0].title.contains("Codex (test@example.invalid)"));
        assert!(sent[0].body.contains("Weekly") && sent[0].body.contains("26%"));
        assert!(sample(&mut m, "a", 80, 7, 300, "fresh", true).is_empty());
    }

    #[test]
    fn new_cycle_alerts_once_and_disabled_delivery_tracks_recovery() {
        for enabled in [false, true] {
            let mut m = Monitor::default();
            assert!(sample(&mut m, "a", 10, 10, 200, "fresh", enabled).is_empty());
            assert!(sample(&mut m, "a", 15, 20, 240, "fresh", enabled).is_empty());
            assert_eq!(
                sample(&mut m, "a", 24, 241, 600, "fresh", enabled).len(),
                usize::from(enabled)
            );
            assert!(sample(&mut m, "a", 24, 242, 600, "fresh", enabled).is_empty());
            assert!(sample(&mut m, "a", 80, 243, 600, "fresh", true).is_empty());
            assert!(sample(&mut m, "a", 20, 244, 600, "fresh", true).is_empty());
            assert_eq!(sample(&mut m, "a", 80, 245, 600, "fresh", true).len(), 1);
        }
    }

    #[test]
    fn failed_reset_delivery_retries_until_one_success() {
        let prefs = AlertPreferences::basic(false, true);
        for (remaining, observed, end) in [(80, 20, 200), (10, 201, 400)] {
            let mut m = Monitor::default();
            assert!(sample(&mut m, "a", 10, 10, 200, "fresh", true).is_empty());
            let data = reading("a", remaining, observed, end, "fresh");
            let result = m.observe_with_alerts_at(&data, observed, &chrono::Utc, prefs.clone(), |_| {
                Err("send failed".into())
            });
            assert_eq!(result, Some(vec!["send failed".to_string()]));
            assert_eq!(
                sample(&mut m, "a", remaining, observed + 1, end, "fresh", true).len(),
                1
            );
            assert!(sample(&mut m, "a", remaining, observed + 2, end, "fresh", true).is_empty());
        }
    }
}
