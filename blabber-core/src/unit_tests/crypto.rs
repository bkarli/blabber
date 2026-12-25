use super::*;

const KEY: [u8; 32] = [7; 32];

#[test]
fn a_sealed_value_opens_with_its_key_and_aad() {
    let sealed = encrypt(&KEY, b"hello", b"context").unwrap();
    assert_eq!(sealed.len(), NONCE_LEN + b"hello".len() + 16);
    assert_eq!(&decrypt(&KEY, &sealed, b"context").unwrap()[..], b"hello");
}

#[test]
fn the_nonce_leads_the_ciphertext_and_is_fresh_each_time() {
    let first = encrypt(&KEY, b"hello", b"").unwrap();
    let second = encrypt(&KEY, b"hello", b"").unwrap();
    assert_ne!(first[..NONCE_LEN], second[..NONCE_LEN]);
    assert_ne!(first, second);
    let cipher = ChaCha20Poly1305::new((&KEY).into());
    let opened = cipher
        .decrypt(Nonce::from_slice(&first[..NONCE_LEN]), Payload { msg: &first[NONCE_LEN..], aad: b"" })
        .unwrap();
    assert_eq!(opened, b"hello");
}

#[test]
fn another_key_another_aad_or_a_flipped_bit_fails() {
    let sealed = encrypt(&KEY, b"hello", b"context").unwrap();
    assert!(decrypt(&[8; 32], &sealed, b"context").is_err());
    assert!(decrypt(&KEY, &sealed, b"other").is_err());
    assert!(decrypt(&KEY, &sealed, b"").is_err());
    let mut tampered = sealed.clone();
    *tampered.last_mut().unwrap() ^= 1;
    assert!(decrypt(&KEY, &tampered, b"context").is_err());
    let mut nonce_flipped = sealed;
    nonce_flipped[0] ^= 1;
    assert!(decrypt(&KEY, &nonce_flipped, b"context").is_err());
}

#[test]
fn short_input_is_an_error_not_a_panic() {
    for len in [0, 1, NONCE_LEN - 1, NONCE_LEN] {
        let error = decrypt(&KEY, &vec![0; len], b"").unwrap_err().to_string();
        assert_eq!(error, "ciphertext too short", "length {len}");
    }
    assert!(decrypt(&KEY, &[0; NONCE_LEN + 1], b"").is_err());
}

#[test]
fn an_empty_plaintext_round_trips() {
    let sealed = encrypt(&KEY, b"", b"aad").unwrap();
    assert_eq!(sealed.len(), NONCE_LEN + 16);
    assert!(decrypt(&KEY, &sealed, b"aad").unwrap().is_empty());
}

#[test]
fn the_push_key_is_a_one_way_derivation_bound_to_its_context() {
    let push = derive_push_key(&KEY);
    assert_eq!(push, blake3::derive_key("blabber push v1", &KEY));
    assert_eq!(push, derive_push_key(&KEY));
    assert_ne!(push, KEY);
    assert_ne!(push, derive_push_key(&[8; 32]));
}
