//! A page that picks its language by `Accept-Language`, checked without and with `Vary`.
//!
//! Run it with `cargo run --example language`.

use std::convert::Infallible;

use bytes::Bytes;
use http::{Request, Response, header};
use http_body_util::Full;

/// The page, in Spanish or in English, kept by caches for a minute.
fn page(request: &Request<()>, vary: bool) -> Response<Full<Bytes>> {
    let spanish = request
        .headers()
        .get(header::ACCEPT_LANGUAGE)
        .is_some_and(|value| value.as_bytes().starts_with(b"es"));
    let mut response = Response::builder()
        .header(header::CACHE_CONTROL, "public, max-age=60")
        .header(header::CONTENT_LANGUAGE, if spanish { "es" } else { "en" });
    if vary {
        response = response.header(header::VARY, "accept-language");
    }
    let body = if spanish { "Hola" } else { "Hello" };
    response.body(Full::new(Bytes::from(body))).unwrap()
}

fn main() -> Result<(), varycheck::Error> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("a runtime");
    runtime.block_on(async {
        for vary in [false, true] {
            let service = tower::service_fn(move |request: Request<()>| async move {
                Ok::<_, Infallible>(page(&request, vary))
            });
            let request = Request::get("/").body(()).expect("a request");
            let report = varycheck::check(service, request).await?;
            println!("{report}\n");
        }
        Ok(())
    })
}
