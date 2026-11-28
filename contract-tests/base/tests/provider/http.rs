use std::{
    collections::BTreeMap,
    io::{self, BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

// Bound teardown if a broken client connects without finishing its request.
const IO_DEADLINE: Duration = Duration::from_secs(10);
// The fixtures send tiny requests; do not allocate an unbounded body from a header.
const MAX_BODY: usize = 64 * 1024;

#[derive(Debug)]
pub struct Request {
    pub line: String,
    headers: BTreeMap<String, Vec<String>>,
    pub body: String,
}

impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name)?.first().map(String::as_str)
    }

    pub fn contains(&self, value: &str) -> bool {
        self.line.contains(value)
            || self.body.contains(value)
            || self.headers.iter().any(|(name, values)| {
                name.contains(value) || values.iter().any(|text| text.contains(value))
            })
    }

    fn read(stream: &TcpStream) -> io::Result<Self> {
        stream.set_read_timeout(Some(IO_DEADLINE))?;
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader.read_line(&mut line)?;
        let mut headers: BTreeMap<String, Vec<String>> = BTreeMap::new();
        loop {
            let mut header = String::new();
            if reader.read_line(&mut header)? == 0 || header == "\r\n" {
                break;
            }
            let (name, value) = header
                .split_once(':')
                .ok_or_else(|| io::Error::other("bad HTTP header"))?;
            headers
                .entry(name.to_ascii_lowercase())
                .or_default()
                .push(value.trim().to_owned());
        }
        let length = headers
            .get("content-length")
            .and_then(|values| values.first())
            .map_or(Ok(0), |value| value.parse::<usize>())
            .map_err(io::Error::other)?;
        if length > MAX_BODY {
            return Err(io::Error::other("oversize fixture HTTP request"));
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body)?;
        Ok(Self {
            line: line.trim_end().into(),
            headers,
            body: String::from_utf8(body).map_err(io::Error::other)?,
        })
    }
}

pub struct Reply {
    status: &'static str,
    content_type: &'static str,
    body: String,
    location: Option<String>,
}

impl Reply {
    pub fn json(body: impl Into<String>) -> Self {
        Self {
            status: "200 OK",
            content_type: "application/json",
            body: body.into(),
            location: None,
        }
    }

    pub fn redirect(location: String) -> Self {
        Self {
            status: "307 Temporary Redirect",
            location: Some(location),
            ..Self::json("")
        }
    }

    pub fn sse(body: String) -> Self {
        Self {
            content_type: "text/event-stream",
            ..Self::json(body)
        }
    }

    fn write(self, mut stream: TcpStream) -> io::Result<()> {
        stream.set_write_timeout(Some(IO_DEADLINE))?;
        write!(
            stream,
            "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n",
            self.status,
            self.content_type,
            self.body.len()
        )?;
        if let Some(location) = self.location {
            write!(stream, "Location: {location}\r\n")?;
        }
        write!(stream, "\r\n{}", self.body)
    }
}

pub struct Endpoint {
    address: SocketAddr,
    stopping: Arc<AtomicBool>,
    worker: Option<JoinHandle<io::Result<()>>>,
    requests: Receiver<Request>,
}

impl Endpoint {
    pub fn new<const N: usize>(replies: [Reply; N]) -> Self {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let stopping = Arc::new(AtomicBool::new(false));
        let stop = Arc::clone(&stopping);
        let (record, requests) = mpsc::channel();
        let worker = thread::spawn(move || {
            let mut replies = replies.into_iter();
            loop {
                let (stream, _) = listener.accept()?;
                if stop.load(Ordering::Acquire) {
                    return Ok(());
                }
                // Record before delivering the corresponding reply; a client that has
                // finished an operation has already made its traffic observable.
                record
                    .send(Request::read(&stream)?)
                    .map_err(io::Error::other)?;
                let reply = replies.next().unwrap_or_else(|| Reply {
                    status: "400 Bad Request",
                    ..Reply::json(r#"{"error":{"message":"unexpected fixture request"}}"#)
                });
                reply.write(stream)?;
            }
        });
        Self {
            address,
            stopping,
            worker: Some(worker),
            requests,
        }
    }

    pub fn root(&self) -> String {
        format!("http://{}", self.address)
    }

    pub fn finish(mut self) -> Vec<Request> {
        self.stop().unwrap();
        self.requests.try_iter().collect()
    }

    fn stop(&mut self) -> io::Result<()> {
        if let Some(worker) = self.worker.take() {
            self.stopping.store(true, Ordering::Release);
            // Wake blocking accept without a polling loop or sleep.
            let _ = TcpStream::connect(self.address);
            worker
                .join()
                .map_err(|_| io::Error::other("HTTP fixture thread panicked"))??;
        }
        Ok(())
    }
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}
