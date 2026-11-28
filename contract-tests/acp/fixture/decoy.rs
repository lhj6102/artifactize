//! A separate native image: its record identifies it even with the chosen agent's environment.
mod observe;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    observe::observe("entry", serde_json::json!("decoy fixture"))
}
