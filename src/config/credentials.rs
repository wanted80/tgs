//! An OS credential is addressed by an opaque, per-revision random ID.
//! An existing token stays usable until its replacement config is committed.
use super::{Config, Profile, validate_token};
use crate::error::TgsError;
use sha2::{Digest, Sha256};
use std::{fs, path::Path};

trait Vault {
    fn get(&self, id: &str) -> Result<String, TgsError>;
    fn put(&self, id: &str, value: &str) -> Result<(), TgsError>;
    fn remove(&self, id: &str) -> Result<(), TgsError>;
}

struct SystemVault;

fn unavailable() -> TgsError {
    TgsError::config("cannot access the OS keyring. Unlock it or supply TGS_TOKEN for this send")
}

fn entry(id: &str) -> Result<keyring::Entry, TgsError> {
    keyring::Entry::new("tgs-cli", id).map_err(|_| unavailable())
}

impl Vault for SystemVault {
    fn get(&self, id: &str) -> Result<String, TgsError> {
        entry(id)?.get_password().map_err(|error| match error {
            keyring::Error::NoEntry => TgsError::config("missing OS keyring credential for this configuration. Replace the saved token with `tgs config set PROFILE`"),
            _ => unavailable(),
        })
    }

    fn put(&self, id: &str, value: &str) -> Result<(), TgsError> {
        entry(id)?.set_password(value).map_err(|_| unavailable())
    }

    fn remove(&self, id: &str) -> Result<(), TgsError> {
        match entry(id)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(_) => Err(unavailable()),
        }
    }
}

fn valid_hex(value: &str, len: usize) -> bool {
    value.len() == len
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

// Scope credentials to the resolved file, so a backup with the same reference
// cannot read or retire the original. The parent exists by the staging step.
fn account(path: &Path, handle: &str) -> Result<String, TgsError> {
    let target = match fs::canonicalize(path) {
        Ok(path) => path,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let parent = super::storage::parent_directory(path);
            fs::canonicalize(parent)
                .map_err(|_| TgsError::config("cannot resolve keyring location"))?
                .join(
                    path.file_name()
                        .ok_or_else(|| TgsError::config("expected configuration filename"))?,
                )
        }
        Err(_) => return Err(TgsError::config("cannot resolve keyring location")),
    };
    #[cfg(windows)]
    let location = {
        use std::os::windows::ffi::OsStrExt;
        Sha256::digest(
            target
                .as_os_str()
                .encode_wide()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>(),
        )
    };
    #[cfg(not(windows))]
    let location = Sha256::digest(target.as_os_str().as_encoded_bytes());
    Ok(format!("v2-{}-{handle}", hex::encode(location)))
}

impl Profile {
    fn owned_handle(&self) -> Option<String> {
        self.token
            .strip_prefix("keyring:v2:")
            .filter(|id| valid_hex(id, 32))
            .map(|id| hex::encode(Sha256::digest(id)))
    }

    // Early references were shared across files. Keep them readable but never
    // remove them automatically because no one file can establish ownership.
    fn legacy_id(&self) -> Option<&str> {
        self.token
            .strip_prefix("keyring:")
            .filter(|id| valid_hex(id, 32))
    }

    /// Whether this profile stores its token in the operating system keyring.
    pub fn uses_keyring(&self) -> bool {
        self.owned_handle().is_some() || self.legacy_id().is_some()
    }

    pub(crate) fn saved_token(&self, path: &Path) -> Result<String, TgsError> {
        self.read_from(path, &SystemVault)
    }

    fn read_from(&self, path: &Path, vault: &impl Vault) -> Result<String, TgsError> {
        let value = if let Some(id) = self.owned_handle() {
            vault.get(&account(path, &id)?)?
        } else if let Some(id) = self.legacy_id() {
            vault.get(id)?
        } else {
            return Ok(self.token.clone());
        };
        validate_token(&value).map_err(|_| TgsError::config("invalid token in OS keyring"))?;
        Ok(value)
    }
}

pub(super) fn secure_profile(path: &Path, name: &str) -> Result<(), TgsError> {
    secure_with_vault(path, name, &SystemVault)
}

fn secure_with_vault(path: &Path, name: &str, vault: &impl Vault) -> Result<(), TgsError> {
    let initial = Config::load(path)?;
    let mut updated = initial.clone();
    let item = updated
        .profiles
        .get_mut(name)
        .ok_or_else(|| TgsError::config("profile does not exist"))?;
    if item.token.is_empty() {
        return Err(TgsError::config("profile has no saved token"));
    }
    if item.uses_keyring() {
        let value = item.read_from(path, vault)?;
        if item.owned_handle().is_some() {
            return Ok(());
        }
        item.token = value;
    }
    updated.save_with_vault(path, &initial, name, true, vault)
}

pub(crate) fn validate_handle(handle: &str) -> Result<(), TgsError> {
    if !valid_hex(handle, 64) {
        return Err(TgsError::usage(
            "use the cleanup code from the keyring warning",
        ));
    }
    Ok(())
}

pub(crate) fn cleanup(path: &Path, handle: &str) -> Result<(), TgsError> {
    cleanup_with_vault(path, handle, &SystemVault)
}

fn cleanup_with_vault(path: &Path, handle: &str, vault: &impl Vault) -> Result<(), TgsError> {
    validate_handle(handle)?;
    Config::with_locked_snapshot(path, |target, current| {
        if current.uses_handle(handle) {
            return Err(TgsError::config(
                "cannot remove an active keyring credential",
            ));
        }
        vault.remove(&account(target, handle)?)
    })
}

impl Config {
    fn uses_handle(&self, handle: &str) -> bool {
        self.profiles
            .values()
            .any(|profile| profile.owned_handle().as_deref() == Some(handle))
    }

    pub(crate) fn save_change(
        self,
        path: &Path,
        initial: &Self,
        name: &str,
        secure: bool,
    ) -> Result<(), TgsError> {
        self.save_with_vault(path, initial, name, secure, &SystemVault)
    }

    fn save_with_vault(
        mut self,
        path: &Path,
        initial: &Self,
        name: &str,
        secure: bool,
        vault: &impl Vault,
    ) -> Result<(), TgsError> {
        let old = initial.profiles.get(name);
        let mut pending = None;
        if let Some(profile) = self.profiles.get_mut(name)
            && (secure || old.is_some_and(Profile::uses_keyring))
            && !profile.uses_keyring()
        {
            validate_token(&profile.token)?;
            let mut random = [0; 16];
            getrandom::fill(&mut random)
                .map_err(|_| TgsError::config("cannot allocate a keyring entry"))?;
            let id = format!("{:032x}", u128::from_be_bytes(random));
            let value = std::mem::replace(&mut profile.token, format!("keyring:v2:{id}"));
            pending = Some((hex::encode(Sha256::digest(id)), value));
        }
        let retired = old
            .and_then(Profile::owned_handle)
            .filter(|handle| !self.uses_handle(handle));
        let mut staged = None;
        let mut retire_account = None;
        let result = self.save_checked(path, Some(initial), |target| {
            retire_account = retired.as_ref().map(|id| account(target, id)).transpose()?;
            if let Some((id, value)) = &pending {
                let key = account(target, id)?;
                vault.put(&key, value)?;
                staged = Some(key);
            }
            Ok(())
        });
        if let Err(error) = result {
            if let Some(key) = staged
                && vault.remove(&key).is_err()
            {
                return Err(TgsError::config(
                    "save failed and an unused tgs-cli credential may remain in the OS keyring",
                ));
            }
            return Err(error);
        }
        if let (Some(key), Some(handle)) = (retire_account, retired)
            && vault.remove(&key).is_err()
        {
            return Err(TgsError::cleanup_pending(&handle));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::tests::{TOKEN, test_path};
    use std::{cell::RefCell, collections::BTreeMap, fs};

    #[derive(Default)]
    struct Memory {
        entries: RefCell<BTreeMap<String, String>>,
        fail_put: bool,
        fail_remove: bool,
    }
    impl Vault for Memory {
        fn get(&self, id: &str) -> Result<String, TgsError> {
            self.entries
                .borrow()
                .get(id)
                .cloned()
                .ok_or_else(unavailable)
        }
        fn put(&self, id: &str, value: &str) -> Result<(), TgsError> {
            if self.fail_put {
                return Err(unavailable());
            }
            self.entries.borrow_mut().insert(id.into(), value.into());
            Ok(())
        }
        fn remove(&self, id: &str) -> Result<(), TgsError> {
            if self.fail_remove {
                return Err(unavailable());
            }
            self.entries.borrow_mut().remove(id);
            Ok(())
        }
    }

    #[test]
    fn migration_rotation_and_removal_preserve_access_and_avoid_plaintext() {
        let dir = test_path("vault");
        let path = dir.join("file");
        super::super::set_profile(&path, "ops", Some("7"), Some(TOKEN)).expect("fixture");
        let original = Config::load(&path).expect("fixture");
        let locked = Memory {
            fail_put: true,
            ..Memory::default()
        };
        let failure = original
            .clone()
            .save_with_vault(&path, &original, "ops", true, &locked)
            .expect_err("locked");
        assert_eq!(failure.exit_code(), 3);
        assert!(!failure.configuration_committed());
        assert!(!failure.message().contains(TOKEN));
        assert_eq!(Config::load(&path).expect("unchanged"), original);
        let vault = Memory::default();
        original
            .clone()
            .save_with_vault(&path, &original, "ops", true, &vault)
            .expect("migrate");
        let saved = Config::load(&path).expect("load");
        assert!(!fs::read_to_string(&path).expect("read").contains(TOKEN));
        assert!(
            saved.profiles["ops"]
                .read_from(&path, &vault)
                .expect("read")
                == TOKEN
        );
        assert!(
            saved.profiles["ops"]
                .read_from(&path, &Memory::default())
                .is_err()
        );
        let mut update = saved.clone();
        let other = TOKEN.replace('a', "b");
        update.profiles.get_mut("ops").expect("profile").token = other.clone();
        update
            .save_with_vault(&path, &saved, "ops", false, &vault)
            .expect("rotate");
        let rotated = Config::load(&path).expect("rotated");
        assert!(
            rotated.profiles["ops"]
                .read_from(&path, &vault)
                .expect("read")
                == other
        );
        assert!(!fs::read_to_string(&path).expect("read").contains(&other));
        assert_eq!(vault.entries.borrow().len(), 1);
        assert!(
            original
                .clone()
                .save_with_vault(&path, &original, "ops", true, &vault)
                .is_err()
        );
        assert_eq!(vault.entries.borrow().len(), 1);
        Config::default()
            .save_with_vault(&path, &rotated, "ops", false, &vault)
            .expect("delete");
        assert!(vault.entries.borrow().is_empty());
        fs::remove_dir_all(dir).expect("cleanup");
    }

    #[test]
    fn copied_files_cannot_read_rotate_or_remove_the_original_credential() {
        let dir = test_path("copies");
        let path = dir.join("original.json");
        let copy = dir.join("copy.json");
        let vault = Memory::default();
        let mut new = Config::default();
        new.insert_profile(
            "ops",
            Profile {
                token: TOKEN.into(),
                chat_id: Some("7".into()),
            },
        );
        new.save_with_vault(&path, &Config::default(), "ops", true, &vault)
            .expect("new file");
        let original = Config::load(&path).expect("load");
        secure_with_vault(&path, "ops", &vault).expect("already secured");
        let missing = secure_with_vault(&path, "ops", &Memory::default()).expect_err("missing");
        assert_eq!(missing.exit_code(), 3);
        assert!(!missing.message().contains(&original.profiles["ops"].token));
        #[cfg(unix)]
        {
            let alias = dir.join("alias");
            std::os::unix::fs::symlink(&path, &alias).expect("link");
            secure_with_vault(&alias, "ops", &vault).expect("same file");
        }
        fs::copy(&path, &copy).expect("copy");
        assert!(secure_with_vault(&copy, "ops", &vault).is_err());
        Config::default()
            .save_with_vault(&copy, &original, "ops", false, &vault)
            .expect("remove copy");
        secure_with_vault(&path, "ops", &vault).expect("still available");
        fs::copy(&path, &copy).expect("copy again");
        let mut update = original.clone();
        let other = TOKEN.replace('a', "c");
        update.profiles.get_mut("ops").expect("profile").token = other.clone();
        update
            .save_with_vault(&copy, &original, "ops", false, &vault)
            .expect("rotate copy");
        assert!(
            Config::load(&copy).expect("copy").profiles["ops"]
                .read_from(&copy, &vault)
                .expect("copy credential")
                == other
        );
        assert!(
            original.profiles["ops"]
                .read_from(&path, &vault)
                .expect("original credential")
                == TOKEN
        );
        assert_eq!(vault.entries.borrow().len(), 2);
        fs::remove_dir_all(dir).expect("cleanup");
    }

    #[test]
    fn legacy_entries_and_references_still_used_by_another_profile_survive() {
        let dir = test_path("legacy");
        let path = dir.join("config.json");
        let vault = Memory::default();
        let id = "b".repeat(32);
        vault.put(&id, TOKEN).expect("legacy");
        let mut legacy = Config::default();
        legacy.insert_profile(
            "ops",
            Profile {
                token: format!("keyring:{id}"),
                chat_id: None,
            },
        );
        legacy.save(&path).expect("save");
        secure_with_vault(&path, "ops", &vault).expect("rewrap");
        assert!(vault.get(&id).expect("preserve legacy") == TOKEN);
        let mut shared = Config::load(&path).expect("rewrapped");
        assert!(shared.profiles["ops"].owned_handle().is_some());
        shared.insert_profile("other", shared.profiles["ops"].clone());
        shared.save(&path).expect("shared");
        let mut changed = shared.clone();
        changed.profiles.remove("other");
        changed
            .save_with_vault(&path, &shared, "other", false, &vault)
            .expect("remove duplicate");
        secure_with_vault(&path, "ops", &vault).expect("preserve live reference");
        fs::remove_dir_all(dir).expect("cleanup");
    }

    #[test]
    fn failed_retirement_commits_once_and_retry_protects_active_credentials() {
        let dir = test_path("retire");
        let path = dir.join("config.json");
        let other_path = dir.join("other.json");
        let mut vault = Memory::default();
        super::super::set_profile(&path, "ops", Some("7"), Some(TOKEN)).expect("fixture");
        secure_with_vault(&path, "ops", &vault).expect("secure");
        let before = Config::load(&path).expect("protected");
        let handle = before.profiles["ops"].owned_handle().expect("scoped");
        let mut update = before.clone();
        let other = TOKEN.replace('a', "c");
        update.profiles.get_mut("ops").expect("profile").token = other.clone();
        vault.fail_remove = true;
        let warning = update
            .save_with_vault(&path, &before, "ops", false, &vault)
            .expect_err("retired entry remains");
        assert!(warning.configuration_committed());
        assert!(
            warning
                .message()
                .contains(&format!("config cleanup {handle}"))
        );
        for secret in [TOKEN, &other, &before.profiles["ops"].token] {
            assert!(!warning.message().contains(secret));
        }
        let after = Config::load(&path).expect("rotation committed");
        assert!(
            after.profiles["ops"]
                .read_from(&path, &vault)
                .expect("replacement")
                == other
        );
        assert!(cleanup_with_vault(&path, &handle, &vault).is_err());
        vault.fail_remove = false;
        let active = after.profiles["ops"].owned_handle().expect("active");
        assert!(cleanup_with_vault(&path, &active, &vault).is_err());
        Config::default().save(&other_path).expect("other config");
        cleanup_with_vault(&other_path, &handle, &vault).expect("scoped to other file");
        assert_eq!(vault.entries.borrow().len(), 2);
        cleanup_with_vault(&path, &handle, &vault).expect("retry");
        cleanup_with_vault(&path, &handle, &vault).expect("idempotent");
        assert_eq!(vault.entries.borrow().len(), 1);
        assert_eq!(after, Config::load(&path).expect("unchanged"));
        vault.fail_remove = true;
        let warning = Config::default()
            .save_with_vault(&path, &after, "ops", false, &vault)
            .expect_err("removed with warning");
        assert!(warning.configuration_committed());
        assert!(Config::load(&path).expect("committed").profiles.is_empty());
        vault.fail_remove = false;
        cleanup_with_vault(&path, &active, &vault).expect("cleanup");
        assert!(vault.entries.borrow().is_empty());
        fs::remove_dir_all(dir).expect("cleanup");
    }
}
