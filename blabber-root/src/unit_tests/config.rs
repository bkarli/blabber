use super::*;

#[test]
fn renders_valid_toml_with_no_invites() {
    let rendered = render_config(
        "blabber-root",
        Path::new("/var/lib/blabber-root"),
        Path::new("/etc/blabber-root/password"),
        &[],
    );
    let config: Config = toml::from_str(&rendered).expect("template must parse");
    assert_eq!(config.display_name, "blabber-root");
    assert_eq!(config.data_dir, PathBuf::from("/var/lib/blabber-root"));
    assert_eq!(
        config.password_file,
        PathBuf::from("/etc/blabber-root/password")
    );
    assert!(config.invites.is_empty());
}

#[test]
fn escapes_invite_tickets_containing_quotes_and_backslashes() {
    let tricky_invite = r#"weird"ticket\with\backslashes"#.to_string();
    let rendered = render_config(
        "blabber-root",
        Path::new("/var/lib/blabber-root"),
        Path::new("/etc/blabber-root/password"),
        &[tricky_invite.clone(), "second-ticket".to_string()],
    );
    let config: Config = toml::from_str(&rendered).expect("template with invites must parse");
    assert_eq!(
        config.invites,
        vec![tricky_invite, "second-ticket".to_string()]
    );
}

#[test]
fn loads_config_without_max_spaces() {
    // a config written before max_spaces existed
    let old = r#"
display_name = "blabber-root"
data_dir = "/var/lib/blabber-root"
password_file = "/etc/blabber-root/password"
invites = []
"#;
    let config: Config = toml::from_str(old).expect("pre-max_spaces config must parse");
    assert_eq!(config.max_spaces, None);

    let rendered = render_config(
        "blabber-root",
        Path::new("/var/lib/blabber-root"),
        Path::new("/etc/blabber-root/password"),
        &[],
    );
    let config: Config = toml::from_str(&rendered).expect("template must parse");
    assert_eq!(config.max_spaces, None, "the template only has a commented-out example");

    let limited: Config = toml::from_str(&format!("{old}\nmax_spaces = 3\n")).unwrap();
    assert_eq!(limited.max_spaces, Some(3));
}

#[test]
fn escapes_display_name_with_special_characters() {
    let rendered = render_config(
        "my \"relay\" \\ node",
        Path::new("/var/lib/blabber-root"),
        Path::new("/etc/blabber-root/password"),
        &[],
    );
    let config: Config = toml::from_str(&rendered).expect("template must parse");
    assert_eq!(config.display_name, "my \"relay\" \\ node");
}

#[test]
fn a_missing_config_writes_a_template_that_loads() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("etc").join("blabber-root").join("config.toml");
    match Config::load_or_init(&path).unwrap() {
        LoadOutcome::TemplateWritten(written) => assert_eq!(written, path),
        LoadOutcome::Loaded(_) => panic!("a missing config must write a template"),
    }
    let LoadOutcome::Loaded(config) = Config::load_or_init(&path).unwrap() else {
        panic!("the template must load on the next start");
    };
    assert_eq!(config.display_name, "blabber-root");
    assert_eq!(config.data_dir, PathBuf::from("/var/lib/blabber-root"));
    assert_eq!(config.password_file, PathBuf::from("/etc/blabber-root/password"));
    assert!(config.invites.is_empty());
    assert_eq!(config.max_spaces, None);
    assert!(config.push.is_none());
}

#[test]
fn a_config_that_is_no_valid_toml_or_lacks_a_key_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    for raw in [
        "display_name = \"unterminated\n",
        "data_dir = \"/d\"\n",
        "data_dir = \"/d\"\npassword_file = \"/p\"\nmax_spaces = -1\n",
        "data_dir = \"/d\"\npassword_file = \"/p\"\ninvites = \"one\"\n",
    ] {
        std::fs::write(&path, raw).unwrap();
        let error = format!("{:#}", Config::load_or_init(&path).err().unwrap_or_else(|| panic!("{raw:?} must fail")));
        assert!(error.contains("parsing config file"), "{raw:?}: {error}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), raw, "a bad config must not be replaced");
    }
}

#[test]
fn a_config_path_that_cannot_be_read_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let error = format!("{:#}", Config::load_or_init(dir.path()).err().expect("a directory is no config"));
    assert!(error.contains("reading config file"), "{error}");
}

#[test]
#[ignore = "bug F14: unknown config keys are ignored without a word, so a misspelt max_spaces, invites or [push.apns] silently changes nothing"]
fn an_unknown_config_key_is_an_error() {
    let base = "data_dir = \"/d\"\npassword_file = \"/p\"\n";
    for extra in ["max_space = 20\n", "invite = [\"ticket\"]\n", "[push.apn]\nkey_id = \"k\"\n"] {
        let raw = format!("{base}{extra}");
        assert!(toml::from_str::<Config>(&raw).is_err(), "an unknown key must be refused: {raw:?}");
    }
}
