use super::*;

#[test]
fn a_signed_in_status_names_the_method_and_plan_but_not_the_account() {
    let stdout = br#"{"loggedIn":true,"authMethod":"claude.ai","apiProvider":"firstParty","email":"a@example.com","orgName":"A","subscriptionType":"max"}"#;
    assert_eq!(
        read_status(
            stdout,
            b"",
            &ProcessOutcome::from_native(std::process::ExitStatus::default())
        ),
        Status::SignedIn {
            method: "claude.ai".into(),
            plan: Some("max".into())
        }
    );
}

#[test]
fn a_signed_out_status_is_read_from_its_json() {
    let stdout = br#"{"loggedIn":false,"authMethod":"none","apiProvider":"firstParty"}"#;
    assert_eq!(
        read_status(
            stdout,
            b"",
            &ProcessOutcome::from_native(std::process::ExitStatus::default())
        ),
        Status::SignedOut
    );
}

#[test]
fn an_unreadable_status_is_claude_codes_own_error() {
    assert_eq!(
        read_status(
            b"",
            b"error: unknown command 'auth'\n",
            &ProcessOutcome::from_native(std::process::ExitStatus::default())
        ),
        Status::Failed {
            error: "Claude Code could not report its sign-in: error: unknown command 'auth'".into()
        }
    );
}

#[test]
fn the_printed_url_is_found_in_its_line() {
    assert_eq!(
        url_in(
            "If the browser didn't open, visit: https://claude.com/cai/oauth/authorize?code=true&state=s"
        ),
        Some(
            "https://claude.com/cai/oauth/authorize?code=true&state=s"
                .parse()
                .unwrap()
        )
    );
    assert_eq!(url_in("Opening browser to sign in…"), None);
}

#[test]
fn a_pasted_code_is_one_line() {
    assert_eq!(code("  abc#def\n").unwrap(), "abc#def");
    assert!(code("abc\ndef").is_err());
    assert!(code("  ").is_err());
}
