//! Internal daemon entry point and SSH stdio relay.
use artifactize_chat_client::platform;
use std::{ffi::OsString, path::PathBuf, process::ExitCode};

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    match run(platform::arguments().collect()).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

async fn run(args: Vec<OsString>) -> Result<(), String> {
    match args.as_slice() {
        [command, state] if command == "__serve" => {
            artifactize_chat::daemon::serve(PathBuf::from(state)).await
        }
        [command, state, token] if command == "__plugin" => {
            let state = platform::os_unicode(state).ok_or("Invalid Chat relay path text.")?;
            let state = platform::path_from_text(state).map_err(|error| error.to_string())?;
            let token = platform::os_unicode(token).ok_or("Invalid Chat relay token.")?;
            artifactize_chat::daemon::plugin_relay(&state, token.to_owned()).await
        }
        [command] if command == "__relay" => artifactize_chat::daemon::relay().await,
        _ => Err("The Chat daemon is started by a Chat client. Use artifactize-chat.".into()),
    }
}
