//! A service made of a few choices, and what an independent cache does with it.
//!
//! The cache is `http-cache-semantics`, which follows RFC 7234 and RFC 9111. It decides,
//! for a response stored for one request, whether it gives it to another request: fresh,
//! or after asking the service and getting `304 Not Modified`. Where RFC 9111 §4.2.2 lets a
//! cache give a lifetime of its own to a response with no explicit one, and that cache gives
//! none without `Last-Modified`, the oracle says so apart.

#![allow(dead_code)]

use std::collections::BTreeSet;
use std::convert::Infallible;
use std::time::SystemTime;

use bytes::Bytes;
use http::{HeaderMap, HeaderValue, Method, Request, Response, StatusCode, header};
use http_body_util::Full;
use http_cache_semantics::{AfterResponse, BeforeRequest, CacheOptions, CachePolicy};

/// The request fields the model may choose its response by.
pub const PICKED: [&str; 3] = ["accept-language", "accept-encoding", "origin"];

/// The values tried for each of them.
pub const VALUES: [&[&str]; 3] = [&["en", "es"], &["gzip"], &["https://a.example"]];

pub const CACHE_CONTROL: [Option<&str>; 11] = [
    None,
    Some("max-age=60"),
    Some("max-age=0"),
    Some("no-cache"),
    Some("no-store"),
    Some("private, max-age=60"),
    Some("public"),
    Some("s-maxage=60, max-age=0"),
    Some("max-age=60, no-cache"),
    Some("private"),
    Some("max-age=soon"),
];

pub const VARY: [&str; 7] = [
    "accept-language",
    "Accept-Encoding",
    "origin",
    "accept-language, accept-encoding",
    "ACCEPT-LANGUAGE , Origin",
    "*",
    "user-agent",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Etag {
    None,
    /// A strong tag for each response.
    Own,
    /// The same strong tag for all.
    Same,
    /// A weak tag for each response.
    WeakOwn,
    /// The same weak tag for all.
    WeakSame,
}

pub const ETAGS: [Etag; 5] = [
    Etag::None,
    Etag::Own,
    Etag::Same,
    Etag::WeakOwn,
    Etag::WeakSame,
];

pub const LAST_MODIFIED: &str = "Wed, 21 Oct 2015 07:28:00 GMT";

/// A service: what its response depends on, and what it says about it.
#[derive(Clone, Debug)]
#[allow(clippy::struct_excessive_bools)]
pub struct Model {
    /// Which of [`PICKED`] the body depends on.
    pub picks: [bool; 3],
    /// The page for no language, for `en` and for `es`, when it picks one: two of them may
    /// be the same.
    pub pages: [u8; 3],
    /// Which of those three responses have no `Vary` at all, as when a server sets it in
    /// some branches only.
    pub unvaried: [bool; 3],
    /// The `Content-Language` is the language asked for, when it picks one.
    pub language: bool,
    /// The lines of `Vary`, from [`VARY`].
    pub vary: Vec<&'static str>,
    /// `Vary` names a field only when the request has it, as some servers do.
    pub vary_when_present: bool,
    pub cache_control: Option<&'static str>,
    pub status: u16,
    pub etag: Etag,
    pub last_modified: bool,
    /// Answers `304 Not Modified` when a validator matches.
    pub conditional: bool,
    /// Its `304` has the `Vary` of the `200`.
    pub vary_in_304: bool,
}

/// Which of no language, `en` and `es` a request asks for.
fn language(request: &HeaderMap) -> usize {
    match request.get("accept-language").map(HeaderValue::as_bytes) {
        None => 0,
        Some(b"en") => 1,
        Some(_) => 2,
    }
}

impl Model {
    /// What the response is made of: its page, and one value, or `-`, for each other field
    /// it picks by.
    fn key(&self, request: &HeaderMap) -> String {
        let mut key = String::from("content");
        for (i, name) in PICKED.iter().enumerate() {
            if self.picks[i] {
                key.push('|');
                if i == 0 {
                    key.push_str("page ");
                    key.push(char::from(b'0' + self.pages[language(request)]));
                } else {
                    key.push_str(request.get(*name).map_or("-", |v| v.to_str().unwrap()));
                }
            }
        }
        key
    }

    fn etag(&self, key: &str) -> Option<String> {
        let own = format!(
            "\"{:x}\"",
            key.bytes()
                .fold(7_u64, |h, b| h.wrapping_mul(31).wrapping_add(u64::from(b)))
        );
        match self.etag {
            Etag::None => None,
            Etag::Own => Some(own),
            Etag::Same => Some("\"same\"".to_owned()),
            Etag::WeakOwn => Some(format!("W/{own}")),
            Etag::WeakSame => Some("W/\"same\"".to_owned()),
        }
    }

    fn vary_lines(&self, request: &HeaderMap) -> Vec<String> {
        let mut lines = Vec::new();
        if self.unvaried[language(request)] {
            return lines;
        }
        for line in &self.vary {
            let kept: Vec<&str> = line
                .split(',')
                .map(str::trim)
                .filter(|name| {
                    !self.vary_when_present
                        || *name == "*"
                        || request.contains_key(name.to_ascii_lowercase().as_str())
                })
                .collect();
            if !kept.is_empty() {
                lines.push(kept.join(", "));
            }
        }
        lines
    }

    /// The response to a request with these fields.
    pub fn respond(&self, request: &HeaderMap) -> Response<Full<Bytes>> {
        let key = self.key(request);
        let etag = self.etag(&key);
        let not_modified = self.conditional
            && match (request.get(header::IF_NONE_MATCH), &etag) {
                // Weak comparison (RFC 9110 §13.1.2).
                (Some(asked), Some(tag)) => asked.to_str().unwrap().split(',').any(|asked| {
                    asked.trim().trim_start_matches("W/") == tag.trim_start_matches("W/")
                }),
                (Some(_), None) => false,
                (None, _) => self.last_modified && request.contains_key(header::IF_MODIFIED_SINCE),
            };
        let mut response = Response::builder();
        if not_modified {
            response = response.status(StatusCode::NOT_MODIFIED);
        } else {
            response = response.status(self.status);
            if self.language && self.picks[0] {
                let language = request
                    .get("accept-language")
                    .map_or("en", |v| v.to_str().unwrap());
                response = response.header(header::CONTENT_LANGUAGE, language);
            }
        }
        if let Some(cache_control) = self.cache_control {
            response = response.header(header::CACHE_CONTROL, cache_control);
        }
        if !not_modified || self.vary_in_304 {
            for line in self.vary_lines(request) {
                response = response.header(header::VARY, line);
            }
        }
        if let Some(tag) = &etag {
            response = response.header(header::ETAG, tag);
        }
        if self.last_modified && (!not_modified || etag.is_none()) {
            response = response.header(header::LAST_MODIFIED, LAST_MODIFIED);
        }
        let body = if not_modified {
            Bytes::new()
        } else {
            Bytes::from(key)
        };
        response.body(Full::new(body)).unwrap()
    }

    /// The model as a service.
    pub fn service(
        &self,
    ) -> impl tower::Service<Request<()>, Response = Response<Full<Bytes>>, Error = Infallible> + use<>
    {
        let model = self.clone();
        tower::service_fn(move |request: Request<()>| {
            let response = model.respond(request.headers());
            async move { Ok::<_, Infallible>(response) }
        })
    }
}

fn request(headers: &HeaderMap) -> http::request::Parts {
    let mut request = Request::get("/").body(()).unwrap().into_parts().0;
    request.headers = headers.clone();
    request
}

fn response(response: &Response<Full<Bytes>>) -> http::response::Parts {
    let mut parts = Response::new(()).into_parts().0;
    parts.status = response.status();
    parts.headers = response.headers().clone();
    parts
}

/// Whether two responses differ in what a client sees.
fn differ(model: &Model, a: &HeaderMap, b: &HeaderMap) -> bool {
    let (x, y) = (model.respond(a), model.respond(b));
    model.key(a) != model.key(b)
        || x.status() != y.status()
        || x.headers().get(header::CONTENT_LANGUAGE) != y.headers().get(header::CONTENT_LANGUAGE)
}

/// Whether some cache that stored the response to `stored` gives it to `asking`:
/// `Some(false)` without asking the service, `Some(true)` only after asking it.
pub fn mixes(
    model: &Model,
    stored: &HeaderMap,
    asking: &HeaderMap,
    now: SystemTime,
) -> Option<bool> {
    let mut after_asking = false;
    let first = model.respond(stored);
    let cache_control = model.cache_control.unwrap_or("");
    let has = |directive: &str| cache_control.split(',').any(|d| d.trim() == directive);
    let explicit = cache_control.contains("max-age") || cache_control.contains("s-maxage");
    for shared in [true, false] {
        let options = CacheOptions {
            shared,
            ..CacheOptions::default()
        };
        let policy = CachePolicy::new_options(&request(stored), &response(&first), now, options);
        if policy.is_storable() {
            match policy.before_request(&request(asking), now) {
                BeforeRequest::Fresh(_) => return Some(false),
                BeforeRequest::Stale {
                    request: asked,
                    matches: true,
                } => {
                    let answer = response(&model.respond(&asked.headers));
                    let after = policy.after_response(&asked, &answer, now);
                    if let AfterResponse::NotModified(..) = after {
                        after_asking = true;
                    }
                }
                BeforeRequest::Stale { .. } => {}
            }
        }
        // Where the oracle follows RFC 7234 and RFC 9111 says more: a private cache may
        // store a response because it is `private` (RFC 9111 §3), and a cache may give a
        // response with no explicit lifetime one of its own (RFC 9111 §4.2.2), which the
        // oracle does only from Last-Modified.
        let storable = policy.is_storable() || (!shared && has("private") && !has("no-store"));
        if storable && !explicit && !has("no-cache") && vary_matches(&first, stored, asking) {
            return Some(false);
        }
    }
    after_asking.then_some(true)
}

/// Whether the request `asking` matches the `Vary` of the response to `stored`.
fn vary_matches(first: &Response<Full<Bytes>>, stored: &HeaderMap, asking: &HeaderMap) -> bool {
    for line in first.headers().get_all(header::VARY) {
        for name in line.to_str().unwrap().split(',') {
            let name = name.trim().to_ascii_lowercase();
            if name == "*" || stored.get(name.as_str()) != asking.get(name.as_str()) {
                return false;
            }
        }
    }
    true
}

/// A field whose change makes some cache give a response to the wrong request.
#[derive(Debug)]
pub struct Wrong {
    pub field: &'static str,
    /// Only after asking the service.
    pub asking: bool,
    /// One of the two requests is the one as given.
    pub given: bool,
}

/// Each way in which a field makes some cache give a response to the wrong request, for any
/// two of the requests that the check sends for it: the one as given, and the same with
/// each of the values tried, or without the field.
pub fn wrongs(model: &Model, base: &HeaderMap) -> Vec<Wrong> {
    let now = SystemTime::now();
    let mut wrong = Vec::new();
    for (i, name) in PICKED.iter().enumerate() {
        let current = base.get(*name);
        let mut requests = vec![base.clone()];
        if current.is_some() {
            let mut without = base.clone();
            without.remove(*name);
            requests.push(without);
        }
        for value in VALUES[i] {
            let value = HeaderValue::from_static(value);
            if Some(&value) != current {
                let mut with = base.clone();
                with.insert(*name, value);
                requests.push(with);
            }
        }
        for (a, stored) in requests.iter().enumerate() {
            for (b, asking) in requests.iter().enumerate() {
                if a != b
                    && differ(model, stored, asking)
                    && let Some(after) = mixes(model, stored, asking, now)
                {
                    wrong.push(Wrong {
                        field: name,
                        asking: after,
                        given: a == 0 || b == 0,
                    });
                }
            }
        }
    }
    wrong
}

/// The fields whose change makes some cache give a response to the wrong request.
pub fn oracle(model: &Model, base: &HeaderMap) -> BTreeSet<String> {
    wrongs(model, base)
        .into_iter()
        .map(|w| w.field.to_owned())
        .collect()
}

/// The check, with the same fields and values as the oracle.
pub fn check() -> varycheck::Check {
    let mut check = varycheck::Check::empty();
    for (i, name) in PICKED.iter().enumerate() {
        check = check.try_header(*name, VALUES[i].iter().copied());
    }
    check
}

pub fn get() -> Request<()> {
    Request::builder()
        .method(Method::GET)
        .uri("/")
        .body(())
        .unwrap()
}

pub fn block_on<F: Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
        .block_on(future)
}

/// A service made of a function from the request to the response.
pub fn serve<F>(
    respond: F,
) -> impl tower::Service<Request<()>, Response = Response<Full<Bytes>>, Error = Infallible>
where
    F: Fn(&Request<()>) -> Response<Full<Bytes>>,
{
    tower::service_fn(move |request: Request<()>| {
        let response = respond(&request);
        async move { Ok::<_, Infallible>(response) }
    })
}

/// A response with these header fields and this body.
pub fn answer(status: u16, fields: &[(&str, &str)], body: &str) -> Response<Full<Bytes>> {
    let mut response = Response::builder().status(status);
    for (name, value) in fields {
        response = response.header(*name, *value);
    }
    response
        .body(Full::new(Bytes::from(body.to_owned())))
        .unwrap()
}

/// Whether the request asks for Spanish.
pub fn spanish(request: &Request<()>) -> bool {
    request
        .headers()
        .get(header::ACCEPT_LANGUAGE)
        .is_some_and(|value| value.as_bytes().starts_with(b"es"))
}

/// The check of `accept-language` with `es` alone.
pub fn languages() -> varycheck::Check {
    varycheck::Check::empty().try_header("accept-language", ["es"])
}
