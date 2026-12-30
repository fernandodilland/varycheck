//! What a cache may do with a response, read from its header fields (RFC 9111).

use std::time::SystemTime;

use http::{HeaderMap, HeaderName, Method, StatusCode, header};

/// The two kinds of cache of RFC 9111, shared (a proxy, a CDN) and private (a browser), and
/// a CDN that reads `CDN-Cache-Control` (RFC 9213).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Cache {
    /// A shared cache that reads only `Cache-Control` and `Expires`.
    Shared,
    /// A shared cache that reads `CDN-Cache-Control` in their place, when it is there and
    /// valid (RFC 9213 §2.2, §3).
    Cdn,
    Private,
}

/// Every kind of cache, in the order the reports name them.
pub(crate) const CACHES: [Cache; 3] = [Cache::Shared, Cache::Cdn, Cache::Private];

/// How a cache may give a stored response to a later request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Reuse {
    /// It may not store it (RFC 9111 §3).
    Never,
    /// Only after asking the server and getting `304 Not Modified` (RFC 9111 §4.3).
    Asking,
    /// Without asking, for as long as the directive says: its lifetime, or the time that
    /// `stale-while-revalidate` gives after it.
    Explicit(String),
    /// Without asking, for a lifetime of its own (RFC 9111 §4.2.2).
    Heuristic,
}

/// The status codes that RFC 9110 §15 defines as heuristically cacheable.
const HEURISTIC: [u16; 12] = [200, 203, 204, 206, 300, 301, 308, 404, 405, 410, 414, 501];

/// The directives of `Cache-Control`, in order, with their arguments unquoted, or those of
/// `CDN-Cache-Control`.
struct Directives {
    found: Vec<(String, Option<String>)>,
    targeted: bool,
}

impl Directives {
    fn read(headers: &HeaderMap) -> Self {
        let mut found = Vec::new();
        for value in headers.get_all(header::CACHE_CONTROL) {
            let Ok(text) = value.to_str() else { continue };
            for item in split(text) {
                let (name, argument) = match item.split_once('=') {
                    Some((name, argument)) => {
                        let argument = argument
                            .strip_prefix('"')
                            .and_then(|a| a.strip_suffix('"'))
                            .unwrap_or(argument);
                        (name, Some(argument.to_owned()))
                    }
                    None => (item, None),
                };
                found.push((name.to_ascii_lowercase(), argument));
            }
        }
        Self {
            found,
            targeted: false,
        }
    }

    /// `CDN-Cache-Control`, a Dictionary (RFC 9213 §2.1, RFC 8941 §3.2): `None` when it is
    /// missing, empty or not valid, as a cache then reads `Cache-Control` (§2.2). A String
    /// keeps its quotes, so that it is never taken for a number; a false Boolean is no
    /// directive; parameters are ignored.
    fn targeted(headers: &HeaderMap) -> Option<Self> {
        let mut lines = Vec::new();
        for value in headers.get_all(&CDN_CACHE_CONTROL) {
            lines.push(value.to_str().ok()?);
        }
        let mut found: Vec<(String, Option<String>)> = Vec::new();
        // Empty, it has one empty member, which is not valid.
        for item in split(&lines.join(", ")) {
            let (key, value) = member(item)?;
            // The last one of a key is the one kept (RFC 8941 §4.2.2).
            found.retain(|(k, _)| *k != key);
            match value {
                Some("?0") => {}
                Some("?1") | None => found.push((key.to_owned(), None)),
                Some(value) => found.push((key.to_owned(), Some(value.to_owned()))),
            }
        }
        Some(Self {
            found,
            targeted: true,
        })
    }

    /// The first occurrence of a directive (RFC 9111 §4.2.1), with its argument.
    fn get(&self, name: &str) -> Option<&(String, Option<String>)> {
        self.found.iter().find(|(n, _)| n == name)
    }

    fn has(&self, name: &str) -> bool {
        self.get(name).is_some()
    }

    /// Whether a directive is there without an argument: only that form of `no-cache` asks
    /// for every reuse, and only that form of `private` keeps a response out of a shared
    /// cache (RFC 9111 §5.2.2.4, §5.2.2.7).
    fn unqualified(&self, name: &str) -> bool {
        self.get(name)
            .is_some_and(|(_, argument)| argument.is_none())
    }

    /// A directive in seconds: `Some(0)` when its argument is not a number, which caches
    /// are encouraged to take as stale (RFC 9111 §4.2.1).
    fn seconds(&self, name: &str) -> Option<u64> {
        let (_, argument) = self.get(name)?;
        Some(argument.as_deref().and_then(delta).unwrap_or(0))
    }

    /// A directive as the response wrote it, to say where a lifetime comes from.
    fn text(&self, name: &str) -> String {
        let argument = self
            .get(name)
            .and_then(|(_, argument)| argument.as_deref())
            .unwrap_or_default();
        if self.targeted {
            format!("CDN-Cache-Control: {name}={argument}")
        } else {
            format!("{name}={argument}")
        }
    }
}

static CDN_CACHE_CONTROL: HeaderName = HeaderName::from_static("cdn-cache-control");

/// A number of seconds (RFC 9111 §1.2.2): `None` if it is not one; the largest one there is
/// when it is larger, as the RFC asks.
fn delta(text: &str) -> Option<u64> {
    (!text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()))
        .then(|| text.parse().unwrap_or(u64::MAX))
}

/// A member of a Dictionary (RFC 8941 §3.2): its key, and its value unless it has none.
fn member(text: &str) -> Option<(&str, Option<&str>)> {
    let end = text.find(['=', ';']).unwrap_or(text.len());
    let (key, rest) = text.split_at(end);
    if !is_key(key) {
        return None;
    }
    let (value, rest) = match rest.strip_prefix('=') {
        Some(rest) => {
            let (value, rest) = value(rest)?;
            (Some(value), rest)
        }
        None => (None, rest),
    };
    parameters(rest)?.is_empty().then_some((key, value))
}

/// A key (RFC 8941 §3.1.2).
fn is_key(text: &str) -> bool {
    let mut bytes = text.bytes();
    bytes
        .next()
        .is_some_and(|b| b.is_ascii_lowercase() || b == b'*')
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_-.*".contains(&b))
}

/// An item or an inner list at the start of `text` (RFC 8941 §3.1.1), and what follows it.
fn value(text: &str) -> Option<(&str, &str)> {
    let Some(mut rest) = text.strip_prefix('(') else {
        return bare_item(text);
    };
    loop {
        rest = rest.trim_start_matches(' ');
        if let Some(after) = rest.strip_prefix(')') {
            return Some(text.split_at(text.len() - after.len()));
        }
        rest = parameters(bare_item(rest)?.1)?;
        if !(rest.starts_with(' ') || rest.starts_with(')')) {
            return None;
        }
    }
}

/// The parameters at the start of `text` (RFC 8941 §3.1.2), skipped.
fn parameters(mut text: &str) -> Option<&str> {
    while let Some(rest) = text.strip_prefix(';') {
        let rest = rest.trim_start_matches(' ');
        let end = rest.find(['=', ';', ' ', ')']).unwrap_or(rest.len());
        let (key, rest) = rest.split_at(end);
        if !is_key(key) {
            return None;
        }
        text = match rest.strip_prefix('=') {
            Some(rest) => bare_item(rest)?.1,
            None => rest,
        };
    }
    Some(text)
}

/// A bare item at the start of `text` (RFC 8941 §3.3), and what follows it.
fn bare_item(text: &str) -> Option<(&str, &str)> {
    let bytes = text.as_bytes();
    let end = match *bytes.first()? {
        b'"' => {
            let mut i = 1;
            loop {
                match *bytes.get(i)? {
                    b'\\' if matches!(bytes.get(i + 1), Some(b'"' | b'\\')) => i += 2,
                    b'"' => break i + 1,
                    b'\\' => return None,
                    0x20..=0x7e => i += 1,
                    _ => return None,
                }
            }
        }
        b'?' => match bytes.get(1)? {
            b'0' | b'1' => 2,
            _ => return None,
        },
        b':' => {
            // Base64 (RFC 4648), whose padding may be left out (RFC 8941 §4.2.7); one
            // character alone is not a byte.
            let inside = text[1..].find(':')?;
            let code = &text[1..=inside];
            let data = code.trim_end_matches('=');
            let padding = code.len() - data.len();
            let base64 = |b: u8| b.is_ascii_alphanumeric() || b == b'+' || b == b'/';
            if !data.bytes().all(base64)
                || data.len() % 4 == 1
                || padding > 2
                || (padding > 0 && !code.len().is_multiple_of(4))
            {
                return None;
            }
            inside + 2
        }
        b'-' | b'0'..=b'9' => {
            let sign = usize::from(bytes[0] == b'-');
            let digits = |from: usize| {
                bytes[from..]
                    .iter()
                    .take_while(|b| b.is_ascii_digit())
                    .count()
            };
            let whole = digits(sign);
            if bytes.get(sign + whole) == Some(&b'.') {
                let fraction = digits(sign + whole + 1);
                if !(1..=12).contains(&whole) || !(1..=3).contains(&fraction) {
                    return None;
                }
                sign + whole + 1 + fraction
            } else if (1..=15).contains(&whole) {
                sign + whole
            } else {
                return None;
            }
        }
        b'*' | b'a'..=b'z' | b'A'..=b'Z' => bytes
            .iter()
            .take_while(|&&b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~:/".contains(&b))
            .count(),
        _ => return None,
    };
    Some(text.split_at(end))
}

/// The items of a list field, split at commas outside quoted strings.
fn split(text: &str) -> Vec<&str> {
    let mut items = Vec::new();
    let (mut start, mut quoted, mut escaped) = (0, false, false);
    for (i, c) in text.char_indices() {
        match c {
            _ if escaped => escaped = false,
            '\\' if quoted => escaped = true,
            '"' => quoted = !quoted,
            ',' if !quoted => {
                items.push(text[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
    }
    items.push(text[start..].trim());
    items
}

fn date(headers: &HeaderMap, name: &HeaderName) -> Option<SystemTime> {
    let text = headers.get(name)?.to_str().ok()?;
    httpdate::parse_http_date(text.trim()).ok()
}

/// How a cache of this kind may reuse a response to a request.
pub(crate) fn reuse(
    method: &Method,
    request: &HeaderMap,
    status: StatusCode,
    response: &HeaderMap,
    cache: Cache,
    now: SystemTime,
) -> Reuse {
    let shared = cache != Cache::Private;
    // A 304 only updates a stored response (RFC 9111 §4.3.4).
    if !(method == Method::GET || method == Method::HEAD)
        || status.is_informational()
        || status == StatusCode::NOT_MODIFIED
    {
        return Reuse::Never;
    }
    let targeted = (cache == Cache::Cdn)
        .then(|| Directives::targeted(response))
        .flatten();
    let d = targeted.unwrap_or_else(|| Directives::read(response));
    // A cache that knows what the status code asks of it may store the response in spite of
    // no-store, and only such a cache may store it (RFC 9111 §3, §5.2.2.3).
    let understood = d.has("must-understand");
    if (understood && !defined(status))
        || (d.has("no-store") && !understood)
        || (shared && d.unqualified("private"))
    {
        return Reuse::Never;
    }
    if shared
        && request.contains_key(header::AUTHORIZATION)
        && !(d.has("public") || d.has("s-maxage") || d.has("must-revalidate"))
    {
        return Reuse::Never;
    }
    // A cache that reads CDN-Cache-Control ignores Expires (RFC 9213 §2.2).
    let expires = response
        .get(header::EXPIRES)
        .filter(|_| !d.targeted)
        .map(|_| {
            // An Expires that cannot be read is in the past (RFC 9111 §5.3).
            let sent = date(response, &header::DATE).unwrap_or(now);
            date(response, &header::EXPIRES)
                .and_then(|expires| expires.duration_since(sent).ok())
                .map_or(0, |left| left.as_secs())
        });
    let s_maxage = d.seconds("s-maxage").filter(|_| shared);
    let explicit = s_maxage
        .map(|s| (s, d.text("s-maxage")))
        .or_else(|| d.seconds("max-age").map(|s| (s, d.text("max-age"))))
        .or_else(|| expires.map(|s| (s, format!("Expires, {s} s after Date"))));
    let storable = explicit.is_some()
        || d.has("public")
        || (!shared && d.has("private"))
        || HEURISTIC.contains(&status.as_u16());
    if !storable {
        return Reuse::Never;
    }
    if d.unqualified("no-cache") {
        return Reuse::Asking;
    }
    let age = response
        .get(header::AGE)
        .and_then(|age| delta(age.to_str().ok()?.trim()))
        .unwrap_or(0);
    match explicit {
        Some((lifetime, _)) if lifetime <= age => stale(&d, shared, lifetime, age),
        Some((_, directive)) => Reuse::Explicit(directive),
        None => Reuse::Heuristic,
    }
}

/// A stale response: given without asking only while `stale-while-revalidate` allows it
/// (RFC 5861 §3), and if no directive forbids it (RFC 9111 §4.2.4).
fn stale(d: &Directives, shared: bool, lifetime: u64, age: u64) -> Reuse {
    let forbidden =
        d.has("must-revalidate") || (shared && (d.has("proxy-revalidate") || d.has("s-maxage")));
    match d.seconds("stale-while-revalidate") {
        Some(window) if !forbidden && age < lifetime.saturating_add(window) => {
            Reuse::Explicit(d.text("stale-while-revalidate"))
        }
        _ => Reuse::Asking,
    }
}

/// Whether RFC 9110 §15 defines the status code, so that a cache knows what it asks of it.
fn defined(status: StatusCode) -> bool {
    matches!(
        status.as_u16(),
        200..=206 | 300..=305 | 307 | 308 | 400..=417 | 421 | 422 | 426 | 500..=505
    )
}

/// The request fields that a response names in `Vary`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Vary {
    /// `*`: no later request matches it (RFC 9111 §4.1).
    Any,
    /// The names, in lowercase, sorted.
    Names(Vec<HeaderName>),
}

impl Vary {
    pub(crate) fn read(headers: &HeaderMap) -> Self {
        let mut names = Vec::new();
        for value in headers.get_all(header::VARY) {
            let Ok(text) = value.to_str() else { continue };
            for item in split(text) {
                if item == "*" {
                    return Self::Any;
                }
                if let Ok(name) = HeaderName::from_bytes(item.as_bytes()) {
                    names.push(name);
                }
            }
        }
        names.sort_by(|a, b| a.as_str().cmp(b.as_str()));
        names.dedup();
        Self::Names(names)
    }

    pub(crate) fn covers(&self, name: &HeaderName) -> bool {
        match self {
            Self::Any => true,
            Self::Names(names) => names.contains(name),
        }
    }
}

/// The first entity tag of a response, if it is strong.
pub(crate) fn strong_etag(headers: &HeaderMap) -> Option<&[u8]> {
    let tag = headers.get(header::ETAG)?.as_bytes();
    (!tag.starts_with(b"W/")).then_some(tag)
}
