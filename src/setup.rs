//! Standalone onboarding and read-only diagnostics using the Telegram Bot API.

use std::fmt::Write as _;

use serde::Serialize;

use crate::Environment;
use crate::app::{Console, write_line};
use crate::bot::{BotChat, BotIdentityLookup};
use crate::cli::{OutputMode, SendArgs, SetupArgs, StatusArgs};
use crate::config::{Config, Profile, resolve_config_path};
use crate::error::TgsError;
use crate::output::SuccessReport;
use crate::telegram::{SendOptions, TelegramClient};

/// Runs interactive setup. Nothing is saved until the destination is confirmed.
/// A test message is sent only after explicit consent and a successful save.
pub fn execute(
    args: &SetupArgs,
    environment: &Environment,
    io: &mut impl Console,
    api_base: &str,
) -> Result<(), TgsError> {
    execute_with_storage(args, false, environment, io, api_base)
}

pub(crate) fn execute_with_storage(
    args: &SetupArgs,
    keyring: bool,
    environment: &Environment,
    io: &mut impl Console,
    api_base: &str,
) -> Result<(), TgsError> {
    if !io.is_interactive() {
        return Err(TgsError::usage(
            "run `tgs setup` in a terminal; for automation use `tgs bot add PROFILE --token-stdin --chat-id ID`",
        ));
    }
    if args.chat_id.is_some() && (args.group || args.qr) {
        return Err(TgsError::usage(
            "--chat-id cannot be combined with --group or --qr",
        ));
    }
    let path = resolve_config_path(args.config.as_deref(), environment)?;
    let initial = Config::load_optional(&path)?;
    let requested = environment.requested_profile(args.profile.as_deref())?;
    let name = initial
        .selected_name(requested)?
        .unwrap_or("default")
        .to_owned();
    let destination_override = if args.group || args.qr {
        None
    } else {
        match args.chat_id.as_deref() {
            Some(value) => Some(value),
            None => environment.get("TGS_CHAT_ID")?,
        }
    };
    if let Some(chat) = destination_override {
        crate::config::validate_chat_id(chat)?;
    }
    let existing = initial.profiles.get(&name);
    let secure = keyring || existing.is_some_and(Profile::uses_keyring);
    write_line(
        io,
        &format!("Set up Telegram notifications for profile `{name}`."),
    )?;

    let token = if let Some(token) = environment.get("TGS_TOKEN")? {
        crate::config::validate_token(token)?;
        let prompt = if secure {
            "Use TGS_TOKEN and save it in the OS keyring? [y/N] "
        } else {
            "Use TGS_TOKEN and save it in the local configuration file? [y/N] "
        };
        if !confirm(io, prompt, false)? {
            return canceled();
        }
        token.to_owned()
    } else if let Some(profile) = existing.filter(|profile| !profile.token.is_empty()) {
        if confirm(io, "Reuse this profile's saved bot token? [Y/n] ", true)? {
            profile.saved_token(&path)?
        } else {
            new_token(io)?
        }
    } else {
        new_token(io)?
    };
    crate::config::validate_token(&token)?;
    let client = TelegramClient::new(api_base, 10)?;
    let identity = client.get_me(&token)?;
    write_line(
        io,
        &format!(
            "Bot: {}",
            crate::telegram::redact(&identity.display_name, &token)
        ),
    )?;

    let chat = if let Some(id) = destination_override {
        client.inspect_chat(&token, id)?
    } else if let Some(id) = existing
        .and_then(|p| p.chat_id.as_deref())
        .filter(|_| !args.group && !args.qr)
    {
        if confirm(io, "Keep the saved destination? [Y/n] ", true)? {
            client.inspect_chat(&token, id)?
        } else {
            choose_destination(&client, &token, identity.username.as_deref(), args, io)?
        }
    } else {
        choose_destination(&client, &token, identity.username.as_deref(), args, io)?
    };

    write_line(
        io,
        &format!("Destination: {} [{}], ID {}", chat.name, chat.kind, chat.id),
    )?;
    if !confirm(io, "Save this bot and destination? [y/N] ", false)? {
        return canceled();
    }
    let select_default = default_for_setup(&initial, &name)
        || confirm(io, "Use this profile by default? [y/N] ", false)?;

    save_profile(
        &path,
        &initial,
        &name,
        &token,
        &chat,
        select_default,
        secure,
    )?;
    let mut send_command = "tgs".to_owned();
    if args.config.is_some() {
        send_command.push_str(" --config PATH");
        write_line(
            io,
            "Replace PATH below with the same configuration path you supplied.",
        )?;
    }
    if !select_default || environment.contains("TGS_PROFILE") {
        send_command.push_str(&format!(" --profile {name}"));
    }
    if environment.contains("TGS_PROFILE") {
        write_line(
            io,
            "TGS_PROFILE is still active; the command below explicitly selects this profile.",
        )?;
    }
    if environment.contains("TGS_CHAT_ID") {
        write_line(
            io,
            "TGS_CHAT_ID is still active and overrides saved destinations; the command below pins the confirmed chat. Remove that environment setting to use saved defaults.",
        )?;
        send_command.push_str(&format!(" --chat-id {}", chat.id));
    }
    if environment.contains("TGS_TOKEN") {
        write_line(
            io,
            "TGS_TOKEN is still active and overrides saved bot tokens, including for other profiles.",
        )?;
    }
    send_command.push_str(" \"Hello\"");
    write_line(
        io,
        &format!("Saved profile `{name}`. Send with: {send_command}"),
    )?;
    if confirm(io, "Send a test notification now? [y/N] ", false)? {
        send_test(&client, &token, &name, &chat)?.write_to(io, OutputMode::Text)?;
    }
    Ok(())
}

fn send_test(
    client: &TelegramClient,
    token: &str,
    profile: &str,
    chat: &BotChat,
) -> Result<SuccessReport, TgsError> {
    let destination = chat.id.to_string();
    let options = SendOptions {
        parse_mode: crate::split::ParseMode::Plain,
        disable_notification: false,
        disable_web_page_preview: true,
        protect_content: false,
        message_thread_id: None,
    };
    let ids = client.send_chunks(
        token,
        &destination,
        &["tgs is ready to send notifications.".to_owned()],
        &options,
    )?;
    Ok(SuccessReport::new(profile, &destination, ids))
}

/// A saved, confirmed destination for an optional setup test. Ordinary profile
/// or environment resolution cannot redirect this test.
pub struct SetupTest {
    profile: String,
    token: String,
    chat: BotChat,
}

impl SetupTest {
    /// Profile just saved by the wizard.
    pub fn profile(&self) -> &str {
        &self.profile
    }

    /// Verified chat to display before sending the test.
    pub fn chat(&self) -> &BotChat {
        &self.chat
    }

    /// Sends the standard test notification with the confirmed bot and chat.
    pub fn send(&self, client: &TelegramClient) -> Result<SuccessReport, TgsError> {
        send_test(client, &self.token, &self.profile, &self.chat)
    }
}

// Only the first profile or the current effective default can be selected
// automatically. Changing an existing route requires explicit consent.
fn default_for_setup(initial: &Config, name: &str) -> bool {
    initial.profiles.is_empty()
        || initial
            .selected_name(None)
            .is_ok_and(|current| current == Some(name))
}

fn save_profile(
    path: &std::path::Path,
    initial: &Config,
    name: &str,
    token: &str,
    chat: &BotChat,
    select_default: bool,
    secure: bool,
) -> Result<(), TgsError> {
    let mut config = initial.clone();
    config.insert_profile(
        name,
        Profile {
            token: token.to_owned(),
            chat_id: Some(chat.id.to_string()),
        },
    );
    if select_default {
        config.default_profile = Some(name.to_owned());
    }
    config.save_change(path, initial, name, secure)
}

fn canceled<T>() -> Result<T, TgsError> {
    Err(TgsError::usage("setup canceled; configuration unchanged"))
}

fn new_token(io: &mut impl Console) -> Result<String, TgsError> {
    write_line(
        io,
        "If you need a bot, open https://t.me/BotFather and send /newbot.\nFollow its prompts, then paste the issued token below. An existing bot token also works.",
    )?;
    io.read_token(false)
}

pub(crate) fn confirm(
    io: &mut impl Console,
    prompt: &str,
    default: bool,
) -> Result<bool, TgsError> {
    loop {
        match io.prompt(prompt)?.trim().to_ascii_lowercase().as_str() {
            "" => return Ok(default),
            "y" | "yes" => return Ok(true),
            "n" | "no" => return Ok(false),
            "q" | "quit" | "cancel" => return Err(TgsError::usage("setup canceled")),
            _ => write_line(io, "Please answer yes or no (or q to cancel).")?,
        }
    }
}

fn choose_destination(
    client: &TelegramClient,
    token: &str,
    username: Option<&str>,
    args: &SetupArgs,
    io: &mut impl Console,
) -> Result<BotChat, TgsError> {
    // Explicit pairing flags remain shortcuts, including --qr for private chat.
    if args.group || args.qr {
        return pair(client, token, username, args.group, args.qr, io);
    }
    write_line(
        io,
        "Where should notifications go?\n  1. My private chat with the bot (default)\n  2. A group\n  3. A channel",
    )?;
    loop {
        match io
            .prompt("Choose 1-3 [1] (q to cancel): ")?
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "" | "1" | "private" => return pair(client, token, username, false, false, io),
            "2" | "group" => return pair(client, token, username, true, false, io),
            "3" | "channel" => {
                write_line(
                    io,
                    "Make this bot a channel administrator with permission to post messages.",
                )?;
                loop {
                    let answer = io.prompt("Channel @username or numeric ID (q to cancel): ")?;
                    let id = answer.trim();
                    if matches!(id.to_ascii_lowercase().as_str(), "q" | "quit" | "cancel") {
                        return canceled();
                    }
                    if crate::config::validate_chat_id(id).is_err() {
                        write_line(
                            io,
                            "Enter a channel @username or a nonzero signed 64-bit ID.",
                        )?;
                        continue;
                    }
                    let chat = client.inspect_chat(token, id)?;
                    if chat.kind != "channel" {
                        return Err(TgsError::usage(
                            "that destination is not a channel; restart setup and choose private chat or group",
                        ));
                    }
                    return Ok(chat);
                }
            }
            "q" | "quit" | "cancel" => return canceled(),
            _ => write_line(
                io,
                "Choose 1 for private chat, 2 for group, or 3 for channel.",
            )?,
        }
    }
}

fn pair(
    client: &TelegramClient,
    token: &str,
    username: Option<&str>,
    group: bool,
    qr: bool,
    io: &mut impl Console,
) -> Result<BotChat, TgsError> {
    let pairing = Pairing::begin(client, token, username, group)?;
    let link = &pairing.link;
    write_line(
        io,
        if group {
            "Open this link and select the group for notifications:"
        } else {
            "Open this link in Telegram and press Start:"
        },
    )?;
    write_line(io, link)?;
    if qr {
        let qr = qrcode::QrCode::new(link.as_bytes())
            .map_err(|_| TgsError::config("cannot render the pairing QR code"))?;
        write_line(
            io,
            &qr.render::<qrcode::render::unicode::Dense1x2>()
                .quiet_zone(true)
                .dark_color(qrcode::render::unicode::Dense1x2::Light)
                .light_color(qrcode::render::unicode::Dense1x2::Dark)
                .build(),
        )?;
    }
    loop {
        let answer = io.prompt("Press Enter after starting the bot in Telegram (q to cancel): ")?;
        if !answer.trim().is_empty() {
            if matches!(answer.trim(), "q" | "quit" | "cancel") {
                return canceled();
            }
            write_line(io, "Press Enter to check Telegram, or q to cancel.")?;
            continue;
        }
        if let Some(chat) = pairing.check(client, token)? {
            return Ok(chat);
        }
        write_line(
            io,
            "The pairing message has not arrived. Use the link above and press Start again. If another application reads this bot's updates, use setup --chat-id ID.",
        )?;
    }
}

struct Pairing {
    username: String,
    challenge: String,
    group: bool,
    link: String,
}

impl Pairing {
    fn begin(
        client: &TelegramClient,
        token: &str,
        username: Option<&str>,
        group: bool,
    ) -> Result<Self, TgsError> {
        client.check_pairing(token)?;
        let username = username.ok_or_else(|| {
            TgsError::telegram("bot has no username for pairing; use `tgs setup --chat-id ID`")
        })?;
        let mut random = [0_u8; 16];
        getrandom::fill(&mut random)
            .map_err(|_| TgsError::config("cannot generate a secure pairing code"))?;
        let challenge = encode_pairing_challenge(&random)?;
        let parameter = if group { "startgroup" } else { "start" };
        let link = format!("https://t.me/{username}?{parameter}={challenge}");
        Ok(Self {
            username: username.to_owned(),
            challenge,
            group,
            link,
        })
    }

    fn check(&self, client: &TelegramClient, token: &str) -> Result<Option<BotChat>, TgsError> {
        client.find_pairing(token, &self.challenge, &self.username, self.group)
    }
}

fn encode_pairing_challenge(random: &[u8; 16]) -> Result<String, TgsError> {
    let mut challenge = String::with_capacity(32);
    for byte in random {
        write!(&mut challenge, "{byte:02x}")
            .map_err(|_| TgsError::config("cannot encode pairing code"))?;
    }
    Ok(challenge)
}

/// How a new profile's destination should be verified before saving it.
pub enum DestinationChoice<'a> {
    /// Pair by starting the bot in a private chat.
    Private,
    /// Pair by adding the bot to a group.
    Group,
    /// Inspect a supplied numeric ID or channel username directly.
    Chat(&'a str),
}

enum DestinationStep {
    Pairing(Pairing),
    Confirm(BotChat),
}

/// A saved profile opened for editing. All edits, including removal, are
/// conditional on the configuration still matching this snapshot.
pub struct ProfileEdit {
    path: std::path::PathBuf,
    initial: Config,
    name: String,
}

impl ProfileEdit {
    /// Open a local profile without resolving any environment overrides.
    pub fn load(environment: &Environment, name: &str) -> Result<Self, TgsError> {
        crate::config::validate_profile_name(name)?;
        let path = resolve_config_path(None, environment)?;
        let initial = Config::load(&path)?;
        if !initial.profiles.contains_key(name) {
            return Err(TgsError::config("profile no longer exists"));
        }
        Ok(Self {
            path,
            initial,
            name: name.into(),
        })
    }

    /// The saved destination, if configured.
    pub fn chat_id(&self) -> Option<&str> {
        self.initial.profiles.get(&self.name)?.chat_id.as_deref()
    }

    /// A protected profile always stays protected.
    pub fn uses_keyring(&self) -> bool {
        self.initial
            .profiles
            .get(&self.name)
            .is_some_and(Profile::uses_keyring)
    }

    /// Verify a replacement or reuse the saved token if the field is empty.
    /// The caller still has to confirm and save the resulting destination.
    pub fn verify(
        &self,
        replacement: String,
        choice: DestinationChoice<'_>,
        client: &TelegramClient,
    ) -> Result<NewProfile, TgsError> {
        if Config::load(&self.path)? != self.initial {
            return Err(TgsError::config(
                "configuration changed; reopen the profile",
            ));
        }
        let token = if replacement.is_empty() {
            self.initial
                .profiles
                .get(&self.name)
                .ok_or_else(|| TgsError::config("profile no longer exists"))?
                .saved_token(&self.path)?
        } else {
            replacement
        };
        NewProfile::verify(
            self.path.clone(),
            self.initial.clone(),
            self.name.clone(),
            token,
            choice,
            client,
        )
    }

    /// The new default name and saved destination, if removal would select a
    /// different profile. Uses the same snapshot as the conditional removal.
    pub fn replacement_default(&self) -> Option<(&str, Option<&str>)> {
        let name = self.initial.replacement_default(&self.name)?;
        Some((name, self.initial.profiles.get(name)?.chat_id.as_deref()))
    }

    /// Remove only the local profile after explicit confirmation.
    pub fn remove(&self) -> Result<(), TgsError> {
        crate::config::remove_from_snapshot(&self.path, &self.initial, &self.name)
    }
}

/// A verified bot and an unsaved profile. Dropping it cancels setup. The token
/// and initial configuration stay private throughout pairing and confirmation.
pub struct NewProfile {
    path: std::path::PathBuf,
    initial: Config,
    name: String,
    token: String,
    bot_name: String,
    step: DestinationStep,
    secure: bool,
}

impl NewProfile {
    /// Checks local inputs, verifies the bot and starts destination discovery.
    /// Existing profile names are rejected before contacting Telegram.
    pub fn begin(
        environment: &Environment,
        name: String,
        token: String,
        choice: DestinationChoice<'_>,
        client: &TelegramClient,
    ) -> Result<Self, TgsError> {
        crate::config::validate_profile_name(&name)?;
        let path = resolve_config_path(None, environment)?;
        let initial = Config::load_optional(&path)?;
        if initial.profiles.contains_key(&name) {
            return Err(TgsError::usage(
                "choose a new profile name; this one already exists",
            ));
        }
        Self::verify(path, initial, name, token, choice, client)
    }

    fn verify(
        path: std::path::PathBuf,
        initial: Config,
        name: String,
        token: String,
        choice: DestinationChoice<'_>,
        client: &TelegramClient,
    ) -> Result<Self, TgsError> {
        crate::config::validate_token(&token)?;
        if let DestinationChoice::Chat(id) = choice {
            crate::config::validate_chat_id(id)?;
        }
        let identity = client.get_me(&token)?;
        let step = match choice {
            DestinationChoice::Chat(id) => {
                DestinationStep::Confirm(client.inspect_chat(&token, id)?)
            }
            DestinationChoice::Private | DestinationChoice::Group => {
                DestinationStep::Pairing(Pairing::begin(
                    client,
                    &token,
                    identity.username.as_deref(),
                    matches!(choice, DestinationChoice::Group),
                )?)
            }
        };
        Ok(Self {
            path,
            initial,
            name,
            token,
            bot_name: identity.display_name,
            step,
            secure: false,
        })
    }

    /// Store the token in the OS keyring on confirmation.
    pub fn with_keyring(mut self, enabled: bool) -> Self {
        self.secure = enabled;
        self
    }

    /// Verified display name of the bot being connected.
    pub fn bot_name(&self) -> &str {
        &self.bot_name
    }

    /// Link to open in Telegram while pairing is in progress.
    pub fn pairing_link(&self) -> Option<&str> {
        match &self.step {
            DestinationStep::Pairing(pairing) => Some(&pairing.link),
            DestinationStep::Confirm(_) => None,
        }
    }

    /// Checks once for the expected Start message. The same link remains usable
    /// if the message has not arrived yet.
    pub fn check_pairing(&mut self, client: &TelegramClient) -> Result<(), TgsError> {
        if let DestinationStep::Pairing(pairing) = &self.step
            && let Some(chat) = pairing.check(client, &self.token)?
        {
            self.step = DestinationStep::Confirm(chat);
        }
        Ok(())
    }

    /// Chat to show for confirmation once discovery succeeds.
    pub fn destination(&self) -> Option<&BotChat> {
        match &self.step {
            DestinationStep::Pairing(_) => None,
            DestinationStep::Confirm(chat) => Some(chat),
        }
    }

    /// Saves the confirmed numeric destination using the original snapshot.
    /// The first profile becomes the default. Returns the new profile's name.
    pub fn save(&self) -> Result<String, TgsError> {
        self.persist()?;
        Ok(self.name.clone())
    }

    /// Saves the profile, then returns the destination for an explicit test.
    pub fn save_for_test(&self) -> Result<SetupTest, TgsError> {
        let chat = self.persist()?;
        Ok(SetupTest {
            profile: self.name.clone(),
            token: self.token.clone(),
            chat: chat.clone(),
        })
    }

    fn persist(&self) -> Result<&BotChat, TgsError> {
        let chat = self
            .destination()
            .ok_or_else(|| TgsError::usage("complete Telegram pairing first"))?;
        save_profile(
            &self.path,
            &self.initial,
            &self.name,
            &self.token,
            chat,
            default_for_setup(&self.initial, &self.name),
            self.secure,
        )?;
        Ok(chat)
    }
}

/// Checks the resolved token and destination without sending or changing Telegram state.
/// A successful result proves API access, not that every send option is permitted.
pub fn status(
    args: &StatusArgs,
    environment: &Environment,
    io: &mut impl Console,
    api_base: &str,
) -> Result<(), TgsError> {
    let send = SendArgs {
        profile: args.profile.clone(),
        config: args.config.clone(),
        ..SendArgs::default()
    };
    let credentials = crate::resolve_credentials(&send, environment)?;
    let client = TelegramClient::new(api_base, 10)?;
    let identity = client.get_me(&credentials.token)?;
    let chat = client.inspect_chat(&credentials.token, &credentials.destination)?;
    let webhook = client.has_webhook(&credentials.token)?;
    #[derive(Serialize)]
    struct StatusReport<'a> {
        schema_version: u8,
        status: &'static str,
        profile: &'a str,
        bot_id: i64,
        bot_name: String,
        destination: &'a str,
        destination_name: &'a str,
        webhook_active: bool,
        delivery_tested: bool,
        sources: &'a crate::CredentialSources,
    }
    let report = StatusReport {
        schema_version: 1,
        status: "ok",
        profile: &credentials.profile,
        bot_id: identity.id,
        bot_name: crate::telegram::redact(&identity.display_name, &credentials.token),
        destination: &credentials.destination,
        destination_name: &chat.name,
        webhook_active: webhook,
        delivery_tested: false,
        sources: &credentials.sources,
    };
    match args.output {
        OutputMode::Json => write_line(
            io,
            &serde_json::to_string(&report)
                .map_err(|_| TgsError::config("cannot encode status report"))?,
        ),
        _ => write_line(
            io,
            &format!(
                "Profile: {} [{}]\nBot: {}\nDestination: {} ({}) [{}]\nToken: valid [{}]\nConfiguration source: {}\nDestination: accessible\nWebhook: {}\nNo message sent; delivery permissions have not been tested.",
                report.profile,
                report.sources.profile,
                report.bot_name,
                report.destination_name,
                report.destination,
                report.sources.destination,
                report.sources.token,
                report.sources.config,
                if webhook {
                    "active (sending still works)"
                } else {
                    "none"
                }
            ),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::encode_pairing_challenge;

    #[test]
    fn pairing_challenge_encoding_preserves_all_bytes_and_leading_zeroes() {
        let bytes = [
            0x00, 0x01, 0x0f, 0x10, 0x1f, 0x20, 0x7f, 0x80, 0x8f, 0x90, 0x9f, 0xa0, 0xef, 0xf0,
            0xfe, 0xff,
        ];
        assert_eq!(
            encode_pairing_challenge(&bytes).expect("encode challenge"),
            "00010f101f207f808f909fa0eff0feff"
        );
        assert_eq!(
            encode_pairing_challenge(&[0; 16]).expect("encode zero bytes"),
            "0".repeat(32)
        );
        assert_eq!(
            encode_pairing_challenge(&[0xff; 16]).expect("encode maximum bytes"),
            "f".repeat(32)
        );
    }
}
