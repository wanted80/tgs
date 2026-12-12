//! Validated snapshots and atomic, locked file replacement.
use super::Config;
use crate::error::TgsError;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const LOCK_FILE_NAME: &str = ".tgs-config.lock";
static NEXT_TEMPORARY_ID: AtomicU64 = AtomicU64::new(0);

impl Config {
    /// Loads and validates an existing configuration file.
    pub fn load(path: &Path) -> Result<Self, TgsError> {
        Self::read_file(&storage_target(path)?)
    }

    fn read_file(path: &Path) -> Result<Self, TgsError> {
        let file = File::open(path).map_err(|_| {
            TgsError::config("cannot read configuration; check its path and permissions")
        })?;
        let contents = crate::input::read_text(
            file,
            crate::input::MAX_CONFIG_BYTES,
            crate::error::ErrorKind::Config,
            "configuration",
        )?;
        let result: Self = serde_json::from_str(&contents).map_err(|error| {
            TgsError::config(format!(
                "invalid configuration at line {}, column {}; check the JSON schema",
                error.line(),
                error.column()
            ))
        })?;
        result.validate_contents()?;
        Ok(result)
    }

    /// Loads a configuration or returns an empty schema-v1 value when absent.
    pub fn load_optional(path: &Path) -> Result<Self, TgsError> {
        let path = storage_target(path)?;
        match path.try_exists() {
            Ok(true) => Self::read_file(&path),
            Ok(false) => Ok(Self::default()),
            Err(error) => Err(TgsError::config(format!(
                "cannot access configuration ({}); check its path and permissions",
                error.kind()
            ))),
        }
    }

    /// Atomically replaces the configuration with restrictive permissions where supported.
    /// This is an unconditional replacement. CLI updates use a checked snapshot.
    pub fn save(&self, path: &Path) -> Result<(), TgsError> {
        self.save_checked(path, None, |_| Ok(()))
    }

    // A retry must check live references and retire the credential under the
    // same lock as profile changes. Never operate on a missing or invalid file.
    pub(super) fn with_locked_snapshot(
        path: &Path,
        action: impl FnOnce(&Path, &Self) -> Result<(), TgsError>,
    ) -> Result<(), TgsError> {
        let target = storage_target(path)?;
        let _lock = lock_directory(parent_directory(&target))?;
        action(&target, &Self::read_file(&target)?)
    }

    // Compare and replace under the same OS lock so two tgs writers cannot both
    // accept a stale snapshot. No lock is held during prompts or network calls.
    pub(crate) fn save_if_unchanged(&self, path: &Path, initial: &Self) -> Result<(), TgsError> {
        self.save_checked(path, Some(initial), |_| Ok(()))
    }

    pub(super) fn save_checked(
        &self,
        path: &Path,
        initial: Option<&Self>,
        before_replace: impl FnOnce(&Path) -> Result<(), TgsError>,
    ) -> Result<(), TgsError> {
        self.validate_contents()?;
        let target = storage_target(path)?;
        let path = target.as_path();
        let serialized = serde_json::to_vec_pretty(self)
            .map_err(|_| TgsError::config("cannot encode configuration"))?;
        if serialized.len() >= crate::input::MAX_CONFIG_BYTES {
            return Err(TgsError::config(
                "configuration exceeds the 1 MiB size limit",
            ));
        }
        let parent = parent_directory(path);
        let mut directory = fs::DirBuilder::new();
        directory.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            directory.mode(0o700);
        }
        directory.create(parent).map_err(|_| {
            TgsError::config(
                "cannot create configuration directory; check its path and permissions",
            )
        })?;
        let _lock = lock_directory(parent)?;
        if let Some(initial) = initial
            && Self::load_optional(path)? != *initial
        {
            return Err(TgsError::config(
                "configuration changed during this command; nothing saved, please retry",
            ));
        }
        let (temporary, mut file) = create_temporary_file(parent)?;
        let write_result = (|| -> std::io::Result<()> {
            file.write_all(&serialized)?;
            file.write_all(b"\n")?;
            file.sync_all()
        })();
        drop(file);
        if let Err(error) = write_result {
            let _ignored = fs::remove_file(&temporary);
            return Err(TgsError::config(format!(
                "cannot write configuration ({}); check free space and directory permissions",
                error.kind()
            )));
        }
        if let Err(error) = before_replace(path) {
            let _ignored = fs::remove_file(&temporary);
            return Err(error);
        }
        fs::rename(&temporary, path).map_err(|error| {
            let _ignored = fs::remove_file(&temporary);
            TgsError::config(format!(
                "cannot replace configuration ({}); check the file and directory permissions",
                error.kind()
            ))
        })
    }
}

// A rename must replace the same file the reader opened. Resolve a leaf
// symlink before choosing the lock and temporary-file directory. A dangling
// link has no existing target to replace safely.
fn storage_target(path: &Path) -> Result<PathBuf, TgsError> {
    validate_storage_path(path)?;
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_symlink() => {
            let target = fs::canonicalize(path).map_err(|_| {
                TgsError::config(
                    "cannot resolve configuration symlink; check its target and permissions",
                )
            })?;
            validate_storage_path(&target)?;
            Ok(target)
        }
        Ok(_) => Ok(path.to_owned()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(path.to_owned()),
        Err(error) => Err(TgsError::config(format!(
            "cannot access configuration ({}); check its path and permissions",
            error.kind()
        ))),
    }
}

pub(super) fn parent_directory(path: &Path) -> &Path {
    path.parent()
        .filter(|value| !value.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

fn validate_storage_path(path: &Path) -> Result<(), TgsError> {
    let name = path
        .file_name()
        .ok_or_else(|| TgsError::config("configuration path must name a file"))?;
    if name.to_str().is_some_and(|name| {
        name.trim_end_matches(['.', ' '])
            .eq_ignore_ascii_case(LOCK_FILE_NAME)
    }) {
        return Err(TgsError::config(
            "configuration path uses the reserved lock filename",
        ));
    }
    Ok(())
}

struct ConfigurationLock(File);

impl Drop for ConfigurationLock {
    fn drop(&mut self) {
        // Close alone can leave a Unix lock held by a duplicated/inherited
        // handle (including a concurrent fork before exec closes CLOEXEC fds).
        // Explicitly unlock the shared open-file description first.
        let _release = self.0.unlock();
    }
}

fn lock_directory(parent: &Path) -> Result<ConfigurationLock, TgsError> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(parent.join(LOCK_FILE_NAME)).map_err(|_| {
        TgsError::config("cannot open configuration lock; check directory permissions")
    })?;
    match file.try_lock() {
        Ok(()) => Ok(ConfigurationLock(file)),
        Err(std::fs::TryLockError::WouldBlock) => Err(TgsError::config(
            "configuration is busy; another tgs command is saving it, please retry",
        )),
        Err(_) => Err(TgsError::config(
            "cannot lock configuration; check filesystem locking support",
        )),
    }
    // The handle closes on return from the save, releasing the OS lock even if
    // the process exits abnormally. The empty lock file must never be unlinked.
}

fn create_temporary_file(parent: &Path) -> Result<(PathBuf, File), TgsError> {
    const MAX_ATTEMPTS: usize = 100;
    for _ in 0..MAX_ATTEMPTS {
        let id = NEXT_TEMPORARY_ID.fetch_add(1, Ordering::Relaxed);
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = parent.join(format!(
            ".tgs-config-{}-{timestamp}-{id}.tmp",
            std::process::id()
        ));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        match options.open(&path) {
            Ok(file) => return Ok((path, file)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => {
                return Err(TgsError::config(format!(
                    "cannot create temporary configuration ({}); check directory permissions and free space",
                    error.kind()
                )));
            }
        }
    }
    Err(TgsError::config(
        "cannot allocate a temporary configuration file; retry the command",
    ))
}

#[cfg(test)]
mod tests;
