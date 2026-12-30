//! What makes the check stop, and how it says so.

mod common;

use std::convert::Infallible;
use std::error::Error as _;
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};

use bytes::Bytes;
use common::{answer, block_on, get, serve};
use http::{Request, Response};
use http_body::{Body, Frame};
use varycheck::{Check, Error};

fn same()
-> impl tower::Service<Request<()>, Response = Response<http_body_util::Full<Bytes>>, Error = Infallible>
{
    serve(|_| answer(200, &[], "hello"))
}

#[test]
fn a_wrong_field_to_try_is_an_error() {
    let cases = [
        (
            Check::new().try_header("bad name", ["x"]),
            "a field to try has a wrong name: invalid HTTP header name",
        ),
        (
            Check::new().try_header("x-mode", ["a\nb"]),
            "a value to try for x-mode is wrong: failed to parse header value",
        ),
        (
            Check::new().try_header("Authorization", ["Bearer a"]),
            "authorization is not tried: it needs no Vary, as no cache gives a response to it \
             to another user (RFC 9110 §12.5.5)",
        ),
        (
            Check::new().try_header("Range", ["bytes=0-1"]),
            "range is not tried: it needs no Vary, as a cache answers ranges and conditions \
             from the response it stored (RFC 9111 §3.3, §3.4, §4.3.2)",
        ),
        (
            Check::new().try_header("if-none-match", ["\"a\""]),
            "if-none-match is not tried: it needs no Vary, as a cache answers ranges and \
             conditions from the response it stored (RFC 9111 §3.3, §3.4, §4.3.2)",
        ),
        // The first error is the one kept.
        (
            Check::new()
                .try_header("bad name", ["x"])
                .try_header("authorization", ["a"]),
            "a field to try has a wrong name: invalid HTTP header name",
        ),
    ];
    for (check, message) in cases {
        let error = block_on(check.run(same(), get())).unwrap_err();
        assert!(matches!(error, Error::Field(_)));
        assert_eq!(error.to_string(), message);
    }
}

#[test]
fn only_get_and_head_are_checked() {
    let error = block_on(varycheck::check(
        same(),
        Request::post("/").body(()).unwrap(),
    ))
    .unwrap_err();
    assert!(matches!(error, Error::Method(_)));
    assert_eq!(error.to_string(), "only GET and HEAD are checked, not POST");
}

#[test]
fn a_body_longer_than_the_limit_is_an_error() {
    let error = block_on(Check::empty().limit(4).run(same(), get())).unwrap_err();
    assert_eq!(error.to_string(), "a response body is longer than 4 bytes");
    assert!(block_on(Check::empty().limit(5).run(same(), get())).is_ok());
}

/// Fails when polled for readiness, or when called.
struct Failing {
    ready: bool,
}

impl tower::Service<Request<()>> for Failing {
    type Response = Response<http_body_util::Full<Bytes>>;
    type Error = io::Error;
    type Future = std::future::Ready<Result<Self::Response, io::Error>>;

    fn poll_ready(&mut self, _: &mut Context<'_>) -> Poll<Result<(), io::Error>> {
        Poll::Ready(if self.ready {
            Ok(())
        } else {
            Err(io::Error::other("not ready"))
        })
    }

    fn call(&mut self, _: Request<()>) -> Self::Future {
        std::future::ready(Err(io::Error::other("refused")))
    }
}

#[test]
fn a_service_that_fails_is_an_error() {
    for (ready, message) in [(false, "not ready"), (true, "refused")] {
        let error = block_on(varycheck::check(Failing { ready }, get())).unwrap_err();
        assert!(matches!(error, Error::Service(_)));
        assert_eq!(error.to_string(), format!("the service failed: {message}"));
        assert_eq!(error.source().unwrap().to_string(), message);
    }
}

/// Gives one chunk, then fails.
struct Broken {
    given: bool,
}

impl Body for Broken {
    type Data = Bytes;
    type Error = io::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, io::Error>>> {
        if self.given {
            return Poll::Ready(Some(Err(io::Error::other("cut"))));
        }
        self.given = true;
        Poll::Ready(Some(Ok(Frame::data(Bytes::from_static(b"part")))))
    }
}

#[test]
fn a_body_that_fails_is_an_error() {
    let service = tower::service_fn(|_: Request<()>| async {
        Ok::<_, Infallible>(Response::new(Broken { given: false }))
    });
    let error = block_on(varycheck::check(service, get())).unwrap_err();
    assert!(matches!(error, Error::Body(_)));
    assert_eq!(error.to_string(), "the body of a response failed: cut");
    assert_eq!(error.source().unwrap().to_string(), "cut");
}

/// Says it has bytes, but gives none of them.
struct Empty;

impl bytes::Buf for Empty {
    fn remaining(&self) -> usize {
        3
    }

    fn chunk(&self) -> &[u8] {
        &[]
    }

    fn advance(&mut self, _: usize) {}
}

/// Gives one data frame of [`Empty`].
struct Hollow {
    given: bool,
}

impl Body for Hollow {
    type Data = Empty;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Empty>, Infallible>>> {
        if self.given {
            return Poll::Ready(None);
        }
        self.given = true;
        Poll::Ready(Some(Ok(Frame::data(Empty))))
    }
}

#[test]
fn data_that_says_it_has_bytes_but_gives_none_does_not_hang() {
    let service = tower::service_fn(|_: Request<()>| async {
        Ok::<_, Infallible>(Response::new(Hollow { given: false }))
    });
    let report = block_on(Check::empty().run(service, get())).unwrap();
    assert!(report.is_ok());
}
