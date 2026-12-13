//! Sends reports from the background, a few at a time. The SDK's own transports empty their
//! queue when they close; this one throws it away, which is what turning reporting off means.
use super::event::RELEASE;
use sentry::{Client, ClientOptions, Envelope, Transport, protocol::EnvelopeItem, types::Dsn};
use serde_json::Value;
use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
        mpsc as blocking,
    },
    time::{Duration, Instant},
};
use tokio::{runtime::Handle, sync::mpsc, task::JoinHandle};

/// Reports waiting; later ones are dropped while it is full.
pub(super) const WAITING: usize = 16;
const PANICS: usize = 4;
const TIMEOUT: Duration = Duration::from_secs(15);
/// Pauses before trying a report again during an outage, after which it is dropped.
const RETRIES: &[Duration] = &[
    Duration::from_secs(5),
    Duration::from_secs(30),
    Duration::from_secs(120),
];

#[derive(Default)]
struct Counts {
    waiting: AtomicUsize,
    urgent: AtomicUsize,
    accepted: AtomicUsize,
    failed: AtomicUsize,
}

pub(super) struct Queue {
    reports: mpsc::Sender<Envelope>,
    panics: mpsc::Sender<Envelope>,
    counts: Arc<Counts>,
}

impl Transport for Queue {
    fn send_envelope(&self, envelope: Envelope) {
        let urgent = (envelope.event()).is_some_and(|e| e.level == sentry::Level::Fatal);
        let (sender, count) = if urgent {
            (&self.panics, &self.counts.urgent)
        } else {
            (&self.reports, &self.counts.waiting)
        };
        count.fetch_add(1, Ordering::AcqRel);
        if sender.try_send(envelope).is_err() {
            count.fetch_sub(1, Ordering::AcqRel);
        }
    }

    /// Nothing here may hold up closing, so nothing is drained.
    fn flush(&self, _: Duration) -> bool {
        false
    }
}

impl Queue {
    fn wait(&self, timeout: Duration, done: impl Fn(&Counts) -> bool) -> bool {
        let until = Instant::now() + timeout;
        while !done(&self.counts) {
            if Instant::now() >= until {
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        true
    }

    pub fn settle_urgent(&self, timeout: Duration) -> bool {
        self.wait(timeout, |counts| counts.urgent.load(Ordering::Acquire) == 0)
    }

    pub fn settle(&self, timeout: Duration) -> super::Delivery {
        let settled = self.wait(timeout, |counts| {
            counts.urgent.load(Ordering::Acquire) + counts.waiting.load(Ordering::Acquire) == 0
        });
        super::Delivery {
            settled,
            accepted: self.counts.accepted.load(Ordering::Acquire),
            failed: self.counts.failed.load(Ordering::Acquire),
        }
    }
}

/// A client and the workers behind it, alive only while reporting is on.
pub(super) struct Link {
    pub client: Client,
    pub queue: Arc<Queue>,
    workers: [JoinHandle<()>; 2],
    /// Disconnects once both workers are gone.
    stopped: blocking::Receiver<()>,
}

impl Link {
    pub fn open(dsn: &Dsn, runtime: &Handle) -> Self {
        let (reports, waiting) = mpsc::channel(WAITING);
        let (panics, urgent) = mpsc::channel(PANICS);
        let counts = Arc::new(Counts::default());
        let queue = Arc::new(Queue {
            reports,
            panics,
            counts: counts.clone(),
        });
        let (alive, stopped) = blocking::channel();
        let worker = |incoming, retries, count: fn(&Counts) -> &AtomicUsize| {
            runtime.spawn(deliver(
                dsn.clone(),
                incoming,
                retries,
                counts.clone(),
                count,
                alive.clone(),
            ))
        };
        let workers = [
            worker(waiting, RETRIES, |counts| &counts.waiting),
            // The process may be ending: one attempt, with nothing in front of it.
            worker(urgent, &[], |counts| &counts.urgent),
        ];
        let options = ClientOptions::new()
            .release(RELEASE)
            .default_integrations(false)
            .send_default_pii(false)
            .max_breadcrumbs(0)
            .transport(queue.clone());
        Self {
            client: Client::from((dsn.clone(), options)),
            queue,
            workers,
            stopped,
        }
    }

    /// Drops everything waiting and cancels a request under way. Returns once the workers are
    /// gone, or after a second if the runtime is too busy to say so.
    pub fn stop(self) {
        for worker in &self.workers {
            worker.abort();
        }
        let _ = self.stopped.recv_timeout(Duration::from_secs(1));
    }
}

enum Answer {
    Accepted,
    /// Refused for good.
    Refused,
    /// Asked to stay quiet this long.
    Wait(Duration),
    Unreachable,
}

async fn deliver(
    dsn: Dsn,
    mut incoming: mpsc::Receiver<Envelope>,
    retries: &'static [Duration],
    counts: Arc<Counts>,
    count: fn(&Counts) -> &AtomicUsize,
    _alive: blocking::Sender<()>,
) {
    let mut http = None;
    while let Some(envelope) = incoming.recv().await {
        let mut pause = None;
        let mut accepted = false;
        if let Some(body) = approved(&envelope) {
            let mut retries = retries.iter();
            // Made here so that turning reporting on, or starting up, doesn't wait for TLS.
            while let Some(client) = http.get_or_insert_with(client).as_ref() {
                match post(client, &dsn, body.clone()).await {
                    Answer::Accepted => accepted = true,
                    Answer::Refused => {}
                    Answer::Wait(time) => pause = Some(time),
                    Answer::Unreachable => {
                        if let Some(wait) = retries.next() {
                            tokio::time::sleep(*wait).await;
                            continue;
                        }
                    }
                }
                break;
            }
        }
        let total = if accepted {
            &counts.accepted
        } else {
            &counts.failed
        };
        total.fetch_add(1, Ordering::AcqRel);
        count(&counts).fetch_sub(1, Ordering::AcqRel);
        if let Some(pause) = pause {
            tokio::time::sleep(pause).await;
        }
    }
}

fn client() -> Option<reqwest::Client> {
    panorama_core::http::builder()
        .timeout(TIMEOUT)
        // A report goes to the address this build was given or nowhere.
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .ok()
}

async fn post(client: &reqwest::Client, dsn: &Dsn, body: Vec<u8>) -> Answer {
    let agent = concat!("panorama/", env!("CARGO_PKG_VERSION"));
    let sent = client
        .post(dsn.envelope_api_url())
        .header("x-sentry-auth", dsn.to_auth(Some(agent)).to_string())
        .header("content-type", "application/x-sentry-envelope")
        .body(body)
        .send()
        .await;
    let Ok(response) = sent else {
        return Answer::Unreachable;
    };
    let status = response.status();
    let header = |name: &str| response.headers().get(name)?.to_str().ok();
    // "60:error:key, 2700::organization": the longest, for everything.
    let limited = header("x-sentry-rate-limits")
        .into_iter()
        .flat_map(|limits| limits.split(','))
        .filter_map(|limit| limit.trim().split(':').next()?.parse().ok())
        .max();
    let after = limited.or_else(|| header("retry-after")?.trim().parse::<u64>().ok());
    if let Some(seconds) = after.or((status.as_u16() == 429).then_some(60)) {
        return Answer::Wait(Duration::from_secs(seconds.clamp(1, 3600)));
    }
    match status {
        status if status.is_success() => Answer::Accepted,
        status if status.is_server_error() => Answer::Unreachable,
        _ => Answer::Refused,
    }
}

/// Every field a report may have. Anything else, and the report isn't sent.
const FIELDS: &[&str] = &[
    "event_id",
    "level",
    "platform",
    "timestamp",
    "start_timestamp",
    "transaction",
    "release",
    "environment",
    "fingerprint",
    "exception.values.type",
    "exception.values.value",
    "exception.values.mechanism.type",
    "exception.values.mechanism.handled",
    "exception.values.stacktrace.frames.instruction_addr",
    "debug_meta.images.type",
    "debug_meta.images.name",
    "debug_meta.images.arch",
    "debug_meta.images.id",
    "debug_meta.images.code_id",
    "debug_meta.images.debug_file",
    "debug_meta.images.image_addr",
    "debug_meta.images.image_size",
    "debug_meta.images.image_vmaddr",
    "contexts.os.type",
    "contexts.os.name",
    "contexts.os.version",
    "contexts.trace.type",
    "contexts.trace.span_id",
    "contexts.trace.trace_id",
    "contexts.trace.op",
    "contexts.trace.status",
    "spans.span_id",
    "spans.trace_id",
    "spans.parent_span_id",
    "spans.op",
    "spans.start_timestamp",
    "spans.timestamp",
    "tags.stage",
    "tags.cause",
    "tags.transport",
    "tags.renderer",
    "tags.decoder",
    "tags.hardware_tier",
    "tags.test_clip",
    "tags.repeats",
    "sdk.name",
    "sdk.version",
    "sdk.packages.name",
    "sdk.packages.version",
];

/// The report as sent, or `None` if anything in it isn't expected.
pub(super) fn approved(envelope: &Envelope) -> Option<Vec<u8>> {
    let mut items = envelope.items();
    let value = match (items.next()?, items.next()) {
        (EnvelopeItem::Event(event), None) => serde_json::to_value(event),
        (EnvelopeItem::Transaction(transaction), None) => serde_json::to_value(transaction),
        _ => return None,
    }
    .ok()?;
    if !expected(&value, "") {
        crate::debug::log("error report dropped: unexpected contents".into());
        return None;
    }
    let mut body = vec![];
    envelope.to_writer(&mut body).ok()?;
    Some(body)
}

fn expected(value: &Value, path: &str) -> bool {
    // An empty object or list still says its name.
    let leads = || {
        path.is_empty()
            || FIELDS
                .iter()
                .any(|field| field.strip_prefix(path).is_some_and(|f| f.starts_with('.')))
    };
    match value {
        Value::Object(_) if !leads() => false,
        Value::Array(_) if !leads() && !FIELDS.contains(&path) => false,
        Value::Object(fields) => fields.iter().all(|(name, value)| {
            let path = if path.is_empty() {
                name.clone()
            } else {
                format!("{path}.{name}")
            };
            expected(value, &path)
        }),
        Value::Array(values) => values.iter().all(|value| expected(value, path)),
        value => {
            FIELDS.contains(&path)
                && value.as_str().is_none_or(|text| {
                    // Short and plain: no link, path or address fits.
                    text.len() <= 64
                        && text.chars().all(|c| {
                            c.is_ascii_alphanumeric()
                                || " .,+-_():".contains(c)
                                || (c == '@' && path == "release")
                        })
                })
        }
    }
}
