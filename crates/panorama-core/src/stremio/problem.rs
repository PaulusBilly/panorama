//! The last few connection problems with addons and the Stremio API, with the cause the
//! network gave, so someone far away can read out what went wrong instead of "unreachable".
//! Only the host is kept: an addon's path can hold its configuration and account keys.

use std::{io, sync::Mutex, time::SystemTime};

/// Problems kept at once; the oldest goes first.
const KEPT: usize = 6;

/// What the network said when a request failed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Cause {
    /// The host's name couldn't be turned into an address.
    NotFound,
    /// The server, or something in between, turned the connection away.
    Refused,
    /// The connection was cut, by the server or something in between.
    Reset,
    /// No route to the server from this network.
    NoRoute,
    /// The server's certificate isn't trusted on this computer.
    Certificate,
    /// The secure connection couldn't be set up.
    Handshake,
    /// The server took too long.
    TimedOut,
    /// The server closed the connection before answering.
    Closed,
    /// The server asked for fewer requests (HTTP 429).
    RateLimited,
    /// The server answered with this HTTP status.
    Status(u16),
    /// Something else.
    Other,
}

impl Cause {
    /// A sentence for the cause, short enough for a settings row.
    pub fn text(self) -> String {
        match self {
            Self::NotFound => "Couldn't find the server's address".into(),
            Self::Refused => "Connection refused".into(),
            Self::Reset => "Connection cut off midway".into(),
            Self::NoRoute => "No route to the server from this network".into(),
            Self::Certificate => {
                "Certificate not trusted, often antivirus or a network filter inspecting HTTPS"
                    .into()
            }
            Self::Handshake => "Secure connection couldn't be set up".into(),
            Self::TimedOut => "No answer in time".into(),
            Self::Closed => "Server closed the connection without answering".into(),
            Self::RateLimited => "Too many requests, the server asked to slow down".into(),
            Self::Status(code) => format!("Server answered with error {code}"),
            Self::Other => "Request failed".into(),
        }
    }

    /// Reads the cause out of a failed request, deepest error first.
    pub(super) fn of(error: &reqwest::Error) -> Self {
        if let Some(status) = error.status() {
            return Self::status(status.as_u16());
        }
        let mut found = None;
        let mut layer: Option<&(dyn std::error::Error + 'static)> = Some(error);
        while let Some(current) = layer {
            if current.to_string() == "dns error" {
                return Self::NotFound;
            }
            if let Some(io) = current.downcast_ref::<io::Error>()
                && let Some(cause) = Self::io(io)
            {
                found = Some(cause);
            }
            if let Some(tls) = current.downcast_ref::<rustls::Error>() {
                found = Some(Self::tls(tls));
            }
            if let Some(hyper) = current.downcast_ref::<hyper::Error>()
                && (hyper.is_incomplete_message() || hyper.is_closed())
                && found.is_none()
            {
                found = Some(Self::Closed);
            }
            layer = current.source();
        }
        found.unwrap_or(if error.is_timeout() {
            Self::TimedOut
        } else {
            Self::Other
        })
    }

    pub(super) fn status(code: u16) -> Self {
        if code == 429 {
            Self::RateLimited
        } else {
            Self::Status(code)
        }
    }

    fn io(error: &io::Error) -> Option<Self> {
        // A TLS failure arrives inside I/O errors nested in one another, which `source` skips.
        if let Some(inner) = error.get_ref() {
            if let Some(tls) = inner.downcast_ref::<rustls::Error>() {
                return Some(Self::tls(tls));
            }
            if let Some(cause) = inner.downcast_ref::<io::Error>().and_then(Self::io) {
                return Some(cause);
            }
        }
        Some(match error.kind() {
            io::ErrorKind::ConnectionRefused => Self::Refused,
            io::ErrorKind::ConnectionReset
            | io::ErrorKind::ConnectionAborted
            | io::ErrorKind::BrokenPipe => Self::Reset,
            io::ErrorKind::NetworkUnreachable | io::ErrorKind::HostUnreachable => Self::NoRoute,
            io::ErrorKind::TimedOut => Self::TimedOut,
            io::ErrorKind::UnexpectedEof => Self::Closed,
            io::ErrorKind::NotFound => Self::NotFound,
            _ => return None,
        })
    }

    fn tls(error: &rustls::Error) -> Self {
        match error {
            rustls::Error::InvalidCertificate(_) => Self::Certificate,
            _ => Self::Handshake,
        }
    }
}

/// One host's latest problem.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConnectionProblem {
    pub host: String,
    pub cause: Cause,
    /// When it last happened.
    pub at: SystemTime,
    /// How many times it happened since Panorama opened.
    pub count: u32,
}

static PROBLEMS: Mutex<Vec<ConnectionProblem>> = Mutex::new(Vec::new());

/// Remembers that a request to `host` failed with `cause`.
pub(super) fn record(host: Option<&str>, cause: Cause) {
    let Some(host) = host else { return };
    let mut problems = PROBLEMS.lock().unwrap_or_else(|p| p.into_inner());
    let now = SystemTime::now();
    if let Some(index) = problems
        .iter()
        .position(|problem| problem.host == host && problem.cause == cause)
    {
        let mut problem = problems.remove(index);
        problem.at = now;
        problem.count = problem.count.saturating_add(1);
        problems.insert(0, problem);
        return;
    }
    problems.insert(
        0,
        ConnectionProblem {
            host: host.to_owned(),
            cause,
            at: now,
            count: 1,
        },
    );
    problems.truncate(KEPT);
}

/// The latest problems, newest first.
pub fn recent_problems() -> Vec<ConnectionProblem> {
    PROBLEMS.lock().unwrap_or_else(|p| p.into_inner()).clone()
}
