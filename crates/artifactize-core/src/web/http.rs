//! HTTP is an edge: parse the small, fixed transport vocabulary here. The browser
//! command allowlist, argument types and operations live in the shared surface.
use std::{convert::Infallible, io, sync::Arc, time::Duration};

use axum::{
    Json,
    body::{Body, to_bytes},
    extract::{Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header as h},
    response::{
        Html, IntoResponse, Response, Sse,
        sse::{Event, KeepAlive},
    },
};
use futures_util::stream;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::{sync::broadcast::error::RecvError, time::timeout};

use super::{Active, Server, header};

const PAGE_POLICY: &str = "default-src 'none'; script-src 'self'; worker-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self' data:; connect-src 'self'; frame-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'";
// A viewer is a single, opaque document. Even if opened outside the host iframe it
// cannot share the application's origin, load network resources or invoke commands.
const PLUGIN_POLICY: &str = "sandbox allow-scripts; default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: blob:; font-src data:; frame-src about: data: blob:; frame-ancestors 'self'; base-uri 'none'; form-action 'none'";
/// Accommodate long review drafts without accepting arbitrarily large in-memory bodies.
const MAX_ARGS: usize = 2 * 1024 * 1024;
/// The pairing body contains just one short string.
const MAX_PAIR: usize = 1024;
/// A stalled client must not occupy a body reader indefinitely on loopback.
const BODY_TIMEOUT: Duration = Duration::from_secs(10);

pub(super) struct Rejected(pub StatusCode, pub &'static str);
const FORBIDDEN: Rejected = Rejected(
    StatusCode::FORBIDDEN,
    "This request is not from the local review page.",
);
const UNPAIRED: Rejected = Rejected(
    StatusCode::UNAUTHORIZED,
    "Pair this browser before using the review page.",
);
const BAD_REQUEST: Rejected = Rejected(StatusCode::BAD_REQUEST, "Invalid browser request.");
const MISSING: Rejected = Rejected(StatusCode::NOT_FOUND, "Page not found.");

impl From<io::Error> for Rejected {
    fn from(_: io::Error) -> Self {
        Self(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Could not access the private pairing file.",
        )
    }
}

impl IntoResponse for Rejected {
    fn into_response(self) -> Response {
        (self.0, Json(json!({"kind":"invalid", "message":self.1}))).into_response()
    }
}

pub(super) async fn handle(State(server): State<Arc<Server>>, request: Request) -> Response {
    let mut response = route(&server, request)
        .await
        .unwrap_or_else(IntoResponse::into_response);
    let headers = response.headers_mut();
    headers
        .entry(h::CONTENT_SECURITY_POLICY)
        .or_insert(HeaderValue::from_static(PAGE_POLICY));
    headers.insert(h::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    // No cross-origin referrers. Unlike no-referrer this preserves the exact Origin
    // on same-origin JSON POSTs rather than asking the browser to serialize it as null.
    headers.insert(h::REFERRER_POLICY, HeaderValue::from_static("same-origin"));
    headers.insert(
        h::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        "cross-origin-resource-policy",
        HeaderValue::from_static("same-origin"),
    );
    headers.insert(
        "cross-origin-opener-policy",
        HeaderValue::from_static("same-origin"),
    );
    response
}

fn absent_or(headers: &HeaderMap, name: &str, expected: &str) -> bool {
    !headers.contains_key(name) || header(headers, name) == Some(expected)
}

fn tab(value: Option<&str>) -> Result<&str, Rejected> {
    // crypto.randomUUID() in canonical hyphenated form, with no URL decoding or aliases.
    value
        .filter(|id| {
            id.len() == 36
                && id.bytes().enumerate().all(|(i, b)| match i {
                    8 | 13 | 18 | 23 => b == b'-',
                    _ => b.is_ascii_hexdigit(),
                })
        })
        .ok_or(BAD_REQUEST)
}

fn viewer(value: &str) -> Result<u32, Rejected> {
    value
        .parse::<u32>()
        .ok()
        .filter(|id| id.to_string() == value)
        .ok_or(BAD_REQUEST)
}

async fn body(body: Body, limit: usize) -> Result<Value, Rejected> {
    let bytes = timeout(BODY_TIMEOUT, to_bytes(body, limit))
        .await
        .map_err(|_| Rejected(StatusCode::REQUEST_TIMEOUT, "Request body timed out."))?
        .map_err(|_| {
            Rejected(
                StatusCode::PAYLOAD_TOO_LARGE,
                "Cannot read this request body.",
            )
        })?;
    serde_json::from_slice::<Value>(&bytes)
        .ok()
        .filter(Value::is_object)
        .ok_or(BAD_REQUEST)
}

fn asset(server: &Server, name: &str) -> Result<Response, Rejected> {
    let (mime, bytes) = (server.assets)(name).ok_or(MISSING)?;
    Ok(([(h::CONTENT_TYPE, mime)], bytes).into_response())
}

async fn route(server: &Server, request: Request) -> Result<Response, Rejected> {
    let (parts, content) = request.into_parts();
    let headers = &parts.headers;
    let path = parts.uri.path();
    if header(headers, "host") != Some(&server.host)
        || parts.uri.authority().is_some()
        || !absent_or(headers, "origin", &server.origin)
    {
        return Err(FORBIDDEN);
    }
    // A conversation may be on another site. Permit a top-level navigation to the
    // bundled shell only: no data, cookie issuance or action follows from this GET.
    if parts.method == Method::GET
        && path == "/"
        && absent_or(headers, "sec-fetch-mode", "navigate")
        && absent_or(headers, "sec-fetch-dest", "document")
    {
        return asset(server, "index.html");
    }
    if !absent_or(headers, "sec-fetch-site", "same-origin") {
        return Err(FORBIDDEN);
    }
    if (parts.method == Method::POST || matches!(path, "/session" | "/events"))
        && (!absent_or(headers, "sec-fetch-dest", "empty")
            || (headers.contains_key("sec-fetch-mode")
                && !matches!(
                    header(headers, "sec-fetch-mode"),
                    Some("same-origin" | "cors")
                )))
    {
        return Err(FORBIDDEN);
    }
    match parts.method {
        Method::GET => get(server, headers, path, parts.uri.query()),
        Method::POST if parts.uri.query().is_none() => {
            if header(headers, "origin") != Some(&server.origin)
                || header(headers, "x-artifactize") != Some("1")
                || !header(headers, "content-type").is_some_and(|mime| {
                    mime.split(';')
                        .next()
                        .is_some_and(|m| m.trim().eq_ignore_ascii_case("application/json"))
                })
            {
                return Err(FORBIDDEN);
            }
            post(server, headers, path, content).await
        }
        _ => Err(Rejected(
            StatusCode::METHOD_NOT_ALLOWED,
            "Method not allowed.",
        )),
    }
}

fn get(
    server: &Server,
    headers: &HeaderMap,
    path: &str,
    query: Option<&str>,
) -> Result<Response, Rejected> {
    if !matches!(path, "/session" | "/events") && !path.starts_with("/plugin/") {
        return asset(server, path.strip_prefix('/').ok_or(MISSING)?);
    }
    if !server.service.current() {
        return Err(UNPAIRED);
    }
    if path == "/session" {
        if header(headers, "x-artifactize") != Some("1") || query.is_some() {
            return Err(FORBIDDEN);
        }
        let tab = tab(header(headers, "x-artifactize-tab"))?;
        let mut auth = server.auth.lock().expect("browser session lock");
        let status = if auth.register(headers, tab) {
            server.activity.touch();
            json!({"paired": true})
        } else {
            json!({"paired": false, "codeFile": auth.code_file()?})
        };
        return Ok(Json(status).into_response());
    }
    let tab = tab(query.and_then(|q| q.strip_prefix("tab=")))?;
    if !server
        .auth
        .lock()
        .expect("browser session lock")
        .authorized(headers, tab, true)
    {
        return Err(UNPAIRED);
    }
    let active = server.activity.started();
    if path == "/events" {
        return Ok(events(server, tab, active));
    }
    if header(headers, "sec-fetch-dest") != Some("iframe")
        || header(headers, "sec-fetch-site") != Some("same-origin")
    {
        return Err(FORBIDDEN);
    }
    let session = viewer(path.strip_prefix("/plugin/").ok_or(MISSING)?)?;
    let html = server.browser.web_page(session).ok_or(MISSING)?;
    Ok(([(h::CONTENT_SECURITY_POLICY, PLUGIN_POLICY)], Html(html)).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Pair {
    code: String,
}

async fn post(
    server: &Server,
    headers: &HeaderMap,
    path: &str,
    content: Body,
) -> Result<Response, Rejected> {
    let tab = tab(header(headers, "x-artifactize-tab"))?;
    if path == "/pair" {
        let Pair { code } =
            serde_json::from_value(body(content, MAX_PAIR).await?).map_err(|_| BAD_REQUEST)?;
        let (cookie, proof) = server
            .auth
            .lock()
            .expect("browser session lock")
            .pair(&code, tab)?;
        server.activity.touch();
        return Ok(([(h::SET_COOKIE, cookie)], Json(json!({"proof":proof}))).into_response());
    }
    let command = path
        .strip_prefix("/api/")
        .filter(|name| {
            !name.is_empty()
                && name
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        })
        .ok_or(MISSING)?;
    if !server
        .auth
        .lock()
        .expect("browser session lock")
        .authorized(headers, tab, false)
    {
        return Err(UNPAIRED);
    }
    let viewer = if headers.contains_key("x-artifactize-viewer") {
        Some(viewer(
            header(headers, "x-artifactize-viewer").ok_or(BAD_REQUEST)?,
        )?)
    } else {
        None
    };
    let args = body(content, MAX_ARGS).await?;
    // A request can outlast a state-directory replacement, even between idle checks.
    // Don't let a session paired to the old directory act on the new one's reviews.
    if !server.service.current() {
        return Err(UNPAIRED);
    }
    let _active = server.activity.started();
    Ok(
        match server.browser.invoke(tab, viewer, command, args).await {
            Ok(reply) => Json(reply).into_response(),
            Err(failure) => (StatusCode::BAD_REQUEST, Json(failure)).into_response(),
        },
    )
}

fn events(server: &Server, tab: &str, active: Active) -> Response {
    let rx = server.browser.subscribe(tab);
    let stream = stream::unfold((rx, active), |(mut rx, active)| async move {
        let message = match rx.recv().await {
            Ok(event) => event,
            Err(RecvError::Lagged(_)) => json!({"event":"state-changed","payload":{"resync":true}}),
            Err(RecvError::Closed) => return None,
        };
        Some((
            Ok::<_, Infallible>(Event::default().data(message.to_string())),
            (rx, active),
        ))
    });
    Sse::new(stream)
        .keep_alive(KeepAlive::default())
        .into_response()
}
