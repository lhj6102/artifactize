/// A timestamp's saved text, or `None` when it is not a sortable time.
fn sortable(value: &str) -> Option<String> {
    value
        .parse::<crate::types::Timestamp>()
        .ok()
        .map(|time| time.to_string())
}
#[test]
fn sortable_rfc3339_year_bounds_keep_fixed_width_utc_text() {
    assert_eq!(
        sortable("0000-01-01T00:00:00Z").as_deref(),
        Some("0000-01-01T00:00:00.000000000Z")
    );
    assert_eq!(
        sortable("9999-12-31T23:59:59Z").as_deref(),
        Some("9999-12-31T23:59:59.000000000Z")
    );
    assert_eq!(sortable("0000-01-01T00:00:00+01:00"), None);
    assert_eq!(sortable("10000-01-01T00:00:00Z"), None);
}
#[test]
fn sortable_rejects_utc_offset_overflow_without_panicking() {
    assert_eq!(sortable("9999-12-31T23:59:59-01:00"), None);
    assert_eq!(sortable("0000-01-01T00:00:00+01:00"), None);
    assert_eq!(sortable("9999-12-31T23:59:59+24:00"), None);
    assert_eq!(sortable("0000-01-01T00:00:00-24:00"), None);
    assert_eq!(
        sortable("9999-12-31T22:59:59-01:00").as_deref(),
        Some("9999-12-31T23:59:59.000000000Z")
    );
    assert_eq!(
        sortable("0000-01-01T01:00:00+01:00").as_deref(),
        Some("0000-01-01T00:00:00.000000000Z")
    );
}
