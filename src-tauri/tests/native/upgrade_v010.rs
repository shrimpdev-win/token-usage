use super::{config, jwt, offline, provider};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
};
use token_usage_lib::{
    accounts::{sha, subject_key, Store, WINCRED},
    backend::Backend,
    provider::Provider,
};

const EARLY: &str = "2025-06-01T10:00:00.000Z";
const LATE: &str = "2025-06-02T10:00:00.000Z";

// Keep the v0.1.0 writer independent of the reader and of the current DPAPI entropy.
fn seal_v3(value: &Value) -> String {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::Cryptography::{CryptProtectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB},
    };
    let input = serde_json::to_vec(value).unwrap();
    let blob = |bytes: &[u8]| CRYPT_INTEGER_BLOB {
        cbData: bytes.len().try_into().unwrap(),
        pbData: bytes.as_ptr().cast_mut(),
    };
    let mut result = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: null_mut(),
    };
    unsafe {
        assert_ne!(
            CryptProtectData(
                &blob(&input),
                null(),
                &blob(b"kr.argos.tokenusage/accounts/v1"),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut result
            ),
            0
        );
        let encoded =
            URL_SAFE_NO_PAD.encode(std::slice::from_raw_parts(result.pbData, result.cbData as usize));
        LocalFree(result.pbData.cast());
        encoded
    }
}

fn save_v3(
    root: &Path,
    service: Provider,
    key: &str,
    files: Value,
    profile: Value,
    mut metadata: Value,
) -> PathBuf {
    let mut entries: Vec<_> = files.as_object().unwrap().iter().collect();
    entries.sort_by_key(|(name, _)| *name);
    let bytes = entries
        .iter()
        .map(|(k, v)| format!("{k}\0{}", v.as_str().unwrap()))
        .collect::<Vec<_>>()
        .join("\0");
    let mut fingerprint = sha(&bytes);
    if service == Provider::Claude {
        fingerprint = sha(&format!("{fingerprint}:{profile}"));
    }
    metadata["key"] = json!(key);
    metadata["schemaVersion"] = json!(3);
    metadata["fingerprint"] = json!(fingerprint);
    metadata["sealed"] = json!(seal_v3(&json!({"files":files, "claudeAccount":profile})));
    let dir = root.join("accounts").join(service.id());
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{}.json", &sha(key)[..24]));
    fs::write(&path, serde_json::to_vec_pretty(&metadata).unwrap()).unwrap();
    path
}

#[test]
fn startup_recovers_v3_file_switch_and_preserves_local_and_roaming_accounts_on_restart() {
    let temp = tempfile::tempdir().unwrap();
    let mut cfg = config(temp.path());
    cfg.agy.clear();
    let roaming = temp.path().join("roaming");
    let home = &cfg.codex[0];
    fs::write(home.join("config.toml"), "cli_auth_credentials_store = 'file'").unwrap();
    let auth = home.join("auth.json");
    let login = |member, email| {
        json!({"tokens":{"account_id":"workspace",
        "access_token":jwt(json!({"https://api.openai.com/profile":{"email":email},
            "https://api.openai.com/auth":{"chatgpt_user_id":member}})),
        "id_token":jwt(json!({"https://api.openai.com/auth":{"chatgpt_plan_type":"plus"}}))}})
        .to_string()
    };
    let before = login("one", "one@example.invalid");
    let other = super::codex_auth("two@example.invalid", "other", "token-two");
    let window = json!({"id":"primary","label":"5시간","windowMinutes":300,"labelParts":[{"period":300}],
        "observedAt":EARLY,"resetsAt":LATE,"cycleEnd":LATE,"source":"live","utilization":42.0});
    let old_path = save_v3(
        &cfg.data,
        Provider::Codex,
        "workspace:",
        json!({"auth.json":before}),
        Value::Null,
        json!({"plan":"plus","savedAt":EARLY,"checkedAt":EARLY,"windows":[window]}),
    );
    let roaming_path = save_v3(
        &roaming,
        Provider::Codex,
        "other:two@example.invalid",
        json!({"auth.json":other}),
        Value::Null,
        json!({"email":"two@example.invalid","plan":"pro","savedAt":LATE,"checkedAt":LATE,"windows":[window]}),
    );
    fs::write(&auth, &other).unwrap();
    let journal = cfg.data.join("recovery/codex.json");
    fs::create_dir_all(journal.parent().unwrap()).unwrap();
    fs::write(
        &journal,
        seal_v3(
            &json!({"provider":"codex","targetKey":"other:two@example.invalid",
        "createdAt":LATE,"attempted":1,"changes":[{"kind":"file","path":auth,
        "before":URL_SAFE_NO_PAD.encode(&before),"after":sha(&other)}]}),
        ),
    )
    .unwrap();

    let key = subject_key("codex-user", &["workspace", "one"]);
    for _ in 0..2 {
        let mut backend = Backend::new(cfg.clone(), offline());
        backend.recover_interrupted();
        backend.initialize_saving(&roaming, None, None);
        assert!(backend.saving);
        assert!(!journal.exists());
        assert_eq!(fs::read_to_string(&auth).unwrap(), before);
        let snapshot = backend.snapshot();
        let codex = provider(&snapshot, "codex");
        assert_eq!(codex["activeAccountId"], key);
        assert_eq!(codex["accountActions"]["switch"], true);
        assert_eq!(codex["accounts"].as_array().unwrap().len(), 2);
        assert!(codex["accounts"]
            .as_array()
            .unwrap()
            .iter()
            .all(|a| a["storageState"] == "ok"));
        let store = Store::new(&cfg.data);
        for (id, raw, at, plan) in [
            (&key[..], &before, EARLY, "plus"),
            ("other:two@example.invalid", &other, LATE, "pro"),
        ] {
            let saved = store.get(Provider::Codex, id).unwrap();
            assert_eq!(&saved.files["auth.json"], raw);
            assert_eq!(saved.plan.as_deref(), Some(plan));
            assert_eq!(saved.saved_at, at);
            assert_eq!(saved.checked_at.as_deref(), Some(at));
            assert_eq!(saved.windows, vec![window.clone()]);
        }
        assert!(!old_path.exists() && !roaming_path.exists());
    }
}

#[test]
fn v3_agy_rotations_merge_across_stores_and_claude_retains_its_sealed_profile() {
    let temp = tempfile::tempdir().unwrap();
    let mut cfg = config(temp.path());
    cfg.agy.clear();
    let roaming = temp.path().join("roaming");
    let profile =
        json!({"accountUuid":"sample","organizationUuid":"org","emailAddress":"user@example.invalid"});
    let claude = json!({"claudeAiOauth":{"accessToken":"synthetic","subscriptionType":"max"}}).to_string();
    save_v3(
        &roaming,
        Provider::Claude,
        "sample:org",
        json!({".credentials.json":claude}),
        profile.clone(),
        json!({"email":"user@example.invalid","plan":"max","organization":"Team","savedAt":EARLY,
            "checkedAt":LATE,"windows":[{"id":"seven_day","label":"7일","utilization":31}]}),
    );
    let agy_files = |refresh| {
        let blob = json!({"token":{"access_token":"synthetic","refresh_token":refresh},
            "id_token_email":"Person@example.invalid"})
        .to_string();
        json!({(WINCRED):URL_SAFE_NO_PAD.encode(blob),"wincred-metadata":json!({
            "flags":0,"persist":2,"user":[97,103,121],"comment":null,"alias":null,"attributes":[]
        }).to_string()})
    };
    for (root, refresh, saved_at, checked_at, value) in [
        (&cfg.data, "older", EARLY, LATE, 64),
        (&roaming, "newer", LATE, EARLY, 11),
    ] {
        let key = format!("refresh:{}", &sha(refresh)[..16]);
        save_v3(
            root,
            Provider::Agy,
            &key,
            agy_files(refresh),
            Value::Null,
            json!({
            "savedAt":saved_at,"checkedAt":checked_at,"plan":"Pro","windows":[{
                "id":"gemini-weekly","label":"Gemini · 7일","utilization":value,"windowMinutes":null,
                "observedAt":checked_at,"resetsAt":LATE}]}),
        );
    }
    for _ in 0..2 {
        let mut backend = Backend::new(cfg.clone(), offline());
        backend.recover_interrupted();
        backend.initialize_saving(&roaming, Some(true), None);
        assert_eq!(backend.saved_count().unwrap(), 2);
        let status = backend.snapshot();
        let claude_rows = &provider(&status, "claude")["accounts"][0]["windows"];
        assert_eq!(claude_rows[0]["windowMinutes"], 10080);
        assert!(claude_rows[0]["cycleEnd"].is_null());
        let agy_rows = &provider(&status, "agy")["accounts"][0]["windows"];
        assert_eq!(agy_rows[0]["windowMinutes"], 10080);
        assert_eq!(agy_rows[0]["cycleEnd"], LATE);
        let store = Store::new(&cfg.data);
        let saved = store.get(Provider::Claude, "sample:org").unwrap();
        assert_eq!(saved.claude_account.as_ref(), Some(&profile));
        assert_eq!(saved.files[".credentials.json"], claude);
        assert_eq!(saved.plan.as_deref(), Some("max"));
        assert_eq!(saved.organization.as_deref(), Some("Team"));
        assert_eq!(saved.windows[0]["utilization"], 31);
        let agy = store.get(Provider::Agy, "email:person@example.invalid").unwrap();
        assert_eq!(json!(agy.files), agy_files("newer"));
        assert_eq!(agy.saved_at, LATE);
        assert_eq!(agy.checked_at.as_deref(), Some(LATE));
        assert_eq!(agy.windows[0]["utilization"], 64);
        assert_eq!(agy.plan.as_deref(), Some("Pro"));
    }
}
