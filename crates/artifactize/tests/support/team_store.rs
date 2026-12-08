//! A loopback stand-in for the v1 team service. The CLI has no access to these fixtures
//! except through HTTP and the same local session file it normally reads.
#![expect(
    dead_code,
    reason = "each remote test binary exercises different routes"
)]

use std::{
    collections::BTreeMap,
    fs,
    path::Path,
    process::{Command, Output},
    sync::{Arc, Mutex},
};

use serde_json::{Value, json};

use crate::support::{self, FakeProvider, Reply, Request};

pub const TEAM: &str = "team-aurora";
pub const OTHER_TEAM: &str = "team-borealis";
pub const SESSION: &str = "azs_alice_f50995e9c73a";
pub const CI_READ: &str = "azt_read_a1ec4768157b";
pub const CI_PUBLISH: &str = "azt_publish_4e217db2d980";
pub const DEVICE_CODE: &str = "device-fixture-opaque";
pub const USER_CODE: &str = "AXYZ-2345";
pub const VERIFY_URI: &str = "http://127.0.0.1:1/device";
const USER_ID: u64 = 42;
const LOGIN: &str = "alice";

pub fn cli(state: &Path) -> Command {
    let mut command = Command::new(support::os::cli());
    command
        .arg("--state-dir")
        .arg(state)
        .env_remove("ARTIFACTIZE_REMOTE")
        .env_remove("ARTIFACTIZE_REMOTE_TOKEN")
        .env_remove("ARTIFACTIZE_REMOTE_SHARE");
    command
}

pub fn output(output: Output, code: i32, secrets: &[&str]) -> (String, String) {
    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    for secret in secrets {
        assert!(!stdout.contains(secret) && !stderr.contains(secret));
    }
    assert_eq!(output.status.code(), Some(code), "{stdout}{stderr}");
    (stdout, stderr)
}

pub fn save_session(state: &Path, url: &str) {
    let file = session_file(state);
    support::os::create_private_dir_all(file.parent().unwrap());
    support::os::write_private_file(&file, json!({"token":SESSION,"url":url}).to_string());
}

pub fn session_file(state: &Path) -> std::path::PathBuf {
    state.join("auth").join("remote-token.json")
}

pub fn select_team(state: &Path, id: &str) {
    fs::create_dir_all(state).unwrap();
    fs::write(
        state.join("remote.json"),
        json!({"teamId":id,"share":"summary"}).to_string(),
    )
    .unwrap();
}

pub fn team(id: &str, name: &str, role: &str) -> Value {
    json!({"id":id,"name":name,"role":role})
}

pub fn user() -> Value {
    json!({"id":USER_ID,"login":LOGIN})
}

pub fn member(role: &str) -> Value {
    json!({"id":USER_ID,"login":LOGIN,"role":role})
}

pub fn error(status: u16, message: &str) -> Reply {
    let body = json!({"error":message});
    if status == 401 {
        Reply::Raw(
            status,
            vec![
                ("www-authenticate", "Bearer".into()),
                ("content-type", "application/json".into()),
            ],
            body.to_string(),
        )
    } else {
        Reply::Json(status, body)
    }
}

pub fn no_content() -> Reply {
    Reply::Raw(204, vec![], String::new())
}

struct Data {
    teams: Vec<Value>,
    revoked: bool,
    records: BTreeMap<(String, String), Value>,
    next_stamp: Option<(&'static str, &'static str)>,
    publications: usize,
}

pub struct Store {
    pub http: FakeProvider,
    data: Arc<Mutex<Data>>,
}

impl Store {
    pub fn start() -> Self {
        Self::with_routes(vec![team(TEAM, "Aurora", "owner")], |_| None)
    }

    /// Extra routes supply just the management responses a case needs; the common
    /// routes handle credentials, team lookup, publication, and server-side stamping.
    pub fn with_routes(
        teams: Vec<Value>,
        routes: impl Fn(&Request) -> Option<Reply> + Send + Sync + 'static,
    ) -> Self {
        let data = Arc::new(Mutex::new(Data {
            teams,
            revoked: false,
            records: BTreeMap::new(),
            next_stamp: None,
            publications: 0,
        }));
        let serving = data.clone();
        let http = FakeProvider::start(move |request| {
            if let Some(reply) = routes(request) {
                return reply;
            }
            serving.lock().unwrap().respond(request)
        });
        Self { http, data }
    }

    pub fn entries(&self) -> Vec<Value> {
        self.data
            .lock()
            .unwrap()
            .records
            .values()
            .cloned()
            .collect()
    }

    pub fn set_teams(&self, teams: Vec<Value>) {
        self.data.lock().unwrap().teams = teams;
    }

    /// Pin the next publication's server time and simulate a skewed producer clock.
    pub fn stamp_next(&self, completed_at: &'static str, published_at: &'static str) {
        self.data.lock().unwrap().next_stamp = Some((completed_at, published_at));
    }
}

impl Data {
    fn respond(&mut self, request: &Request) -> Reply {
        let route = (request.method.as_str(), request.path.as_str());
        let auth = request.headers.get("authorization").map(String::as_str);
        match route {
            ("POST", "/v1/auth/device") => {
                assert!(auth.is_none());
                return Reply::Json(
                    200,
                    json!({"deviceCode":DEVICE_CODE,"userCode":USER_CODE,
                           "verificationUri":VERIFY_URI,"interval":1,"expiresIn":30}),
                );
            }
            ("POST", "/v1/auth/device/token") => {
                assert!(auth.is_none());
                assert_eq!(request.body, json!({"deviceCode":DEVICE_CODE}));
                self.revoked = false;
                return Reply::Json(200, json!({"token":SESSION,"user":user()}));
            }
            _ => {}
        }
        let (publisher, ci_scopes) = match auth.and_then(|auth| auth.strip_prefix("Bearer ")) {
            Some(SESSION) if !self.revoked => (LOGIN, None),
            Some(CI_READ) => ("read-ci", Some(vec!["read"])),
            Some(CI_PUBLISH) => ("publish-ci", Some(vec!["read", "publish"])),
            _ => return error(401, "Invalid or revoked token."),
        };
        match route {
            ("GET", "/v1/whoami") => {
                let identity = match ci_scopes {
                    Some(scopes) => json!({"kind":"ci","name":publisher,
                        "team":{"id":TEAM,"name":"Aurora"},"scopes":scopes}),
                    None => json!({"kind":"user","user":user(),"teams":self.teams}),
                };
                return Reply::Json(200, identity);
            }
            ("DELETE", "/v1/auth/session") if ci_scopes.is_none() => {
                self.revoked = true;
                return no_content();
            }
            ("GET", "/v1/teams") => {
                return if ci_scopes.is_none() {
                    Reply::Json(200, json!(self.teams))
                } else {
                    error(403, "A user session is required.")
                };
            }
            _ => {}
        }
        let Some((team, resource)) = request
            .path
            .strip_prefix("/v1/teams/")
            .and_then(|path| path.split_once('/'))
        else {
            return error(404, "No such route.");
        };
        let belongs = match &ci_scopes {
            Some(_) => team == TEAM,
            None => self.teams.iter().any(|item| item["id"] == team),
        };
        if !belongs {
            return error(404, "No such team.");
        }
        if route.0 == "POST" && resource == "lookup" {
            let keys = request.body["keys"].as_array().unwrap();
            let records: BTreeMap<_, _> = keys
                .iter()
                .map(|key| key.as_str().unwrap())
                .filter_map(|key| {
                    self.records
                        .get(&(team.to_owned(), key.to_owned()))
                        .map(|record| (key, record))
                })
                .collect();
            return Reply::Json(200, json!({"records":records}));
        }
        let Some(key) = resource.strip_prefix("entries/") else {
            return error(404, "No such route.");
        };
        let index = (team.to_owned(), key.to_owned());
        match route.0 {
            "PUT" => {
                if ci_scopes.as_ref().is_some_and(|scopes| {
                    !scopes.contains(&"publish") || request.body["result"]["kind"] == "human"
                }) {
                    return error(403, "This token may not publish this result.");
                }
                assert_eq!(request.body["key"], key);
                let mut record = request.body.clone();
                self.publications += 1;
                let published_at = match self.next_stamp.take() {
                    Some((completed_at, published_at)) => {
                        record["startedAt"] = json!("1999-01-01T00:00:00Z");
                        record["completedAt"] = json!(completed_at);
                        published_at.to_owned()
                    }
                    // A deterministic server clock, independent of each producer's clock.
                    None => format!("2026-01-01T00:00:00.{:09}Z", self.publications),
                };
                record["publisher"] = json!(publisher);
                record["publishedAt"] = json!(published_at);
                self.records.insert(index, record);
                Reply::Json(
                    201,
                    json!({"publisher":publisher,"publishedAt":published_at}),
                )
            }
            "DELETE"
                if ci_scopes.is_none()
                    && self
                        .teams
                        .iter()
                        .any(|item| item["id"] == team && item["role"] == "owner") =>
            {
                self.records.remove(&index);
                no_content()
            }
            _ => error(403, "Only a team owner can delete results."),
        }
    }
}
