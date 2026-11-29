use super::*;
use serde_json::{Value, json};
use std::time::Duration;

fn reference() -> SessionRef {
    SessionRef {
        producer: "alice@laptop".parse().unwrap(),
        state: "6f1c0a52-8d1e-4c43-9a55-31f6a7f2d0e4".parse().unwrap(),
        run_id: "run-Hq2b9X".parse().unwrap(),
        request_id: "run-Hq2b9X-3".parse().unwrap(),
        session_id: "0e8c7c2e-2a49-4b8e-9f7a-5d7a0c3b1f20".parse().unwrap(),
    }
}

#[test]
fn producer_identity_validates_at_the_session_wire_boundary() {
    let valid = serde_json::to_value(reference()).unwrap();
    for producer in [
        String::new(),
        "bad\nproducer".into(),
        "x".repeat(201),
        "é".repeat(101),
    ] {
        let mut wire = valid.clone();
        wire["producer"] = json!(producer);
        assert!(serde_json::from_value::<SessionRef>(wire).is_err());
    }
    for producer in [
        "name/with/slash@host".to_owned(),
        "x".repeat(200),
        "é".repeat(100),
    ] {
        let mut wire = valid.clone();
        wire["producer"] = json!(producer);
        let reference: SessionRef = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(serde_json::to_value(reference).unwrap(), wire);
    }
}

#[test]
fn references_round_trip_through_their_text_form() {
    let reference = reference();
    let text = reference.to_string();
    assert_eq!(
        text,
        "alice@laptop/6f1c0a52-8d1e-4c43-9a55-31f6a7f2d0e4/run-Hq2b9X/run-Hq2b9X-3/0e8c7c2e-2a49-4b8e-9f7a-5d7a0c3b1f20"
    );
    assert_eq!(SessionRef::parse(&text), Some(reference));
    // A producer may hold a slash; the ids never do.
    let odd = SessionRef {
        producer: "a/b@host".parse().unwrap(),
        ..self::reference()
    };
    assert_eq!(SessionRef::parse(&odd.to_string()), Some(odd));
    for text in [
        "run-Hq2b9X-3",
        "0e8c7c2e-2a49-4b8e-9f7a-5d7a0c3b1f20",
        "a/b/c/d",
        "alice@laptop/state/run/../session",
        "alice@laptop/state/run/request/",
        "alice@laptop/st ate/run/request/session",
    ] {
        assert_eq!(SessionRef::parse(text), None, "{text}");
    }
    assert!("..".parse::<crate::types::SessionId>().is_err());
    assert!("a/b".parse::<crate::types::SessionId>().is_err());
}

#[test]
fn calls_a_stopped_review_never_answered_are_answered_on_replay() {
    use rig_core::message::{ToolCall, ToolFunction, ToolName};
    let call = |id: &str| {
        ToolCall::from_wire(
            id,
            ToolFunction::new(ToolName::new("read").unwrap(), json!({})),
        )
    };
    let answer = Message::Assistant {
        id: None,
        content: vec![
            AssistantContent::ToolCall(call("c1")),
            AssistantContent::ToolCall(call("c2")),
        ],
    };
    let ran = Message::tool_results(vec![
        call("c1").result(vec![ToolResultContent::text("ran")]),
    ]);
    let root = crate::test_os::tempdir();
    let replay = |messages: &[&Message]| {
        let events: Vec<Value> = std::iter::once(json!({"kind":"review"}))
            .chain(
                messages
                    .iter()
                    .map(|message| json!({"kind":"message","message":message})),
            )
            .collect();
        let path = root.path().join("session.jsonl");
        let text = events
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::write(&path, text).unwrap();
        Conversation::load(&path)
            .unwrap()
            .unwrap()
            .history()
            .unwrap()
    };
    let results = |message: &Message| match message {
        Message::User { content } => content
            .iter()
            .map(|part| match part {
                UserContent::ToolResult(result) => {
                    (result.call.wire().into_owned(), json!(result.content))
                }
                _ => panic!("only tool results"),
            })
            .collect::<Vec<_>>(),
        _ => panic!("a user message"),
    };
    let not_run = json!([
        {"type":"text","text":"Not run: the review stopped before this tool call completed."},
    ]);
    // The budget stopped the second call: it is answered next to the first one's result.
    let history = replay(&[&answer, &ran]);
    assert_eq!(history.len(), 2);
    assert_eq!(
        results(&history[1]),
        [
            ("c1".to_owned(), json!([{"type":"text","text":"ran"}])),
            ("c2".to_owned(), not_run.clone())
        ]
    );
    // No call ran: every call is answered in a new message.
    let history = replay(&[&answer]);
    assert_eq!(history.len(), 2);
    assert_eq!(
        results(&history[1]),
        [
            ("c1".to_owned(), not_run.clone()),
            ("c2".to_owned(), not_run)
        ]
    );
}

#[test]
fn a_session_that_cannot_be_written_is_skipped() {
    let root = crate::test_os::tempdir();
    // The store's place is taken by a file, so the session cannot be created.
    let state = root.path().join("state");
    std::fs::create_dir(&state).unwrap();
    std::fs::write(directory(&state), "not a directory").unwrap();
    let reference = reference();
    let request = crate::monitor::tests::request(
        "app/check",
        "RUNNING",
        json!({"profile":{"kind":"agent","backend":"openai","model":"fixture"}}),
    );
    let saving = Saving {
        state: state.clone(),
        state_id: reference.state,
        producer: reference.producer,
    };
    let mut recorder = Recorder::new(Some(&saving), &request.request, &reference.session_id);
    recorder.start(Header {
        backend: Some(crate::config::Provider::Openai.into()),
        ..Header::default()
    });
    recorder.message(1, &Message::user("still recorded nowhere"), false);
    recorder.event(Kind::End(End::default()));
    assert!(recorder.reference().is_none());
    assert!(std::fs::metadata(directory(&state)).unwrap().is_file());
}
#[test]
fn jsonl_edges_keep_wire_events_and_reject_invalid_complete_records() {
    let root = crate::test_os::tempdir();
    let file = root.path().join("legacy.jsonl");
    let header = r#"{"kind":"review","version":1,"sessionId":"legacy.session","runId":"run-old","requestId":"run-old-1","backend":"openai","model":"fixture","reasoning":null,"parameters":{"vendor":true},"budgets":{"timeoutMs":1000,"maxToolCalls":null,"maxTokens":null},"tools":[],"unknownSavedField":7,"at":"2026-01-01T00:00:00Z"}"#;
    let message = r#"{"kind":"message","turn":1,"message":{"role":"user","content":[{"type":"text","text":"hello"}]},"at":"2026-01-01T00:00:01Z"}"#;
    std::fs::write(&file, format!("{header}\n{message}\n{{\"kind\":")).unwrap();
    let conversation = Conversation::load(&file).unwrap().unwrap();
    assert_eq!(conversation.events().len(), 1);
    assert_eq!(
        conversation.header().session_id.as_ref().unwrap().as_str(),
        "legacy.session"
    );
    assert_eq!(
        conversation.header().budgets.as_ref().unwrap().timeout_ms,
        Some(Duration::from_millis(1000))
    );
    assert_eq!(conversation.original[0].get(), header);
    assert_eq!(conversation.original[1].get(), message);
    assert_eq!(conversation.history().unwrap().len(), 1);
    for invalid in [
        r#"{"kind":"message","message":17}"#,
        r#"{"kind":"attempt","turn":"bad","attempt":1,"usage":{}}"#,
        r#"{"kind":"unknown"}"#,
    ] {
        std::fs::write(&file, format!("{header}\n{invalid}\n")).unwrap();
        assert!(Conversation::load(&file).is_err(), "{invalid}");
    }
    std::fs::write(&file, header.replace("legacy.session", "../escape")).unwrap();
    assert!(Conversation::load(&file).is_err());
}
