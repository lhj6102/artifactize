use super::*;

fn edited(edits: Vec<DraftEdit>) -> Result<Draft, String> {
    let mut draft = Draft::default();
    for edit in edits {
        draft.edit(edit)?;
    }
    Ok(draft)
}

#[test]
fn green_takes_no_issues_and_red_needs_one() {
    let empty = Draft::default();
    assert_eq!(empty.readiness(Verdict::Green), Readiness::Ready);
    assert_eq!(
        empty.readiness(Verdict::Red),
        Readiness::Blocked(RED_WITHOUT_ISSUE.into())
    );
    let one = edited(vec![DraftEdit::AddIssue {
        text: "Fix the title".into(),
    }])
    .unwrap();
    assert_eq!(one.readiness(Verdict::Red), Readiness::Ready);
    assert_eq!(
        one.readiness(Verdict::Green),
        Readiness::Blocked(GREEN_WITH_ISSUES.into())
    );
    assert!(one.submission().is_err(), "no verdict chosen");
}

#[test]
fn issues_change_only_as_last_seen() {
    let mut draft = edited(vec![
        DraftEdit::AddIssue { text: "one".into() },
        DraftEdit::AddIssue { text: "two".into() },
    ])
    .unwrap();
    assert_eq!(
        draft.edit(DraftEdit::EditIssue {
            index: 0,
            previous: "two".into(),
            text: "x".into()
        }),
        Err(ISSUE_CHANGED.into())
    );
    draft
        .edit(DraftEdit::RemoveIssue {
            index: 0,
            previous: "one".into(),
        })
        .unwrap();
    assert_eq!(draft.issues, ["two"]);
    assert_eq!(
        draft.edit(DraftEdit::AddIssue { text: " ".into() }),
        Err(EMPTY_ISSUE.into())
    );
}
