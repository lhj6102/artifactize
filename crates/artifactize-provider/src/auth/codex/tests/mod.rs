use std::fs;

use rig_core::{http_client::StatusCode, test_utils::MockHttpResponse};
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::*;
use crate::llm::tests::Server;

// Pin the public scheme/host/port/path independently of implementation constants.
const REDIRECT_URI: &str = "http://localhost:1455/auth/callback";

/// An unsigned JWT with the ChatGPT account claim, as the token endpoint issues them.
pub(crate) fn jwt(account: &str, exp: u64) -> String {
    let encode = |value: Value| URL_SAFE_NO_PAD.encode(value.to_string());
    let mut claims = json!({"exp":exp});
    claims[CLAIM] = json!({"chatgpt_account_id":account});
    format!(
        "{}.{}.signature",
        encode(json!({"alg":"RS256","typ":"JWT"})),
        encode(claims)
    )
}

pub(super) fn storage(root: &Path) -> Storage {
    Storage::new(&Location::beside(&root.join("state")).unwrap()).unwrap()
}

fn tokens(access: &str, refresh: &str) -> MockHttpResponse {
    MockHttpResponse::success(
        json!({"access_token":access,"refresh_token":refresh,"expires_in":3600,"id_token":"id"})
            .to_string(),
    )
}

fn stored(storage: &Storage, access: &str, expires_at: u64) {
    storage
        .save(
            CREDENTIALS,
            &Credentials {
                access_token: access.into(),
                refresh_token: "old-refresh".into(),
                account_id: "account-1".parse().unwrap(),
                expires_at: Timestamp::from_seconds(expires_at),
                saved_at: Timestamp::from_seconds(1),
            },
        )
        .unwrap();
}

/// The server's root, which the fake treats as `/v1`.
fn root(server: &Server) -> Url {
    server.base.parse().unwrap()
}

fn form(body: &Value) -> BTreeMap<String, String> {
    url::form_urlencoded::parse(body.as_str().unwrap().as_bytes())
        .into_owned()
        .collect()
}

#[test]
fn authorize_url_carries_pkce_and_the_codex_flow_parameters() {
    let mut pending = Pending::new().unwrap();
    assert_eq!(pending.verifier.len(), 43);
    assert_eq!(URL_SAFE_NO_PAD.decode(&pending.verifier).unwrap().len(), 32);
    assert!(
        pending
            .verifier
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    );
    assert_eq!(pending.state.len(), 32);
    assert!(
        pending
            .state
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
    );
    assert_ne!(pending.state, Pending::new().unwrap().state);
    let redirect_uri = format!("http://localhost:{CALLBACK_PORT}{CALLBACK_PATH}");
    assert_eq!(redirect_uri, REDIRECT_URI);
    // RFC 7636, Appendix B: independent S256 verifier/challenge vector.
    pending.verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk".into();
    let url = pending
        .authorize_url(&AUTH_ROOT.parse().unwrap(), &redirect_uri)
        .unwrap();
    assert_eq!(url.path(), "/oauth/authorize");
    let query: BTreeMap<_, _> = url.query_pairs().into_owned().collect();
    let challenge = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
    let expected: BTreeMap<String, String> = [
        ("response_type", "code"),
        ("client_id", "app_EMoamEEZ73f0CkXaXp7hrann"),
        ("redirect_uri", "http://localhost:1455/auth/callback"),
        ("scope", "openid profile email offline_access"),
        ("code_challenge", challenge),
        ("code_challenge_method", "S256"),
        ("state", &pending.state),
        ("id_token_add_organizations", "true"),
        ("codex_cli_simplified_flow", "true"),
        ("originator", "artifactize"),
    ]
    .into_iter()
    .map(|(key, value)| (key.to_owned(), value.to_owned()))
    .collect();
    assert_eq!(query, expected);
}

#[test]
fn pasted_redirects_codes_and_states_are_checked() {
    let pending = Pending::new().unwrap();
    let state = pending.state.clone();
    for input in [
        format!("http://localhost:1455/auth/callback?code=abc&state={state}\n"),
        format!("abc#{state}"),
        format!("code=abc&state={state}"),
        "  abc  ".to_owned(),
    ] {
        assert_eq!(pending.pasted(&input).unwrap(), "abc", "{input}");
    }
    for input in [
        "http://localhost:1455/auth/callback?code=abc&state=other",
        "abc#other",
        "http://localhost:1455/auth/callback?state=x",
        "",
    ] {
        assert!(pending.pasted(input).is_err(), "{input}");
    }
}

async fn browser(port: u16, host: &str, target: &str) -> String {
    browser_at(
        std::net::SocketAddr::from(([127, 0, 0, 1], port)),
        host,
        target,
    )
    .await
}

pub(super) async fn browser_at(address: std::net::SocketAddr, host: &str, target: &str) -> String {
    let mut stream = tokio::net::TcpStream::connect(address).await.unwrap();
    stream
        .write_all(format!("GET {target} HTTP/1.1\r\nHost: {host}\r\n\r\n").as_bytes())
        .await
        .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).await.unwrap();
    response
}

#[tokio::test]
async fn login_exchanges_the_callback_code_and_saves_private_tokens() {
    let temp = tempfile::tempdir().unwrap();
    let storage = storage(temp.path());
    let access = jwt("account-1", 10_000 + 3600);
    Server::run(vec![tokens(&access, "refresh-1")], async |server| {
        let listener = Callback::bind(0).unwrap().unwrap();
        let port = listener.ipv4.local_addr().unwrap().port();
        let redirect = format!("http://localhost:{port}{CALLBACK_PATH}");
        let (send, receive) = oneshot::channel();
        let browse = async {
            let url: Url = receive.await.unwrap();
            let state = url
                .query_pairs()
                .find(|(key, _)| key == "state")
                .unwrap()
                .1
                .into_owned();
            let host = format!("localhost:{port}");
            // Wrong state, host or path never end the sign-in.
            let wrong = browser(port, &host, "/auth/callback?code=x&state=wrong").await;
            assert!(wrong.starts_with("HTTP/1.1 400"), "{wrong}");
            let foreign = format!("/auth/callback?code=x&state={state}");
            assert!(
                browser(port, "evil.example", &foreign)
                    .await
                    .starts_with("HTTP/1.1 400")
            );
            assert!(
                browser(port, &host, "/other")
                    .await
                    .starts_with("HTTP/1.1 404")
            );
            let done = browser(
                port,
                &host,
                &format!("/auth/callback?code=the-code&state={state}"),
            )
            .await;
            assert!(done.starts_with("HTTP/1.1 200"), "{done}");
            url
        };
        let root = root(server);
        let (result, url) = tokio::join!(
            sign_in_opening(
                &storage,
                &root,
                Some(listener),
                &redirect,
                None,
                None::<fn(&OsStr) -> std::future::Ready<std::io::Result<()>>>,
                |url, callback| {
                    assert!(callback);
                    send.send(url.clone()).unwrap();
                }
            ),
            browse
        );
        result.unwrap();
        let requests = server.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].line, "POST /v1/oauth/token HTTP/1.1");
        assert_eq!(
            requests[0].headers["content-type"],
            "application/x-www-form-urlencoded"
        );
        let verifier = form(&requests[0].body)["code_verifier"].clone();
        assert_eq!(
            url.query_pairs()
                .find(|(key, _)| key == "code_challenge")
                .unwrap()
                .1,
            URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
        );
        assert_eq!(
            form(&requests[0].body),
            BTreeMap::from([
                ("grant_type".into(), "authorization_code".into()),
                ("client_id".into(), "app_EMoamEEZ73f0CkXaXp7hrann".into(),),
                ("code".into(), "the-code".into()),
                ("code_verifier".into(), verifier),
                ("redirect_uri".into(), redirect.clone()),
            ])
        );
        let path = storage.directory.join(CREDENTIALS);
        assert!(
            crate::platform::is_private_file(&crate::platform::open_regular(&path).unwrap())
                .unwrap()
        );
        let saved: Credentials = storage.read(CREDENTIALS).unwrap().unwrap();
        assert_eq!(saved.access_token, access);
        assert_eq!(saved.refresh_token, "refresh-1");
        assert_eq!(saved.account_id, "account-1");
        assert_eq!(saved.expires_at.seconds() - saved.saved_at.seconds(), 3600);
        // The ID token is not kept.
        assert!(!fs::read_to_string(path).unwrap().contains("\"id\""));
    })
    .await;
}

#[tokio::test]
async fn login_accepts_a_pasted_redirect_and_rejects_unusable_token_responses() {
    let temp = tempfile::tempdir().unwrap();
    let storage = storage(temp.path());
    let without_account = MockHttpResponse::success(
        json!({"access_token":"not-a-jwt","refresh_token":"r","expires_in":3600}).to_string(),
    );
    let incomplete =
        MockHttpResponse::success(json!({"access_token":"a","expires_in":3600}).to_string());
    let rejected = MockHttpResponse::error(
        StatusCode::BAD_REQUEST,
        json!({"error":"invalid_grant","error_description":"secret detail"}).to_string(),
    );
    Server::run(
        vec![without_account, incomplete, rejected],
        async |server| {
            for expected in [
                "names no ChatGPT account",
                "Invalid Codex token response",
                "authorization code was rejected",
            ] {
                let (send, receive) = oneshot::channel();
                let error = sign_in_opening(
                    &storage,
                    &root(server),
                    None,
                    REDIRECT_URI,
                    Some(receive),
                    None::<fn(&OsStr) -> std::future::Ready<std::io::Result<()>>>,
                    |url, callback| {
                        assert!(!callback);
                        let state = url.query_pairs().find(|(key, _)| key == "state").unwrap().1;
                        send.send(format!("{REDIRECT_URI}?code=pasted&state={state}"))
                            .unwrap();
                    },
                )
                .await
                .err()
                .unwrap();
                assert!(error.contains(expected), "{error}");
                assert!(!error.contains("secret detail"), "{error}");
            }
            assert!(storage.read::<Credentials>(CREDENTIALS).unwrap().is_none());
            assert_eq!(form(&server.requests()[0].body)["code"], "pasted");
            let none = sign_in_opening(
                &storage,
                &root(server),
                None,
                REDIRECT_URI,
                None,
                None::<fn(&OsStr) -> std::future::Ready<std::io::Result<()>>>,
                |_, _| panic!("nothing to show without a way back"),
            )
            .await;
            assert!(none.unwrap_err().contains("Port 1455"));
            assert_eq!(server.requests().len(), 3);
        },
    )
    .await;
}

#[tokio::test]
async fn expiring_tokens_refresh_once_under_the_lock_and_rotate() {
    let temp = tempfile::tempdir().unwrap();
    let storage = storage(temp.path());
    stored(&storage, "old-access", 10_000 + 60);
    let fresh = jwt("account-1", 10_000 + 3600);
    Server::run(vec![tokens(&fresh, "new-refresh")], async |server| {
        let root = root(server);
        let refresh = || stored_token_at(&storage, &root, || Ok(Timestamp::from_seconds(10_000)));
        let first = refresh();
        let second = refresh();
        tokio::pin!(first, second);
        // On this current-thread runtime the server cannot reply during either poll:
        // the first holder waits for HTTP, then the second waits for its held lock.
        assert!(futures_util::poll!(&mut first).is_pending());
        assert!(futures_util::poll!(&mut second).is_pending());
        let (first, second) = tokio::join!(first, second);
        for result in [first, second] {
            let token = result.unwrap();
            assert_eq!(token.access_token, fresh);
            assert_eq!(token.account_id, "account-1");
        }
        let requests = server.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(
            form(&requests[0].body),
            BTreeMap::from([
                ("grant_type".into(), "refresh_token".into()),
                ("refresh_token".into(), "old-refresh".into()),
                ("client_id".into(), "app_EMoamEEZ73f0CkXaXp7hrann".into(),),
            ])
        );
        let saved: Credentials = storage.read(CREDENTIALS).unwrap().unwrap();
        assert_eq!(saved.refresh_token, "new-refresh");
    })
    .await;
}

#[tokio::test]
async fn terminal_refresh_codes_are_recognized_in_each_oauth_error_shape() {
    for body in [
        json!({"error":"invalid_grant"}),
        json!({"error":{"code":"invalid_grant"}}),
        json!({"error":{"code":false},"code":"invalid_grant"}),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let storage = storage(temp.path());
        stored(&storage, "old-access", 1);
        Server::run(
            vec![MockHttpResponse::error(
                StatusCode::BAD_REQUEST,
                body.to_string(),
            )],
            async |server| {
                let failure = stored_token_at(&storage, &root(server), || {
                    Ok(Timestamp::from_seconds(10_000))
                })
                .await
                .err()
                .unwrap();
                assert!(failure.message.contains("no longer valid"));
                assert!(storage.read::<Credentials>(CREDENTIALS).unwrap().is_none());
            },
        )
        .await;
    }
}

#[tokio::test]
async fn refresh_failures_keep_or_drop_the_sign_in() {
    let temp = tempfile::tempdir().unwrap();
    let storage = storage(temp.path());
    let other = jwt("account-2", 10_000 + 3600);
    Server::run(vec![
        MockHttpResponse::error(StatusCode::INTERNAL_SERVER_ERROR, "{}"),
        tokens(&other, "other-refresh"),
        MockHttpResponse::error(
            StatusCode::BAD_REQUEST,
            json!({"error":{"code":"refresh_token_reused"}}).to_string(),
        ),
    ], async |server| {
        stored(&storage, "old-access", 1);
        // A failing token endpoint is transient, so a review may retry it.
        let transient = stored_token_at(&storage, &root(server), || {
            Ok(Timestamp::from_seconds(10_000))
        })
        .await
        .err()
        .unwrap();
        assert!(transient.transient);
        let transient = transient.message;
        assert!(
            transient.contains("HTTP 500") && transient.contains("kept"),
            "{transient}"
        );
        let mismatch = stored_token_at(&storage, &root(server), || {
            Ok(Timestamp::from_seconds(10_000))
        })
        .await
        .err()
        .unwrap();
        assert!(!mismatch.transient);
        let mismatch = mismatch.message;
        assert!(mismatch.contains("another ChatGPT account"), "{mismatch}");
        assert!(storage.read::<Credentials>(CREDENTIALS).unwrap().is_some());
        let terminal = stored_token_at(&storage, &root(server), || {
            Ok(Timestamp::from_seconds(10_000))
        })
        .await
        .err()
        .unwrap();
        assert!(!terminal.transient);
        let terminal = terminal.message;
        assert!(terminal.contains("no longer valid"), "{terminal}");
        assert!(terminal.contains("artifactize login codex"), "{terminal}");
        assert!(storage.read::<Credentials>(CREDENTIALS).unwrap().is_none());
        let missing = stored_token_at(&storage, &root(server), || {
            Ok(Timestamp::from_seconds(10_000))
        })
        .await
        .err()
        .unwrap();
        assert_eq!(
            missing.message,
            "Codex is not signed in; run `artifactize login codex` or set ARTIFACTIZE_CODEX_AUTH_FILE."
        );
    }).await;
}

#[test]
fn auth_files_are_read_only_and_expired_tokens_are_never_refreshed() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("auth.json");
    let access = jwt("claim-account", 10_000 + 3600);
    let write = |value: Value| fs::write(&path, value.to_string()).unwrap();

    write(json!({
        "OPENAI_API_KEY":null,
        "tokens":{
            "id_token":"id",
            "access_token":access,
            "refresh_token":"r",
            "account_id":"file-account",
        },
        "last_refresh":"2026-10-01T00:00:00Z",
    }));
    // A file that cannot be written fails any write; one replaced by a rename gets a new
    // identity; one rewritten in place gets new contents.
    let identity = || {
        artifactize_foundation::platform::private::file_identity(
            &crate::platform::open_regular(&path).unwrap(),
        )
        .unwrap()
    };
    {
        let original = path.metadata().unwrap().permissions();
        let mut read_only = original.clone();
        read_only.set_readonly(true);
        fs::set_permissions(&path, read_only).unwrap();
        let before = (fs::read(&path).unwrap(), identity());
        let token = read_auth_file_at(&path, Timestamp::from_seconds(10_000))
            .unwrap()
            .token;
        assert_eq!(token.access_token, access);
        assert_eq!(token.account_id, "file-account");
        assert_eq!((fs::read(&path).unwrap(), identity()), before);
        fs::set_permissions(&path, original).unwrap();
    }

    write(json!({"tokens":{"access_token":access}}));
    assert_eq!(
        read_auth_file_at(&path, Timestamp::from_seconds(10_000))
            .unwrap()
            .token
            .account_id,
        "claim-account"
    );

    // The fake-provider docs' dummy file: an opaque token has no expiry to check.
    write(json!({"tokens":{"access_token":"dummy","account_id":"test"}}));
    assert_eq!(
        read_auth_file_at(&path, Timestamp::from_seconds(10_000))
            .unwrap()
            .token
            .account_id,
        "test"
    );

    write(json!({"tokens":{"access_token":jwt("a", 10_000 + 30),"refresh_token":"r"}}));
    let expired = read_auth_file_at(&path, Timestamp::from_seconds(10_000))
        .err()
        .unwrap()
        .to_string();
    assert!(expired.contains("has expired"), "{expired}");
    assert!(expired.contains("sign in with Codex again"), "{expired}");
    assert!(expired.contains("never refreshes"), "{expired}");

    for (contents, expected) in [
        (
            json!({"OPENAI_API_KEY":"sk-secret"}).to_string(),
            "no ChatGPT sign-in tokens",
        ),
        ("not json".to_owned(), "not a Codex auth file"),
        (
            json!({"tokens":{"access_token":"opaque"}}).to_string(),
            "names no ChatGPT account",
        ),
    ] {
        fs::write(&path, contents).unwrap();
        let error = read_auth_file_at(&path, Timestamp::from_seconds(10_000))
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains(expected), "{error}");
        assert!(!error.contains("sk-secret"), "{error}");
    }
    let error = read_auth_file_at(
        &temp.path().join("missing.json"),
        Timestamp::from_seconds(10_000),
    )
    .err()
    .unwrap()
    .to_string();
    assert!(
        error.starts_with("ARTIFACTIZE_CODEX_AUTH_FILE: cannot read"),
        "{error}"
    );
}

#[test]
fn typed_auth_file_import_keeps_missing_null_wrong_type_and_token_priority() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("fixture-auth.json");
    let access = jwt("claim-account", 10_000 + 3600);
    for account in [Value::Null, json!(17), json!([]), json!({}), json!("")] {
        fs::write(
            &path,
            json!({
                "extra":{"ignored":true},
                "tokens":{"access_token":access,"account_id":account,"refresh_token":42},
            })
            .to_string(),
        )
        .unwrap();
        assert_eq!(
            read_auth_file_at(&path, Timestamp::from_seconds(10_000))
                .unwrap()
                .token
                .account_id,
            "claim-account"
        );
    }
    for contents in [
        "null",
        "17",
        "[]",
        r#"[{"tokens":{"access_token":"dummy"}}]"#,
        r#"{"tokens":null}"#,
        r#"{"tokens":[]}"#,
        r#"{"tokens":{"access_token":null}}"#,
        r#"{"tokens":{"access_token":17}}"#,
        r#"{"tokens":{"access_token":""}}"#,
    ] {
        fs::write(&path, contents).unwrap();
        assert!(
            read_auth_file_at(&path, Timestamp::from_seconds(10_000))
                .err()
                .unwrap()
                .to_string()
                .contains("no ChatGPT sign-in tokens"),
            "{contents}"
        );
    }
    fs::write(
        &path,
        r#"{"tokens":{"access_token":"first","access_token":"last","account_id":"first","account_id":"last"}}"#,
    )
    .unwrap();
    let token = read_auth_file_at(&path, Timestamp::from_seconds(10_000))
        .unwrap()
        .token;
    assert_eq!(
        (token.access_token.as_str(), token.account_id.as_str()),
        ("last", "last")
    );
    fs::write(
        &path,
        r#"{"tokens":17,"tokens":{"access_token":"dummy","account_id":"final"}}"#,
    )
    .unwrap();
    assert_eq!(
        read_auth_file_at(&path, Timestamp::from_seconds(10_000))
            .unwrap()
            .token
            .account_id,
        "final"
    );
    fs::write(
        &path,
        r#"{"tokens":{"access_token":"dummy","account_id":"final"},"tokens":null}"#,
    )
    .unwrap();
    assert!(
        read_auth_file_at(&path, Timestamp::from_seconds(10_000))
            .err()
            .unwrap()
            .to_string()
            .contains("no ChatGPT sign-in tokens")
    );
}

#[tokio::test]
async fn logout_revokes_the_refresh_token_and_removes_only_own_tokens() {
    let temp = tempfile::tempdir().unwrap();
    let storage = storage(temp.path());
    Server::run(vec![
        MockHttpResponse::success("{}".to_owned()),
        MockHttpResponse::error(StatusCode::BAD_REQUEST, "{}"),
    ], async |server| {
        stored(&storage, "access", 10_000 + 3600);
        assert!(sign_out(&storage, &root(server)).await.unwrap());
        assert!(storage.read::<Credentials>(CREDENTIALS).unwrap().is_none());
        let request = &server.requests()[0];
        assert_eq!(request.line, "POST /v1/oauth/revoke HTTP/1.1");
        assert_eq!(
            request.body,
            json!({"token":"old-refresh","token_type_hint":"refresh_token","client_id":"app_EMoamEEZ73f0CkXaXp7hrann"})
        );
        // Nothing stored: nothing to revoke.
        assert!(sign_out(&storage, &root(server)).await.unwrap());
        assert_eq!(server.requests().len(), 1);
        stored(&storage, "access", 10_000 + 3600);
        assert!(!sign_out(&storage, &root(server)).await.unwrap());
        assert!(storage.read::<Credentials>(CREDENTIALS).unwrap().is_none());
    }).await;
}

/// Far longer than an answered sign-in takes; unanswered, the opener below would wait forever.
const ANSWERED: std::time::Duration = std::time::Duration::from_secs(30);

#[tokio::test]
async fn a_browser_back_before_its_opener_returns_completes_the_sign_in() {
    let temp = tempfile::tempdir().unwrap();
    let storage = storage(temp.path());
    let access = jwt("account-1", 10_000 + 3600);
    Server::run(vec![tokens(&access, "refresh-1")], async |server| {
        let listener = Callback::bind(0).unwrap().unwrap();
        let port = listener.ipv4.local_addr().unwrap().port();
        let redirect = format!("http://localhost:{port}{CALLBACK_PATH}");
        // An opener that returns only once the browser it opened has come back to the
        // callback and been answered, as one that waits for what it opened.
        let open = async |target: &OsStr| {
            let url = Url::parse(target.to_str().unwrap()).unwrap();
            let state = url
                .query_pairs()
                .find(|(key, _)| key == "state")
                .unwrap()
                .1
                .into_owned();
            let target = format!("/auth/callback?code=the-code&state={state}");
            let back = browser(port, &format!("localhost:{port}"), &target).await;
            assert!(back.starts_with("HTTP/1.1 200"), "{back}");
            Ok(())
        };
        let root = root(server);
        let signed_in = sign_in_opening(
            &storage,
            &root,
            Some(listener),
            &redirect,
            None,
            Some(open),
            |_, callback| assert!(callback),
        );
        tokio::time::timeout(ANSWERED, signed_in)
            .await
            .expect("the callback answers while the opener runs")
            .unwrap();
        let saved: Credentials = storage.read(CREDENTIALS).unwrap().unwrap();
        assert_eq!(saved.access_token, access);
    })
    .await;
}

#[tokio::test]
async fn sign_in_browser_hands_the_desktop_one_literal_url() {
    let url = Url::parse("https://example.invalid/?a=1&b=two words").unwrap();
    let mut target = None;
    open_browser(&url, async |argument| {
        target = Some(argument.to_os_string());
        Ok(())
    })
    .await;
    assert_eq!(
        target.as_deref(),
        Some(OsStr::new("https://example.invalid/?a=1&b=two%20words"))
    );
}

#[test]
fn credential_file_keeps_its_integer_second_envelope_byte_for_byte() {
    let wire = r#"{"access_token":"access","refresh_token":"refresh","account_id":"account","expires_at":18446744073709551615,"saved_at":10000}"#;
    let saved: Credentials = serde_json::from_str(wire).unwrap();
    assert_eq!(saved.saved_at, Timestamp::from_seconds(10_000));
    assert_eq!(saved.expires_at, Timestamp::from_seconds(u64::MAX));
    assert_eq!(serde_json::to_string(&saved).unwrap(), wire);
}

#[test]
fn token_expiry_seconds_are_converted_once_and_overflow_is_rejected() {
    let access = jwt("account", 13_600);
    let parse = |expires_in: Value| {
        serde_json::from_value::<TokenResponse>(
            json!({"access_token":access,"refresh_token":"refresh","expires_in":expires_in}),
        )
    };
    let saved = credentials(parse(json!(3600)).unwrap(), Timestamp::from_seconds(10_000)).unwrap();
    assert_eq!(saved.expires_at, Timestamp::from_seconds(13_600));
    assert!(credentials(parse(json!(0)).unwrap(), Timestamp::from_seconds(10_000)).is_err());
    assert!(credentials(parse(json!(1)).unwrap(), Timestamp::from_seconds(u64::MAX)).is_err());
    assert!(parse(json!(-1)).is_err());
    assert!(parse(json!("3600")).is_err());
    assert_eq!(
        claims(&access).unwrap().exp.0,
        Some(Timestamp::from_seconds(13_600))
    );
}

mod callback;
mod redirect;

#[test]
fn sign_in_status_never_presents_credentials_as_paths_or_timestamps() {
    let secret = "fixture-auth-path-key";
    let seconds = 729_361_453;
    let managed = crate::secret::Inventory::new([secret.to_owned(), seconds.to_string()]);
    let status = public_status(
        Status::File {
            path: PathBuf::from("fixture-%61uth-path-key"),
            expiry: FileExpiry::Usable {
                expires_at: Some(Timestamp::from_seconds(seconds)),
            },
        },
        &managed,
    )
    .unwrap();
    let wire = serde_json::to_value(status).unwrap();
    assert_eq!(wire["source"], "file");
    assert_eq!(wire["authFile"], "");
    assert_eq!(wire["expiresAt"], Value::Null);
}
