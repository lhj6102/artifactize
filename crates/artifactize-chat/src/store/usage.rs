//! What Chat's agents reported they cost (CC-USAGE). Every context usage report an agent sends
//! adds what its session's running cost rose by to one row per day, session, agent, project and
//! currency; a report without a cost keeps a row without one, so the agent and project are
//! listed with no cost rather than a guessed one. The rows outlive their session: what was
//! spent stays spent. Sums are computed from the rows by pure functions.

use std::collections::BTreeMap;

use artifactize_acp::UsageCost;
use artifactize_chat_client as client;
use rusqlite::{Connection, params};
use time::Date;

use super::{Error, Receipts};
use crate::types::SessionId;

/// Created on every open and never dropped, so a daemon of an older version keeps using a
/// state this one wrote. `currency` is empty for a report that named no cost, whose `amount`
/// stays 0.
pub(super) const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS chat_usage(
    day TEXT NOT NULL,
    session_id TEXT NOT NULL,
    agent TEXT NOT NULL,
    project TEXT NOT NULL,
    project_name TEXT NOT NULL,
    currency TEXT NOT NULL,
    amount REAL NOT NULL,
    PRIMARY KEY(day, session_id, agent, project, currency)
);";

/// A calendar day on the daemon's clock, written `YYYY-MM-DD` so that days sort as text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Day(Date);

impl Day {
    /// Today on this machine's calendar, the day usage is counted and summed on.
    pub(crate) fn today() -> Self {
        Self(crate::broker::now().local_day())
    }

    /// The first day of the per-day sums that end on `self` (UsageReport::DAYS days).
    fn window_start(self) -> Self {
        let back = time::Duration::days(i64::from(client::UsageReport::DAYS) - 1);
        Self(self.0.checked_sub(back).unwrap_or(Date::MIN))
    }
}

impl std::fmt::Display for Day {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{:04}-{:02}-{:02}",
            self.0.year(),
            u8::from(self.0.month()),
            self.0.day()
        )
    }
}

impl std::str::FromStr for Day {
    type Err = String;
    fn from_str(text: &str) -> Result<Self, String> {
        let bad = || format!("Invalid usage day {text:?}.");
        let mut parts = text.splitn(3, '-');
        let mut part = || parts.next().ok_or_else(bad);
        let (year, month, day) = (part()?, part()?, part()?);
        let year = year.parse().map_err(|_| bad())?;
        let month =
            time::Month::try_from(month.parse::<u8>().map_err(|_| bad())?).map_err(|_| bad())?;
        let day = day.parse().map_err(|_| bad())?;
        Date::from_calendar_date(year, month, day)
            .map(Self)
            .map_err(|_| bad())
    }
}

/// The project a report is counted under: its key, stable across checkouts of one repository,
/// and its name as a session's label shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Project {
    pub(crate) key: String,
    pub(crate) name: String,
}

impl Project {
    pub(crate) fn of(session: &crate::chat::Session) -> Result<Self, Error> {
        let label = session.label();
        Ok(Self {
            key: serde_json::to_string(&label.project_key)?,
            name: label.project,
        })
    }
}

/// One context usage report, as it is counted.
pub(crate) struct Report<'a> {
    pub(crate) day: Day,
    pub(crate) session: &'a SessionId,
    pub(crate) agent: &'a str,
    pub(crate) project: &'a Project,
    /// What the report adds, in the currency it names; `None` when it names no cost.
    pub(crate) spent: Option<UsageCost>,
}

/// What a report adds to the sums: how far the session's running cost rose since the cost
/// counted last. A cost in another currency, or one that fell (the agent counts over, as a new
/// process for a loaded session does), counts in full.
pub(crate) fn rise(counted: Option<&UsageCost>, reported: &UsageCost) -> UsageCost {
    let amount = match counted {
        Some(before)
            if before.currency == reported.currency && reported.amount >= before.amount =>
        {
            reported.amount - before.amount
        }
        _ => reported.amount,
    };
    UsageCost {
        amount,
        currency: reported.currency.clone(),
    }
}

/// Add one report to its row, inside the caller's transaction.
pub(crate) fn record(db: &Connection, report: &Report<'_>) -> Result<(), Error> {
    let (currency, amount) = report
        .spent
        .as_ref()
        .map_or(("", 0.0), |cost| (cost.currency.as_str(), cost.amount));
    db.execute(
        "INSERT INTO chat_usage(day,session_id,agent,project,project_name,currency,amount) \
         VALUES (?,?,?,?,?,?,?) \
         ON CONFLICT(day,session_id,agent,project,currency) \
         DO UPDATE SET amount=amount+excluded.amount, project_name=excluded.project_name",
        params![
            report.day.to_string(),
            report.session,
            report.agent,
            report.project.key,
            report.project.name,
            currency,
            amount
        ],
    )?;
    Ok(())
}

/// One saved row.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Row {
    pub(crate) day: Day,
    pub(crate) session: String,
    pub(crate) agent: String,
    pub(crate) project: Project,
    pub(crate) cost: Option<UsageCost>,
}

fn rows(db: &Connection) -> Result<Vec<Row>, Error> {
    let mut statement = db.prepare(
        "SELECT day,session_id,agent,project,project_name,currency,amount FROM chat_usage",
    )?;
    let raw = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, f64>(6)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    raw.into_iter()
        .map(|(day, session, agent, key, name, currency, amount)| {
            Ok(Row {
                day: day.parse().map_err(Error::Invalid)?,
                session,
                agent,
                project: Project { key, name },
                cost: (!currency.is_empty()).then_some(UsageCost { amount, currency }),
            })
        })
        .collect()
}

/// The sums of `rows`, one per currency in the currencies' order; none for rows without cost.
fn spent<'a>(rows: impl IntoIterator<Item = &'a Row>) -> client::Spent {
    let mut sums = BTreeMap::<&str, f64>::new();
    for cost in rows.into_iter().filter_map(|row| row.cost.as_ref()) {
        *sums.entry(cost.currency.as_str()).or_default() += cost.amount;
    }
    client::Spent {
        cost: sums
            .into_iter()
            .map(|(currency, amount)| client::UsageCost {
                amount,
                currency: currency.to_owned(),
            })
            .collect(),
    }
}

/// The rows grouped by `key`, in the key's order.
fn grouped<'a, K: Ord>(
    rows: impl IntoIterator<Item = &'a Row>,
    key: impl Fn(&Row) -> K,
) -> BTreeMap<K, Vec<&'a Row>> {
    let mut groups = BTreeMap::<K, Vec<&Row>>::new();
    for row in rows {
        groups.entry(key(row)).or_default().push(row);
    }
    groups
}

/// A project's name as its newest row gives it.
fn project_name(rows: &[&Row]) -> String {
    rows.iter()
        .max_by_key(|row| row.day)
        .map(|row| row.project.name.clone())
        .unwrap_or_default()
}

/// What the days of the window ending `today` received: totals per agent and per project, and
/// per day, newest first. `name` gives an agent's display name.
pub(crate) fn report(
    rows: &[Row],
    today: Day,
    name: impl Fn(&str) -> String,
) -> client::UsageReport {
    let window = today.window_start()..=today;
    let recent: Vec<&Row> = rows
        .iter()
        .filter(|row| window.contains(&row.day))
        .collect();
    let agents = grouped(recent.iter().copied(), |row| name(&row.agent))
        .into_iter()
        .map(|(name, rows)| client::UsageTotal {
            name,
            spent: spent(rows),
        })
        .collect();
    let projects = grouped(recent.iter().copied(), |row| row.project.key.clone())
        .into_values()
        .map(|rows| client::UsageTotal {
            name: project_name(&rows),
            spent: spent(rows),
        })
        .collect();
    let days = grouped(recent, |row| std::cmp::Reverse(row.day))
        .into_iter()
        .map(|(std::cmp::Reverse(day), rows)| client::UsageDay {
            day: day.to_string(),
            spent: spent(rows.iter().copied()),
            entries: grouped(rows.iter().copied(), |row| {
                (name(&row.agent), row.project.key.clone())
            })
            .into_iter()
            .map(|((agent, _), rows)| client::UsageEntry {
                agent,
                project: project_name(&rows),
                spent: spent(rows),
            })
            .collect(),
        })
        .collect();
    client::UsageReport {
        today: today.to_string(),
        agents,
        projects,
        days,
    }
}

/// What the popover of `session`, now in `project`, sums.
pub(crate) fn session_usage(
    rows: &[Row],
    session: &SessionId,
    project: &Project,
    today: Day,
) -> client::SessionUsage {
    client::SessionUsage {
        session: spent(rows.iter().filter(|row| row.session == session.as_str())),
        today: spent(rows.iter().filter(|row| row.day == today)),
        project: project.name.clone(),
        project_spent: spent(rows.iter().filter(|row| row.project.key == project.key)),
    }
}

impl Receipts {
    /// Every row, for a report or a session's popover.
    pub(crate) async fn usage_rows(&self) -> Result<Vec<Row>, String> {
        self.call(|db| {
            let transaction = db.transaction()?;
            let rows = rows(&transaction)?;
            transaction.commit()?;
            Ok::<_, Error>(rows)
        })
        .await
    }
}

#[cfg(test)]
mod tests;
