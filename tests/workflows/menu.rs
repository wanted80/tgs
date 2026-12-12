use super::*;

#[test]
fn menu_dispatches_setup_status_and_literal_message_text() {
    let directory = Directory::new();
    let path = directory.config();
    let env = environment(&path, &[("TGS_CHAT_ID", "7")]);
    let server = support::server(vec![
        ("200 OK", IDENTITY),
        ("200 OK", CHAT),
        ("200 OK", IDENTITY),
        ("200 OK", CHAT),
        ("200 OK", NO_WEBHOOK),
        ("200 OK", CHAT),
        ("200 OK", SENT),
    ]);
    let mut setup = Terminal::new(&["invalid", "2", "yes", "yes", "no"]);
    execute(&[], &env, &mut setup, &server.base).expect("guided setup");
    assert!(setup.text().contains("Start guided setup now?"));
    assert!(!setup.text().contains("Type your message"));
    assert!(setup.text().contains("Saved profile `default`"));
    let mut status = Terminal::new(&["3"]);
    execute(&[], &env, &mut status, &server.base).expect("guided status");
    assert!(status.text().contains("Destination: accessible"));
    let mut send = Terminal::new(&["2", "--help 通知"]);
    execute(&[], &env, &mut send, &server.base).expect("guided send");
    assert!(send.text().contains("sent 1 chunk"));
    let requests = server.bodies.lock().expect("requests");
    let sent: serde_json::Value =
        serde_json::from_str(requests.last().expect("send")).expect("JSON");
    assert!(
        sent["text"]
            .as_str()
            .expect("text")
            .ends_with("\n--help 通知")
    );
    assert_eq!(sent["chat_id"], "7");
}

#[test]
fn menu_message_accepts_unicode_beyond_the_setup_prompt_limit() {
    let directory = Directory::new();
    let env = environment(
        &directory.config(),
        &[("TGS_TOKEN", TOKEN), ("TGS_CHAT_ID", "7")],
    );
    let server = support::server(vec![("200 OK", CHAT), ("200 OK", SENT)]);
    let text = "😀".repeat(300);
    execute(&[], &env, &mut Terminal::new(&["2", &text]), &server.base).expect("guided send");
    let requests = server.bodies.lock().expect("requests");
    let sent: serde_json::Value =
        serde_json::from_str(requests.last().expect("send")).expect("JSON");
    assert!(sent["text"].as_str().expect("text").ends_with(&text));
}

#[test]
fn menu_send_previews_the_effective_chat_and_keeps_that_recipient() {
    let directory = Directory::new();
    let path = directory.config();
    save_profile(&path, "home", TOKEN, "8");
    tgs_cli::config::set_profile(&path, "office", Some("9"), Some(TOKEN)).expect("office");
    tgs_cli::config::use_profile(&path, "home").expect("default home");
    let env = environment(
        &path,
        &[("TGS_PROFILE", "office"), ("TGS_CHAT_ID", "@work_room")],
    );
    let server = support::dynamic_server(2, move |index, body| {
        let request: serde_json::Value = serde_json::from_str(body).expect("JSON");
        if index == 0 {
            assert_eq!(request["chat_id"], "@work_room");
            // A fresh credential lookup would now fail. The preview must bind this send.
            fs::write(&path, "broken configuration").expect("simulate concurrent edit");
            (
                "200 OK".into(),
                r#"{"ok":true,"result":{"id":-7,"type":"group","title":"Work alerts"}}"#.into(),
            )
        } else {
            assert_eq!(request["chat_id"], "-7");
            ("200 OK".into(), SENT.into())
        }
    });
    let mut terminal = Terminal::new(&["2", "hello"]);
    execute(&[], &env, &mut terminal, &server.base).expect("send");
    let output = terminal.text();
    let preview = output
        .find("Work alerts (chat -7) using profile `office`")
        .expect("preview");
    assert!(preview < output.find("Type your message").expect("prompt"));
    assert!(!output.contains(TOKEN));
    assert_eq!(
        server.methods.lock().expect("methods").as_slice(),
        ["getChat", "sendMessage"]
    );
}

#[test]
fn menu_send_offers_setup_for_incomplete_profiles_and_reports_invalid_configuration() {
    let directory = Directory::new();
    let path = directory.config();
    let env = environment(&path, &[]);
    let server = support::server(vec![]);
    tgs_cli::config::init_profile(&path, "office").expect("empty profile");
    for reason in ["no token", "no destination"] {
        let before = fs::read(&path).expect("snapshot");
        let mut terminal = Terminal::new(&["2", "no"]);
        execute(&[], &env, &mut terminal, &server.base).expect("decline setup");
        assert!(terminal.text().contains(reason));
        assert!(terminal.text().contains("Start guided setup now?"));
        assert!(!terminal.text().contains("Type your message"));
        assert_eq!(fs::read(&path).expect("config"), before);
        if reason == "no token" {
            tgs_cli::config::set_profile(&path, "office", None, Some(TOKEN)).expect("token only");
        }
    }
    fs::write(&path, "invalid JSON").expect("invalid config");
    let mut terminal = Terminal::new(&["2"]);
    let error = execute(&[], &env, &mut terminal, &server.base).expect_err("invalid configuration");
    assert_eq!(error.kind(), ErrorKind::Config);
    assert!(!terminal.text().contains("Start guided setup now?"));
    assert!(!terminal.text().contains("Type your message"));
}

#[test]
fn preview_failure_or_canceled_message_never_sends() {
    let directory = Directory::new();
    let env = environment(
        &directory.config(),
        &[("TGS_TOKEN", TOKEN), ("TGS_CHAT_ID", "7")],
    );
    let server = support::server(vec![("403 Forbidden", r#"{"ok":false}"#), ("200 OK", CHAT)]);
    let mut terminal = Terminal::new(&["2", "unread"]);
    let error = execute(&[], &env, &mut terminal, &server.base).expect_err("lookup failed");
    assert_eq!(error.kind(), ErrorKind::Telegram);
    assert!(!terminal.text().contains("Type your message"));
    assert_eq!(terminal.answers.front().map(String::as_str), Some("unread"));
    execute(&[], &env, &mut Terminal::new(&["2", ""]), &server.base).expect("cancel");
    assert_eq!(
        server.methods.lock().expect("methods").as_slice(),
        ["getChat", "getChat"]
    );
}

#[test]
fn menu_cancellation_and_closed_input_have_no_side_effects() {
    let directory = Directory::new();
    let path = directory.config();
    let server = support::server(vec![]);
    for answers in [vec![""], vec!["q"], vec!["2", " "]] {
        execute(
            &[],
            &environment(&path, &[]),
            &mut Terminal::new(&answers),
            &server.base,
        )
        .expect("canceled");
    }
    for answers in [vec![], vec!["2"]] {
        let error = execute(
            &[],
            &environment(&path, &[]),
            &mut Terminal::new(&answers),
            &server.base,
        )
        .expect_err("EOF");
        assert_eq!(error.kind(), ErrorKind::Usage);
    }
    assert!(!path.exists());
    assert!(server.methods.lock().expect("requests").is_empty());
}
