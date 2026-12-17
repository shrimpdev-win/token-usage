//! Window IDs in older snapshots may include a hash of the original Korean label.
//! Keep that representation on disk. Render the structured parts only on a UI copy.
use super::{Locale, Message, Text};
use crate::provider::Provider;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Part {
    Name(String),
    Term(Text),
    Period(Option<i64>),
}

impl Part {
    pub(crate) fn render(&self, locale: Locale) -> String {
        match self {
            Self::Name(name) => name.clone(),
            Self::Term(key) => key.at(locale).into(),
            Self::Period(minutes) => period(*minutes, locale),
        }
    }
}

pub(crate) fn period(minutes: Option<i64>, locale: Locale) -> String {
    match minutes {
        Some(300) => Text::FiveHours.at(locale).into(),
        Some(10080) => Text::SevenDays.at(locale).into(),
        Some(n) if n % 1440 == 0 => Message::days((n / 1440).to_string()).at(locale).into_owned(),
        Some(n) if n % 60 == 0 => Message::hours((n / 60).to_string()).at(locale).into_owned(),
        Some(n) => Message::minutes(n.to_string()).at(locale).into_owned(),
        None => Text::Limit.at(locale).into(),
    }
}

pub(crate) fn annotate(window: &mut Value, parts: Vec<Part>) {
    window["label"] = json!(render(&parts, Locale::Ko));
    window["labelParts"] = json!(parts);
}

fn render(parts: &[Part], locale: Locale) -> String {
    parts
        .iter()
        .map(|p| p.render(locale))
        .collect::<Vec<_>>()
        .join(" · ")
}

pub(crate) fn localize(window: &mut Value, provider: Provider, locale: Locale) {
    let parts = window.as_object_mut().and_then(|w| w.remove("labelParts"));
    let label = if let Some(parts) = parts.and_then(|v| serde_json::from_value::<Vec<Part>>(v).ok()) {
        render(&parts, locale)
    } else {
        let Some(label) = window["label"].as_str() else {
            return;
        };
        legacy_label(label, window, provider, locale)
    };
    window["label"] = json!(label);
}

fn legacy_label(label: &str, window: &Value, provider: Provider, locale: Locale) -> String {
    let translate = |part: &str, terms: &[Text]| {
        terms
            .iter()
            .find(|term| part == term.at(Locale::Ko))
            .map_or_else(|| part.to_owned(), |term| term.at(locale).into())
    };
    // Claude put the period before the service-supplied model. Codex and agy
    // put it last. A model or group name may itself contain the separator.
    if provider == Provider::Claude {
        if window["id"] == "seven_day_oauth_apps" && label == Text::WeeklyApps.at(Locale::Ko) {
            return Text::WeeklyApps.at(locale).into();
        }
        let (period, model) = label.split_once(" · ").unwrap_or((label, ""));
        let base = if period == "limit" {
            Text::GenericLimit.at(locale).into()
        } else {
            translate(
                period,
                &[
                    Text::WeeklyAll,
                    Text::SevenDays,
                    Text::FiveHours,
                    Text::GenericLimit,
                ],
            )
        };
        return if model.is_empty() {
            base
        } else {
            format!("{base} · {model}")
        };
    }
    let (group, suffix) = label.rsplit_once(" · ").unwrap_or(("", label));
    let minutes = window["windowMinutes"].as_i64();
    let localized = if provider == Provider::Codex && suffix == period(minutes, Locale::Ko) {
        period(minutes, locale)
    } else {
        translate(suffix, &[Text::Limit, Text::SevenDays, Text::FiveHours])
    };
    if group.is_empty() {
        return localized;
    }
    let group = if provider == Provider::Codex {
        translate(group, &[Text::AdditionalLimit])
    } else {
        group.into()
    };
    format!("{group} · {localized}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::live::codex_windows;

    #[test]
    fn saved_windows_keep_ids_and_custom_names_after_language_changes() {
        let windows = codex_windows(
            &json!({"additional_rate_limits":[{"limit_name":"Review",
            "rate_limit":{"primary_window":{"used_percent":12,"window_minutes":10080}}}]}),
            0,
        );
        let canonical = windows.first().unwrap();
        for legacy in [false, true] {
            let mut w = canonical.clone();
            if legacy {
                w.as_object_mut().unwrap().remove("labelParts");
            }
            localize(&mut w, Provider::Codex, Locale::En);
            assert_eq!(w["label"], "Review · 7 days");
            assert_eq!(w["id"], canonical["id"]);
            assert!(w.get("labelParts").is_none());
        }
        for (locale, expected) in [(Locale::Ko, "한도"), (Locale::En, "Limit")] {
            for structured in [false, true] {
                let mut saved = json!({"id": "limit", "label": "limit · Opus"});
                if structured {
                    saved["labelParts"] = json!([Part::Term(Text::GenericLimit), Part::Name("Opus".into())]);
                }
                localize(&mut saved, Provider::Claude, locale);
                assert_eq!(saved["label"], format!("{expected} · Opus"));
                assert_eq!(saved["id"], "limit");
            }
        }
        let mut custom = json!({});
        let name = Text::FiveHours.at(Locale::Ko);
        annotate(
            &mut custom,
            vec![Part::Name(name.into()), Part::Term(Text::SevenDays)],
        );
        localize(&mut custom, Provider::Codex, Locale::Ja);
        assert_eq!(custom["label"], format!("{name} · 7日間"));
        let week = Text::SevenDays.at(Locale::Ko);
        let mut codex = json!({"label": format!("{name} · {week}"), "windowMinutes":10080});
        localize(&mut codex, Provider::Codex, Locale::En);
        assert_eq!(codex["label"], format!("{name} · 7 days"));
        let mut claude = json!({"label": format!("{week} · {name}")});
        localize(&mut claude, Provider::Claude, Locale::En);
        assert_eq!(claude["label"], format!("7 days · {name}"));
    }
}
