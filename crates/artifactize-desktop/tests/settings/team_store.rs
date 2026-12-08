//! The Settings caller sees the public device prompt, account and team actions, never the
//! session credential. The provider speaks the cloud HTTP contract, not the IPC wire types.
use super::support::{Reply, Request, os};
use serde_json::{Value, json};
use std::{path::PathBuf, sync::Mutex};

pub(super) const ECHO_FLAG: &str = "DESKTOP_TEST_REMOTE_ECHO";
const SESSION: &str = "fixture-session-token-never-real";
const DEVICE: &str = "fixture-device-code-never-real";
const CI: &str = "fixture-CI-token-shown-once";
const LOGIN: &str = "alice-fixture";
const ALICE: u64 = 9_007_199_254_740_995;
const BOB: u64 = 42;
pub(super) const PAGE: &str = "https://github.com/login/device";
const FIXED_DATE: &str = "2026-01-12T12:00:00Z";
const FIXED_MILLIS: f64 = 1_768_219_200_000.0;

pub(super) struct Store {
    echo: PathBuf,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    device: u32,
    polled: bool,
    joined: bool,
    created: bool,
    bob_owner: bool,
    bob_removed: bool,
    token_issued: bool,
    revoked: bool,
}

fn team(id: &str, name: &str, role: &str) -> Value {
    json!({"id": id, "name": name, "role": role})
}

impl State {
    fn teams(&self) -> Vec<Value> {
        [
            self.created.then(|| team("first", "First team", "owner")),
            self.joined.then(|| team("second", "Second team", "member")),
        ]
        .into_iter()
        .flatten()
        .collect()
    }
}

impl Store {
    pub(super) fn new(echo: PathBuf) -> Self {
        Self {
            echo,
            state: Mutex::default(),
        }
    }

    pub(super) fn answer(&self, request: &Request) -> Reply {
        let route = (request.method.as_str(), request.path.as_str());
        let authorization = request.headers.get("authorization");
        let mut state = self.state.lock().unwrap();
        match route {
            ("POST", "/v1/auth/device") => {
                assert!(authorization.is_none());
                state.device += 1;
                state.polled = false;
                return Reply::Json(
                    200,
                    json!({
                        "deviceCode": format!("{DEVICE}-{}", state.device),
                        "userCode": "ABCD-EFGH", "verificationUri": PAGE, "interval": 0, "expiresIn": 300,
                    }),
                );
            }
            ("POST", "/v1/auth/device/token") => {
                assert!(authorization.is_none());
                let device = format!("{DEVICE}-{}", state.device);
                assert_eq!(request.body, json!({"deviceCode":device}));
                return match state.device {
                    1 => Reply::Json(410, json!({"error":format!("Expired device {device}")})),
                    _ if !state.polled => {
                        state.polled = true;
                        Reply::Json(
                            428,
                            json!({"error":"Awaiting authorization.","pending":true,"interval":0}),
                        )
                    }
                    4 => Reply::Json(
                        200,
                        json!({"token":SESSION,"user":{"id":ALICE,"login":LOGIN}}),
                    ),
                    _ => panic!("the caller polled a cancelled attempt"),
                };
            }
            _ => {}
        }
        if state.revoked || authorization != Some(&format!("Bearer {SESSION}")) {
            return Reply::Raw(
                401,
                vec![("WWW-Authenticate", "Bearer".into())],
                r#"{"error":"Invalid or revoked token."}"#.into(),
            );
        }
        if self.echo.exists() {
            return Reply::Json(
                400,
                json!({"error":format!("Invalid credential {SESSION}")}),
            );
        }
        let no_content = || Reply::Raw(204, Vec::new(), String::new());
        let bob = |role| json!({"id":BOB,"login":"bob","role":role});
        match route {
            ("GET", "/v1/whoami") => Reply::Json(
                200,
                json!({
                    "kind":"user", "user":{"id":ALICE,"login":LOGIN},"teams":state.teams(),
                }),
            ),
            ("DELETE", "/v1/auth/session") => {
                state.revoked = true;
                no_content()
            }
            ("POST", "/v1/teams") => {
                assert_eq!(request.body, json!({"name":"First team"}));
                state.created = true;
                Reply::Json(201, team("first", "First team", "owner"))
            }
            ("GET", "/v1/teams") => Reply::Json(200, json!(state.teams())),
            ("POST", "/v1/teams/first/invites") => {
                Reply::Json(201, json!({"code":"FIRST-CODE","expiresAt":FIXED_DATE}))
            }
            ("POST", "/v1/invites/SECOND-CODE/accept") if !state.joined => {
                state.joined = true;
                Reply::Json(200, team("second", "Second team", "member"))
            }
            ("POST", "/v1/invites/SECOND-CODE/accept") => {
                Reply::Json(410, json!({"error":"This invite has already been used."}))
            }
            ("GET", "/v1/teams/first/members") => {
                let alice = json!({"id":ALICE,"login":LOGIN,"role":"owner"});
                Reply::Json(
                    200,
                    if state.bob_removed {
                        json!([alice])
                    } else {
                        json!([alice, bob(if state.bob_owner { "owner" } else { "member" })])
                    },
                )
            }
            ("PATCH", "/v1/teams/first/members/42") => {
                assert_eq!(request.body, json!({"role":"owner"}));
                state.bob_owner = true;
                Reply::Json(200, bob("owner"))
            }
            ("DELETE", "/v1/teams/first/members/42?purge=1") => {
                state.bob_removed = true;
                no_content()
            }
            ("DELETE", "/v1/teams/second/members/9007199254740995") => {
                state.joined = false;
                no_content()
            }
            ("DELETE", "/v1/teams/first") => {
                state.created = false;
                no_content()
            }
            ("POST", "/v1/teams/first/tokens") => {
                assert_eq!(
                    request.body,
                    json!({"name":"build","scopes":["read","publish"]})
                );
                state.token_issued = true;
                Reply::Json(
                    201,
                    json!({"name":"build","scopes":["read","publish"],"token":CI}),
                )
            }
            ("GET", "/v1/teams/first/tokens") => Reply::Json(
                200,
                if state.token_issued {
                    json!([{"name":"build","scopes":["read","publish"],"createdAt":FIXED_DATE,"lastUsedAt":null}])
                } else {
                    json!([])
                },
            ),
            ("DELETE", "/v1/teams/first/tokens/build?purge=1") => {
                state.token_issued = false;
                no_content()
            }
            _ => Reply::Json(404, json!({"error":"Unexpected store route."})),
        }
    }
}

pub(super) fn exercise(call: impl Fn(&str, Value) -> Result<Value, Value>) {
    let status = || call("remote_status", json!({})).unwrap();
    let initial = status();
    assert_eq!(initial["connection"], json!({"state":"signedOut"}));
    assert_eq!(initial["tokenSource"], "none");
    let start = || {
        let prompt = call("remote_login_start", json!({"share":"full"})).unwrap();
        assert!(prompt["signIn"].is_u64());
        assert_eq!(
            prompt,
            json!({
                "signIn":prompt["signIn"],"userCode":"ABCD-EFGH","verificationUri":PAGE,
                "interval":0,"expiresIn":300,
            })
        );
        json!({"signIn":prompt["signIn"]})
    };
    let poll = |attempt| call("remote_login_poll", attempt);
    let expired = poll(start()).unwrap_err();
    assert_eq!(expired["kind"], "account");
    assert!(
        expired["message"].as_str().unwrap().contains("[withheld"),
        "{expired}"
    );
    assert!(!expired.to_string().contains(DEVICE));
    assert_eq!(status(), initial);

    let cancelled = start();
    assert_eq!(
        poll(cancelled.clone()).unwrap(),
        json!({"kind":"pending","interval":0})
    );
    call("remote_login_cancel", cancelled.clone()).unwrap();
    assert_eq!(poll(cancelled.clone()).unwrap_err()["kind"], "account");
    assert_eq!(
        call("remote_login_open", cancelled).unwrap_err()["kind"],
        "account"
    );
    assert_eq!(status(), initial);

    let replaced = start();
    let current = start();
    call("remote_login_cancel", replaced.clone()).unwrap();
    assert_eq!(poll(replaced).unwrap_err()["kind"], "account");
    assert_eq!(
        poll(current.clone()).unwrap(),
        json!({"kind":"pending","interval":0})
    );
    let signed = poll(current).unwrap();
    assert_eq!(signed["kind"], "signedIn");
    assert_eq!(signed["status"], status());
    assert_eq!(signed["status"]["share"], "full");
    assert_eq!(signed["status"]["tokenSource"], "file");
    assert_eq!(
        signed["status"]["connection"],
        json!({
            "state":"signedIn","principal":LOGIN,"scopes":["read","publish"],
            "identity":{"kind":"user","user":{"id":ALICE.to_string(),"login":LOGIN},"teams":[]},
            "selectedTeam":null,
        })
    );
    assert!(!signed.to_string().contains(SESSION));
    assert_eq!(
        call("remote_set_share", json!({"share":"summary"})).unwrap()["share"],
        "summary"
    );

    let first = call("remote_team_create", json!({"name":"First team"})).unwrap();
    assert_eq!(first, team("first", "First team", "owner"));
    let selected = || status()["connection"]["selectedTeam"].clone();
    assert_eq!(selected(), json!({"id":"first","name":"First team"}));
    assert_eq!(
        call("remote_team_invite", json!({})).unwrap(),
        json!({"code":"FIRST-CODE","expiresAt":FIXED_MILLIS})
    );
    let join = || call("remote_team_join", json!({"code":"SECOND-CODE"}));
    let second = join().unwrap();
    assert_eq!(second, team("second", "Second team", "member"));
    assert_eq!(selected(), json!({"id":"second","name":"Second team"}));
    let used = join().unwrap_err();
    assert_eq!(used["kind"], "account");
    assert!(
        used["message"]
            .as_str()
            .unwrap()
            .contains("already been used"),
        "{used}"
    );
    assert_eq!(
        call("remote_team_list", json!({})).unwrap(),
        json!([first, second])
    );
    let use_team = |name| call("remote_team_use", json!({"nameOrId":name})).unwrap();
    assert_eq!(use_team("first"), first);
    assert_eq!(selected(), json!({"id":"first","name":"First team"}));

    let members = || call("remote_team_members", json!({})).unwrap();
    let alice = json!({"id":ALICE.to_string(),"login":LOGIN,"role":"owner"});
    assert_eq!(
        members(),
        json!([alice,{"id":"42","login":"bob","role":"member"}])
    );
    assert_eq!(
        call("remote_team_role", json!({"login":"bob","role":"owner"})).unwrap(),
        json!({"id":"42","login":"bob","role":"owner"})
    );
    call("remote_team_remove", json!({"login":"bob","purge":true})).unwrap();
    assert_eq!(members(), json!([alice]));

    let tokens = || call("remote_token_list", json!({})).unwrap();
    assert_eq!(tokens(), json!([]));
    let scopes = json!(["read", "publish"]);
    assert_eq!(
        call("remote_token_add", json!({"name":"build","scopes":scopes})).unwrap(),
        json!({"name":"build","scopes":scopes,"token":CI})
    );
    assert_eq!(
        tokens(),
        json!([{"name":"build","scopes":scopes,"createdAt":FIXED_MILLIS,"lastUsedAt":null}])
    );
    call("remote_token_revoke", json!({"name":"build","purge":true})).unwrap();
    assert_eq!(tokens(), json!([]));

    let push = || call("remote_push", json!({"dryRun":true}));
    let echo = os::environment_variable(ECHO_FLAG).unwrap();
    std::fs::write(&echo, "echo").unwrap();
    let echoed = status();
    assert_eq!(echoed["connection"]["state"], "refused");
    for text in [
        &echoed["connection"]["error"],
        &push().unwrap_err()["message"],
    ] {
        let text = text.as_str().unwrap();
        assert!(
            text.contains("[withheld") && !text.contains(SESSION),
            "{text}"
        );
    }
    std::fs::remove_file(&echo).unwrap();
    assert_eq!(push().unwrap()["pushed"], 0);

    assert_eq!(use_team("Second team"), second);
    call("remote_team_leave", json!({})).unwrap();
    assert_eq!(selected(), json!({"id":"first","name":"First team"}));
    call("remote_team_delete", json!({"nameOrId":"first"})).unwrap();
    assert_eq!(selected(), Value::Null);
    let out = call("remote_logout", json!({})).unwrap();
    assert_eq!(out["connection"], json!({"state":"signedOut"}));
    assert_eq!(out["tokenSource"], "none");
}
