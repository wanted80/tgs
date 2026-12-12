#![doc = "Library behavior for the `tgs` Telegram notification CLI."]
#![forbid(unsafe_code)]
#![cfg_attr(test, allow(clippy::expect_used, clippy::panic))]

/// Testable command workflows and process I/O interfaces.
pub mod app;
/// Friendly local bot-profile operations.
pub mod bot;
/// Command-line argument models and parsing.
pub mod cli;
/// Versioned profile configuration and secure persistence.
pub mod config;
/// Stable error categories and failure reports.
pub mod error;
pub mod guided;
mod help;
/// Bounded message, token, and configuration input.
pub mod input;
/// Successful delivery output models.
pub mod output;
/// Guided setup, pairing, and diagnostic status.
pub mod setup;
/// Telegram-aware message validation and splitting.
pub mod split;
/// Blocking Telegram Bot API transport.
pub mod telegram;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fmt;

use cli::SendArgs;
use config::Config;
use error::TgsError;
use output::SuccessReport;
use telegram::{SendOptions, TelegramClient};

/// Captured environment values used for deterministic precedence resolution.
#[derive(Clone, Default)]
pub struct Environment {
    values: BTreeMap<String, OsString>,
}

impl Environment {
    /// Captures the supported values from the current process environment.
    ///
    /// Values retain their native encoding. A selected non-Unicode value is an
    /// error, never an absent setting that could select different credentials.
    /// Values are intentionally omitted from this type's debug output.
    pub fn capture() -> Self {
        const SUPPORTED_KEYS: [&str; 9] = [
            "APPDATA",
            "HOME",
            "TGS_CHAT_ID",
            "TGS_CONFIG",
            "TGS_DEVICE",
            "TGS_PROFILE",
            "TGS_SOURCE",
            "TGS_TOKEN",
            "XDG_CONFIG_HOME",
        ];
        Self::from_os_values(
            SUPPORTED_KEYS
                .into_iter()
                .filter_map(|key| std::env::var_os(key).map(|value| (key.to_owned(), value))),
        )
    }

    /// Builds an environment from explicit values for deterministic resolution.
    ///
    /// Values are never included in this type's debug output because they may
    /// contain a Telegram token or another secret.
    pub fn from_values(values: impl IntoIterator<Item = (String, String)>) -> Self {
        Self::from_os_values(values.into_iter().map(|(key, value)| (key, value.into())))
    }

    /// Builds an environment without losing malformed native strings.
    pub fn from_os_values(values: impl IntoIterator<Item = (String, OsString)>) -> Self {
        Self {
            values: values.into_iter().collect(),
        }
    }

    /// Returns a captured value, rejecting invalid Unicode without echoing it.
    /// Only selected settings should be read, so explicit overrides still win.
    pub fn get(&self, key: &'static str) -> Result<Option<&str>, TgsError> {
        self.values
            .get(key)
            .map(|value| {
                value
                    .to_str()
                    .ok_or_else(|| TgsError::config(format!("{key} must contain valid Unicode")))
            })
            .transpose()
    }

    // Commands selecting an existing profile share the same optional override.
    pub(crate) fn requested_profile<'a>(
        &'a self,
        explicit: Option<&'a str>,
    ) -> Result<Option<&'a str>, TgsError> {
        match explicit {
            Some(name) => Ok(Some(name)),
            None => self.get("TGS_PROFILE"),
        }
    }

    // Presence checks can warn about unused overrides without decoding or
    // exposing their values (explicit options may safely override invalid text).
    pub(crate) fn contains(&self, key: &str) -> bool {
        self.values.contains_key(key)
    }
}

impl fmt::Debug for Environment {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Environment")
            .field("captured_value_count", &self.values.len())
            .finish()
    }
}

/// Resolves configuration and sends a validated message.
pub fn send_message(
    args: &SendArgs,
    message: &str,
    environment: &Environment,
) -> Result<SuccessReport, TgsError> {
    send_message_with_base(args, message, environment, telegram::API_BASE)
}

/// Endpoint-injectable send path used by offline integration tests.
pub fn send_message_with_base(
    args: &SendArgs,
    message: &str,
    environment: &Environment,
    api_base: &str,
) -> Result<SuccessReport, TgsError> {
    send_with_base(args, message, None, environment, api_base)
}

fn send_with_base(
    args: &SendArgs,
    message: &str,
    attachment: Option<&std::path::Path>,
    environment: &Environment,
    api_base: &str,
) -> Result<SuccessReport, TgsError> {
    if attachment.is_none() || !message.is_empty() {
        split::validate_text(message)?;
    }
    telegram::validate_timeout(args.timeout)?;
    if args.max_chunks == 0 {
        return Err(TgsError::usage("--max-chunks must be greater than zero"));
    }
    if args.topic.is_some_and(|topic| topic <= 0) {
        return Err(TgsError::usage("--topic must be greater than zero"));
    }
    if let Some(profile) = args.profile.as_deref() {
        config::validate_profile_name(profile)?;
    }
    if let Some(chat_id) = args.chat_id.as_deref() {
        config::validate_chat_id(chat_id)?;
    }

    let credentials = resolve_credentials(args, environment)?;
    let label = resolve_label(args, environment)?;
    let client = TelegramClient::new(api_base, args.timeout)?;
    deliver_message(
        args,
        message,
        attachment,
        &credentials,
        label.as_ref(),
        &client,
    )
}

// The menu keeps this snapshot from the destination preview through delivery.
fn deliver_message(
    args: &SendArgs,
    message: &str,
    attachment: Option<&std::path::Path>,
    credentials: &Credentials,
    label: Option<&MessageLabel>,
    client: &TelegramClient,
) -> Result<SuccessReport, TgsError> {
    let options = SendOptions {
        parse_mode: args.parse_mode,
        disable_notification: args.silent,
        disable_web_page_preview: args.no_preview,
        protect_content: args.protect,
        message_thread_id: args.topic,
    };
    let prepare = |limit| match label {
        Some(label) => label.prepare_message(message, args.parse_mode, limit),
        None => split::prepare_message(message, args.parse_mode, limit),
    };
    let message_ids = if let Some(path) = attachment {
        if args.parse_mode != split::ParseMode::Plain {
            return Err(TgsError::usage("attachments require plain text"));
        }
        let caption = if message.is_empty() {
            String::new()
        } else {
            prepare(1)?
                .pop()
                .ok_or_else(|| TgsError::usage("missing caption"))?
        };
        if caption.chars().count() > 1024 {
            return Err(TgsError::usage(
                "caption exceeds 1024 characters including the label",
            ));
        }
        let document = input::Document::read(path)?;
        vec![client.send_document(
            &credentials.token,
            &credentials.destination,
            &document,
            &caption,
            &options,
        )?]
    } else {
        client.send_chunks(
            &credentials.token,
            &credentials.destination,
            &prepare(args.max_chunks)?,
            &options,
        )?
    };

    Ok(SuccessReport::new(
        &credentials.profile,
        &credentials.destination,
        message_ids,
    ))
}

// Secret-bearing resolved state deliberately implements neither Debug nor Serialize.
pub(crate) struct Credentials {
    pub(crate) profile: String,
    pub(crate) token: String,
    pub(crate) destination: String,
    pub(crate) sources: CredentialSources,
}

// Contains only fixed labels, never values from the environment or configuration.
#[derive(serde::Serialize)]
pub(crate) struct CredentialSources {
    pub(crate) config: &'static str,
    pub(crate) profile: &'static str,
    pub(crate) token: &'static str,
    pub(crate) destination: &'static str,
}

pub(crate) fn resolve_credentials(
    args: &SendArgs,
    environment: &Environment,
) -> Result<Credentials, TgsError> {
    match connection_state(args, environment)? {
        ConnectionState::Ready(credentials) => Ok(credentials),
        ConnectionState::NeedsSetup(reason) => {
            Err(TgsError::config(format!("{reason}; run `tgs setup`")))
        }
    }
}

enum ConnectionState {
    Ready(Credentials),
    NeedsSetup(&'static str),
}

fn connection_state(
    args: &SendArgs,
    environment: &Environment,
) -> Result<ConnectionState, TgsError> {
    let env_token = environment.get("TGS_TOKEN")?;
    let destination_override = match args.chat_id.as_deref() {
        Some(value) => Some(value),
        None => environment.get("TGS_CHAT_ID")?,
    };
    let requested = environment.requested_profile(args.profile.as_deref())?;
    let location = config::config_location(args.config.as_deref(), environment)?;
    let (config, config_source) = match &location {
        Some((path, source)) => (Config::load_optional(path)?, *source),
        None if env_token.is_some() && destination_override.is_some() => {
            (Config::default(), "none (environment-only)")
        }
        None => return Err(config::missing_config_root()),
    };
    let Some(name) = config
        .selected_name(requested)?
        .or_else(|| env_token.map(|_| "default"))
    else {
        return Ok(ConnectionState::NeedsSetup("no bot configured"));
    };
    let profile = config.profiles.get(name);
    let token = match (env_token, profile, &location) {
        (Some(value), _, _) => value.to_owned(),
        (None, Some(profile), Some((path, _))) => profile.saved_token(path)?,
        _ => String::new(),
    };
    if token.is_empty() {
        return Ok(ConnectionState::NeedsSetup("selected profile has no token"));
    }
    config::validate_token(&token)
        .map_err(|_| TgsError::config("resolved Telegram token has an invalid format"))?;
    let Some(destination) = destination_override
        .or_else(|| profile.and_then(|p| p.chat_id.as_deref()))
        .filter(|value| !value.is_empty())
    else {
        return Ok(ConnectionState::NeedsSetup(
            "selected profile has no destination",
        ));
    };
    config::validate_chat_id(destination)
        .map_err(|_| TgsError::config("resolved chat ID has an invalid format"))?;
    Ok(ConnectionState::Ready(Credentials {
        profile: name.to_owned(),
        token,
        destination: destination.to_owned(),
        sources: CredentialSources {
            config: config_source,
            profile: if args.profile.is_some() {
                "explicit profile"
            } else if requested.is_some() {
                "TGS_PROFILE"
            } else if config.default_profile.is_some() {
                "configured default"
            } else if config.profiles.len() == 1 {
                "only configured profile"
            } else {
                "environment-only default"
            },
            token: if env_token.is_some() {
                "TGS_TOKEN"
            } else if profile.is_some_and(config::Profile::uses_keyring) {
                "OS keyring"
            } else {
                "saved profile"
            },
            destination: if args.chat_id.is_some() {
                "--chat-id"
            } else if destination_override.is_some() {
                "TGS_CHAT_ID"
            } else {
                "saved profile"
            },
        },
    }))
}

#[derive(Debug, Eq, PartialEq)]
struct MessageLabel {
    source: String,
    device: String,
}

impl MessageLabel {
    fn prepare_message(
        &self,
        message: &str,
        mode: split::ParseMode,
        max_chunks: usize,
    ) -> Result<Vec<String>, TgsError> {
        let header = if mode == split::ParseMode::Plain {
            format!(
                "[{} · {}]",
                escape_plain_label(&self.source),
                escape_plain_label(&self.device)
            )
        } else {
            format!("[{} · {}]", self.source, self.device)
        };
        split::prepare_labeled_message(message, &header, mode, max_chunks)
    }
}

fn resolve_label(
    args: &SendArgs,
    environment: &Environment,
) -> Result<Option<MessageLabel>, TgsError> {
    let detected =
        if args.no_label || args.device.is_some() || environment.get("TGS_DEVICE")?.is_some() {
            None
        } else {
            hostname::get().ok()
        };
    resolve_label_with_hostname(args, environment, detected)
}

fn resolve_label_with_hostname(
    args: &SendArgs,
    environment: &Environment,
    detected_hostname: Option<OsString>,
) -> Result<Option<MessageLabel>, TgsError> {
    if args.no_label {
        if args.label_source.is_some() || args.device.is_some() {
            return Err(TgsError::usage(
                "--no-label cannot be combined with --source or --device",
            ));
        }
        return Ok(None);
    }

    let source = match args.label_source.as_deref() {
        Some(value) => value,
        None => environment.get("TGS_SOURCE")?.unwrap_or("tgs"),
    };
    validate_identity(source, 64, "source")?;

    let explicit_device = match args.device.as_deref() {
        Some(value) => Some(value),
        None => environment.get("TGS_DEVICE")?,
    };
    let device = if let Some(value) = explicit_device {
        validate_identity(value, 255, "device")?;
        value.to_owned()
    } else {
        detected_hostname
            .and_then(|value| value.into_string().ok())
            .filter(|value| validate_identity(value, 255, "device").is_ok())
            .unwrap_or_else(|| "unknown-device".to_owned())
    };

    Ok(Some(MessageLabel {
        source: source.to_owned(),
        device,
    }))
}

pub(crate) fn validate_identity(value: &str, maximum: usize, name: &str) -> Result<(), TgsError> {
    let length = value.chars().count();
    if length == 0 || length > maximum {
        return Err(TgsError::usage(format!(
            "{name} must contain between 1 and {maximum} Unicode characters"
        )));
    }
    if value.trim() != value {
        return Err(TgsError::usage(format!(
            "{name} must not have leading or trailing whitespace"
        )));
    }
    if value.chars().any(char::is_control) {
        return Err(TgsError::usage(format!(
            "{name} must not contain control characters"
        )));
    }
    Ok(())
}

fn escape_plain_label(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('[', "\\[")
        .replace(']', "\\]")
}

fn escape_html(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn escape_markdown_v2(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for character in value.chars() {
        if matches!(
            character,
            '_' | '*'
                | '['
                | ']'
                | '('
                | ')'
                | '~'
                | '`'
                | '>'
                | '#'
                | '+'
                | '-'
                | '='
                | '|'
                | '{'
                | '}'
                | '.'
                | '!'
                | '\\'
        ) {
            escaped.push('\\');
        }
        escaped.push(character);
    }
    escaped
}

#[cfg(test)]
mod tests {
    use super::*;

    fn environment(values: &[(&str, &str)]) -> Environment {
        Environment::from_values(
            values
                .iter()
                .map(|(key, value)| ((*key).to_owned(), (*value).to_owned())),
        )
    }

    #[test]
    fn label_precedence_is_cli_then_environment_then_defaults() {
        let args = SendArgs {
            label_source: Some("cli".to_owned()),
            device: Some("cli-device".to_owned()),
            ..SendArgs::default()
        };
        let env = environment(&[("TGS_SOURCE", "env"), ("TGS_DEVICE", "env-device")]);
        let label = resolve_label_with_hostname(&args, &env, Some(OsString::from("host")))
            .expect("label")
            .expect("enabled");
        assert_eq!(label.source, "cli");
        assert_eq!(label.device, "cli-device");

        let label =
            resolve_label_with_hostname(&SendArgs::default(), &env, Some(OsString::from("host")))
                .expect("label")
                .expect("enabled");
        assert_eq!(label.source, "env");
        assert_eq!(label.device, "env-device");

        let label = resolve_label_with_hostname(
            &SendArgs::default(),
            &Environment::default(),
            Some(OsString::from("host")),
        )
        .expect("label")
        .expect("enabled");
        assert_eq!(label.source, "tgs");
        assert_eq!(label.device, "host");
    }

    #[test]
    fn invalid_hostname_falls_back_without_failing() {
        for hostname in [
            None,
            Some(OsString::from("")),
            Some(OsString::from(" bad ")),
        ] {
            let label = resolve_label_with_hostname(
                &SendArgs::default(),
                &Environment::default(),
                hostname,
            )
            .expect("fallback")
            .expect("enabled");
            assert_eq!(label.device, "unknown-device");
        }
    }

    #[cfg(unix)]
    #[test]
    fn non_unicode_hostname_falls_back_without_failing() {
        use std::os::unix::ffi::OsStringExt;

        let label = resolve_label_with_hostname(
            &SendArgs::default(),
            &Environment::default(),
            Some(OsString::from_vec(vec![0xff])),
        )
        .expect("fallback")
        .expect("enabled");
        assert_eq!(label.device, "unknown-device");
    }

    #[test]
    fn validates_unicode_boundaries_whitespace_and_controls() {
        assert!(validate_identity(&"é".repeat(64), 64, "source").is_ok());
        assert!(validate_identity(&"é".repeat(65), 64, "source").is_err());
        assert!(validate_identity(&"界".repeat(255), 255, "device").is_ok());
        assert!(validate_identity(&"界".repeat(256), 255, "device").is_err());
        for invalid in ["", " leading", "trailing ", "line\nbreak", "nul\0byte"] {
            assert!(validate_identity(invalid, 255, "device").is_err());
        }
    }

    #[test]
    fn no_label_ignores_environment_identity_values() {
        let args = SendArgs {
            no_label: true,
            ..SendArgs::default()
        };
        let env = environment(&[("TGS_SOURCE", " bad "), ("TGS_DEVICE", "bad\nname")]);
        assert_eq!(
            resolve_label_with_hostname(&args, &env, None).expect("disabled"),
            None
        );
    }

    #[test]
    fn escapes_markup_like_label_values_for_each_mode() {
        let label = MessageLabel {
            source: "a<&[b]".to_owned(),
            device: "host_*.example".to_owned(),
        };
        assert_eq!(
            label
                .prepare_message("x", split::ParseMode::Plain, 1)
                .expect("message"),
            ["[a<&\\[b\\] · host_*.example]\nx"]
        );
        assert_eq!(
            label
                .prepare_message("x", split::ParseMode::Html, 1)
                .expect("message"),
            ["[a&lt;&amp;[b] · host_*.example]\nx"]
        );
        assert_eq!(
            label
                .prepare_message("x", split::ParseMode::MarkdownV2, 1)
                .expect("message"),
            ["\\[a<&\\[b\\] · host\\_\\*\\.example\\]\nx"]
        );
    }

    #[test]
    fn environment_debug_output_never_contains_values() {
        let secret = "000000:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let environment = Environment::from_values([
            ("TGS_TOKEN".to_owned(), secret.to_owned()),
            ("TGS_PROFILE".to_owned(), "private-profile".to_owned()),
        ]);
        let output = format!("{environment:?}");
        assert!(output.contains("captured_value_count: 2"));
        assert!(!output.contains("TGS_TOKEN"));
        assert!(!output.contains(secret));
        assert!(!output.contains("private-profile"));
    }
}
