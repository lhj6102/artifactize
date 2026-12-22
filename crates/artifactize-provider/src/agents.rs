//! The agent catalog both stacks read: every coding-agent CLI artifactize knows, how a person
//! signs in to it, how its Chat runs over ACP and how its Review runs, and the API providers
//! artifactize calls itself. It is static data: nothing here starts a process.

use crate::names::HttpProvider;

/// A coding-agent CLI. A person sets it up by signing in to the CLI itself; what it can do
/// (Chat, Review) follows from this entry, never from a switch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Agent {
    /// The catalog ID: a Chat target's agent and, for an agent that can review, an eval's
    /// `backend`.
    pub id: &'static str,
    pub name: &'static str,
    /// The CLI the person installs and signs in to.
    pub program: &'static str,
    /// Who keeps the login: the CLI itself, never artifactize.
    pub kept_by: &'static str,
    /// Where the CLI's own installation instructions are.
    pub install_url: &'static str,
    /// Arguments to the CLI’s own self-update command; never an artifactize installer.
    pub update: Option<&'static [&'static str]>,
    pub sign_in: SignIn,
    pub chat: Chat,
    pub review: Review,
}

/// How a person signs in to an agent's CLI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignIn {
    /// The CLI has commands of its own for each step: the arguments after its program.
    Commands {
        status: &'static [&'static str],
        login: &'static [&'static str],
        logout: &'static [&'static str],
    },
    /// The CLI signs in through its ACP mode, with these arguments after its program.
    Acp { login: &'static [&'static str] },
    /// The CLI signs in only in its own interactive terminal: the person runs this there.
    Terminal { command: &'static str },
}

/// How an agent's Chat runs over ACP.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Chat {
    /// The CLI speaks ACP itself, with these arguments after its program.
    Native { args: &'static [&'static str] },
    /// artifactize speaks ACP for the installed CLI; no additional install is needed.
    Bundled,
}

/// How an agent's Review runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Review {
    /// An artifactize reviewer harness runs it, under the CLI's own sign-in.
    Harness(Harness),
    /// It cannot review; the reason is shown beside *Chat only*.
    ChatOnly { reason: &'static str },
}

/// The reviewer harnesses artifactize has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Harness {
    /// Claude Code in stream-json mode, isolated, under Claude Code's own sign-in.
    ClaudeCode,
    /// The provider's turn driver over the Codex API, with the Codex CLI's own sign-in.
    Codex,
    /// The Antigravity CLI in headless stream-json mode, isolated, under its own sign-in.
    Antigravity,
}

impl Harness {
    /// Whether reviews on this harness are still an experiment: its limits are measured on
    /// the CLI rather than documented by its vendor, so they can change under it.
    pub const fn experimental(self) -> bool {
        match self {
            Self::ClaudeCode | Self::Codex => false,
            Self::Antigravity => true,
        }
    }
}

/// The built-in agents, in the order Settings lists them.
pub const AGENTS: &[Agent] = &[
    Agent {
        id: "claude",
        name: "Claude",
        program: "claude",
        kept_by: "Claude Code",
        install_url: "https://docs.anthropic.com/en/docs/claude-code/setup",
        // code.claude.com/docs/en/cli-reference
        update: Some(&["update"]),
        sign_in: SignIn::Commands {
            status: &["auth", "status", "--json"],
            login: &["auth", "login"],
            logout: &["auth", "logout"],
        },
        chat: Chat::Bundled,
        review: Review::Harness(Harness::ClaudeCode),
    },
    Agent {
        id: "codex",
        name: "Codex",
        program: "codex",
        kept_by: "Codex CLI",
        install_url: "https://developers.openai.com/codex/cli",
        // developers.openai.com/codex/cli/reference
        update: Some(&["update"]),
        sign_in: SignIn::Commands {
            status: &["login", "status"],
            login: &["login"],
            logout: &["logout"],
        },
        chat: Chat::Bundled,
        review: Review::Harness(Harness::Codex),
    },
    Agent {
        id: "antigravity",
        name: "Antigravity",
        program: "agy",
        kept_by: "Antigravity CLI",
        install_url: "https://antigravity.google/",
        // antigravity.google/docs/cli/reference
        update: Some(&["update"]),
        sign_in: SignIn::Acp {
            login: &["acp", "--login"],
        },
        chat: Chat::Native { args: &["acp"] },
        review: Review::Harness(Harness::Antigravity),
    },
    Agent {
        id: "opencode",
        name: "OpenCode",
        program: "opencode",
        kept_by: "OpenCode",
        install_url: "https://opencode.ai/docs/",
        // opencode.ai/docs/cli/commands
        update: Some(&["upgrade"]),
        sign_in: SignIn::Terminal {
            command: "opencode auth login",
        },
        chat: Chat::Native { args: &["acp"] },
        review: Review::ChatOnly {
            reason: "artifactize has no reviewer harness for OpenCode yet.",
        },
    },
    Agent {
        id: "copilot",
        name: "Copilot",
        program: "copilot",
        kept_by: "GitHub Copilot CLI",
        install_url: "https://docs.github.com/copilot/how-tos/set-up/install-copilot-cli",
        // docs.github.com/en/copilot/reference/cli-command-reference
        update: Some(&["update"]),
        sign_in: SignIn::Terminal {
            command: "copilot, then /login",
        },
        chat: Chat::Native { args: &["--acp"] },
        review: Review::ChatOnly {
            reason: "artifactize has no reviewer harness for Copilot yet.",
        },
    },
    Agent {
        id: "cursor",
        name: "Cursor",
        program: "cursor-agent",
        kept_by: "Cursor Agent",
        install_url: "https://cursor.com/docs/cli/installation",
        // cursor.com/help/integrations/cli (agent and cursor-agent are aliases)
        update: Some(&["update"]),
        sign_in: SignIn::Commands {
            status: &["status"],
            login: &["login"],
            logout: &["logout"],
        },
        chat: Chat::Native { args: &["acp"] },
        review: Review::ChatOnly {
            reason: "artifactize has no reviewer harness for Cursor yet.",
        },
    },
    Agent {
        id: "goose",
        name: "Goose",
        program: "goose",
        kept_by: "Goose",
        install_url: "https://block.github.io/goose/docs/getting-started/installation",
        // goose-docs.ai/docs/guides/updating-goose
        update: Some(&["update"]),
        sign_in: SignIn::Terminal {
            command: "goose configure",
        },
        chat: Chat::Native { args: &["acp"] },
        review: Review::ChatOnly {
            reason: "artifactize has no reviewer harness for Goose yet.",
        },
    },
    Agent {
        id: "pi",
        name: "pi",
        program: "pi",
        kept_by: "pi",
        install_url: "https://www.npmjs.com/package/@earendil-works/pi-coding-agent",
        // docs.pi.dev/latest/cli (only pi itself, not installed extensions)
        update: Some(&["update", "--self"]),
        sign_in: SignIn::Terminal {
            command: "pi, then /login",
        },
        chat: Chat::Bundled,
        review: Review::ChatOnly {
            reason: "artifactize has no reviewer harness for pi yet.",
        },
    },
];

/// Alternate Google credentials, taken out of the Antigravity CLI's environment so that Chat
/// and Review use its own Google sign-in.
pub const ANTIGRAVITY_ALTERNATE_AUTH: &[&str] = &[
    "GEMINI_API_KEY",
    "GOOGLE_API_KEY",
    "GOOGLE_APPLICATION_CREDENTIALS",
    "GOOGLE_GENAI_USE_VERTEXAI",
];

/// Set for every Antigravity CLI artifactize starts: it never updates itself meanwhile.
pub const ANTIGRAVITY_ENVIRONMENT: &[(&str, &str)] = &[("AGY_CLI_DISABLE_AUTO_UPDATE", "true")];

/// Earlier names of built-in agents, still accepted where a saved name or a declaration
/// carries one: an eval's `backend = "claude-agent"` and Chat's retired ACP preset IDs.
const FORMER_IDS: &[(&str, &str)] = &[
    ("claude-agent", "claude"),
    ("claude-acp", "claude"),
    ("codex-acp", "codex"),
];

/// The built-in agent with this ID, or with an earlier name of it.
pub fn agent(id: &str) -> Option<&'static Agent> {
    let id = FORMER_IDS
        .iter()
        .find_map(|(former, current)| (*former == id).then_some(*current))
        .unwrap_or(id);
    AGENTS.iter().find(|agent| agent.id == id)
}

/// The built-in agent that reviews with this harness.
pub fn reviewer(harness: Harness) -> &'static Agent {
    AGENTS
        .iter()
        .find(|agent| agent.review == Review::Harness(harness))
        .expect("every harness belongs to one built-in agent")
}

/// An API provider artifactize calls itself, for Chat and Review alike.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApiProvider {
    pub provider: HttpProvider,
    pub name: &'static str,
}

/// The built-in API providers, in the order Settings lists them. Codex is an agent, not an
/// API provider: its Review uses the Codex CLI's sign-in and its Chat runs over ACP.
pub const API_PROVIDERS: &[ApiProvider] = &[
    ApiProvider {
        provider: HttpProvider::Openai,
        name: "OpenAI",
    },
    ApiProvider {
        provider: HttpProvider::Anthropic,
        name: "Anthropic",
    },
    ApiProvider {
        provider: HttpProvider::Gemini,
        name: "Gemini API",
    },
];

#[cfg(test)]
mod tests;
