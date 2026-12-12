#![allow(clippy::expect_used, clippy::panic)]
//! Complete command workflows using isolated configuration and local HTTP.

mod support;

use std::collections::VecDeque;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use tgs_cli::Environment;
use tgs_cli::app::{Console, execute_with_base, read_command};
use tgs_cli::cli::MessageSource;
use tgs_cli::config::{Config, Profile};
use tgs_cli::error::{ErrorKind, TgsError};

const TOKEN: &str = "000000:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const IDENTITY: &str = r#"{"ok":true,"result":{"id":42,"is_bot":true,"first_name":"通知 Bot","username":"review_bot"}}"#;
const CHAT: &str = r#"{"ok":true,"result":{"id":7,"type":"private","first_name":"Carlo"}}"#;
const NO_WEBHOOK: &str = r#"{"ok":true,"result":{"url":""}}"#;
const SENT: &str = r#"{"ok":true,"result":{"message_id":123}}"#;

struct Directory(PathBuf);

impl Directory {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "tgs-workflow-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).expect("isolated directory");
        Self(path)
    }
    fn config(&self) -> PathBuf {
        self.0.join("config.json")
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).expect("cleanup");
    }
}

struct Terminal {
    output: Arc<Mutex<Vec<u8>>>,
    answers: VecDeque<String>,
    token: String,
    stdin: String,
    broken_output: bool,
    interactive: bool,
}

impl Terminal {
    fn new(answers: &[&str]) -> Self {
        Self {
            output: Arc::new(Mutex::new(Vec::new())),
            answers: answers.iter().map(|s| (*s).to_owned()).collect(),
            token: TOKEN.to_owned(),
            stdin: "hello".to_owned(),
            broken_output: false,
            interactive: true,
        }
    }
    fn text(&self) -> String {
        String::from_utf8(self.output.lock().expect("output").clone()).expect("utf8")
    }
}

impl Write for Terminal {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.broken_output {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        self.output.lock().expect("output").extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Console for Terminal {
    fn is_interactive(&self) -> bool {
        self.interactive
    }
    fn read_message(
        &mut self,
        source: Option<&MessageSource>,
        limit: usize,
    ) -> Result<Option<String>, TgsError> {
        let result = match source {
            Some(MessageSource::Message(s) | MessageSource::Positional(s)) => s.clone(),
            Some(MessageSource::File(path)) => {
                return tgs_cli::input::read_text(
                    fs::File::open(path).expect("message fixture"),
                    limit,
                    ErrorKind::Config,
                    "message",
                )
                .map(Some);
            }
            None => self.stdin.clone(),
        };
        tgs_cli::input::read_text(result.as_bytes(), limit, ErrorKind::Usage, "message").map(Some)
    }
    fn read_token(&mut self, _from_stdin: bool) -> Result<String, TgsError> {
        Ok(self.token.clone())
    }
    fn prompt(&mut self, message: &str) -> Result<String, TgsError> {
        self.prompt_with_limit(message, 1024)
    }
    fn prompt_with_limit(&mut self, message: &str, limit: usize) -> Result<String, TgsError> {
        self.write_all(message.as_bytes())
            .map_err(|_| TgsError::config("output failed"))?;
        let line = self
            .answers
            .pop_front()
            .map(|answer| format!("{answer}\n"))
            .unwrap_or_default();
        tgs_cli::input::read_prompt_line(line.as_bytes(), limit)
    }
}

fn environment(path: &Path, extra: &[(&str, &str)]) -> Environment {
    Environment::from_values(
        std::iter::once((
            "TGS_CONFIG".to_owned(),
            path.to_str().expect("path").to_owned(),
        ))
        .chain(
            extra
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned())),
        ),
    )
}

fn execute(
    arguments: &[&str],
    env: &Environment,
    terminal: &mut Terminal,
    base: &str,
) -> Result<(), TgsError> {
    let args = arguments.iter().map(|s| (*s).into()).collect();
    if let Some(command) = read_command(args, terminal)? {
        execute_with_base(command, env, terminal, base)?;
    }
    Ok(())
}

fn save_profile(path: &Path, name: &str, token: &str, chat: &str) {
    let mut config = Config::default();
    config.profiles.insert(
        name.to_owned(),
        Profile {
            token: token.to_owned(),
            chat_id: Some(chat.to_owned()),
        },
    );
    config.save(path).expect("save fixture");
}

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

#[test]
fn bare_piped_invocation_sends_stdin_quietly() {
    let directory = Directory::new();
    let env = environment(
        &directory.config(),
        &[("TGS_TOKEN", TOKEN), ("TGS_CHAT_ID", "7")],
    );
    let server = support::server(vec![("200 OK", SENT)]);
    let mut pipe = Terminal::new(&[]);
    pipe.interactive = false;
    pipe.stdin = "2".to_owned();
    execute(&[], &env, &mut pipe, &server.base).expect("send piped input");
    assert!(pipe.text().is_empty());
    let body: serde_json::Value =
        serde_json::from_str(&server.bodies.lock().expect("requests")[0]).expect("JSON");
    assert!(body["text"].as_str().expect("text").ends_with("\n2"));
}

#[test]
fn all_message_sources_and_success_modes_use_the_complete_command_path() {
    let directory = Directory::new();
    let path = directory.config();
    let message_file = directory.0.join("message.txt");
    fs::write(&message_file, "hello").expect("message fixture");
    let env = environment(&path, &[("TGS_TOKEN", TOKEN), ("TGS_CHAT_ID", "7")]);
    for mode in ["silent", "text", "json"] {
        for source in [
            vec!["hello"],
            vec!["--message", "hello"],
            vec!["--file", message_file.to_str().expect("path")],
            vec![],
        ] {
            let server = support::server(vec![("200 OK", SENT)]);
            let mut terminal = Terminal::new(&[]);
            let mut arguments = vec!["--no-label", "--output", mode];
            arguments.extend(source);
            execute(&arguments, &env, &mut terminal, &server.base).expect("send");
            let output = terminal.text();
            match mode {
                "silent" => assert!(output.is_empty()),
                "text" => assert!(output.contains("sent 1 chunk(s) to 7 using profile default")),
                _ => {
                    let report: serde_json::Value = serde_json::from_str(&output).expect("JSON");
                    assert_eq!(report["message_ids"], serde_json::json!([123]));
                    assert_eq!(report["profile"], "default");
                }
            }
            let bodies = server.bodies.lock().expect("bodies");
            assert_eq!(bodies.len(), 1);
            let body: serde_json::Value = serde_json::from_str(&bodies[0]).expect("request");
            assert_eq!(body["text"], "hello");
            assert!(!output.contains(TOKEN));
        }
    }
}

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
fn successful_send_followed_by_broken_output_retains_delivery_evidence() {
    let directory = Directory::new();
    let env = environment(
        &directory.config(),
        &[("TGS_TOKEN", TOKEN), ("TGS_CHAT_ID", "7")],
    );
    let server = support::server(vec![("200 OK", SENT)]);
    let mut terminal = Terminal::new(&[]);
    terminal.broken_output = true;
    let error = execute(
        &["--output", "json", "hello"],
        &env,
        &mut terminal,
        &server.base,
    )
    .expect_err("output failed");
    assert_eq!(error.exit_code(), 3);
    assert_eq!(error.delivered_message_ids(), [123]);
    assert_eq!(
        server.methods.lock().expect("methods").as_slice(),
        ["sendMessage"]
    );
}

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
fn unsupported_message_controls_fail_before_any_network_request() {
    let directory = Directory::new();
    let path = directory.config();
    save_profile(&path, "only", TOKEN, "7");
    let server = support::server(vec![]);
    let message = format!("{}\0", "a".repeat(4096));
    for args in [
        vec!["--no-label", "--message", &message],
        vec!["--message", &message],
    ] {
        let error = execute(
            &args,
            &environment(&path, &[]),
            &mut Terminal::new(&[]),
            &server.base,
        )
        .expect_err("preflight");
        assert_eq!(error.exit_code(), 2);
        assert!(error.message().contains("control characters"));
        assert!(error.delivered_message_ids().is_empty());
    }
    assert!(server.methods.lock().expect("methods").is_empty());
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
fn newline_terminated_messages_never_send_blank_chunks() {
    let directory = Directory::new();
    let path = directory.config();
    save_profile(&path, "only", TOKEN, "7");
    let server = support::dynamic_server(2, |_, body| {
        let request: serde_json::Value = serde_json::from_str(body).expect("request");
        assert!(!request["text"].as_str().expect("text").trim().is_empty());
        ("200 OK".to_owned(), SENT.to_owned())
    });
    let message = format!("{}\n", "a".repeat(4096));
    execute(
        &["--no-label", "--message", &message],
        &environment(&path, &[]),
        &mut Terminal::new(&[]),
        &server.base,
    )
    .expect("complete send");
    let bodies = server.bodies.lock().expect("bodies");
    let text: String = bodies
        .iter()
        .map(|body| {
            let request: serde_json::Value = serde_json::from_str(body).expect("request");
            request["text"].as_str().expect("text").to_owned()
        })
        .collect();
    assert_eq!(text, message);
}

#[test]
fn unsendable_whitespace_and_oversized_ids_fail_before_network_requests() {
    let directory = Directory::new();
    let path = directory.config();
    save_profile(&path, "only", TOKEN, "7");
    let server = support::server(vec![]);
    let message = format!("a{}", " ".repeat(8192));
    for args in [
        vec!["--no-label", "--message", &message],
        vec!["--message", &message],
        vec!["--chat-id", "9223372036854775808", "hello"],
    ] {
        let error = execute(
            &args,
            &environment(&path, &[]),
            &mut Terminal::new(&[]),
            &server.base,
        )
        .expect_err("preflight");
        assert_eq!(error.exit_code(), 2);
        assert!(error.delivered_message_ids().is_empty());
    }
    assert!(server.methods.lock().expect("methods").is_empty());
}

#[cfg(any(unix, windows))]
fn invalid_native_string() -> std::ffi::OsString {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        std::ffi::OsString::from_vec(b"PRIVATE_MARKER\xff".to_vec())
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStringExt;
        std::ffi::OsString::from_wide(&[0xd800])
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
fn formatted_literal_counts_the_rendered_label_before_sending() {
    let directory = Directory::new();
    let env = environment(
        &directory.config(),
        &[
            ("TGS_TOKEN", TOKEN),
            ("TGS_CHAT_ID", "7"),
            ("TGS_SOURCE", "a[&]"),
            ("TGS_DEVICE", "機"),
        ],
    );
    let capacity = 4096 - "[a[&] · 機]\n".chars().count();
    let exact = "é".repeat(capacity);
    for mode in ["html", "markdown-v2"] {
        let server = support::server(vec![("200 OK", SENT)]);
        let mut terminal = Terminal::new(&[]);
        let over = format!(" {exact}");
        let error = execute(
            &["--parse-mode", mode, &over],
            &env,
            &mut terminal,
            &server.base,
        )
        .expect_err("label and body exceed Telegram's limit");
        assert_eq!(error.exit_code(), 2);
        assert!(error.message().contains("4096"));
        assert!(server.methods.lock().expect("requests").is_empty());
        execute(
            &["--parse-mode", mode, &exact],
            &env,
            &mut terminal,
            &server.base,
        )
        .expect("exact rendered limit");
        assert_eq!(
            server.methods.lock().expect("requests").as_slice(),
            ["sendMessage"]
        );
    }
}

#[test]
fn formatted_single_request_accepts_expanded_source_from_a_file() {
    let directory = Directory::new();
    let env = environment(
        &directory.config(),
        &[("TGS_TOKEN", TOKEN), ("TGS_CHAT_ID", "7")],
    );
    let html = "&amp;".repeat(4096);
    let file = directory.0.join("formatted.html");
    fs::write(&file, &html).expect("source");
    let server = support::server(vec![("200 OK", SENT)]);
    execute(
        &[
            "--parse-mode",
            "html",
            "--no-label",
            "--max-chunks",
            "1",
            "--file",
            file.to_str().expect("path"),
        ],
        &env,
        &mut Terminal::new(&[]),
        &server.base,
    )
    .expect("one formatted send");
    let requests = server.bodies.lock().expect("requests");
    assert_eq!(requests.len(), 1);
    let body: serde_json::Value = serde_json::from_str(&requests[0]).expect("request");
    assert_eq!(body["text"], html);
    assert_eq!(body["parse_mode"], "HTML");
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

#[test]
fn document_upload_includes_only_the_basename_and_a_bounded_caption() {
    let dir = Directory::new();
    let path = dir.0.join("résumé.txt");
    fs::write(&path, "文書\0binary").expect("file");
    let env = environment(&dir.config(), &[("TGS_TOKEN", TOKEN), ("TGS_CHAT_ID", "7")]);
    let server = support::server(vec![("200 OK", SENT), ("200 OK", SENT)]);
    let file = path.to_str().expect("path");
    let caption = "🙂".repeat(1024);
    execute(
        &[
            "--attach",
            file,
            "--silent",
            "--protect",
            "--topic",
            "23",
            "--message",
            &caption,
            "--no-label",
        ],
        &env,
        &mut Terminal::new(&[]),
        &server.base,
    )
    .expect("document");
    execute(
        &["--attach", file],
        &env,
        &mut Terminal::new(&[]),
        &server.base,
    )
    .expect("no caption");
    assert_eq!(
        *server.methods.lock().expect("methods"),
        ["sendDocument", "sendDocument"]
    );
    let bodies = server.bodies.lock().expect("bodies");
    for body in bodies.iter() {
        assert!(body.contains("résumé.txt") && body.contains("文書\0binary"));
        assert!(!body.contains("tgs-workflow-"));
        assert!(body.contains("name=\"chat_id\"\r\n\r\n7"));
    }
    for (field, value) in [
        ("disable_notification", "true"),
        ("protect_content", "true"),
        ("message_thread_id", "23"),
        ("caption", &caption),
    ] {
        assert!(
            bodies[0].contains(&format!("name=\"{field}\"\r\n\r\n{value}")),
            "{field}"
        );
    }
    assert!(!bodies[1].contains("caption"));
}

#[test]
fn document_validation_precedes_all_requests() {
    let dir = Directory::new();
    let env = environment(&dir.config(), &[("TGS_TOKEN", TOKEN), ("TGS_CHAT_ID", "7")]);
    let server = support::server(vec![]);
    let path = dir.0.join("private-file");
    let file = path.to_str().expect("path");
    let reject = |args: &[&str]| {
        let err =
            execute(args, &env, &mut Terminal::new(&[]), &server.base).expect_err("invalid upload");
        assert!(!err.message().contains("private-file"));
    };
    reject(&["--attach", file]);
    reject(&["--attach", dir.0.to_str().expect("path")]);
    let f = fs::File::create(&path).expect("file");
    reject(&["--attach", file]);
    f.set_len(50_000_001).expect("sparse file");
    reject(&["--attach", file]);
    f.set_len(1).expect("shorten");
    reject(&["--attach", file, "--attach", file]);
    reject(&["--attach", file, "--parse-mode", "html", "caption"]);
    reject(&["--attach", file, "--no-label", &"a".repeat(1025)]);
    reject(&["--attach", file, "--device", "host", &"a".repeat(1024)]);
    reject(&["--attach", "bad\nname"]);
}

#[test]
fn document_retry_uses_the_same_snapshot_even_if_the_file_changes() {
    let dir = Directory::new();
    let env = environment(&dir.config(), &[("TGS_TOKEN", TOKEN), ("TGS_CHAT_ID", "7")]);
    let path = dir.0.join("report.txt");
    fs::write(&path, "version one").expect("file");
    let changed = path.clone();
    let server = support::dynamic_server(2, move |index, _| {
        if index == 0 {
            fs::write(&changed, "version two").expect("change");
            (
                "429 Too Many Requests".into(),
                r#"{"ok":false,"error_code":429,"parameters":{"retry_after":0}}"#.into(),
            )
        } else {
            ("200 OK".into(), SENT.into())
        }
    });
    execute(
        &["--attach", path.to_str().expect("path")],
        &env,
        &mut Terminal::new(&[]),
        &server.base,
    )
    .expect("retry");
    let bodies = server.bodies.lock().expect("bodies");
    assert_eq!(bodies.len(), 2);
    assert!(bodies.iter().all(|body| body.contains("version one")));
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
