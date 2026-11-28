use crate::store::Request;
use serde_json::{Value, json};

fn wire(status: &str) -> Value {
    let request = crate::monitor::tests::request("app/check", status, json!({})).request;
    serde_json::to_value(request).unwrap()
}

#[test]
fn saved_request_verdict_and_error_data_cannot_contradict_the_state() {
    for (status, opposite) in [("GREEN", "RED"), ("RED", "GREEN")] {
        let valid = wire(status);
        assert!(serde_json::from_value::<Request>(valid.clone()).is_ok());
        for (field, value) in [
            ("result", Value::Null),
            ("result", json!({"verdict":opposite})),
            ("result", json!({"verdict":"ERROR"})),
            ("error", json!("failed")),
            ("errorCode", json!("SPAWN_FAILED")),
        ] {
            let mut invalid = valid.clone();
            invalid[field] = value;
            assert!(
                serde_json::from_value::<Request>(invalid).is_err(),
                "{status}: {field}"
            );
        }
    }
    let valid = wire("ERROR");
    let mut coded = valid.clone();
    coded["errorCode"] = json!("SPAWN_FAILED");
    assert!(serde_json::from_value::<Request>(coded).is_ok());
    for (field, value) in [
        ("error", Value::Null),
        ("result", json!({"verdict":"GREEN"})),
    ] {
        let mut invalid = valid.clone();
        invalid[field] = value;
        assert!(
            serde_json::from_value::<Request>(invalid).is_err(),
            "ERROR: {field}"
        );
    }
    for status in ["QUEUED", "RUNNING", "WAITING_HUMAN", "BLOCKED"] {
        let valid = wire(status);
        assert!(serde_json::from_value::<Request>(valid.clone()).is_ok());
        for (field, value) in [
            ("result", json!({"verdict":"GREEN"})),
            ("error", json!("failed")),
            ("errorCode", json!("SPAWN_FAILED")),
        ] {
            let mut invalid = valid.clone();
            invalid[field] = value;
            assert!(
                serde_json::from_value::<Request>(invalid).is_err(),
                "{status}: {field}"
            );
        }
    }
}
