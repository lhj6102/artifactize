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
