use super::*;
#[test]
fn typed_discard_rejects_number_overflow_and_excessive_nesting() {
    for input in [
        "1e400",
        "{\"unknown\":[1e400]}",
        "{\"number\":1e400,\"number\":null}",
    ] {
        assert!(serde_json::from_str::<Ignored>(input).is_err());
    }
    for input in [
        "18446744073709551616",
        "-9223372036854775809",
        "{\"unknown\":[null,true,0,1.5,\"s\"]}",
    ] {
        assert!(serde_json::from_str::<Ignored>(input).is_ok());
    }
    let deep = format!("{}null{}", "[".repeat(200), "]".repeat(200));
    assert!(serde_json::from_str::<Ignored>(&deep).is_err());
}
