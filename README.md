# varycheck

**English** · [Español](docs/README.es.md) · [Português](docs/README.pt-BR.md) · [Français](docs/README.fr.md) · [Deutsch](docs/README.de.md) · [日本語](docs/README.ja.md) · [简体中文](docs/README.zh-CN.md)

[![Software License](https://img.shields.io/badge/license-MIT-brightgreen.svg?style=social)](LICENSE)
[![crates.io version](https://img.shields.io/crates/v/varycheck?style=social&logo=rust)](https://crates.io/crates/varycheck)
[![crates.io downloads](https://img.shields.io/crates/d/varycheck?style=social&logo=rust)](https://crates.io/crates/varycheck)
[![docs.rs](https://img.shields.io/docsrs/varycheck?style=social&logo=docsdotrs)](https://docs.rs/varycheck)
[![CI](https://img.shields.io/github/actions/workflow/status/fernandodilland/varycheck/ci.yml?style=social&logo=githubactions&label=CI)](https://github.com/fernandodilland/varycheck/actions/workflows/ci.yml)

Checks that a [tower](https://docs.rs/tower) service, such as an axum `Router`, names in
`Vary` the request fields that change its response, so that no cache gives the response
for one request to another.

A server that picks gzip by `Accept-Encoding`, a language by `Accept-Language` or an
allowed origin by `Origin` has to say so in `Vary` (RFC 9110 §12.5.5). If it does not, a
cache (a CDN, a proxy, the browser) keeps the first response and gives it to the next
request: the Spanish page to whoever asked for English, gzip to a client that cannot read
it, the CORS header of one site to another, which the browser then blocks. Tests do not
see it, as there is no cache in them. `ServeDir` of tower-http sent no `Vary` with
precompressed files until 0.7
([tower-http#692](https://github.com/tower-rs/tower-http/pull/692)).

```text
GET /: 1 problem (28 requests)
- accept-language changes the response, but Vary does not name it:
  body, content-language change with accept-language: es: any cache may give the response to either request to the other, without asking the server (max-age=60)
```

That is the report on a page that picks its language and is kept by caches for a minute
([`examples/language.rs`](examples/language.rs)). With `Vary: accept-language`, it is
`GET /: no problems (24 requests)`.

## Usage

```sh
cargo add --dev varycheck
```

In a test:

```rust
use axum::{Router, routing::get};
use http::Request;

let app = Router::new().route("/", get(page));

// Accept, Accept-Encoding, Accept-Language and Origin, each with a few values.
let request = Request::get("/").body(String::new()).unwrap();
varycheck::check(app.clone(), request.clone()).await.unwrap().assert_ok();

// Other fields, or other values.
let report = varycheck::Check::new()
    .try_header("hx-request", ["true"])
    .try_header("accept-language", ["es-MX", "pt"])
    .run(app, request)
    .await
    .unwrap();
for problem in report.problems() {
    println!("{:?}: {problem}", problem.kind());
}
```

The request body is sent again with each request, so it has to be `Clone`: a `String` or a
`Full<Bytes>` for axum, or `()` for a `service_fn` that does not read it.

## What it checks

For each field to try, and each value, it sends the request with that value, and also
without the field if the request had it. It sends each request twice, and what changes
between two equal requests (a body with the time in it) is not compared. The requests
whose responses would make a problem are sent once more, after all the others, so that
what changes with time, such as a clock in seconds, is seen wherever it turns. When some
request has already given two different responses, they are sent again, up to 10 times,
while they still differ in that part: a page that picks at random among a few, such as an
A/B test or an ad that rotates, can give the same one three times. It compares the status,
the body, and `Content-Type`, `Content-Encoding`, `Content-Language`, `Content-Location`,
`Location`, `Access-Control-Allow-Origin` and `Access-Control-Allow-Credentials`: each
response with the one to the request as given, and with the others for the same field.

| Problem | Rule | What goes wrong |
|---|---|---|
| `MissingVary`: a field changes the response, and `Vary` does not name it | RFC 9110 §12.5.5, RFC 9111 §4.1 | A cache gives one response to the other request: without asking the server, while the response is fresh, or after asking it and getting `304 Not Modified` |
| `SharedEtag`: two responses with different content have the same strong `ETag` | RFC 9110 §8.8.1, §8.8.3.3 | A cache that asks the server about one of them is told that the other is still good |
| `NotModifiedVary`: a `304 Not Modified` does not carry the `Vary` of the `200 OK` | RFC 9110 §15.4.5, a MUST | |

A `MissingVary` says which caches (shared, private, a CDN that reads `CDN-Cache-Control`
of RFC 9213, or any), and how: for as long as the response says, also once stale if
`stale-while-revalidate` (RFC 5861) allows it, or for a lifetime of its own, which RFC
9111 §4.2.2 lets a cache assign when the response gives none. A response that no cache may
store, or that every cache has to ask about and that the server never answers with a `304`
for the other request, is not a problem. A response with `Authorization` in its request is
stored only as RFC 9111 §3.5 allows.

## How it is tested

- **Against an independent cache,**
  [http-cache-semantics](https://crates.io/crates/http-cache-semantics) 2.1.1, used only
  in the tests. On 3,000 random services (proptest), that pick a language or not, with the
  same page for two languages or not, with or without `Vary`, also on some of their
  responses only, with 11 `Cache-Control` values, `ETag` or `Last-Modified`, and a server
  that answers conditional requests or not, and on 3,000 more that pick a language: the
  fields that `MissingVary` names are those for which that cache, shared or private, gives
  the response stored for one request to another, with or without asking the server. Of
  3,000 services made in the same way, 1,469 get a wrong response from that cache, 249 of
  them only after asking; of 3,000 of the second kind, 98 only between two requests that
  are not the one as given, such as French to Spanish. It follows RFC 7234, and two points
  where RFC 9111 allows more are added to it: a private cache may store a response because
  it is `private` (§3), and a cache may give a response with no explicit lifetime one of
  its own (§4.2.2), which it does only from `Last-Modified`.
- **On the services of tower-http.**
  - `ServeDir` of 0.6.11 with a precompressed file gives `MissingVary` for
    `Accept-Encoding`: any cache may give the gzip bytes to a request without it.
  - `ServeDir` of 0.7.1 names `Accept-Encoding` in its `200 OK`, but not in its
    `304 Not Modified`: `NotModifiedVary`.
  - `CompressionLayer` passes, and so does `CorsLayer` mirroring the origin; with
    `.vary([])`, it gives `MissingVary` for `Origin`.
- **On an axum 0.8 `Router`**, with a `String` body, as in the usage above.
- **Rules broken one at a time**, with the exact message of each (32 tests), and errors
  (6). Among them, these are never a problem: a page that changes every n requests, for n
  from 1 to 60; one that picks at random among 2, 3 or 5 versions, 300 times each; and one
  that cycles among 2 or 3, changing every n requests, from each place in the cycle (9,150
  cases).
- **112 errors made on purpose** in its own code, such as splitting `Cache-Control` at the
  commas inside quotes, forgetting that a `206` may be stored, or not sending a request a
  third time: the tests catch all but one, which only changes how many requests are sent
  again.

## Before you use it

- **It only sees the fields and values it tries.** A response that changes with a field
  not in the list, or only with a value not tried, is not seen. `Cookie` is not tried
  unless asked, as only the service knows which cookie matters:
  `.try_header("cookie", ["session=a"])`.
- **It checks RFC 9111, not one cache.** Some caches ignore `Vary`, or follow it for some
  fields only; some store less than RFC 9111 allows. A service that passes is right for a
  cache that keeps the rules. Where RFC 9111 lets a cache store more, it takes the cache
  that does: `must-understand` with a status code that RFC 9110 defines, and `private`
  with field names, which leaves the rest to a shared cache. Of the fields for one kind of
  cache (RFC 9213), it reads only `CDN-Cache-Control`. `stale-if-error` (RFC 5861 §4),
  which lets a cache give a stale response when the server fails, is not taken into
  account.
- **It does not say when `Vary` names too much.** That costs hits in the cache, but gives
  no one the wrong response.
- **`Authorization`, `Range` and the conditional fields are never tried**: they need no
  `Vary` (RFC 9110 §12.5.5), as a cache answers ranges and conditions from the response it
  stored (RFC 9111 §3.3, §3.4, §4.3.2).
- **It sends real requests**: twice for each value, once more for those that would make a
  problem, up to 10 more if the service changes by itself, and a few more with
  `If-None-Match` or `If-Modified-Since`. With the defaults, at least 24 for one URL. Only
  `GET` and `HEAD`.
- **Each response body is read whole, in memory**, up to 16 MiB (`.limit()` changes it).
- **One URL at a time.** It does not follow redirects.

## Minimum supported Rust version

Rust 1.88.

## Contributing

Bug reports, ideas and pull requests are welcome. Read
[CONTRIBUTING.md](CONTRIBUTING.md) first, and use
[Discussions](https://github.com/fernandodilland/varycheck/discussions) for questions.

## License

[varycheck](https://github.com/fernandodilland/varycheck) is released under the [MIT license](LICENSE).
Copyright (c) 2026 [Fernando Dilland](https://github.com/fernandodilland).
