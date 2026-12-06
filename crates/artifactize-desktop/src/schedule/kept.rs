//! The schedules as this app keeps them (J-SET-SCHEDULE, J-SET-SCHEDULE-RUNS): each one's
//! branch, rule and choices, how far its times were handled, and its newest history. Pure: what
//! a time does is decided here from the instant and zone the caller passes (F-PURE-CORE); the
//! file and the Runs are the caller's.
use super::rule::Rule;
use crate::browse::BranchKey;
use artifactize_core::types::{RunId, SessionId};
use jiff::{SignedDuration, Timestamp, tz::TimeZone};
use serde::{Deserialize, Serialize};

/// How many entries a schedule's history keeps, newest first: two weeks of a daily schedule,
/// and a short list to read.
pub const HISTORY: usize = 14;

/// How late a time may be found and still run. The app looks at least once a minute while it
/// runs; a time found later than this was slept through (the machine was suspended), and is
/// noted as missed rather than run long after the person expected it.
pub const GRACE: SignedDuration = SignedDuration::from_mins(10);

/// A schedule's name among the kept ones: when it was made, in milliseconds, which also keeps a
/// new schedule's Runs apart from those of a removed one.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ScheduleId(String);

impl TryFrom<String> for ScheduleId {
    type Error = String;
    fn try_from(text: String) -> Result<Self, String> {
        text.parse()
    }
}

impl From<ScheduleId> for String {
    fn from(id: ScheduleId) -> Self {
        id.0
    }
}

impl ScheduleId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The most digits a schedule's name has: those of the largest `u64`, which holds any
/// millisecond the app will see.
const ID_DIGITS: usize = 20;

impl std::str::FromStr for ScheduleId {
    type Err = String;
    fn from_str(text: &str) -> Result<Self, String> {
        if !text.is_empty()
            && text.len() <= ID_DIGITS
            && text.bytes().all(|byte| byte.is_ascii_digit())
        {
            Ok(Self(text.to_owned()))
        } else {
            Err(format!("`{text}` names no schedule."))
        }
    }
}

/// How a scheduled Run ended, once it did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Ended {
    Green,
    Yellow,
    Red,
    Error,
    Incomplete,
    Cancelled,
}

impl Ended {
    /// A Run that failed: the ones a notification and a fix are for.
    pub fn failed(self) -> bool {
        matches!(self, Self::Red | Self::Error)
    }
}

/// What asking an agent to fix a failed Run came to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Fix {
    /// A Chat session was opened with the Run attached, and the agent asked.
    Asked { session: SessionId, title: String },
    /// Why no agent was asked.
    Unasked { reason: String },
}

/// What one time of a schedule came to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Happened {
    /// The time passed while the app was closed, or while the machine slept.
    Missed,
    /// The Run could not be started, and why.
    Unstarted { reason: String },
    /// A Run was started; `by_hand` when a person asked for it with Run now.
    Run {
        run: RunId,
        by_hand: bool,
        ended: Option<Ended>,
        fix: Option<Fix>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// The time it was for: the rule's time, or when Run now was asked.
    pub at: Timestamp,
    pub happened: Happened,
}

/// One schedule: verify `--all` on a branch at the times of its rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Schedule {
    pub id: ScheduleId,
    pub branch: BranchKey,
    /// The project and branch as Verify names them, when the schedule was saved.
    pub project: String,
    pub name: String,
    pub rule: Rule,
    pub on: bool,
    /// Ask an agent in a new Chat session to fix a Run that ends RED or ERROR.
    pub fix: bool,
    /// Every time of the rule up to this instant was handled: run, missed, or passed while off.
    pub through: Timestamp,
    /// Newest first, at most [`HISTORY`].
    pub history: Vec<Entry>,
}

impl Schedule {
    /// The next time it runs after `now`, while it is on.
    pub fn next(&self, now: Timestamp, zone: &TimeZone) -> Option<Timestamp> {
        self.on
            .then(|| self.rule.next(now.max(self.through), zone))
            .flatten()
    }

    fn note(&mut self, entry: Entry) {
        self.history.insert(0, entry);
        self.history.truncate(HISTORY);
    }
}

/// A new schedule or a changed one, as a person saved it.
#[derive(Debug, Clone)]
pub struct Edit {
    pub id: Option<ScheduleId>,
    pub branch: BranchKey,
    pub project: String,
    pub name: String,
    pub rule: Rule,
    pub fix: bool,
}

/// Every schedule of this app, in the order they were made.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Kept {
    pub schedules: Vec<Schedule>,
}

/// Why a time is due now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Due {
    pub schedule: ScheduleId,
    pub at: Timestamp,
}

impl Kept {
    pub fn get(&self, id: &ScheduleId) -> Option<&Schedule> {
        self.schedules.iter().find(|schedule| &schedule.id == id)
    }

    fn get_mut(&mut self, id: &ScheduleId) -> Result<&mut Schedule, String> {
        self.schedules
            .iter_mut()
            .find(|schedule| &schedule.id == id)
            .ok_or_else(|| "This schedule no longer exists.".to_owned())
    }

    /// Handle every time due by `now`. The app's first look after it started (`started`) finds
    /// times that passed while it was closed: each is noted as missed and none runs. Later
    /// looks run the newest time found within [`GRACE`] and note older ones as missed. A
    /// schedule that is off only moves past its times. Returns the times to run now.
    pub fn tick(&mut self, now: Timestamp, zone: &TimeZone, started: bool) -> Vec<Due> {
        let mut due = Vec::new();
        for schedule in &mut self.schedules {
            if now <= schedule.through {
                continue;
            }
            let times: Vec<Timestamp> = if schedule.on {
                schedule.rule.between(schedule.through, now, zone).collect()
            } else {
                Vec::new()
            };
            schedule.through = now;
            let runs = times
                .last()
                .copied()
                .filter(|newest| !started && now.duration_since(*newest) <= GRACE);
            let missed = times.into_iter().filter(|time| Some(*time) != runs);
            // Only the newest few can stay in the history.
            let skip = missed.clone().count().saturating_sub(HISTORY);
            for at in missed.skip(skip) {
                schedule.note(Entry {
                    at,
                    happened: Happened::Missed,
                });
            }
            if let Some(at) = runs {
                due.push(Due {
                    schedule: schedule.id.clone(),
                    at,
                });
            }
        }
        due
    }

    /// The soonest time any schedule runs after `now`.
    pub fn next(&self, now: Timestamp, zone: &TimeZone) -> Option<Timestamp> {
        self.schedules
            .iter()
            .filter_map(|schedule| schedule.next(now, zone))
            .min()
    }

    /// Add a schedule, or change one; its times are counted from `now` on.
    pub fn save(&mut self, edit: Edit, now: Timestamp) -> Result<ScheduleId, String> {
        let Edit {
            id,
            branch,
            project,
            name,
            rule,
            fix,
        } = edit;
        let id = match id {
            Some(id) => {
                let schedule = self.get_mut(&id)?;
                schedule.branch = branch;
                schedule.project = project;
                schedule.name = name;
                schedule.rule = rule;
                schedule.fix = fix;
                schedule.through = now;
                id
            }
            None => {
                let id = self.new_id(now);
                self.schedules.push(Schedule {
                    id: id.clone(),
                    branch,
                    project,
                    name,
                    rule,
                    on: true,
                    fix,
                    through: now,
                    history: Vec::new(),
                });
                id
            }
        };
        Ok(id)
    }

    /// A name no kept schedule has: `now` in milliseconds, or the next free one after it.
    fn new_id(&self, now: Timestamp) -> ScheduleId {
        let start = u64::try_from(now.as_millisecond()).unwrap_or_default();
        (start..)
            .map(|millis| ScheduleId(millis.to_string()))
            .find(|id| self.get(id).is_none())
            .expect("an unused millisecond follows the kept schedules")
    }

    /// Turn a schedule on or off. A schedule turned on counts its times from `now`: what passed
    /// while it was off is not missed.
    pub fn turn(&mut self, id: &ScheduleId, on: bool, now: Timestamp) -> Result<(), String> {
        let schedule = self.get_mut(id)?;
        if on && !schedule.on {
            schedule.through = now;
        }
        schedule.on = on;
        Ok(())
    }

    pub fn remove(&mut self, id: &ScheduleId) -> Result<(), String> {
        let before = self.schedules.len();
        self.schedules.retain(|schedule| &schedule.id != id);
        if self.schedules.len() == before {
            return Err("This schedule no longer exists.".into());
        }
        Ok(())
    }

    /// Note what a time came to. A schedule removed meanwhile notes nothing.
    pub fn record(&mut self, id: &ScheduleId, entry: Entry) {
        if let Ok(schedule) = self.get_mut(id) {
            schedule.note(entry);
        }
    }

    /// Note how a schedule's Run ended, or what asking for its fix came to.
    pub fn settle(&mut self, id: &ScheduleId, run: &RunId, ended: Ended, fixed: Option<Fix>) {
        let Ok(schedule) = self.get_mut(id) else {
            return;
        };
        for entry in &mut schedule.history {
            if let Happened::Run {
                run: listed,
                ended: noted,
                fix,
                ..
            } = &mut entry.happened
                && listed == run
            {
                *noted = Some(ended);
                if fixed.is_some() {
                    fix.clone_from(&fixed);
                }
            }
        }
    }

    /// The Runs of the history that had not ended when they were last looked at.
    pub fn unsettled(&self) -> Vec<(ScheduleId, RunId)> {
        self.schedules
            .iter()
            .flat_map(|schedule| {
                schedule
                    .history
                    .iter()
                    .filter_map(|entry| match &entry.happened {
                        Happened::Run {
                            run, ended: None, ..
                        } => Some((schedule.id.clone(), run.clone())),
                        _ => None,
                    })
            })
            .collect()
    }
}
