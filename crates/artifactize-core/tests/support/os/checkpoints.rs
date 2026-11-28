//! Native process checkpoints used by the platform contract tests.

/// Read-only membership observation for the exact live child and Job handles.
#[cfg(windows)]
pub fn process_in_job(
    child: &tokio::process::Child,
    job: &std::os::windows::io::OwnedHandle,
) -> bool {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::JobObjects::IsProcessInJob;

    let mut in_job = 0;
    // SAFETY: both borrowed handles stay open for the query and the out pointer is valid.
    let queried = unsafe {
        IsProcessInJob(
            child.raw_handle().unwrap(),
            job.as_raw_handle(),
            &mut in_job,
        )
    };
    assert_ne!(queried, 0, "query fixture child Job membership");
    in_job != 0
}
