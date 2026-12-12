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

#[path = "workflows/desktop.rs"]
mod desktop;
#[path = "workflows/menu.rs"]
mod menu;
#[path = "workflows/pairing.rs"]
mod pairing;
#[path = "workflows/profiles.rs"]
mod profiles;
#[path = "workflows/send.rs"]
mod send;
#[path = "workflows/setup.rs"]
mod setup;
