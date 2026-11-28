//! Native implementations behind portable entry points.

pub mod executable;
pub mod files;
pub mod paths;
pub mod private;
pub mod probe;
pub mod process;
pub mod program;

#[cfg(test)]
mod tests;
