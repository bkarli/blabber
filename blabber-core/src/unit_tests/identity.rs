use super::*;

#[test]
fn create_identity_test() {
    let id = Identity::new("Alice");

    assert_eq!(id.display_name, "Alice");
    assert_ne!(id.secret.as_bytes(), &[0u8; 32]);
}

#[test]
fn store_identity_test() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let path = dir.path().join("test_identity.bin");
    Identity::new("Alice").store("SecurePassword", &path).unwrap();
}

#[test]
fn truncated_identity_file_returns_an_error_instead_of_panicking() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let path = dir.path().join("test_identity.bin");
    std::fs::write(&path, [0u8; SALT_LEN - 1]).unwrap();
    assert!(Identity::load_from_disk(&path, "SecurePassword").is_err());
}

#[test]
fn load_identity_test() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let path = dir.path().join("test_identity.bin");
    let id = Identity::new("Alice");
    id.store("SecurePassword", &path).unwrap();
    let loaded = Identity::load_from_disk(&path, "SecurePassword").unwrap();
    assert_eq!(id.display_name, loaded.display_name);
    assert_eq!(id.secret.as_bytes(), loaded.secret.as_bytes());
}

#[test]
fn display_name_over_255_bytes_is_rejected_without_writing_a_file() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let path = dir.path().join("test_identity.bin");
    let name = format!("a{}", "!".repeat(255));
    assert_eq!(name.len(), 256);
    let err = Identity::new(name).store("SecurePassword", &path).unwrap_err();
    assert!(err.to_string().contains("255"), "unexpected error: {err:#}");
    assert!(!path.exists());
}

#[test]
fn display_name_of_exactly_255_multibyte_bytes_round_trips() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let path = dir.path().join("test_identity.bin");
    let name = "€".repeat(85);
    assert_eq!(name.len(), 255);
    let id = Identity::new(name);
    id.store("SecurePassword", &path).unwrap();
    let loaded = Identity::load_from_disk(&path, "SecurePassword").unwrap();
    assert_eq!(id.display_name, loaded.display_name);
    assert_eq!(id.secret.as_bytes(), loaded.secret.as_bytes());
}
