//! Loopback service for the CLI JSON report contract. Tests of publication and review
//! reuse live with the CLI crate; this fixture covers the reports across released leaves.
use axum::{
    Json, Router,
    extract::{Request, State},
    http::{Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};
use tokio::{net::TcpListener, task::JoinHandle};

pub(crate) const TEAM: &str = "team-json";
pub(crate) const LOGIN: &str = "json-owner";
pub(crate) const CI_TOKEN: &str = "azt_fixture_json_token_secret";
pub(crate) const CI_PUBLISH: &str = "azt_fixture_json_publish_secret";
const SESSION: &str = "azs_fixture_json_session_secret";
const DEVICE_CODE: &str = "json-fixture-device-code";
const REUSE_TEAM: &str = "/v1/teams/team-json";
const TIME: &str = "2026-01-01T00:00:00Z";
type Records = Arc<Mutex<BTreeMap<String, Value>>>;

pub(crate) struct TeamStore {
    pub url: String,
    server: JoinHandle<()>,
}

impl TeamStore {
    pub(crate) async fn start() -> Self {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let app = Router::new()
            .fallback(respond)
            .with_state(Records::default());
        let server = tokio::spawn(async { axum::serve(listener, app).await.unwrap() });
        Self { url, server }
    }
}

impl Drop for TeamStore {
    fn drop(&mut self) {
        self.server.abort();
    }
}

async fn respond(State(records): State<Records>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let method = parts.method;
    let path = parts.uri.path();
    let auth = parts
        .headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok());
    let team = json!({"id":TEAM,"name":"Fixture","role":"owner"});
    let member = json!({"id":42,"login":LOGIN,"role":"owner"});
    let user = json!({"id":42,"login":LOGIN});
    let json = |code, value| (code, Json(value)).into_response();
    match (&method, path) {
        (&Method::POST, "/v1/auth/device") if auth.is_none() => {
            return json(
                StatusCode::OK,
                json!({
                    "deviceCode":DEVICE_CODE,"userCode":"FIXT-JSON","verificationUri":"http://127.0.0.1:1/device","interval":0,"expiresIn":30
                }),
            );
        }
        (&Method::POST, "/v1/auth/device/token") if auth.is_none() => {
            let bytes = axum::body::to_bytes(body, 1024).await.unwrap();
            assert_eq!(
                serde_json::from_slice::<Value>(&bytes).unwrap(),
                json!({"deviceCode":DEVICE_CODE})
            );
            return json(StatusCode::OK, json!({"token":SESSION,"user":user}));
        }
        _ => {}
    }
    let token = auth.and_then(|auth| auth.strip_prefix("Bearer "));
    let ci = match token {
        Some(CI_TOKEN) => Some(("ci", vec!["read"])),
        Some(CI_PUBLISH) => Some(("publisher", vec!["read", "publish"])),
        _ => None,
    };
    if token != Some(SESSION) && ci.is_none() {
        return (
            StatusCode::UNAUTHORIZED,
            [(header::WWW_AUTHENTICATE, "Bearer")],
            Json(json!({"error":"Expected the test session."})),
        )
            .into_response();
    }
    let no_content = || StatusCode::NO_CONTENT.into_response();
    match (&method, path) {
        (&Method::GET, "/v1/whoami") if let Some((name, scopes)) = &ci => json(
            StatusCode::OK,
            json!({"kind":"ci","name":name,"team":{"id":TEAM,"name":"Fixture"},"scopes":scopes}),
        ),
        (&Method::GET, "/v1/whoami") => json(
            StatusCode::OK,
            json!({"kind":"user","user":user,"teams":[team]}),
        ),
        (&Method::DELETE, "/v1/auth/session") => no_content(),
        (&Method::POST, "/v1/teams") => json(StatusCode::CREATED, team),
        (&Method::GET, "/v1/teams") => json(StatusCode::OK, json!([team])),
        (&Method::DELETE, REUSE_TEAM) => no_content(),
        (&Method::POST, "/v1/teams/team-json/invites") => json(
            StatusCode::CREATED,
            json!({"code":"fixture-invite","expiresAt":TIME}),
        ),
        (&Method::POST, "/v1/invites/fixture-invite/accept") => json(StatusCode::OK, team),
        (&Method::POST, "/v1/teams/team-json/lookup") => {
            let body = axum::body::to_bytes(body, artifactize_core::remote::MAX_SUMMARY_BYTES)
                .await
                .unwrap();
            let query: Value = serde_json::from_slice(&body).unwrap();
            let records = records.lock().unwrap();
            let result: serde_json::Map<_, _> = query["keys"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|key| {
                    let key = key.as_str().unwrap();
                    records
                        .get(key)
                        .cloned()
                        .map(|record| (key.to_owned(), record))
                })
                .collect();
            json(StatusCode::OK, json!({"records":result}))
        }
        (&Method::GET, "/v1/teams/team-json/members") => json(StatusCode::OK, json!([member])),
        (&Method::PATCH, "/v1/teams/team-json/members/42") => json(StatusCode::OK, member),
        (&Method::DELETE, "/v1/teams/team-json/members/42") => no_content(),
        (&Method::POST, "/v1/teams/team-json/tokens") => json(
            StatusCode::CREATED,
            json!({"name":"ci","scopes":["read"],"token":CI_TOKEN}),
        ),
        (&Method::GET, "/v1/teams/team-json/tokens") => json(
            StatusCode::OK,
            json!([{"name":"ci","scopes":["read"],"createdAt":TIME,"lastUsedAt":null}]),
        ),
        (&Method::DELETE, "/v1/teams/team-json/tokens/ci") => no_content(),
        (&Method::PUT, path)
            if let Some(key) = path.strip_prefix("/v1/teams/team-json/entries/") =>
        {
            if token != Some(CI_PUBLISH) {
                return json(
                    StatusCode::FORBIDDEN,
                    json!({"error":"Expected a publishing token."}),
                );
            }
            let body = axum::body::to_bytes(body, artifactize_core::remote::MAX_SUMMARY_BYTES)
                .await
                .unwrap();
            let mut record: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(record["key"], key);
            record["publisher"] = json!("publisher");
            record["publishedAt"] = json!(TIME);
            records.lock().unwrap().insert(key.to_owned(), record);
            json(
                StatusCode::CREATED,
                json!({"publisher":"publisher","publishedAt":TIME}),
            )
        }
        (&Method::DELETE, path)
            if path
                .strip_prefix("/v1/teams/team-json/entries/")
                .is_some_and(|key| key.parse::<artifactize_core::types::ReuseKey>().is_ok()) =>
        {
            no_content()
        }
        _ => json(
            StatusCode::NOT_FOUND,
            json!({"error":"No such fixture route."}),
        ),
    }
}
