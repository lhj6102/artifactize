use super::*;
use serde_json::json;

#[test]
fn edge_rejects_out_of_range_and_unknown_arguments_without_caller_validation() {
    for (builtin, value) in [
        (Builtin::Read, json!({"path":"notes", "offset":0})),
        (Builtin::Read, json!({"path":"notes", "limit":501})),
        (Builtin::List, json!({"limit":201})),
        (Builtin::Grep, json!({"pattern":"notes", "maxResults":0})),
        (Builtin::Glob, json!({"pattern":""})),
        (Builtin::Read, json!({"path":"../notes"})),
        (Builtin::List, json!({"path":"nested//notes"})),
        (Builtin::Glob, json!({"pattern":"../*"})),
        (Builtin::Grep, json!({"pattern":"["})),
        (Builtin::Grep, json!({"pattern":"notes", "glob":"../*"})),
        (Builtin::ViewImage, json!({"path":"image", "unknown":true})),
    ] {
        assert!(Input::parse(builtin, value).is_err());
    }
    let parsed = Input::parse(
        Builtin::Read,
        json!({"path":"notes", "offset":1.0, "limit":2.0}),
    )
    .unwrap();
    let Input::Read(input) = parsed else {
        panic!("expected a read input")
    };
    assert_eq!((input.offset, input.limit), (1, 2));
}
