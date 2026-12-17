//! Real loopback and private IPC, with only a miniature bundled page in place of the UI.
use super::*;
use crate::{changes::transport::Endpoint, test_os};
use reqwest::{Client, StatusCode, header as h};
use serde_json::{Value, json};
use std::{fs, path::PathBuf};

const TAB: &str = "5708e318-6756-4bfe-aa8e-41caf027f32a";
const OTHER_TAB: &str = "1a263ebb-2ad7-4fa5-bf04-6cd4f461ed61";

fn assets(name: &str) -> Option<(&'static str, &'static [u8])> {
    (name == "index.html").then_some(("text/html", b"Review"))
}

struct Namespaces(Vec<PathBuf>);

impl Drop for Namespaces {
    fn drop(&mut self) {
        for path in &self.0 {
            let result = platform::remove_tree(path);
            if !std::thread::panicking() {
                result.unwrap();
            }
        }
    }
}

/// Own the runtime as well as both external IPC namespaces: stop even a panicking
/// fixture's connection tasks and background observers before deleting the state.
fn fixture<F: AsyncFnOnce(&Service, &Path)>(test: F) {
    let root = test_os::tempdir();
    let state = root.path().join("state");
    platform::create_private_dir(&state).unwrap();
    let program = platform::current_executable().unwrap();
    let service = Service::new(&state, &program).unwrap();
    let _namespaces = Namespaces(vec![
        service.endpoint.directory().to_owned(),
        Endpoint::new(&state).unwrap().directory().to_owned(),
    ]);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(test(&service, &program));
}

#[test]
fn discovery_and_pairing_protect_calls_streams_and_frames() {
    fixture(async |service, program| {
        let state = service.state.clone();
        let task = tokio::spawn(async move {
            serve(&state, Browser::new(&state).unwrap(), assets)
                .await
                .unwrap();
        });
        // Don't let ensure spawn a test executable: wait for its live sibling first.
        tokio::time::timeout(Duration::from_secs(15), async {
            while service.endpoint.connect().await.is_err() {
                assert!(!task.is_finished());
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let origin = ensure(&service.state, program).await.unwrap();
        assert_eq!(ensure(&service.state, program).await.unwrap(), origin);
        assert!(origin.starts_with("http://127.0.0.1:"));
        let client = Client::builder().no_proxy().build().unwrap();
        let page = client
            .get(format!("{origin}/?request=h1"))
            .header("Sec-Fetch-Site", "cross-site")
            .header("Sec-Fetch-Mode", "navigate")
            .header("Sec-Fetch-Dest", "document")
            .send()
            .await
            .unwrap();
        assert!(!page.headers().contains_key(h::SET_COOKIE));
        assert!(
            page.headers()[h::CONTENT_SECURITY_POLICY]
                .to_str()
                .unwrap()
                .contains("frame-ancestors 'none'")
        );
        assert_eq!(page.text().await.unwrap(), "Review");
        let session = || {
            client
                .get(format!("{origin}/session"))
                .header("X-Artifactize", "1")
                .header("X-Artifactize-Tab", TAB)
        };
        for bad in [
            session().header(h::HOST, "foreign.test"),
            session().header("Sec-Fetch-Site", "same-site"),
            session().header(h::ORIGIN, "null"),
        ] {
            assert_eq!(bad.send().await.unwrap().status(), StatusCode::FORBIDDEN);
        }
        let status: Value = session().send().await.unwrap().json().await.unwrap();
        assert_eq!(status["paired"], false);
        let path = service.state.join("web-code.txt");
        assert_eq!(status["codeFile"], platform::path_text(&path));
        assert!(test_os::private_file(&path));
        let code = fs::read_to_string(&path).unwrap();
        let post = |path: &str| {
            client
                .post(format!("{origin}/{path}"))
                .header(h::ORIGIN, &origin)
                .header("X-Artifactize-Tab", TAB)
        };
        let pair = || {
            post("pair")
                .header("X-Artifactize", "1")
                .json(&json!({"code":code}))
        };
        let response = pair().send().await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let cookie = response.headers()[h::SET_COOKIE].to_str().unwrap();
        assert!(cookie.contains("HttpOnly") && cookie.contains("SameSite=Strict"));
        let cookie = cookie.split(';').next().unwrap().to_owned();
        let response: Value = response.json().await.unwrap();
        let proof = response["proof"].as_str().unwrap();
        assert!(!path.exists());
        assert_eq!(
            pair().send().await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
        let call = || {
            post("api/launch")
                .header("X-Artifactize", "1")
                .json(&json!({}))
        };
        for bad in [
            call(),
            call().header(h::COOKIE, &cookie),
            call().header("X-Artifactize-Proof", proof),
        ] {
            assert_eq!(bad.send().await.unwrap().status(), StatusCode::UNAUTHORIZED);
        }
        let trusted = |request: reqwest::RequestBuilder| {
            request
                .header(h::COOKIE, &cookie)
                .header("X-Artifactize-Proof", proof)
        };
        for bad in [
            trusted(post("api/launch").json(&json!({}))),
            trusted(call()).header("Sec-Fetch-Site", "cross-site"),
            trusted(call()).header("Sec-Fetch-Mode", "no-cors"),
            trusted(call()).header(h::ORIGIN, "http://foreign.test"),
        ] {
            assert_eq!(bad.send().await.unwrap().status(), StatusCode::FORBIDDEN);
        }
        assert_eq!(
            trusted(call())
                .header("X-Artifactize-Viewer", "-1")
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::BAD_REQUEST
        );
        let launch: Value = trusted(call()).send().await.unwrap().json().await.unwrap();
        assert_eq!(launch["mode"], "monitor");
        let events = |tab: &str| client.get(format!("{origin}/events?tab={tab}"));
        assert_eq!(
            events(TAB).send().await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            events(OTHER_TAB)
                .header(h::COOKIE, &cookie)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::UNAUTHORIZED
        );
        let register = client
            .get(format!("{origin}/session"))
            .header("X-Artifactize", "1")
            .header("X-Artifactize-Tab", OTHER_TAB);
        let status: Value = trusted(register)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(status, json!({"paired": true}));
        let stream = events(OTHER_TAB)
            .header(h::COOKIE, &cookie)
            .send()
            .await
            .unwrap();
        assert_eq!(stream.headers()[h::CONTENT_TYPE], "text/event-stream");
        drop(stream);
        let frame = || {
            client
                .get(format!("{origin}/plugin/1?tab={TAB}"))
                .header(h::COOKIE, &cookie)
        };
        assert_eq!(
            frame().send().await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            frame()
                .header("Sec-Fetch-Site", "same-origin")
                .header("Sec-Fetch-Dest", "iframe")
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::NOT_FOUND
        );
        drop(client);
        shutdown(&service.state, program).await.unwrap();
        task.await.unwrap();
    });
}

#[test]
fn the_service_idles_after_the_last_reader_and_rejects_another_executable() {
    fixture(async |service, _| {
        let another = test_os::executable_named(&service.state, "other");
        let other = Service::new(&service.state, &another).unwrap();
        let _other = Namespaces(vec![other.endpoint.directory().to_owned()]);
        let listener = service.endpoint.listen().unwrap();
        assert!(other.endpoint.connect().await.is_err());
        tokio::time::pause();
        let activity = Activity(Arc::new(Mutex::new(Instant::now())));
        let connected = activity.started();
        let wait = service.until_idle(listener, 1, &activity);
        tokio::pin!(wait);
        assert!(tokio::time::timeout(IDLE, &mut wait).await.is_err());
        drop(connected);
        assert!(tokio::time::timeout(IDLE / 2, &mut wait).await.is_err());
        tokio::time::timeout(IDLE, &mut wait)
            .await
            .unwrap()
            .unwrap();
    });
}

#[test]
fn a_connected_reader_cannot_keep_a_removed_states_server_alive() {
    fixture(async |service, _| {
        let listener = service.endpoint.listen().unwrap();
        tokio::time::pause();
        let activity = Activity(Arc::new(Mutex::new(Instant::now())));
        let _connected = activity.started();
        let wait = service.until_idle(listener, 1, &activity);
        tokio::pin!(wait);
        assert!(
            tokio::time::timeout(Duration::from_secs(2), &mut wait)
                .await
                .is_err()
        );
        platform::remove_tree(&service.state).unwrap();
        tokio::time::timeout(Duration::from_secs(2), &mut wait)
            .await
            .unwrap()
            .unwrap();
    });
}

#[tokio::test(start_paused = true)]
async fn pairing_throttles_guesses_and_rotates_expired_codes() {
    let root = test_os::tempdir();
    let state = root.path().join("state");
    platform::create_private_dir(&state).unwrap();
    let mut auth = Auth::new(state.clone(), "fixture");
    auth.code_file().unwrap();
    let file = state.join("web-code.txt");
    let first = fs::read_to_string(&file).unwrap();
    for _ in 0..5 {
        assert_eq!(
            auth.pair("wrong", TAB).unwrap_err().0,
            StatusCode::UNAUTHORIZED
        );
    }
    assert_eq!(
        auth.pair(&first, TAB).unwrap_err().0,
        StatusCode::TOO_MANY_REQUESTS
    );
    tokio::time::advance(Duration::from_secs(11 * 60)).await;
    assert_eq!(
        auth.pair(&first, TAB).unwrap_err().0,
        StatusCode::UNAUTHORIZED
    );
    auth.code_file().unwrap();
    assert!(auth.pair(&fs::read_to_string(&file).unwrap(), TAB).is_ok());
}
