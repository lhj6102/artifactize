//! Side chats (J-CHAT-SIDE): a session of its own beside the shown one, on its checkout with its
//! agent, whose first message carries a summary of the shown session's conversation as an
//! embedded text `resource` (standard ACP prompt content; the daemon builds it as a handoff
//! does). Its turns stay its own; the window shows it in a panel beside the conversation and
//! puts what a person quotes from it into the conversation's composer, unsent.
use super::{
    ChatSession, ChatToolContent, ChatView, chat_view, service, session_id, session_key,
    session_reply,
};
use crate::{App, Failure, ids::SessionKey};
use artifactize_chat_client::{self as client, Reply, Request};

/// Start a side chat of session `id`, also while `id`'s turn runs; the library refuses one for
/// a session with no agent, an archived one or a side chat.
#[tauri::command]
#[specta::specta]
pub async fn chat_side_create(
    app: tauri::State<'_, App>,
    id: SessionKey,
) -> Result<ChatSession, Failure> {
    let request = Request::CreateSide { id: session_id(id) };
    session_reply(&app, request, Failure::Action).await
}

/// Session `id`'s side chats, newest first.
#[tauri::command]
#[specta::specta]
pub async fn chat_side_chats(
    app: tauri::State<'_, App>,
    id: SessionKey,
) -> Result<Vec<ChatSession>, Failure> {
    let Reply::Sessions(sides) = app
        .chat
        .call(Request::SideChats { id: session_id(id) })
        .await
        .map_err(Failure::Read)?
    else {
        return Err(Failure::Read(service::unexpected()));
    };
    Ok(sides.into_iter().map(Into::into).collect())
}

/// Read the side chat the panel shows and follow it beside the shown session, every change of
/// it announced as the shown session's are; `None` once the panel closes.
#[tauri::command]
#[specta::specta]
pub async fn chat_side_open(
    app: tauri::State<'_, App>,
    id: Option<SessionKey>,
) -> Result<Option<ChatView>, Failure> {
    match app
        .chat
        .open_side(id.map(session_id))
        .await
        .map_err(Failure::Read)?
    {
        Some(view) => Ok(Some(chat_view(&app, view).await)),
        None => Ok(None),
    }
}

/// The summary a side chat's first message carried, as the conversation names it.
pub(super) fn summary(content: &client::ContentBlock) -> Option<ChatToolContent> {
    match content {
        client::ContentBlock::Resource { uri, .. } => {
            client::side_summary_of(uri).map(|session| ChatToolContent::Summary {
                session: session_key(&session),
            })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_side_chats_summary_is_named_as_one() {
        let main: client::SessionId = "chat-main".parse().unwrap();
        let resource = |uri: String| client::ContentBlock::Resource {
            uri,
            mime_type: Some("text/plain".into()),
            text: Some("Prior conversation handoff".into()),
            blob: None,
            truncated: false,
        };
        assert!(matches!(
            summary(&resource(client::side_summary_uri(&main))),
            Some(ChatToolContent::Summary { session }) if session == session_key(&main)
        ));
        assert!(summary(&resource("notes.txt".into())).is_none());
        assert!(
            summary(&client::ContentBlock::ResourceLink(client::Link {
                uri: client::side_summary_uri(&main),
                label: None,
            }))
            .is_none()
        );
    }
}
