use super::*;

#[test]
fn from_bytes_round_trips() {
    let src = [42u8; 32];
    let secret = LockedSecret::from_bytes(&src);
    assert_eq!(secret.as_bytes(), &src);
}

#[test]
fn generate_random_is_not_all_zero() {
    let secret = LockedSecret::generate_random();
    assert_ne!(secret.as_bytes(), &[0u8; 32]);
}

#[test]
fn debug_is_redacted() {
    let secret = LockedSecret::from_bytes(&[1u8; 32]);
    assert_eq!(format!("{secret:?}"), "LockedSecret(REDACTED)");
}

#[test]
fn lock_failure_is_non_fatal() {
    let secret = LockedSecret::from_bytes(&[7u8; 32]);
    drop(secret);
}
