mod cli;

fn main() -> std::process::ExitCode {
    artifactize_core::cache::fingerprint_worker_entry().unwrap_or_else(cli::run)
}

/// Portable OS fixtures shared with the library's tests.
#[cfg(test)]
#[path = "../../artifactize-core/tests/support/os.rs"]
mod test_os;

/// Saved requests shared with the library's tests.
#[cfg(test)]
#[path = "../../artifactize-core/tests/support/request.rs"]
mod test_request;
