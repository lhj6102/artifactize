//! Browser addresses are presentation data. Never save a server's port in a Run or
//! turn the loss of the optional browser interface into a failed verification.
use super::{Context, RunActionSummary, RunSummary, RunView};
use crate::{
    query, store,
    types::{RequestId, RunId},
    web,
};
use serde::Serialize;
use std::{collections::BTreeMap, path::Path};
use time::OffsetDateTime;

#[derive(Serialize)]
pub struct Linked<T> {
    #[serde(flatten)]
    pub value: T,
    #[serde(flatten)]
    pub links: Option<Links>,
}

#[derive(Serialize)]
pub struct Links {
    pub verify_url: String,
    pub review_urls: BTreeMap<RequestId, String>,
}

impl Links {
    fn new<'a>(origin: &str, run: &RunId, waiting: impl Iterator<Item = &'a RequestId>) -> Self {
        // Both ID types admit only unreserved URL characters.
        Self {
            verify_url: format!("{origin}/?run={run}"),
            review_urls: waiting
                .map(|id| (id.clone(), format!("{origin}/?request={id}")))
                .collect(),
        }
    }

    /// Compact results have no request bodies. Scope the lookup even for a Task which
    /// returns its handle before checking whether the requested Run can be read.
    pub async fn current(context: &Context, run: &RunId) -> Option<Self> {
        let origin = web::ensure(context.state(), &context.executable)
            .await
            .ok()?;
        let waiting =
            store::read_waiting_ids(context.state(), Some(context.repo()), vec![run.clone()])
                .await
                .unwrap_or_default();
        Some(Self::new(
            &origin,
            run,
            waiting.get(run).into_iter().flatten(),
        ))
    }

    pub async fn view(context: &Context, view: &RunView) -> Option<Self> {
        let origin = web::ensure(context.state(), &context.executable)
            .await
            .ok()?;
        let waiting = view
            .requests
            .iter()
            .filter(|request| request.status().is_human_wait())
            .map(|request| &request.id);
        Some(Self::new(&origin, &view.run.id, waiting))
    }

    /// An escaped 8 KiB page can already consume 48 KiB in MCP's structured and
    /// text mirrors. Leave room for both copies of the links and protocol framing
    /// under 64 KiB. The paged document itself always contains the entire map.
    pub fn preview(mut self) -> Self {
        const LINK_BYTES: usize = 6 * 1024;
        // Four quotes, a colon and a comma. Neither string needs JSON escaping.
        const PUNCTUATION: usize = 6;
        let mut bytes = 0;
        self.review_urls.retain(|id, url| {
            bytes += id.as_str().len() + url.len() + PUNCTUATION;
            bytes <= LINK_BYTES
        });
        self
    }
}

/// Project from the very snapshot shown, not from a second read after a verdict changed.
pub async fn audit<'a>(
    context: &Context,
    view: &'a RunView,
    at: OffsetDateTime,
) -> Linked<query::RunOutput<'a>> {
    let links = Links::view(context, view).await;
    Linked {
        value: query::run_output(view, at),
        links,
    }
}

pub async fn summary(context: &Context, value: RunActionSummary) -> Linked<RunActionSummary> {
    let links = web::ensure(context.state(), &context.executable)
        .await
        .ok()
        .map(|origin| {
            Links::new(
                &origin,
                &value.run,
                value.waiting_signoffs.iter().map(|entry| &entry.request),
            )
        });
    Linked { value, links }
}

/// Keep listing independent of Run size; one server discovery and one batched ID
/// lookup for a whole page. Empty history needs no server.
pub async fn list(
    state: &Path,
    repo: Option<&Path>,
    program: &Path,
    limit: u32,
    offset: u32,
) -> Result<Vec<Linked<RunSummary>>, String> {
    let runs = super::list(state, repo, limit, offset).await?;
    if runs.is_empty() {
        return Ok(Vec::new());
    }
    let ids = runs
        .iter()
        .filter(|run| run.counts.keys().any(|status| status.is_human_wait()))
        .map(|run| run.id.clone())
        .collect();
    let waiting = store::read_waiting_ids(state, None, ids)
        .await
        .unwrap_or_default();
    let origin = web::ensure(state, program).await.ok();
    Ok(runs
        .into_iter()
        .map(|value| {
            let links = origin.as_deref().map(|origin| {
                Links::new(
                    origin,
                    &value.id,
                    waiting.get(&value.id).into_iter().flatten(),
                )
            });
            Linked { value, links }
        })
        .collect())
}
