use crate::support::{WATCHDOG, platform};
use artifactize_harness::{
    Content, Event, Io, Review, ToolOutput,
    budgets::Budgets,
    claude::{self, Host},
    verdict::Verdict,
};
use rig_core::completion::ToolDefinition;
use serde_json::{Value, json};
use std::path::Path;
use tokio_util::sync::CancellationToken;

#[derive(Default)]
struct Inventory {
    calls: Vec<(String, Value)>,
}

impl Io for Inventory {
    fn event(&mut self, _: Event<'_>) {}

    async fn invoke(&mut self, name: &str, arguments: Value, _: CancellationToken) -> ToolOutput {
        self.calls.push((name.to_owned(), arguments));
        ToolOutput {
            failed: false,
            content: vec![Content::Text("24 units in stock".into())],
        }
    }
}

#[tokio::test]
async fn harness_exposes_and_invokes_a_caller_supplied_tool() {
    let fixture = tempfile::tempdir().unwrap();
    platform::program_alias(
        Path::new(env!("CARGO_BIN_EXE_verify-contract-fixture")),
        fixture.path(),
        "claude",
    );
    let mut environment = platform::program_environment(fixture.path());
    environment.insert("VERIFY_FIXTURE_SUPPLIED_TOOL".into(), "1".into());
    let mut inventory = Inventory::default();
    let result = claude::review(
        Review {
            model: &"stock-model".parse().unwrap(),
            reasoning: None,
            cache_key: "inventory-test",
            system: "Check the supplied inventory.".into(),
            prompt: "Check the stock of A17.".into(),
            tools: vec![ToolDefinition {
                name: "inventory_lookup".into(),
                description: "Look up a stock code".into(),
                parameters: json!({"type":"object","properties":{"code":{"type":"string"}},"required":["code"]}),
            }],
            red_at: None,
            limits: Budgets {
                timeout: Some(WATCHDOG),
                ..Default::default()
            }
            .resolve()
            .unwrap(),
            cancellation: &CancellationToken::new(),
        },
        Host {
            environment,
            temporary_parent: fixture.path(),
            workspace: None,
            is_project: |_| Ok(false),
        },
        &mut inventory,
    )
    .await
    .expect("VE-TOOLS-FROM-ENGINE: the fixture model accepts the offered tool and its evidence");
    assert_eq!(result.verdict, Verdict::Green);
    assert_eq!(
        inventory.calls,
        [("inventory_lookup".into(), json!({"code":"A17"}))],
        "VE-TOOLS-FROM-ENGINE: the harness forwards the caller-supplied name and arguments to Io"
    );
}
