use super::*;

#[test]
fn desktop_setup_checks_the_destination_and_shares_the_saved_profile_with_the_cli() {
    use tgs_cli::setup::{DestinationChoice, NewProfile};
    use tgs_cli::telegram::TelegramClient;

    let directory = Directory::new();
    let path = directory.config();
    let env = environment(&path, &[]);
    let server = support::server(vec![
        ("200 OK", IDENTITY),
        ("200 OK", CHAT),
        ("200 OK", SENT),
    ]);
    let client = TelegramClient::new(&server.base, 10).expect("local client");
    let setup = NewProfile::begin(
        &env,
        "home".into(),
        TOKEN.into(),
        DestinationChoice::Chat("@my_room"),
        &client,
    )
    .expect("verified destination");
    assert_eq!(setup.bot_name(), "通知 Bot");
    assert_eq!(setup.destination().expect("inspected chat").id, 7);
    assert!(!path.exists());
    assert_eq!(setup.save().expect("confirm profile"), "home");
    assert_eq!(
        tgs_cli::config::profiles_for_environment(&env).expect("profiles"),
        [("home".into(), true)]
    );

    execute(
        &["--profile", "home", "hello 👋"],
        &env,
        &mut Terminal::new(&[]),
        &server.base,
    )
    .expect("CLI send");
    let requests = server.bodies.lock().expect("requests");
    let sent: serde_json::Value =
        serde_json::from_str(requests.last().expect("send")).expect("JSON");
    assert_eq!(sent["chat_id"], "7");
    assert!(sent["text"].as_str().expect("text").ends_with("hello 👋"));
}

#[test]
fn desktop_setup_test_keeps_verified_credentials_and_chat_until_explicit_send() {
    use tgs_cli::{
        setup::{DestinationChoice, NewProfile},
        telegram::TelegramClient,
    };
    let directory = Directory::new();
    let path = directory.config();
    let env = environment(
        &path,
        &[("TGS_TOKEN", "invalid-override"), ("TGS_CHAT_ID", "8")],
    );
    let server = support::server(vec![
        ("200 OK", IDENTITY),
        ("200 OK", CHAT),
        ("200 OK", SENT),
    ]);
    let client = TelegramClient::new(&server.base, 10).expect("fixture client");
    let setup = NewProfile::begin(
        &env,
        "home".into(),
        TOKEN.into(),
        DestinationChoice::Chat("7"),
        &client,
    )
    .expect("setup");
    let test = setup.save_for_test().expect("save");
    assert_eq!(
        server.methods.lock().expect("methods").as_slice(),
        ["getMe", "getChat"]
    );
    tgs_cli::config::set_profile(&path, "home", Some("9"), None).expect("concurrent edit");
    assert_eq!(test.chat().id, 7);
    let receipt = test.send(&client).expect("explicit test");
    assert_eq!(receipt.destination, "7");
    let requests = server.bodies.lock().expect("requests");
    let body: serde_json::Value = serde_json::from_str(&requests[2]).expect("test request");
    assert_eq!(body["chat_id"], "7");
    assert_eq!(body["text"], "tgs is ready to send notifications.");
}

#[test]
fn desktop_pairing_can_retry_before_confirmation_and_detects_a_concurrent_cli_edit() {
    use tgs_cli::setup::{DestinationChoice, NewProfile};
    use tgs_cli::telegram::TelegramClient;

    let directory = Directory::new();
    let path = directory.config();
    let env = environment(&path, &[]);
    let update = Arc::new(Mutex::new(String::new()));
    let response = update.clone();
    let server = support::dynamic_server(4, move |index, _| {
        let body = match index {
            0 => IDENTITY.to_owned(),
            1 => NO_WEBHOOK.to_owned(),
            2 => r#"{"ok":true,"result":[]}"#.to_owned(),
            _ => response.lock().expect("update").clone(),
        };
        ("200 OK".into(), body)
    });
    let client = TelegramClient::new(&server.base, 10).expect("client");
    let mut setup = NewProfile::begin(
        &env,
        "team".into(),
        TOKEN.into(),
        DestinationChoice::Group,
        &client,
    )
    .expect("start pairing");
    let challenge = setup
        .pairing_link()
        .expect("group link")
        .strip_prefix("https://t.me/review_bot?startgroup=")
        .expect("challenge")
        .to_owned();
    setup.check_pairing(&client).expect("no updates");
    assert!(setup.destination().is_none());
    assert!(setup.save().is_err());
    assert!(!path.exists());
    *update.lock().expect("update") = serde_json::json!({"ok":true,"result":[{"message":{
        "from":{"is_bot":false}, "text":format!("/start@review_bot {challenge}"),
        "chat":{"id":-15,"type":"group","title":"通知"}}}]})
    .to_string();
    setup.check_pairing(&client).expect("paired");
    assert_eq!(setup.destination().expect("group").id, -15);
    assert!(setup.pairing_link().is_none());
    tgs_cli::config::init_profile(&path, "other").expect("concurrent CLI edit");
    assert!(
        setup
            .save()
            .expect_err("stale snapshot")
            .message()
            .contains("changed")
    );
    assert_eq!(
        tgs_cli::config::profiles_for_environment(&env).expect("profiles"),
        [("other".into(), true)]
    );
}

#[test]
fn desktop_connect_rejects_bad_input_and_existing_names_before_contacting_telegram() {
    use tgs_cli::setup::{DestinationChoice, NewProfile};
    let directory = Directory::new();
    let path = directory.config();
    let env = environment(&path, &[]);
    tgs_cli::config::init_profile(&path, "home").expect("existing profile");
    let before = fs::read(&path).expect("snapshot");
    let server = support::server(vec![]);
    let client = tgs_cli::telegram::TelegramClient::new(&server.base, 10).expect("client");
    for (name, token, chat) in [
        ("home", TOKEN, "7"),
        ("new", TOKEN, "zero"),
        ("new", "secret-marker", "7"),
        ("bad name", TOKEN, "7"),
    ] {
        let error = NewProfile::begin(
            &env,
            name.into(),
            token.into(),
            DestinationChoice::Chat(chat),
            &client,
        )
        .err()
        .expect("invalid setup");
        assert!(!error.message().contains(token));
    }
    assert_eq!(fs::read(&path).expect("unchanged"), before);
    assert!(server.methods.lock().expect("requests").is_empty());
}

#[test]
fn desktop_profile_edit_checks_the_original_snapshot_before_verifying_saving_and_removing() {
    use tgs_cli::{
        setup::{DestinationChoice, ProfileEdit},
        telegram::TelegramClient,
    };
    let dir = Directory::new();
    let env = environment(
        &dir.config(),
        &[("TGS_TOKEN", "invalid"), ("TGS_CHAT_ID", "123")],
    );
    save_profile(&dir.config(), "work", TOKEN, "9");
    let server = support::server(vec![("200 OK", IDENTITY), ("200 OK", CHAT)]);
    let client = TelegramClient::new(&server.base, 2).expect("client");
    let edit = ProfileEdit::load(&env, "work").expect("open");
    assert_eq!(edit.chat_id(), Some("9"));
    assert!(!edit.uses_keyring());
    assert!(
        edit.verify("bad".into(), DestinationChoice::Chat("7"), &client)
            .is_err()
    );
    let verified = edit
        .verify(String::new(), DestinationChoice::Chat("7"), &client)
        .expect("reuse stored token");
    assert_eq!(
        ProfileEdit::load(&env, "work")
            .expect("unchanged")
            .chat_id(),
        Some("9")
    );
    verified.save().expect("confirm");
    assert!(verified.save().is_err());
    assert!(edit.remove().is_err());
    assert!(
        edit.verify(String::new(), DestinationChoice::Chat("7"), &client)
            .is_err()
    );
    let current = ProfileEdit::load(&env, "work").expect("current");
    assert_eq!(current.chat_id(), Some("7"));
    current.remove().expect("remove");
    assert!(ProfileEdit::load(&env, "work").is_err());
}
