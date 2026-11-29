use super::*;
#[test]
fn legacy_metadata_round_trips_without_entering_numeric_totals() {
    let value = serde_json::json!({"inputTokens":17,"vendorDetail":{"cache":true},"invalid":-1});
    let usage: Usage = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(usage.len(), 1);
    assert_eq!(usage["inputTokens"], 17);
    assert_eq!(serde_json::to_value(usage).unwrap(), value);
}
