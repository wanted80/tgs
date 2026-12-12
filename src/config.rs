use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

mod credentials;
mod storage;

use serde::{Deserialize, Serialize};

use crate::{Environment, error::TgsError};

const CONFIG_VERSION: u8 = 1;
/// Schema-versioned local configuration.
#[derive(Clone, Deserialize, Serialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Configuration schema version.
    pub version: u8,
    /// Default profile used when no override is supplied.
    pub default_profile: Option<String>,
    /// Named token and destination profiles.
    #[serde(deserialize_with = "unique_profiles")]
    pub profiles: BTreeMap<String, Profile>,
}

fn unique_profiles<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<String, Profile>, D::Error> {
    struct Profiles;
    impl<'de> serde::de::Visitor<'de> for Profiles {
        type Value = BTreeMap<String, Profile>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a map of unique profile names")
        }

        fn visit_map<A: serde::de::MapAccess<'de>>(
            self,
            mut map: A,
        ) -> Result<Self::Value, A::Error> {
            let mut profiles = BTreeMap::new();
            while let Some((name, profile)) = map.next_entry()? {
                if profiles.insert(name, profile).is_some() {
                    return Err(serde::de::Error::custom("duplicate profile name"));
                }
            }
            Ok(profiles)
        }
    }
    deserializer.deserialize_map(Profiles)
}

impl Default for Config {
    fn default() -> Self {
        Self {
            version: CONFIG_VERSION,
            default_profile: None,
            profiles: BTreeMap::new(),
        }
    }
}

/// Secret-bearing Telegram token and optional default destination.
#[derive(Clone, Default, Deserialize, Serialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    /// Telegram bot token or opaque keyring reference. Never display this value.
    pub token: String,
    /// Optional default chat, group, or channel destination.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chat_id: Option<String>,
}

/// Non-secret profile metadata returned by configuration queries.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProfileInfo {
    /// Local profile name.
    pub name: String,
    /// Whether this profile is selected by default.
    pub is_default: bool,
    /// Optional configured Telegram destination.
    pub chat_id: Option<String>,
    /// Whether a token is configured, without exposing its value.
    pub token_is_set: bool,
}

impl Config {
    /// Resolves an explicit name, configured default, or the only profile.
    /// An empty configuration has no selection; multiple profiles require a choice.
    pub fn selected_name<'a>(
        &'a self,
        requested: Option<&'a str>,
    ) -> Result<Option<&'a str>, TgsError> {
        if let Some(name) = requested.or(self.default_profile.as_deref()) {
            validate_profile_name(name)?;
            return Ok(Some(name));
        }
        match self.profiles.len() {
            0 => Ok(None),
            1 => Ok(self.profiles.keys().next().map(String::as_str)),
            _ => Err(TgsError::config(
                "multiple profiles configured; select one with --profile or `tgs bot use`",
            )),
        }
    }

    // A formerly ambiguous selection can also become a sole implicit default.
    pub(crate) fn replacement_default(&self, removed: &str) -> Option<&str> {
        if self.default_profile.as_deref() == Some(removed)
            || (self.default_profile.is_none() && self.profiles.len() == 2)
        {
            self.profiles
                .keys()
                .find(|name| name.as_str() != removed)
                .map(String::as_str)
        } else {
            None
        }
    }

    // Make a single implicit selection explicit before inserting a second profile.
    // Preserve intentionally ambiguous configurations until the user chooses.
    pub(crate) fn insert_profile(&mut self, name: &str, profile: Profile) {
        if self.default_profile.is_none() {
            self.default_profile = match self.profiles.len() {
                0 => Some(name.to_owned()),
                1 => self.profiles.keys().next().cloned(),
                _ => None,
            };
        }
        self.profiles.insert(name.to_owned(), profile);
    }

    fn validate_contents(&self) -> Result<(), TgsError> {
        if self.version != CONFIG_VERSION {
            return Err(TgsError::config(format!(
                "unsupported configuration version {}; expected {CONFIG_VERSION}",
                self.version
            )));
        }
        if let Some(default) = self.default_profile.as_deref() {
            validate_profile_name(default).map_err(|_| {
                TgsError::config("configuration contains an invalid default profile name")
            })?;
            if !self.profiles.contains_key(default) {
                return Err(TgsError::config(
                    "configured default profile does not exist",
                ));
            }
        }
        for (name, profile) in &self.profiles {
            validate_profile_name(name)
                .map_err(|_| TgsError::config("configuration contains an invalid profile name"))?;
            if !profile.token.is_empty() && !profile.uses_keyring() {
                validate_token(&profile.token).map_err(|_| {
                    TgsError::config(format!(
                        "profile `{name}` contains an invalid Telegram token"
                    ))
                })?;
            }
            if let Some(chat_id) = profile.chat_id.as_deref() {
                validate_chat_id(chat_id).map_err(|_| {
                    TgsError::config(format!("profile `{name}` contains an invalid chat ID"))
                })?;
            }
        }
        Ok(())
    }
}

impl fmt::Debug for Config {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Config")
            .field("version", &self.version)
            .field("default_profile_is_set", &self.default_profile.is_some())
            .field("profile_count", &self.profiles.len())
            .finish()
    }
}

impl fmt::Debug for Profile {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let token = if self.token.is_empty() {
            "<not set>"
        } else {
            "<redacted>"
        };
        formatter
            .debug_struct("Profile")
            .field("token", &token)
            .field("chat_id_is_set", &self.chat_id.is_some())
            .finish()
    }
}

/// Validates a local profile name without filesystem side effects.
pub fn validate_profile_name(name: &str) -> Result<(), TgsError> {
    if name.is_empty()
        || name.len() > 64
        || !name
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || "._-".contains(character))
    {
        return Err(TgsError::usage(
            "profile names must be 1-64 ASCII letters, digits, dots, underscores, or hyphens",
        ));
    }
    Ok(())
}

/// Validates a Telegram bot token without including it in any error.
pub fn validate_token(token: &str) -> Result<(), TgsError> {
    let Some((bot_id, secret)) = token.split_once(':') else {
        return Err(TgsError::usage("invalid Telegram bot token format"));
    };
    if token.len() > crate::input::MAX_TOKEN_BYTES
        || bot_id.len() < 6
        || !bot_id.bytes().all(|byte| byte.is_ascii_digit())
        || secret.len() < 20
        || !secret
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    {
        return Err(TgsError::usage("invalid Telegram bot token format"));
    }
    Ok(())
}

/// Validates a nonzero numeric chat ID or an `@username` destination.
pub fn validate_chat_id(chat_id: &str) -> Result<(), TgsError> {
    let numeric_value = chat_id.strip_prefix('-').unwrap_or(chat_id);
    let numeric = !numeric_value.is_empty()
        && numeric_value.bytes().all(|byte| byte.is_ascii_digit())
        && chat_id.parse::<i64>().is_ok_and(|value| value != 0);
    let username = chat_id.strip_prefix('@').is_some_and(|value| {
        (5..=32).contains(&value.len())
            && value
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    });
    if !numeric && !username {
        return Err(TgsError::usage(
            "chat ID must be a nonzero signed 64-bit number or an @username of 5-32 ASCII characters",
        ));
    }
    Ok(())
}

/// Creates an empty named profile, preserving the existing default.
pub fn init_profile(path: &Path, profile: &str) -> Result<(), TgsError> {
    validate_profile_name(profile)?;
    let mut config = Config::load_optional(path)?;
    let initial = config.clone();
    if config.profiles.contains_key(profile) {
        return Err(TgsError::usage(format!(
            "profile `{profile}` already exists"
        )));
    }
    config.insert_profile(profile, Profile::default());
    config.save_if_unchanged(path, &initial)
}

/// Updates a profile token, destination, or both.
pub fn set_profile(
    path: &Path,
    profile: &str,
    chat_id: Option<&str>,
    token: Option<&str>,
) -> Result<(), TgsError> {
    validate_profile_name(profile)?;
    if chat_id.is_none() && token.is_none() {
        return Err(TgsError::usage(
            "profile update requires a token, a chat ID, or both",
        ));
    }
    if let Some(value) = chat_id {
        validate_chat_id(value)?;
    }
    if let Some(value) = token {
        validate_token(value)?;
    }

    let mut config = Config::load_optional(path)?;
    let initial = config.clone();
    let mut entry = config.profiles.get(profile).cloned().unwrap_or_default();
    if let Some(value) = token {
        entry.token = value.to_owned();
    }
    if let Some(value) = chat_id {
        entry.chat_id = Some(value.to_owned());
    }
    config.insert_profile(profile, entry);
    config.save_change(path, &initial, profile, false)
}

/// Lists saved profiles visible to this environment. An environment-only
/// installation can send without a platform configuration directory.
pub fn profiles_for_environment(
    environment: &Environment,
) -> Result<Vec<(String, bool)>, TgsError> {
    match config_location(None, environment)? {
        Some((path, _)) => list_profiles(&path),
        None => Ok(Vec::new()),
    }
}

/// Lists configured profiles in deterministic name order.
pub fn list_profiles(path: &Path) -> Result<Vec<(String, bool)>, TgsError> {
    let config = Config::load_optional(path)?;
    Ok(config
        .profiles
        .keys()
        .map(|name| {
            (
                name.clone(),
                config.default_profile.as_deref() == Some(name),
            )
        })
        .collect())
}

/// Returns redacted metadata for an explicit or default profile.
pub fn profile_info(path: &Path, requested_profile: Option<&str>) -> Result<ProfileInfo, TgsError> {
    if let Some(profile) = requested_profile {
        validate_profile_name(profile)?;
    }
    let config = Config::load_optional(path)?;
    let profile = config
        .selected_name(requested_profile)?
        .ok_or_else(|| TgsError::config("no profile selected"))?;
    let item = config
        .profiles
        .get(profile)
        .ok_or_else(|| TgsError::config(format!("profile `{profile}` does not exist")))?;
    Ok(ProfileInfo {
        name: profile.to_owned(),
        is_default: config.default_profile.as_deref() == Some(profile),
        chat_id: item.chat_id.clone(),
        token_is_set: !item.token.is_empty(),
    })
}

/// Selects an existing profile as the default.
pub fn use_profile(path: &Path, profile: &str) -> Result<(), TgsError> {
    validate_profile_name(profile)?;
    let mut config = Config::load_optional(path)?;
    let initial = config.clone();
    if !config.profiles.contains_key(profile) {
        return Err(TgsError::config(format!(
            "profile `{profile}` does not exist"
        )));
    }
    config.default_profile = Some(profile.to_owned());
    config.save_if_unchanged(path, &initial)
}

/// Removes a profile and selects the first remaining profile when necessary.
pub fn remove_profile(path: &Path, profile: &str) -> Result<(), TgsError> {
    validate_profile_name(profile)?;
    remove_from_snapshot(path, &Config::load_optional(path)?, profile)
}

pub(crate) fn remove_from_snapshot(
    path: &Path,
    initial: &Config,
    profile: &str,
) -> Result<(), TgsError> {
    let mut config = initial.clone();
    if config.profiles.remove(profile).is_none() {
        return Err(TgsError::config(format!(
            "profile `{profile}` does not exist"
        )));
    }
    if config.default_profile.as_deref() == Some(profile) {
        config.default_profile = initial.replacement_default(profile).map(str::to_owned);
    }
    config.save_change(path, initial, profile, false)
}

/// Move a saved token to the OS keyring. This never copies environment credentials.
pub fn secure_profile(path: &Path, profile: &str) -> Result<(), TgsError> {
    validate_profile_name(profile)?;
    let initial = Config::load(path)?;
    let item = initial
        .profiles
        .get(profile)
        .ok_or_else(|| TgsError::config("profile does not exist"))?;
    if item.token.is_empty() {
        return Err(TgsError::config("profile has no saved token"));
    }
    if item.uses_keyring() {
        return Ok(());
    }
    initial.clone().save_change(path, &initial, profile, true)
}

/// Resolves an explicit, environment, or native-platform configuration path.
pub fn resolve_config_path(
    explicit: Option<&Path>,
    environment: &Environment,
) -> Result<PathBuf, TgsError> {
    config_location(explicit, environment)?
        .map(|(path, _)| path)
        .ok_or_else(missing_config_root)
}

pub(crate) fn missing_config_root() -> TgsError {
    TgsError::config("configuration directory is unavailable; use --config or TGS_CONFIG")
}

// A missing platform root is valid in an environment-only CI job. Invalid
// configuration overrides or undecodable environment values are always errors.
pub(crate) fn config_location(
    explicit: Option<&Path>,
    environment: &Environment,
) -> Result<Option<(PathBuf, &'static str)>, TgsError> {
    if let Some(path) = explicit {
        if path.as_os_str().is_empty() {
            return Err(TgsError::usage("configuration path must not be empty"));
        }
        return Ok(Some((path.to_path_buf(), "--config")));
    }
    if let Some(path) = environment.get("TGS_CONFIG")? {
        if path.is_empty() {
            return Err(TgsError::config("TGS_CONFIG must not be empty"));
        }
        return Ok(Some((PathBuf::from(path), "TGS_CONFIG")));
    }
    let path = platform_config_directory(environment)?
        .map(|root| (root.join("tgs").join("config.json"), "platform default"));
    Ok(path)
}

fn platform_config_directory(environment: &Environment) -> Result<Option<PathBuf>, TgsError> {
    #[cfg(target_os = "windows")]
    let root = environment
        .get("APPDATA")?
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    #[cfg(target_os = "macos")]
    let root = environment
        .get("HOME")?
        .filter(|v| !v.is_empty())
        .map(|home| Path::new(home).join("Library/Application Support"));
    #[cfg(all(unix, not(target_os = "macos")))]
    let root = match environment
        .get("XDG_CONFIG_HOME")?
        .map(Path::new)
        .filter(|p| p.is_absolute())
    {
        Some(root) => Some(root.to_path_buf()),
        None => environment
            .get("HOME")?
            .filter(|v| !v.is_empty())
            .map(|home| Path::new(home).join(".config")),
    };
    Ok(root)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    pub(super) const TOKEN: &str = "000000:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    pub(super) fn test_path(name: &str) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        std::env::temp_dir().join(format!("tgs-{name}-{}-{nonce}", std::process::id()))
    }

    #[test]
    fn duplicate_names_are_rejected_without_overwriting_the_file() {
        let directory = test_path("duplicates");
        fs::create_dir(&directory).expect("directory");
        let path = directory.join("config.json");
        let raw = r#"{"version":1,"profiles":{"ops":{"token":"","chat_id":"1"},"op\u0073":{"token":"","chat_id":"2"}}}"#;
        fs::write(&path, raw).expect("fixture");
        let error = init_profile(&path, "other").expect_err("duplicate key");
        assert_eq!(error.exit_code(), 3);
        assert!(!error.message().contains("ops"));
        assert_eq!(fs::read_to_string(path).expect("read"), raw);
        fs::remove_dir_all(directory).expect("cleanup");
    }

    #[test]
    fn config_round_trip_does_not_change_values() {
        let directory = test_path("roundtrip");
        let path = directory.join("config.json");
        let mut config = Config {
            default_profile: Some("ops".to_owned()),
            ..Config::default()
        };
        config.profiles.insert(
            "ops".to_owned(),
            Profile {
                token: TOKEN.to_owned(),
                chat_id: Some("@alerts".to_owned()),
            },
        );
        config.save(&path).expect("save");
        let loaded = Config::load(&path).expect("load");
        assert_eq!(loaded.default_profile.as_deref(), Some("ops"));
        assert_eq!(loaded.profiles["ops"].token, TOKEN);
        fs::remove_dir_all(directory).expect("cleanup");
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn relative_xdg_config_home_uses_home_fallback() {
        let env = Environment::from_values([
            ("XDG_CONFIG_HOME".to_owned(), "relative".to_owned()),
            ("HOME".to_owned(), "/test-home".to_owned()),
        ]);
        assert_eq!(
            resolve_config_path(None, &env).expect("fallback"),
            Path::new("/test-home/.config/tgs/config.json")
        );
    }

    #[test]
    fn config_location_uses_the_native_directory_for_this_platform() {
        #[cfg(windows)]
        let (key, root, expected) = (
            "APPDATA",
            "C:/Users/Example/AppData/Roaming",
            "C:/Users/Example/AppData/Roaming/tgs/config.json",
        );
        #[cfg(target_os = "macos")]
        let (key, root, expected) = (
            "HOME",
            "/Users/example",
            "/Users/example/Library/Application Support/tgs/config.json",
        );
        #[cfg(all(unix, not(target_os = "macos")))]
        let (key, root, expected) = (
            "XDG_CONFIG_HOME",
            "/example/config",
            "/example/config/tgs/config.json",
        );
        let env = Environment::from_values([(key.to_owned(), root.to_owned())]);
        assert_eq!(
            config_location(None, &env).expect("native location"),
            Some((PathBuf::from(expected), "platform default"))
        );
    }

    #[test]
    fn explicit_path_precedes_environment() {
        let environment = Environment::from_values([(
            "TGS_CONFIG".to_owned(),
            "/environment/config.json".to_owned(),
        )]);
        let result =
            resolve_config_path(Some(Path::new("explicit.json")), &environment).expect("path");
        assert_eq!(result, Path::new("explicit.json"));
    }

    #[test]
    fn rejects_unsafe_profile_names() {
        for name in ["", "with space", "../escape", "emoji-😀"] {
            assert!(validate_profile_name(name).is_err(), "{name}");
        }
    }

    #[test]
    fn rejects_malformed_configuration_invariants() {
        let directory = test_path("malformed");
        fs::create_dir_all(&directory).expect("create directory");
        for (name, contents, expected) in [
            (
                "missing-default.json",
                r#"{"version":1,"default_profile":"missing","profiles":{}}"#,
                "configured default profile does not exist",
            ),
            (
                "bad-token.json",
                r#"{"version":1,"default_profile":"ops","profiles":{"ops":{"token":"secret","chat_id":"1"}}}"#,
                "profile `ops` contains an invalid Telegram token",
            ),
            (
                "bad-chat.json",
                r#"{"version":1,"default_profile":"ops","profiles":{"ops":{"token":"","chat_id":"with space"}}}"#,
                "profile `ops` contains an invalid chat ID",
            ),
        ] {
            let path = directory.join(name);
            fs::write(&path, contents).expect("write malformed config");
            let error = Config::load(&path).expect_err("reject malformed config");
            assert_eq!(error.kind(), crate::error::ErrorKind::Config);
            assert_eq!(error.message(), expected);
        }
        fs::remove_dir_all(directory).expect("cleanup");
    }

    #[test]
    fn invalid_configuration_is_rejected_before_creating_a_directory() {
        let directory = test_path("no-side-effect");
        let path = directory.join("config.json");
        let config = Config {
            version: 2,
            ..Config::default()
        };
        let error = config.save(&path).expect_err("reject version");
        assert!(
            error
                .message()
                .contains("unsupported configuration version")
        );
        assert!(!directory.exists());
    }

    #[test]
    fn debug_output_redacts_profile_tokens() {
        let profile = Profile {
            token: TOKEN.to_owned(),
            chat_id: Some("123".to_owned()),
        };
        let output = format!("{profile:?}");
        assert!(output.contains("<redacted>"));
        assert!(!output.contains(TOKEN));
        assert!(!output.contains("123"));

        let mut config = Config::default();
        config.profiles.insert("ops".to_owned(), profile);
        let output = format!("{config:?}");
        assert!(!output.contains(TOKEN));
        assert!(!output.contains("ops"));
    }

    #[test]
    fn token_and_destination_validation_cover_boundaries() {
        assert!(validate_token(TOKEN).is_ok());
        for invalid in [
            "",
            "12345:aaaaaaaaaaaaaaaaaaaa",
            "000000:too-short",
            "000000:contains whitespace here",
        ] {
            assert_eq!(
                validate_token(invalid)
                    .expect_err("invalid token")
                    .message(),
                "invalid Telegram bot token format"
            );
        }
        for valid in [
            "1",
            "-100123",
            "9223372036854775807",
            "-9223372036854775808",
            "@abcde",
            "@name_with_underscore",
        ] {
            assert!(validate_chat_id(valid).is_ok(), "{valid}");
        }
        for invalid in [
            "",
            "0",
            "-0",
            "@abcd",
            "with space",
            "+123",
            "9223372036854775808",
            "-9223372036854775809",
            "999999999999999999999999999999999999999999",
            "１２３",
        ] {
            assert!(validate_chat_id(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn malformed_configuration_never_echoes_unvalidated_contents() {
        let directory = test_path("secret-errors");
        fs::create_dir_all(&directory).expect("directory");
        let path = directory.join("config.json");
        for contents in [
            r#"{"version":"PRIVATE_VALUE","profiles":{}}"#,
            r#"{"version":1,"profiles":{},"PRIVATE_VALUE":true}"#,
            r#"{"version":1,"default_profile":"PRIVATE_VALUE","profiles":{}}"#,
            r#"{"version":1,"profiles":{"PRIVATE_VALUE:secret":{"token":""}}}"#,
            r#"{"version":1,"default_profile":"PRIVATE_VALUE:secret","profiles":{}}"#,
        ] {
            fs::write(&path, contents).expect("fixture");
            let error = Config::load(&path).expect_err("invalid config");
            assert_eq!(error.exit_code(), 3);
            assert!(!error.to_string().contains("PRIVATE_VALUE"));
            assert!(!format!("{error:?}").contains("PRIVATE_VALUE"));
        }
        fs::remove_dir_all(directory).expect("cleanup");
    }

    #[test]
    fn oversized_configuration_is_rejected_before_filesystem_changes() {
        let directory = test_path("oversized-config");
        let mut config = Config::default();
        let token = format!("000000:{}", "a".repeat(4000));
        for index in 0..300 {
            config.profiles.insert(
                format!("profile-{index}"),
                Profile {
                    token: token.clone(),
                    chat_id: None,
                },
            );
        }
        let error = config
            .save(&directory.join("config.json"))
            .expect_err("size cap");
        assert_eq!(error.exit_code(), 3);
        assert!(error.message().contains("1 MiB"));
        assert!(!directory.exists());
        assert!(validate_token(&format!("000000:{}", "a".repeat(4096))).is_err());
    }
}
