//! A destination preview and the delivery operation bound to it.

use crate::bot::BotChat;
use crate::cli::SendArgs;
use crate::error::TgsError;
use crate::output::SuccessReport;
use crate::telegram::TelegramClient;
use crate::{ConnectionState, Credentials, Environment, MessageLabel};

/// An inspected destination. Its private credentials and numeric chat ID stay
/// fixed from preview through delivery, even if the configuration changes.
pub struct GuidedSender {
    credentials: Credentials,
    label: Option<MessageLabel>,
    chat: BotChat,
}

/// Result of looking up a destination for an interactive sender.
pub enum Preview {
    /// Verified Telegram chat, ready for display and delivery.
    Ready(Box<GuidedSender>),
    /// The local settings are incomplete. No network request was needed.
    NeedsSetup(&'static str),
}

impl GuidedSender {
    /// Resolves the selected profile and inspects its destination. An incomplete
    /// profile returns a setup hint without issuing a network request.
    pub fn preview(
        profile: Option<&str>,
        environment: &Environment,
        client: &TelegramClient,
    ) -> Result<Preview, TgsError> {
        let args = SendArgs {
            profile: profile.map(str::to_owned),
            ..SendArgs::default()
        };
        let mut credentials = match crate::connection_state(&args, environment)? {
            ConnectionState::Ready(credentials) => credentials,
            ConnectionState::NeedsSetup(reason) => return Ok(Preview::NeedsSetup(reason)),
        };
        let label = crate::resolve_label(&args, environment)?;
        let chat = client.inspect_chat(&credentials.token, &credentials.destination)?;
        credentials.destination = chat.id.to_string();
        Ok(Preview::Ready(Box::new(Self {
            credentials,
            label,
            chat,
        })))
    }

    /// The local profile used for this preview.
    pub fn profile(&self) -> &str {
        &self.credentials.profile
    }

    /// The Telegram chat displayed for confirmation.
    pub fn chat(&self) -> &BotChat {
        &self.chat
    }

    /// Uploads a document with an optional plain caption to the inspected chat.
    pub fn send_document(
        &self,
        path: &std::path::Path,
        caption: &str,
        client: &TelegramClient,
    ) -> Result<SuccessReport, TgsError> {
        crate::deliver_message(
            &SendArgs {
                attachment: Some(path.to_owned()),
                ..SendArgs::default()
            },
            caption,
            &self.credentials,
            self.label.as_ref(),
            client,
        )
    }

    /// Sends plain text to the inspected chat using the standard delivery rules.
    pub fn send(&self, message: &str, client: &TelegramClient) -> Result<SuccessReport, TgsError> {
        crate::deliver_message(
            &SendArgs::default(),
            message,
            &self.credentials,
            self.label.as_ref(),
            client,
        )
    }
}
