//! CLI seams for device sign-in, team settings, and management requests.

use std::{
    fs,
    path::Path,
    process::Command,
    sync::atomic::{AtomicBool, Ordering},
};

use serde_json::{Value, json};

#[path = "../../artifactize-core/tests/support/mod.rs"]
mod support;
use support::runs::RecordOutput;
use support::{Reply, Request};

#[path = "support/team_store.rs"]
mod team_store;
use team_store::{
    CI_READ, DEVICE_CODE, OTHER_TEAM, SESSION, Store, TEAM, USER_CODE, VERIFY_URI, cli, no_content,
    save_session, session_file, team,
};

fn run(command: &mut Command, args: &[&str], code: i32) -> Value {
    run_with_secrets(command, args, code, &[SESSION, DEVICE_CODE, CI_READ])
}

fn run_with_secrets(command: &mut Command, args: &[&str], code: i32, secrets: &[&str]) -> Value {
    let output = command.args(args).arg("--json").record_output().unwrap();
    let (stdout, stderr) = team_store::output(output, code, secrets);
    serde_json::from_str(&stdout)
        .unwrap_or_else(|error| panic!("{args:?}: {error}\n{stdout}{stderr}"))
}

fn connect(state: &Path, store: &Store) -> Command {
    let mut command = cli(state);
    command.env("ARTIFACTIZE_REMOTE", &store.http.url);
    command
}

fn settings(state: &Path) -> Value {
    serde_json::from_slice(&fs::read(state.join("remote.json")).unwrap()).unwrap()
}

#[test]
fn device_login_saves_a_private_session_and_logout_revokes_it() {
    let root = support::os::tempdir();
    let state = root.path().join("state");
    let empty_path = root.path().join("empty-path");
    fs::create_dir(&empty_path).unwrap();
    let initial_poll = AtomicBool::new(true);
    let store = Store::with_routes(vec![team(TEAM, "Aurora", "owner")], move |call| {
        if call.path == "/v1/auth/device/token" && initial_poll.swap(false, Ordering::Relaxed) {
            assert_eq!(call.method, "POST");
            assert!(!call.headers.contains_key("authorization"));
            assert_eq!(call.body, json!({"deviceCode":DEVICE_CODE}));
            return Some(Reply::Json(
                428,
                json!({"error":"Waiting for approval.","pending":true,"interval":0}),
            ));
        }
        None
    });

    let status = run(&mut connect(&state, &store), &["remote", "status"], 1);
    assert_eq!(status["configured"], true);
    assert_eq!(status["reachable"], false);
    assert_eq!(status["tokenSource"], "none");
    assert!(status["identity"].is_null());
    assert!(store.http.requests().is_empty());
    let default = run(&mut cli(&state), &["remote", "status"], 1);
    assert_eq!(default["url"], "https://api.artifactize.dev/");

    // No desktop opener on PATH, and the test URI cannot reach a real sign-in page.
    // The CLI must still print the instructions and complete the device exchange.
    let output = connect(&state, &store)
        .env("PATH", support::os::isolated_path(&empty_path))
        .args(["remote", "login", "--share", "full", "--json"])
        .record_output()
        .unwrap();
    let (stdout, stderr) = team_store::output(output, 0, &[SESSION, DEVICE_CODE]);
    assert_eq!(
        serde_json::from_str::<Value>(&stdout).unwrap(),
        team_store::user()
    );
    assert!(stderr.contains(USER_CODE), "{stderr}");
    assert!(stderr.contains(VERIFY_URI), "{stderr}");
    let calls = store.http.requests();
    assert_eq!(calls.len(), 3, "one start and two polls");
    assert_eq!(
        (calls[0].method.as_str(), calls[0].path.as_str()),
        ("POST", "/v1/auth/device")
    );
    assert!(
        calls
            .iter()
            .all(|call| !call.headers.contains_key("authorization"))
    );
    assert_eq!(calls[1].path, "/v1/auth/device/token");
    assert_eq!(calls[2].path, "/v1/auth/device/token");
    assert!(support::os::private_file(&session_file(&state)));
    assert_eq!(settings(&state), json!({"share":"full"}));
    assert_eq!(
        run(&mut connect(&state, &store), &["remote", "status"], 0),
        json!({"configured":true,"url":format!("{}/", store.http.url),"share":"full",
               "tokenSource":"file","reachable":true,"principal":"alice",
               "scopes":["read","publish"],"error":null,
               "identity":{"kind":"user","user":team_store::user(),"teams":[team(TEAM,"Aurora","owner")]},
               "selectedTeam":{"id":TEAM,"name":"Aurora"}})
    );

    let other_listener = support::os::tcp::nonblocking_loopback_listener();
    let elsewhere = run(
        cli(&state).env(
            "ARTIFACTIZE_REMOTE",
            format!("http://{}/", other_listener.local_addr().unwrap()),
        ),
        &["remote", "status"],
        2,
    );
    assert!(
        elsewhere["error"]
            .as_str()
            .unwrap()
            .contains("another store")
    );
    assert_eq!(
        other_listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );

    // Logout revokes the saved user session even with a CI token in the environment.
    assert_eq!(
        run(
            connect(&state, &store).env("ARTIFACTIZE_REMOTE_TOKEN", CI_READ),
            &["remote", "logout"],
            0
        ),
        json!({"signedIn":false})
    );
    assert!(!session_file(&state).exists());
    let calls = store.http.requests();
    let revoke = calls.last().unwrap();
    assert_eq!(
        (revoke.method.as_str(), revoke.path.as_str()),
        ("DELETE", "/v1/auth/session")
    );
    assert_eq!(revoke.headers["authorization"], format!("Bearer {SESSION}"));
    let status = run(&mut connect(&state, &store), &["remote", "status"], 1);
    assert_eq!(status["tokenSource"], "none");
    assert_eq!(store.http.requests().len(), calls.len());
}

#[test]
fn teams_auto_select_only_when_unambiguous_and_ci_ignores_local_selection() {
    let root = support::os::tempdir();
    let state = root.path();
    let first = team(TEAM, "Aurora", "owner");
    let second = team(OTHER_TEAM, "Aurora", "member");
    let store = Store::with_routes(vec![], |_| None);
    save_session(state, &store.http.url);
    let status = || run(&mut connect(state, &store), &["remote", "status"], 0);
    assert!(status()["selectedTeam"].is_null());
    store.set_teams(vec![first.clone()]);
    assert_eq!(status()["selectedTeam"]["id"], TEAM);
    assert!(
        !state.join("remote.json").exists(),
        "automatic selection is not an explicit preference"
    );

    store.set_teams(vec![first.clone(), second.clone()]);
    assert!(status()["selectedTeam"].is_null());
    assert_eq!(
        run(&mut connect(state, &store), &["remote", "team", "list"], 0),
        json!([first, second])
    );
    let ambiguous = run(
        &mut connect(state, &store),
        &["remote", "team", "use", "Aurora"],
        2,
    );
    assert!(ambiguous["error"].as_str().unwrap().contains("team ID"));
    assert!(status()["selectedTeam"].is_null());

    let unique = team(OTHER_TEAM, "Borealis", "member");
    store.set_teams(vec![team(TEAM, "Aurora", "owner"), unique.clone()]);
    assert_eq!(
        run(
            &mut connect(state, &store),
            &["remote", "team", "use", "Borealis"],
            0
        ),
        unique
    );
    assert_eq!(status()["selectedTeam"]["id"], OTHER_TEAM);
    assert_eq!(
        run(
            &mut connect(state, &store),
            &["remote", "team", "use", TEAM],
            0
        )["id"],
        TEAM
    );
    // Store a different team from the CI token's team.
    run(
        &mut connect(state, &store),
        &["remote", "team", "use", OTHER_TEAM],
        0,
    );
    assert_eq!(
        settings(state),
        json!({"teamId":OTHER_TEAM,"share":"summary"})
    );

    let ci = run(
        connect(state, &store)
            .env("ARTIFACTIZE_REMOTE_TOKEN", CI_READ)
            .env("ARTIFACTIZE_REMOTE_SHARE", "full"),
        &["remote", "status"],
        0,
    );
    assert_eq!(ci["selectedTeam"], json!({"id":TEAM,"name":"Aurora"}));
    assert_eq!(ci["identity"]["kind"], "ci");
    assert_eq!(ci["principal"], "read-ci");
    assert_eq!(ci["scopes"], json!(["read"]));
    assert_eq!(ci["tokenSource"], "env");
    assert_eq!(ci["share"], "full");
    assert_eq!(status()["selectedTeam"]["id"], OTHER_TEAM);
    let wrong_kind = run(
        connect(state, &store).env("ARTIFACTIZE_REMOTE_TOKEN", SESSION),
        &["remote", "status"],
        1,
    );
    assert!(
        wrong_kind["error"]
            .as_str()
            .unwrap()
            .contains("must be a team CI token")
    );

    // Explicit opt-out bypasses even unreadable/malformed remote settings.
    fs::write(state.join("remote.json"), b"{").unwrap();
    let before = store.http.requests().len();
    assert_eq!(
        run(
            cli(state).env("ARTIFACTIZE_REMOTE", "off"),
            &["remote", "status"],
            1
        ),
        json!({"configured":false})
    );
    assert_eq!(store.http.requests().len(), before);
}

#[test]
fn team_commands_use_ids_on_the_wire_and_update_local_selection() {
    const INVITE: &str = "invite-fixture";
    const JOIN_CODE: &str = "join-fixture";
    const EXPIRES: &str = "2026-01-08T00:00:00Z";
    let root = support::os::tempdir();
    let owner = team(TEAM, "Aurora", "owner");
    let joined = team(OTHER_TEAM, "Borealis", "member");
    let store = Store::with_routes(vec![], {
        let owner = owner.clone();
        let joined = joined.clone();
        move |call| {
            let reply = match (call.method.as_str(), call.path.as_str()) {
                ("POST", "/v1/teams") => {
                    assert_eq!(call.body, json!({"name":"Aurora"}));
                    Reply::Json(201, owner.clone())
                }
                ("DELETE", "/v1/teams/team-aurora") => no_content(),
                ("POST", "/v1/teams/team-aurora/invites") => {
                    Reply::Json(201, json!({"code":INVITE,"expiresAt":EXPIRES}))
                }
                ("POST", "/v1/invites/join-fixture/accept") => Reply::Json(200, joined.clone()),
                ("GET", "/v1/teams/team-aurora/members") => Reply::Json(
                    200,
                    json!([
                        team_store::member("owner"), {"id":77,"login":"bob","role":"member"}
                    ]),
                ),
                ("PATCH", "/v1/teams/team-aurora/members/77") => {
                    assert_eq!(call.body, json!({"role":"owner"}));
                    Reply::Json(200, json!({"id":77,"login":"bob","role":"owner"}))
                }
                (
                    "DELETE",
                    "/v1/teams/team-aurora/members/77?purge=1"
                    | "/v1/teams/team-borealis/members/42",
                ) => no_content(),
                _ => return None,
            };
            assert_eq!(call.headers["authorization"], format!("Bearer {SESSION}"));
            Some(reply)
        }
    });
    let state = root.path();
    save_session(state, &store.http.url);
    let manage = |args: &[&str]| {
        run(
            &mut connect(state, &store),
            &[&["remote", "team"][..], args].concat(),
            0,
        )
    };

    assert_eq!(manage(&["create", "Aurora"]), owner);
    assert_eq!(settings(state)["teamId"], TEAM);
    store.set_teams(vec![owner.clone()]);
    assert_eq!(manage(&["invite"])["code"], INVITE);
    let members = manage(&["members"]);
    assert_eq!(members[1]["login"], "bob");
    assert_eq!(manage(&["role", "bob", "owner"])["role"], "owner");
    manage(&["remove", "bob", "--purge"]);
    assert_eq!(settings(state)["teamId"], TEAM);

    assert_eq!(manage(&["join", JOIN_CODE]), joined);
    assert_eq!(settings(state)["teamId"], OTHER_TEAM);
    store.set_teams(vec![owner.clone(), joined]);
    manage(&["leave"]);
    assert!(settings(state)["teamId"].is_null());
    store.set_teams(vec![owner]);

    // Deleting the selected team clears the preference.
    manage(&["use", TEAM]);
    manage(&["delete", "Aurora"]);
    assert!(settings(state)["teamId"].is_null());
}

#[test]
fn ci_token_commands_show_the_new_secret_once_and_send_the_purge_flag() {
    const SECRET: &str = "azt_once_2efd5dbbb28d";
    const CREATED: &str = "2026-01-01T00:00:00Z";
    let root = support::os::tempdir();
    let state = root.path();
    let store = Store::with_routes(vec![team(TEAM, "Aurora", "owner")], move |call| {
        let response = match (call.method.as_str(), call.path.as_str()) {
            ("POST", "/v1/teams/team-aurora/tokens") => {
                assert_eq!(
                    call.body,
                    json!({"name":"build","scopes":["read","publish"]})
                );
                Reply::Json(
                    201,
                    json!({"name":"build","scopes":["read","publish"],"token":SECRET}),
                )
            }
            ("GET", "/v1/teams/team-aurora/tokens") => Reply::Json(
                200,
                json!([
                    {"name":"build","scopes":["read","publish"],"createdAt":CREATED,"lastUsedAt":null}
                ]),
            ),
            ("DELETE", "/v1/teams/team-aurora/tokens/build?purge=1") => no_content(),
            _ => return None,
        };
        assert_eq!(call.headers["authorization"], format!("Bearer {SESSION}"));
        Some(response)
    });
    save_session(state, &store.http.url);
    let issued = run(
        &mut connect(state, &store),
        &[
            "remote",
            "token",
            "add",
            "build",
            "--scopes",
            "read,publish",
        ],
        0,
    );
    assert_eq!(
        issued,
        json!({"name":"build","scopes":["read","publish"],"token":SECRET})
    );
    let listed = run_with_secrets(
        &mut connect(state, &store),
        &["remote", "token", "list"],
        0,
        &[SECRET, SESSION],
    );
    assert_eq!(listed[0]["name"], "build");
    assert_eq!(listed[0]["scopes"], json!(["read", "publish"]));
    assert!(listed[0]["lastUsedAt"].is_null());
    run_with_secrets(
        &mut connect(state, &store),
        &["remote", "token", "revoke", "build", "--purge"],
        0,
        &[SECRET, SESSION],
    );

    let refused = run(
        connect(state, &store).env("ARTIFACTIZE_REMOTE_TOKEN", CI_READ),
        &["remote", "token", "list"],
        2,
    );
    assert!(refused["error"].as_str().unwrap().contains("user session"));
}

#[test]
fn doctor_checks_remote_configuration_without_opening_a_socket() {
    let root = support::os::tempdir();
    let state = root.path().join("state");
    let bin = root.path().join("bin");
    fs::create_dir(&bin).unwrap();
    let listener = support::os::tcp::nonblocking_loopback_listener();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let doctor = |url: &str, code| {
        let report = run(
            cli(&state)
                .env("ARTIFACTIZE_REMOTE", url)
                .env("ARTIFACTIZE_NO_UPDATE_CHECK", "1")
                .env("PATH", support::os::isolated_path(&bin))
                .env_remove("OPENAI_API_KEY")
                .env_remove("ANTHROPIC_API_KEY"),
            &["doctor"],
            code,
        );
        report["checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|check| check["name"] == "remote")
            .unwrap()
            .clone()
    };
    assert_eq!(doctor("off", 0)["status"], "PASS");
    let missing = doctor(&url, 0);
    assert_eq!(missing["status"], "PASS");
    assert_eq!(missing["details"]["tokenSource"], "none");

    save_session(&state, &url);
    let saved = session_file(&state);
    support::os::grant_everyone_read(&saved);
    let unsafe_file = doctor(&url, 1);
    assert_eq!(unsafe_file["status"], "FAIL");
    assert!(
        unsafe_file["message"]
            .as_str()
            .unwrap()
            .contains("readable by their owner only")
    );
    // Owner-only again: mode 0600, or on Windows a new file with the folder's DACL.
    fs::remove_file(&saved).unwrap();
    save_session(&state, &url);
    let ready = doctor(&url, 0);
    assert_eq!(
        (&ready["status"], &ready["details"]["tokenSource"]),
        (&json!("PASS"), &json!("file"))
    );
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    assert!(
        doctor("http://example.test/", 1)["message"]
            .as_str()
            .unwrap()
            .contains("https://")
    );
}

#[test]
fn server_diagnostics_do_not_echo_the_credential() {
    const TOKEN: &str = "azt_echo_472701b5a78157388920";
    let root = support::os::tempdir();
    for error in [
        format!("Bad request; Authorization: Bearer {TOKEN}"),
        format!(
            "Bad request; Authorization: Bearer {}\n{}",
            &TOKEN[..19],
            &TOKEN[19..]
        ),
        format!("{}Bearer {TOKEN}", "x".repeat(290)),
    ] {
        let store = support::FakeProvider::start(move |call: &Request| {
            assert_eq!(call.path, "/v1/whoami");
            assert_eq!(call.headers["authorization"], format!("Bearer {TOKEN}"));
            Reply::Json(400, json!({"error":error}))
        });
        let command = || {
            let mut command = cli(root.path());
            command
                .env("ARTIFACTIZE_REMOTE", &store.url)
                .env("ARTIFACTIZE_REMOTE_TOKEN", TOKEN);
            command
        };
        let secrets = &[TOKEN, &TOKEN[8..20], &TOKEN[TOKEN.len() - 12..]];
        let status = run_with_secrets(&mut command(), &["remote", "status"], 1, secrets);
        assert_eq!(
            status["error"],
            "The remote store answered HTTP 400: [withheld: it contained part of the credential sent]"
        );
        let push = run_with_secrets(&mut command(), &["remote", "push"], 2, secrets);
        assert_eq!(push["error"], status["error"]);
    }
}
