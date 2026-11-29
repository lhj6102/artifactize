//! Synthetic managed credentials shared by the peer fixtures and output assertions.

pub const AMBIENT_SECRET: &str = "contract-ungranted-b6c88a7f";
pub const AGENT_SECRET: &str = "contract-agent-only-af7832bd";
pub const GEMINI_SECRET: &str = "gemini-contract-secret";
pub const PLUGIN_SECRET: &str = "contract-plugin-only-b4bfda25";

pub fn spellings(secret: &str) -> [String; 3] {
    // These ASCII canaries can also appear inside JSON text or a URL. Escape the
    // first byte so the escaped spellings still match after JSON re-serialization.
    let (first, tail) = secret.split_at(1);
    let byte = first.as_bytes()[0];
    [
        secret.to_owned(),
        format!(r"\u{byte:04x}{tail}"),
        format!("%{byte:02X}{tail}"),
    ]
}

pub fn contains_managed(text: &str, granted: Option<&str>) -> bool {
    [AMBIENT_SECRET, AGENT_SECRET, PLUGIN_SECRET, GEMINI_SECRET]
        .into_iter()
        .filter(|secret| Some(*secret) != granted)
        .flat_map(spellings)
        .any(|spelling| text.contains(&spelling))
}
