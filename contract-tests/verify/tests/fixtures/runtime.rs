//! Tiny cross-platform runtime eval; the test controls its continuation with files.
use std::{env, fs, path::Path, process::ExitCode, thread, time::Duration};

fn main() -> ExitCode {
    let action = env::args().nth(1).expect("fixture action");
    match action.as_str() {
        "pass" | "announce" | "gate" | "gate-cli" | "gate-mcp" | "gate-library" => {
            if action.starts_with("gate") {
                let marker = action.strip_prefix("gate").unwrap();
                fs::write(format!("ready{marker}"), "ready").expect("publish fixture readiness");
                const MARKER_POLL: Duration = Duration::from_millis(10);
                while !Path::new("release").is_file() {
                    thread::sleep(MARKER_POLL);
                }
            }
            if action == "announce" {
                println!("{}", fs::read_to_string("log-text").expect("fixture log"));
            } else {
                println!("contract runtime ran");
            }
            ExitCode::SUCCESS
        }
        "red" => ExitCode::from(7),
        _ => panic!("unknown fixture action: {action}"),
    }
}
