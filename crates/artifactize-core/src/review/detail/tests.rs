use super::meta;
use crate::test_request::request;
use serde_json::json;

#[test]
fn human_detail_metadata_identifies_waiting_and_completed_requests() {
    for (status, expected) in [
        (
            "WAITING_HUMAN",
            "Request run-1-app-signoff · WAITING_HUMAN · unclaimed · waiting 0s",
        ),
        ("GREEN", "Request run-1-app-signoff · GREEN"),
    ] {
        let view = request(
            "app/signoff",
            status,
            json!({
                "profile":{"kind":"human"},
                "requestedProfile":{"kind":"human"}
            }),
        );
        assert_eq!(
            meta(&view, "alice", view.request.created_at.time()),
            expected
        );
    }
}
