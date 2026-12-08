//! HTTP lookup shape errors remain per-entry, never poison a valid neighbor.
use super::*;
use crate::llm::tests::Server;
use rig_core::test_utils::MockHttpResponse;

#[tokio::test]
async fn malformed_lookup_entries_are_typed_errors_next_to_valid_records() {
    let valid = "b".repeat(64);
    let invalid = "a".repeat(64);
    let mismatched = "c".repeat(64);
    let good = json!({
        "schema":3,
        "key":valid,
        "evalDefHash":"b".repeat(64),
        "fingerprints":{},
        "verdict":"GREEN",
        "evalId":"app/check",
        "runId":"run-1",
        "requestId":"run-1-1",
        "executionId":"execution-1",
        "profile":{"kind":"runtime","command":crate::test_os::true_program(),"args":[]},
        "result":{"verdict":"GREEN","kind":"runtime","issues":[]},
        "usage":null,
        "startedAt":"2026-01-01T00:00:00Z",
        "completedAt":"2026-01-01T00:00:01Z",
    });
    let body =
        json!({"records":{(invalid.as_str()):{"unexpected":"shape"},(valid.as_str()):good,(mismatched.as_str()):good}}).to_string();
    Server::run(vec![MockHttpResponse::success(body)], async |server| {
        let remote = Remote {
            url: parse_url(&server.base).unwrap(),
            share: Share::Summary,
            team_id: None,
            token: state::Credential::Environment(
                "fixture-only-token".to_owned().try_into().unwrap(),
            ),
            client: OnceLock::new(),
        };
        let entries = remote
            .lookup(
                "fixture",
                &[
                    invalid.parse().unwrap(),
                    valid.parse().unwrap(),
                    mismatched.parse().unwrap(),
                ],
            )
            .await
            .unwrap();
        assert_eq!(entries.len(), 3);
        assert!(entries[0].is_err());
        assert_eq!(entries[1].as_ref().unwrap().request_id.as_str(), "run-1-1");
        assert!(entries[2].is_err());
    })
    .await;
}
