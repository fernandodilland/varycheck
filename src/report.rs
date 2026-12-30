//! What a check found, and why it could not run.

use std::error::Error as StdError;
use std::fmt;

use http::{HeaderName, Method};

/// An error from the service or from a body, boxed.
pub type BoxError = Box<dyn StdError + Send + Sync>;

/// The kind of a [`Problem`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Kind {
    /// The response changes with a request field that `Vary` does not name, and a cache
    /// may give one response to the request of the other: without asking the server, or
    /// after asking it and getting `304 Not Modified` (RFC 9110 §12.5.5, RFC 9111 §4.1).
    MissingVary,
    /// Two responses with different content have the same strong `ETag`, which RFC 9110
    /// §8.8.1 asks to be unique across all the representations of a resource. A cache that
    /// revalidates one of them can be told that the other is still good.
    SharedEtag,
    /// A `304 Not Modified` does not carry the `Vary` of the `200 OK` to the same request,
    /// which RFC 9110 §15.4.5 requires.
    NotModifiedVary,
}

/// One problem found, with the request field it is about, if any.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    kind: Kind,
    field: Option<HeaderName>,
    message: String,
}

impl Problem {
    pub(crate) fn new(kind: Kind, field: Option<HeaderName>, message: String) -> Self {
        Self {
            kind,
            field,
            message,
        }
    }

    /// What kind of problem it is.
    #[must_use]
    pub fn kind(&self) -> Kind {
        self.kind
    }

    /// The request field that changed the response, for [`Kind::MissingVary`].
    #[must_use]
    pub fn field(&self) -> Option<&HeaderName> {
        self.field.as_ref()
    }
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

/// What [`Check::run`](crate::Check::run) found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub(crate) target: String,
    pub(crate) problems: Vec<Problem>,
    pub(crate) unstable: Vec<&'static str>,
    pub(crate) storable: bool,
    pub(crate) requests: usize,
}

impl Report {
    /// The problems found, most important first.
    #[must_use]
    pub fn problems(&self) -> &[Problem] {
        &self.problems
    }

    /// Whether no problem was found.
    #[must_use]
    pub fn is_ok(&self) -> bool {
        self.problems.is_empty()
    }

    /// The parts of the response that changed between two equal requests, such as a body
    /// with the time in it: they were not compared.
    #[must_use]
    pub fn unstable(&self) -> &[&'static str] {
        &self.unstable
    }

    /// Whether some cache could store one of the responses. If none could, no cache can give
    /// one to the wrong request, and the check finds nothing.
    #[must_use]
    pub fn storable(&self) -> bool {
        self.storable
    }

    /// How many requests the check sent.
    #[must_use]
    pub fn requests(&self) -> usize {
        self.requests
    }

    /// Panics with the whole report if a problem was found.
    ///
    /// # Panics
    ///
    /// If [`is_ok`](Self::is_ok) is false.
    #[track_caller]
    pub fn assert_ok(&self) {
        assert!(self.is_ok(), "{self}");
    }
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.problems.len() {
            0 => write!(f, "{}: no problems", self.target)?,
            1 => write!(f, "{}: 1 problem", self.target)?,
            n => write!(f, "{}: {n} problems", self.target)?,
        }
        write!(f, " ({} requests)", self.requests)?;
        for problem in &self.problems {
            write!(f, "\n- {problem}")?;
        }
        if !self.storable {
            f.write_str(
                "\nnote: no cache may store these responses, so none can be given to the \
                 wrong request",
            )?;
        }
        if !self.unstable.is_empty() {
            write!(
                f,
                "\nnote: not compared, as they changed between equal requests: {}",
                self.unstable.join(", ")
            )?;
        }
        Ok(())
    }
}

/// Why a check could not run.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// A field to try is not a valid header name or value, or is `Authorization`, which
    /// needs no `Vary` (RFC 9110 §12.5.5).
    Field(String),
    /// The request is not a `GET` or a `HEAD`, the only methods that are checked.
    Method(Method),
    /// The service returned an error.
    Service(BoxError),
    /// The body of a response failed.
    Body(BoxError),
    /// The body of a response was longer than the limit, in bytes.
    TooLarge(usize),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Field(message) => f.write_str(message),
            Self::Method(method) => write!(f, "only GET and HEAD are checked, not {method}"),
            Self::Service(error) => write!(f, "the service failed: {error}"),
            Self::Body(error) => write!(f, "the body of a response failed: {error}"),
            Self::TooLarge(limit) => write!(f, "a response body is longer than {limit} bytes"),
        }
    }
}

impl StdError for Error {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Service(error) | Self::Body(error) => Some(&**error),
            _ => None,
        }
    }
}
