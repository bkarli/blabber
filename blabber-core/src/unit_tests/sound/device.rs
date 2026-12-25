use super::*;

const MISSING: &str = "blabber-test-no-such-device";

#[test]
fn looking_up_a_device_name_that_does_not_exist_fails() {
    let host = cpal::default_host();
    assert!(find_input_device(&host, &Some(MISSING.into())).is_err());
    assert!(find_output_device(&host, &Some(MISSING.into())).is_err());
}
