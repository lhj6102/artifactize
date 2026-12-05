use super::*;
use crate::monitor::live::Project;

fn day(text: &str) -> Date {
    Date::parse(text, &time::format_description::well_known::Iso8601::DATE).unwrap()
}

fn run(on: &str, project: &str, tokens: Option<u64>) -> RunSpent {
    RunSpent {
        day: day(on),
        project: Label {
            project: project.into(),
            project_key: Some(Project::Git(format!("/work/{project}/.git").into())),
            branch: "main".into(),
        },
        tokens,
    }
}

fn counters(pairs: &[(&str, u64)]) -> BTreeMap<String, u64> {
    pairs
        .iter()
        .map(|(name, value)| ((*name).to_owned(), *value))
        .collect()
}

#[test]
fn spent_tokens_prefer_the_reported_total() {
    assert_eq!(
        spent_tokens(&counters(&[("totalTokens", 30), ("inputTokens", 10)])),
        Some(30)
    );
    assert_eq!(
        spent_tokens(&counters(&[("inputTokens", 10), ("outputTokens", 5)])),
        Some(15)
    );
    assert_eq!(spent_tokens(&counters(&[("outputTokens", 5)])), Some(5));
    assert_eq!(spent_tokens(&counters(&[("cacheReadTokens", 5)])), None);
}

#[test]
fn runs_sum_per_day_newest_first_and_per_project() {
    let runs = [
        run("2026-12-04", "shop", Some(100)),
        run("2026-12-05", "shop", Some(40)),
        run("2026-12-05", "docs", None),
        run("2026-12-05", "shop", Some(2)),
    ];
    let usage = sum(&runs, day("2026-12-05"));
    assert_eq!(usage.today, day("2026-12-05"));
    let days: Vec<_> = usage
        .days
        .iter()
        .map(|each| (each.day, each.spent.clone()))
        .collect();
    assert_eq!(
        days,
        [
            (
                day("2026-12-05"),
                EvalSpent {
                    runs: 3,
                    tokens: Some(42)
                }
            ),
            (
                day("2026-12-04"),
                EvalSpent {
                    runs: 1,
                    tokens: Some(100)
                }
            ),
        ]
    );
    let named = |projects: &[EvalProject]| {
        let mut named: Vec<_> = projects
            .iter()
            .map(|project| (project.project.clone(), project.spent.clone()))
            .collect();
        named.sort_by(|a, b| a.0.cmp(&b.0));
        named
    };
    assert_eq!(
        named(&usage.days[0].projects),
        [
            (
                "docs".into(),
                EvalSpent {
                    runs: 1,
                    tokens: None
                }
            ),
            (
                "shop".into(),
                EvalSpent {
                    runs: 2,
                    tokens: Some(42)
                }
            ),
        ],
        "a project whose Runs reported no tokens has none"
    );
    assert_eq!(
        named(&usage.projects),
        [
            (
                "docs".into(),
                EvalSpent {
                    runs: 1,
                    tokens: None
                }
            ),
            (
                "shop".into(),
                EvalSpent {
                    runs: 3,
                    tokens: Some(142)
                }
            ),
        ]
    );
    let none = sum(&[], day("2026-12-05"));
    assert!(none.days.is_empty() && none.projects.is_empty());
}
