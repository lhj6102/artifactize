//! The artifactize desktop app: every live branch, its Runs and Current, and the waiting Human
//! reviews in one Tauri window.
//!
//! The Rust side owns no state of its own beyond UI snapshots and the schedules it keeps for
//! scheduled verifies ([`schedule`]): it reads through the library's
//! [`artifactize_core::monitor::live::Loader`] and acts through the same
//! [`artifactize_core::review::Job`]s as the terminal review. Commands and events are typed with
//! tauri-specta; [`bindings`] is the single list of what the frontend may call.

mod browse;
mod chat;
mod code;
mod definitions;
mod detail;
#[cfg(feature = "e2e")]
mod e2e_input;
mod failure;
mod generation;
mod graph;
mod human;
mod ids;
mod launch;
mod release;
mod request;
mod runtimes;
mod schedule;
mod settings;
mod status;
mod tools;
mod transcript;
mod watch;

mod viewer;
mod windows;

pub use failure::Failure;
pub use ids::{JobId, SignInId, TranscriptHandle};
pub use launch::{Launch, Mode};

use specta_typescript::Typescript;
use std::{path::Path, sync::Arc};
use tauri::Manager;
use tauri_specta::{Builder, collect_commands, collect_events};

/// Where the generated TypeScript bindings live, relative to this crate.
pub const BINDINGS: &str = "ui/src/ipc/bindings.ts";

/// Every command and event the frontend can use, with their TypeScript types.
pub fn bindings<R: tauri::Runtime>() -> Builder<R> {
    Builder::new()
        .commands(collect_commands![
            launch::launch,
            chat::chat_create,
            chat::chat_set_target,
            chat::chat_set_view,
            chat::chat_set_worktree,
            chat::chat_rename,
            chat::chat_shelve,
            chat::chat_remove,
            chat::chat_latest_for_branch,
            chat::chat_default_target,
            chat::chat_list,
            chat::chat_agent_sessions,
            chat::chat_open_agent_session,
            chat::chat_branches,
            chat::chat_mark_seen,
            chat::chat_look,
            chat::chat_open,
            chat::side::chat_side_create,
            chat::side::chat_side_chats,
            chat::side::chat_side_open,
            chat::changes::chat_changes,
            chat::chat_send,
            chat::chat_prespawn,
            chat::chat_permission_respond,
            chat::chat_question_respond,
            chat::chat_trust_grant,
            chat::chat_trust_list,
            chat::chat_trust_revoke,
            chat::chat_stop,
            chat::chat_open_link,
            chat::mention::chat_mentions,
            chat::plan::chat_plan_artifacts,
            chat::first_run::chat_open_project,
            chat::first_run::chat_first_run,
            chat::first_run::chat_starters,
            chat::commit::chat_commit_offer,
            chat::mcp::chat_mcp_list,
            chat::mcp::chat_mcp_add,
            chat::mcp::chat_mcp_edit,
            chat::mcp::chat_mcp_remove,
            chat::mcp::chat_mcp_set_enabled,
            chat::mcp::chat_mcp_set_builtin_enabled,
            chat::mcp::chat_mcp_capabilities,
            browse::browse,
            browse::redraw,
            browse::pane_complete,
            detail::detail,
            detail::detail_row,
            human::human_open,
            human::search::human_open_reference,
            human::search::human_search,
            human::search::human_search_complete,
            human::search::human_waiting_count,
            human::draft::human_draft,
            human::draft::human_draft_edit,
            human::draft::human_draft_remove_point,
            human::draft::human_draft_submit,
            human::human_claim,
            human::human_run,
            human::human_cancel,
            human::human_submit,
            human::human_release,
            graph::graph,
            graph::neighbours,
            graph::find::find,
            graph::find::favorites,
            graph::find::starred_artifacts,
            graph::find::star_artifact,
            graph::current::current_open,
            graph::current::current_scan,
            graph::current::current_cancel,
            graph::current::current_close,
            graph::current::current_run,
            graph::current::current_view,
            definitions::definition,
            definitions::definition_source,
            code::run_code,
            tools::artifact_tools,
            tools::artifact_tool_run,
            viewer::viewer_context,
            viewer::viewer_entry,
            viewer::viewer_files,
            viewer::viewer_read_text,
            viewer::viewer_declarations,
            viewer::viewer_close,
            viewer::viewer_point,
            viewer::active_review_set,
            windows::viewer_window,
            windows::pet_show,
            windows::main_focus,
            windows::main_close,
            request::request_detail,
            release::release_notice,
            release::release_open,
            human::human_taken,
            human::human_release_taken,
            transcript::transcript_open,
            transcript::transcript_window,
            transcript::transcript_close,
            settings::providers_list,
            settings::provider_key_save,
            settings::provider_key_remove,
            settings::provider_custom_save,
            settings::provider_custom_remove,
            settings::agents_catalog,
            settings::agents_set_up,
            settings::agent_status,
            settings::agent_login_start,
            settings::agent_login_prompt,
            settings::agent_login_wait,
            settings::agent_login_paste,
            settings::agent_login_cancel,
            settings::agent_logout,
            settings::agent_update,
            settings::chat_agents_list,
            settings::chat_agent_catalogues,
            settings::chat_agent_probe,
            settings::chat_agent_custom_save,
            settings::chat_agent_custom_remove,
            settings::chat_agent_registry_list,
            settings::chat_agent_registry_install,
            settings::models_list,
            settings::remote_status,
            settings::remote_login_start,
            settings::remote_login_open,
            settings::remote_login_poll,
            settings::remote_login_cancel,
            settings::remote_logout,
            settings::remote_set_share,
            settings::remote_push,
            settings::remote_team_create,
            settings::remote_team_list,
            settings::remote_team_use,
            settings::remote_team_delete,
            settings::remote_team_invite,
            settings::remote_team_join,
            settings::remote_team_members,
            settings::remote_team_role,
            settings::remote_team_remove,
            settings::remote_team_leave,
            settings::remote_token_add,
            settings::remote_token_list,
            settings::remote_token_revoke,
            settings::signoff_grace,
            settings::signoff_grace_set,
            settings::usage_report,
            settings::chat_session_usage,
            chat::notice::notify,
            schedule::schedules,
            schedule::schedule_save,
            schedule::schedule_turn,
            schedule::schedule_remove,
            schedule::schedule_run,
        ])
        .events(collect_events![
            watch::StateChanged,
            watch::RunFinished,
            viewer::ActiveReviewChanged,
            watch::SessionChanged,
            chat::ChatAttention,
            schedule::SchedulesChanged,
            human::log::HumanToolLog,
            human::draft::HumanDraftChanged,
            graph::current::CurrentChanged
        ])
        .constant("PRECEDENCE", graph::precedence())
        .constant(
            "REVIEW_DEFAULT_QUERY",
            artifactize_core::review::search::DEFAULT,
        )
}

/// Write the TypeScript bindings to `path`.
pub fn export(path: &Path) -> Result<(), String> {
    bindings::<tauri::Wry>()
        .export(
            Typescript::default().header("// Generated by artifactize-desktop; do not edit.\n"),
            path,
        )
        .map_err(|error| error.to_string())
}

/// The shared state behind every command, one per app.
pub struct App {
    pub launch: Launch,
    chat: chat::Chat,
    chat_worktrees: watch::ChatWorktrees,
    mentions: Arc<chat::mention::Mentions>,
    browse: browse::Browse,
    code: code::Saved,
    human: human::Reviews,
    currents: Arc<graph::current::Currents>,
    sites: tools::Sites,
    transcripts: transcript::Transcripts,
    settings: settings::Settings,
    generation: generation::Generation,
    viewers: viewer::Sessions,
    windows: windows::Windows,
    notices: chat::notice::Notices,
    schedules: schedule::Schedules,
}

impl App {
    pub fn new(launch: Launch) -> Self {
        Self {
            browse: browse::Browse::new(launch.repo.clone()),
            code: code::Saved::default(),
            chat: chat::Chat::new(&launch.state, launch.chat_state.as_deref()),
            chat_worktrees: watch::ChatWorktrees::default(),
            schedules: schedule::Schedules::new(
                &launch.state,
                std::sync::Arc::new(schedule::SystemClock),
            ),
            mentions: Arc::default(),
            launch,
            human: human::Reviews::default(),
            currents: Arc::default(),
            sites: tools::Sites::default(),
            transcripts: transcript::Transcripts::default(),
            settings: settings::Settings::default(),
            generation: generation::Generation::default(),
            viewers: viewer::Sessions::default(),
            windows: windows::Windows::default(),
            notices: chat::notice::Notices::default(),
        }
    }

    /// Current belongs to a live checkout, not to the presence of a Run in Browse.
    async fn current_workspace(
        &self,
        branch: &browse::BranchKey,
    ) -> Result<std::path::PathBuf, Failure> {
        let place = branch.to_place();
        let listed_error = match self.browse.branch(&place) {
            Ok(listed) => match place.checked_workspace(listed.workspace).await {
                Ok(workspace) => return Ok(workspace),
                Err(error) => Failure::Missing(error),
            },
            Err(error) => error,
        };
        let request = artifactize_chat_client::Request::Workspace {
            branch: crate::chat::chat_place(branch),
        };
        // A checkout only Chat knows of: asked for once this app uses Chat.
        if !self.chat.in_use() {
            return Err(listed_error);
        }
        match self.chat.call(request).await {
            Ok(artifactize_chat_client::Reply::Workspace(Some(workspace))) => Ok(workspace),
            Ok(_) => Err(listed_error),
            Err(error) => Err(Failure::Read(format!(
                "Chat cannot be reached, so the checkouts only Chat knows are not shown: {error}"
            ))),
        }
    }

    /// Note the state origin a read found and return the state's generation. A replaced state
    /// (the monitor's [`Origin::replaces`]) drops the Human caches, claims taken here, running
    /// jobs and Current scans of the old one.
    ///
    /// [`Origin::replaces`]: artifactize_core::monitor::Origin::replaces
    fn observe(&self, origin: artifactize_core::monitor::Origin) -> u32 {
        self.generation.observe(origin, || {
            self.human.reset();
            self.currents.reset();
            self.viewers.reset();
            self.windows.close_viewers(self);
            self.windows.hide_pet_if_inactive(self);
        })
    }

    /// A closing window cancels running Human tools, Current scans and Settings sign-ins, and
    /// stops following Chat; Chat's daemon keeps its own sessions.
    pub fn close(&self) -> impl std::future::Future<Output = ()> + use<> {
        self.human.cancel_all();
        self.chat.close();
        self.schedules.close();
        self.viewers.reset();
        let scans = self.currents.stop();
        let sign_ins = self.settings.close();
        async move {
            tokio::join!(scans, sign_ins);
        }
    }
}

/// Build the Tauri app around `launch` on `builder`'s runtime; the caller runs it.
pub fn app<R: tauri::Runtime>(builder: tauri::Builder<R>, launch: Launch) -> tauri::Builder<R> {
    let specta = bindings::<R>();
    let state = launch.state.clone();
    let commands = specta.invoke_handler();
    builder
        .manage(App::new(launch))
        .plugin(tauri_plugin_notification::init())
        .invoke_handler(move |invoke| {
            #[cfg(feature = "e2e")]
            if invoke.message.command() == "e2e_input" {
                return e2e_input::handle(invoke);
            }
            commands(invoke)
        })
        .setup(move |app| {
            specta.mount_events(app);
            app.state::<App>().viewers.forward(app.handle().clone());
            app.state::<App>().windows.attach(app.handle().clone());
            let changed = app.handle().clone();
            app.state::<App>().chat.on_change(move |session| {
                let _ = tauri_specta::Event::emit(&watch::SessionChanged { session }, &changed);
            });
            let told = app.handle().clone();
            app.state::<App>().chat.on_attention(move |attention| {
                let _ = tauri_specta::Event::emit(&attention, &told);
            });
            app.state::<App>().notices.attach(app.handle().clone());
            app.state::<App>().schedules.attach(app.handle().clone());
            let command_state = state.clone();
            tauri::async_runtime::spawn_blocking(move || {
                if let Err(error) =
                    artifactize_core::platform::desktop_commands::setup(&command_state)
                {
                    eprintln!("cannot make the artifactize command available: {error}");
                }
                eprintln!("desktop command setup complete");
            });
            watch::spawn(app.handle().clone(), state);
            if let Some(events) = app.state::<App>().human.take_events() {
                human::log::forward(app.handle().clone(), events);
            }
            if let Some(changes) = app.state::<App>().currents.take_changes() {
                graph::current::forward(app.handle().clone(), changes);
            }
            Ok(())
        })
        .register_asynchronous_uri_scheme_protocol(
            windows::SCHEME,
            |context, request, responder| {
                responder.respond(windows::page(
                    context.app_handle(),
                    context.webview_label(),
                    &request,
                ));
            },
        )
        .on_window_event(windows::on_event)
}
