use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::json;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use tokio::io::{AsyncRead, AsyncWrite};

use super::{Client, rpc};
use crate::{native::codex::state::Count, platform};

const UNAVAILABLE: &str = "data not available yet";

pub(super) async fn read<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    client: &mut Client<'_, R, W>,
) -> rpc::Result<String> {
    let account: Option<AccountResponse> = optional(
        client
            .call("account/read", json!({"refreshToken": false}))
            .await,
    )?;
    let limits: Option<RateLimits> =
        optional(client.call("account/rateLimits/read", json!({})).await)?;
    let session = &client.session;
    let (approval, permission_kind, permission) = session.permission_status();
    let usage = session.state.usage.as_ref();
    let total = usage.and_then(|usage| usage.total.as_ref());
    let context = usage.and_then(|usage| usage.context());
    let mut lines = vec![
        format!("**Model:** {}", session.model),
        format!("**Directory:** {}", platform::path_text(&session.cwd)),
        format!("**Approval:** {approval}"),
        format!("**{permission_kind}:** {permission}"),
        format!(
            "**Account:** {}",
            account.map_or_else(|| UNAVAILABLE.into(), AccountResponse::label)
        ),
        format!("**Session:** `{}`", session.id),
        String::new(),
        format!(
            "**Token usage:** {}",
            total.map_or_else(|| UNAVAILABLE.into(), format_count)
        ),
        format!(
            "**Context window:** {}",
            context.map_or_else(
                || UNAVAILABLE.into(),
                |(used, size)| {
                    let percent = used as f64 / size as f64 * 100.0;
                    format!(
                        "{percent:.0}% used ({} used / {})",
                        tokens(used),
                        tokens(size as u64)
                    )
                }
            )
        ),
    ];
    let limits = limits.map(RateLimits::lines).unwrap_or_default();
    if limits.is_empty() {
        lines.push(format!("**Limits:** {UNAVAILABLE}"));
    } else {
        lines.extend(limits);
    }
    Ok(lines.join("  \n"))
}

fn optional<T>(result: rpc::Result<T>) -> rpc::Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error @ rpc::Error::Update(_)) => Err(error),
        Err(_) => Ok(None),
    }
}

#[derive(Deserialize)]
struct AccountResponse {
    #[serde(deserialize_with = "Deserialize::deserialize")]
    account: Option<Account>,
}

#[derive(Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
enum Account {
    ApiKey,
    Chatgpt {
        email: Option<String>,
        plan_type: Option<String>,
    },
    AmazonBedrock,
    Gcp,
    #[serde(other)]
    Other,
}

impl AccountResponse {
    fn label(self) -> String {
        match self.account {
            None => "not logged in".into(),
            Some(Account::ApiKey) => "API key configured".into(),
            Some(Account::Chatgpt { email, plan_type }) => {
                let plan = plan_type.map(|plan| format!(" {plan}")).unwrap_or_default();
                let email = email.map(|email| format!(" ({email})")).unwrap_or_default();
                format!("ChatGPT{plan}{email}")
            }
            Some(Account::AmazonBedrock) => "Amazon Bedrock".into(),
            Some(Account::Gcp) => "Google Cloud".into(),
            Some(Account::Other) => UNAVAILABLE.into(),
        }
    }
}

fn format_count(count: &Count) -> String {
    let total = tokens(count.total_tokens);
    if let (Some(input), Some(cached), Some(output)) = (
        count.input_tokens,
        count.cached_input_tokens,
        count.output_tokens,
    ) {
        let write = count.cache_write_input_tokens.unwrap_or_default();
        let input = tokens(input.saturating_sub(cached).saturating_sub(write));
        let cache_write = if write == 0 {
            String::new()
        } else {
            format!(" + {} cache write", tokens(write))
        };
        format!(
            "{total} total  ({input} input + {} cached input{cache_write}, {} output)",
            tokens(cached),
            tokens(output)
        )
    } else {
        format!("{total} total")
    }
}

fn tokens(count: u64) -> String {
    const THOUSAND: u64 = 1_000;
    const MILLION: u64 = 1_000_000;
    match count {
        MILLION.. => format!("{:.1}M", count as f64 / MILLION as f64),
        THOUSAND.. => format!("{:.1}K", count as f64 / THOUSAND as f64),
        _ => count.to_string(),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RateLimits {
    rate_limits: Option<Snapshot>,
    #[serde(default)]
    rate_limits_by_limit_id: Option<BTreeMap<String, Snapshot>>,
}

impl RateLimits {
    fn lines(self) -> Vec<String> {
        if let Some(buckets) = self
            .rate_limits_by_limit_id
            .filter(|buckets| !buckets.is_empty())
        {
            buckets
                .into_iter()
                .flat_map(|(id, snapshot)| snapshot.lines(&id))
                .collect()
        } else {
            self.rate_limits
                .map_or_else(Vec::new, |snapshot| snapshot.lines("codex"))
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Snapshot {
    limit_id: Option<String>,
    limit_name: Option<String>,
    primary: Option<Window>,
    secondary: Option<Window>,
    credits: Option<Credits>,
    individual_limit: Option<SpendLimit>,
}

impl Snapshot {
    fn lines(self, fallback: &str) -> Vec<String> {
        let name = self
            .limit_name
            .or(self.limit_id)
            .unwrap_or_else(|| fallback.to_owned());
        let mut lines: Vec<_> = [self.primary, self.secondary]
            .into_iter()
            .flatten()
            .map(|window| {
                let remaining = 100.0 - window.used_percent;
                let label = window.label();
                let reset = reset_time(window.resets_at);
                format!("**{name} {label}:** {remaining:.0}% left{reset}")
            })
            .collect();
        if let Some(credits) = self.credits {
            let balance = if credits.unlimited {
                Some("unlimited".into())
            } else {
                credits.balance
            };
            if let Some(balance) = balance {
                lines.push(format!("**{name} Credits:** {balance}"));
            }
        }
        if let Some(limit) = self.individual_limit {
            let remaining = limit.remaining_percent.clamp(0.0, 100.0);
            let reset = reset_time(Some(limit.resets_at));
            lines.push(format!("**{name} individual spend limit:** {remaining:.0}% left ({} of {} credits used){reset}",
                limit.used, limit.limit));
        }
        lines
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SpendLimit {
    used: String,
    limit: String,
    remaining_percent: f64,
    resets_at: i64,
}

fn reset_time(at: Option<i64>) -> String {
    at.and_then(|seconds| OffsetDateTime::from_unix_timestamp(seconds).ok())
        .and_then(|date| date.format(&Rfc3339).ok())
        .map(|date| format!(" (resets {date})"))
        .unwrap_or_default()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Window {
    used_percent: f64,
    window_duration_mins: Option<u64>,
    resets_at: Option<i64>,
}

impl Window {
    fn label(&self) -> String {
        const HOUR: u64 = 60;
        const DAY: u64 = 24 * HOUR;
        const WEEK: u64 = 7 * DAY;
        match self.window_duration_mins {
            None => "Limit".into(),
            Some(WEEK..) => "Weekly limit".into(),
            Some(mins @ DAY..) => format!("{:.0}d limit", mins as f64 / DAY as f64),
            Some(mins @ HOUR..) => format!("{:.0}h limit", mins as f64 / HOUR as f64),
            Some(mins) => format!("{mins}m limit"),
        }
    }
}

#[derive(Deserialize)]
struct Credits {
    unlimited: bool,
    balance: Option<String>,
}
