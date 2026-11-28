use super::*;

#[test]
fn sha256_hash_wire_format_keeps_exact_width_and_lowercase() {
    // SHA-256's published wire width is independent of the implementation's limit.
    assert!(valid_hash(
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    ));
    for hash in [
        "a".repeat(63),
        "a".repeat(65),
        "A".repeat(64),
        "g".repeat(64),
    ] {
        assert!(!valid_hash(&hash), "{hash}");
    }
}
