use std::{
    collections::BTreeMap,
    io::{self, BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    sync::mpsc::{self, Receiver, Sender},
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
    pub fn method_path(&self) -> (&str, &str) {
        let mut words = self.line.split_whitespace();
        let method = words.next().unwrap_or_default();
        let target = words.next().unwrap_or_default();
        (method, target.split('?').next().unwrap_or_default())
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name)?.first().map(String::as_str)
    }

    pub fn contains(&self, value: &str) -> bool {
        self.line.contains(value)
            || self.body.contains(value)
            || self.headers.iter().any(|(name, values)| {
                name.contains(value)
                    || values.iter().any(|text| {
                        text.contains(value)
                            || matches!(name.as_str(), "authorization" | "proxy-authorization")
                                && basic_credentials(text)
                                    .is_some_and(|decoded| decoded.contains(value))
                    })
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
        let mut body = Vec::new();
        if headers
            .get("transfer-encoding")
            .into_iter()
            .flatten()
            .any(|value| {
                value
                    .split(',')
                    .any(|encoding| encoding.trim().eq_ignore_ascii_case("chunked"))
            })
        {
            loop {
                let mut size = String::new();
                reader.read_line(&mut size)?;
                let length =
                    usize::from_str_radix(size.trim().split(';').next().unwrap_or_default(), 16)
                        .map_err(io::Error::other)?;
                if length == 0 {
                    // Trailers are part of the request and can themselves carry a credential.
                    loop {
                        let mut trailer = String::new();
                        if reader.read_line(&mut trailer)? == 0 || trailer == "\r\n" {
                            break;
                        }
                        let (name, value) = trailer
                            .split_once(':')
                            .ok_or_else(|| io::Error::other("bad HTTP trailer"))?;
                        headers
                            .entry(name.to_ascii_lowercase())
                            .or_default()
                            .push(value.trim().to_owned());
                    }
                    break;
                }
                append_body(&mut reader, &mut body, length)?;
                let mut delimiter = [0; 2];
                reader.read_exact(&mut delimiter)?;
                if delimiter != *b"\r\n" {
                    return Err(io::Error::other("bad HTTP chunk encoding"));
                }
            }
        } else if let Some(value) = headers
            .get("content-length")
            .and_then(|values| values.first())
        {
            let length = value.parse::<usize>().map_err(io::Error::other)?;
            append_body(&mut reader, &mut body, length)?;
        }
        Ok(Self {
            line: line.trim_end().into(),
            headers,
            body: String::from_utf8(body).map_err(io::Error::other)?,
        })
    }
}

fn basic_credentials(header: &str) -> Option<String> {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let (scheme, credentials) = header.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("basic") {
        return None;
    }
    String::from_utf8(STANDARD.decode(credentials.trim()).ok()?).ok()
}

fn append_body(reader: &mut impl Read, body: &mut Vec<u8>, length: usize) -> io::Result<()> {
    let offset = body.len();
    let total = offset
        .checked_add(length)
        .filter(|&size| size <= MAX_BODY)
        .ok_or_else(|| io::Error::other("oversize fixture HTTP request"))?;
    body.resize(total, 0);
    reader.read_exact(&mut body[offset..])
}

pub struct Reply {
    status: &'static str,
    content_type: &'static str,
    body: String,
    location: Option<String>,
    gate: Option<(usize, Receiver<()>)>,
}

impl Reply {
    pub fn json(body: impl Into<String>) -> Self {
        Self {
            status: "200 OK",
            content_type: "application/json",
            body: body.into(),
            location: None,
            gate: None,
        }
    }

    pub fn bad_request(body: impl Into<String>) -> Self {
        Self {
            status: "400 Bad Request",
            ..Self::json(body)
        }
    }

    /// Hold the remaining SSE frames until the consumer has seen the first event.
    pub fn gate_after_first_event(mut self) -> (Self, Sender<()>) {
        let first_event_end = self.body.find("\n\n").expect("first SSE frame") + "\n\n".len();
        let (release, gate) = mpsc::channel();
        self.gate = Some((first_event_end, gate));
        (self, release)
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
        stream.write_all(b"\r\n")?;
        let body = self.body.as_bytes();
        if let Some((offset, gate)) = self.gate {
            stream.write_all(&body[..offset])?;
            gate.recv_timeout(IO_DEADLINE).map_err(io::Error::other)?;
            stream.write_all(&body[offset..])
        } else {
            stream.write_all(body)
        }
    }
}

// Wake the nonblocking accept loop even if a teardown connection could not be made.
const ACCEPT_INTERVAL: Duration = Duration::from_millis(5);

pub struct Endpoint {
    address: SocketAddr,
    worker: Option<JoinHandle<io::Result<()>>>,
    requests: Receiver<Request>,
    stop: Sender<()>,
}

impl Endpoint {
    pub fn new<const N: usize>(replies: [Reply; N]) -> Self {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let (record, requests) = mpsc::channel();
        let (stop, stopped) = mpsc::channel();
        let worker = thread::spawn(move || {
            let mut replies = replies.into_iter();
            let mut stopping = false;
            loop {
                let stream = match listener.accept() {
                    Ok((stream, _)) => stream,
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        if stopping {
                            return Ok(());
                        }
                        stopping = !matches!(
                            stopped.recv_timeout(ACCEPT_INTERVAL),
                            Err(mpsc::RecvTimeoutError::Timeout)
                        );
                        continue;
                    }
                    Err(error) => return Err(error),
                };
                stream.set_nonblocking(false)?;
                let request = Request::read(&stream)?;
                record.send(request).map_err(io::Error::other)?;
                let reply = replies.next().unwrap_or_else(|| Reply {
                    status: "400 Bad Request",
                    ..Reply::json(r#"{"error":{"message":"unexpected fixture request"}}"#)
                });
                reply.write(stream)?;
            }
        });
        Self {
            address,
            worker: Some(worker),
            requests,
            stop,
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
            // If the worker already failed, the join reports its original error.
            let _ = self.stop.send(());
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
