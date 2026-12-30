# varycheck

[English](../README.md) · [Español](README.es.md) · [Português](README.pt-BR.md) · [Français](README.fr.md) · **Deutsch** · [日本語](README.ja.md) · [简体中文](README.zh-CN.md)

[![Software License](https://img.shields.io/badge/license-MIT-brightgreen.svg?style=social)](../LICENSE)
[![crates.io version](https://img.shields.io/crates/v/varycheck?style=social&logo=rust)](https://crates.io/crates/varycheck)
[![crates.io downloads](https://img.shields.io/crates/d/varycheck?style=social&logo=rust)](https://crates.io/crates/varycheck)
[![docs.rs](https://img.shields.io/docsrs/varycheck?style=social&logo=docsdotrs)](https://docs.rs/varycheck)
[![CI](https://img.shields.io/github/actions/workflow/status/fernandodilland/varycheck/ci.yml?style=social&logo=githubactions&label=CI)](https://github.com/fernandodilland/varycheck/actions/workflows/ci.yml)

Prüft, ob ein Dienst von [tower](https://docs.rs/tower), etwa ein `Router` von axum, in `Vary` die Header der Anfrage
nennt, die seine Antwort ändern, damit kein Cache eine Anfrage mit der Antwort auf eine andere beantwortet.

Ein Server, der gzip nach `Accept-Encoding` wählt, eine Sprache nach `Accept-Language` oder einen erlaubten Origin nach
`Origin`, muss das in `Vary` sagen (RFC 9110 §12.5.5). Tut er das nicht, behält ein Cache (ein CDN, ein Proxy, der
Browser) die erste Antwort und beantwortet damit auch die nächste Anfrage: Wer die englische Seite wollte, bekommt die
spanische, ein Client, der gzip nicht lesen kann, bekommt gzip, und eine Website bekommt den CORS-Header einer anderen,
was der Browser dann blockiert. In Tests sieht man das nicht, weil es dort keinen Cache gibt. `ServeDir` von tower-http
sendet bei vorkomprimierten Dateien erst ab 0.7 ein `Vary`
([tower-http#692](https://github.com/tower-rs/tower-http/pull/692)).

```text
GET /: 1 problem (28 requests)
- accept-language changes the response, but Vary does not name it:
  body, content-language change with accept-language: es: any cache may give the response to either request to the other, without asking the server (max-age=60)
```

Das ist der Bericht zu einer Seite, die ihre Sprache wählt und die Caches eine Minute lang behalten
([`examples/language.rs`](../examples/language.rs)). Mit `Vary: accept-language` lautet er
`GET /: no problems (24 requests)`.

## Verwendung

```sh
cargo add --dev varycheck
```

In einem Test:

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

(„Accept, Accept-Encoding, Accept-Language und Origin, jeweils mit ein paar Werten“ und „andere Header oder andere
Werte“)

Der Body der Anfrage wird mit jeder Anfrage erneut gesendet und muss deshalb `Clone` sein: ein `String` oder ein
`Full<Bytes>` für axum oder `()` für ein `service_fn`, das ihn nicht liest.

## Was es prüft

Für jeden Header, den es ausprobiert, und jeden Wert sendet es die Anfrage mit diesem Wert, und auch ohne den Header,
falls die Anfrage ihn hatte. Es sendet jede Anfrage zweimal, und was sich zwischen zwei gleichen Anfragen ändert (ein
Body, in dem die Uhrzeit steht), wird nicht verglichen. Die Anfragen, deren Antworten ein Problem ergäben, werden nach
allen anderen noch einmal gesendet, damit auffällt, was sich mit der Zeit ändert, etwa eine Uhr mit Sekunden, egal, wann
sie umspringt. Hat eine Anfrage schon zwei verschiedene Antworten bekommen, werden diese Anfragen erneut gesendet, bis
zu 10-mal, solange sie sich in diesem Teil noch unterscheiden: Eine Seite, die zufällig aus wenigen Varianten wählt,
etwa bei einem A/B-Test oder einer wechselnden Werbeanzeige, kann dreimal dieselbe liefern. Es vergleicht den Status,
den Body und `Content-Type`, `Content-Encoding`, `Content-Language`, `Content-Location`, `Location`,
`Access-Control-Allow-Origin` und `Access-Control-Allow-Credentials`: jede Antwort mit der auf die ursprüngliche
Anfrage und mit den anderen für denselben Header.

| Problem | Regel | Was schiefgeht |
|---|---|---|
| `MissingVary`: Ein Header ändert die Antwort, und `Vary` nennt ihn nicht | RFC 9110 §12.5.5, RFC 9111 §4.1 | Ein Cache beantwortet die eine Anfrage mit der Antwort auf die andere: ohne den Server zu fragen, solange die Antwort frisch ist, oder nachdem er ihn gefragt und `304 Not Modified` bekommen hat |
| `SharedEtag`: Zwei Antworten mit unterschiedlichem Inhalt haben dasselbe starke `ETag` | RFC 9110 §8.8.1, §8.8.3.3 | Ein Cache, der den Server nach einer davon fragt, erfährt, dass die andere noch gültig ist |
| `NotModifiedVary`: Ein `304 Not Modified` enthält nicht das `Vary` des `200 OK` | RFC 9110 §15.4.5, ein MUST | |

Ein `MissingVary` sagt, welche Caches (gemeinsam genutzte, private, ein CDN, das `CDN-Cache-Control` aus RFC 9213
liest, oder alle) und wie: so lange, wie die Antwort angibt, auch noch veraltet, wenn `stale-while-revalidate`
(RFC 5861) das erlaubt, oder für eine eigene Dauer, die ein Cache nach RFC 9111 §4.2.2 festlegen darf, wenn die Antwort
keine angibt. Kein Problem ist eine Antwort, die kein Cache speichern darf oder zu der jeder Cache nachfragen muss,
ohne dass der Server auf die andere Anfrage je mit `304` antwortet. Eine Antwort auf eine Anfrage mit `Authorization`
wird nur so gespeichert, wie RFC 9111 §3.5 es erlaubt.

## Wie es getestet wird

- **Gegen einen unabhängigen Cache,** [http-cache-semantics](https://crates.io/crates/http-cache-semantics) 2.1.1, der
  nur in den Tests benutzt wird. Bei 3.000 zufälligen Diensten (proptest), die eine Sprache wählen oder nicht, mit
  derselben Seite für zwei Sprachen oder nicht, mit oder ohne `Vary`, auch nur bei einigen ihrer Antworten, mit 11
  Werten für `Cache-Control`, mit `ETag` oder `Last-Modified` und mit einem Server, der bedingte Anfragen beantwortet
  oder nicht, und bei 3.000 weiteren, die eine Sprache wählen: Die Header, die `MissingVary` nennt, sind die, bei denen
  dieser Cache, gemeinsam genutzt oder privat, eine Anfrage mit der für eine andere gespeicherten Antwort beantwortet,
  mit oder ohne Rückfrage beim Server. Von 3.000 ebenso erzeugten Diensten bekommen 1.469 von diesem Cache eine
  falsche Antwort, 249 davon erst nach einer Rückfrage; bei 98 von 3.000 der zweiten Art passiert das nur zwischen zwei
  Anfragen, von denen keine die ursprüngliche ist, etwa von Französisch zu Spanisch. Er folgt RFC 7234 und wurde um
  zwei Punkte ergänzt, in denen RFC 9111 mehr erlaubt: Ein privater Cache darf eine Antwort speichern, weil sie
  `private` ist (§3), und ein Cache darf einer Antwort ohne ausdrückliche Dauer eine eigene geben (§4.2.2), was er nur
  anhand von `Last-Modified` tut.
- **Mit den Diensten von tower-http.**
  - `ServeDir` aus 0.6.11 mit einer vorkomprimierten Datei ergibt `MissingVary` für `Accept-Encoding`: Jeder Cache darf
    eine Anfrage ohne diesen Header mit den gzip-Bytes beantworten.
  - `ServeDir` aus 0.7.1 nennt `Accept-Encoding` in seinem `200 OK`, aber nicht in seinem `304 Not Modified`:
    `NotModifiedVary`.
  - `CompressionLayer` besteht, ebenso `CorsLayer`, wenn es den Origin zurückspiegelt; mit `.vary([])` ergibt es
    `MissingVary` für `Origin`.
- **Mit einem `Router` von axum 0.8** und einem `String` als Body, wie oben unter Verwendung.
- **Regeln, einzeln verletzt**, mit der genauen Meldung zu jeder (32 Tests), und Fehler (6). Darunter sind Fälle, die
  nie ein Problem sind: eine Seite, die sich alle n Anfragen ändert, für n von 1 bis 60; eine, die zufällig aus 2, 3
  oder 5 Versionen wählt, je 300-mal; und eine, die reihum 2 oder 3 zeigt und alle n Anfragen wechselt, von jeder
  Stelle der Runde aus (9.150 Fälle).
- **112 absichtliche Fehler** im eigenen Code, etwa `Cache-Control` auch an Kommas in Anführungszeichen zu trennen,
  zu vergessen, dass ein `206` gespeichert werden darf, oder eine Anfrage nicht ein drittes Mal zu senden: Die Tests
  finden alle bis auf einen, der nur ändert, wie viele Anfragen erneut gesendet werden.

## Bevor du es verwendest

- **Es sieht nur die Header und Werte, die es ausprobiert.** Eine Antwort, die sich mit einem Header ändert, der nicht
  auf der Liste steht, oder nur mit einem Wert, der nicht ausprobiert wurde, bleibt unbemerkt. `Cookie` wird nur auf
  Wunsch ausprobiert, denn nur der Dienst weiß, auf welches Cookie es ankommt:
  `.try_header("cookie", ["session=a"])`.
- **Es prüft RFC 9111, nicht einen bestimmten Cache.** Manche Caches ignorieren `Vary` oder beachten es nur bei einigen
  Headern; manche speichern weniger, als RFC 9111 erlaubt. Ein Dienst, der den Test besteht, ist in Ordnung für einen
  Cache, der die Regeln einhält. Wo RFC 9111 einem Cache erlaubt, mehr zu speichern, geht es von einem Cache aus, der
  das tut: `must-understand` mit einem Statuscode, den RFC 9110 definiert, und `private` mit Header-Namen, das den Rest
  einem gemeinsam genutzten Cache überlässt. Von den Headern für eine bestimmte Art von Cache (RFC 9213) liest es nur
  `CDN-Cache-Control`. `stale-if-error` (RFC 5861 §4), mit dem ein Cache bei einem Fehler des Servers eine veraltete
  Antwort geben darf, wird nicht berücksichtigt.
- **Es sagt nicht, wenn `Vary` zu viel nennt.** Das kostet Treffer im Cache, gibt aber niemandem die falsche Antwort.
- **`Authorization`, `Range` und die Header für bedingte Anfragen werden nie ausprobiert**: Sie brauchen kein `Vary`
  (RFC 9110 §12.5.5), denn ein Cache beantwortet Bereiche und Bedingungen aus der Antwort, die er gespeichert hat
  (RFC 9111 §3.3, §3.4, §4.3.2).
- **Es sendet echte Anfragen**: zwei für jeden Wert, eine weitere für die, die ein Problem ergäben, bis zu 10 mehr, wenn
  sich der Dienst von selbst ändert, und ein paar mit `If-None-Match` oder `If-Modified-Since`. Mit den
  Standardeinstellungen mindestens 24 für eine URL. Nur `GET` und `HEAD`.
- **Der Body jeder Antwort wird ganz in den Speicher gelesen**, bis zu 16 MiB (mit `.limit()` änderst du das).
- **Eine URL auf einmal.** Weiterleitungen folgt es nicht.

## Minimal unterstützte Rust-Version

Rust 1.88.

## Mitwirken

Fehlerberichte, Ideen und Pull Requests sind willkommen. Lies zuerst [CONTRIBUTING.md](../CONTRIBUTING.md) und
nutze die [Discussions](https://github.com/fernandodilland/varycheck/discussions) für Fragen.

## Lizenz

[varycheck](https://github.com/fernandodilland/varycheck) wird unter der [MIT-Lizenz](../LICENSE) veröffentlicht.
Copyright (c) 2026 [Fernando Dilland](https://github.com/fernandodilland).
