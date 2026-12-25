use super::*;

#[test]
fn journald_gets_a_priority_prefix_and_a_terminal_gets_none() {
    assert_eq!(line(true, 3, "broken"), "<3>broken");
    assert_eq!(line(true, 4, "odd"), "<4>odd");
    assert_eq!(line(true, 6, format_args!("joined {}", 1)), "<6>joined 1");
    assert_eq!(line(false, 3, "broken"), "broken");
}

#[test]
fn every_line_of_a_message_gets_its_priority() {
    assert_eq!(line(true, 3, "Error: failed\n\nCaused by:\n    gone"), "<3>Error: failed\n<3>\n<3>Caused by:\n<3>    gone");
    assert_eq!(line(true, 6, ""), "<6>");
    assert_eq!(line(false, 3, "a\nb"), "a\nb");
}

#[test]
fn only_the_stream_journald_named_counts_as_the_journal() {
    assert!(is_journal_stream(Some("12:10210"), 12, 10210));
    assert!(!is_journal_stream(Some("12:10210"), 12, 10211), "another inode is a terminal that inherited the variable");
    assert!(!is_journal_stream(Some("12:10210"), 13, 10210));
    assert!(!is_journal_stream(None, 12, 10210));
    assert!(!is_journal_stream(Some("garbage"), 12, 10210));
}

#[test]
fn an_inherited_journal_stream_does_not_prefix_another_file() {
    let dir = tempfile::tempdir().unwrap();
    let file = File::create(dir.path().join("out")).unwrap();
    let other = File::create(dir.path().join("other")).unwrap();
    let metadata = file.metadata().unwrap();
    let value = format!("{}:{}", metadata.dev(), metadata.ino());
    assert!(connected(&file, Some(&value)));
    assert!(!connected(&other, Some(&value)), "a stream journald didn't name gets no prefix");
    assert!(!connected(&file, None));
}
