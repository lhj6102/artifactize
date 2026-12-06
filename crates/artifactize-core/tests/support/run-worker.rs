//! The real library worker entry points, without a dependency on any user interface.
use artifactize_core::{runs, types::RunId};
use clap::{Parser, Subcommand};
use std::path::PathBuf;

#[derive(Parser)]
struct Arguments {
    #[arg(long)]
    repo: Option<PathBuf>,
    #[arg(long)]
    state_dir: PathBuf,
    #[command(subcommand)]
    command: Entry,
}
#[derive(Subcommand)]
enum Entry {
    #[command(name = "__engine")]
    Engine,
    #[command(name = "__verify")]
    Supervise { run_id: RunId },
    #[command(name = "__execute")]
    Execute { run_id: RunId },
}
fn main() -> Result<(), String> {
    // A fixture Run uses only the state its test gave it, never a review store the host
    // environment names. No test reaches a review store through this worker.
    // SAFETY: no other thread exists yet; the runtime starts below.
    unsafe { std::env::set_var("ARTIFACTIZE_REMOTE", "off") };
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| error.to_string())?
        .block_on(run())
}

async fn run() -> Result<(), String> {
    let args = Arguments::parse();
    if matches!(args.command, Entry::Engine) {
        let hook: runs::BeforeRunHook = std::sync::Arc::new(|state, _run_id| {
            let gate = state.join("fixture-admission");
            Box::pin(async move {
                if gate.is_dir() {
                    std::fs::write(gate.join("held"), "").map_err(|e| e.to_string())?;
                    const WATCHDOG: std::time::Duration = std::time::Duration::from_secs(60);
                    const POLL: std::time::Duration = std::time::Duration::from_millis(10);
                    tokio::time::timeout(WATCHDOG, async {
                        while !gate.join("release").is_file() {
                            tokio::time::sleep(POLL).await;
                        }
                    })
                    .await
                    .map_err(|_| "The fixture did not release worker admission.".to_owned())?;
                }
                Ok(())
            })
        });
        return runs::serve_engine_with_hook(&args.state_dir, Some(hook)).await;
    }
    let executable =
        artifactize_core::platform::current_executable().map_err(|error| error.to_string())?;
    let repo = args.repo.as_deref().unwrap_or(std::path::Path::new("."));
    let context = runs::Context::new(repo, Some(&args.state_dir), &executable)?;
    match args.command {
        Entry::Engine => unreachable!("handled above"),
        Entry::Supervise { run_id } => {
            let gate = args.state_dir.join("fixture-admission");
            if gate.is_dir() {
                std::fs::write(gate.join("held"), "").map_err(|e| e.to_string())?;
                // Poll the explicit fixture signal. The timeout only bounds a broken fixture.
                const WATCHDOG: std::time::Duration = std::time::Duration::from_secs(60);
                const POLL: std::time::Duration = std::time::Duration::from_millis(10);
                tokio::time::timeout(WATCHDOG, async {
                    while !gate.join("release").is_file() {
                        tokio::time::sleep(POLL).await;
                    }
                })
                .await
                .map_err(|_| "The fixture did not release worker admission.".to_owned())?;
            }
            let directory = args.state_dir.join("runs").join(run_id.as_str());
            runs::supervise_observing_launch(&context, &run_id, || {
                let lock = std::fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .create(true)
                    .truncate(false)
                    .open(directory.join("fixture-launch.lock"))
                    .map_err(|error| error.to_string())?;
                lock.lock().map_err(|error| error.to_string())?;
                Ok(move |owner| {
                    let _held = lock;
                    let bytes = serde_json::to_vec(&owner).map_err(|error| error.to_string())?;
                    std::fs::write(directory.join("fixture-executor.json"), bytes)
                        .map_err(|error| error.to_string())
                })
            })
            .await
        }
        Entry::Execute { run_id } => runs::execute(&context, &run_id).await,
    }
}
