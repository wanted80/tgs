//! An OS credential is addressed by an opaque, per-revision random ID.
//! An existing token stays usable until its replacement config is committed.
use super::{Config, Profile, validate_token};
use crate::error::TgsError;
use std::path::Path;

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
        entry(id)?.get_password().map_err(|_| unavailable())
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

impl Profile {
    fn keyring_id(&self) -> Option<&str> {
        self.token.strip_prefix("keyring:").filter(|id| {
            id.len() == 32
                && id
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        })
    }

    /// Whether this profile stores its token in the operating system keyring.
    pub fn uses_keyring(&self) -> bool {
        self.keyring_id().is_some()
    }

    pub(crate) fn saved_token(&self) -> Result<String, TgsError> {
        self.read_from(&SystemVault)
    }

    fn read_from(&self, vault: &impl Vault) -> Result<String, TgsError> {
        match self.keyring_id() {
            Some(id) => {
                let value = vault.get(id)?;
                validate_token(&value)
                    .map_err(|_| TgsError::config("invalid token in OS keyring"))?;
                Ok(value)
            }
            None => Ok(self.token.clone()),
        }
    }
}

impl Config {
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
        let old = initial.profiles.get(name).and_then(Profile::keyring_id);
        let mut pending = None;
        if let Some(profile) = self.profiles.get_mut(name)
            && (secure || old.is_some())
            && !profile.uses_keyring()
        {
            validate_token(&profile.token)?;
            let mut random = [0; 16];
            getrandom::fill(&mut random)
                .map_err(|_| TgsError::config("cannot allocate a keyring entry"))?;
            let id = format!("{:032x}", u128::from_be_bytes(random));
            let value = std::mem::replace(&mut profile.token, format!("keyring:{id}"));
            pending = Some((id, value));
        }
        let mut staged = false;
        let result = self.save_checked(path, Some(initial), || {
            if let Some((id, value)) = &pending {
                vault.put(id, value)?;
                staged = true;
            }
            Ok(())
        });
        if let Err(error) = result {
            if staged
                && let Some((id, _)) = &pending
                && vault.remove(id).is_err()
            {
                return Err(TgsError::config(
                    "save failed and an unused tgs-cli credential may remain in the OS keyring",
                ));
            }
            return Err(error);
        }
        if let Some(id) = old
            && !self
                .profiles
                .values()
                .any(|profile| profile.keyring_id() == Some(id))
            && vault.remove(id).is_err()
        {
            return Err(TgsError::config(
                "configuration saved, but the retired tgs-cli credential could not be removed from the OS keyring",
            ));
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
    struct Memory(RefCell<BTreeMap<String, String>>, bool);
    impl Vault for Memory {
        fn get(&self, id: &str) -> Result<String, TgsError> {
            self.0.borrow().get(id).cloned().ok_or_else(unavailable)
        }
        fn put(&self, id: &str, value: &str) -> Result<(), TgsError> {
            if self.1 {
                return Err(unavailable());
            }
            self.0.borrow_mut().insert(id.into(), value.into());
            Ok(())
        }
        fn remove(&self, id: &str) -> Result<(), TgsError> {
            self.0.borrow_mut().remove(id);
            Ok(())
        }
    }

    #[test]
    fn migration_rotation_and_removal_preserve_access_and_avoid_plaintext() {
        let dir = test_path("vault");
        let path = dir.join("file");
        super::super::set_profile(&path, "ops", Some("7"), Some(TOKEN)).expect("fixture");
        let original = Config::load(&path).expect("fixture");
        let locked = Memory(RefCell::default(), true);
        let failure = original
            .clone()
            .save_with_vault(&path, &original, "ops", true, &locked)
            .expect_err("locked");
        assert_eq!(failure.exit_code(), 3);
        assert!(!failure.message().contains(TOKEN));
        assert_eq!(Config::load(&path).expect("unchanged"), original);
        let vault = Memory::default();
        original
            .clone()
            .save_with_vault(&path, &original, "ops", true, &vault)
            .expect("migrate");
        let saved = Config::load(&path).expect("load");
        assert!(!fs::read_to_string(&path).expect("read").contains(TOKEN));
        assert!(saved.profiles["ops"].read_from(&vault).expect("read") == TOKEN);
        assert!(saved.profiles["ops"].read_from(&Memory::default()).is_err());
        let mut update = saved.clone();
        let other = TOKEN.replace('a', "b");
        update.profiles.get_mut("ops").expect("profile").token = other.clone();
        update
            .save_with_vault(&path, &saved, "ops", false, &vault)
            .expect("rotate");
        let rotated = Config::load(&path).expect("rotated");
        assert!(rotated.profiles["ops"].read_from(&vault).expect("read") == other);
        assert!(!fs::read_to_string(&path).expect("read").contains(&other));
        assert_eq!(vault.0.borrow().len(), 1);
        assert!(
            original
                .clone()
                .save_with_vault(&path, &original, "ops", true, &vault)
                .is_err()
        );
        assert_eq!(vault.0.borrow().len(), 1);
        Config::default()
            .save_with_vault(&path, &rotated, "ops", false, &vault)
            .expect("delete");
        assert!(vault.0.borrow().is_empty());
        fs::remove_dir_all(dir).expect("cleanup");
    }
}
