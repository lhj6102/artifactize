//! What Agent evals spent on this machine over recent days: each Run's own summary
//! (`run_summary`, LIB-RUN-SUMMARY) is read as it is, never computed again, and the Runs are
//! summed per day the Run started and per project. Agent evals record tokens, not money, so
//! there is no cost to sum.

use std::{collections::BTreeMap, path::Path, sync::Mutex};

use time::{Date, OffsetDateTime};

use crate::{monitor::live::Label, types::RunId};

/// The tokens a Run's summary says it spent: its total when the agents reported one, else what
/// they read and wrote. `None` when they reported neither.
pub fn spent_tokens(spent: &BTreeMap<String, u64>) -> Option<u64> {
    spent.get("totalTokens").copied().or_else(|| {
        let input = spent.get("inputTokens").copied();
        let output = spent.get("outputTokens").copied();
        (input.is_some() || output.is_some())
            .then(|| input.unwrap_or(0).saturating_add(output.unwrap_or(0)))
    })
}

/// What some Runs' Agent evals spent.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EvalSpent {
    /// The Runs whose Agent evals ran here rather than reusing a result.
    pub runs: u64,
    /// Their tokens, `None` when none of them reported tokens.
    pub tokens: Option<u64>,
}

impl EvalSpent {
    fn add(&mut self, run: &RunSpent) {
        self.runs += 1;
        self.tokens = match (self.tokens, run.tokens) {
            (Some(sum), Some(tokens)) => Some(sum.saturating_add(tokens)),
            (sum, tokens) => sum.or(tokens),
        };
    }
}

/// What one project's Runs spent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvalProject {
    /// The project's name, its repository's or folder's.
    pub project: String,
    pub spent: EvalSpent,
}

/// What the Runs started on one day spent, in all and per project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvalDay {
    pub day: Date,
    pub spent: EvalSpent,
    pub projects: Vec<EvalProject>,
}

/// What Agent evals spent over the days of a window: per day, newest first, and per project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvalUsage {
    /// The window's last day, today on this machine's calendar.
    pub today: Date,
    pub days: Vec<EvalDay>,
    pub projects: Vec<EvalProject>,
}

/// One Run's spending, as its summary gives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunSpent {
    /// The day the Run started on this machine's calendar.
    pub day: Date,
    pub project: Label,
    pub tokens: Option<u64>,
}

impl RunSpent {
    /// What `view` spent, or `None` when no Agent eval of it ran here (none was selected, or
    /// every result was reused).
    pub fn of(view: &crate::store::RunView, now: OffsetDateTime) -> Option<Self> {
        let (summary, _) = super::run_summary(view, now);
        (summary.executed.agent > 0).then(|| Self {
            day: crate::platform::local_day(view.run.created_at.time()),
            project: Label::for_identity(&view.run.repo_path, &view.run.repository),
            tokens: spent_tokens(&summary.usage.usage),
        })
    }
}

/// Sum `runs` per day and per project, for the window ending `today`. Pure: which Runs fall in
/// the window is the caller's.
pub fn sum(runs: &[RunSpent], today: Date) -> EvalUsage {
    let mut days = BTreeMap::<std::cmp::Reverse<Date>, Vec<&RunSpent>>::new();
    for run in runs {
        days.entry(std::cmp::Reverse(run.day))
            .or_default()
            .push(run);
    }
    EvalUsage {
        days: days
            .into_iter()
            .map(|(std::cmp::Reverse(day), runs)| EvalDay {
                day,
                spent: spent(runs.iter().copied()),
                projects: by_project(runs.iter().copied()),
            })
            .collect(),
        projects: by_project(runs),
        today,
    }
}

fn spent<'a>(runs: impl IntoIterator<Item = &'a RunSpent>) -> EvalSpent {
    runs.into_iter()
        .fold(EvalSpent::default(), |mut spent, run| {
            spent.add(run);
            spent
        })
}

/// Per project, by its key, named as its newest listed Run names it.
fn by_project<'a>(runs: impl IntoIterator<Item = &'a RunSpent>) -> Vec<EvalProject> {
    let mut grouped = BTreeMap::<_, Vec<&RunSpent>>::new();
    for run in runs {
        grouped
            .entry(run.project.project_key.clone())
            .or_default()
            .push(run);
    }
    grouped
        .into_values()
        .map(|runs| EvalProject {
            project: runs
                .iter()
                .max_by_key(|run| run.day)
                .map(|run| run.project.project.clone())
                .unwrap_or_default(),
            spent: spent(runs),
        })
        .collect()
}

/// Reads what Agent evals spent. A Run that has ended never spends again, so what one spent is
/// kept after it is read once (both in memory and in `state.sqlite`'s `run_eval_usage` cache);
/// a Run still open is read again each time.
#[derive(Default)]
pub struct EvalUsageReader {
    ended: Mutex<BTreeMap<RunId, Option<RunSpent>>>,
}

impl EvalUsageReader {
    /// What the Runs started in the `days` days up to today (`now`'s day on this machine)
    /// spent. A Run whose record does not read is left out.
    pub async fn read(
        &self,
        state: &Path,
        now: OffsetDateTime,
        days: u16,
    ) -> Result<EvalUsage, String> {
        let today = crate::platform::local_day(now);
        let start = today
            .checked_sub(time::Duration::days(i64::from(days.max(1)) - 1))
            .unwrap_or(Date::MIN);
        let known = self.ended.lock().expect("ended Runs' spending").clone();
        let (spent, newly_known) =
            crate::store::usage_cache::read_eval_usage_window(state, start, today, &known).await?;
        if !newly_known.is_empty() {
            let mut ended = self.ended.lock().expect("ended Runs' spending");
            for (run_id, value) in newly_known {
                ended.insert(run_id, value);
            }
        }
        Ok(sum(&spent, today))
    }
}

#[cfg(test)]
mod tests;
