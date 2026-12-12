//! Compile as an external client using the exhaustive 1.1 argument model.
use tgs_cli::cli::{
    Command, ConfigAction, Invocation, SendArgs, SetupArgs, parse, parse_invocation,
};

#[test]
fn old_clients_can_still_construct_and_match_commands() {
    let setup = SetupArgs {
        profile: None,
        config: None,
        chat_id: None,
        group: false,
        qr: false,
    };
    assert!(matches!(parse(["setup".into()]), Ok(Command::Setup(args)) if args == setup));
    let SendArgs {
        source: _,
        profile: _,
        chat_id: _,
        config: _,
        label_source: _,
        device: _,
        no_label: _,
        parse_mode: _,
        silent: _,
        no_preview: _,
        protect: _,
        topic: _,
        timeout: _,
        max_chunks: _,
        output: _,
    } = SendArgs::default();
    let action = ConfigAction::Path;
    match action {
        ConfigAction::Init { .. }
        | ConfigAction::Set { .. }
        | ConfigAction::List
        | ConfigAction::Show { .. }
        | ConfigAction::Use { .. }
        | ConfigAction::Remove { .. }
        | ConfigAction::Path => {}
    }
}

#[test]
fn extensions_cannot_silently_lose_an_attachment_or_keyring_request() {
    for values in [
        vec!["--attach", "document.txt"],
        vec!["setup", "--keyring"],
        vec!["config", "secure", "team"],
    ] {
        let args = values.into_iter().map(String::from);
        assert!(parse(args.clone()).is_err());
        assert!(matches!(
            parse_invocation(args),
            Ok(Invocation::Document(..)
                | Invocation::KeyringSetup(_)
                | Invocation::SecureProfile { .. })
        ));
    }
}

#[test]
fn cleanup_requires_one_valid_code_and_the_extended_interface() {
    let code = "ab".repeat(32);
    let args = ["config", "cleanup", &code, "--config", "profiles.json"].map(String::from);
    assert!(parse(args.clone()).is_err());
    assert!(
        matches!(parse_invocation(args), Ok(Invocation::Cleanup { config: Some(_), handle }) if handle == code)
    );
    for invalid in [
        String::new(),
        "a".repeat(63),
        "G".repeat(64),
        "a".repeat(65),
    ] {
        assert!(parse_invocation(["config".into(), "cleanup".into(), invalid]).is_err());
    }
}
