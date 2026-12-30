# varycheck

[English](../README.md) · [Español](README.es.md) · [Português](README.pt-BR.md) · [Français](README.fr.md) · [Deutsch](README.de.md) · **日本語** · [简体中文](README.zh-CN.md)

[![Software License](https://img.shields.io/badge/license-MIT-brightgreen.svg?style=social)](../LICENSE)
[![crates.io version](https://img.shields.io/crates/v/varycheck?style=social&logo=rust)](https://crates.io/crates/varycheck)
[![crates.io downloads](https://img.shields.io/crates/d/varycheck?style=social&logo=rust)](https://crates.io/crates/varycheck)
[![docs.rs](https://img.shields.io/docsrs/varycheck?style=social&logo=docsdotrs)](https://docs.rs/varycheck)
[![CI](https://img.shields.io/github/actions/workflow/status/fernandodilland/varycheck/ci.yml?style=social&logo=githubactions&label=CI)](https://github.com/fernandodilland/varycheck/actions/workflows/ci.yml)

axum の `Router` などの [tower](https://docs.rs/tower) サービスが、応答を変えるリクエストヘッダーを `Vary` に挙げているかを確認します。あるリクエストへの応答を、キャッシュが別のリクエストに渡さないようにするためです。

`Accept-Encoding` を見て gzip を選んだり、`Accept-Language` を見て言語を選んだり、`Origin` を見て許可するオリジンを選んだりするサーバーは、そのことを `Vary` で伝えなければなりません（RFC 9110 §12.5.5）。伝えないと、キャッシュ（CDN、プロキシ、ブラウザー）は最初の応答を保存し、次のリクエストに渡します。英語を求めた人にスペイン語のページが届き、gzip を読めないクライアントに gzip が届き、あるサイトに別のサイト向けの CORS ヘッダーが届いてブラウザーにブロックされます。テストの中にはキャッシュがないので、これは見えません。tower-http の `ServeDir` は、0.7 になるまで、事前に圧縮されたファイルに `Vary` を付けていませんでした（[tower-http#692](https://github.com/tower-rs/tower-http/pull/692)）。

```text
GET /: 1 problem (28 requests)
- accept-language changes the response, but Vary does not name it:
  body, content-language change with accept-language: es: any cache may give the response to either request to the other, without asking the server (max-age=60)
```

これは、言語を選び、キャッシュに一分間保存されるページについての報告です（[`examples/language.rs`](../examples/language.rs)）。`Vary: accept-language` を付けると、`GET /: no problems (24 requests)` になります。

## 使い方

```sh
cargo add --dev varycheck
```

テストの中で使います。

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

（「Accept、Accept-Encoding、Accept-Language、Origin を、それぞれいくつかの値で」、「ほかのヘッダー、またはほかの値」という意味です）

リクエストの本文は、リクエストのたびに送り直すので、`Clone` でなければなりません。axum なら `String` か `Full<Bytes>`、本文を読まない `service_fn` なら `()` を使います。

## 確認する内容

試すヘッダーと値ごとに、その値を付けてリクエストを送ります。元のリクエストにそのヘッダーがあれば、ヘッダーなしでも送ります。どのリクエストも二度送り、同じリクエストどうしで変わるもの（時刻の入った本文など）は比べません。応答が問題になりそうなリクエストは、ほかのすべてが終わった後にもう一度送ります。秒単位の時計のように時間とともに変わるものが、どの時点で切り替わっても分かるようにするためです。すでに二通りの応答を返したリクエストがあるときは、その部分がまだ食い違う間、最大 10 回まで送り直します。A/B テストや入れ替わる広告のように、いくつかの中からランダムに選ぶページは、三回続けて同じものを返すことがあるからです。比べるのは、ステータス、本文、そして `Content-Type`、`Content-Encoding`、`Content-Language`、`Content-Location`、`Location`、`Access-Control-Allow-Origin`、`Access-Control-Allow-Credentials` です。それぞれの応答を、元のリクエストへの応答と比べ、同じヘッダーのほかの応答とも比べます。

| 問題 | 規則 | 何が起きるか |
|---|---|---|
| `MissingVary`：あるヘッダーで応答が変わるのに、`Vary` がそれを挙げていない | RFC 9110 §12.5.5、RFC 9111 §4.1 | キャッシュが、一方の応答をもう一方のリクエストに渡します。応答の有効期間内にサーバーに問い合わせずに渡す場合と、問い合わせて `304 Not Modified` を受け取った後に渡す場合があります |
| `SharedEtag`：内容の違う二つの応答が、同じ強い `ETag` を持っている | RFC 9110 §8.8.1、§8.8.3.3 | キャッシュが一方についてサーバーに問い合わせると、もう一方がまだ使えるという答えが返ります |
| `NotModifiedVary`：`304 Not Modified` に、`200 OK` の `Vary` が付いていない | RFC 9110 §15.4.5（MUST） | |

`MissingVary` は、どのキャッシュで起きるか（共有、プライベート、RFC 9213 の `CDN-Cache-Control` を読む CDN、またはすべて）と、どのように起きるかを示します。応答が指定した期間だけか、`stale-while-revalidate`（RFC 5861）が認めているために期限切れの後もか、キャッシュが独自に決めた期間かです。応答が期間を指定していないとき、RFC 9111 §4.2.2 は、キャッシュが期間を決めることを認めています。どのキャッシュも保存してはならない応答は、問題とみなしません。また、すべてのキャッシュが問い合わせなければならず、別のリクエストに対してサーバーが決して `304` を返さない応答も同じです。`Authorization` の付いたリクエストへの応答は、RFC 9111 §3.5 が認める場合にだけ保存されるものとします。

## テスト方法

- **独立したキャッシュと比べます。** [http-cache-semantics](https://crates.io/crates/http-cache-semantics) 2.1.1 を、テストの中でだけ使います。ランダムなサービス 3,000 個（proptest）を試します。言語を選ぶか選ばないか、二つの言語で同じページを返すか返さないか、`Vary` があるかないか、または一部の応答にだけあるか、11 通りの `Cache-Control` の値、`ETag` か `Last-Modified` か、サーバーが条件付きリクエストに答えるか答えないかを組み合わせます。言語を選ぶサービスも、さらに 3,000 個試します。`MissingVary` が挙げるヘッダーは、このキャッシュが、共有でもプライベートでも、あるリクエストのために保存した応答を別のリクエストに渡してしまう原因となるヘッダーと一致します。サーバーに問い合わせる場合も、問い合わせない場合も含みます。同じ方法で作った 3,000 個のサービスのうち、1,469 個がこのキャッシュから間違った応答を受け取り、そのうち 249 個は問い合わせた後だけでした。二つ目の種類の 3,000 個のうち 98 個では、フランス語からスペイン語へのように、どちらも元のリクエストではない二つのリクエストの間でだけ起きました。このキャッシュは RFC 7234 に従うので、RFC 9111 がより多くを認めている二つの点を加えてあります。プライベートキャッシュは、`private` であることを理由に応答を保存できます（§3）。また、キャッシュは、有効期間が明示されていない応答に独自の期間を付けられます（§4.2.2）。このキャッシュがそうするのは、`Last-Modified` がある場合だけです。
- **tower-http のサービスで試します。**
  - 0.6.11 の `ServeDir` は、事前に圧縮されたファイルがあると、`Accept-Encoding` について `MissingVary` になります。どのキャッシュも、このヘッダーのないリクエストに gzip のバイト列を渡す可能性があります。
  - 0.7.1 の `ServeDir` は、`200 OK` では `Accept-Encoding` を挙げますが、`304 Not Modified` では挙げないので、`NotModifiedVary` になります。
  - `CompressionLayer` は合格し、オリジンをそのまま返す `CorsLayer` も合格します。`.vary([])` を付けると、`Origin` について `MissingVary` になります。
- **axum 0.8 の `Router` で試します。** 上の使い方と同じく、本文は `String` です。
- **規則を一つずつ破ります。** それぞれの正確なメッセージ（32 個のテスト）と、エラー（6 個）を確認します。その中で、次のものは決して問題になりません。n 回のリクエストごとに変わるページ（n は 1 から 60 まで）、2、3、5 通りの内容からランダムに選ぶページ（それぞれ 300 回）、そして 2 通りか 3 通りの内容を順に繰り返し、n 回のリクエストごとに変わるページを、周期のあらゆる位置から始めたもの（9,150 件）です。
- **わざと入れた 112 個の間違い**を、このクレート自身のコードで試しました。`Cache-Control` を引用符の中のコンマでも区切ってしまう、`206` も保存できることを忘れる、応答を確かめる三度目のリクエストを送らない、などです。テストは一つを除いてすべてを検出します。残る一つは、送り直すリクエストの数を変えるだけのものです。

## 使う前に

- **分かるのは、試したヘッダーと値についてだけです。** リストにないヘッダーで変わる応答や、試していない値でだけ変わる応答は見つかりません。`Cookie` は、指定しない限り試しません。どの Cookie が重要かは、サービスにしか分からないからです。指定するには `.try_header("cookie", ["session=a"])` とします。
- **確認するのは RFC 9111 であり、特定のキャッシュではありません。** `Vary` を無視するキャッシュや、一部のヘッダーでだけ従うキャッシュがあり、RFC 9111 が認めるほどには保存しないキャッシュもあります。合格したサービスは、規則を守るキャッシュに対しては正しく動作します。RFC 9111 がより多くの保存を認めているところでは、実際にそうするキャッシュを想定します。RFC 9110 が定めるステータスコードの付いた `must-understand` と、ヘッダー名の付いた `private` です。後者は、残りの部分を共有キャッシュが保存することを認めます。特定の種類のキャッシュに向けたヘッダー（RFC 9213）のうち、読むのは `CDN-Cache-Control` だけです。サーバーが失敗したときに期限切れの応答を渡すことを認める `stale-if-error`（RFC 5861 §4）は、考慮しません。
- **`Vary` に余分なヘッダーがあっても知らせません。** キャッシュのヒットは減りますが、誰かに間違った応答が届くことはありません。
- **`Authorization`、`Range`、条件付きリクエストのヘッダーは、決して試しません。** これらに `Vary` は必要ありません（RFC 9110 §12.5.5）。範囲や条件には、キャッシュが保存した応答をもとに答えるからです（RFC 9111 §3.3、§3.4、§4.3.2）。
- **実際にリクエストを送ります。** 値ごとに二回、問題になりそうなものはもう一回、サービスがひとりでに変わる場合はさらに最大 10 回、そして `If-None-Match` か `If-Modified-Since` を付けたものを数回です。既定の設定では、一つの URL に少なくとも 24 回です。使うのは `GET` と `HEAD` だけです。
- **応答の本文は、毎回すべてメモリに読み込みます。** 上限は 16 MiB です（`.limit()` で変えられます）。
- **一度に一つの URL だけです。** リダイレクトはたどりません。

## サポートする最小の Rust バージョン

Rust 1.88 です。

## コントリビューション

バグ報告、アイデア、プルリクエストを歓迎します。まず [CONTRIBUTING.md](../CONTRIBUTING.md) をお読みください。質問には [Discussions](https://github.com/fernandodilland/varycheck/discussions) をご利用ください。

## ライセンス

[varycheck](https://github.com/fernandodilland/varycheck) は [MIT ライセンス](../LICENSE)の下で公開されています。Copyright (c) 2026 [Fernando Dilland](https://github.com/fernandodilland).
