//! Read the daemon's readiness announcement from a snapshot of its log.

pub const LISTENING: &str = "Chat listening on ";

pub fn announced_endpoint(log: &str) -> Option<&str> {
    // The daemon can write the prefix, endpoint and newline separately. Unlike
    // `lines()` on the whole snapshot, this ignores the still-in-progress tail.
    let last_newline = log.rfind('\n')?;
    log[..=last_newline]
        .lines()
        .find_map(|line| line.strip_prefix(LISTENING))
}
