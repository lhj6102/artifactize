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
    let sink = Sink::with_inventory(Inventory::default());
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
fn a_rotation_during_delivery_withholds_the_rest_of_the_projected_batch() {
    use std::cell::RefCell;
    const NEXT_KEY: &str = "newly-managed-credential";
    let inventory = RefCell::new(Inventory::default());
    let sink = Sink::with_inventory(Inventory::default());
    sink.finished(DeliveryKind::Text, Block::text(0), "first".into());
    sink.finished(DeliveryKind::Text, Block::text(1), NEXT_KEY.into());
    let mut observed = Vec::new();
    sink.deliver_using(1, 1, || inventory.borrow().clone(), &mut |delivery| {
        observed.push(delivery.text);
        *inventory.borrow_mut() = Inventory::new([NEXT_KEY.to_owned()]);
    });
    assert_eq!(observed, ["first"]);
}

#[test]
fn a_rotation_cannot_finish_a_longer_key_across_published_deltas() {
    const OLD: &str = "old-key!";
    const HEAD: &str = "replacement-key-";
    const MIDDLE: &str = "from-another-";
    const TAIL: &str = "process";
    let key = format!("{HEAD}{MIDDLE}{TAIL}");
    assert!(HEAD.len() > OLD.len());
    for initial in [Inventory::default(), Inventory::new([OLD.to_owned()])] {
        let sink = Sink::with_inventory(initial);
        let block = Block::text(0);
        sink.delta(DeliveryKind::Text, block.clone(), &format!("before {HEAD}"));
        let mut events = sink.take(1, 1);
        assert_eq!(events[0].text, format!("before {HEAD}"));

        let rotated = Inventory::new([key.clone()]);
        sink.delta(DeliveryKind::Text, block.clone(), MIDDLE);
        events.extend(sink.take_using(1, 1, || rotated.clone()));
        sink.delta(DeliveryKind::Text, block, &format!("{TAIL} after"));
        events.extend(sink.take(1, 1));
        sink.final_response(
            &[AssistantContent::text(format!("before {key} after"))],
            &rotated,
        );
        events.extend(sink.take(1, 1));
        let delivered: String = events.into_iter().map(|event| event.text).collect();
        assert!(!delivered.contains(&key));
        assert!(delivered.ends_with(" after"));
    }
}

#[test]
fn first_managed_key_cannot_complete_an_escaped_prefix_already_delivered() {
    const KEY: &str = "abcdefgh";
    const HEAD: &str = "%61%62%63%64%65%66";
    let sink = Sink::with_inventory(Inventory::default());
    sink.delta(DeliveryKind::Text, Block::text(0), HEAD);
    let mut events = sink.take(1, 1);
    assert_eq!(events[0].text, HEAD);

    let rotated = Inventory::new([KEY.to_owned()]);
    sink.delta(DeliveryKind::Text, Block::text(0), "gh after");
    events.extend(sink.take_using(1, 1, || rotated.clone()));
    sink.final_response(
        &[AssistantContent::text(format!("{HEAD}gh after"))],
        &rotated,
    );
    events.extend(sink.take(1, 1));
    let delivered: String = events.into_iter().map(|event| event.text).collect();
    assert!(!delivered.contains(&format!("{HEAD}gh")));
    assert!(!delivered.contains(KEY));
    assert!(!rotated.contains(&delivered));
    assert!(delivered.ends_with(" after"));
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
fn live_delivery_never_exposes_the_remainder_of_a_key_after_a_kind_switch() {
    let key = "fixture-cross-kind-stream-key";
    let (head, tail) = key.split_at(1);
    let text = (DeliveryKind::Text, Block::text(0));
    let summary = (DeliveryKind::Summary, Block::summary("fixture", 0));
    for (from, to) in [(text.clone(), summary.clone()), (summary, text)] {
        for drain_before_switch in [false, true] {
            let sink = Sink::with_inventory(Inventory::new([key.to_owned()]));
            sink.delta(from.0, from.1.clone(), &format!("before {head}"));
            let mut events = Vec::new();
            if drain_before_switch {
                events.extend(sink.take(1, 1));
            }
            sink.delta(to.0, to.1.clone(), &format!("{tail} after"));
            // An interleaved later run may not move ahead of the switch and
            // disprove the prefix before the second kind is examined.
            sink.delta(from.0, from.1.clone(), "later");
            events.extend(sink.take(1, 1));
            assert_eq!(events.len(), 1);
            assert_eq!(events[0].kind, from.0);
            assert_eq!(events[0].text, "before ");
        }
    }
}

#[test]
fn wire_summary_cannot_overtake_the_text_delta_that_holds_its_prefix() {
    for kind in ["response.output_text.delta", "response.refusal.delta"] {
        let sink = Sink::with_inventory(Inventory::new(["fixture-wire-key".to_owned()]));
        let mut observer = Observer::default();
        // The tap sees the entire chunk before rig returns the first text delta.
        let frames = format!(
            "data: {{\"type\":\"{kind}\",\"delta\":\"visible f\"}}\n\ndata: {{\"type\":\"response.reasoning_summary_text.delta\",\"item_id\":\"rs\",\"delta\":\"ixture-wire-key\"}}\n\n"
        );
        observer.push(frames.as_bytes(), &sink);
        sink.delta(DeliveryKind::Text, Block::text(0), "visible f");
        assert!(
            sink.take(1, 1)
                .iter()
                .all(|event| !event.text.contains("ixture-wire-key"))
        );
    }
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

#[test]
fn interleaved_deltas_and_completions_do_not_rejoin_a_literal_or_escaped_key() {
    use rig_core::message::Reasoning;

    const KEY: &str = "abcdefgh";
    let inventory = Inventory::new([KEY.into()]);
    for (head, middle, tail, spelling) in [
        ("ab", "def", "gh", KEY),
        ("a%", "63def", "gh", "a%62%63defgh"),
    ] {
        let head_end = if head == "ab" { "c" } else { "62%" };
        let sink = Sink::with_inventory(inventory.clone());
        let text_block = Block::text(0);
        let lead = format!("ordinary prefix {head}");
        sink.delta(DeliveryKind::Text, text_block.clone(), &lead);
        let mut events = sink.take(1, 1);
        sink.delta(DeliveryKind::Text, text_block, head_end);
        events.extend(sink.take(1, 1));
        sink.delta(DeliveryKind::Summary, Block::summary("fixture", 0), middle);
        events.extend(sink.take(1, 1));
        sink.delta(DeliveryKind::Text, Block::text(2), tail);
        events.extend(sink.take(1, 1));
        assert_eq!(events[0].text, "ordinary prefix ");
        sink.final_response(
            &[
                AssistantContent::text(format!("{lead}{head_end}")),
                AssistantContent::Reasoning(
                    Reasoning {
                        id: None,
                        content: vec![
                            ReasoningContent::Summary(middle.into()),
                            ReasoningContent::Encrypted("not part of the public view".into()),
                        ],
                    }
                    .sealed("fixture"),
                ),
                AssistantContent::text(tail),
            ],
            &inventory,
        );
        events.extend(sink.take(1, 1));
        let delivered: String = events.into_iter().map(|event| event.text).collect();
        assert!(!delivered.contains(KEY));
        assert!(!delivered.contains(spelling));
    }
}

#[test]
fn a_completion_does_not_finish_a_secret_at_the_end_of_a_published_delta() {
    let inventory = Inventory::new(["abcdefgh".into()]);
    let sink = Sink::with_inventory(inventory.clone());
    // The held final `a` disproves a match from `abc` in the original text,
    // but an append-only consumer has not received that final `a`.
    sink.delta(DeliveryKind::Text, Block::text(0), "defghabca");
    let mut events = sink.take(1, 1);
    assert_eq!(events[0].text, "defghabc");
    sink.final_response(&[AssistantContent::text("defghabca")], &inventory);
    events.extend(sink.take(1, 1));
    let delivered: String = events.into_iter().map(|event| event.text).collect();
    assert!(!delivered.contains("abcdefgh"));
}

#[test]
fn completed_events_from_separate_drains_cannot_finish_an_escaped_key() {
    let inventory = Inventory::new(["abcdefgh".into()]);
    let sink = Sink::with_inventory(inventory);
    sink.finished(DeliveryKind::Text, Block::text(0), "a%".into());
    let mut events = sink.take(1, 1);
    assert_eq!(events[0].text, "a%");
    sink.finished(
        DeliveryKind::Summary,
        Block::summary("fixture", 0),
        "62cdefgh".into(),
    );
    events.extend(sink.take(1, 1));
    assert!(
        events
            .iter()
            .all(|event| event.state == DeliveryState::Complete)
    );
    let delivered: String = events.into_iter().map(|event| event.text).collect();
    assert!(!delivered.contains("a%62cdefgh"));
}
