use super::*;
use std::path::Path;

const TEST_KEY: &str = "-----BEGIN PRIVATE KEY-----
MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQg9DJrfmmgdBrgUfsL
oLmTUKQZj42c4JmDIRBP/oFG4o2hRANCAAQvxSfA6ZSS4loUnwSvLEGq2OPG8hTq
AIHo2l9j6aRa1YE3QVJ8TdmGldnRIJgYUJpwWsaF0MpV+WJ7Yr68pDk9
-----END PRIVATE KEY-----
";

fn config(key_path: &Path, sandbox: bool) -> ApnsConfig {
    ApnsConfig {
        key_path: key_path.to_path_buf(),
        key_id: "KEYID12345".into(),
        team_id: "TEAMID6789".into(),
        topic: "com.example.blabber".into(),
        sandbox,
    }
}

#[test]
fn a_missing_key_file_is_an_error_naming_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("missing.p8");
    let error = format!("{:#}", ApnsSender::new(&config(&path, false)).err().expect("a missing key must fail"));
    assert!(error.contains("opening APNs key") && error.contains("missing.p8"), "{error}");
}

#[test]
fn a_file_that_is_no_p8_key_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("key.p8");
    std::fs::write(&path, "not a key").unwrap();
    let error = format!("{:#}", ApnsSender::new(&config(&path, false)).err().expect("a broken key must fail"));
    assert!(error.contains("creating APNs client"), "{error}");
}

#[test]
fn a_valid_key_builds_a_client_for_the_configured_environment_ids_and_topic() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("key.p8");
    std::fs::write(&path, TEST_KEY).unwrap();

    let sandbox = ApnsSender::new(&config(&path, true)).unwrap();
    assert_eq!(sandbox.topic, "com.example.blabber");
    let client = format!("{:?}", sandbox.client);
    assert!(client.contains("endpoint: Sandbox"), "{client}");
    assert!(client.contains("key_id: \"KEYID12345\"") && client.contains("team_id: \"TEAMID6789\""), "{client}");

    let production = format!("{:?}", ApnsSender::new(&config(&path, false)).unwrap().client);
    assert!(production.contains("endpoint: Production"), "{production}");
}
