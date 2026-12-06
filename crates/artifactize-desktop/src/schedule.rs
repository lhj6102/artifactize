//! Scheduled verifies (J-SET-SCHEDULE, J-SET-SCHEDULE-RUNS): `verify --all` on a branch on chosen
//! days at one time of day, while this app runs. A due time is an ordinary submission through
//! the Verify library (DS-VERIFY-BY-LIBRARY), which schedules its evals as for any Run; this app
//! only chooses when. Times that pass while the app is closed are noted as missed when it starts
//! and never run late. A Run that ends RED or ERROR is told to the window, which notifies as the
//! Notifications setting says (J-SET-NOTIFY), and, when the schedule asks for it, an agent is
//! asked to fix it in a new Chat session (`chat::fix`). The schedules are this app's own, kept
//! apart from the Verify state (`store`).
mod kept;
mod rule;
mod store;
#[cfg(test)]
mod tests;

pub use kept::ScheduleId;
pub use rule::Day;

use crate::{
    App, Failure,
    browse::BranchKey,
    ids::{RunKey, SessionKey},
    status::Mark,
};
use artifactize_core::{
    monitor,
    project::{VerifyOptions, selection::Selection},
    runs,
    types::{RequestKey, RunComment, RunId},
};
use jiff::{Timestamp, tz::TimeZone};
use kept::{Due, Edit, Ended, Entry, Fix, Happened, Kept};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::{
    path::Path,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicU32, Ordering},
    },
    time::Duration,
};
use tauri::Manager;
use tauri_specta::Event;
use tokio_util::sync::CancellationToken;

/// The longest the app waits between two looks at its schedules: a time is found at most this
/// late while the app runs, well within [`kept::GRACE`], also after the system clock jumps.
const NAP: Duration = Duration::from_secs(30);

/// Where the time comes from: the system's clock and time zone, or a test's.
pub trait Clock: Send + Sync {
    fn now(&self) -> Timestamp;
    fn zone(&self) -> TimeZone;
}

/// The system's clock, in the time zone the system is set to now.
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Timestamp {
        Timestamp::now()
    }
    fn zone(&self) -> TimeZone {
        TimeZone::system()
    }
}

/// The schedules changed, or a scheduled Run ended RED or ERROR (`signals`): the window reads
/// them again, and notifies of each signal as the Notifications setting says (J-SET-NOTIFY).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type, Event)]
#[serde(rename_all = "camelCase")]
pub struct SchedulesChanged {
    pub signals: Vec<ScheduleSignal>,
    /// Counts up with each telling: an older one that arrives late changes nothing.
    pub sequence: u32,
}

/// A scheduled Run that just ended RED or ERROR, on which branch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleSignal {
    pub run: RunKey,
    pub project: String,
    pub branch: String,
    /// `RED` or `ERROR`.
    pub verdict: String,
}

/// Every schedule as the Schedules tab shows it.
#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SchedulesView {
    pub schedules: Vec<ScheduleView>,
    /// Why the kept schedules cannot be read; none can be changed until they can.
    pub problem: Option<String>,
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleView {
    #[specta(type = String)]
    pub id: ScheduleId,
    pub branch: BranchKey,
    pub project: String,
    /// The branch, a detached worktree's folder, or empty for a folder outside Git.
    pub name: String,
    pub days: Vec<Day>,
    /// The time of day, `09:00`.
    pub at: String,
    /// The rule in words, `Every day at 09:00`.
    pub rule: String,
    pub on: bool,
    pub fix: bool,
    /// When it runs next, `Tomorrow 09:00`; none while it is off.
    pub next: Option<String>,
    /// Newest first.
    pub history: Vec<ScheduleEntry>,
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleEntry {
    /// The time it was for, `Today 09:00`.
    pub at: String,
    pub happened: ScheduleHappened,
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ScheduleHappened {
    Missed,
    Unstarted {
        reason: String,
    },
    Run {
        run: RunKey,
        mark: Mark,
        /// Its status in the words of Verify's timeline: `GREEN`, `Running`, `Queued`.
        status: String,
        /// Started with Run now.
        by_hand: bool,
        fix: Option<ScheduleFix>,
    },
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ScheduleFix {
    Asked { session: SessionKey, title: String },
    Unasked { reason: String },
}

/// A new schedule (`id` none) or a changed one, as the form saves it.
#[derive(Debug, Clone, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleEdit {
    pub id: Option<String>,
    pub branch: BranchKey,
    pub days: Vec<Day>,
    /// `09:00`.
    pub at: String,
    pub fix: bool,
}

/// Work that outlives a command: the clock's watch, starting a due time, following a Run.
enum Job {
    Watch,
    Start { schedule: ScheduleId, at: Timestamp },
    Follow { schedule: ScheduleId, run: RunId },
}

type Spawn = Arc<dyn Fn(Job) + Send + Sync>;
type Tell = Arc<dyn Fn(SchedulesChanged) + Send + Sync>;

/// The schedules of this app, the clock they run by, and the work they started.
pub struct Schedules {
    store: store::Store,
    clock: Arc<dyn Clock>,
    /// As kept, or why the file cannot be read.
    kept: Mutex<Result<Kept, String>>,
    wake: tokio::sync::Notify,
    stop: CancellationToken,
    spawn: OnceLock<Spawn>,
    tell: OnceLock<Tell>,
    sequence: AtomicU32,
}

impl Schedules {
    /// The schedules kept beside the Verify state `state`, run by `clock`.
    pub fn new(state: &Path, clock: Arc<dyn Clock>) -> Self {
        let store = store::Store::of(state);
        Self {
            kept: Mutex::new(store.read()),
            store,
            clock,
            wake: tokio::sync::Notify::new(),
            stop: CancellationToken::new(),
            spawn: OnceLock::new(),
            tell: OnceLock::new(),
            sequence: AtomicU32::new(0),
        }
    }

    /// Start watching the clock once the app is set up; its jobs and tellings go through
    /// `handle`.
    pub(crate) fn attach<R: tauri::Runtime>(&self, handle: tauri::AppHandle<R>) {
        let told = handle.clone();
        let _ = self.tell.set(Arc::new(move |changed: SchedulesChanged| {
            let _ = changed.emit(&told);
        }));
        let _ = self.spawn.set(Arc::new(move |job| {
            let handle = handle.clone();
            tauri::async_runtime::spawn(async move {
                let app = handle.state::<App>();
                job.run(&app).await;
            });
        }));
        self.start(Job::Watch);
    }

    fn start(&self, job: Job) {
        if let Some(spawn) = self.spawn.get() {
            spawn(job);
        }
    }

    /// Stop watching the clock and following Runs; the Runs themselves go on.
    pub fn close(&self) {
        self.stop.cancel();
    }

    fn tell(&self, signals: Vec<ScheduleSignal>) {
        let sequence = self.sequence.fetch_add(1, Ordering::Relaxed) + 1;
        if let Some(tell) = self.tell.get() {
            tell(SchedulesChanged { signals, sequence });
        }
    }

    fn read(&self) -> Result<Kept, String> {
        self.kept.lock().expect("schedules lock").clone()
    }

    fn schedule(&self, id: &ScheduleId) -> Option<kept::Schedule> {
        self.read().ok()?.get(id).cloned()
    }

    /// Change the schedules with `change` and keep them; nothing changes when the file cannot
    /// be read or written.
    fn change<T>(&self, change: impl FnOnce(&mut Kept) -> Result<T, String>) -> Result<T, String> {
        let result = {
            let mut kept = self.kept.lock().expect("schedules lock");
            let current = kept.as_ref().map_err(|problem| {
                format!("The schedules cannot be read, so they are not changed: {problem}")
            })?;
            let mut next = current.clone();
            let result = change(&mut next)?;
            if next != *current {
                self.store.write(&next)?;
                *kept = Ok(next);
            }
            result
        };
        self.wake.notify_one();
        self.tell(Vec::new());
        Ok(result)
    }

    /// Handle the times due now; `started` on the app's first look. A look that only moves the
    /// schedules past times that were not theirs is not written: every time that was one notes
    /// an entry, which is.
    fn tick(&self, started: bool) -> Vec<Due> {
        let now = self.clock.now();
        let zone = self.clock.zone();
        let (due, noted) = {
            let mut kept = self.kept.lock().expect("schedules lock");
            let Ok(current) = kept.as_mut() else {
                return Vec::new();
            };
            let before = current.clone();
            let due = current.tick(now, &zone, started);
            let noted = current
                .schedules
                .iter()
                .zip(&before.schedules)
                .any(|(after, before)| after.history != before.history);
            if noted {
                // The times are handled either way; a file that cannot be written is said when
                // the schedules are next changed.
                let _ = self.store.write(current);
            }
            (due, noted)
        };
        if noted {
            self.tell(Vec::new());
        }
        due
    }

    /// How long to wait before looking again: until the next time, at most [`NAP`].
    fn nap(&self) -> Duration {
        let now = self.clock.now();
        self.read()
            .ok()
            .and_then(|kept| kept.next(now, &self.clock.zone()))
            .map_or(NAP, |next| {
                Duration::try_from(next.duration_since(now))
                    .unwrap_or_default()
                    .min(NAP)
            })
    }

    /// The schedules as the tab shows them, each Run's status as the library reads it now.
    pub async fn view(&self, state: &Path) -> SchedulesView {
        let now = self.clock.now();
        let zone = self.clock.zone();
        let kept = match self.read() {
            Ok(kept) => kept,
            Err(problem) => {
                return SchedulesView {
                    schedules: Vec::new(),
                    problem: Some(problem),
                };
            }
        };
        let mut schedules = Vec::with_capacity(kept.schedules.len());
        for schedule in kept.schedules {
            let mut history = Vec::with_capacity(schedule.history.len());
            for entry in &schedule.history {
                history.push(ScheduleEntry {
                    at: rule::when(entry.at, now, &zone),
                    happened: happened(state, &entry.happened).await,
                });
            }
            schedules.push(ScheduleView {
                next: schedule
                    .next(now, &zone)
                    .map(|next| rule::when(next, now, &zone)),
                days: schedule.rule.days().collect(),
                at: schedule.rule.at().to_string(),
                rule: schedule.rule.describe(),
                id: schedule.id,
                branch: schedule.branch,
                project: schedule.project,
                name: schedule.name,
                on: schedule.on,
                fix: schedule.fix,
                history,
            });
        }
        SchedulesView {
            schedules,
            problem: None,
        }
    }

    /// Save a new or changed schedule for a branch Verify lists as `project` / `name`.
    fn save(&self, edit: ScheduleEdit, project: String, name: String) -> Result<(), String> {
        let rule = rule::Rule::new(edit.days, edit.at.parse()?)?;
        let id = edit.id.as_deref().map(str::parse).transpose()?;
        let now = self.clock.now();
        self.change(|kept| {
            kept.save(
                Edit {
                    id,
                    branch: edit.branch,
                    project,
                    name,
                    rule,
                    fix: edit.fix,
                },
                now,
            )
            .map(drop)
        })
    }

    fn turn(&self, id: &ScheduleId, on: bool) -> Result<(), String> {
        let now = self.clock.now();
        self.change(|kept| kept.turn(id, on, now))
    }

    fn remove(&self, id: &ScheduleId) -> Result<(), String> {
        self.change(|kept| kept.remove(id))
    }

    fn note(&self, id: &ScheduleId, entry: Entry) {
        let _ = self.change(|kept| {
            kept.record(id, entry);
            Ok(())
        });
    }

    fn settle(&self, id: &ScheduleId, run: &RunId, ended: Ended, fix: Option<Fix>) {
        let _ = self.change(|kept| {
            kept.settle(id, run, ended, fix);
            Ok(())
        });
    }
}

impl Job {
    async fn run(self, app: &App) {
        match self {
            Self::Watch => watch(app).await,
            Self::Start { schedule, at } => {
                let _ = begin(app, &schedule, at, false).await;
            }
            Self::Follow { schedule, run } => follow(app, &schedule, &run).await,
        }
    }
}

/// Look at the schedules whenever a time may be due, until the app closes: the first look
/// notes what passed while the app was closed; Runs that had not ended are followed again.
async fn watch(app: &App) {
    let schedules = &app.schedules;
    if let Ok(kept) = schedules.read() {
        for (schedule, run) in kept.unsettled() {
            schedules.start(Job::Follow { schedule, run });
        }
    }
    let mut started = true;
    loop {
        for Due { schedule, at } in schedules.tick(started) {
            schedules.start(Job::Start { schedule, at });
        }
        started = false;
        tokio::select! {
            () = tokio::time::sleep(schedules.nap()) => {}
            () = schedules.wake.notified() => {}
            () = schedules.stop.cancelled() => return,
        }
    }
}

/// Start the Run of `id`'s time `at`, note it, and follow it. Run now (`by_hand`) runs a time of
/// its own.
async fn begin(app: &App, id: &ScheduleId, at: Timestamp, by_hand: bool) -> Result<(), String> {
    let schedule = app
        .schedules
        .schedule(id)
        .ok_or_else(|| "This schedule no longer exists.".to_owned())?;
    let started = submit(app, &schedule, at, by_hand).await;
    let happened = match &started {
        Ok(run) => Happened::Run {
            run: run.clone(),
            by_hand,
            ended: None,
            fix: None,
        },
        Err(reason) => Happened::Unstarted {
            reason: reason.clone(),
        },
    };
    app.schedules.note(id, Entry { at, happened });
    let run = started?;
    app.schedules.start(Job::Follow {
        schedule: id.clone(),
        run,
    });
    Ok(())
}

/// Submit `verify --all` on the schedule's branch as it is checked out now, as the CLI would.
/// The request key names the schedule and its time: another app of this machine's user that
/// runs the same schedule gets the same Run (MCP-RETRY).
async fn submit(
    app: &App,
    schedule: &kept::Schedule,
    at: Timestamp,
    by_hand: bool,
) -> Result<RunId, String> {
    let workspace = app
        .current_workspace(&schedule.branch)
        .await
        .map_err(|failure| failure.to_string())?;
    let cli = crate::runtimes::Runtimes::locate().cli?;
    let context = runs::Context::new(&workspace, Some(&app.launch.state), &cli)?;
    let key: RequestKey = format!(
        "schedule:{}:{}{}",
        schedule.id.as_str(),
        at.as_millisecond(),
        if by_hand { ":now" } else { "" }
    )
    .parse()?;
    let comment: RunComment = format!("Scheduled · {}", schedule.rule.describe()).parse()?;
    let options = VerifyOptions {
        comment: Some(comment),
        ..VerifyOptions::default()
    };
    runs::start(&context, &Selection::All, &options, Some(key))
        .await
        .map(|observation| observation.run)
}

/// Wait for a scheduled Run to end and note how. One that ends RED or ERROR is told to the
/// window and, when its schedule asks, an agent is asked to fix it. A Run found ended when the
/// app starts again ended while it was closed: it is noted, and nothing more.
async fn follow(app: &App, id: &ScheduleId, run: &RunId) {
    let state = &app.launch.state;
    let ended_before = runs::reference(state, run)
        .await
        .ok()
        .and_then(|reference| ended(reference.state));
    if let Some(ended) = ended_before {
        app.schedules.settle(id, run, ended, None);
        return;
    }
    let Ok(cli) = crate::runtimes::Runtimes::locate().cli else {
        return;
    };
    let Ok(context) = runs::Context::for_run(Some(state), run, &cli).await else {
        return;
    };
    let Some(ended) = runs::wait(&context, run, None, app.schedules.stop.child_token())
        .await
        .ok()
        .and_then(|observation| ended(observation.state))
    else {
        return;
    };
    app.schedules.settle(id, run, ended, None);
    let Some(schedule) = app.schedules.schedule(id) else {
        return;
    };
    if !ended.failed() {
        return;
    }
    let (_, verdict) = look(ended);
    app.schedules.tell(vec![ScheduleSignal {
        run: run.clone().into(),
        project: schedule.project.clone(),
        branch: schedule.name.clone(),
        verdict: verdict.to_owned(),
    }]);
    if schedule.fix {
        let fix = match ask(app, &schedule, run, verdict).await {
            Ok(asked) => Fix::Asked {
                session: asked.session,
                title: asked.title,
            },
            Err(reason) => Fix::Unasked { reason },
        };
        app.schedules.settle(id, run, ended, Some(fix));
    }
}

async fn ask(
    app: &App,
    schedule: &kept::Schedule,
    run: &RunId,
    verdict: &str,
) -> Result<crate::chat::fix::Asked, String> {
    let workspace = app
        .current_workspace(&schedule.branch)
        .await
        .map_err(|failure| failure.to_string())?;
    crate::chat::fix::ask(app, &workspace, &schedule.branch, run, verdict).await
}

/// How a Run in `state` ended; none while it has not.
fn ended(state: runs::State) -> Option<Ended> {
    use runs::State as S;
    match state {
        S::Green => Some(Ended::Green),
        S::Yellow => Some(Ended::Yellow),
        S::Red => Some(Ended::Red),
        S::Error => Some(Ended::Error),
        S::Incomplete => Some(Ended::Incomplete),
        S::Cancelled => Some(Ended::Cancelled),
        S::Preparing | S::Running | S::Waiting | S::WaitingHuman | S::Cancelling => None,
    }
}

/// A Run's status and its words, as Verify's timeline names them.
fn look(ended: Ended) -> (monitor::Status, &'static str) {
    match ended {
        Ended::Green => (monitor::Status::Green, "GREEN"),
        Ended::Yellow => (monitor::Status::Yellow, "YELLOW"),
        Ended::Red => (monitor::Status::Red, "RED"),
        Ended::Error => (monitor::Status::Error, "ERROR"),
        Ended::Incomplete => (monitor::Status::Incomplete, "INCOMPLETE"),
        Ended::Cancelled => (monitor::Status::Error, "CANCELLED"),
    }
}

/// An open Run's status and its words.
fn look_open(state: Option<runs::State>) -> (monitor::Status, &'static str) {
    use runs::State as S;
    match state {
        Some(S::Running | S::Cancelling) => (monitor::Status::Running, "Running"),
        Some(S::WaitingHuman) => (monitor::Status::WaitingHuman, "Waiting for sign-off"),
        Some(state) => ended(state).map_or((monitor::Status::Queued, "Queued"), look),
        None => (monitor::Status::Stale, "Cannot be read"),
    }
}

async fn happened(state: &Path, happened: &Happened) -> ScheduleHappened {
    match happened {
        Happened::Missed => ScheduleHappened::Missed,
        Happened::Unstarted { reason } => ScheduleHappened::Unstarted {
            reason: reason.clone(),
        },
        Happened::Run {
            run,
            by_hand,
            ended,
            fix,
        } => {
            let (status, word) = match ended {
                Some(ended) => look(*ended),
                None => look_open(
                    runs::reference(state, run)
                        .await
                        .ok()
                        .map(|reference| reference.state),
                ),
            };
            ScheduleHappened::Run {
                run: run.clone().into(),
                mark: status.into(),
                status: word.to_owned(),
                by_hand: *by_hand,
                fix: fix.as_ref().map(|fix| match fix {
                    Fix::Asked { session, title } => ScheduleFix::Asked {
                        session: session.clone().into(),
                        title: title.clone(),
                    },
                    Fix::Unasked { reason } => ScheduleFix::Unasked {
                        reason: reason.clone(),
                    },
                }),
            }
        }
    }
}

fn parse(id: &str) -> Result<ScheduleId, Failure> {
    id.parse().map_err(Failure::Invalid)
}

/// Every schedule, its next time and its history (J-SET-SCHEDULE).
#[tauri::command]
#[specta::specta]
pub async fn schedules(app: tauri::State<'_, App>) -> Result<SchedulesView, Failure> {
    Ok(app.schedules.view(&app.launch.state).await)
}

/// Add a schedule, or change one, on a branch Verify lists now.
#[tauri::command]
#[specta::specta]
pub async fn schedule_save(
    app: tauri::State<'_, App>,
    edit: ScheduleEdit,
) -> Result<SchedulesView, Failure> {
    let listed = app.browse.branch(&edit.branch.to_place())?;
    app.schedules
        .save(edit, listed.project, listed.name)
        .map_err(Failure::Setting)?;
    Ok(app.schedules.view(&app.launch.state).await)
}

/// Turn a schedule on or off.
#[tauri::command]
#[specta::specta]
pub async fn schedule_turn(
    app: tauri::State<'_, App>,
    id: String,
    on: bool,
) -> Result<SchedulesView, Failure> {
    app.schedules
        .turn(&parse(&id)?, on)
        .map_err(Failure::Setting)?;
    Ok(app.schedules.view(&app.launch.state).await)
}

/// Remove a schedule with its history; the Runs it started stay.
#[tauri::command]
#[specta::specta]
pub async fn schedule_remove(
    app: tauri::State<'_, App>,
    id: String,
) -> Result<SchedulesView, Failure> {
    app.schedules
        .remove(&parse(&id)?)
        .map_err(Failure::Setting)?;
    Ok(app.schedules.view(&app.launch.state).await)
}

/// Run a schedule now, as at one of its times (J-SET-SCHEDULE-RUNS); its history shows the Run,
/// or why it could not start.
#[tauri::command]
#[specta::specta]
pub async fn schedule_run(
    app: tauri::State<'_, App>,
    id: String,
) -> Result<SchedulesView, Failure> {
    let id = parse(&id)?;
    if app.schedules.schedule(&id).is_none() {
        return Err(Failure::Missing("This schedule no longer exists.".into()));
    }
    let now = app.schedules.clock.now();
    // What it came to, a Run or why none started, is in the schedule's history.
    let _ = begin(&app, &id, now, true).await;
    Ok(app.schedules.view(&app.launch.state).await)
}
