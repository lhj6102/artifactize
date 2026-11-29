use super::Submission;
use crate::runtime::Verdict;
use serde_json::json;

#[test]
fn green_approves_without_issues_and_red_lists_them() {
    for (value, verdict) in [
        (json!({"verdict":"GREEN","issues":[]}), Verdict::Green),
        (
            json!({"verdict":"RED","issues":["needs work"]}),
            Verdict::Red,
        ),
    ] {
        let submitted = Submission::try_from(value.clone()).unwrap();
        assert_eq!(submitted.verdict(), verdict);
        assert_eq!(submitted.to_json(), value);
    }
    for invalid in [
        json!({"issues":[]}),
        json!({"verdict":"ERROR"}),
        json!({"verdict":"GREEN","approved":true}),
        json!({"verdict":"GREEN","issues":["still a problem"]}),
        json!({"verdict":"RED"}),
        json!({"verdict":"RED","issues":["  "]}),
    ] {
        assert!(Submission::try_from(invalid.clone()).is_err(), "{invalid}");
    }
}
