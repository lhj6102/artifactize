use super::*;

const TOKEN: &str = "azt_0123456789abcdef0123456789abcdef";

#[test]
fn text_holding_any_piece_of_a_credential_is_withheld() {
    let (head, tail) = TOKEN.split_at(12);
    for text in [
        format!("Bad request; Authorization: Bearer {TOKEN}"),
        // Split by a control character, which dropping control characters would rejoin.
        format!("Authorization: Bearer {head}\n{tail}"),
        format!("{head}\u{1b}[0m{tail}"),
        // At the clipping boundary: the piece before the clip is enough.
        format!("{}{TOKEN}", "x".repeat(295)),
        format!("{}{}", "x".repeat(299), &TOKEN[..8]),
        // Only a piece of it.
        format!("unknown field `{}`", &TOKEN[20..30]),
    ] {
        assert_eq!(
            server_text(&text, &[TOKEN], 300),
            "[withheld: it contained part of the credential sent]",
            "{text:?}"
        );
    }
}

#[test]
fn other_text_loses_control_characters_and_is_clipped() {
    assert_eq!(
        server_text("Unknown\u{7} schema.\n", &[TOKEN], 300),
        "Unknown schema."
    );
    assert_eq!(server_text(&"y".repeat(500), &[TOKEN], 300).len(), 300);
    // Seven characters of it are not a piece.
    assert_eq!(server_text(&TOKEN[..7], &[TOKEN], 300), &TOKEN[..7]);
    assert_eq!(server_text("plain", &[], 300), "plain");
    assert_eq!(
        server_text("ab", &["ab"], 300),
        "[withheld: it contained part of the credential sent]"
    );
}

#[test]
fn inventory_counts_characters_before_registering_escaped_spellings() {
    let short = "éééééé\n";
    let escaped = r"éééééé\n";
    let long = "éééééééé";
    let inventory = Inventory::new([short, long].map(str::to_owned));
    assert_eq!(inventory.scrub(short), short);
    assert_eq!(inventory.scrub(escaped), escaped);
    assert_eq!(inventory.scrub(long), REDACTED);
    assert_eq!(inventory.diagnostic(long, 100), WITHHELD);
}

#[test]
fn scrub_json_redacts_all_nested_values_and_object_keys() {
    let inventory = Inventory::new([
        "fixture-access-value".into(),
        "fixture-refresh-value".into(),
    ]);
    let mut payload = serde_json::json!({
        "unchanged": [17, "plain"],
        "fixture-access-value": [
            { "first": "Bearer fixture-refresh-value" },
            "echoed fixture-access-value and fixture-refresh-value",
        ],
    });
    assert!(inventory.scrub_json(&mut payload));
    assert_eq!(
        payload,
        serde_json::json!({
            "unchanged": [17, "plain"],
            "[REDACTED]": [
                { "first": "Bearer [REDACTED]" },
                "echoed [REDACTED] and [REDACTED]",
            ],
        })
    );
    assert!(!inventory.scrub_json(&mut payload));
}

#[test]
fn inventory_never_echoes_the_marker_or_debug_escaped_values() {
    let key = r#"fixture-quote"-slash\-key"#;
    let inventory = Inventory::new([key.to_owned(), REDACTED.to_owned()]);
    let escaped = format!("{key:?}");
    let escaped = escaped.trim_matches('"');
    let text = format!("prefix {escaped} and {REDACTED} end");
    let clean = inventory.scrub(&text);
    assert!(!clean.contains(key) && !clean.contains(escaped) && !clean.contains(REDACTED));
    assert!(clean.starts_with("prefix ") && clean.ends_with(" end"));
}

#[test]
fn redaction_sees_surrogate_pairs_and_escaped_slashes_in_nested_json() {
    let token = "fixture/\u{1f642}/secret";
    let inner = r#"{"fixture\/🙂\/secret":"fixture/🙂/secret"}"#;
    let text = serde_json::json!({"nested": inner}).to_string();
    let inventory = Inventory::new([token.into()]);
    let clean: serde_json::Value = serde_json::from_str(&inventory.scrub(&text)).unwrap();
    let clean: serde_json::Value = serde_json::from_str(clean["nested"].as_str().unwrap()).unwrap();
    assert_eq!(clean, serde_json::json!({"[REDACTED]":"[REDACTED]"}));
    assert!(!inventory.contains(&clean.to_string()));
}

#[test]
fn inventory_scrubs_mixed_percent_and_json_escape_layers() {
    let inventory = Inventory::new(["fixture-🙂-key".to_owned()]);
    let text = r"before fixture-%255CuD83D%5CuDE42-key after";
    // Each half of the Unicode scalar can arrive at a different escape layer.
    let clean = inventory.scrub(text);
    assert!(!clean.contains("DE42"));
    assert_eq!(clean, "before [REDACTED] after");
    assert_eq!(
        inventory.diagnostic("Proxy error: fixture-%f0%9f%99%82-key", 200),
        WITHHELD
    );
}
