//! Tiny cross-platform runtime eval; the test controls its continuation with files.
mod acp_agent;
mod antigravity_agent;
mod native_agent;
use std::{
    env, fs,
    path::Path,
    process::ExitCode,
    thread,
    time::{Duration, Instant},
};

fn main() -> ExitCode {
    let executable = env::current_exe().expect("fixture executable path");
    if executable.file_stem().and_then(|name| name.to_str()) == Some("artifactize-desktop") {
        let receipt =
            env::var_os("ARTIFACTIZE_FIXTURE_DESKTOP_RECEIPT").expect("own Desktop launch receipt");
        let args: Vec<_> = env::args().skip(1).collect();
        fs::write(receipt, serde_json::to_vec(&args).unwrap()).unwrap();
        return ExitCode::SUCCESS;
    }
    if executable.file_stem().and_then(|name| name.to_str()) == Some("opencode") {
        acp_agent::run(&executable);
        return ExitCode::SUCCESS;
    }
    if executable.file_stem().and_then(|name| name.to_str()) == Some("agy") {
        return antigravity_agent::run();
    }
    let action = env::args().nth(1).expect("fixture action");
    match action.as_str() {
        "pass" | "announce" | "gate" | "gate-cli" | "gate-mcp" | "gate-library" | "gate-first"
        | "gate-first-red" | "gate-count" | "gate-output" => {
            if action == "gate-output" {
                println!("review output before release");
            }
            if action.starts_with("gate") {
                let marker = action
                    .strip_prefix("gate")
                    .unwrap()
                    .trim_end_matches("-red");
                let ready = format!("ready{marker}");
                fs::write(&ready, "ready").expect("publish fixture readiness");
                const MARKER_POLL: Duration = Duration::from_millis(10);
                // The workspace owns this gate, not the CLI. Exit even if a failing test
                // removes the workspace, or a faulty worker never requests cancellation.
                const GATE_WATCHDOG: Duration = Duration::from_secs(120);
                let deadline = Instant::now() + GATE_WATCHDOG;
                while !(Path::new("release").is_file()
                    || marker == "-first" && Path::new("release-first").is_file())
                {
                    if !Path::new(&ready).is_file() || Instant::now() >= deadline {
                        return ExitCode::FAILURE;
                    }
                    thread::sleep(MARKER_POLL);
                }
            }
            if action == "gate-count" {
                use std::io::Write;
                let mut marker = fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open("runtime-count")
                    .unwrap();
                writeln!(marker, "ran").unwrap();
            }
            if action == "announce" {
                println!("{}", fs::read_to_string("log-text").expect("fixture log"));
            } else {
                println!("contract runtime ran");
            }
            if action.ends_with("-red") {
                ExitCode::from(7)
            } else {
                ExitCode::SUCCESS
            }
        }
        "mark" => {
            let marker = env::args_os().nth(2).expect("absolute tool marker");
            fs::write(marker, "ran").expect("publish the tool's side effect");
            println!("{{}}");
            ExitCode::SUCCESS
        }
        "count" => {
            use std::io::Write;
            let mut marker = fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open("runtime-count")
                .unwrap();
            writeln!(marker, "ran").unwrap();
            println!("contract runtime ran");
            ExitCode::SUCCESS
        }
        "-p" => {
            native_agent::run();
            ExitCode::SUCCESS
        }
        "red" => ExitCode::from(7),
        "profile-env" => {
            assert_eq!(env::var("REVIEW_TIER").as_deref(), Ok("heavy"));
            ExitCode::SUCCESS
        }
        _ => panic!("unknown fixture action: {action}"),
    }
}
