//! Checks that a service names in `Vary` the request fields that change its response, so
//! that no cache gives the response for one request to another.
//!
//! [`check`] sends a request to a [`tower_service::Service`], then the same request with one
//! field changed at a time (`Accept`, `Accept-Encoding`, `Accept-Language` and `Origin`,
//! unless told otherwise), each one twice, and more if it would make a problem, so that what
//! changes with time or by chance is not taken for a change. When a field changes the response, a
//! cache that follows RFC 9111 must not be able to give one response to another request:
//! `Vary` must name the field, or the response must be one that no cache may give without
//! asking the server, and the server must not then answer `304 Not Modified` for the wrong
//! one.
//!
//! ```
//! use http::{Request, Response, header};
//! use http_body_util::Full;
//!
//! // Picks the language, and says so in Vary.
//! let service = tower::service_fn(|request: Request<()>| async move {
//!     let spanish = request
//!         .headers()
//!         .get(header::ACCEPT_LANGUAGE)
//!         .is_some_and(|value| value.as_bytes().starts_with(b"es"));
//!     Response::builder()
//!         .header(header::CACHE_CONTROL, "max-age=60")
//!         .header(header::VARY, "accept-language")
//!         .body(Full::<bytes::Bytes>::from(if spanish { "hola" } else { "hello" }))
//! });
//! # tokio::runtime::Builder::new_current_thread().build().unwrap().block_on(async {
//! let report = varycheck::check(service, Request::get("/").body(()).unwrap()).await.unwrap();
//! report.assert_ok();
//! # });
//! ```
//!
//! It also checks that two responses with different content do not share a strong `ETag`,
//! and that a `304 Not Modified` carries the `Vary` of the `200 OK`.

mod cache;
mod report;

use std::fmt;
use std::future::poll_fn;
use std::pin::pin;
use std::time::SystemTime;

use bytes::Buf;
use http::request::Parts;
use http::{HeaderMap, HeaderName, HeaderValue, Method, Request, Response, StatusCode, header};
use http_body::Body;
use tower_service::Service;

use crate::cache::{CACHES, Cache, Reuse, Vary};
pub use crate::report::{BoxError, Error, Kind, Problem, Report};

/// The longest response body that is read, by default: 16 MiB.
pub const LIMIT: usize = 16 << 20;

/// The header fields of a response that are compared, besides its status and its body.
static COMPARED: [HeaderName; 7] = [
    header::CONTENT_TYPE,
    header::CONTENT_ENCODING,
    header::CONTENT_LANGUAGE,
    header::CONTENT_LOCATION,
    header::LOCATION,
    header::ACCESS_CONTROL_ALLOW_ORIGIN,
    header::ACCESS_CONTROL_ALLOW_CREDENTIALS,
];

/// Status, body and the compared header fields.
const FIELDS: usize = 2 + COMPARED.len();

/// Where `Content-Encoding` is among them.
const ENCODING: usize = 3;

/// How many times, at most, a request that would make a problem is sent once more.
const ROUNDS: usize = 10;

/// The request fields that need no `Vary`, as a cache answers them from the response it
/// stored: ranges and conditions (RFC 9111 §3.3, §3.4, §4.3.2).
static ANSWERED: [HeaderName; 6] = [
    header::RANGE,
    header::IF_RANGE,
    header::IF_MATCH,
    header::IF_NONE_MATCH,
    header::IF_MODIFIED_SINCE,
    header::IF_UNMODIFIED_SINCE,
];

fn field_name(i: usize) -> &'static str {
    match i {
        0 => "status",
        1 => "body",
        i => COMPARED[i - 2].as_str(),
    }
}

/// Checks a service with the usual request fields: `Accept`, `Accept-Encoding`,
/// `Accept-Language` and `Origin`. See [`Check`] to try others.
///
/// # Errors
///
/// If the request is not a `GET` or a `HEAD`, if the service or a response body fails, or
/// if a body is longer than [`LIMIT`].
pub async fn check<S, B, RB>(service: S, request: Request<B>) -> Result<Report, Error>
where
    S: Service<Request<B>, Response = Response<RB>>,
    S::Error: Into<BoxError>,
    B: Clone,
    RB: Body,
    RB::Error: Into<BoxError>,
{
    Check::new().run(service, request).await
}

/// Which request fields to change, with which values, and how long a body may be.
///
/// ```
/// let check = varycheck::Check::new()
///     .try_header("hx-request", ["true"])
///     .try_header("accept-language", ["es-MX", "pt"])
///     .try_header("origin", Vec::<&str>::new());
/// ```
#[derive(Clone, Debug)]
pub struct Check {
    tries: Vec<(HeaderName, Vec<HeaderValue>)>,
    limit: usize,
    error: Option<String>,
}

impl Default for Check {
    fn default() -> Self {
        Self::new()
    }
}

impl Check {
    /// The usual request fields, each with a few values.
    #[must_use]
    pub fn new() -> Self {
        Self::empty()
            .try_header(header::ACCEPT, ["text/html", "application/json"])
            .try_header(header::ACCEPT_ENCODING, ["gzip", "br", "zstd", "deflate"])
            .try_header(header::ACCEPT_LANGUAGE, ["en", "es", "fr"])
            .try_header(
                header::ORIGIN,
                ["https://example.com", "https://example.org"],
            )
    }

    /// No request fields: add the ones to try with [`try_header`](Self::try_header).
    #[must_use]
    pub fn empty() -> Self {
        Self {
            tries: Vec::new(),
            limit: LIMIT,
            error: None,
        }
    }

    /// Tries these values of a request field, in place of the ones it had. A field that the
    /// request already has is also tried without it. With no values, the field is not tried.
    ///
    /// A name or value that is not valid makes [`run`](Self::run) return [`Error::Field`],
    /// and so do the fields that need no `Vary`: `Authorization` (RFC 9110 §12.5.5), `Range`,
    /// `If-Range` and the other conditional fields, which a cache answers from the response
    /// it stored (RFC 9111 §3.3, §3.4, §4.3.2).
    #[must_use]
    pub fn try_header<K, V, I>(mut self, name: K, values: I) -> Self
    where
        K: TryInto<HeaderName>,
        K::Error: fmt::Display,
        V: TryInto<HeaderValue>,
        V::Error: fmt::Display,
        I: IntoIterator<Item = V>,
    {
        if self.error.is_some() {
            return self;
        }
        let name = match name.try_into() {
            Ok(name) => name,
            Err(error) => {
                self.error = Some(format!("a field to try has a wrong name: {error}"));
                return self;
            }
        };
        if name == header::AUTHORIZATION {
            self.error = Some(
                "authorization is not tried: it needs no Vary, as no cache gives a response \
                 to it to another user (RFC 9110 §12.5.5)"
                    .to_owned(),
            );
            return self;
        }
        if ANSWERED.contains(&name) {
            self.error = Some(format!(
                "{name} is not tried: it needs no Vary, as a cache answers ranges and \
                 conditions from the response it stored (RFC 9111 §3.3, §3.4, §4.3.2)"
            ));
            return self;
        }
        let mut list = Vec::new();
        for value in values {
            match value.try_into() {
                Ok(value) => list.push(value),
                Err(error) => {
                    self.error = Some(format!("a value to try for {name} is wrong: {error}"));
                    return self;
                }
            }
        }
        self.tries.retain(|(n, _)| *n != name);
        if !list.is_empty() {
            self.tries.push((name, list));
        }
        self
    }

    /// The longest response body to read, in bytes: [`LIMIT`] if not set.
    #[must_use]
    pub fn limit(mut self, bytes: usize) -> Self {
        self.limit = bytes;
        self
    }

    /// Sends the request, and the same one with each field changed, and checks what came
    /// back.
    ///
    /// # Errors
    ///
    /// If a field to try was wrong, if the request is not a `GET` or a `HEAD`, if the service
    /// or a response body fails, or if a body is longer than the limit.
    pub async fn run<S, B, RB>(&self, mut service: S, request: Request<B>) -> Result<Report, Error>
    where
        S: Service<Request<B>, Response = Response<RB>>,
        S::Error: Into<BoxError>,
        B: Clone,
        RB: Body,
        RB::Error: Into<BoxError>,
    {
        if let Some(error) = &self.error {
            return Err(Error::Field(error.clone()));
        }
        let (parts, body) = request.into_parts();
        if parts.method != Method::GET && parts.method != Method::HEAD {
            return Err(Error::Method(parts.method));
        }
        let mut sender = Sender {
            service: &mut service,
            parts: &parts,
            body: &body,
            limit: self.limit,
            requests: 0,
        };
        // The request as given comes first.
        let mut all = vec![sender.sample(Change::None).await?];
        for (name, values) in &self.tries {
            let current = parts.headers.get(name);
            if current.is_some() {
                all.push(sender.sample(Change::Remove(name.clone())).await?);
            }
            for value in values.iter().filter(|&value| Some(value) != current) {
                let change = Change::Set(name.clone(), value.clone());
                all.push(sender.sample(change).await?);
            }
        }
        let now = SystemTime::now();
        // Sent a third time, after all the others, what a problem would be made of: what
        // changes with time, such as a clock in seconds, then shows itself, whenever the
        // clock turned. And again while they differ in a field that changed between equal
        // requests somewhere: one that picks at random among a few can give the same three
        // times.
        let mut list = suspects(&all, &parts.method, now);
        for _ in 0..ROUNDS {
            for &i in &list {
                sender.confirm(&mut all[i]).await?;
            }
            list = by_chance(&all, &suspects(&all, &parts.method, now));
            if list.is_empty() {
                break;
            }
        }
        let mut problems = Vec::new();
        for (name, _) in &self.tries {
            problems.extend(sender.missing_vary(name, &all, now).await?);
        }
        problems.extend(shared_etag(&all, &parts.headers));
        problems.extend(sender.not_modified(&all).await?);
        let storable = all.iter().any(|s| s.storable(&parts.method, now));
        let unstable = (0..FIELDS)
            .filter(|&i| all.iter().any(|s| !s.stable[i]))
            .map(field_name)
            .collect();
        Ok(Report {
            target: format!("{} {}", parts.method, parts.uri),
            problems,
            unstable,
            storable,
            requests: sender.requests,
        })
    }
}

/// How a request differs from the one given.
#[derive(Clone, Debug)]
enum Change {
    None,
    Set(HeaderName, HeaderValue),
    Remove(HeaderName),
}

impl Change {
    fn name(&self) -> Option<&HeaderName> {
        match self {
            Self::None => None,
            Self::Set(name, _) | Self::Remove(name) => Some(name),
        }
    }
}

/// A response, read whole.
struct Answer {
    status: StatusCode,
    headers: HeaderMap,
    body: Vec<u8>,
    vary: Vary,
}

impl Answer {
    fn same(&self, other: &Self, field: usize) -> bool {
        match field {
            0 => self.status == other.status,
            1 => self.body == other.body,
            i => {
                let name = &COMPARED[i - 2];
                self.headers
                    .get_all(name)
                    .iter()
                    .eq(other.headers.get_all(name))
            }
        }
    }

    /// The fields that a cache sends to ask whether a stored response is still good.
    fn validators(&self) -> Vec<(HeaderName, HeaderValue)> {
        let mut validators = Vec::new();
        if let Some(tag) = self.headers.get(header::ETAG) {
            validators.push((header::IF_NONE_MATCH, tag.clone()));
        }
        if let Some(date) = self.headers.get(header::LAST_MODIFIED) {
            validators.push((header::IF_MODIFIED_SINCE, date.clone()));
        }
        validators
    }
}

/// One request, sent twice (and more if it may be part of a problem), with the first
/// response and the fields that all gave alike.
struct Sample {
    change: Change,
    headers: HeaderMap,
    answer: Answer,
    stable: [bool; FIELDS],
}

impl Sample {
    /// The request, as told apart by the field `name`.
    fn label(&self, name: &HeaderName, given: &HeaderMap) -> String {
        let value = match &self.change {
            Change::Set(_, value) => Some(value),
            Change::Remove(_) => None,
            Change::None => given.get(name),
        };
        match value {
            Some(value) => format!("with {}", text(&(name.clone(), value.clone()))),
            None => format!("without {name}"),
        }
    }

    /// The fields that differ between two responses, of those that each gave alike.
    fn changed(&self, other: &Self) -> Vec<&'static str> {
        (0..FIELDS)
            .filter(|&i| self.differs(other, i))
            .map(field_name)
            .collect()
    }

    fn differs(&self, other: &Self, field: usize) -> bool {
        self.stable[field] && other.stable[field] && !self.answer.same(&other.answer, field)
    }

    /// Whether some cache may store the response.
    fn storable(&self, method: &Method, now: SystemTime) -> bool {
        CACHES
            .into_iter()
            .any(|cache| self.reuse(method, cache, now) != Reuse::Never)
    }

    fn reuse(&self, method: &Method, cache: Cache, now: SystemTime) -> Reuse {
        let answer = &self.answer;
        cache::reuse(
            method,
            &self.headers,
            answer.status,
            &answer.headers,
            cache,
            now,
        )
    }
}

struct Sender<'a, S, B> {
    service: &'a mut S,
    parts: &'a Parts,
    body: &'a B,
    limit: usize,
    requests: usize,
}

impl<S, B, RB> Sender<'_, S, B>
where
    S: Service<Request<B>, Response = Response<RB>>,
    S::Error: Into<BoxError>,
    B: Clone,
    RB: Body,
    RB::Error: Into<BoxError>,
{
    fn headers(&self, change: &Change) -> HeaderMap {
        let mut headers = self.parts.headers.clone();
        match change {
            Change::None => {}
            Change::Set(name, value) => {
                headers.insert(name.clone(), value.clone());
            }
            Change::Remove(name) => {
                headers.remove(name);
            }
        }
        headers
    }

    async fn send(&mut self, headers: HeaderMap) -> Result<Answer, Error> {
        let mut parts = self.parts.clone();
        parts.headers = headers;
        let request = Request::from_parts(parts, self.body.clone());
        poll_fn(|cx| self.service.poll_ready(cx))
            .await
            .map_err(|error| Error::Service(error.into()))?;
        self.requests += 1;
        let response = self
            .service
            .call(request)
            .await
            .map_err(|error| Error::Service(error.into()))?;
        let (parts, body) = response.into_parts();
        let body = read(body, self.limit).await?;
        Ok(Answer {
            status: parts.status,
            vary: Vary::read(&parts.headers),
            headers: parts.headers,
            body,
        })
    }

    /// Sends the request once more, and keeps as alike only what came back alike again.
    async fn confirm(&mut self, sample: &mut Sample) -> Result<(), Error> {
        let again = self.send(sample.headers.clone()).await?;
        for (i, stable) in sample.stable.iter_mut().enumerate() {
            *stable &= sample.answer.same(&again, i);
        }
        Ok(())
    }

    async fn sample(&mut self, change: Change) -> Result<Sample, Error> {
        let headers = self.headers(&change);
        let answer = self.send(headers.clone()).await?;
        let again = self.send(headers.clone()).await?;
        let stable = std::array::from_fn(|i| answer.same(&again, i));
        Ok(Sample {
            change,
            headers,
            answer,
            stable,
        })
    }

    /// The ways in which a cache may give a response to the wrong request, as `name`
    /// changes it and `Vary` does not say so: each response against the one to the request
    /// as given, and then against each other, where that does not already say it.
    async fn missing_vary(
        &mut self,
        name: &HeaderName,
        all: &[Sample],
        now: SystemTime,
    ) -> Result<Option<Problem>, Error> {
        let given = self.parts;
        let label = |i: usize| all[i].label(name, &given.headers);
        let group: Vec<usize> = (0..all.len())
            .filter(|&i| i == 0 || all[i].change.name() == Some(name))
            .collect();
        let mut lines = Vec::new();
        let mut found: Vec<(usize, usize)> = Vec::new();
        for (k, &a) in group.iter().enumerate() {
            for &b in &group[k + 1..] {
                let changed = all[a].changed(&all[b]);
                if changed.is_empty() {
                    continue;
                }
                let mut ways = Vec::new();
                for (stored, asking) in [(a, b), (b, a)] {
                    // Between two that are not the one as given, only what it did not say.
                    let told =
                        a != 0 && (found.contains(&(stored, 0)) || found.contains(&(0, asking)));
                    if !told
                        && !all[stored].answer.vary.covers(name)
                        && let Some(way) = self.mixes(&all[stored], &all[asking], now).await?
                    {
                        ways.push((stored, asking, way));
                    }
                }
                let s = if changed.len() == 1 { "s" } else { "" };
                let changed = if a == 0 {
                    format!("{} change{s} {}", changed.join(", "), label(b))
                } else {
                    format!(
                        "{} change{s} between the requests {} and {}",
                        changed.join(", "),
                        label(a),
                        label(b)
                    )
                };
                match &ways[..] {
                    [(_, _, x), (_, _, y)] if x == y => lines.push(format!(
                        "{changed}: {} may give the response to either request to the other, {}",
                        x.0, x.1
                    )),
                    _ => {
                        for (stored, asking, (caches, how)) in &ways {
                            lines.push(format!(
                                "{changed}: {caches} may give the response to the request {} \
                                 to the request {}, {how}",
                                label(*stored),
                                label(*asking),
                            ));
                        }
                    }
                }
                found.extend(ways.iter().map(|&(stored, asking, _)| (stored, asking)));
            }
        }
        if lines.is_empty() {
            return Ok(None);
        }
        let message = format!(
            "{name} changes the response, but Vary does not name it:\n  {}",
            lines.join("\n  ")
        );
        Ok(Some(Problem::new(
            Kind::MissingVary,
            Some(name.clone()),
            message,
        )))
    }

    /// Which caches that stored the response to `stored` may give it to `asking`, and how.
    async fn mixes(
        &mut self,
        stored: &Sample,
        asking: &Sample,
        now: SystemTime,
    ) -> Result<Option<(&'static str, String)>, Error> {
        let method = &self.parts.method;
        let reuses = CACHES.map(|cache| stored.reuse(method, cache, now));
        // Shared, a CDN that reads CDN-Cache-Control, private.
        let caches = |found: fn(&Reuse) -> bool| match reuses.each_ref().map(found) {
            [true, true, true] => "any cache",
            [true, true, false] => "a shared cache",
            [true, false, true] => {
                "a private cache, or a shared cache that does not read CDN-Cache-Control,"
            }
            [true, false, false] => "a shared cache that does not read CDN-Cache-Control",
            [false, true, true] => "a private cache, or a CDN that reads CDN-Cache-Control,",
            [false, true, false] => "a CDN that reads CDN-Cache-Control",
            [false, false, _] => "a private cache",
        };
        let mut directives: Vec<&str> = Vec::new();
        for reuse in &reuses {
            if let Reuse::Explicit(directive) = reuse
                && !directives.contains(&directive.as_str())
            {
                directives.push(directive);
            }
        }
        if !directives.is_empty() {
            let how = format!("without asking the server ({})", directives.join("; "));
            return Ok(Some((caches(|r| matches!(r, Reuse::Explicit(_))), how)));
        }
        let heuristic = |reuse: &Reuse| *reuse == Reuse::Heuristic;
        if reuses.iter().any(heuristic) {
            let how = "without asking the server, for a lifetime of its own (RFC 9111 §4.2.2)";
            return Ok(Some((caches(heuristic), how.to_owned())));
        }
        let asks = |reuse: &Reuse| *reuse == Reuse::Asking;
        let validators = stored.answer.validators();
        if !reuses.iter().any(asks) || validators.is_empty() {
            return Ok(None);
        }
        let mut headers = asking.headers.clone();
        for (name, value) in &validators {
            headers.insert(name.clone(), value.clone());
        }
        if self.send(headers).await?.status != StatusCode::NOT_MODIFIED {
            return Ok(None);
        }
        let how = format!(
            "after asking the server with {} and getting 304 Not Modified",
            text(&validators[0])
        );
        Ok(Some((caches(asks), how)))
    }

    /// The responses with a validator whose `304 Not Modified` lacks their `Vary`.
    async fn not_modified(&mut self, all: &[Sample]) -> Result<Option<Problem>, Error> {
        let mut found: Option<String> = None;
        let mut more = 0;
        for sample in all {
            let validators = sample.answer.validators();
            if sample.answer.status != StatusCode::OK || validators.is_empty() {
                continue;
            }
            let mut headers = sample.headers.clone();
            for (name, value) in &validators {
                headers.insert(name.clone(), value.clone());
            }
            let answer = self.send(headers).await?;
            if answer.status != StatusCode::NOT_MODIFIED || answer.vary == sample.answer.vary {
                continue;
            }
            if found.is_some() {
                more += 1;
                continue;
            }
            found = Some(format!(
                "the 304 Not Modified to the request {} with {} has {}, but the 200 OK has {}",
                sample.label_any(&self.parts.headers),
                text(&validators[0]),
                vary_text(&answer.vary),
                vary_text(&sample.answer.vary),
            ));
        }
        Ok(found.map(|message| {
            let message = match more {
                0 => message,
                n => format!("{message} (and {n} more)"),
            };
            Problem::new(Kind::NotModifiedVary, None, message)
        }))
    }
}

impl Sample {
    /// The request, told apart by the field it changed.
    fn label_any(&self, given: &HeaderMap) -> String {
        match self.change.name() {
            Some(name) => self.label(name, given),
            None => "as given".to_owned(),
        }
    }
}

/// A header field as it would be written.
fn text((name, value): &(HeaderName, HeaderValue)) -> String {
    format!("{name}: {}", String::from_utf8_lossy(value.as_bytes()))
}

fn vary_text(vary: &Vary) -> String {
    match vary {
        Vary::Any => "Vary: *".to_owned(),
        Vary::Names(names) if names.is_empty() => "no Vary".to_owned(),
        Vary::Names(names) => {
            let names: Vec<&str> = names.iter().map(HeaderName::as_str).collect();
            format!("Vary: {}", names.join(", "))
        }
    }
}

/// The requests to send a third time: those whose response differs from another one, in a
/// field that both gave alike, where a cache that stored one may give it for the other, or
/// where both have the same strong `ETag`.
fn suspects(all: &[Sample], method: &Method, now: SystemTime) -> Vec<usize> {
    let storable: Vec<bool> = all.iter().map(|s| s.storable(method, now)).collect();
    let mut marked = vec![false; all.len()];
    for (i, a) in all.iter().enumerate() {
        for (j, b) in all.iter().enumerate().skip(i + 1) {
            // The field that tells them apart, if both are about one.
            let name = match (a.change.name(), b.change.name()) {
                (Some(x), Some(y)) => (x == y).then_some(x),
                (x, y) => x.or(y),
            };
            let mixed = name.is_some_and(|name| {
                !a.changed(b).is_empty()
                    && ((storable[i] && !a.answer.vary.covers(name))
                        || (storable[j] && !b.answer.vary.covers(name)))
            });
            let tagged = cache::strong_etag(&a.answer.headers).is_some_and(|tag| {
                cache::strong_etag(&b.answer.headers) == Some(tag)
                    && (a.differs(b, 1) || a.differs(b, ENCODING))
            });
            if mixed || tagged {
                marked[i] = true;
                marked[j] = true;
            }
        }
    }
    (0..all.len()).filter(|&i| marked[i]).collect()
}

/// Of these requests, those whose response differs from another one of them in a field
/// that changed between equal requests somewhere: the difference may be chance.
fn by_chance(all: &[Sample], list: &[usize]) -> Vec<usize> {
    let changing: Vec<usize> = (0..FIELDS)
        .filter(|&field| all.iter().any(|s| !s.stable[field]))
        .collect();
    list.iter()
        .copied()
        .filter(|&i| {
            list.iter()
                .any(|&j| changing.iter().any(|&field| all[i].differs(&all[j], field)))
        })
        .collect()
}

/// Two responses with different content and the same strong entity tag.
fn shared_etag(all: &[Sample], given: &HeaderMap) -> Option<Problem> {
    let mut found: Option<String> = None;
    let mut more = 0;
    for (i, a) in all.iter().enumerate() {
        let Some(tag) = cache::strong_etag(&a.answer.headers) else {
            continue;
        };
        for b in &all[i + 1..] {
            if cache::strong_etag(&b.answer.headers) != Some(tag) {
                continue;
            }
            let what = match (a.differs(b, 1), a.differs(b, ENCODING)) {
                (true, true) => "body and content-encoding",
                (true, false) => "body",
                (false, true) => "content-encoding",
                (false, false) => continue,
            };
            if found.is_some() {
                more += 1;
                continue;
            }
            found = Some(format!(
                "the responses to the request {} and to the request {} have the same strong \
                 ETag {}, but a different {what}",
                a.label_any(given),
                b.label_any(given),
                String::from_utf8_lossy(tag),
            ));
        }
    }
    found.map(|message| {
        let message = match more {
            0 => message,
            1 => format!("{message} (and 1 more pair)"),
            n => format!("{message} (and {n} more pairs)"),
        };
        Problem::new(Kind::SharedEtag, None, message)
    })
}

/// Reads a body whole, up to `limit` bytes.
async fn read<RB>(body: RB, limit: usize) -> Result<Vec<u8>, Error>
where
    RB: Body,
    RB::Error: Into<BoxError>,
{
    let mut body = pin!(body);
    let mut bytes = Vec::new();
    while let Some(frame) = poll_fn(|cx| body.as_mut().poll_frame(cx)).await {
        let frame = frame.map_err(|error| Error::Body(error.into()))?;
        let Ok(mut data) = frame.into_data() else {
            continue;
        };
        if bytes.len().saturating_add(data.remaining()) > limit {
            return Err(Error::TooLarge(limit));
        }
        while data.has_remaining() {
            let chunk = data.chunk();
            if chunk.is_empty() {
                break;
            }
            bytes.extend_from_slice(chunk);
            let n = chunk.len();
            data.advance(n);
        }
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_fields_are_where_their_names_say() {
        assert_eq!(super::field_name(super::ENCODING), "content-encoding");
        assert_eq!(
            super::field_name(super::FIELDS - 1),
            "access-control-allow-credentials"
        );
    }
}
