//! The built-in browser transport. Discovery goes through authenticated local IPC, never
//! an HTTP probe. HTTP exposes only bundled assets and the shared browser surface.
//!
//! Every local client that reaches the loopback port is trusted alike: a pairing secret on
//! disk proves only file access, which a local agent has as well. The edge instead refuses
//! what a web page from another site can send: a foreign Host (DNS rebinding), a foreign
//! Origin or fetch site, and any command that is not a same-origin JSON POST.
mod discovery;
mod http;
#[cfg(test)]
mod tests;

use std::{
    io,
    net::Ipv4Addr,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{Router, http::HeaderMap};
use tokio::{net::TcpListener, time::Instant};

use crate::{platform, surface::Browser};
use discovery::Service;
pub use discovery::ensure;
#[cfg(any(test, feature = "test-support"))]
pub use discovery::shutdown;

/// Look up a bundled, relative name (including `index.html`) and return its MIME type and bytes.
pub type Assets = fn(&str) -> Option<(&'static str, &'static [u8])>;

/// Leave time to click a link after the agent's response, or reopen a recently closed tab.
/// A connected EventSource, an active call or another discovery extends this independently of Runs.
const IDLE: Duration = Duration::from_secs(30 * 60);

#[derive(Clone)]
struct Activity(Arc<Mutex<Instant>>);

impl Activity {
    fn touch(&self) {
        *self.0.lock().expect("browser activity lock") = Instant::now();
    }

    fn idle(&self) -> bool {
        Arc::strong_count(&self.0) == 1
            && self.0.lock().expect("browser activity lock").elapsed() >= IDLE
    }

    fn started(&self) -> Active {
        Active(self.clone())
    }
}

/// Only commands and event streams hold a lease. Start the idle period at the last disconnect.
struct Active(Activity);

impl Drop for Active {
    fn drop(&mut self) {
        self.0.touch();
    }
}

struct Server {
    service: Service,
    host: String,
    origin: String,
    assets: Assets,
    browser: Browser,
    activity: Activity,
}

fn header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut values = headers.get_all(name).iter();
    let first = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(first)
}

/// The CLI's private service entry point. A simultaneous launcher that lost the election
/// exits without binding a port. No caller, Run worker, or browser tab owns this process.
pub async fn serve(state: &Path, browser: Browser, assets: Assets) -> io::Result<()> {
    let service = Service::new(state, &platform::current_executable()?)?;
    let Some(_lease) = service.endpoint.elect()? else {
        return Ok(());
    };
    let tcp = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let port = tcp.local_addr()?.port();
    let host = tcp.local_addr()?.to_string();
    let server = Arc::new(Server {
        origin: format!("http://{host}"),
        host,
        assets,
        browser,
        service,
        activity: Activity(Arc::new(Mutex::new(Instant::now()))),
    });
    let router = Router::new()
        .fallback(http::handle)
        .with_state(server.clone());
    let listener = server.service.endpoint.listen()?;
    tokio::select! {
        result = axum::serve(tcp, router) => result,
        result = server.service.until_idle(listener, port, &server.activity) => result,
    }
}
