//! Process identity spellings used by the installed native session recorder.

use artifactize_foundation::platform::process::running_process_start_time;

/// The decimal kernel start token (boot ticks on Linux, FILETIME on Windows).
#[cfg(not(target_os = "macos"))]
pub(crate) fn process_start_token(pid: u32) -> Option<String> {
    running_process_start_time(pid)
        .ok()
        .map(|start| start.to_string())
}

/// `ps -o lstart=` under the C locale and UTC, as recorded on macOS. Format the kernel's
/// birth time without running a command, retaining the day column's leading space.
#[cfg(target_os = "macos")]
pub(crate) fn process_start_token(pid: u32) -> Option<String> {
    use time::OffsetDateTime;

    // The platform process layer reports microseconds; OffsetDateTime accepts nanoseconds.
    const NANOS_PER_MICROSECOND: i128 = 1_000;
    let ticks = running_process_start_time(pid).ok()?;
    let date = OffsetDateTime::from_unix_timestamp_nanos(i128::from(ticks) * NANOS_PER_MICROSECOND)
        .ok()?;
    let weekday = date.weekday().to_string();
    let month = date.month().to_string();
    Some(format!(
        "{} {} {:>2} {:02}:{:02}:{:02} {:04}",
        &weekday[..3],
        &month[..3],
        date.day(),
        date.hour(),
        date.minute(),
        date.second(),
        date.year()
    ))
}
