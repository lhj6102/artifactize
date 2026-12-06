//! Settings › Usage and the composer's usage popover. What Chat's agents reported they cost is
//! summed by the Chat daemon (CC-USAGE) and what Agent evals spent by the Verify library from
//! each Run's own summary; this module only maps both into the app's view model. Nothing here
//! sums, estimates or prices anything.
use artifactize_chat_client::{self as client, Reply, Request};
use artifactize_core::query::usage::{EvalDay, EvalProject, EvalSpent, EvalUsage, EvalUsageReader};
use serde::Serialize;
use specta::Type;

use crate::{App, Failure, ids::SessionKey};

/// An amount in the currency an agent named.
#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct UsageCost {
    pub amount: f64,
    pub currency: String,
}

/// What Chat's agents reported they cost: one sum per currency, none when no agent named one.
#[derive(Debug, Clone, Default, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ChatSpent {
    pub cost: Vec<UsageCost>,
}

impl From<client::Spent> for ChatSpent {
    fn from(spent: client::Spent) -> Self {
        Self {
            cost: spent
                .cost
                .into_iter()
                .map(|cost| UsageCost {
                    amount: cost.amount,
                    currency: cost.currency,
                })
                .collect(),
        }
    }
}

/// A sum for one agent or one project, by its name.
#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ChatUsageTotal {
    pub name: String,
    pub spent: ChatSpent,
}

/// What one agent cost in one project on one day.
#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ChatUsageEntry {
    pub agent: String,
    pub project: String,
    pub spent: ChatSpent,
}

/// One day of Chat's usage.
#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ChatUsageDay {
    /// `YYYY-MM-DD`.
    pub day: String,
    pub spent: ChatSpent,
    pub entries: Vec<ChatUsageEntry>,
}

/// What Chat cost, as the daemon sums it.
#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ChatUsage {
    /// `YYYY-MM-DD`.
    pub today: String,
    pub agents: Vec<ChatUsageTotal>,
    pub projects: Vec<ChatUsageTotal>,
    /// Newest first, over the last [`USAGE_DAYS`] days.
    pub days: Vec<ChatUsageDay>,
}

impl From<client::UsageReport> for ChatUsage {
    fn from(report: client::UsageReport) -> Self {
        let totals = |totals: Vec<client::UsageTotal>| {
            totals
                .into_iter()
                .map(|total| ChatUsageTotal {
                    name: total.name,
                    spent: total.spent.into(),
                })
                .collect()
        };
        Self {
            today: report.today,
            agents: totals(report.agents),
            projects: totals(report.projects),
            days: report
                .days
                .into_iter()
                .map(|day| ChatUsageDay {
                    day: day.day,
                    spent: day.spent.into(),
                    entries: day
                        .entries
                        .into_iter()
                        .map(|entry| ChatUsageEntry {
                            agent: entry.agent,
                            project: entry.project,
                            spent: entry.spent.into(),
                        })
                        .collect(),
                })
                .collect(),
        }
    }
}

/// Chat's usage, or why it could not be read.
#[derive(Debug, Clone, Serialize, Type)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ChatUsageState {
    Read { usage: ChatUsage },
    Failed { message: String },
}

/// What some Runs' Agent evals spent, in tokens: Agent evals record no cost.
#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct EvalSpentView {
    pub runs: u32,
    /// `None` when none of the Runs reported tokens. A count of tokens stays below 2^53, the
    /// integers a number carries exactly.
    pub tokens: Option<f64>,
}

impl From<EvalSpent> for EvalSpentView {
    fn from(spent: EvalSpent) -> Self {
        Self {
            runs: u32::try_from(spent.runs).unwrap_or(u32::MAX),
            #[expect(
                clippy::cast_precision_loss,
                reason = "token counts stay far below 2^53, where f64 is exact"
            )]
            tokens: spent.tokens.map(|tokens| tokens as f64),
        }
    }
}

/// One project's Runs.
#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct EvalProjectView {
    pub project: String,
    pub spent: EvalSpentView,
}

impl From<EvalProject> for EvalProjectView {
    fn from(project: EvalProject) -> Self {
        Self {
            project: project.project,
            spent: project.spent.into(),
        }
    }
}

/// One day's Runs.
#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct EvalDayView {
    /// `YYYY-MM-DD`.
    pub day: String,
    pub spent: EvalSpentView,
    pub projects: Vec<EvalProjectView>,
}

/// A day as `YYYY-MM-DD`, as Chat's days are written.
fn day_text(day: time::Date) -> String {
    format!(
        "{:04}-{:02}-{:02}",
        day.year(),
        u8::from(day.month()),
        day.day()
    )
}

impl From<EvalDay> for EvalDayView {
    fn from(day: EvalDay) -> Self {
        Self {
            day: day_text(day.day),
            spent: day.spent.into(),
            projects: day.projects.into_iter().map(Into::into).collect(),
        }
    }
}

/// What Agent evals spent over the last [`USAGE_DAYS`] days.
#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct EvalUsageView {
    pub days: Vec<EvalDayView>,
    pub projects: Vec<EvalProjectView>,
}

impl From<EvalUsage> for EvalUsageView {
    fn from(usage: EvalUsage) -> Self {
        Self {
            days: usage.days.into_iter().map(Into::into).collect(),
            projects: usage.projects.into_iter().map(Into::into).collect(),
        }
    }
}

/// Settings › Usage: Chat apart from Agent evals.
#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct UsageReport {
    /// How many days the report covers, today included.
    pub days: u16,
    /// Today on this machine's calendar, `YYYY-MM-DD`.
    pub today: String,
    pub chat: ChatUsageState,
    pub evals: EvalUsageView,
}

/// The days Settings › Usage sums per day: Chat's window, so both sections cover the same days.
pub const USAGE_DAYS: u16 = client::UsageReport::DAYS;

/// What a session's usage popover sums besides its context: the session, today and its project.
#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ChatSessionUsage {
    pub session: ChatSpent,
    pub today: ChatSpent,
    pub project: String,
    pub project_spent: ChatSpent,
}

/// What Settings › Usage shows: Chat's sums from the daemon, which this starts if it is not
/// running, and Agent evals' from the Runs' summaries, read together.
#[tauri::command]
#[specta::specta]
pub async fn usage_report(app: tauri::State<'_, App>) -> Result<UsageReport, Failure> {
    let chat = async {
        match app.chat.call(Request::Usage).await {
            Ok(Reply::Usage(report)) => ChatUsageState::Read {
                usage: (*report).into(),
            },
            Ok(Reply::Failed(message)) | Err(message) => ChatUsageState::Failed { message },
            Ok(_) => ChatUsageState::Failed {
                message: "Chat returned the wrong type of reply.".into(),
            },
        }
    };
    let evals = evals(&app.settings.evals, &app.launch.state);
    let (chat, evals) = tokio::join!(chat, evals);
    let evals = evals.map_err(Failure::Read)?;
    Ok(UsageReport {
        days: USAGE_DAYS,
        today: day_text(evals.today),
        chat,
        evals: evals.into(),
    })
}

async fn evals(reader: &EvalUsageReader, state: &std::path::Path) -> Result<EvalUsage, String> {
    reader
        .read(state, time::OffsetDateTime::now_utc(), USAGE_DAYS)
        .await
}

/// What the session `id`, today and the session's project cost, as its popover shows it.
#[tauri::command]
#[specta::specta]
pub async fn chat_session_usage(
    app: tauri::State<'_, App>,
    id: SessionKey,
) -> Result<ChatSessionUsage, Failure> {
    let request = Request::SessionUsage {
        id: crate::chat::session_id(id),
    };
    match app.chat.call(request).await.map_err(Failure::Read)? {
        Reply::SessionUsage(usage) => Ok(ChatSessionUsage {
            session: usage.session.into(),
            today: usage.today.into(),
            project: usage.project,
            project_spent: usage.project_spent.into(),
        }),
        Reply::Failed(message) => Err(Failure::Read(message)),
        _ => Err(Failure::Read(
            "Chat returned the wrong type of reply.".into(),
        )),
    }
}
