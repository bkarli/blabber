use super::*;

#[test]
fn unlimited_by_default() {
    assert!(SlotPolicy::default().check_one_more(10_000).is_ok());
}

#[test]
fn refuses_at_the_limit() {
    let policy = SlotPolicy::new(Some(2));
    assert!(policy.check_one_more(1).is_ok());
    assert!(policy.check_one_more(2).is_err());
}
