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

#[cfg(test)]
mod tests {
    use super::announced_endpoint;

    #[test]
    fn waits_for_a_complete_endpoint_announcement() {
        let endpoint = "/fixture runtime/chat.sock";
        let log = format!("startup diagnostic\nChat listening on {endpoint}");
        for end in 0..=log.len() {
            assert_eq!(announced_endpoint(&log[..end]), None);
        }
        assert_eq!(announced_endpoint(&format!("{log}\n")), Some(endpoint));
        assert_eq!(
            announced_endpoint(&format!("{log}\r\nunfinished diagnostic")),
            Some(endpoint)
        );
    }
}
