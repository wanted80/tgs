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
    app.poll();
    assert!(app.page == Page::Connect);
    assert_eq!(app.form.name, "default");
    let mut app = app_with_result(Ok(Event::Preview(Preview::NeedsSetup("missing token"))));
    app.profiles.push(("work".into(), false));
    app.poll();
    assert!(app.page == Page::Send);
    assert!(matches!(app.destination, DraftDestination::Unavailable));
}

#[test]
fn delivery_keeps_the_draft_on_partial_failure_and_clears_it_on_success() {
    let error = TgsError::telegram("request failed").with_delivered(vec![12, 13]);
    let mut app = app_with_result(Err(error));
    app.poll();
    assert!(app.job.is_none());
    assert_eq!(app.message, "通知\nsecond line");
    assert!(app.notice.contains("Telegram received 2 parts"));
    let mut app = app_with_result(Ok(Event::Sent(SuccessReport::new("office", "7", vec![14]))));
    app.poll();
    assert!(app.message.is_empty());
    assert!(matches!(app.destination, DraftDestination::NextDraft));
    assert!(app.notice.contains("office"));
    assert!(app.notice.contains("14"));
}
#[test]
fn new_draft_requests_a_fresh_preview_when_the_last_profile_is_gone() {
    let mut app = app_with_result(Ok(Event::Sent(SuccessReport::new("office", "7", vec![14]))));
    app.poll();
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
    app.poll();
    assert_eq!(app.message, "通知\nsecond line");
    assert!(app.notice.contains("new-profile"));
}

#[path = "../../tests/support/mod.rs"]
mod support;

fn frame(app: &mut Desktop, ctx: &egui::Context, time: f64, events: Vec<egui::Event>) {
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
    app.poll();
    assert!(app.page == Page::Send);
    assert!(!app.message.is_empty());
    assert!(matches!(app.destination, DraftDestination::Unavailable));
}

#[test]
fn file_only_draft_survives_failure_and_clears_after_delivery() {
    let mut app = app_with_result(Err(TgsError::telegram("upload failed")));
    app.message.clear();
    app.attachment = "report.txt".into();
    app.poll();
    assert!(app.has_draft());
    assert_eq!(app.attachment, "report.txt");
    app.job = app_with_result(Ok(Event::Sent(SuccessReport::new("work", "7", vec![2])))).job;
    app.poll();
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
    app.poll();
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
    app.poll();
    app.form.name = "office".into();
    app.form.confirm_remove = true;
    app.form.token = "harmless marker".into();
    app.leave_setup(&egui::Context::default());
    assert!(app.form.name.is_empty() && app.form.token.is_empty() && !app.form.confirm_remove);
    assert!(app.has_draft());
}
