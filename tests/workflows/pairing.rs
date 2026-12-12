use super::*;

#[test]
fn existing_webhooks_are_reported_without_being_changed() {
    let directory = Directory::new();
    let path = directory.config();
    let server = support::server(vec![
        ("200 OK", IDENTITY),
        (
            "200 OK",
            r#"{"ok":true,"result":{"url":"https://example.test/private-secret"}}"#,
        ),
    ]);
    let mut terminal = Terminal::new(&[""]);
    let error = execute(
        &["setup"],
        &environment(&path, &[]),
        &mut terminal,
        &server.base,
    )
    .expect_err("webhook");
    assert_eq!(error.exit_code(), 3);
    assert!(error.message().contains("setup --chat-id"));
    assert!(!error.message().contains("private-secret"));
    assert!(!path.exists());
    assert_eq!(
        server.methods.lock().expect("methods").as_slice(),
        ["getMe", "getWebhookInfo"]
    );
}

#[test]
fn pairing_uses_the_random_link_and_never_acknowledges_updates() {
    for group in [false, true] {
        let directory = Directory::new();
        let path = directory.config();
        let mut terminal = if group {
            Terminal::new(&["", "yes", "no"])
        } else {
            Terminal::new(&["", "", "yes", "no"])
        };
        let output = Arc::clone(&terminal.output);
        let server = support::dynamic_server(3, move |index, body| {
            let result = match index {
                0 => IDENTITY.to_owned(),
                1 => NO_WEBHOOK.to_owned(),
                _ => {
                    let payload: serde_json::Value = serde_json::from_str(body).expect("JSON");
                    assert!(
                        payload.as_object().expect("object").is_empty(),
                        "no offset, limit, or allowed_updates changes"
                    );
                    let text =
                        String::from_utf8(output.lock().expect("output").clone()).expect("utf8");
                    let link = text
                        .lines()
                        .find(|line| line.starts_with("https://t.me/review_bot?"))
                        .expect("pairing link");
                    let (parameter, code) = link.split_once('=').expect("code");
                    assert_eq!(code.len(), 32);
                    assert!(code.bytes().all(|b| b.is_ascii_hexdigit()));
                    assert!(parameter.ends_with(if group { "startgroup" } else { "start" }));
                    let chat = if group {
                        serde_json::json!({"id":-7,"type":"supergroup","title":"Build team"})
                    } else {
                        serde_json::json!({"id":7,"type":"private","first_name":"Carlo"})
                    };
                    serde_json::json!({"ok":true,"result":[{"message":{"text":format!("/start@review_bot {code}"),"from":{"is_bot":false},"chat":chat}}]}).to_string()
                }
            };
            ("200 OK".to_owned(), result)
        });
        let args = if group {
            vec!["setup", "--group", "--qr"]
        } else {
            vec!["setup"]
        };
        let extra = if group {
            vec![("TGS_CHAT_ID", "999")]
        } else {
            vec![]
        };
        execute(
            &args,
            &environment(&path, &extra),
            &mut terminal,
            &server.base,
        )
        .expect("pair");
        let config = Config::load(&path).expect("saved");
        assert_eq!(
            config.profiles["default"].chat_id.as_deref(),
            Some(if group { "-7" } else { "7" })
        );
        assert!(!terminal.text().contains(TOKEN));
        if group {
            assert!(terminal.text().contains('█'));
        }
        assert_eq!(
            server.methods.lock().expect("methods").as_slice(),
            ["getMe", "getWebhookInfo", "getUpdates"]
        );
    }
}

#[test]
fn pairing_retries_missing_messages_and_cancels_without_saving() {
    let directory = Directory::new();
    let path = directory.config();
    let server = support::server(vec![
        ("200 OK", IDENTITY),
        ("200 OK", NO_WEBHOOK),
        ("200 OK", r#"{"ok":true,"result":[]}"#),
    ]);
    let mut terminal = Terminal::new(&["", "", "q"]);
    let error = execute(
        &["setup"],
        &environment(&path, &[]),
        &mut terminal,
        &server.base,
    )
    .expect_err("cancel");
    assert_eq!(error.exit_code(), 2);
    assert!(!path.exists());
    assert!(terminal.text().contains("has not arrived"));
}

#[test]
fn destination_chooser_supports_channels_and_validates_input_without_echoing_it() {
    let directory = Directory::new();
    let path = directory.config();
    let channel = r#"{"ok":true,"result":{"id":-7,"type":"channel","title":"Announcements"}}"#;
    let server = support::server(vec![("200 OK", IDENTITY), ("200 OK", channel)]);
    let mut terminal = Terminal::new(&[
        "invalid choice",
        "channel",
        "PRIVATE_INVALID_ID",
        "@announcements",
        "yes",
        "no",
    ]);
    execute(
        &["setup"],
        &environment(&path, &[]),
        &mut terminal,
        &server.base,
    )
    .expect("channel wizard");
    assert!(terminal.answers.is_empty());
    let text = terminal.text();
    assert!(text.contains("private chat"));
    assert!(text.contains("administrator"));
    assert!(!text.contains("PRIVATE_INVALID_ID"));
    assert_eq!(
        Config::load(&path).expect("saved").profiles["default"]
            .chat_id
            .as_deref(),
        Some("-7")
    );
    assert_eq!(
        server.methods.lock().expect("methods").as_slice(),
        ["getMe", "getChat"]
    );
    let request: serde_json::Value =
        serde_json::from_str(&server.bodies.lock().expect("bodies")[1]).expect("lookup");
    assert_eq!(request["chat_id"], "@announcements");
}

#[test]
fn destination_chooser_cancellation_eof_and_wrong_channel_do_not_save() {
    for (answers, with_lookup) in [
        (vec!["q"], false),
        (vec![], false),
        (vec!["3", "q"], false),
        (vec!["3", "7"], true),
    ] {
        let directory = Directory::new();
        let path = directory.config();
        let mut responses = vec![("200 OK", IDENTITY)];
        if with_lookup {
            responses.push(("200 OK", CHAT));
        }
        let server = support::server(responses);
        let error = execute(
            &["setup"],
            &environment(&path, &[]),
            &mut Terminal::new(&answers),
            &server.base,
        )
        .expect_err("cancel or wrong kind");
        assert_eq!(error.exit_code(), 2);
        if with_lookup {
            assert!(error.message().contains("not a channel"));
        }
        assert!(!path.exists());
    }
}

#[test]
fn group_choice_uses_group_pairing_without_requiring_a_flag() {
    let directory = Directory::new();
    let path = directory.config();
    let server = support::server(vec![("200 OK", IDENTITY), ("200 OK", NO_WEBHOOK)]);
    let mut terminal = Terminal::new(&["group", "q"]);
    let error = execute(
        &["setup"],
        &environment(&path, &[]),
        &mut terminal,
        &server.base,
    )
    .expect_err("cancel pairing");
    assert_eq!(error.exit_code(), 2);
    assert!(terminal.text().contains("?startgroup="));
    assert!(!terminal.text().contains("?start="));
    assert!(!path.exists());
    assert_eq!(
        server.methods.lock().expect("methods").as_slice(),
        ["getMe", "getWebhookInfo"]
    );
}

#[test]
fn incompatible_pairing_filters_fail_before_links_or_polling_without_changing_state() {
    let directory = Directory::new();
    let path = directory.config();
    let server = support::server(vec![
        ("200 OK", IDENTITY),
        (
            "200 OK",
            r#"{"ok":true,"result":{"url":"","allowed_updates":["callback_query","PRIVATE_MARKER"]}}"#,
        ),
    ]);
    let mut terminal = Terminal::new(&[""]);
    let error = execute(
        &["setup"],
        &environment(&path, &[]),
        &mut terminal,
        &server.base,
    )
    .expect_err("filter");
    assert_eq!(error.exit_code(), 3);
    assert!(error.message().contains("allowed_updates"));
    assert!(error.message().contains("setup --chat-id"));
    assert!(!error.message().contains("PRIVATE_MARKER"));
    assert!(!terminal.text().contains("https://t.me/review_bot?"));
    assert!(terminal.answers.is_empty());
    assert!(!path.exists());
    assert_eq!(
        server.methods.lock().expect("methods").as_slice(),
        ["getMe", "getWebhookInfo"]
    );
}
