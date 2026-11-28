use rig_core::test_utils::MockHttpResponse;
use serde_json::json;

use super::*;
use crate::llm::tests::Server;

#[tokio::test]
async fn api_key_models_use_provider_headers_and_follow_anthropic_pages() {
    Server::run(
        vec![MockHttpResponse::success(
            json!({"data":[
                {"id":"z-model"}, {"id":"a-model", "name":"A model"}
            ]})
            .to_string(),
        )],
        async |openai| {
            let models = list_at(
                Api::OpenaiResponses,
                "openai-key",
                &openai.base,
                &Inventory::new(["openai-key".into()]),
            )
            .await
            .unwrap();
            assert_eq!(
                serde_json::to_value(models).unwrap(),
                json!([
                    {"slug":"z-model","display_name":"z-model","efforts":[],"default_effort":null},
                    {"slug":"a-model","display_name":"A model","efforts":[],"default_effort":null}
                ])
            );
            let requests = openai.requests();
            assert_eq!(requests[0].line, "GET /v1/models HTTP/1.1");
            assert_eq!(requests[0].headers["authorization"], "Bearer openai-key");
            assert!(!requests[0].headers.contains_key("x-api-key"));
            assert!(requests[0].body.is_null());
        },
    )
    .await;

    Server::run(
        vec![
            MockHttpResponse::success(
                json!({
                    "data":[{"id":"first", "display_name":"First","efforts":[],"default_effort":null}],
                    "has_more":true,
                    "last_id":"first",
                })
                .to_string(),
            ),
            MockHttpResponse::success(
                json!({"data":[{"id":"second", "display_name":"Second","efforts":[],"default_effort":null}],"has_more":false})
                    .to_string(),
            ),
        ],
        async |anthropic| {
            let models = list_at(Api::Anthropic, "anthropic-key", &anthropic.base, &Inventory::new(["anthropic-key".into()]))
                .await
                .unwrap();
            assert_eq!(
                serde_json::to_value(models).unwrap(),
                json!([
                    {"slug":"first","display_name":"First","efforts":[],"default_effort":null},
                    {"slug":"second","display_name":"Second","efforts":[],"default_effort":null}
                ])
            );
            let requests = anthropic.requests();
            assert_eq!(requests[0].line, "GET /v1/models HTTP/1.1");
            assert_eq!(requests[1].line, "GET /v1/models?after_id=first HTTP/1.1");
            assert_eq!(requests[0].headers["x-api-key"], "anthropic-key");
            assert!(requests[0].headers.contains_key("anthropic-version"));
            assert!(!requests[0].headers.contains_key("authorization"));
        },
    )
    .await;
}

#[tokio::test]
async fn model_listing_errors_do_not_expose_api_keys() {
    for backend in [Api::OpenaiResponses, Api::Anthropic] {
        Server::run(
            vec![MockHttpResponse::error(
                rig_core::http_client::StatusCode::UNAUTHORIZED,
                json!({"error":{"message":"Invalid secret-key", "type":"authentication_error"}})
                    .to_string(),
            )],
            async |server| {
                let error = list_at(
                    backend,
                    "secret-key",
                    &server.base,
                    &Inventory::new(["secret-key".into()]),
                )
                .await
                .err()
                .unwrap();
                // The provider's text held the key: withheld whole, as every server text is.
                assert_eq!(
                    error,
                    format!("Model listing failed: {}", crate::secret::WITHHELD)
                );
            },
        )
        .await;
    }
    // Text without the key still explains the failure.
    Server::run(
        vec![MockHttpResponse::error(
            rig_core::http_client::StatusCode::UNAUTHORIZED,
            json!({"error":{"message":"Invalid API key\n", "type":"authentication_error"}})
                .to_string(),
        )],
        async |server| {
            let error = list_at(
                Api::OpenaiResponses,
                "secret-key-value",
                &server.base,
                &Inventory::new(["secret-key-value".into()]),
            )
            .await
            .err()
            .unwrap();
            assert_eq!(error, "Invalid API key");
        },
    )
    .await;
}
