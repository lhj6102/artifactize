use super::*;

#[test]
fn a_model_is_listed_once_with_its_efforts() {
    let models = listed(
        "Fetching available models...\n\
         gemini-4-hydrogen-high\tGemini Hydrogen (High)\n\
         gemini-4-hydrogen-low\tGemini Hydrogen (Low)\n\
         gemini-pro-orchestrator\tOrchestrator\n\
         claude-opus-5-5-high\tClaude Opus 5.5 (High)\n",
    );
    let shown: Vec<_> = serde_json::to_value(&models)
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .map(|model| {
            (
                model["slug"].as_str().unwrap().to_owned(),
                model["display_name"].as_str().unwrap().to_owned(),
                model["efforts"].clone(),
            )
        })
        .collect();
    assert_eq!(
        shown,
        [
            (
                "gemini-4-hydrogen".into(),
                "Gemini Hydrogen".into(),
                serde_json::json!(["high", "low"])
            ),
            (
                "gemini-pro-orchestrator".into(),
                "Orchestrator".into(),
                serde_json::json!([])
            ),
            (
                "claude-opus-5-5".into(),
                "Claude Opus 5.5".into(),
                serde_json::json!(["high"])
            ),
        ]
    );
}
