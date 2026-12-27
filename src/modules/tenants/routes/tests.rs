use crate::core::secrets_match::secrets_match;

#[test]
fn secrets_match_only_when_identical() {
    assert!(secrets_match(b"abcdef", b"abcdef"));
    assert!(!secrets_match(b"abcdef", b"abcdeg"));
    assert!(!secrets_match(b"abcde", b"abcdef"));
    assert!(!secrets_match(b"abcdefg", b"abcdef"));
    assert!(!secrets_match(b"", b"abcdef"));
}
