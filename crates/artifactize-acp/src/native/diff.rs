//! Edit diffs the bundled bridges' CLIs report, as ACP `diff` content wants them: the old and
//! the new text of each hunk.

/// The old and new text of one hunk's lines: ` ` context in both, `-` only old, `+` only new.
pub(super) fn sides<'a>(lines: impl IntoIterator<Item = &'a str>) -> (String, String) {
    let (mut old, mut new) = (String::new(), String::new());
    for line in lines {
        let Some((prefix, text)) = line.split_at_checked(1) else {
            continue;
        };
        if matches!(prefix, " " | "-") {
            old.push_str(text);
            old.push('\n');
        }
        if matches!(prefix, " " | "+") {
            new.push_str(text);
            new.push('\n');
        }
    }
    (old, new)
}

/// Each hunk of a unified diff, in order.
pub(super) fn hunks(patch: &str) -> Vec<(String, String)> {
    let mut hunks: Vec<Vec<&str>> = Vec::new();
    for line in patch.lines() {
        if line.starts_with("@@ ") {
            hunks.push(Vec::new());
        } else if let Some(hunk) = hunks.last_mut() {
            hunk.push(line);
        }
    }
    hunks.into_iter().map(sides).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_unified_diff_gives_each_hunks_old_and_new_text() {
        let patch = "--- a\n+++ b\n@@ -1,2 +1,2 @@\n same\n-old\n+new\n\\ No newline at end of file\n@@ -9 +9 @@\n-x\n+y\n";
        assert_eq!(
            hunks(patch),
            [
                ("same\nold\n".to_owned(), "same\nnew\n".to_owned()),
                ("x\n".to_owned(), "y\n".to_owned())
            ]
        );
    }
}
