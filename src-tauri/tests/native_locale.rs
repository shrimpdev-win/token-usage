use serde_json::json;
use std::{fs, path::Path};
use token_usage_lib::{
    i18n::{with_locale, Locale, Message, Text},
    live, monitor, taskbar,
};

#[test]
fn cached_error_with_nested_detail_renders_at_delivery() {
    let failure = with_locale(Locale::Ko, || {
        live::FetchError::new(
            "recover",
            Message::recovery_failed("Codex", Text::DamagedRecovery),
            true,
        )
    });
    for (locale, detail) in [
        (Locale::Ko, "복구 정보가 손상되었습니다."),
        (Locale::En, "Recovery data is damaged."),
        (Locale::Zh, "恢复数据已损坏。"),
        (Locale::Ja, "復旧データが破損しています。"),
    ] {
        with_locale(locale, || {
            let status = json!(failure);
            let message = status["message"].as_str().unwrap();
            assert!(message.contains("Codex") && message.contains(detail));
            assert_eq!(status["code"], "recover");
        });
    }
}

#[test]
fn native_readout_and_alert_follow_each_locale() {
    let sample = json!([{"provider":"codex","label":"Codex","activeAccountId":"sample",
        "windows":[{"id":"primary","label":"Example","utilization":85,"freshness":"fresh"}]}]);
    for (locale, short, title) in [
        (Locale::En, "<1%", "Quota running low"),
        (Locale::Ko, "1% 미만", "한도 부족"),
        (Locale::Zh, "<1%", "额度不足"),
        (Locale::Ja, "1%未満", "残量が少なくなっています"),
    ] {
        with_locale(locale, || {
            assert_eq!(monitor::remaining_text(0.3), short);
            let alert = monitor::Monitor::default().check(&sample).pop().unwrap();
            assert!(alert.title.contains(title));
            assert!(alert.body.contains("Example") && alert.body.contains("15%"));
            assert!(!taskbar::state_message("shown").is_empty());
        });
    }
}

#[test]
fn native_display_copy_belongs_in_the_catalog() {
    fn scan(dir: &Path) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                scan(&path);
                continue;
            }
            // This file is the dictionary itself. Documentation comments describe wire formats.
            if path.ends_with("i18n/catalog.rs") || path.extension().is_none_or(|ext| ext != "rs") {
                continue;
            }
            let mut test_attribute = false;
            let mut test_module = false;
            for (index, line) in fs::read_to_string(&path).unwrap().lines().enumerate() {
                // Unit tests use literal translations and non-ASCII service data as fixtures.
                // A top-level module's closing brace is unindented in these source files.
                if test_module {
                    if line == "}" {
                        test_module = false;
                    }
                    continue;
                }
                if test_attribute && line.starts_with("mod ") && line.ends_with('{') {
                    test_module = true;
                    test_attribute = false;
                    continue;
                }
                test_attribute = line == "#[cfg(test)]";
                if line.trim_start().starts_with("//") {
                    continue;
                }
                assert!(
                    !line.chars().any(|c| ('\u{ac00}'..='\u{d7a3}').contains(&c)),
                    "{}:{} contains Korean text outside the catalog",
                    path.display(),
                    index + 1
                );
            }
        }
    }
    scan(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src"));
}
