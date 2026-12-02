use super::*;

#[tokio::test]
async fn decodes_a_sign_in_url_after_an_informational_line() {
    let url = "https://accounts.google.com/o/oauth2/v2/auth?redirect_uri=https%3A%2F%2Fantigravity.google%2Foauth-callback";
    let native = crate::test_os::sign_in_output(&format!("Sign in to continue\nVisit {url}\n"));
    let reader = BufReader::with_capacity(3, native.as_slice());
    let mut lines = ProgramLines::new(reader, LOGIN_LINE_BYTES);
    assert!(sign_in_url(&lines.next_line().await.unwrap().unwrap()).is_none());
    let prompt = sign_in_url(&lines.next_line().await.unwrap().unwrap()).unwrap();
    assert_eq!(prompt.as_str(), url);
}

#[test]
fn a_sign_in_url_is_https_without_a_user_name() {
    assert_eq!(
        sign_in_url("Open <https://claude.example/oauth/authorize?code=true> to sign in.")
            .unwrap()
            .as_str(),
        "https://claude.example/oauth/authorize?code=true"
    );
    for refused in [
        "http://claude.example/oauth/authorize",
        "https://user:secret@claude.example/oauth/authorize",
        "file:///etc/passwd",
    ] {
        assert!(sign_in_url(refused).is_none(), "{refused}");
    }
}

#[test]
fn a_status_command_reads_claude_codes_json_and_other_clis_words() {
    assert_eq!(
        signed_in(
            true,
            r#"{"loggedIn":true,"authMethod":"claude.ai","email":"person@example.com"}"#
        ),
        State::SignedIn {
            account: Some("person@example.com".into())
        }
    );
    assert_eq!(signed_in(true, r#"{"loggedIn":false}"#), State::SignedOut);
    assert_eq!(
        signed_in(true, "Logged in using ChatGPT\n"),
        State::SignedIn { account: None }
    );
    assert_eq!(
        signed_in(true, "Logged in as person@example.com.\n"),
        State::SignedIn {
            account: Some("person@example.com".into())
        }
    );
    assert_eq!(
        signed_in(false, "Logged in using ChatGPT\n"),
        State::SignedOut
    );
    assert_eq!(signed_in(true, "Not logged in\n"), State::SignedOut);
}
