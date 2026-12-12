//! Optional native interface to the same profiles and delivery engine as `tgs`.
#![forbid(unsafe_code)]
#![cfg_attr(test, allow(clippy::expect_used, clippy::panic))]

use eframe::egui;
use std::sync::{Arc, mpsc};
use tgs_cli::{
    Environment, config,
    error::TgsError,
    guided::{GuidedSender, Preview},
    output::SuccessReport,
    setup::{DestinationChoice, NewProfile, ProfileEdit, SetupTest},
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
    secure: bool,
    chat: String,
    editing: Option<Arc<ProfileEdit>>,
    confirm_remove: bool,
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
    Saved(SetupTest),
    Removed,
    CleanupPending(String),
    Setup(Box<NewProfile>, Option<TgsError>),
}

#[derive(Clone, Copy, PartialEq)]
enum Operation {
    Preview,
    Send,
    Pair,
    Verify,
    Save,
}

impl Operation {
    fn progress(self) -> &'static str {
        match self {
            Self::Preview => "Checking destination…",
            Self::Send => "Sending message…",
            Self::Pair => "Checking Telegram…",
            Self::Save => "Updating profiles…",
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
    attachment: String,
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
            attachment: String::new(),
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

    fn poll(&mut self, ctx: &egui::Context) {
        let Some(job) = &self.job else { return };
        let result = match job.result.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => Err(TgsError::config(
                "Operation interrupted. Check the destination before sending again.",
            )),
        };
        // An empty editor ends the draft even while getChat is in flight.
        // Drain that job before starting another, discarding late failures too.
        let obsolete = job.operation == Operation::Preview
            && matches!(self.destination, DraftDestination::NextDraft);
        self.job = None;
        if obsolete {
            if self.has_draft() {
                self.refresh(ctx);
            }
            return;
        }
        match result {
            Ok(Event::Preview(Preview::Ready(sender))) => {
                self.destination = DraftDestination::Ready(Arc::from(sender))
            }
            Ok(Event::Preview(Preview::NeedsSetup(reason))) => {
                self.notice = format!("Setup needed · {reason}");
                if self.profiles.is_empty() && !self.has_draft() {
                    self.page = Page::Connect;
                    self.form.name = "default".into();
                    self.notice.clear();
                }
            }
            Ok(Event::Sent(receipt)) => {
                self.notice = receipt_text(&receipt);
                self.message.clear();
                self.attachment.clear();
                self.destination = DraftDestination::NextDraft;
            }
            Ok(Event::Tested(receipt)) => self.notice = receipt_text(&receipt),
            Ok(Event::Setup(setup, error)) => {
                self.form.token.clear();
                self.notice = error.map(|error| error.to_string()).unwrap_or_default();
                self.setup = Some(setup);
            }
            Ok(Event::Saved(saved)) => {
                self.saved = Some(Arc::new(saved));
                self.finish_profile_change();
            }
            Ok(Event::CleanupPending(warning)) => {
                self.notice = warning;
                self.finish_profile_change();
            }
            Ok(Event::Removed) => {
                self.notice = format!("Removed local profile ‘{}’.", self.form.name);
                self.finish_profile_change();
            }
            Err(error) => self.notice = delivery_error(&error),
        }
    }

    fn finish_profile_change(&mut self) {
        if self.form.confirm_remove && self.selected.as_ref() == Some(&self.form.name) {
            self.selected = None;
        }
        self.form = SetupForm::default();
        match config::profiles_for_environment(&self.environment) {
            Ok(profiles) => self.profiles = profiles,
            Err(error) => {
                self.profiles.clear();
                self.notice
                    .push_str(&format!(" Could not reload profiles. {error}"));
            }
        }
    }

    // Never keep using the old credentials after replacing or removing a
    // profile. Require a deliberate refresh before redirecting an existing draft.
    fn invalidate_edited_destination(&mut self) {
        if matches!(&self.destination, DraftDestination::Ready(sender) if sender.profile() == self.form.name)
        {
            self.destination = DraftDestination::Unavailable;
        }
    }

    fn edit_profile(&mut self, name: Option<String>) {
        self.notice.clear();
        self.form = SetupForm::default();
        if let Some(name) = name {
            match ProfileEdit::load(&self.environment, &name) {
                Ok(edit) => {
                    self.form.name = name;
                    self.form.secure = edit.uses_keyring();
                    if let Some(chat) = edit.chat_id() {
                        self.form.chat = chat.to_owned();
                        self.form.method = Method::Known;
                    }
                    self.form.editing = Some(Arc::new(edit));
                }
                Err(error) => self.notice = error.to_string(),
            }
        }
    }

    fn has_draft(&self) -> bool {
        !self.message.is_empty() || !self.attachment.is_empty()
    }

    fn draft_changed(&mut self, ctx: &egui::Context) {
        if !self.has_draft() {
            self.destination = DraftDestination::NextDraft;
        } else if self.job.is_none() && matches!(self.destination, DraftDestination::NextDraft) {
            self.refresh(ctx);
        }
    }

    fn leave_setup(&mut self, ctx: &egui::Context) {
        self.form = SetupForm::default();
        self.setup = None;
        self.notice.clear();
        // An existing draft keeps its original recipient.
        if let Some(saved) = self.saved.take()
            && !self.has_draft()
        {
            self.selected = Some(saved.profile().to_owned());
            self.refresh(ctx);
        }
    }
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

#[cfg(test)]
mod tests;
mod ui;
