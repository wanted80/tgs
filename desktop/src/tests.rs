use super::*;

fn app_with_result(result: Result<Event, TgsError>) -> Desktop {
    let (tx, rx) = mpsc::channel();
    tx.send(result).expect("queue result");
    Desktop {
        environment: Environment::default(),
        client: Arc::new(TelegramClient::new("http://127.0.0.1:0", 10).expect("construct client")),
        page: Page::Send,
        profiles: Vec::new(),
        selected: None,
        destination: DraftDestination::Unavailable,
        message: "通知\nsecond line".into(),
        attachment: String::new(),
        form: SetupForm::default(),
        setup: None,
        saved: None,
        job: Some(Job {
            result: rx,
            operation: Operation::Send,
        }),
        notice: String::new(),
    }
}

#[test]
fn first_launch_opens_setup_and_leaves_existing_profiles_selectable() {
    let mut app = app_with_result(Ok(Event::Preview(Preview::NeedsSetup("no bot configured"))));
    app.message.clear();
    app.poll(&egui::Context::default());
    assert!(app.page == Page::Connect);
    assert_eq!(app.form.name, "default");
    let mut app = app_with_result(Ok(Event::Preview(Preview::NeedsSetup("missing token"))));
    app.profiles.push(("work".into(), false));
    app.poll(&egui::Context::default());
    assert!(app.page == Page::Send);
    assert!(matches!(app.destination, DraftDestination::Unavailable));
}

#[test]
fn delivery_keeps_the_draft_on_partial_failure_and_clears_it_on_success() {
    let error = TgsError::telegram("request failed").with_delivered(vec![12, 13]);
    let mut app = app_with_result(Err(error));
    app.poll(&egui::Context::default());
    assert!(app.job.is_none());
    assert_eq!(app.message, "通知\nsecond line");
    assert!(app.notice.contains("Telegram received 2 parts"));
    let mut app = app_with_result(Ok(Event::Sent(SuccessReport::new("office", "7", vec![14]))));
    app.poll(&egui::Context::default());
    assert!(app.message.is_empty());
    assert!(matches!(app.destination, DraftDestination::NextDraft));
    assert!(app.notice.contains("office"));
    assert!(app.notice.contains("14"));
}
#[test]
fn new_draft_requests_a_fresh_preview_when_the_last_profile_is_gone() {
    let mut app = app_with_result(Ok(Event::Sent(SuccessReport::new("office", "7", vec![14]))));
    app.poll(&egui::Context::default());
    let dir = std::env::temp_dir().join(format!("tgs-draft-preview-{}", std::process::id()));
    std::fs::create_dir(&dir).expect("isolated directory");
    let path = dir.join("config.json");
    config::init_profile(&path, "office").expect("create profile");
    config::remove_profile(&path, "office").expect("remove previous profile");
    app.environment =
        Environment::from_values([("TGS_CONFIG".into(), path.to_str().expect("path").to_owned())]);
    app.message = "new draft".into();
    app.draft_changed(&egui::Context::default());
    let job = app.job.take().expect("preview job");
    assert!(job.operation == Operation::Preview);
    let event = job.result.recv().expect("completion").expect("preview");
    assert!(matches!(event, Event::Preview(Preview::NeedsSetup(_))));
    std::fs::remove_dir_all(dir).expect("cleanup");
    assert!(matches!(app.destination, DraftDestination::Unavailable));
}

#[test]
fn optional_setup_test_receipt_preserves_an_existing_draft() {
    let mut app = app_with_result(Ok(Event::Tested(SuccessReport::new(
        "new-profile",
        "9",
        vec![15],
    ))));
    app.poll(&egui::Context::default());
    assert_eq!(app.message, "通知\nsecond line");
    assert!(app.notice.contains("new-profile"));
}

#[path = "../../tests/support/mod.rs"]
mod support;

fn frame(
    app: &mut Desktop,
    ctx: &egui::Context,
    time: f64,
    events: Vec<egui::Event>,
) -> Vec<egui::epaint::ClippedShape> {
    let input = egui::RawInput {
        time: Some(time),
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(570., 560.),
        )),
        events,
        ..Default::default()
    };
    let mut output = ctx.run_ui(input, |ui| app.render(ui));
    output.textures_delta.clear();
    output.shapes
}

fn undo() -> egui::Event {
    egui::Event::Key {
        key: egui::Key::Z,
        pressed: true,
        modifiers: egui::Modifiers::COMMAND,
        repeat: false,
        physical_key: None,
    }
}

#[test]
fn leaving_setup_cannot_restore_a_password_in_either_editor() {
    let ctx = egui::Context::default();
    let mut app = app_with_result(Ok(Event::Preview(Preview::NeedsSetup("demo"))));
    app.message.clear();
    frame(&mut app, &ctx, 0., vec![]);
    assert!(app.page == Page::Connect);
    ctx.memory_mut(|m| m.request_focus(ui::token_id()));
    frame(
        &mut app,
        &ctx,
        0.2,
        vec![egui::Event::Paste("harmless marker".into())],
    );
    assert!(!app.form.token.is_empty());
    frame(&mut app, &ctx, 2., vec![]);
    app.page = Page::Send;
    app.leave_setup(&ctx);
    frame(&mut app, &ctx, 2.1, vec![]);
    ctx.memory_mut(|m| m.request_focus(ui::message_id()));
    frame(&mut app, &ctx, 2.2, vec![undo()]);
    assert!(app.message.is_empty());
    app.page = Page::Connect;
    frame(&mut app, &ctx, 2.3, vec![]);
    ctx.memory_mut(|m| m.request_focus(ui::token_id()));
    frame(&mut app, &ctx, 2.4, vec![undo()]);
    assert!(app.form.token.is_empty());
}

const CHAT: &str = r#"{"ok":true,"result":{"id":7,"type":"private","first_name":"Demo"}}"#;

fn local_profile(app: &mut Desktop, base: &str) {
    app.environment = Environment::from_values([
        ("TGS_TOKEN".into(), format!("{:06}:{}", 0, "a".repeat(35))),
        ("TGS_CHAT_ID".into(), "7".to_owned()),
        ("TGS_DEVICE".into(), "example".into()),
    ]);
    app.client = Arc::new(TelegramClient::new(base, 2).expect("client"));
}

#[test]
fn second_draft_keeps_focus_and_input_during_and_after_preview() {
    let ctx = egui::Context::default();
    let mut app = app_with_result(Ok(Event::Sent(SuccessReport::new("office", "7", vec![1]))));
    let server = support::server(vec![("200 OK", CHAT)]);
    local_profile(&mut app, &server.base);
    frame(&mut app, &ctx, 0., vec![]);
    ctx.memory_mut(|m| m.request_focus(ui::message_id()));
    frame(&mut app, &ctx, 0.1, vec![egui::Event::Text("A".into())]);
    let preview = app.job.take().expect("preview");
    let result = preview
        .result
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("preview result");
    // Deliver the result after one frame of typing, independent of thread scheduling.
    let (tx, rx) = mpsc::channel();
    app.job = Some(Job {
        operation: Operation::Preview,
        result: rx,
    });
    frame(&mut app, &ctx, 0.2, vec![egui::Event::Text("B".into())]);
    assert!(matches!(app.destination, DraftDestination::Unavailable));
    tx.send(result).expect("queue");
    frame(&mut app, &ctx, 0.3, vec![]);
    assert!(matches!(app.destination, DraftDestination::Ready(_)));
    assert!(ctx.memory(|m| m.has_focus(ui::message_id())));
    frame(&mut app, &ctx, 0.4, vec![egui::Event::Text("C".into())]);
    assert_eq!(app.message, "ABC");
    assert_eq!(
        server.methods.lock().expect("methods").as_slice(),
        ["getChat"]
    );
}

#[test]
fn preview_failure_does_not_take_an_in_progress_draft_to_setup() {
    let mut app = app_with_result(Ok(Event::Preview(Preview::NeedsSetup("missing"))));
    app.poll(&egui::Context::default());
    assert!(app.page == Page::Send);
    assert!(!app.message.is_empty());
    assert!(matches!(app.destination, DraftDestination::Unavailable));
}

#[test]
fn file_only_draft_survives_failure_and_clears_after_delivery() {
    let mut app = app_with_result(Err(TgsError::telegram("upload failed")));
    app.message.clear();
    app.attachment = "report.txt".into();
    app.poll(&egui::Context::default());
    assert!(app.has_draft());
    assert_eq!(app.attachment, "report.txt");
    app.job = app_with_result(Ok(Event::Sent(SuccessReport::new("work", "7", vec![2])))).job;
    app.poll(&egui::Context::default());
    assert!(!app.has_draft());
}

#[test]
fn changing_an_unrelated_profile_preserves_the_draft_and_its_verified_recipient() {
    let server = support::server(vec![("200 OK", CHAT)]);
    let mut app = app_with_result(Err(TgsError::telegram("unused")));
    local_profile(&mut app, &server.base);
    let preview =
        GuidedSender::preview(Some("office"), &app.environment, &app.client).expect("preview");
    app.job = app_with_result(Ok(Event::Preview(preview))).job;
    app.poll(&egui::Context::default());
    app.form.name = "home".into();
    app.invalidate_edited_destination();
    assert!(matches!(app.destination, DraftDestination::Ready(_)));
    app.form.name = "office".into();
    app.invalidate_edited_destination();
    assert!(matches!(app.destination, DraftDestination::Unavailable));
    assert!(app.has_draft());
}

#[test]
fn leaving_a_removal_confirmation_clears_the_form_without_discarding_the_draft() {
    let mut app = app_with_result(Err(TgsError::telegram("unused")));
    app.poll(&egui::Context::default());
    app.form.name = "office".into();
    app.form.confirm_remove = true;
    app.form.token = "harmless marker".into();
    app.leave_setup(&egui::Context::default());
    assert!(app.form.name.is_empty() && app.form.token.is_empty() && !app.form.confirm_remove);
    assert!(app.has_draft());
}

// Find the painted label rather than assuming fixed widget coordinates or fonts.
fn click(app: &mut Desktop, ctx: &egui::Context, time: f64, label: &str) {
    frame(app, ctx, time, vec![]);
    let shapes = frame(app, ctx, time + 0.2, vec![]);
    let pos = shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.text() == label => {
                Some(text.visual_bounding_rect().center())
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("missing label {label}"));
    let button = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    frame(
        app,
        ctx,
        time + 0.3,
        vec![egui::Event::PointerMoved(pos), button(true)],
    );
    frame(app, ctx, time + 0.4, vec![button(false)]);
}

fn finish_job(app: &mut Desktop) {
    let job = app.job.take().expect("started background operation");
    let result = job
        .result
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("operation completed");
    let (tx, rx) = mpsc::channel();
    tx.send(result).expect("queue result");
    app.job = Some(Job {
        result: rx,
        operation: job.operation,
    });
    app.poll(&egui::Context::default());
}

#[test]
fn profile_switch_preserves_a_draft_and_retry_sends_to_the_new_preview() {
    let ctx = egui::Context::default();
    let server = support::server(vec![
        ("200 OK", CHAT),
        ("200 OK", CHAT),
        ("400 Bad Request", r#"{"ok":false,"error_code":400}"#),
        ("200 OK", r#"{"ok":true,"result":{"message_id":8}}"#),
    ]);
    let mut app = app_with_result(Err(TgsError::telegram("unused")));
    local_profile(&mut app, &server.base);
    let preview =
        GuidedSender::preview(None, &app.environment, &app.client).expect("first preview");
    app.job = app_with_result(Ok(Event::Preview(preview))).job;
    app.poll(&egui::Context::default());
    app.profiles.push(("office".into(), false));
    click(&mut app, &ctx, 0., "Active CLI profile");
    click(&mut app, &ctx, 1., "office");
    finish_job(&mut app);
    assert!(
        matches!(&app.destination,DraftDestination::Ready(sender) if sender.profile()=="office")
    );
    assert_eq!(app.message, "通知\nsecond line");
    click(&mut app, &ctx, 2., "Send message");
    finish_job(&mut app);
    assert_eq!(app.message, "通知\nsecond line");
    assert!(!app.notice.is_empty());
    click(&mut app, &ctx, 3., "Send message");
    finish_job(&mut app);
    assert!(!app.has_draft());
    assert!(app.notice.contains("office"));
    assert_eq!(
        *server.methods.lock().expect("requests"),
        ["getChat", "getChat", "sendMessage", "sendMessage"]
    );
    let requests = server.bodies.lock().expect("messages");
    assert_eq!(requests[2], requests[3]);
}

#[test]
fn cancelling_a_verified_profile_clears_the_token_and_never_saves() {
    let ctx = egui::Context::default();
    let server = support::server(vec![
        (
            "200 OK",
            r#"{"ok":true,"result":{"id":42,"is_bot":true,"first_name":"Demo Bot"}}"#,
        ),
        ("200 OK", CHAT),
    ]);
    let mut app = app_with_result(Ok(Event::Preview(Preview::NeedsSetup("demo"))));
    app.message.clear();
    app.poll(&egui::Context::default());
    let path = std::env::temp_dir()
        .join(format!("tgs-no-write-{}", std::process::id()))
        .join("config.json");
    app.environment =
        Environment::from_os_values([("TGS_CONFIG".into(), path.clone().into_os_string())]);
    app.client = Arc::new(TelegramClient::new(&server.base, 2).expect("local client"));
    app.form.method = Method::Known;
    app.form.chat = "7".into();
    app.form.token = format!("{:06}:{}", 0, "a".repeat(35));
    click(&mut app, &ctx, 0., "Verify bot");
    finish_job(&mut app);
    assert!(app.setup.is_some() && app.form.token.is_empty());
    click(&mut app, &ctx, 1., "Cancel setup");
    assert!(app.setup.is_none() && app.form.token.is_empty());
    assert!(!path.exists());
}

#[test]
fn cleared_draft_discards_late_preview_before_or_after_new_attachment() {
    for start_early in [false, true] {
        let ctx = egui::Context::default();
        let server = support::server(vec![
            ("200 OK", CHAT),
            (
                "200 OK",
                r#"{"ok":true,"result":{"id":9,"type":"private","first_name":"New"}}"#,
            ),
        ]);
        let mut app = app_with_result(Ok(Event::Sent(SuccessReport::new("office", "7", vec![2]))));
        app.poll(&ctx);
        local_profile(&mut app, &server.base);
        app.message = "first draft".into();
        app.draft_changed(&ctx);
        // Keep the result queued while editing. Poll only at the chosen point.
        app.message.clear();
        app.draft_changed(&ctx);
        if !start_early {
            finish_job(&mut app);
            assert!(matches!(app.destination, DraftDestination::NextDraft));
        }
        app.environment = Environment::from_values([
            ("TGS_TOKEN".into(), format!("{:06}:{}", 0, "a".repeat(35))),
            ("TGS_CHAT_ID".into(), "9".into()),
        ]);
        app.attachment = "second-draft.txt".into();
        app.draft_changed(&ctx);
        if start_early {
            finish_job(&mut app);
        }
        assert!(matches!(app.destination, DraftDestination::Unavailable));
        finish_job(&mut app);
        assert!(
            matches!(&app.destination, DraftDestination::Ready(sender) if sender.chat().id == 9)
        );
        assert_eq!(
            *server.methods.lock().expect("methods"),
            ["getChat", "getChat"]
        );
    }
}

#[test]
fn removing_default_confirms_exact_replacement_and_allows_cancellation() {
    let dir = std::env::temp_dir().join(format!("tgs-remove-default-{}", std::process::id()));
    std::fs::create_dir(&dir).expect("temporary directory");
    let path = dir.join("config.json");
    for (name, chat) in [("personal", "7"), ("team", "8"), ("announcements", "9")] {
        config::set_profile(&path, name, Some(chat), None).expect("profile");
    }
    let ctx = egui::Context::default();
    let mut app = app_with_result(Err(TgsError::config("unused")));
    app.poll(&ctx);
    app.environment =
        Environment::from_os_values([("TGS_CONFIG".into(), path.clone().into_os_string())]);
    app.page = Page::Connect;
    app.profiles = config::profiles_for_environment(&app.environment).expect("profiles");
    app.edit_profile(Some("personal".into()));
    click(&mut app, &ctx, 0., "Remove local profile");
    let shapes = frame(&mut app, &ctx, 0.6, vec![]);
    assert!(shapes.iter().any(|s| matches!(&s.shape,egui::Shape::Text(t) if t.galley.text().contains("‘announcements’ (chat 9)"))));
    click(&mut app, &ctx, 1., "Cancel");
    assert_eq!(
        config::profile_info(&path, None).expect("default").name,
        "personal"
    );
    click(&mut app, &ctx, 2., "Remove local profile");
    click(&mut app, &ctx, 3., "Remove and switch default");
    finish_job(&mut app);
    assert_eq!(
        config::profile_info(&path, None).expect("default").name,
        "announcements"
    );
    let replacement = |name| ProfileEdit::load(&app.environment, name).expect("edit");
    assert_eq!(replacement("team").replacement_default(), None);
    assert_eq!(
        replacement("announcements").replacement_default(),
        Some(("team", Some("8")))
    );
    let mut ambiguous = config::Config::load(&path).expect("profiles");
    ambiguous.default_profile = None;
    ambiguous.save(&path).expect("clear default");
    assert_eq!(
        replacement("announcements").replacement_default(),
        Some(("team", Some("8")))
    );
    replacement("announcements").remove().expect("remove");
    assert_eq!(replacement("team").replacement_default(), None);
    std::fs::remove_dir_all(dir).expect("cleanup");
}

#[test]
fn cleanup_warning_reloads_profiles_and_drops_the_old_form() {
    for removing in [false, true] {
        let mut app = app_with_result(Ok(Event::CleanupPending(
            "Saved with cleanup warning".into(),
        )));
        app.profiles.push(("old".into(), true));
        app.form.name = "old".into();
        app.form.confirm_remove = removing;
        app.selected = Some("old".into());
        app.poll(&egui::Context::default());
        assert_eq!(app.selected.is_none(), removing);
        assert!(app.profiles.is_empty());
        assert!(app.form.name.is_empty() && !app.form.confirm_remove);
        assert!(app.notice.contains("cleanup warning"));
    }
}
