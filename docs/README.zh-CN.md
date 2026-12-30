# varycheck

[English](../README.md) · [Español](README.es.md) · [Português](README.pt-BR.md) · [Français](README.fr.md) · [Deutsch](README.de.md) · [日本語](README.ja.md) · **简体中文**

[![Software License](https://img.shields.io/badge/license-MIT-brightgreen.svg?style=social)](../LICENSE)
[![crates.io version](https://img.shields.io/crates/v/varycheck?style=social&logo=rust)](https://crates.io/crates/varycheck)
[![crates.io downloads](https://img.shields.io/crates/d/varycheck?style=social&logo=rust)](https://crates.io/crates/varycheck)
[![docs.rs](https://img.shields.io/docsrs/varycheck?style=social&logo=docsdotrs)](https://docs.rs/varycheck)
[![CI](https://img.shields.io/github/actions/workflow/status/fernandodilland/varycheck/ci.yml?style=social&logo=githubactions&label=CI)](https://github.com/fernandodilland/varycheck/actions/workflows/ci.yml)

检查 [tower](https://docs.rs/tower) 服务（例如 axum 的 `Router`）是否在 `Vary` 中列出了会改变其响应的请求标头，以免缓存把一个请求的响应交给另一个请求。

根据 `Accept-Encoding` 选择 gzip、根据 `Accept-Language` 选择语言，或者根据 `Origin` 选择所允许的源的服务器，都必须在 `Vary` 中说明（RFC 9110 §12.5.5）。如果没有说明，缓存（CDN、代理、浏览器）就会保存第一个响应，再把它交给下一个请求：想看英语页面的人收到西班牙语页面，无法读取 gzip 的客户端收到 gzip，一个网站收到给另一个网站的 CORS 标头，随后被浏览器拦截。测试看不到这个问题，因为测试中没有缓存。tower-http 的 `ServeDir` 在 0.7 之前，对预先压缩的文件不会发送 `Vary`（[tower-http#692](https://github.com/tower-rs/tower-http/pull/692)）。

```text
GET /: 1 problem (28 requests)
- accept-language changes the response, but Vary does not name it:
  body, content-language change with accept-language: es: any cache may give the response to either request to the other, without asking the server (max-age=60)
```

这是针对一个网页的报告，它会选择语言，并由缓存保存一分钟（[`examples/language.rs`](../examples/language.rs)）。加上 `Vary: accept-language` 之后，报告就是 `GET /: no problems (24 requests)`。

## 用法

```sh
cargo add --dev varycheck
```

在测试中：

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

（“Accept、Accept-Encoding、Accept-Language 和 Origin，每个都用几个值”，以及“其他标头，或其他值”）

每次请求都会重新发送请求体，所以它必须实现 `Clone`：对于 axum，用 `String` 或 `Full<Bytes>`；对于不读取请求体的 `service_fn`，用 `()`。

## 它检查什么

对于要试的每个标头和每个值，它会带上该值发送请求；如果原请求中有这个标头，也会去掉它再发送。每个请求都发送两次，两个相同的请求之间会变化的内容（例如带有时间的响应体）不做比较。响应可能构成问题的请求，会在其他所有请求之后再发送一次，这样，随时间变化的内容（例如以秒计的时钟）无论在哪一刻变化，都能被发现。如果某个请求已经给出过两种不同的响应，只要那一部分仍然不同，就会重新发送，最多 10 次：从少数几个版本中随机选择的网页，例如 A/B 测试或轮换的广告，可能连续三次给出同一个。它比较状态码、响应体，以及 `Content-Type`、`Content-Encoding`、`Content-Language`、`Content-Location`、`Location`、`Access-Control-Allow-Origin` 和 `Access-Control-Allow-Credentials`：每个响应都与原请求的响应比较，也与同一标头的其他响应比较。

| 问题 | 规则 | 会出什么错 |
|---|---|---|
| `MissingVary`：某个标头会改变响应，而 `Vary` 没有列出它 | RFC 9110 §12.5.5、RFC 9111 §4.1 | 缓存把一个响应交给另一个请求：响应仍在有效期内时，不询问服务器就交出；或者询问服务器并收到 `304 Not Modified` 之后交出 |
| `SharedEtag`：内容不同的两个响应有相同的强 `ETag` | RFC 9110 §8.8.1、§8.8.3.3 | 缓存向服务器询问其中一个，得到的回答却是另一个仍然可用 |
| `NotModifiedVary`：`304 Not Modified` 没有带上 `200 OK` 的 `Vary` | RFC 9110 §15.4.5，属于 MUST | |

`MissingVary` 会指出是哪些缓存（共享缓存、私有缓存、读取 RFC 9213 的 `CDN-Cache-Control` 的 CDN，或者任何缓存），以及怎样发生：在响应所说的时间之内；如果 `stale-while-revalidate`（RFC 5861）允许，则过期之后也会；或者在缓存自行设定的有效期之内（当响应没有给出有效期时，RFC 9111 §4.2.2 允许缓存自行设定）。如果一个响应不允许任何缓存保存，或者每个缓存都必须先询问，而服务器对另一个请求从不回答 `304`，就不算问题。对于带有 `Authorization` 的请求，其响应只在 RFC 9111 §3.5 允许时才会保存。

## 它是如何测试的

- **与一个独立的缓存对比：** [http-cache-semantics](https://crates.io/crates/http-cache-semantics) 2.1.1，只在测试中使用。测试用了 3,000 个随机的服务（proptest）：有的选择语言，有的不选；两种语言的页面有的相同，有的不同；有的带 `Vary`，有的不带，有的只在部分响应中带；`Cache-Control` 有 11 种值；使用 `ETag` 或 `Last-Modified`；服务器有的会回答条件请求，有的不会。另外还用了 3,000 个会选择语言的服务。`MissingVary` 列出的标头，正是会让那个缓存（无论共享还是私有）把为一个请求保存的响应交给另一个请求的标头，无论是否询问服务器。在以同样方式生成的 3,000 个服务中，有 1,469 个从那个缓存得到了错误的响应，其中 249 个只在询问之后才会发生；在第二类的 3,000 个服务中，有 98 个只发生在两个都不是原请求的请求之间，例如从法语到西班牙语。那个缓存遵循 RFC 7234，所以为它补上了 RFC 9111 更为宽松的两点：私有缓存可以因为响应是 `private` 而保存它（§3）；对于没有明确有效期的响应，缓存可以自行设定一个（§4.2.2），而那个缓存只会根据 `Last-Modified` 这样做。
- **在 tower-http 的服务上。**
  - 0.6.11 的 `ServeDir` 在有预先压缩的文件时，会因 `Accept-Encoding` 得到 `MissingVary`：任何缓存都可能把 gzip 字节交给不带该标头的请求。
  - 0.7.1 的 `ServeDir` 在 `200 OK` 中列出了 `Accept-Encoding`，但在 `304 Not Modified` 中没有：`NotModifiedVary`。
  - `CompressionLayer` 通过，原样返回源的 `CorsLayer` 也通过；加上 `.vary([])` 之后，会因 `Origin` 得到 `MissingVary`。
- **在 axum 0.8 的 `Router` 上**，请求体为 `String`，与上面的用法相同。
- **逐条违反规则**，并核对每条的确切消息（32 个测试），以及各种错误（6 个）。其中，以下情况从不算问题：每 n 个请求变化一次的网页，n 从 1 到 60；从 2、3 或 5 个版本中随机选择的网页，每种 300 次；以及在 2 或 3 个版本之间循环、每 n 个请求变化一次的网页，从循环中的每个位置开始（9,150 种情况）。
- **112 个有意引入的错误**，都放在它自己的代码中，例如在引号内的逗号处也拆分 `Cache-Control`、忘记 `206` 也可以保存，或者没有第三次发送请求来核对响应：除了一个之外，测试全都能发现，而那一个只会改变重新发送多少个请求。

## 使用之前

- **它只能看到自己试过的标头和值。** 如果响应随列表之外的标头变化，或者只随没有试过的值变化，它就看不到。除非你要求，否则不会试 `Cookie`，因为只有服务自己知道哪个 cookie 重要：`.try_header("cookie", ["session=a"])`。
- **它检查的是 RFC 9111，而不是某个特定的缓存。** 有些缓存会忽略 `Vary`，或者只对部分标头遵循它；有些保存的内容比 RFC 9111 允许的少。通过检查的服务，对于遵守规则的缓存来说是正确的。在 RFC 9111 允许缓存保存更多内容的地方，它以真正这样做的缓存为准：带有 RFC 9110 所定义状态码的 `must-understand`，以及带有标头名称的 `private`，后者允许共享缓存保存其余部分。在针对某一类缓存的标头（RFC 9213）中，它只读取 `CDN-Cache-Control`。`stale-if-error`（RFC 5861 §4）允许缓存在服务器出错时给出过期的响应，这一点不在考虑之内。
- **`Vary` 列出过多标头时，它不会说明。** 这会降低缓存的命中率，但不会让任何人得到错误的响应。
- **从不试 `Authorization`、`Range` 和条件请求的标头**：它们不需要 `Vary`（RFC 9110 §12.5.5），因为缓存会用自己保存的响应来回答范围和条件（RFC 9111 §3.3、§3.4、§4.3.2）。
- **它会发送真实的请求**：每个值两次，可能构成问题的再加一次，如果服务自己会变化，最多再加 10 次，另外还有几次带有 `If-None-Match` 或 `If-Modified-Since`。使用默认设置时，一个 URL 至少 24 次。只使用 `GET` 和 `HEAD`。
- **每个响应体都会完整读入内存**，上限为 16 MiB（可以用 `.limit()` 更改）。
- **一次只检查一个 URL。** 它不会跟随重定向。

## 最低支持的 Rust 版本

Rust 1.88。

## 参与贡献

欢迎提交 bug 报告、想法和 pull request。请先阅读 [CONTRIBUTING.md](../CONTRIBUTING.md)，有问题请到 [Discussions](https://github.com/fernandodilland/varycheck/discussions) 提问。

## 许可证

[varycheck](https://github.com/fernandodilland/varycheck) 基于 [MIT 许可证](../LICENSE)发布。Copyright (c) 2026 [Fernando Dilland](https://github.com/fernandodilland)。
