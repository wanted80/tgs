use super::*;

#[test]
fn a_single_profile_needs_no_default_and_overrides_have_documented_precedence() {
    let directory = Directory::new();
    let path = directory.config();
    save_profile(&path, "only", TOKEN, "1");
    for (extra, args, destination) in [
        (vec![], vec!["--no-label", "hello"], "1"),
        (vec![("TGS_CHAT_ID", "2")], vec!["--no-label", "hello"], "2"),
        (
            vec![("TGS_CHAT_ID", "2")],
            vec!["--no-label", "--chat-id", "3", "hello"],
            "3",
        ),
    ] {
        let server = support::server(vec![("200 OK", SENT)]);
        let env = environment(&path, &extra);
        execute(&args, &env, &mut Terminal::new(&[]), &server.base).expect("send");
        let bodies = server.bodies.lock().expect("bodies");
        let request: serde_json::Value = serde_json::from_str(&bodies[0]).expect("JSON");
        assert_eq!(request["chat_id"], destination);
    }
}

#[test]
fn multiple_profiles_without_a_default_require_an_explicit_choice() {
    let directory = Directory::new();
    let path = directory.config();
    save_profile(&path, "one", TOKEN, "1");
    let mut config = Config::load(&path).expect("load");
    config.profiles.insert(
        "two".to_owned(),
        Profile {
            token: TOKEN.to_owned(),
            chat_id: Some("2".to_owned()),
        },
    );
    config.save(&path).expect("save");
    let server = support::server(vec![]);
    let error = execute(
        &["hello"],
        &environment(&path, &[]),
        &mut Terminal::new(&[]),
        &server.base,
    )
    .expect_err("ambiguous");
    assert!(error.message().contains("multiple profiles"));
    assert!(server.methods.lock().expect("methods").is_empty());
}

#[test]
fn status_checks_the_resolved_destination_without_sending_or_writing() {
    let directory = Directory::new();
    let path = directory.config();
    save_profile(&path, "only", TOKEN, "1");
    let original = fs::read(&path).expect("original");
    for output in ["text", "json"] {
        let server = support::server(vec![
            ("200 OK", IDENTITY),
            ("200 OK", CHAT),
            ("200 OK", NO_WEBHOOK),
        ]);
        let mut terminal = Terminal::new(&[]);
        execute(
            &["status", "--output", output],
            &environment(&path, &[("TGS_CHAT_ID", "7")]),
            &mut terminal,
            &server.base,
        )
        .expect("status");
        assert_eq!(fs::read(&path).expect("unchanged"), original);
        assert_eq!(
            server.methods.lock().expect("methods").as_slice(),
            ["getMe", "getChat", "getWebhookInfo"]
        );
        assert!(!terminal.text().contains(TOKEN));
        if output == "json" {
            let json: serde_json::Value = serde_json::from_str(&terminal.text()).expect("JSON");
            assert_eq!(json["profile"], "only");
            assert_eq!(json["destination"], "7");
            assert_eq!(json["delivery_tested"], false);
            assert_eq!(
                json["sources"],
                serde_json::json!({
                    "config":"TGS_CONFIG", "profile":"only configured profile",
                    "token":"saved profile", "destination":"TGS_CHAT_ID"
                })
            );
        } else {
            assert!(terminal.text().contains("[only configured profile]"));
            assert!(terminal.text().contains("[TGS_CHAT_ID]"));
            assert!(terminal.text().contains("Token: valid [saved profile]"));
        }
    }
}

#[test]
fn status_sources_distinguish_explicit_environment_and_saved_defaults() {
    let directory = Directory::new();
    let path = directory.config();
    tgs_cli::config::set_profile(&path, "ops", Some("7"), Some(TOKEN)).expect("fixture");
    for (extra, args, expected) in [
        (
            vec![],
            vec!["status", "--output", "json"],
            serde_json::json!({
                "config":"TGS_CONFIG", "profile":"configured default",
                "token":"saved profile", "destination":"saved profile"
            }),
        ),
        (
            vec![
                ("TGS_PROFILE", "ops"),
                ("TGS_TOKEN", TOKEN),
                ("TGS_CHAT_ID", "7"),
            ],
            vec!["status", "--output", "json"],
            serde_json::json!({
                "config":"TGS_CONFIG", "profile":"TGS_PROFILE",
                "token":"TGS_TOKEN", "destination":"TGS_CHAT_ID"
            }),
        ),
        (
            vec![("TGS_PROFILE", "unused")],
            vec![
                "status",
                "ops",
                "--config",
                path.to_str().expect("path"),
                "--output",
                "json",
            ],
            serde_json::json!({
                "config":"--config", "profile":"explicit profile",
                "token":"saved profile", "destination":"saved profile"
            }),
        ),
    ] {
        let server = support::server(vec![
            ("200 OK", IDENTITY),
            ("200 OK", CHAT),
            ("200 OK", NO_WEBHOOK),
        ]);
        let mut terminal = Terminal::new(&[]);
        execute(
            &args,
            &environment(&path, &extra),
            &mut terminal,
            &server.base,
        )
        .expect("status");
        let report: serde_json::Value =
            serde_json::from_str(&terminal.text()).expect("status JSON");
        assert_eq!(report["sources"], expected);
        assert_eq!(report["schema_version"], 1);
        assert!(!terminal.text().contains(TOKEN));
    }
}

#[test]
fn status_supports_environment_only_configuration_and_explains_its_sources() {
    let env = Environment::from_values([
        ("TGS_TOKEN".to_owned(), TOKEN.to_owned()),
        ("TGS_CHAT_ID".to_owned(), "7".to_owned()),
    ]);
    let server = support::server(vec![
        ("200 OK", IDENTITY),
        ("200 OK", CHAT),
        ("200 OK", NO_WEBHOOK),
    ]);
    let mut terminal = Terminal::new(&[]);
    execute(
        &["status", "--output", "json"],
        &env,
        &mut terminal,
        &server.base,
    )
    .expect("environment-only status");
    let report: serde_json::Value = serde_json::from_str(&terminal.text()).expect("JSON");
    assert_eq!(
        report["sources"],
        serde_json::json!({
            "config":"none (environment-only)", "profile":"environment-only default",
            "token":"TGS_TOKEN", "destination":"TGS_CHAT_ID"
        })
    );
    assert_eq!(report["profile"], "default");
}

#[cfg(any(unix, windows))]
#[test]
fn read_only_profile_selection_rejects_invalid_environment_unless_explicitly_overridden() {
    let directory = Directory::new();
    let path = directory.config();
    save_profile(&path, "only", TOKEN, "7");
    let env = Environment::from_os_values([
        ("TGS_CONFIG".to_owned(), path.clone().into_os_string()),
        ("TGS_PROFILE".to_owned(), invalid_native_string()),
    ]);
    let updates = r#"{"ok":true,"result":[]}"#;
    for (family, action, response) in [
        ("bot", "info", Some(IDENTITY)),
        ("bot", "chats", Some(updates)),
        ("config", "show", None),
    ] {
        let server = support::server(
            response
                .map(|body| vec![("200 OK", body)])
                .unwrap_or_default(),
        );
        let error = execute(
            &[family, action],
            &env,
            &mut Terminal::new(&[]),
            &server.base,
        )
        .expect_err("invalid profile environment");
        assert_eq!(error.exit_code(), 3);
        assert!(!error.message().contains("PRIVATE_MARKER"));
        assert!(server.methods.lock().expect("methods").is_empty());
        let mut terminal = Terminal::new(&[]);
        execute(&[family, action, "only"], &env, &mut terminal, &server.base)
            .expect("explicit profile");
        assert!(terminal.text().contains("saved"));
    }
}

#[test]
fn read_only_profile_commands_share_selection_and_keep_credentials_explicitly_local() {
    let directory = Directory::new();
    let path = directory.config();
    tgs_cli::config::set_profile(&path, "personal", Some("7"), Some(TOKEN)).expect("fixture");
    tgs_cli::config::set_profile(&path, "work", Some("9"), Some(TOKEN)).expect("fixture");
    let env = environment(
        &path,
        &[
            ("TGS_PROFILE", "work"),
            ("TGS_TOKEN", "PRIVATE_IGNORED_TOKEN"),
        ],
    );
    let updates = r#"{"ok":true,"result":[{"message":{"chat":{"id":9,"type":"private","first_name":"Work"}}}]}"#;
    for explicit in [false, true] {
        for (family, action, response) in [
            ("bot", "info", Some(IDENTITY)),
            ("bot", "chats", Some(updates)),
            ("config", "show", None),
        ] {
            let server = support::server(
                response
                    .map(|body| vec![("200 OK", body)])
                    .unwrap_or_default(),
            );
            let mut args = vec![family, action];
            if explicit {
                args.push("personal");
            }
            let mut terminal = Terminal::new(&[]);
            execute(&args, &env, &mut terminal, &server.base).expect("query");
            let text = terminal.text();
            let selected = if explicit { "personal" } else { "work" };
            assert!(
                text.contains(&format!("profile: {selected}"))
                    || text.contains(&format!("recent chats for `{selected}`"))
            );
            assert!(text.contains("saved"));
            assert!(!text.contains("PRIVATE_IGNORED_TOKEN"));
            assert!(!text.contains(TOKEN));
        }
    }
}

#[test]
fn bot_commands_redact_tokens_in_successful_telegram_metadata() {
    let directory = Directory::new();
    let path = directory.config();
    save_profile(&path, "only", TOKEN, "7");
    let identity = serde_json::json!({"ok":true,"result":{
        "id":42,"is_bot":true,"first_name":TOKEN,"username":"review_bot"
    }})
    .to_string();
    let chats = serde_json::json!({"ok":true,"result":[{"message":{"chat":{
        "id":-7,"type":"group","title":format!("Alerts {TOKEN}")
    }}}]})
    .to_string();
    for (arguments, response) in [
        (vec!["bot", "info"], identity.as_str()),
        (vec!["bot", "add", "only"], identity.as_str()),
        (vec!["bot", "create", "new"], identity.as_str()),
        (vec!["bot", "chats"], chats.as_str()),
    ] {
        let server = support::server(vec![("200 OK", response)]);
        let mut terminal = Terminal::new(&[]);
        execute(
            &arguments,
            &environment(&path, &[]),
            &mut terminal,
            &server.base,
        )
        .expect("command");
        assert!(!terminal.text().contains(TOKEN));
        assert!(terminal.text().contains("[REDACTED]"));
    }
}

#[test]
fn adding_a_bot_does_not_overwrite_a_concurrent_edit_during_get_me() {
    for action in ["add", "create"] {
        let directory = Directory::new();
        let path = directory.config();
        save_profile(&path, "original", TOKEN, "7");
        let concurrent = path.clone();
        let server = support::dynamic_server(1, move |_, _| {
            tgs_cli::config::set_profile(&concurrent, "concurrent", Some("8"), Some(TOKEN))
                .expect("concurrent edit");
            ("200 OK".to_owned(), IDENTITY.to_owned())
        });
        let error = execute(
            &["bot", action, "pending"],
            &environment(&path, &[]),
            &mut Terminal::new(&[]),
            &server.base,
        )
        .expect_err("conflict");
        assert_eq!(error.exit_code(), 3);
        assert!(error.message().contains("changed during this command"));
        let config = Config::load(&path).expect("result");
        assert!(config.profiles.contains_key("concurrent"));
        assert!(config.profiles.contains_key("original"));
        assert!(!config.profiles.contains_key("pending"));
    }
}

#[cfg(any(unix, windows))]
#[test]
fn environment_only_credentials_still_reject_an_invalid_platform_config_root() {
    let key = if cfg!(windows) { "APPDATA" } else { "HOME" };
    let env = Environment::from_os_values([
        (key.to_owned(), invalid_native_string()),
        ("TGS_TOKEN".to_owned(), TOKEN.into()),
        ("TGS_CHAT_ID".to_owned(), "7".into()),
    ]);
    let server = support::server(vec![]);
    let error =
        execute(&["hello"], &env, &mut Terminal::new(&[]), &server.base).expect_err("invalid root");
    assert_eq!(error.kind(), ErrorKind::Config);
    assert_eq!(error.message(), format!("{key} must contain valid Unicode"));
    assert!(server.methods.lock().expect("requests").is_empty());
}

#[cfg(any(unix, windows))]
#[test]
fn invalid_environment_encoding_never_falls_back_to_saved_credentials() {
    let directory = Directory::new();
    let path = directory.config();
    save_profile(&path, "only", TOKEN, "7");
    let server = support::server(vec![]);
    for key in [
        "TGS_CHAT_ID",
        "TGS_TOKEN",
        "TGS_PROFILE",
        "TGS_CONFIG",
        "TGS_SOURCE",
        "TGS_DEVICE",
    ] {
        let env = Environment::from_os_values([
            ("TGS_CONFIG".to_owned(), path.clone().into_os_string()),
            (key.to_owned(), invalid_native_string()),
        ]);
        let error = execute(&["hello"], &env, &mut Terminal::new(&[]), &server.base)
            .expect_err("invalid environment");
        assert_eq!(error.exit_code(), 3);
        assert_eq!(error.message(), format!("{key} must contain valid Unicode"));
        assert!(!format!("{error:?} {env:?}").contains("PRIVATE_MARKER"));
    }
    assert!(server.methods.lock().expect("methods").is_empty());
}

#[cfg(any(unix, windows))]
#[test]
fn explicit_overrides_and_no_label_ignore_unused_invalid_environment_values() {
    let directory = Directory::new();
    let path = directory.config();
    save_profile(&path, "only", TOKEN, "7");
    let env = Environment::from_os_values(
        [
            "TGS_CHAT_ID",
            "TGS_PROFILE",
            "TGS_CONFIG",
            "TGS_SOURCE",
            "TGS_DEVICE",
        ]
        .map(|key| (key.to_owned(), invalid_native_string())),
    );
    let server = support::server(vec![("200 OK", SENT)]);
    execute(
        &[
            "--config",
            path.to_str().expect("path"),
            "--profile",
            "only",
            "--chat-id",
            "8",
            "--no-label",
            "hello",
        ],
        &env,
        &mut Terminal::new(&[]),
        &server.base,
    )
    .expect("explicit selection");
    let bodies = server.bodies.lock().expect("bodies");
    let request: serde_json::Value = serde_json::from_str(&bodies[0]).expect("request");
    assert_eq!(request["chat_id"], "8");
    assert_eq!(request["text"], "hello");
}

#[test]
fn adding_a_second_profile_keeps_unattended_delivery_on_the_original_chat() {
    use tgs_cli::{
        setup::{DestinationChoice, NewProfile},
        telegram::TelegramClient,
    };
    for command in ["init", "set", "bot", "setup", "desktop"] {
        let directory = Directory::new();
        let path = directory.config();
        save_profile(&path, "original", TOKEN, "8");
        let env = environment(&path, &[]);
        let mut responses = match command {
            "bot" => vec![("200 OK", IDENTITY)],
            "setup" | "desktop" => vec![("200 OK", IDENTITY), ("200 OK", CHAT)],
            _ => vec![],
        };
        responses.push(("200 OK", SENT));
        let server = support::server(responses);
        let mut term = Terminal::new(&["yes", "", "no"]);
        match command {
            "init" => tgs_cli::config::init_profile(&path, "new").expect("init"),
            "set" => tgs_cli::config::set_profile(&path, "new", Some("7"), None).expect("set"),
            "bot" => execute(
                &["bot", "add", "new", "--chat-id", "7"],
                &env,
                &mut term,
                &server.base,
            )
            .expect("add"),
            "setup" => execute(
                &["setup", "new", "--chat-id", "7"],
                &env,
                &mut term,
                &server.base,
            )
            .expect("setup"),
            _ => {
                let client = TelegramClient::new(&server.base, 2).expect("client");
                NewProfile::begin(
                    &env,
                    "new".into(),
                    TOKEN.into(),
                    DestinationChoice::Chat("7"),
                    &client,
                )
                .expect("verify")
                .save()
                .expect("save");
            }
        }
        execute(&["hello"], &env, &mut term, &server.base).expect("unattended send");
        let bodies = server.bodies.lock().expect("requests");
        let sent: serde_json::Value =
            serde_json::from_str(bodies.last().expect("send")).expect("json");
        assert_eq!(sent["chat_id"], "8", "{command}");
    }
}

#[test]
fn explicit_environment_credentials_bypass_keyring_lookup() {
    let dir = Directory::new();
    let path = dir.config();
    let reference = format!("keyring:{}", "a".repeat(32));
    save_profile(&path, "ops", &reference, "7");
    let server = support::server(vec![("200 OK", SENT)]);
    execute(
        &["hello"],
        &environment(&path, &[("TGS_TOKEN", TOKEN)]),
        &mut Terminal::new(&[]),
        &server.base,
    )
    .expect("env override");
    assert_eq!(
        server.methods.lock().expect("methods").as_slice(),
        ["sendMessage"]
    );
    let mut term = Terminal::new(&[]);
    execute(
        &["config", "secure", "ops"],
        &environment(&path, &[]),
        &mut term,
        &server.base,
    )
    .expect("already secured");
    assert!(!term.text().contains(&reference));
    let mut term = Terminal::new(&[]);
    let failure = execute(
        &["setup", "--keyring", "new", "--chat-id", "bad"],
        &environment(&path, &[]),
        &mut term,
        &server.base,
    )
    .expect_err("invalid");
    assert_eq!(failure.exit_code(), 2);
}
