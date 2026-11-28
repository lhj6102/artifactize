use super::*;

#[test]
fn public_summary_allowlist_survives_every_chunk_split_utf8_crlf_and_multiline_sse() {
    let frame = "\u{feff}event: response.reasoning_summary_text.delta\r\ndata: {\"type\":\"response.reasoning_summary_text.delta\",\r\ndata: \"item_id\":\"rs\",\"output_index\":0,\"summary_index\":1,\"delta\":\"공개 요약\"}\r\n\r\n";
    for split in 0..=frame.len() {
        let sink = Sink::default();
        let mut observer = Observer::default();
        observer.push(&frame.as_bytes()[..split], &sink);
        observer.push(&frame.as_bytes()[split..], &sink);
        let events = sink.take(2, 3);
        assert_eq!(events.len(), 1, "split {split}");
        assert_eq!(events[0].text, "공개 요약");
        assert!(matches!(&events[0].block, Block::Summary { index: 1, .. }));
    }
    let sink = Sink::default();
    let mut observer = Observer::default();
    observer.push(
        b"data: {\"type\":\"response.reasoning_text.delta\",\"delta\":\"private\"}\n\ndata: {\"type\":\"unknown\",\"encrypted_content\":\"private\"}\n\n",
        &sink,
    );
    assert!(sink.take(1, 1).is_empty());
}

#[tokio::test]
async fn concurrent_streams_deliver_only_to_their_scoped_sinks() {
    async fn stream(text: &str) {
        let frame = format!(
            "data: {{\"type\":\"response.reasoning_summary_text.delta\",\"item_id\":\"rs\",\"summary_index\":0,\"delta\":\"{text}\"}}\n\n"
        );
        crate::llm::tests::Server::run(
            vec![rig_core::test_utils::MockHttpResponse::success_typed(
                frame,
                "text/event-stream",
            )],
            async |server| {
                let request = Request::get(format!("{}/responses", server.base))
                    .body(Vec::<u8>::new())
                    .unwrap();
                let response = Tap::new(crate::llm::http_client().unwrap())
                    .send_streaming(request)
                    .await
                    .unwrap();
                let mut body = response.into_body();
                while let Some(chunk) = body.next().await {
                    chunk.unwrap();
                }
            },
        )
        .await;
    }

    let first = Sink::default();
    let second = Sink::default();
    tokio::join!(first.scope(stream("first")), second.scope(stream("second")));
    let first = first.take(1, 1);
    let second = second.take(1, 1);
    assert_eq!(first.len(), 1);
    assert_eq!(second.len(), 1);
    assert_eq!(first[0].text, "first");
    assert_eq!(second[0].text, "second");
}

#[test]
fn oversized_frame_does_not_prevent_later_summary_delivery() {
    let sink = Sink::default();
    let mut observer = Observer::default();
    observer.push(&vec![b'x'; FRAME_BYTES + FRAME_SLICE], &sink);
    observer.push(
        b"\n\ndata: {\"type\":\"response.reasoning_summary_text.delta\",\"item_id\":\"later\",\"summary_index\":0,\"delta\":\"recovered\"}\n\n",
        &sink,
    );
    assert_eq!(sink.take(1, 1)[0].text, "recovered");
}

#[test]
fn delivery_checks_rotated_credentials_and_joins_completed_text_items() {
    let key = "rotated-stream-credential";
    let inventory = Inventory::new([key.to_owned()]);
    let (first, last) = key.split_at(key.len() / 2);
    let sink = Sink::default();
    sink.delta(
        DeliveryKind::Text,
        Block::text(0),
        &format!("before {first}"),
    );
    let events = sink.take_using(1, 1, || inventory.clone());
    assert_eq!(events[0].text, "before ");
    sink.delta(DeliveryKind::Text, Block::text(1), &format!("{last} after"));
    assert!(sink.take_using(1, 1, || inventory.clone()).is_empty());
    let choice = [
        AssistantContent::text(format!("before {first}")),
        AssistantContent::text(format!("{last} after")),
    ];
    sink.final_response(&choice, &inventory);
    let text: String = sink
        .take_using(1, 1, || inventory)
        .into_iter()
        .map(|event| event.text)
        .collect();
    assert!(text.starts_with("before ") && text.ends_with(" after"));
    assert!(!text.contains(key));
}

#[test]
fn summary_deltas_and_completed_items_cannot_reassemble_a_credential() {
    use rig_core::message::Reasoning;

    let key = "fixture-reasoning-credential";
    let (head, tail) = key.split_at(key.len() / 2);
    let inventory = Inventory::new([key.to_owned()]);
    let sink = Sink::with_inventory(inventory.clone());
    let before = format!("before {head}");
    let after = format!("{tail} after");
    sink.delta(
        DeliveryKind::Summary,
        Block::summary("reasoning", 0),
        &before,
    );
    sink.delta(
        DeliveryKind::Summary,
        Block::summary("reasoning", 1),
        &after,
    );
    let streamed: String = sink
        .take(1, 1)
        .into_iter()
        .map(|event| event.text)
        .collect();
    assert_eq!(streamed, "before ");

    let reasoning = |id: &str, text: String| {
        AssistantContent::Reasoning(
            Reasoning {
                id: Some(id.into()),
                content: vec![ReasoningContent::Summary(text)],
            }
            .sealed("fixture"),
        )
    };
    sink.final_response(
        &[reasoning("reasoning", before), reasoning("second", after)],
        &inventory,
    );
    let completed: String = sink
        .take(1, 1)
        .into_iter()
        .map(|event| event.text)
        .collect();
    assert_eq!(completed, "before [REDACTED] after");
}

#[test]
fn completion_does_not_reassemble_credentials_across_delivery_kinds() {
    use rig_core::message::Reasoning;
    let key = "fixture-two-channel-key";
    let (head, tail) = key.split_at(key.len() / 2);
    let inventory = Inventory::new([key.to_owned()]);
    let sink = Sink::with_inventory(inventory.clone());
    sink.delta(
        DeliveryKind::Text,
        Block::text(0),
        &format!("before {head}"),
    );
    let live: String = sink
        .take(1, 1)
        .into_iter()
        .map(|event| event.text)
        .collect();
    sink.final_response(
        &[
            AssistantContent::text(format!("before {head}")),
            AssistantContent::Reasoning(
                Reasoning {
                    id: Some("fixture".into()),
                    content: vec![ReasoningContent::Summary(format!("{tail} after"))],
                }
                .sealed("fixture"),
            ),
        ],
        &inventory,
    );
    let complete: String = sink
        .take(1, 1)
        .into_iter()
        .map(|event| event.text)
        .collect();
    assert!(!format!("{live}{complete}").contains(key));
}

#[test]
fn completion_withholds_a_credential_split_across_text_reasoning_and_arguments() {
    use rig_core::message::{LocalCallId, Reasoning, ToolCall, ToolFunction, ToolName};

    let (head, middle, tail) = ("fixture-", "three-channel-", "credential");
    let inventory = Inventory::new([format!("{head}{middle}{tail}")]);
    let sink = Sink::with_inventory(inventory.clone());
    sink.final_response(
        &[
            AssistantContent::text(head),
            AssistantContent::Reasoning(
                Reasoning {
                    id: None,
                    content: vec![ReasoningContent::Summary(middle.into())],
                }
                .sealed("fixture"),
            ),
            AssistantContent::ToolCall(ToolCall::new(
                LocalCallId::new().into(),
                ToolFunction::new(
                    ToolName::new("fixture").unwrap(),
                    serde_json::json!({"nested":[tail]}),
                ),
            )),
        ],
        &inventory,
    );
    assert!(sink.take(1, 1).iter().all(|event| event.text.is_empty()));
}

#[test]
fn delivery_never_exports_provider_indices_containing_a_numeric_credential() {
    let sink = Sink::with_inventory(Inventory::new(["62839172".to_owned()]));
    let mut observer = Observer::default();
    observer.push(
        b"data: {\"type\":\"response.reasoning_summary_text.delta\",\"item_id\":\"rs\",\"summary_index\":62839172,\"delta\":\"protected metadata\"}\n\n",
        &sink,
    );
    assert!(!format!("{:?}", sink.take(1, 1)).contains("62839172"));
    observer.push(
        b"data: {\"type\":\"response.reasoning_summary_text.delta\",\"item_id\":\"rs\",\"summary_index\":1,\"delta\":\"ordinary summary\"}\n\n",
        &sink,
    );
    assert_eq!(sink.take(1, 1)[0].text, "ordinary summary");
}
