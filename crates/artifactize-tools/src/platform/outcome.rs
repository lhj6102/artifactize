pub use artifactize_foundation::platform::process::{ProcessEnd, ProcessOutcome};

/// Return the standalone command’s numeric result to the host process.
pub fn exit_code(code: u8) -> std::process::ExitCode {
    std::process::ExitCode::from(code)
}
