// HTTP behind a small trait so tests can inject responses, delays and failures without
// touching the network.
use serde_json::Value;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
}

pub struct Request {
    pub method: Method,
    pub url: String,
    /// Sent as `Authorization: Bearer ...`. Never logged.
    pub bearer: String,
    pub headers: Vec<(&'static str, String)>,
    pub body: Option<Value>,
    pub timeout: Duration,
}

impl Drop for Request {
    fn drop(&mut self) {
        crate::secure::wipe_string(&mut self.bearer);
    }
}

impl Request {
    pub fn get(url: impl Into<String>, bearer: &str) -> Self {
        Self {
            method: Method::Get,
            url: url.into(),
            bearer: bearer.into(),
            headers: vec![],
            body: None,
            timeout: TIMEOUT,
        }
    }
    pub fn post(url: impl Into<String>, bearer: &str, body: Value) -> Self {
        Self {
            method: Method::Post,
            url: url.into(),
            bearer: bearer.into(),
            headers: vec![],
            body: Some(body),
            timeout: TIMEOUT,
        }
    }
    pub fn header(mut self, name: &'static str, value: impl Into<String>) -> Self {
        self.headers.push((name, value.into()));
        self
    }
}

pub const TIMEOUT: Duration = Duration::from_secs(8);

/// Retry-After accepts delta seconds or an HTTP date. Round up so we never retry early.
pub fn retry_after(value: &str, now_ms: i64) -> Option<u64> {
    let value = value.trim();
    if let Ok(seconds) = value.parse::<u64>() {
        return Some(seconds);
    }
    let at = chrono::DateTime::parse_from_rfc2822(value)
        .ok()
        .map(|d| d.timestamp_millis())
        .or_else(|| {
            ["%A, %d-%b-%y %H:%M:%S GMT", "%a %b %e %H:%M:%S %Y"]
                .iter()
                .find_map(|format| chrono::NaiveDateTime::parse_from_str(value, format).ok())
                .map(|d| d.and_utc().timestamp_millis())
        })?;
    Some(at.saturating_sub(now_ms).max(0).saturating_add(999) as u64 / 1000)
}

pub struct Response {
    pub status: u16,
    /// Seconds from a `Retry-After` header.
    pub retry_after: Option<u64>,
    /// Parsed JSON body, if any.
    pub body: Option<Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    Timeout,
    Network,
    Tls,
    Dns,
    Proxy,
    Connect,
}

impl Failure {
    pub fn code(self) -> &'static str {
        match self {
            Self::Timeout => "timeout",
            Self::Network => "network",
            Self::Tls => "tls",
            Self::Dns => "dns",
            Self::Proxy => "proxy",
            Self::Connect => "connect",
        }
    }
}

fn classify_reqwest_error(e: &reqwest::Error) -> Failure {
    if e.is_timeout() {
        return Failure::Timeout;
    }
    let mut chain = String::new();
    let mut cur: Option<&(dyn std::error::Error + 'static)> = Some(e);
    while let Some(err) = cur {
        chain.push_str(&err.to_string());
        chain.push(' ');
        cur = err.source();
    }
    let lower = chain.to_ascii_lowercase();
    if lower.contains("certificate")
        || lower.contains("tls")
        || lower.contains("ssl")
        || lower.contains("handshake")
        || lower.contains("invalidpeer")
        || lower.contains("unknownissuer")
    {
        Failure::Tls
    } else if lower.contains("proxy") || lower.contains("407") {
        Failure::Proxy
    } else if lower.contains("dns")
        || lower.contains("lookup")
        || lower.contains("resolve")
        || lower.contains("no such host")
    {
        Failure::Dns
    } else if e.is_connect() {
        Failure::Connect
    } else {
        Failure::Network
    }
}

pub trait Http: Send + Sync {
    fn send(&self, request: Request) -> Result<Response, Failure>;
}

/// The real transport: one client reused for every request, redirects disabled.
pub struct Reqwest {
    client: std::sync::Mutex<Option<reqwest::blocking::Client>>,
}
impl Reqwest {
    pub fn new() -> Self {
        Self {
            client: Default::default(),
        }
    }
    fn client(&self) -> Result<reqwest::blocking::Client, Failure> {
        let mut slot = self.client.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(client) = slot.as_ref() {
            return Ok(client.clone());
        }
        let builder = reqwest::blocking::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .user_agent("token-usage-desktop");
        #[cfg(not(debug_assertions))]
        let builder = builder.https_only(true);
        let client = builder.build().map_err(|_| Failure::Network)?;
        *slot = Some(client.clone());
        Ok(client)
    }

    /// Fetch a public JSON endpoint without sending any credentials.
    pub fn fetch_public_json(&self, url: &str, timeout: Duration) -> Result<Response, Failure> {
        let client = self.client()?;
        let response = client
            .get(url)
            .timeout(timeout)
            .header("Accept", "application/json")
            .send()
            .map_err(|e| classify_reqwest_error(&e))?;
        let status = response.status().as_u16();
        let retry_after = response
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| retry_after(v, crate::accounts::now_ms()));
        let body = if (200..300).contains(&status) {
            read_json(response)?
        } else {
            None
        };
        Ok(Response {
            status,
            retry_after,
            body,
        })
    }
}
impl Default for Reqwest {
    fn default() -> Self {
        Self::new()
    }
}
impl Http for Reqwest {
    fn send(&self, r: Request) -> Result<Response, Failure> {
        let client = self.client()?;
        let mut builder = match r.method {
            Method::Get => client.get(&r.url),
            Method::Post => client.post(&r.url),
        }
        .timeout(r.timeout)
        .bearer_auth(&r.bearer)
        .header("Accept", "application/json");
        for (name, value) in &r.headers {
            builder = builder.header(*name, value);
        }
        if let Some(body) = &r.body {
            builder = builder.json(body);
        }
        let response = builder.send().map_err(|e| classify_reqwest_error(&e))?;
        let status = response.status().as_u16();
        let retry_after = response
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| retry_after(v, crate::accounts::now_ms()));
        let body = if (200..300).contains(&status) {
            read_json(response)?
        } else {
            None
        };
        Ok(Response {
            status,
            retry_after,
            body,
        })
    }
}

const MAX_BODY: usize = 1024 * 1024;

fn read_json(reader: impl std::io::Read) -> Result<Option<Value>, Failure> {
    use std::io::{ErrorKind, Read};
    let mut data = Vec::new();
    reader
        .take((MAX_BODY + 1) as u64)
        .read_to_end(&mut data)
        .map_err(|err| {
            let timed_out = err.kind() == ErrorKind::TimedOut
                || err
                    .get_ref()
                    .and_then(|e| e.downcast_ref::<reqwest::Error>())
                    .is_some_and(|e| e.is_timeout());
            if timed_out {
                Failure::Timeout
            } else {
                Failure::Network
            }
        })?;
    if data.len() > MAX_BODY {
        return Ok(None);
    }
    Ok(serde_json::from_slice(&data).ok())
}

#[test]
fn body_limits_and_read_failures_are_distinct() {
    use std::io;
    struct Slow;
    impl io::Read for Slow {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::ErrorKind::TimedOut.into())
        }
    }
    let mut data = vec![b' '; MAX_BODY];
    data[0] = b'1';
    assert_eq!(read_json(&data[..]).unwrap(), Some(serde_json::json!(1)));
    data.push(b' ');
    assert_eq!(read_json(&data[..]).unwrap(), None);
    assert_eq!(read_json(Slow), Err(Failure::Timeout));
}
