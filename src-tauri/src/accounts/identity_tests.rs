use super::*;

fn jwt(payload: Value) -> String {
    format!("fixture.{}.unused", URL_SAFE_NO_PAD.encode(payload.to_string()))
}

fn agy_login(refresh: &str, email: Option<&str>, sub: Option<&str>) -> Login {
    let mut token = json!({"access_token":format!("access-{refresh}"),"refresh_token":refresh});
    if let Some(sub) = sub {
        token["id_token"] = json!(jwt(json!({"iss":"https://accounts.google.com","sub":sub})));
    }
    let wrapper = json!({"token":token,"id_token_email":email});
    let files = BTreeMap::from([(WINCRED.into(), URL_SAFE_NO_PAD.encode(wrapper.to_string()))]);
    parse_login(Provider::Agy, Path::new("fixture"), &files, None).unwrap()
}

fn codex_login(workspace: &str, user: &str, email: &str) -> Login {
    let claims = json!({"email":email, "https://api.openai.com/auth":{"chatgpt_user_id":user}});
    let auth =
        json!({"tokens":{"access_token":"fixture-access","account_id":workspace,"id_token":jwt(claims)}});
    parse_login(
        Provider::Codex,
        Path::new("fixture"),
        &BTreeMap::from([("auth.json".into(), auth.to_string())]),
        None,
    )
    .unwrap()
}

fn seed_v3(store: &Store, login: &Login, saved_at: &str, observed_at: &str, value: u8) -> PathBuf {
    let key = login.legacy_key.as_ref().unwrap();
    let raw = json!({
        "schemaVersion":3, "key":key, "savedAt":saved_at, "checkedAt":observed_at,
        "windows":[{"id":"week","utilization":value}], "fingerprint":login.fingerprint,
        // Deliberately identical, even for different subjects. Display fields cannot prove identity.
        "email":"display@example.invalid",
        "sealed":seal_json(&json!({"files":login.files, "claudeAccount":login.claude_account})).unwrap(),
    });
    let path = store.path(login.provider, key);
    write_atomic(&path, raw.to_string().as_bytes()).unwrap();
    path
}

const EARLY: &str = "2026-03-01T00:00:00Z";
const LATE: &str = "2026-03-02T00:00:00Z";

#[test]
fn repeated_wrapper_logins_merge_old_rotations_and_keep_newest_history_independently() {
    let temp = tempfile::tempdir().unwrap();
    let store = Store::new(temp.path());
    let older = agy_login("r1", Some("Person@example.invalid"), None);
    let newer = agy_login("r2", Some("person@example.invalid"), None);
    assert_eq!(older.key.as_deref(), Some("email:person@example.invalid"));
    assert_eq!(older.key, newer.key);
    let old_path = seed_v3(&store, &older, EARLY, LATE, 73);
    seed_v3(&store, &newer, LATE, EARLY, 11);
    let broken = old_path.with_file_name("broken.json");
    fs::write(&broken, b"unreadable").unwrap();
    for _ in 0..2 {
        let reopened = Store::new(temp.path());
        assert_eq!(reopened.migrate(temp.path()).failed, 0);
        let rows = reopened.list(Provider::Agy).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].files, newer.files);
        assert_eq!(rows[0].saved_at, LATE);
        assert_eq!(rows[0].checked_at.as_deref(), Some(LATE));
        assert_eq!(rows[0].windows[0]["utilization"], 73);
        assert_eq!(fs::read(&broken).unwrap(), b"unreadable");
        assert!(!reopened.capture(&newer).unwrap());
    }
    assert!(!old_path.exists());
    assert!(store
        .capture(&agy_login("r3", Some("person@example.invalid"), None))
        .unwrap());
    assert_eq!(store.list(Provider::Agy).unwrap().len(), 1);
}

#[test]
fn shared_display_email_does_not_combine_distinct_google_subjects_or_opaque_logins() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::new(tmp.path());
    for (refresh, sub) in [("r1", Some("google-1")), ("r2", Some("google-2")), ("r3", None)] {
        let login = agy_login(refresh, None, sub);
        seed_v3(&store, &login, EARLY, LATE, 32);
    }
    assert_eq!(store.migrate(tmp.path()).failed, 0);
    assert_eq!(store.list(Provider::Agy).unwrap().len(), 3);
    let unknown = agy_login("r4", None, None);
    assert!(store.capture(&unknown).is_err());
    assert_eq!(store.list(Provider::Agy).unwrap().len(), 3);
}

#[test]
fn confirmed_opaque_login_survives_restart_and_rotations_without_merging_unconfirmed_history() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::new(tmp.path());
    let original = agy_login("r1", None, None);
    let unrelated = agy_login("r-other", None, None);
    seed_v3(&store, &original, EARLY, LATE, 70);
    let unrelated_path = seed_v3(&store, &unrelated, EARLY, LATE, 2);
    let before = fs::read(&unrelated_path).unwrap();
    store
        .confirm_agy_subject(&original, "verified", "a@example.invalid")
        .unwrap();
    let key = subject_key("google", &["verified"]);
    let row = store.get(Provider::Agy, &key).unwrap();
    assert_eq!(row.windows[0]["utilization"], 70);
    let mut restored = agy_login("r1", None, None);
    Store::new(tmp.path()).restore_agy_subject(&mut restored).unwrap();
    assert_eq!(restored.key.as_ref(), Some(&key));
    let mut rotated = agy_login("r2", None, None);
    store.restore_agy_subject(&mut rotated).unwrap();
    assert_ne!(rotated.key.as_ref(), Some(&key));
    store
        .confirm_agy_subject(&rotated, "verified", "a@example.invalid")
        .unwrap();
    assert_eq!(store.get(Provider::Agy, &key).unwrap().files, rotated.files);
    assert_eq!(fs::read(&unrelated_path).unwrap(), before);
    assert_eq!(store.list(Provider::Agy).unwrap().len(), 2);
    assert!(store.remove(Provider::Agy, &key, Some(&key)).is_err());
}

#[test]
fn codex_keys_separate_workspace_members_but_survive_a_users_email_change() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::new(tmp.path());
    let first = codex_login("workspace", "user-1", "old@example.invalid");
    let renamed = codex_login("workspace", "user-1", "new@example.invalid");
    let second_member = codex_login("workspace", "user-2", "new@example.invalid");
    let other_workspace = codex_login("other", "user-1", "new@example.invalid");
    assert_eq!(first.key, renamed.key);
    assert_ne!(first.key, second_member.key);
    assert_ne!(first.key, other_workspace.key);
    seed_v3(&store, &first, EARLY, LATE, 91);
    seed_v3(&store, &renamed, LATE, EARLY, 21);
    assert_eq!(store.migrate(tmp.path()).failed, 0);
    for l in [&second_member, &other_workspace] {
        store.capture(l).unwrap();
    }
    let saved = store.get(Provider::Codex, first.key.as_ref().unwrap()).unwrap();
    assert_eq!(saved.files, renamed.files);
    assert_eq!(saved.windows[0]["utilization"], 91);
    assert_eq!(Store::new(tmp.path()).list(Provider::Codex).unwrap().len(), 3);
}

#[test]
fn claude_uses_the_user_and_organization_uuid_even_when_display_emails_match() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::new(tmp.path());
    let user = "c85c3037-e6fe-4230-81aa-00000000000a";
    let org = "83ea9e5b-0118-4274-8ef4-00000000000b";
    let make = |user: &str, org: &str, token: &str| {
        let profile =
            json!({"emailAddress":"same@example.invalid","accountUuid":user,"organizationUuid":org});
        let raw = json!({"claudeAiOauth":{"accessToken":token}});
        let files = BTreeMap::from([(".credentials.json".into(), raw.to_string())]);
        let mut login = parse_login(Provider::Claude, Path::new("fixture"), &files, Some(&profile)).unwrap();
        assert!(login.verify_claude_profile(&json!({"accountId":user,"organizationId":org})));
        login
    };
    let old = make(&user.to_uppercase(), &org.to_uppercase(), "old");
    let current = make(user, org, "new");
    seed_v3(&store, &old, EARLY, LATE, 42);
    seed_v3(&store, &current, LATE, EARLY, 27);
    assert_eq!(store.migrate(tmp.path()).failed, 0);
    let other_org = make(user, "another-org", "token");
    let other_user = make("another-user", org, "token");
    for login in [other_org, other_user] {
        store.capture(&login).unwrap();
    }
    let rows = store.list(Provider::Claude).unwrap();
    assert_eq!(rows.len(), 3);
    let saved = store
        .get(Provider::Claude, current.key.as_ref().unwrap())
        .unwrap();
    assert_eq!(saved.files, current.files);
    assert_eq!(saved.windows[0]["utilization"], 42);
}

#[test]
fn expired_without_refresh_preserves_a_usable_agy_login_and_the_freshest_history() {
    let usable = agy_login("renewable", None, Some("one-person"));
    let expired_blob = json!({
        "access_token":"expired", "expiry":"2000-01-01T00:00:00Z", "email":"person@example.invalid",
        "id_token":jwt(json!({"iss":"https://accounts.google.com","sub":"one-person"}))
    });
    let expired = parse_login(
        Provider::Agy,
        Path::new("fixture"),
        &BTreeMap::from([(WINCRED.into(), URL_SAFE_NO_PAD.encode(expired_blob.to_string()))]),
        None,
    )
    .unwrap();
    assert!(expired.agy_expired_without_refresh);
    assert_eq!(usable.key, expired.key);

    for usable_at_destination in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::new(tmp.path());
        let (destination, alias) = if usable_at_destination {
            (&usable, &expired)
        } else {
            (&expired, &usable)
        };
        store.capture(destination).unwrap();
        let (saved_at, percent) = if usable_at_destination {
            (EARLY, 10)
        } else {
            (LATE, 92)
        };
        let key = destination.key.as_deref().unwrap();
        let mut row = store.get(Provider::Agy, key).unwrap();
        row.saved_at = saved_at.into();
        row.checked_at = Some(saved_at.into());
        row.windows = vec![json!({"id":"week","utilization":percent})];
        store.put(Provider::Agy, &row).unwrap();
        let (other_at, other_value) = if usable_at_destination {
            (LATE, 92)
        } else {
            (EARLY, 10)
        };
        seed_v3(&store, alias, other_at, other_at, other_value);
        assert_eq!(store.migrate(tmp.path()).failed, 0);
        assert!(!store.capture(&expired).unwrap());
        let reopened = Store::new(tmp.path()).list(Provider::Agy).unwrap();
        assert_eq!(reopened.len(), 1);
        assert_eq!(reopened[0].files, usable.files);
        assert_eq!(reopened[0].saved_at, EARLY);
        assert_eq!(reopened[0].checked_at.as_deref(), Some(LATE));
        assert_eq!(reopened[0].windows[0]["utilization"], 92);
    }
}

#[test]
fn access_token_only_codex_workspace_survives_legacy_key_migration() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::new(tmp.path());
    let make = |scope| {
        let access = jwt(json!({"https://api.openai.com/auth":{"chatgpt_account_id":scope}}));
        let auth = json!({"tokens":{"access_token":access,"id_token":jwt(json!({"email":"shared@example.invalid"}))}});
        parse_login(
            Provider::Codex,
            Path::new("fixture"),
            &BTreeMap::from([("auth.json".into(), auth.to_string())]),
            None,
        )
        .unwrap()
    };
    let first = make("workspace-a");
    let second = make("workspace-b");
    assert_eq!(first.legacy_key.as_deref(), Some(":shared@example.invalid"));
    assert_ne!(first.key, second.key);
    seed_v3(&store, &first, EARLY, LATE, 64);
    assert_eq!(store.migrate(tmp.path()).failed, 0);
    store.capture(&second).unwrap();
    assert_eq!(
        store
            .get(Provider::Codex, "workspace-a:shared@example.invalid")
            .unwrap()
            .windows[0]["utilization"],
        64
    );
    assert_eq!(
        store
            .get(Provider::Codex, "workspace-b:shared@example.invalid")
            .unwrap()
            .files,
        second.files
    );
    assert_eq!(store.list(Provider::Codex).unwrap().len(), 2);
}

fn local_config(data: PathBuf) -> Config {
    Config {
        claude: vec![],
        default_claude_home: None,
        codex: vec![],
        agy: vec![],
        custom_homes: Default::default(),
        allow_agy_cli: false,
        live_usage: false,
        data,
        agy_target: "unused-fixture".into(),
        agy_running: || Ok(false),
        cloud_code_hosts: vec![],
        agy_cli: None,
        clock: std::sync::Arc::new(crate::clock::SystemClock),
        userinfo_url: None,
        auto_discover: false,
        login_settle_ms: 0,
    }
}

#[test]
fn owned_login_parse_reuses_the_file_bytes_and_preserves_the_snapshot_fingerprint() {
    let raw = json!({"tokens": {"access_token":"fixture", "account_id":"one"}}).to_string();
    let pointer = raw.as_ptr();
    let expected = sha(&format!("auth.json\0{raw}\0extra\0one\0two"));
    let files = BTreeMap::from([("auth.json".into(), raw), ("extra".into(), "one\0two".into())]);
    let login = parse_login_at(Provider::Codex, Path::new("fixture"), files, None, 0).unwrap();
    assert_eq!(login.files["auth.json"].as_ptr(), pointer);
    assert_eq!(login.fingerprint, expected);
}

#[cfg(windows)]
#[test]
fn live_rollback_restores_applied_profile_while_untouched_credentials_are_locked() {
    use std::os::windows::fs::OpenOptionsExt;
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path().join(".claude.json");
    let credentials = dir.path().join(".credentials.json");
    fs::write(&profile, b"new profile").unwrap();
    fs::write(&credentials, b"CLI update").unwrap();
    let changes = [
        Change::File {
            path: profile.clone(),
            before: Some(URL_SAFE_NO_PAD.encode("old profile")),
            after: sha_bytes(b"new profile"),
        },
        Change::File {
            path: credentials.clone(),
            before: Some(URL_SAFE_NO_PAD.encode("old login")),
            after: sha_bytes(b"unused login"),
        },
    ];
    let locked = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&credentials)
        .unwrap();
    rollback(&changes, 1, &local_config(dir.path().join("data"))).unwrap();
    assert_eq!(fs::read(profile).unwrap(), b"old profile");
    drop(locked);
    assert_eq!(fs::read(credentials).unwrap(), b"CLI update");
}

#[test]
fn migrated_codex_logins_switch_recover_and_delete_by_the_new_keys() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("codex");
    fs::create_dir(&home).unwrap();
    let mut cfg = local_config(tmp.path().join("data"));
    cfg.codex.push(home.clone());
    let store = Store::new(&cfg.data);
    let a = codex_login("workspace", "member-a", "a@example.invalid");
    let b = codex_login("workspace", "member-b", "b@example.invalid");
    seed_v3(&store, &a, EARLY, EARLY, 17);
    seed_v3(&store, &b, LATE, LATE, 90);
    assert_eq!(store.migrate(&cfg.data).failed, 0);
    let (a_key, b_key) = (a.key.as_deref().unwrap(), b.key.as_deref().unwrap());
    let auth = home.join("auth.json");
    fs::write(&auth, &a.files["auth.json"]).unwrap();
    let error = store.switch_and_crash(&cfg, Provider::Codex, b_key).unwrap_err();
    assert!(error.recovery_needed);
    let restarted = Store::new(&cfg.data);
    assert_eq!(restarted.migrate(&cfg.data).moved, 0);
    restarted.recover(&cfg, Provider::Codex).unwrap();
    assert_eq!(fs::read_to_string(&auth).unwrap(), a.files["auth.json"]);
    restarted.switch(&cfg, Provider::Codex, b_key, None).unwrap();
    assert_eq!(fs::read_to_string(&auth).unwrap(), b.files["auth.json"]);
    assert!(restarted.remove(Provider::Codex, b_key, Some(b_key)).is_err());
    restarted.remove(Provider::Codex, a_key, Some(b_key)).unwrap();
    assert_eq!(Store::new(&cfg.data).list(Provider::Codex).unwrap().len(), 1);
}
