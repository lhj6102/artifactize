//! Real loopback and private IPC, with only a miniature bundled page in place of the UI.
use super::*;
use crate::{changes::transport::Endpoint, test_os};
use reqwest::{Client, StatusCode, header as h};
use serde_json::{Value, json};
use std::path::PathBuf;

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
fn a_fresh_client_needs_no_pairing_but_other_hosts_origins_and_sites_are_refused() {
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
        let port = origin.strip_prefix("http://127.0.0.1:").unwrap();
        let client = Client::builder().no_proxy().build().unwrap();
        let page = || {
            client
                .get(format!("{origin}/?request=h1"))
                .header("Sec-Fetch-Site", "cross-site")
                .header("Sec-Fetch-Mode", "navigate")
                .header("Sec-Fetch-Dest", "document")
        };
        let opened = page().send().await.unwrap();
        assert!(!opened.headers().contains_key(h::SET_COOKIE));
        assert!(
            opened.headers()[h::CONTENT_SECURITY_POLICY]
                .to_str()
                .unwrap()
                .contains("frame-ancestors 'none'")
        );
        assert_eq!(opened.text().await.unwrap(), "Review");
        // A DNS name rebound to loopback reaches the port, but not under the server's Host.
        let foreign = page().header(h::HOST, format!("rebound.test:{port}"));
        assert_eq!(
            foreign.send().await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
        let call = || {
            client
                .post(format!("{origin}/api/launch"))
                .header(h::ORIGIN, &origin)
                .header("X-Artifactize", "1")
                .header("X-Artifactize-Tab", TAB)
                .json(&json!({}))
        };
        let launch = call().send().await.unwrap();
        assert_eq!(launch.status(), StatusCode::OK);
        assert!(!launch.headers().contains_key(h::SET_COOKIE));
        let launch: Value = launch.json().await.unwrap();
        assert_eq!(launch["mode"], "monitor");
        // Each variant differs from the accepted call in exactly one header.
        let rebound = format!("rebound.test:{port}");
        let localhost = format!("localhost:{port}");
        for (name, value) in [
            (h::HOST.as_str(), Some(rebound.as_str())),
            (h::HOST.as_str(), Some(localhost.as_str())),
            (h::ORIGIN.as_str(), Some("http://foreign.test")),
            (h::ORIGIN.as_str(), Some("http://127.0.0.1:1")),
            (h::ORIGIN.as_str(), Some("null")),
            (h::ORIGIN.as_str(), None),
            ("sec-fetch-site", Some("cross-site")),
            ("sec-fetch-site", Some("same-site")),
            ("sec-fetch-mode", Some("no-cors")),
            ("x-artifactize", None),
            (h::CONTENT_TYPE.as_str(), Some("text/plain")),
        ] {
            let mut request = call().build().unwrap();
            match value {
                Some(value) => request.headers_mut().insert(name, value.parse().unwrap()),
                None => request.headers_mut().remove(name),
            };
            let status = client.execute(request).await.unwrap().status();
            assert_eq!(status, StatusCode::FORBIDDEN, "{name}: {value:?}");
        }
        assert_eq!(
            call()
                .header("X-Artifactize-Viewer", "-1")
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::BAD_REQUEST
        );
        let read = client
            .get(format!("{origin}/api/launch"))
            .header("X-Artifactize", "1")
            .header("X-Artifactize-Tab", TAB)
            .send()
            .await
            .unwrap();
        assert_eq!(read.status(), StatusCode::NOT_FOUND);
        let events = |tab: &str| client.get(format!("{origin}/events?tab={tab}"));
        for bad in [
            events(TAB).header(h::ORIGIN, "http://foreign.test"),
            events(TAB).header("Sec-Fetch-Site", "cross-site"),
            events(TAB).header("Sec-Fetch-Dest", "script"),
            events(TAB).header(h::HOST, format!("rebound.test:{port}")),
        ] {
            assert_eq!(bad.send().await.unwrap().status(), StatusCode::FORBIDDEN);
        }
        assert_eq!(
            events("not-a-tab").send().await.unwrap().status(),
            StatusCode::BAD_REQUEST
        );
        let stream = events(OTHER_TAB)
            .header("Sec-Fetch-Site", "same-origin")
            .header("Sec-Fetch-Mode", "cors")
            .header("Sec-Fetch-Dest", "empty")
            .send()
            .await
            .unwrap();
        assert_eq!(stream.headers()[h::CONTENT_TYPE], "text/event-stream");
        drop(stream);
        let frame = |path: &str, site: &str| {
            client
                .get(format!("{origin}{path}"))
                .header("Sec-Fetch-Site", site)
                .header("Sec-Fetch-Dest", "iframe")
        };
        for (request, status) in [
            (
                client.get(format!("{origin}/plugin/1")),
                StatusCode::FORBIDDEN,
            ),
            (frame("/plugin/1", "cross-site"), StatusCode::FORBIDDEN),
            (
                frame(&format!("/plugin/1?tab={TAB}"), "same-origin"),
                StatusCode::BAD_REQUEST,
            ),
            (frame("/plugin/1", "same-origin"), StatusCode::NOT_FOUND),
        ] {
            assert_eq!(request.send().await.unwrap().status(), status);
        }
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
