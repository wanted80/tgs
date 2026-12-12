use super::*;
use crate::config::{
    Profile, init_profile,
    tests::{TOKEN, test_path},
};
#[test]
fn failed_replacement_hides_the_path_and_cleans_up_the_temporary_file() {
    let directory = test_path("replace-error");
    let destination = directory.join("private-path-marker");
    fs::create_dir_all(&destination).expect("existing directory at destination");
    let error = Config::default()
        .save(&destination)
        .expect_err("cannot replace directory");
    assert_eq!(error.exit_code(), 3);
    assert!(error.message().contains("cannot replace configuration"));
    for json in [false, true] {
        let mut output = Vec::new();
        error.write_to(&mut output, json).expect("render error");
        assert!(!String::from_utf8_lossy(&output).contains("private-path-marker"));
    }
    assert!(destination.is_dir());
    assert_eq!(fs::read_dir(&directory).expect("entries").count(), 2);
    fs::remove_dir_all(directory).expect("cleanup");
}

#[cfg(unix)]
#[test]
fn symlinked_configuration_is_updated_under_the_target_lock() {
    use std::os::unix::fs::symlink;
    let dir = test_path("linked");
    let target = dir.join("shared").join("profiles.json");
    init_profile(&target, "first").expect("first profile");
    let alias = dir.join("alias.json");
    symlink("shared/profiles.json", &alias).expect("relative link");
    let lock = lock_directory(target.parent().expect("directory")).expect("target lock");
    assert!(
        init_profile(&alias, "second")
            .expect_err("same lock")
            .message()
            .contains("busy")
    );
    drop(lock);
    init_profile(&alias, "second").expect("save via link");
    assert!(alias.is_symlink());
    assert_eq!(
        Config::load(&alias).expect("alias"),
        Config::load(&target).expect("target")
    );
    assert!(
        Config::load(&target)
            .expect("target")
            .profiles
            .contains_key("second")
    );
    assert!(!dir.join(LOCK_FILE_NAME).exists());
    let dangling = dir.join("dangling");
    symlink("missing.json", &dangling).expect("link");
    assert!(Config::load_optional(&dangling).is_err());
    assert!(Config::default().save(&dangling).is_err());
    assert!(dangling.is_symlink());
    fs::remove_dir_all(dir).expect("cleanup");
}

#[test]
fn save_atomically_replaces_an_existing_configuration() {
    let directory = test_path("replace");
    let path = directory.join("config.json");
    Config::default().save(&path).expect("first save");

    let mut replacement = Config {
        default_profile: Some("ops".to_owned()),
        ..Config::default()
    };
    replacement.profiles.insert(
        "ops".to_owned(),
        Profile {
            token: TOKEN.to_owned(),
            chat_id: Some("-100123".to_owned()),
        },
    );
    replacement.save(&path).expect("replacement save");

    let loaded = Config::load(&path).expect("load replacement");
    assert_eq!(loaded.default_profile.as_deref(), Some("ops"));
    assert_eq!(loaded.profiles["ops"].chat_id.as_deref(), Some("-100123"));
    assert_eq!(
        fs::read_dir(&directory).expect("directory entries").count(),
        2,
        "only the configuration and persistent empty lock file should remain"
    );
    assert_eq!(
        fs::metadata(directory.join(LOCK_FILE_NAME))
            .expect("lock")
            .len(),
        0
    );
    fs::remove_dir_all(directory).expect("cleanup");
}

#[cfg(unix)]
#[test]
fn save_uses_restrictive_permissions() {
    use std::os::unix::fs::PermissionsExt;
    let directory = test_path("permissions");
    let path = directory.join("config.json");
    Config::default().save(&path).expect("save");
    assert_eq!(
        fs::metadata(&directory)
            .expect("directory")
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    assert_eq!(
        fs::metadata(&path).expect("file").permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        fs::metadata(directory.join(LOCK_FILE_NAME))
            .expect("lock")
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    fs::remove_dir_all(directory).expect("cleanup");
}

#[cfg(unix)]
#[test]
fn save_creates_private_ancestors_and_preserves_existing_directory_modes() {
    use std::os::unix::fs::PermissionsExt;
    let directory = test_path("nested-permissions");
    fs::create_dir(&directory).expect("existing directory");
    fs::set_permissions(&directory, fs::Permissions::from_mode(0o750)).expect("fixture mode");
    let parent = directory.join("new");
    let leaf = parent.join("tgs");
    Config::default()
        .save(&leaf.join("config.json"))
        .expect("nested save");
    for (path, mode) in [(&directory, 0o750), (&parent, 0o700), (&leaf, 0o700)] {
        assert_eq!(
            fs::metadata(path).expect("mode").permissions().mode() & 0o777,
            mode
        );
    }
    fs::remove_dir_all(directory).expect("cleanup");
}

#[test]
fn checked_saves_reject_stale_snapshots_without_losing_updates() {
    let directory = test_path("snapshot-conflict");
    let path = directory.join("config.json");
    let initial = Config::default();
    initial.save(&path).expect("initial");
    let mut pending = initial.clone();
    pending
        .profiles
        .insert("pending".to_owned(), Profile::default());
    init_profile(&path, "concurrent").expect("other writer");
    let before = fs::read(&path).expect("before");
    let error = pending
        .save_if_unchanged(&path, &initial)
        .expect_err("conflict");
    assert_eq!(error.exit_code(), 3);
    assert!(error.message().contains("changed during this command"));
    assert_eq!(fs::read(&path).expect("after"), before);
    assert!(
        Config::load(&path)
            .expect("load")
            .profiles
            .contains_key("concurrent")
    );
    fs::remove_dir_all(directory).expect("cleanup");
}

#[test]
fn busy_configuration_fails_without_writing_and_unlocks_on_close() {
    let directory = test_path("busy-lock");
    let path = directory.join("config.json");
    Config::default().save(&path).expect("initial");
    let before = fs::read(&path).expect("before");
    let lock = lock_directory(&directory).expect("hold lock");
    let error = init_profile(&path, "pending").expect_err("busy");
    assert_eq!(error.exit_code(), 3);
    assert!(error.message().contains("configuration is busy"));
    assert_eq!(fs::read(&path).expect("after"), before);
    drop(lock);
    init_profile(&path, "pending").expect("lock released");
    assert_eq!(
        fs::metadata(directory.join(LOCK_FILE_NAME))
            .expect("lock")
            .len(),
        0
    );
    fs::remove_dir_all(directory).expect("cleanup");
}

#[test]
fn releasing_a_configuration_lock_does_not_wait_for_duplicated_handles() {
    let directory = test_path("duplicated-lock");
    fs::create_dir(&directory).expect("directory");
    let lock = lock_directory(&directory).expect("first lock");
    let duplicate = lock.0.try_clone().expect("duplicate handle");
    drop(lock);
    let next = lock_directory(&directory).expect("released despite live duplicate");
    drop(next);
    drop(duplicate);
    fs::remove_dir_all(directory).expect("cleanup");
}

#[test]
fn reserved_lock_filename_is_rejected_before_creating_state() {
    let directory = test_path("reserved-lock");
    for name in [LOCK_FILE_NAME, ".TGS-CONFIG.LOCK", ".tgs-config.lock. "] {
        let error = Config::default()
            .save(&directory.join(name))
            .expect_err("reserved");
        assert_eq!(error.exit_code(), 3);
    }
    assert!(!directory.exists());
}
