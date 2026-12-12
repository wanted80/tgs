use super::*;

#[test]
fn explicit_destination_setup_saves_only_after_confirmation_and_can_test_delivery() {
    let directory = Directory::new();
    let path = directory.config();
    let observed_path = path.clone();
    let server = support::dynamic_server(3, move |index, _| {
        if index < 2 {
            assert!(
                !observed_path.exists(),
                "no partial config before confirmation"
            );
        } else {
            assert!(observed_path.exists(), "save before test delivery");
        }
        (
            "200 OK".to_owned(),
            [IDENTITY, CHAT, SENT][index].to_owned(),
        )
    });
    let mut terminal = Terminal::new(&["yes", "yes"]);
    execute(
        &["setup", "--chat-id", "7"],
        &environment(&path, &[]),
        &mut terminal,
        &server.base,
    )
    .expect("setup");
    let config = Config::load(&path).expect("complete config");
    assert_eq!(config.default_profile.as_deref(), Some("default"));
    assert_eq!(config.profiles["default"].chat_id.as_deref(), Some("7"));
    assert_eq!(config.profiles["default"].token, TOKEN);
    assert!(!terminal.text().contains(TOKEN));
    assert!(terminal.answers.is_empty());
    assert_eq!(
        server.methods.lock().expect("methods").as_slice(),
        ["getMe", "getChat", "sendMessage"]
    );
}

#[test]
fn cancel_and_input_eof_leave_existing_configuration_unchanged() {
    for answers in [vec!["yes", "no"], vec!["yes"]] {
        let directory = Directory::new();
        let path = directory.config();
        save_profile(&path, "only", TOKEN, "1");
        let original = fs::read(&path).expect("original");
        let server = support::server(vec![("200 OK", IDENTITY), ("200 OK", CHAT)]);
        let error = execute(
            &["setup", "--chat-id", "7"],
            &environment(&path, &[]),
            &mut Terminal::new(&answers),
            &server.base,
        )
        .expect_err("cancel/EOF");
        assert_eq!(error.exit_code(), 2);
        assert_eq!(fs::read(&path).expect("unchanged"), original);
        assert_eq!(server.methods.lock().expect("methods").len(), 2);
    }
}

#[test]
fn test_notification_failure_keeps_the_completed_configuration() {
    let directory = Directory::new();
    let path = directory.config();
    let server = support::server(vec![
        ("200 OK", IDENTITY),
        ("200 OK", CHAT),
        (
            "403 Forbidden",
            r#"{"ok":false,"description":"cannot send"}"#,
        ),
    ]);
    let error = execute(
        &["setup", "--chat-id", "7"],
        &environment(&path, &[]),
        &mut Terminal::new(&["yes", "yes"]),
        &server.base,
    )
    .expect_err("test rejected");
    assert_eq!(error.exit_code(), 4);
    assert_eq!(
        Config::load(&path).expect("saved").profiles["default"]
            .chat_id
            .as_deref(),
        Some("7")
    );
}

#[test]
fn setup_rejects_invalid_tokens_before_network_or_persistence() {
    let directory = Directory::new();
    let path = directory.config();
    let server = support::server(vec![]);
    let mut terminal = Terminal::new(&[]);
    terminal.token = "PRIVATE_INVALID_TOKEN".to_owned();
    let error = execute(
        &["setup", "--chat-id", "7"],
        &environment(&path, &[]),
        &mut terminal,
        &server.base,
    )
    .expect_err("token");
    assert_eq!(error.exit_code(), 2);
    assert!(!error.message().contains("PRIVATE_INVALID_TOKEN"));
    assert!(!path.exists());
    assert!(server.methods.lock().expect("methods").is_empty());
}

#[test]
fn setup_suggested_command_uses_the_confirmed_profile_and_chat_despite_overrides() {
    let directory = Directory::new();
    let path = directory.config();
    tgs_cli::config::set_profile(&path, "personal", Some("9"), Some(TOKEN)).expect("fixture");
    let env = environment(
        &path,
        &[
            ("TGS_TOKEN", TOKEN),
            ("TGS_PROFILE", "personal"),
            ("TGS_CHAT_ID", "9"),
        ],
    );
    let server = support::server(vec![
        ("200 OK", IDENTITY),
        ("200 OK", CHAT),
        ("200 OK", SENT),
    ]);
    let mut terminal = Terminal::new(&["yes", "yes", "yes", "no"]);
    execute(
        &["setup", "work", "--chat-id", "7"],
        &env,
        &mut terminal,
        &server.base,
    )
    .expect("setup");
    let saved = Config::load(&path).expect("saved");
    assert_eq!(saved.default_profile.as_deref(), Some("work"));
    assert_eq!(saved.profiles["work"].chat_id.as_deref(), Some("7"));
    let text = terminal.text();
    assert!(text.contains("TGS_PROFILE is still active"));
    assert!(text.contains("TGS_CHAT_ID is still active"));
    assert!(!text.contains(TOKEN));
    let command = text
        .lines()
        .find_map(|line| line.split_once("Send with: ").map(|(_, command)| command))
        .expect("command");
    assert_eq!(command, "tgs --profile work --chat-id 7 \"Hello\"");
    let args: Vec<_> = command
        .split_whitespace()
        .skip(1)
        .map(|arg| arg.trim_matches('"'))
        .collect();
    execute(&args, &env, &mut Terminal::new(&[]), &server.base).expect("suggested send");
    let bodies = server.bodies.lock().expect("requests");
    let request: serde_json::Value = serde_json::from_str(&bodies[2]).expect("send request");
    assert_eq!(request["chat_id"], "7");
}

#[cfg(any(unix, windows))]
#[test]
fn setup_guidance_handles_overridden_invalid_environment_values_without_echoing_them() {
    let directory = Directory::new();
    let path = directory.config();
    let env = Environment::from_os_values(
        ["TGS_PROFILE", "TGS_CHAT_ID", "TGS_CONFIG"]
            .map(|key| (key.to_owned(), invalid_native_string())),
    );
    let server = support::server(vec![("200 OK", IDENTITY), ("200 OK", CHAT)]);
    let mut terminal = Terminal::new(&["yes", "no"]);
    execute(
        &[
            "setup",
            "-ops",
            "--config",
            path.to_str().expect("path"),
            "--chat-id",
            "7",
        ],
        &env,
        &mut terminal,
        &server.base,
    )
    .expect_err("option-like name needs --");
    execute(
        &[
            "setup",
            "--profile",
            "-ops",
            "--config",
            path.to_str().expect("path"),
            "--chat-id",
            "7",
        ],
        &env,
        &mut terminal,
        &server.base,
    )
    .expect("explicit overrides");
    let text = terminal.text();
    assert!(text.contains("tgs --config PATH --profile -ops --chat-id 7 \"Hello\""));
    assert!(text.contains("Replace PATH"));
    assert!(!text.contains("PRIVATE_MARKER"));
    assert!(
        Config::load(&path)
            .expect("saved")
            .profiles
            .contains_key("-ops")
    );
}

#[test]
fn setup_does_not_overwrite_edits_made_during_the_wizard() {
    let directory = Directory::new();
    let path = directory.config();
    let modified_path = path.clone();
    let server = support::dynamic_server(2, move |index, _| {
        if index == 1 {
            save_profile(&modified_path, "concurrent", TOKEN, "8");
        }
        (
            "200 OK".to_owned(),
            if index == 0 { IDENTITY } else { CHAT }.to_owned(),
        )
    });
    let error = execute(
        &["setup", "--chat-id", "7"],
        &environment(&path, &[]),
        &mut Terminal::new(&["yes"]),
        &server.base,
    )
    .expect_err("concurrent edit");
    assert!(error.message().contains("changed during this command"));
    let saved = Config::load(&path).expect("concurrent config");
    assert_eq!(saved.profiles.len(), 1);
    assert!(saved.profiles.contains_key("concurrent"));
}

#[test]
fn environment_token_is_persisted_only_after_explicit_consent() {
    let directory = Directory::new();
    let path = directory.config();
    let server = support::server(vec![]);
    let error = execute(
        &["setup", "--chat-id", "7"],
        &environment(&path, &[("TGS_TOKEN", TOKEN)]),
        &mut Terminal::new(&["no"]),
        &server.base,
    )
    .expect_err("decline");
    assert_eq!(error.exit_code(), 2);
    assert!(!path.exists());
    assert!(server.methods.lock().expect("methods").is_empty());
}

#[test]
fn setup_rejects_the_reserved_lock_path_before_prompting_or_network() {
    let directory = Directory::new();
    let path = directory.0.join(".TGS-CONFIG.LOCK");
    let server = support::server(vec![]);
    let mut terminal = Terminal::new(&[]);
    let error = execute(
        &["setup"],
        &environment(&path, &[]),
        &mut terminal,
        &server.base,
    )
    .expect_err("reserved path");
    assert_eq!(error.exit_code(), 3);
    assert!(error.message().contains("reserved lock filename"));
    assert!(terminal.text().is_empty());
    assert!(!path.exists());
    assert!(server.methods.lock().expect("methods").is_empty());
}

#[test]
fn setup_explains_storage_before_accepting_an_environment_token() {
    let dir = Directory::new();
    let env = environment(&dir.config(), &[("TGS_TOKEN", TOKEN)]);
    let server = support::server(vec![]);
    for (args, location) in [
        (vec!["setup"], "configuration file"),
        (vec!["setup", "--keyring"], "OS keyring"),
    ] {
        let mut terminal = Terminal::new(&["no"]);
        let error = execute(&args, &env, &mut terminal, &server.base).expect_err("declined");
        assert_eq!(error.exit_code(), 2);
        assert!(terminal.text().contains(location));
        assert!(!terminal.text().contains(TOKEN));
        assert!(!dir.config().exists());
    }
}
