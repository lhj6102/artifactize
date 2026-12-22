//! The names the CLI knows the review's tools by. It puts `mcp_<server>_` before a tool's
//! name and, without saying so, does not offer the model a tool whose whole name is over 64
//! bytes. artifactize's names can be longer, so such a tool gets a shorter one here. The
//! saved conversation keeps the tool's own name.

use std::collections::{HashMap, HashSet};

use rig_core::completion::ToolDefinition;

/// The longest name the CLI offers the model.
const NAME_BYTES: usize = 64;
/// The name of artifactize's MCP server in a review. It is not `artifactize`: with that name
/// the CLI uses the artifactize MCP server a person installed for all their projects, and
/// the model gets its tools instead of the review's. The name is fixed, because the CLI keeps
/// a directory for every server name it ever saw.
pub const SERVER: &str = "afzreview";
/// What the CLI puts before the name of a tool this server offers.
const PREFIX: &str = "mcp_afzreview_";

pub struct Names {
    /// The tools as the CLI gets them.
    pub offered: Vec<ToolDefinition>,
    /// The own names of those offered under another.
    own: HashMap<String, String>,
}

impl Names {
    pub fn new(tools: &[ToolDefinition]) -> Self {
        let room = NAME_BYTES - PREFIX.len();
        let mut taken: HashSet<String> = tools.iter().map(|tool| tool.name.clone()).collect();
        let mut own = HashMap::new();
        let offered = tools
            .iter()
            .map(|tool| {
                if tool.name.len() <= room {
                    return tool.clone();
                }
                let short = (1..)
                    .map(|number| {
                        let end = format!("_{number}");
                        let start = tool.name.floor_char_boundary(room - end.len());
                        format!("{}{end}", &tool.name[..start])
                    })
                    .find(|short| !taken.contains(short))
                    .expect("there are more numbers than tools");
                taken.insert(short.clone());
                own.insert(short.clone(), tool.name.clone());
                ToolDefinition {
                    name: short,
                    description: format!(
                        "This is the tool {}, under a shorter name. {}",
                        tool.name, tool.description
                    ),
                    parameters: tool.parameters.clone(),
                }
            })
            .collect();
        Self { offered, own }
    }

    /// The own name of the tool offered as `offered`.
    pub fn own<'a>(&'a self, offered: &'a str) -> &'a str {
        self.own.get(offered).map_or(offered, String::as_str)
    }

    /// The own name of the tool the CLI calls `name`, if the review's server offers it.
    pub fn called<'a>(&'a self, name: &'a str) -> Option<&'a str> {
        name.strip_prefix(PREFIX).map(|offered| self.own(offered))
    }
}

#[cfg(test)]
mod tests;
