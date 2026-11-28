//! Internal daemon entry point and SSH stdio relay.
use std::{ffi::OsString, path::PathBuf, process::ExitCode};

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    match run(std::env::args_os().skip(1).collect()).await {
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
            artifactize_chat::daemon::plugin_relay(
                &PathBuf::from(state),
                token.to_string_lossy().into_owned(),
            )
            .await
        }
        [command] if command == "__relay" => artifactize_chat::daemon::relay().await,
        _ => Err("The Chat daemon is started by a Chat client. Use artifactize-chat.".into()),
    }
}
