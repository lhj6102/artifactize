//! The local browser edge. Tabs navigate independently, but changes, claims, active
//! reviews and admitted viewers belong to the host, not to a page's navigation lifetime.
use super::{
    App, Failure, Launch, RESCAN, browse, code, definitions, detail, graph, human, request, tools,
    transcript, viewer,
};
use crate::{changes::Change, runs::Follow};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    sync::{Notify, broadcast},
    time::Instant,
};
use tokio_util::task::AbortOnDropHandle;

/// Each message names an invalidation, except for batched Tool log snapshots. A slow reader
/// falls back to a fresh read rather than holding an unbounded history of those logs.
const BACKLOG: usize = 32;
/// Keep tab selections across a temporary EventSource disconnect or browser sleep.
const RECONNECT: Duration = Duration::from_secs(60);

type Tabs = Arc<Mutex<BTreeMap<String, Tab>>>;
type Events = broadcast::Sender<Value>;
struct Tab {
    app: Arc<App>,
    events: Events,
    touched: Instant,
    viewer: Option<u32>,
    _changes: AbortOnDropHandle<()>,
}
impl Drop for Tab {
    fn drop(&mut self) {
        self.app.currents.reset();
    }
}

pub struct Browser {
    host: Arc<App>,
    tabs: Tabs,
    opened: Arc<Notify>,
    _watch: AbortOnDropHandle<()>,
    _logs: AbortOnDropHandle<()>,
}

fn send(events: &Events, event: &str, payload: impl Serialize) {
    let _ = events.send(json!({"event":event,"payload":payload}));
}

fn broadcast(tabs: &Tabs, event: &str, payload: impl Serialize) {
    for tab in tabs.lock().expect("browser tabs").values() {
        send(&tab.events, event, &payload);
    }
}

impl Browser {
    /// Called once, on the local web service's async runtime.
    pub fn new(state: &Path) -> Result<Self, String> {
        let launch = Launch {
            state: state.to_owned(),
            // A headless host may deliberately omit the account name from its environment.
            // Never share a synthetic reviewer across different local accounts.
            reviewer: crate::human::default_reviewer().or_else(|_| {
                let account = artifactize_foundation::platform::private::user_identity()
                    .map_err(|error| error.to_string())?;
                format!("local-{account}").parse()
            })?,
        };
        let host = Arc::new(App::new(
            launch,
            None,
            human::Reviews::new(crate::review::log::Sink::with_browser_launch),
        ));
        let tabs = Tabs::default();
        let observed = Arc::downgrade(&tabs);
        host.viewers.forward(move |event| {
            if let Some(tabs) = observed.upgrade() {
                broadcast(&tabs, "active-review-changed", event);
            }
        });
        let app = host.clone();
        let logs = host.human.take_events().expect("new review log");
        let receivers = tabs.clone();
        let logs = tokio::spawn(async move {
            human::log::forward(&app, logs, |event| {
                broadcast(&receivers, "human-tool-log", event);
                true
            })
            .await;
        });
        let opened = Arc::new(Notify::new());
        let watch = tokio::spawn(watch(host.clone(), tabs.clone(), opened.clone()));
        Ok(Self {
            host,
            tabs,
            opened,
            _watch: AbortOnDropHandle::new(watch),
            _logs: AbortOnDropHandle::new(logs),
        })
    }

    fn tab<T>(&self, id: &str, read: impl FnOnce(&mut Tab) -> T) -> T {
        let mut tabs = self.tabs.lock().expect("browser tabs");
        let tab = tabs.entry(id.to_owned()).or_insert_with(|| {
            let app = Arc::new(self.host.tab());
            let events = Events::new(BACKLOG);
            let sender = events.clone();
            let changes = app.currents.take_changes().expect("new tab");
            let forward = tokio::spawn(graph::current::forward(changes, move |event| {
                send(&sender, "current-changed", event);
                true
            }));
            Tab {
                app,
                events,
                touched: Instant::now(),
                viewer: None,
                _changes: AbortOnDropHandle::new(forward),
            }
        });
        tab.touched = Instant::now();
        self.opened.notify_one();
        read(tab)
    }

    pub fn subscribe(&self, tab: &str) -> broadcast::Receiver<Value> {
        self.tab(tab, |tab| tab.events.subscribe())
    }

    pub fn web_page(&self, session: u32) -> Option<String> {
        self.host
            .viewers
            .opened(session)
            .then(|| self.host.viewers.web_page(session))
            .flatten()
    }

    pub async fn invoke(
        &self,
        tab: &str,
        viewer: Option<u32>,
        command: &str,
        args: Value,
    ) -> Result<Value, Failure> {
        if let Some(session) = viewer
            && !self.host.viewers.opened(session)
        {
            return Err(Failure::Missing("Artifact Viewer session closed.".into()));
        }
        let app = self.tab(tab, |tab| {
            tab.viewer = viewer;
            tab.app.clone()
        });
        let caller = match viewer {
            Some(session) => human::Caller::new(&format!("viewer-{session}")),
            None => human::Caller::new(&format!("tab-{tab}")),
        };
        dispatch(&app, caller, command, args).await
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        self.host.human.cancel_all();
        self.host.viewers.reset();
    }
}

fn snapshots(tabs: &Tabs) -> Vec<(Arc<App>, Events)> {
    let mut tabs = tabs.lock().expect("browser tabs");
    tabs.retain(|_, tab| {
        if tab.events.receiver_count() > 0 || Arc::strong_count(&tab.app) > 1 {
            tab.touched = Instant::now();
        }
        tab.touched.elapsed() < RECONNECT
    });
    tabs.values()
        .map(|tab| (tab.app.clone(), tab.events.clone()))
        .collect()
}

/// Discovery alone must not open the state, reconcile a Run or start scanning checkouts.
/// Only live EventSource readers need those services. Preserve a disconnected tab's view
/// briefly for reconnect, without keeping a database subscription open on its behalf.
async fn watch(host: Arc<App>, tabs: Tabs, opened: Arc<Notify>) {
    loop {
        let views = snapshots(&tabs);
        sweep_viewers(&host, &tabs);
        if views.is_empty() {
            opened.notified().await;
        } else if views.iter().all(|(_, events)| events.receiver_count() == 0) {
            drop(views);
            tokio::select! {
                _ = opened.notified() => (),
                _ = tokio::time::sleep(RECONNECT) => (),
            }
        } else {
            drop(views);
            tokio::select! {
                _ = follow(&host, &tabs) => (),
                _ = rescan(&host, &tabs) => (),
            }
        }
    }
}

/// A browser can disappear without sending a close message. Never hold the tabs lock while
/// touching a viewer: changing an active review notifies the tabs from inside the viewer lock.
fn sweep_viewers(host: &App, tabs: &Tabs) {
    let visible = tabs
        .lock()
        .expect("browser tabs")
        .values()
        .filter_map(|tab| tab.viewer)
        .collect();
    host.viewers.expire(&visible, RECONNECT);
}

async fn rescan(host: &App, tabs: &Tabs) {
    let mut ticks = tokio::time::interval(RESCAN);
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        ticks.tick().await;
        let views = snapshots(tabs);
        sweep_viewers(host, tabs);
        let mut connected = views
            .into_iter()
            .filter(|(_, events)| events.receiver_count() > 0)
            .peekable();
        if connected.peek().is_none() {
            return;
        }
        for (app, events) in connected {
            if app.rescan().await {
                send(&events, "state-changed", json!({"resync":false}));
            }
        }
    }
}

async fn follow(host: &App, tabs: &Tabs) {
    let mut follow = Follow::new(&host.launch.state).await;
    loop {
        let update = follow.next().await;
        for done in update.finished {
            broadcast(
                tabs,
                "run-finished",
                json!({"branch":browse::BranchKey::new(&done.place),"run":done.run}),
            );
        }
        let Some(change) = update.change else {
            continue;
        };
        host.invalidate(&change).await;
        for (app, events) in snapshots(tabs) {
            app.browse.invalidate(&change);
            match &change {
                Change::SessionInvalidated(id) => {
                    send(&events, "session-changed", json!({"session":id}))
                }
                Change::DraftInvalidated(id) => {
                    send(&events, "human-draft-changed", json!({"id":id}))
                }
                _ => send(
                    &events,
                    "state-changed",
                    json!({"resync": matches!(change,Change::Resync)}),
                ),
            }
        }
    }
}

fn reply(value: impl Serialize) -> Result<Value, Failure> {
    serde_json::to_value(value).map_err(|error| Failure::Read(error.to_string()))
}
fn arg<T: DeserializeOwned>(args: &mut Value, key: &str) -> Result<T, Failure> {
    serde_json::from_value(args.get_mut(key).map(Value::take).unwrap_or_default())
        .map_err(|error| Failure::Invalid(format!("{key}: {error}")))
}

/// The arguments a page may send to run a tool: which declared tool, never what it executes.
fn tool_run_arguments(command: &str) -> Option<&'static [&'static str]> {
    match command {
        "human_run" => Some(&["id", "tool", "job"]),
        "artifact_tool_run" => Some(&["branch", "artifact", "tool", "job"]),
        _ => None,
    }
}

/// Explicit allowlist. In particular no shell, account, or executable/argument override is
/// exposed by this transport.
async fn dispatch(
    app: &App,
    caller: human::Caller,
    command: &str,
    mut args: Value,
) -> Result<Value, Failure> {
    let Some(fields) = args.as_object() else {
        return Err(Failure::Invalid("Expected command arguments.".into()));
    };
    if let Some(accepted) = tool_run_arguments(command)
        && let Some(refused) = fields.keys().find(|key| !accepted.contains(&key.as_str()))
    {
        return Err(Failure::Invalid(format!(
            "A tool runs as it is declared; {refused} is not accepted."
        )));
    }
    match command {
        "launch" => Ok(
            json!({"mode":"monitor","state":browse::PathKey::new(&app.launch.state),"reviewer":app.launch.reviewer,"request":null,"graphBranch":null}),
        ),
        "viewer_window" => {
            viewer::open_window(app, arg(&mut args, "session")?, |_| Ok(())).await?;
            reply(())
        }
        "browse" => {
            reply(browse::browse::<browse::RunOrigin>(app, arg(&mut args, "navigate")?).await?)
        }
        "redraw" => reply(browse::redraw::<browse::RunOrigin>(app)),
        "pane_complete" => reply(browse::pane_complete(app, arg(&mut args, "query")?)),
        "run_code" => reply(code::run_code(app, arg(&mut args, "run")?).await?),
        "definition" => reply(definitions::definition(
            app,
            arg(&mut args, "branch")?,
            arg(&mut args, "artifact")?,
        )?),
        "definition_source" => reply(
            definitions::definition_source(
                app,
                arg(&mut args, "branch")?,
                arg(&mut args, "artifact")?,
            )
            .await?,
        ),
        "detail" => {
            reply(detail::detail(app, arg(&mut args, "source")?, arg(&mut args, "node")?).await?)
        }
        "detail_row" => reply(
            detail::detail_row(app, arg(&mut args, "source")?, arg(&mut args, "node")?).await?,
        ),
        "graph" => {
            reply(graph::graph(app, arg(&mut args, "source")?, arg(&mut args, "known")?).await?)
        }
        "neighbours" => {
            reply(graph::neighbours(app, arg(&mut args, "source")?, arg(&mut args, "node")?).await?)
        }
        "current_open" => reply(
            graph::current::current_open(
                app,
                arg(&mut args, "branch")?,
                arg(&mut args, "refresh")?,
            )
            .await?,
        ),
        "current_scan" => reply(
            graph::current::current_scan(app, arg(&mut args, "branch")?, arg(&mut args, "node")?)
                .await?,
        ),
        "current_cancel" => {
            graph::current::current_cancel(app, arg(&mut args, "branch")?);
            reply(())
        }
        "current_close" => {
            graph::current::current_close(app, arg(&mut args, "branch")?);
            reply(())
        }
        "current_run" => reply(
            graph::current::current_run(app, arg(&mut args, "branch")?, arg(&mut args, "run")?)
                .await?,
        ),
        "current_view" => {
            reply(graph::current::current_view(app, arg(&mut args, "branch")?).await?)
        }
        "find" => {
            reply(graph::find::find(app, arg(&mut args, "source")?, arg(&mut args, "text")?).await?)
        }
        "favorites" => reply(
            graph::find::favorites(app, arg(&mut args, "source")?, arg(&mut args, "branch")?)
                .await?,
        ),
        "starred_artifacts" => {
            reply(graph::find::starred_artifacts(app, arg(&mut args, "branch")?).await?)
        }
        "star_artifact" => reply(
            graph::find::star_artifact(
                app,
                arg(&mut args, "branch")?,
                arg(&mut args, "artifact")?,
                arg(&mut args, "on")?,
            )
            .await?,
        ),
        "human_open" => {
            reply(human::human_open(app, arg(&mut args, "id")?, arg(&mut args, "reload")?).await?)
        }
        "human_claim" => reply(
            human::human_claim(app, caller, arg(&mut args, "id")?, arg(&mut args, "job")?).await?,
        ),
        "human_run" => reply(
            human::human_run(
                app,
                caller,
                arg(&mut args, "id")?,
                arg(&mut args, "tool")?,
                arg(&mut args, "job")?,
            )
            .await?,
        ),
        "artifact_tools" => reply(
            tools::artifact_tools(app, arg(&mut args, "branch")?, arg(&mut args, "artifact")?)
                .await?,
        ),
        "artifact_tool_run" => reply(
            tools::artifact_tool_run(
                app,
                caller,
                arg(&mut args, "branch")?,
                arg(&mut args, "artifact")?,
                arg(&mut args, "tool")?,
                arg(&mut args, "job")?,
            )
            .await?,
        ),
        "human_cancel" => {
            human::human_cancel(app, caller, arg(&mut args, "job")?);
            reply(())
        }
        "human_submit" => reply(
            human::human_submit(
                app,
                caller,
                arg(&mut args, "id")?,
                arg(&mut args, "verdict")?,
                arg(&mut args, "issues")?,
                arg(&mut args, "job")?,
            )
            .await?,
        ),
        "human_release" => reply(
            human::human_release(app, caller, arg(&mut args, "ids")?, arg(&mut args, "job")?)
                .await?,
        ),
        "human_draft" => reply(human::draft::human_draft(app, arg(&mut args, "id")?).await?),
        "human_draft_edit" => reply(
            human::draft::human_draft_edit(app, arg(&mut args, "id")?, arg(&mut args, "change")?)
                .await?,
        ),
        "human_draft_remove_point" => reply(
            human::draft::human_draft_remove_point(
                app,
                arg(&mut args, "id")?,
                arg(&mut args, "point")?,
            )
            .await?,
        ),
        "human_draft_submit" => reply(
            human::draft::human_draft_submit(
                app,
                caller,
                arg(&mut args, "id")?,
                arg(&mut args, "job")?,
            )
            .await?,
        ),
        "human_search" => reply(
            human::search::human_search(app, arg(&mut args, "query")?, arg(&mut args, "start")?)
                .await?,
        ),
        "human_waiting_count" => reply(human::search::human_waiting_count(app).await?),
        "human_search_complete" => {
            reply(human::search::human_search_complete(app, arg(&mut args, "query")?).await?)
        }
        "human_open_reference" => reply(
            human::search::human_open_reference(
                app,
                arg(&mut args, "id")?,
                arg(&mut args, "query")?,
            )
            .await?,
        ),
        "request_detail" => reply(request::request_detail(app, arg(&mut args, "id")?).await?),
        "transcript_open" => reply(
            transcript::transcript_open(app, arg(&mut args, "id")?, arg(&mut args, "handle")?)
                .await?,
        ),
        "transcript_window" => reply(
            transcript::transcript_window(
                app,
                arg(&mut args, "handle")?,
                arg(&mut args, "columns")?,
                arg(&mut args, "rows")?,
                arg(&mut args, "movement")?,
                arg(&mut args, "toggle")?,
                arg(&mut args, "changed")?,
            )
            .await?,
        ),
        "transcript_close" => {
            transcript::transcript_close(app, arg(&mut args, "handle")?);
            reply(())
        }
        "viewer_context" => {
            reply(viewer::viewer_context(app, caller, arg(&mut args, "session")?).await?)
        }
        "viewer_entry" => reply(viewer::viewer_entry(
            app,
            caller,
            arg(&mut args, "session")?,
        )?),
        "viewer_files" => reply(
            viewer::viewer_files(
                app,
                caller,
                arg(&mut args, "session")?,
                arg(&mut args, "path")?,
            )
            .await?,
        ),
        "viewer_read_text" => reply(
            viewer::viewer_read_text(
                app,
                caller,
                arg(&mut args, "session")?,
                arg(&mut args, "path")?,
            )
            .await?,
        ),
        "viewer_declarations" => {
            reply(viewer::viewer_declarations(app, caller, arg(&mut args, "session")?).await?)
        }
        "viewer_close" => reply(viewer::viewer_close(
            app,
            caller,
            arg(&mut args, "session")?,
        )?),
        "viewer_point" => reply(
            viewer::viewer_point(
                app,
                caller,
                arg(&mut args, "session")?,
                arg(&mut args, "review")?,
                arg(&mut args, "text")?,
            )
            .await?,
        ),
        "active_review_set" => {
            reply(viewer::active_review_set(app, arg(&mut args, "request")?).await?)
        }
        _ => Err(Failure::Missing("No such browser command.".into())),
    }
}
