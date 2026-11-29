use super::*;
#[test]
fn reviewers_preserve_printable_labels_and_validate_json_and_sql() {
    let db = rusqlite::Connection::open_in_memory().unwrap();
    for label in [
        "alice",
        " reviewer ",
        "홍 길동",
        "a/b@host",
        &"x".repeat(200),
    ] {
        let reviewer: ReviewerId = label.parse().unwrap();
        let wire = serde_json::to_string(label).unwrap();
        assert_eq!(serde_json::to_string(&reviewer).unwrap(), wire);
        assert_eq!(serde_json::from_str::<ReviewerId>(&wire).unwrap(), reviewer);
        assert_eq!(
            db.query_row("SELECT ?", [&reviewer], |row| row.get::<_, ReviewerId>(0))
                .unwrap(),
            reviewer
        );
    }
    for label in ["", "  ", "\t", "a\n", "a\0b", &"x".repeat(201)] {
        assert!(label.parse::<ReviewerId>().is_err());
        assert!(
            serde_json::from_str::<ReviewerId>(&serde_json::to_string(label).unwrap()).is_err()
        );
        assert!(
            db.query_row("SELECT ?", [label], |row| row.get::<_, ReviewerId>(0))
                .is_err()
        );
    }
}
#[test]
fn run_comments_are_one_trimmed_line_of_at_most_200_characters() {
    let longest = "가".repeat(MAX_RUN_COMMENT_CHARS);
    for comment in ["Fixing the login form", "x", longest.as_str()] {
        let parsed: RunComment = comment.parse().unwrap();
        let wire = serde_json::to_string(comment).unwrap();
        assert_eq!(serde_json::from_str::<RunComment>(&wire).unwrap(), parsed);
    }
    let long = "x".repeat(MAX_RUN_COMMENT_CHARS + 1);
    for comment in [
        "",
        " ",
        " lead",
        "trail ",
        "two\nlines",
        "tab\there",
        "\u{1b}[31m",
        &long,
    ] {
        let error = comment.parse::<RunComment>().unwrap_err();
        assert!(
            error.starts_with("A verify comment is 1–200 characters"),
            "{error}"
        );
    }
}
#[test]
fn identities_validate_json_and_sql_edges() {
    for value in ["", ".", "..", "a/b", "a\\b", "a b", "a\n"] {
        assert!(value.parse::<SessionId>().is_err(), "{value:?}");
        assert!(value.parse::<RunId>().is_err());
        assert!(value.parse::<RequestId>().is_err());
        assert!(value.parse::<ExecutionId>().is_err());
    }
    for value in ["NuL", "LPT2.old", "Com1"] {
        assert!(value.parse::<SessionId>().is_err(), "{value:?}");
        assert!(value.parse::<RunId>().is_err());
        assert!(value.parse::<RequestId>().is_ok());
        assert!(value.parse::<ExecutionId>().is_ok());
    }
    assert!("legacy.session-1".parse::<SessionId>().is_ok());
    assert!("v1:Mixed_CASE.42".parse::<Fingerprint>().is_ok());
    assert!("x".repeat(128).parse::<Fingerprint>().is_ok());
    assert!("x".repeat(129).parse::<Fingerprint>().is_err());
    for value in ["f".repeat(63), "F".repeat(64), "g".repeat(64)] {
        assert!(value.parse::<ReuseKey>().is_err());
    }
    let key: ReuseKey = "a".repeat(64).parse().unwrap();
    assert_eq!(
        serde_json::to_string(&key).unwrap(),
        format!("\"{}\"", "a".repeat(64))
    );
    assert!(serde_json::from_str::<SessionId>("\"../escape\"").is_err());
    let db = rusqlite::Connection::open_in_memory().unwrap();
    assert!(
        db.query_row("SELECT '../escape'", [], |row| row.get::<_, RunId>(0))
            .is_err()
    );
}
#[test]
fn store_identity_boundaries_preserve_text_and_reject_invalid_inputs() {
    assert_eq!(
        serde_json::to_string(&"state".parse::<StateId>().unwrap()).unwrap(),
        "\"state\""
    );
    let store: StoreUrl = "https://reviews.example/path".parse().unwrap();
    assert_eq!(
        serde_json::to_string(&store).unwrap(),
        "\"https://reviews.example/path\""
    );
    for invalid in [
        "fixture",
        "file:///path",
        "https://user:secret@reviews.example/",
    ] {
        assert!(invalid.parse::<StoreUrl>().is_err());
    }
    for invalid in ["", "bad name", "../escape"] {
        assert!(invalid.parse::<TokenName>().is_err());
    }
    for invalid in ["F".repeat(64), "f".repeat(63)] {
        assert!(invalid.parse::<Sha256Digest>().is_err());
    }
    assert!("f".repeat(64).parse::<Sha256Digest>().is_ok());
    assert!("f".repeat(16).parse::<DigestPrefix>().is_ok());
    assert!("f".repeat(64).parse::<DigestPrefix>().is_err());
    assert_eq!(
        serde_json::to_string(&FailureCode::OwnerDied).unwrap(),
        "\"OWNER_DIED\""
    );
    assert!(BackendStopCode::try_from(FailureCode::Timeout).is_err());
    assert_eq!(
        BackendStopCode::try_from(FailureCode::Quota).unwrap(),
        BackendStopCode::Quota
    );
    assert!("UNKNOWN".parse::<FailureCode>().is_err());
    let db = rusqlite::Connection::open_in_memory().unwrap();
    assert!(
        db.query_row("SELECT 'bad name'", [], |row| row.get::<_, TokenName>(0))
            .is_err()
    );
}
#[test]
fn status_domains_retain_wire_names_and_reject_cross_domain_states() {
    assert_eq!(
        serde_json::to_string(&RunStatus::Incomplete).unwrap(),
        "\"INCOMPLETE\""
    );
    assert_eq!(
        serde_json::from_str::<RequestStatus>("\"WAITING_HUMAN\"").unwrap(),
        RequestStatus::WaitingHuman
    );
    assert!("QUEUED".parse::<ExecutionStatus>().is_err());
    assert!("QUEUED".parse::<RunStatus>().is_err());
    assert!("INCOMPLETE".parse::<RequestStatus>().is_err());
}
