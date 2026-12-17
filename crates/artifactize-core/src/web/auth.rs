//! Pairing proves access to an owner-only file, not possession of a conversation link.
//! A cookie is shared across ports. Require a second, origin-bound proof on calls and
//! register a tab with both before allowing cookie-only native EventSource and iframe loads.
use std::{
    collections::VecDeque,
    ffi::OsStr,
    io::{self, Write},
    path::PathBuf,
    time::Duration,
};

use artifactize_foundation::platform::private::{PinnedDir, PinnedFile};
use axum::http::{HeaderMap, StatusCode, header::COOKIE};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use sha2::{Digest, Sha256};
use tokio::time::Instant;

use super::{Rejected, header};
use crate::platform;

/// A one-use secret long enough to withstand guessing even without throttling.
const SECRET_BYTES: usize = 32;
/// Leave time to find and open the file, but retire an unused challenge.
const CODE_LIFETIME: Duration = Duration::from_secs(10 * 60);
/// Allow a few paste mistakes before pausing attempts for a minute.
const GUESSES: usize = 5;
const COOLDOWN: Duration = Duration::from_secs(60);
/// Bound retained sessions and closed-tab registrations even in a server that never idles.
const BROWSERS: usize = 16;
const TABS: usize = 256;
const CODE_FILE: &str = "web-code.txt";

fn secret() -> io::Result<String> {
    let mut bytes = [0; SECRET_BYTES];
    getrandom::fill(&mut bytes).map_err(|_| io::Error::other("Secure randomness unavailable"))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

type DigestBytes = [u8; SECRET_BYTES];

fn digest(text: &str) -> DigestBytes {
    Sha256::digest(text).into()
}

struct Challenge {
    issued: Instant,
    code: DigestBytes,
    file: platform::FileIdentity,
}

struct Session {
    cookie: DigestBytes,
    proof: DigestBytes,
    tabs: VecDeque<String>,
}

pub(super) struct Auth {
    state: PathBuf,
    cookie_name: String,
    challenge: Option<Challenge>,
    attempts: VecDeque<Instant>,
    sessions: VecDeque<Session>,
}

impl Drop for Auth {
    fn drop(&mut self) {
        // A replacement service may already have issued its own challenge.
        if let Ok(directory) = PinnedDir::open(&self.state)
            && self.published(&directory).is_some()
        {
            let _ = directory.remove(OsStr::new(CODE_FILE));
        }
    }
}

impl Auth {
    pub fn new(state: PathBuf, identity: &str) -> Self {
        Self {
            state,
            cookie_name: format!("artifactize-{identity}"),
            challenge: None,
            attempts: VecDeque::new(),
            sessions: VecDeque::new(),
        }
    }

    fn browser(&self, headers: &HeaderMap) -> Option<usize> {
        let cookie = headers
            .get_all(COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|value| value.split(';'))
            .filter_map(|cookie| cookie.trim().split_once('='))
            .find_map(|(name, value)| (name == self.cookie_name).then(|| digest(value)))?;
        self.sessions
            .iter()
            .position(|session| session.cookie == cookie)
    }

    pub fn authorized(&self, headers: &HeaderMap, tab: &str, native: bool) -> bool {
        let Some(index) = self.browser(headers) else {
            return false;
        };
        let session = &self.sessions[index];
        session.tabs.iter().any(|known| known == tab)
            && (native || header(headers, "x-artifactize-proof").map(digest) == Some(session.proof))
    }

    /// Only the authenticated page can register a new tab. A cookie on its own never does.
    pub fn register(&mut self, headers: &HeaderMap, tab: &str) -> bool {
        let Some(index) = self.browser(headers) else {
            return false;
        };
        let session = &mut self.sessions[index];
        if header(headers, "x-artifactize-proof").map(digest) != Some(session.proof) {
            return false;
        }
        session.tabs.retain(|known| known != tab);
        session.tabs.push_front(tab.to_owned());
        session.tabs.truncate(TABS);
        true
    }

    fn published(&self, directory: &PinnedDir) -> Option<&Challenge> {
        let challenge = self.challenge.as_ref()?;
        let file = directory
            .file(OsStr::new(CODE_FILE), PinnedFile::Read)
            .ok()?;
        (platform::file_identity(&file).ok()? == challenge.file).then_some(challenge)
    }

    fn current(&self, directory: &PinnedDir) -> Option<&Challenge> {
        self.published(directory)
            .filter(|c| c.issued.elapsed() < CODE_LIFETIME)
    }

    pub fn code_file(&mut self) -> io::Result<String> {
        let directory = PinnedDir::open(&self.state)?;
        if self.current(&directory).is_none() {
            let code = secret()?;
            let mut identity = None;
            directory.replace(OsStr::new(CODE_FILE), |file| {
                identity = Some(platform::file_identity(file)?);
                writeln!(file, "{code}")
            })?;
            self.challenge = Some(Challenge {
                issued: Instant::now(),
                code: digest(&code),
                file: identity.expect("the staged code was written"),
            });
        }
        Ok(platform::path_text(&self.state.join(CODE_FILE)))
    }

    pub fn pair(&mut self, code: &str, tab: &str) -> Result<(String, String), Rejected> {
        self.attempts.retain(|instant| instant.elapsed() < COOLDOWN);
        if self.attempts.len() >= GUESSES {
            return Err(Rejected(
                StatusCode::TOO_MANY_REQUESTS,
                "Wait a minute before trying to pair again.",
            ));
        }
        let directory = PinnedDir::open(&self.state)?;
        if !self
            .current(&directory)
            .is_some_and(|challenge| challenge.code == digest(code.trim()))
        {
            self.attempts.push_back(Instant::now());
            return Err(Rejected(
                StatusCode::UNAUTHORIZED,
                "The code is invalid or expired. Reload this page and reopen the code file.",
            ));
        }
        let cookie = secret()?;
        let proof = secret()?;
        directory.remove(OsStr::new(CODE_FILE))?;
        self.challenge = None;
        self.attempts.clear();
        self.sessions.push_front(Session {
            cookie: digest(&cookie),
            proof: digest(&proof),
            tabs: VecDeque::from([tab.to_owned()]),
        });
        self.sessions.truncate(BROWSERS);
        let cookie = format!(
            "{}={cookie}; HttpOnly; SameSite=Strict; Path=/",
            self.cookie_name
        );
        Ok((cookie, proof))
    }
}
