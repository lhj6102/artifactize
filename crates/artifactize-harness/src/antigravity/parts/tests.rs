use super::*;
use crate::ImageMime;

/// What the CLI measures: the texts of a result, joined.
fn passed(output: &ToolOutput) -> String {
    output
        .content
        .iter()
        .filter_map(|block| match block {
            Content::Text(text) => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn result(content: Vec<Content>) -> ToolOutput {
    ToolOutput {
        failed: false,
        content,
    }
}

fn session() -> Parts {
    Parts::new(&with_continue(&[]))
}

/// Read a result to its end the way a model does: by the cursor each part names.
fn read_all(parts: &mut Parts, first: ToolOutput) -> Vec<ToolOutput> {
    let mut read = vec![first];
    while let Some((_, rest)) = passed(read.last().unwrap()).rsplit_once("cursor \"") {
        let cursor = rest.split('"').next().unwrap().to_owned();
        read.push(parts.read(&json!({ "cursor": cursor })));
    }
    read
}

/// The texts without the marker each part ends with.
fn unmarked(read: &[ToolOutput]) -> String {
    read.iter()
        .flat_map(|part| &part.content[..part.content.len() - 1])
        .map(|block| match block {
            Content::Text(text) => text.as_str(),
            _ => "",
        })
        .collect()
}

#[test]
fn a_result_within_the_limit_stays_as_it_is() {
    let mut parts = session();
    let text = "a".repeat(RESULT_BYTES - 1);
    let output = parts.first("read {}".into(), result(vec![Content::Text(text.clone())]));
    assert_eq!(passed(&output), text);
}

#[test]
fn a_long_result_arrives_whole_in_parts_within_the_limit() {
    let lines: String = (0..4000).map(|line| format!("줄 {line}: 값\r\n")).collect();
    let one_line = "가나다".repeat(9000);
    for text in [lines, one_line] {
        let mut parts = session();
        let first = parts.first("read {}".into(), result(vec![Content::Text(text.clone())]));
        let read = read_all(&mut parts, first);
        assert!(read.len() > 2);
        for part in &read {
            assert!(passed(part).len() <= RESULT_BYTES);
        }
        assert_eq!(unmarked(&read), text);
    }
}

#[test]
fn a_part_ends_after_a_line_when_it_can() {
    let text: String = (0..4000).map(|line| format!("line {line}\n")).collect();
    let mut parts = session();
    let first = parts.first("read {}".into(), result(vec![Content::Text(text)]));
    for part in read_all(&mut parts, first) {
        let Content::Text(text) = &part.content[0] else {
            panic!("a text part");
        };
        assert!(text.starts_with("line ") && text.ends_with('\n'));
    }
}

#[test]
fn the_blocks_of_one_result_count_together_and_keep_their_order() {
    let mut parts = session();
    let first = parts.first(
        "read {}".into(),
        result(vec![
            Content::Text("a".repeat(6000)),
            Content::Json(json!({"b": "b".repeat(6000)})),
            Content::Image {
                data: "aW1hZ2U=".into(),
                mime: ImageMime::Png,
            },
        ]),
    );
    let read = read_all(&mut parts, first);
    for part in &read {
        assert!(passed(part).len() <= RESULT_BYTES);
    }
    assert_eq!(
        unmarked(&read),
        format!("{}{{\"b\":\"{}\"}}", "a".repeat(6000), "b".repeat(6000))
    );
    let images = read
        .iter()
        .flat_map(|part| &part.content)
        .filter(|block| matches!(block, Content::Image { .. }))
        .count();
    assert_eq!(images, 1);
}

#[test]
fn every_part_of_a_failed_result_can_be_read_and_the_first_stays_failed() {
    let mut parts = session();
    let first = parts.first(
        "read {}".into(),
        ToolOutput {
            failed: true,
            content: vec![Content::Text("error\n".repeat(4000))],
        },
    );
    assert!(first.failed);
    assert!(read_all(&mut parts, first).len() > 2);
    assert!(parts.read(&json!({"cursor": "9-9"})).failed);
}

#[test]
fn a_projects_own_tool_keeps_its_name() {
    let declared = ToolDefinition {
        name: "continue_result".into(),
        description: String::new(),
        parameters: json!({"type": "object"}),
    };
    let tools = with_continue(&[declared]);
    assert_eq!(tools[1].name, "continue_result_");
    let parts = Parts::new(&tools);
    assert!(parts.reads("continue_result_") && !parts.reads("continue_result"));
}

/// Every message with unread parts, until there is none.
fn delivered(parts: &mut Parts, limit: usize) -> Vec<String> {
    std::iter::from_fn(|| match parts.rest(limit)? {
        Rest::Message(text) => Some(text),
        Rest::Image(call) => panic!("{call} returned an image"),
    })
    .collect()
}

#[test]
fn what_was_left_unread_is_delivered_once_within_the_message_limit() {
    const LIMIT: usize = 30_000;
    let line = |number: usize| format!("line {number}: 값\n");
    let text: String = (0..6000).map(line).collect();
    let mut parts = session();
    let first = parts.first("read {}".into(), result(vec![Content::Text(text.clone())]));
    // The model reads the third part and leaves the others.
    let third = parts.read(&json!({"cursor": "1-3"}));
    let messages = delivered(&mut parts, LIMIT);
    assert!(messages.len() > 1);
    assert!(messages.iter().all(|message| message.len() <= LIMIT));
    let seen = [unmarked(&[first, third]), messages.concat()].concat();
    for number in 0..6000 {
        assert_eq!(seen.matches(&line(number)).count(), 1, "line {number}");
    }
    assert!(delivered(&mut parts, LIMIT).is_empty());
}

#[test]
fn an_unread_image_is_not_passed_over() {
    let mut parts = session();
    parts.first(
        "look {}".into(),
        result(vec![
            Content::Text("a".repeat(RESULT_BYTES)),
            Content::Image {
                data: "aW1hZ2U=".into(),
                mime: ImageMime::Png,
            },
        ]),
    );
    assert!(matches!(parts.rest(100_000), Some(Rest::Image(call)) if call == "look {}"));
}
