use super::*;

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
