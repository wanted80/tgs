//! Optional native interface to the same profiles and delivery engine as `tgs`.
#![forbid(unsafe_code)]
#![cfg_attr(test, allow(clippy::expect_used, clippy::panic))]

use eframe::egui::{self, RichText};
use std::sync::{Arc, mpsc};
use tgs_cli::{
    Environment, config,
    error::TgsError,
    guided::{GuidedSender, Preview},
    output::SuccessReport,
    setup::{DestinationChoice, NewProfile, SetupTest},
    telegram::{API_BASE, TelegramClient},
};

/// Opens the native window and runs its event loop.
pub fn run() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([570.0, 560.0])
            .with_min_inner_size([400.0, 380.0]),
        ..Default::default()
    };
    eframe::run_native(
        "tgs · Telegram notifications",
        options,
        Box::new(|cc| {
            let client = TelegramClient::new(API_BASE, 10)?;
            Ok(Box::new(Desktop::new(
                Environment::capture(),
                client,
                &cc.egui_ctx,
            )))
        }),
    )
}

#[derive(Clone, Copy, PartialEq)]
enum Page {
    Send,
    Connect,
}

#[derive(Default, Clone, Copy, PartialEq)]
enum Method {
    #[default]
    Private,
    Group,
    Known,
}

#[derive(Default)]
struct SetupForm {
    name: String,
    token: String,
    method: Method,
    chat: String,
}

// A receipt ends the credential snapshot. Wait until there is another draft
// before resolving the next destination, which may have changed in the CLI.
enum DraftDestination {
    NextDraft,
    Unavailable,
    Ready(Arc<GuidedSender>),
}

enum Event {
    Preview(Preview),
    Sent(SuccessReport),
    Tested(SuccessReport),
    Setup(Box<NewProfile>, Option<TgsError>),
}

#[derive(Clone, Copy, PartialEq)]
enum Operation {
    Preview,
    Send,
    Pair,
    Verify,
}

impl Operation {
    fn progress(self) -> &'static str {
        match self {
            Self::Preview => "Checking destination…",
            Self::Send => "Sending message…",
            Self::Pair => "Checking Telegram…",
            Self::Verify => "Verifying bot…",
        }
    }
}

struct Job {
    result: mpsc::Receiver<Result<Event, TgsError>>,
    operation: Operation,
}

struct Desktop {
    environment: Environment,
    client: Arc<TelegramClient>,
    page: Page,
    profiles: Vec<(String, bool)>,
    selected: Option<String>,
    destination: DraftDestination,
    message: String,
    form: SetupForm,
    setup: Option<Box<NewProfile>>,
    saved: Option<Arc<SetupTest>>,
    job: Option<Job>,
    notice: String,
}

impl Desktop {
    fn new(environment: Environment, client: TelegramClient, ctx: &egui::Context) -> Self {
        let mut app = Self {
            environment,
            client: Arc::new(client),
            page: Page::Send,
            profiles: Vec::new(),
            selected: None,
            destination: DraftDestination::Unavailable,
            message: String::new(),
            form: SetupForm::default(),
            setup: None,
            saved: None,
            job: None,
            notice: String::new(),
        };
        app.refresh(ctx);
        app
    }

    fn refresh(&mut self, ctx: &egui::Context) {
        self.destination = DraftDestination::Unavailable;
        match config::profiles_for_environment(&self.environment) {
            Ok(profiles) => self.profiles = profiles,
            Err(error) => {
                self.notice = error.to_string();
                return;
            }
        }
        let env = self.environment.clone();
        let profile = self.selected.clone();
        self.start(ctx, Operation::Preview, move |client| {
            GuidedSender::preview(profile.as_deref(), &env, client).map(Event::Preview)
        });
    }

    // Only one user action can be in flight. All Telegram calls run off the UI thread.
    fn start(
        &mut self,
        ctx: &egui::Context,
        operation: Operation,
        work: impl FnOnce(&TelegramClient) -> Result<Event, TgsError> + Send + 'static,
    ) {
        if self.job.is_some() {
            return;
        }
        let (tx, result) = mpsc::channel();
        let client = Arc::clone(&self.client);
        let ctx = ctx.clone();
        match std::thread::Builder::new()
            .name("tgs-telegram".into())
            .spawn(move || {
                let _ = tx.send(work(&client));
                ctx.request_repaint();
            }) {
            Ok(_) => {
                self.notice.clear();
                self.job = Some(Job { result, operation });
            }
            Err(_) => self.notice = "Could not start the operation. Please try again.".into(),
        }
    }

    fn poll(&mut self) {
        let Some(job) = &self.job else { return };
        let result = match job.result.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => Err(TgsError::config(
                "Operation interrupted. Check the destination before sending again.",
            )),
        };
        self.job = None;
        match result {
            Ok(Event::Preview(Preview::Ready(sender))) => {
                self.destination = DraftDestination::Ready(Arc::from(sender))
            }
            Ok(Event::Preview(Preview::NeedsSetup(reason))) => {
                self.notice = format!("Setup needed · {reason}");
                if self.profiles.is_empty() {
                    self.page = Page::Connect;
                    self.form.name = "default".into();
                    self.notice.clear();
                }
            }
            Ok(Event::Sent(receipt)) => {
                self.notice = receipt_text(&receipt);
                self.message.clear();
                self.destination = DraftDestination::NextDraft;
            }
            Ok(Event::Tested(receipt)) => self.notice = receipt_text(&receipt),
            Ok(Event::Setup(setup, error)) => {
                self.form.token.clear();
                self.notice = error.map(|error| error.to_string()).unwrap_or_default();
                self.setup = Some(setup);
            }
            Err(error) => self.notice = delivery_error(&error),
        }
    }

    fn compose(&mut self, ui: &mut egui::Ui) {
        ui.heading(RichText::new("Send a message").strong().size(25.0));
        ui.add_space(8.0);
        ui.label("Profile");
        let before = self.selected.clone();
        ui.horizontal_wrapped(|ui| {
            egui::ComboBox::from_id_salt("profile")
                .selected_text(self.selected.as_deref().unwrap_or("Active CLI profile"))
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.selected, None, "Active CLI profile");
                    for (name, default) in &self.profiles {
                        let label = if *default {
                            format!("{name} (default)")
                        } else {
                            name.clone()
                        };
                        ui.selectable_value(&mut self.selected, Some(name.clone()), label);
                    }
                });
            if ui.button("Refresh").clicked() || self.selected != before {
                self.refresh(ui.ctx());
            }
        });
        if let DraftDestination::Ready(sender) = &self.destination {
            ui.label(
                RichText::new(format!(
                    "To  {}  ·  {}  ·  {}",
                    sender.chat().name,
                    sender.chat().id,
                    sender.profile()
                ))
                .strong(),
            );
        }
        if matches!(self.destination, DraftDestination::Unavailable)
            && self.job.is_none()
            && self.notice.is_empty()
        {
            ui.label(
                "Choose a profile and refresh its destination, or connect a bot in Bot setup.",
            );
        }
        ui.add_space(8.0);
        let message_label = ui.label("Message");
        let editor = ui
            .add(
                egui::TextEdit::multiline(&mut self.message)
                    .desired_rows(7)
                    .desired_width(f32::INFINITY),
            )
            .labelled_by(message_label.id);
        if editor.changed() {
            self.draft_changed(ui.ctx());
        }
        if ui
            .add_enabled(
                self.job.is_none()
                    && matches!(self.destination, DraftDestination::Ready(_))
                    && !self.message.trim().is_empty(),
                primary_button("Send message"),
            )
            .clicked()
            && let DraftDestination::Ready(sender) = &self.destination
        {
            let sender = Arc::clone(sender);
            let text = self.message.clone();
            self.start(ui.ctx(), Operation::Send, move |client| {
                sender.send(&text, client).map(Event::Sent)
            });
        }
    }

    fn draft_changed(&mut self, ctx: &egui::Context) {
        if self.message.is_empty() {
            self.destination = DraftDestination::NextDraft;
        } else if matches!(self.destination, DraftDestination::NextDraft) {
            self.refresh(ctx);
        }
    }

    fn leave_setup(&mut self, ctx: &egui::Context) {
        self.form.token.clear();
        self.setup = None;
        self.notice.clear();
        // An existing draft keeps its original recipient.
        if let Some(saved) = self.saved.take()
            && self.message.is_empty()
        {
            self.selected = Some(saved.profile().to_owned());
            self.refresh(ctx);
        }
    }

    fn connect(&mut self, ui: &mut egui::Ui) {
        ui.heading(RichText::new("Connect a bot").strong().size(25.0));
        ui.add_space(8.0);
        if let Some(saved) = &self.saved {
            ui.label(format!(
                "Saved profile ‘{}’ for {} (chat {}).",
                saved.profile(),
                saved.chat().name,
                saved.chat().id
            ));
            if ui.add(primary_button("Send test message")).clicked() {
                let saved = Arc::clone(saved);
                self.start(ui.ctx(), Operation::Send, move |client| {
                    saved.send(client).map(Event::Tested)
                });
            }
            if ui.button("Continue to messages").clicked() {
                self.page = Page::Send;
                self.leave_setup(ui.ctx());
            }
            return;
        }
        if let Some(setup) = &self.setup {
            ui.label(RichText::new(setup.bot_name()).strong());
            if let Some(link) = setup.pairing_link() {
                ui.hyperlink_to("Open pairing link in Telegram", link);
                ui.label(match self.form.method {
                    Method::Group => "Select the group in Telegram, then check for the chat here.",
                    _ => "Press Start in Telegram, then check for the chat here.",
                });
                if ui.add(primary_button("Check for chat")).clicked()
                    && let Some(mut setup) = self.setup.take()
                {
                    self.start(ui.ctx(), Operation::Pair, move |client| {
                        let error = match setup.check_pairing(client) {
                            Err(error) => Some(error),
                            Ok(()) if setup.destination().is_none() => Some(TgsError::usage("The pairing message has not arrived yet. Check again after starting the bot.")),
                            Ok(()) => None,
                        };
                        Ok(Event::Setup(setup, error))
                    });
                }
            } else if let Some(chat) = setup.destination() {
                ui.label(format!("{} · {} · {}", chat.name, chat.kind, chat.id));
                ui.label(format!(
                    "Save this destination for profile ‘{}’?",
                    self.form.name
                ));
                if ui.add(primary_button("Save profile")).clicked() {
                    match setup.save_for_test() {
                        Ok(saved) => {
                            self.saved = Some(Arc::new(saved));
                            self.setup = None;
                            self.form = SetupForm::default();
                            self.notice.clear();
                        }
                        Err(error) => self.notice = error.to_string(),
                    }
                    return;
                }
            }
            if ui.button("Cancel setup").clicked() {
                self.setup = None;
                self.notice.clear();
            }
            return;
        }
        let name_label = ui.label("New profile name");
        ui.add(egui::TextEdit::singleline(&mut self.form.name).desired_width(f32::INFINITY))
            .labelled_by(name_label.id);
        let token_label = ui.label("Bot token");
        ui.add(
            egui::TextEdit::singleline(&mut self.form.token)
                .password(true)
                .desired_width(f32::INFINITY),
        )
        .labelled_by(token_label.id);
        ui.hyperlink_to(
            "Get a token with /newbot in BotFather",
            "https://t.me/BotFather",
        );
        ui.add_space(8.0);
        ui.label("Destination");
        ui.horizontal_wrapped(|ui| {
            ui.radio_value(&mut self.form.method, Method::Private, "Private chat");
            ui.radio_value(&mut self.form.method, Method::Group, "Group");
            ui.radio_value(&mut self.form.method, Method::Known, "Chat ID or @channel");
        });
        if self.form.method == Method::Known {
            ui.add(
                egui::TextEdit::singleline(&mut self.form.chat).hint_text("Chat ID or @channel"),
            );
        }
        let ready = !self.form.name.is_empty()
            && !self.form.token.is_empty()
            && (self.form.method != Method::Known || !self.form.chat.is_empty());
        if ui
            .add_enabled(ready, primary_button("Verify bot"))
            .clicked()
        {
            let env = self.environment.clone();
            let name = self.form.name.clone();
            let token = self.form.token.clone();
            let method = self.form.method;
            let chat = self.form.chat.clone();
            self.start(ui.ctx(), Operation::Verify, move |client| {
                let choice = match method {
                    Method::Private => DestinationChoice::Private,
                    Method::Group => DestinationChoice::Group,
                    Method::Known => DestinationChoice::Chat(&chat),
                };
                let setup = NewProfile::begin(&env, name, token, choice, client)?;
                Ok(Event::Setup(Box::new(setup), None))
            });
        }
    }
}

fn primary_button(text: &'static str) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text).strong().color(egui::Color32::WHITE))
        .fill(egui::Color32::from_rgb(35, 91, 147))
        .min_size(egui::vec2(110.0, 32.0))
}

fn receipt_text(receipt: &SuccessReport) -> String {
    let ids = receipt
        .message_ids
        .iter()
        .map(i64::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "Delivered to {} using profile ‘{}’. Telegram message IDs {ids}",
        receipt.destination, receipt.profile
    )
}

fn delivery_error(error: &TgsError) -> String {
    let delivered = error.delivered_message_ids().len();
    if delivered == 0 {
        return error.to_string();
    }
    let parts = if delivered == 1 { "part" } else { "parts" };
    if error.delivery_unknown() {
        format!("Telegram confirmed {delivered} {parts}. {error}")
    } else {
        format!("Telegram received {delivered} {parts}. Check the chat before resending. {error}")
    }
}

impl eframe::App for Desktop {
    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        // Keep the process alive through a multi-part send so a normal window
        // close cannot silently interrupt delivery between Telegram requests.
        if self
            .job
            .as_ref()
            .is_some_and(|job| job.operation == Operation::Send)
            && ui.ctx().input(|input| input.viewport().close_requested())
        {
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::CancelClose);
        }
        self.poll();
        egui::CentralPanel::default()
            .frame(egui::Frame::central_panel(ui.style()).inner_margin(24))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 9.0;
                ui.spacing_mut().interact_size.y = 28.0;
                ui.style_mut()
                    .text_styles
                    .insert(egui::TextStyle::Body, egui::FontId::proportional(15.0));
                egui::ScrollArea::vertical().show(ui, |ui| {
                    ui.add_enabled_ui(self.job.is_none(), |ui| {
                        let before = self.page;
                        ui.horizontal(|ui| {
                            ui.selectable_value(&mut self.page, Page::Send, "Send");
                            ui.selectable_value(&mut self.page, Page::Connect, "Bot setup");
                        });
                        if self.page != before {
                            if before == Page::Connect {
                                self.leave_setup(ui.ctx());
                            } else {
                                self.notice.clear();
                            }
                        }
                        ui.separator();
                        ui.add_space(8.0);
                        match self.page {
                            Page::Send => self.compose(ui),
                            Page::Connect => self.connect(ui),
                        }
                    });
                    ui.add_space(8.0);
                    if let Some(job) = &self.job {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(job.operation.progress());
                        });
                    } else if !self.notice.is_empty() {
                        ui.separator();
                        ui.label(&self.notice);
                    }
                });
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app_with_result(result: Result<Event, TgsError>) -> Desktop {
        let (tx, rx) = mpsc::channel();
        tx.send(result).expect("queue result");
        Desktop {
            environment: Environment::default(),
            client: Arc::new(
                TelegramClient::new("http://127.0.0.1:0", 10).expect("construct client"),
            ),
            page: Page::Send,
            profiles: Vec::new(),
            selected: None,
            destination: DraftDestination::Unavailable,
            message: "通知\nsecond line".into(),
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
        app.environment = Environment::from_values([(
            "TGS_CONFIG".into(),
            path.to_str().expect("path").to_owned(),
        )]);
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
}
