use super::*;

fn request() -> RequestId {
    "req-1".parse().unwrap()
}

fn drain(events: &mut Events) -> Vec<Kind> {
    std::iter::from_fn(|| events.try_recv().ok())
        .map(|event| event.kind)
        .collect()
}

fn line(stream: Stream, text: &str) -> Kind {
    Kind::Line {
        stream,
        text: text.into(),
    }
}

#[test]
fn output_arrives_as_lines_of_its_own_stream() {
    let (sink, mut events) = channel();
    let run = sink.start(&request(), "open", "notes");
    let mut out = run.lines(Stream::Stdout);
    let mut err = run.lines(Stream::Stderr);
    out.push(b"one\r\ntw");
    err.push(b"warn\n");
    out.push(b"o\nthree");
    out.finish();
    err.finish();
    run.end(End::Exited {
        code: Some(0),
        text: String::new(),
    });
    let kinds = drain(&mut events);
    assert!(matches!(&kinds[0], Kind::Start { operation, artifact, .. }
            if operation == "open" && artifact == "notes"));
    assert_eq!(
        kinds[1..],
        [
            line(Stream::Stdout, "one"),
            line(Stream::Stderr, "warn"),
            line(Stream::Stdout, "two"),
            line(Stream::Stdout, "three"),
            Kind::End(End::Exited {
                code: Some(0),
                text: String::new()
            }),
        ]
    );
}

#[test]
fn crlf_at_the_piece_boundary_does_not_add_a_blank_line() {
    for length in [LINE_BYTES - 1, LINE_BYTES] {
        let (sink, mut events) = channel();
        let run = sink.start(&request(), "dump", "app");
        let mut out = run.lines(Stream::Stdout);
        let text = "a".repeat(length);
        out.push(text.as_bytes());
        out.push(b"\r");
        out.push(b"\n\r\nlast");
        out.finish();
        assert_eq!(
            drain(&mut events)[1..],
            [
                line(Stream::Stdout, &text),
                line(Stream::Stdout, ""),
                line(Stream::Stdout, "last"),
            ]
        );
    }
}

#[test]
fn a_line_without_newline_shows_in_pieces_that_keep_characters_whole() {
    let (sink, mut events) = channel();
    let run = sink.start(&request(), "dump", "app");
    let mut out = run.lines(Stream::Stdout);
    let mut text = "a".repeat(LINE_BYTES - 1);
    text.push('é');
    out.push(text.as_bytes());
    let kinds = drain(&mut events);
    assert_eq!(
        kinds[1..],
        [line(Stream::Stdout, &"a".repeat(LINE_BYTES - 1))]
    );
    out.finish();
    assert_eq!(drain(&mut events), [line(Stream::Stdout, "é")]);
}

#[test]
fn a_run_shows_its_output_up_to_its_budget_then_says_the_rest_is_not_shown() {
    let (sink, mut events) = channel();
    let run = sink.start(&request(), "spew", "app");
    let chunk = format!("{}\n", "x".repeat(LINE_BYTES - 1));
    for _ in 0..(RUN_BYTES / (LINE_BYTES - 1) + 10) {
        run.lines(Stream::Stdout).push(chunk.as_bytes());
    }
    let kinds = drain(&mut events);
    let shown: usize = kinds
        .iter()
        .filter_map(|kind| match kind {
            Kind::Line {
                stream: Stream::Stdout,
                text,
            } => Some(text.len()),
            _ => None,
        })
        .sum();
    assert!(shown <= RUN_BYTES);
    assert_eq!(kinds.last(), Some(&line(Stream::Stderr, DROPPED)));
    assert_eq!(
        kinds
            .iter()
            .filter(|kind| **kind == line(Stream::Stderr, DROPPED))
            .count(),
        1
    );
}

#[test]
fn a_run_dropped_without_an_end_was_cancelled_and_a_closed_review_discards_lines() {
    let (sink, mut events) = channel();
    drop(sink.start(&request(), "slow", "app"));
    assert_eq!(drain(&mut events).last(), Some(&Kind::End(End::Cancelled)));
    let run = sink.start(&request(), "late", "app");
    drop(events);
    run.text(Stream::Stdout, "nobody reads this\n");
    run.end(End::Done);
}

#[test]
fn the_log_groups_lines_under_their_run_and_ignores_runs_it_never_saw_start() {
    let (sink, mut events) = channel();
    let first = sink.start(&request(), "launch", "app");
    let second = sink.start(&request(), "check", "lib");
    second.text(Stream::Stdout, "checked\n");
    second.end(End::Done);
    first.text(Stream::Stderr, "app says\n");
    let mut log = ToolLog::default();
    for event in std::iter::from_fn(|| events.try_recv().ok()) {
        log.apply(event);
    }
    let [launch, check] = log.entries() else {
        panic!("two entries: {log:?}");
    };
    assert_eq!(launch.lines, [(Stream::Stderr, "app says".to_owned())]);
    assert_eq!(launch.end, None);
    assert_eq!(check.lines, [(Stream::Stdout, "checked".to_owned())]);
    assert_eq!(check.end, Some(End::Done));
    log.clear();
    first.end(End::Done);
    log.apply(events.try_recv().unwrap());
    assert!(log.is_empty());
}

#[test]
fn end_lines_say_how_a_run_ended() {
    let exit = |code| End::Exited {
        code: Some(code),
        text: String::new(),
    };
    assert_eq!(exit(0).text(), "■ exit 0");
    assert!(!exit(0).error());
    assert_eq!(exit(2).text(), "■ exit 2");
    assert!(exit(2).error());
    assert_eq!(End::Launched.text(), "■ launched");
    assert_eq!(End::TimedOut.text(), "■ timed out");
    assert_eq!(End::Failed("no".into()).text(), "■ error: no");
    assert!(End::Cancelled.error());
    assert_eq!(
        start_text(time::Time::from_hms(9, 5, 7).unwrap(), "open", "notes"),
        "▶ 09:05:07 · open · notes"
    );
}
