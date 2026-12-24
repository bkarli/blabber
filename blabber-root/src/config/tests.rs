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
