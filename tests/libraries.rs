//! The services of tower-http, before and after the fix that added `Vary` to `ServeDir`.

mod common;

use std::convert::Infallible;

use bytes::Bytes;
use common::{answer, block_on, get};
use http::{Request, Response};
use http_body_util::Full;
use tower::{Layer, ServiceExt, service_fn};
use varycheck::{Check, Kind, Report};

const STATIC: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/static");

fn kinds(report: &Report) -> Vec<Kind> {
    report
        .problems()
        .iter()
        .map(varycheck::Problem::kind)
        .collect()
}

fn app_js() -> Request<()> {
    Request::get("/app.js").body(()).unwrap()
}

#[test]
fn serve_dir_of_tower_http_0_6_does_not_name_accept_encoding() {
    let service = tower_http_06::services::ServeDir::new(STATIC).precompressed_gzip();
    let report = block_on(varycheck::check(service, app_js())).unwrap();
    assert_eq!(kinds(&report), [Kind::MissingVary], "{report}");
    assert_eq!(
        report.problems()[0].to_string(),
        "accept-encoding changes the response, but Vary does not name it:\n  \
         body, content-encoding change with accept-encoding: gzip: any cache may give the \
         response to either request to the other, without asking the server, for a lifetime \
         of its own (RFC 9111 §4.2.2)"
    );
}

#[test]
fn serve_dir_of_tower_http_0_7_names_it_but_not_in_its_304() {
    let service = tower_http::services::ServeDir::new(STATIC).precompressed_gzip();
    let report = block_on(varycheck::check(service, app_js())).unwrap();
    assert_eq!(kinds(&report), [Kind::NotModifiedVary], "{report}");
    // The tag is made of the size and the time of the file.
    let message = report.problems()[0].to_string();
    let (before, after) = message.split_once("if-none-match: ").unwrap();
    assert_eq!(before, "the 304 Not Modified to the request as given with ");
    assert!(
        after.ends_with(" has no Vary, but the 200 OK has Vary: accept-encoding (and 11 more)"),
        "{message}"
    );
}

fn text()
-> impl tower::Service<Request<()>, Response = Response<Full<Bytes>>, Error = Infallible> + Clone {
    service_fn(|_: Request<()>| async {
        Ok::<_, Infallible>(answer(
            200,
            &[("content-type", "text/plain")],
            &"long text ".repeat(50),
        ))
    })
}

#[test]
fn compression_of_tower_http_names_accept_encoding() {
    let service = tower_http::compression::CompressionLayer::new().layer(text());
    let report = block_on(varycheck::check(service, get())).unwrap();
    assert!(report.is_ok(), "{report}");
    // It does compress.
    let gzip = Request::get("/")
        .header("accept-encoding", "gzip")
        .body(())
        .unwrap();
    let response = block_on(
        tower_http::compression::CompressionLayer::new()
            .layer(text())
            .oneshot(gzip),
    )
    .unwrap();
    assert_eq!(response.headers()["content-encoding"], "gzip");
}

#[test]
fn cors_of_tower_http_names_origin_unless_told_not_to() {
    use tower_http::cors::{AllowOrigin, CorsLayer};
    let check = Check::empty().try_header("origin", ["https://app.example"]);
    let mirror = CorsLayer::new().allow_origin(AllowOrigin::mirror_request());
    let report = block_on(check.run(mirror.clone().layer(text()), get())).unwrap();
    assert!(report.is_ok(), "{report}");
    let report = block_on(check.run(mirror.vary([]).layer(text()), get())).unwrap();
    assert_eq!(kinds(&report), [Kind::MissingVary], "{report}");
    assert!(
        report.problems()[0]
            .to_string()
            .contains("access-control-allow-origin changes with origin: https://app.example:"),
        "{report}"
    );
}

/// Picks the language, and says so in `Vary`.
async fn page(headers: http::HeaderMap) -> ([(http::HeaderName, &'static str); 2], &'static str) {
    let spanish = headers
        .get(http::header::ACCEPT_LANGUAGE)
        .is_some_and(|value| value.as_bytes().starts_with(b"es"));
    let fields = [
        (http::header::CACHE_CONTROL, "max-age=60"),
        (http::header::VARY, "accept-language"),
    ];
    (fields, if spanish { "hola" } else { "hello" })
}

#[test]
fn an_axum_router_is_checked_with_a_string_body() {
    let app = axum::Router::new().route("/", axum::routing::get(page));
    let request = Request::get("/").body(String::new()).unwrap();
    block_on(varycheck::check(app.clone(), request.clone()))
        .unwrap()
        .assert_ok();
    let report = block_on(
        Check::new()
            .try_header("hx-request", ["true"])
            .try_header("accept-language", ["es-MX", "pt"])
            .run(app, request),
    )
    .unwrap();
    // Without Vary, es-MX would be found; it is named, so nothing is.
    assert!(report.is_ok(), "{report}");
    // Twice each: as given, and accept (2), accept-encoding (4), the two languages, origin
    // (2) and hx-request; with no tag, nothing is asked with a condition.
    assert_eq!(report.requests(), 2 * (1 + 2 + 4 + 2 + 2 + 1));
}
