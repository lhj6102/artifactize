use super::*;

fn model(value: &str, resolved: &str, name: &str) -> wire::Model {
    wire::Model {
        value: value.into(),
        resolved_model: Some(resolved.into()),
        display_name: Some(name.into()),
        supports_effort: None,
        supported_effort_levels: None,
        default_effort: None,
    }
}

#[test]
fn aliases_list_the_model_they_run_once() {
    let listed = listed(vec![
        model("default", "claude-opus-5-5", "Default (recommended)"),
        model("opus", "claude-opus-5-5", "Opus 5.5"),
        model("fable", "claude-fable-5-2", "Fable 5.2"),
        model("claude-fable-5-1", "claude-fable-5-1", "Fable 5.1"),
    ]);
    let listed: Vec<(String, String)> = listed
        .into_iter()
        .map(|model| (model.slug.to_string(), model.display_name))
        .collect();
    assert_eq!(
        listed,
        [
            ("claude-opus-5-5".to_owned(), "Opus 5.5".to_owned()),
            ("claude-fable-5-2".into(), "Fable 5.2".into()),
            ("claude-fable-5-1".into(), "Fable 5.1".into()),
        ]
    );
}
