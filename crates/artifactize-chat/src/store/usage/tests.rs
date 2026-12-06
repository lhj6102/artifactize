use super::*;

fn day(text: &str) -> Day {
    text.parse().unwrap()
}

fn usd(amount: f64) -> UsageCost {
    UsageCost {
        amount,
        currency: "USD".into(),
    }
}

fn project(name: &str) -> Project {
    Project {
        key: format!("{{\"git\":\"/work/{name}/.git\"}}"),
        name: name.into(),
    }
}

fn row(on: &str, session: &str, agent: &str, name: &str, cost: Option<UsageCost>) -> Row {
    Row {
        day: day(on),
        session: session.into(),
        agent: agent.into(),
        project: project(name),
        cost,
    }
}

fn amounts(spent: &client::Spent) -> Vec<(String, f64)> {
    spent
        .cost
        .iter()
        .map(|cost| (cost.currency.clone(), cost.amount))
        .collect()
}

#[test]
fn a_report_adds_only_what_the_running_cost_rose_by() {
    assert_eq!(
        rise(None, &usd(0.5)),
        usd(0.5),
        "the first report counts in full"
    );
    assert_eq!(rise(Some(&usd(0.5)), &usd(0.75)), usd(0.25));
    assert_eq!(
        rise(Some(&usd(0.75)), &usd(0.75)),
        usd(0.0),
        "a repeated report adds nothing"
    );
    assert_eq!(
        rise(Some(&usd(0.75)), &usd(0.1)),
        usd(0.1),
        "an agent that counts over counts from its new total"
    );
    let credits = UsageCost {
        amount: 3.0,
        currency: "credits".into(),
    };
    assert_eq!(
        rise(Some(&usd(0.75)), &credits),
        credits,
        "another currency counts in full"
    );
}

#[test]
fn days_read_back_as_written_and_reject_other_text() {
    assert_eq!(day("2026-12-05").to_string(), "2026-12-05");
    assert_eq!(day("0999-01-09").to_string(), "0999-01-09");
    for bad in ["", "2026-13-01", "2026-02-30", "2026-12", "today"] {
        assert!(bad.parse::<Day>().is_err(), "{bad:?} is not a day");
    }
}

#[test]
fn the_report_sums_the_recent_days_per_agent_per_project_and_per_day() {
    let rows = [
        row("2026-12-05", "s1", "claude", "shop", Some(usd(0.25))),
        row("2026-12-05", "s2", "codex", "shop", Some(usd(1.0))),
        row("2026-12-04", "s1", "claude", "shop", Some(usd(0.5))),
        row("2026-12-04", "s3", "pi", "docs", None),
        // Older than the window: in no sum.
        row("2026-10-01", "s4", "claude", "docs", Some(usd(2.0))),
    ];
    let report = report(&rows, day("2026-12-05"), |agent| match agent {
        "claude" => "Claude".into(),
        other => other.into(),
    });
    assert_eq!(report.today, "2026-12-05");
    let totals = |totals: &[client::UsageTotal]| {
        totals
            .iter()
            .map(|total| (total.name.clone(), amounts(&total.spent)))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        totals(&report.agents),
        [
            ("Claude".into(), vec![("USD".into(), 0.75)]),
            ("codex".into(), vec![("USD".into(), 1.0)]),
            ("pi".into(), vec![]),
        ]
    );
    let mut projects = totals(&report.projects);
    projects.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        projects,
        [
            ("docs".into(), vec![]),
            ("shop".into(), vec![("USD".into(), 1.75)]),
        ]
    );
    let days: Vec<_> = report
        .days
        .iter()
        .map(|each| (each.day.as_str(), amounts(&each.spent)))
        .collect();
    assert_eq!(
        days,
        [
            ("2026-12-05", vec![("USD".into(), 1.25)]),
            ("2026-12-04", vec![("USD".into(), 0.5)]),
        ],
        "newest first, only days within the window"
    );
    let entries: Vec<_> = report.days[1]
        .entries
        .iter()
        .map(|entry| {
            (
                entry.agent.as_str(),
                entry.project.as_str(),
                amounts(&entry.spent),
            )
        })
        .collect();
    assert_eq!(
        entries,
        [
            ("Claude", "shop", vec![("USD".into(), 0.5)]),
            ("pi", "docs", vec![]),
        ],
        "an agent that named no cost is listed without one"
    );
}

#[test]
fn the_window_holds_exactly_the_last_days() {
    let today = day("2026-12-30");
    let rows = [
        row("2026-12-01", "s", "claude", "shop", Some(usd(1.0))),
        row("2026-11-30", "s", "claude", "shop", Some(usd(1.0))),
    ];
    let report = report(&rows, today, str::to_owned);
    let shown: Vec<_> = report.days.iter().map(|each| each.day.as_str()).collect();
    assert_eq!(client::UsageReport::DAYS, 30);
    assert_eq!(shown, ["2026-12-01"], "30 days with today start on the 1st");
}

#[test]
fn a_session_sums_itself_today_and_its_project() {
    let rows = [
        row("2026-12-05", "s1", "claude", "shop", Some(usd(0.25))),
        row("2026-12-04", "s1", "claude", "shop", Some(usd(0.5))),
        row("2026-12-05", "s2", "codex", "docs", Some(usd(1.0))),
        row("2026-12-03", "s3", "codex", "shop", Some(usd(2.0))),
    ];
    let session: SessionId = "s1".parse().unwrap();
    let usage = session_usage(&rows, &session, &project("shop"), day("2026-12-05"));
    assert_eq!(amounts(&usage.session), [("USD".into(), 0.75)]);
    assert_eq!(amounts(&usage.today), [("USD".into(), 1.25)]);
    assert_eq!(usage.project, "shop");
    assert_eq!(amounts(&usage.project_spent), [("USD".into(), 2.75)]);
    let unknown: SessionId = "s9".parse().unwrap();
    let none = session_usage(&[], &unknown, &project("shop"), day("2026-12-05"));
    assert!(
        none.session.cost.is_empty() && none.today.cost.is_empty(),
        "nothing is guessed"
    );
}

#[test]
fn recorded_reports_accumulate_in_their_rows() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(SCHEMA).unwrap();
    db.execute_batch(SCHEMA).unwrap();
    let session: SessionId = "s1".parse().unwrap();
    let shop = project("shop");
    let report = |on: &str, spent: Option<UsageCost>| Report {
        day: day(on),
        session: &session,
        agent: "claude",
        project: &shop,
        spent,
    };
    for each in [
        report("2026-12-05", Some(usd(0.25))),
        report("2026-12-05", Some(usd(0.5))),
        report("2026-12-05", None),
        report("2026-12-06", Some(usd(1.0))),
    ] {
        record(&db, &each).unwrap();
    }
    let mut saved = rows(&db).unwrap();
    saved.sort_by_key(|row| (row.day, row.cost.is_some()));
    assert_eq!(
        saved,
        [
            row("2026-12-05", "s1", "claude", "shop", None),
            row("2026-12-05", "s1", "claude", "shop", Some(usd(0.75))),
            row("2026-12-06", "s1", "claude", "shop", Some(usd(1.0))),
        ]
    );
}
