# varycheck

[English](../README.md) · **Español** · [Português](README.pt-BR.md) · [Français](README.fr.md) · [Deutsch](README.de.md) · [日本語](README.ja.md) · [简体中文](README.zh-CN.md)

[![Software License](https://img.shields.io/badge/license-MIT-brightgreen.svg?style=social)](../LICENSE)
[![crates.io version](https://img.shields.io/crates/v/varycheck?style=social&logo=rust)](https://crates.io/crates/varycheck)
[![crates.io downloads](https://img.shields.io/crates/d/varycheck?style=social&logo=rust)](https://crates.io/crates/varycheck)
[![docs.rs](https://img.shields.io/docsrs/varycheck?style=social&logo=docsdotrs)](https://docs.rs/varycheck)
[![CI](https://img.shields.io/github/actions/workflow/status/fernandodilland/varycheck/ci.yml?style=social&logo=githubactions&label=CI)](https://github.com/fernandodilland/varycheck/actions/workflows/ci.yml)

Comprueba que un servicio de [tower](https://docs.rs/tower), como un `Router` de axum,
nombre en `Vary` los campos de la petición que cambian su respuesta, para que ninguna caché
le dé a una petición la respuesta de otra.

Un servidor que elige gzip por `Accept-Encoding`, un idioma por `Accept-Language` o un
origen permitido por `Origin` tiene que decirlo en `Vary` (RFC 9110 §12.5.5). Si no lo
dice, una caché (una CDN, un proxy, el navegador) guarda la primera respuesta y se la da a
la siguiente petición: la página en español a quien la pidió en inglés, gzip a un cliente
que no sabe leerlo, el encabezado de CORS de un sitio a otro, que entonces el navegador
bloquea. En las pruebas no se ve, porque ahí no hay caché. `ServeDir` de tower-http no
mandaba `Vary` con archivos precomprimidos hasta la 0.7
([tower-http#692](https://github.com/tower-rs/tower-http/pull/692)).

```text
GET /: 1 problem (28 requests)
- accept-language changes the response, but Vary does not name it:
  body, content-language change with accept-language: es: any cache may give the response to either request to the other, without asking the server (max-age=60)
```

Ese es el reporte de una página que elige su idioma y que las cachés guardan un minuto
([`examples/language.rs`](../examples/language.rs)). Con `Vary: accept-language`, sale
`GET /: no problems (24 requests)`.

## Uso

```sh
cargo add --dev varycheck
```

En una prueba:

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

(«Accept, Accept-Encoding, Accept-Language y Origin, cada uno con algunos valores», y «otros campos, u otros
valores»)

El cuerpo de la petición se vuelve a mandar en cada petición, así que tiene que ser
`Clone`: un `String` o un `Full<Bytes>` para axum, o `()` para un `service_fn` que no lo
lee.

## Qué revisa

Por cada campo que prueba, y cada valor, manda la petición con ese valor, y también sin el
campo si la petición lo traía. Manda cada petición dos veces, y lo que cambia entre dos
peticiones iguales (un cuerpo con la hora) no se compara. Las peticiones cuyas respuestas
harían un problema se mandan una vez más, después de todas las demás, para que lo que
cambia con el tiempo, como un reloj en segundos, se vea donde sea que cambie. Cuando
alguna petición ya dio dos respuestas distintas, se vuelven a mandar, hasta 10 veces,
mientras sigan diferentes en esa parte: una página que elige al azar entre pocas, como una
prueba A/B o un anuncio que rota, puede dar la misma tres veces. Compara el estado, el
cuerpo, y `Content-Type`, `Content-Encoding`, `Content-Language`, `Content-Location`,
`Location`, `Access-Control-Allow-Origin` y `Access-Control-Allow-Credentials`: cada
respuesta con la de la petición como se dio, y con las otras del mismo campo.

| Problema | Regla | Qué sale mal |
|---|---|---|
| `MissingVary`: un campo cambia la respuesta, y `Vary` no lo nombra | RFC 9110 §12.5.5, RFC 9111 §4.1 | Una caché le da una respuesta a la otra petición: sin preguntarle al servidor, mientras la respuesta está vigente, o después de preguntarle y recibir `304 Not Modified` |
| `SharedEtag`: dos respuestas con distinto contenido tienen el mismo `ETag` fuerte | RFC 9110 §8.8.1, §8.8.3.3 | A una caché que le pregunta al servidor por una de ellas le dicen que la otra sigue buena |
| `NotModifiedVary`: un `304 Not Modified` no trae el `Vary` del `200 OK` | RFC 9110 §15.4.5, un MUST | |

Un `MissingVary` dice qué cachés (compartidas, privadas, una CDN que lee
`CDN-Cache-Control` de RFC 9213, o cualquiera), y cómo: por el tiempo que dice la
respuesta, también ya vencida si `stale-while-revalidate` (RFC 5861) lo permite, o por un
tiempo que la caché pone, como RFC 9111 §4.2.2 le permite cuando la respuesta no da
ninguno. Una respuesta que ninguna caché puede guardar, o por la que toda caché tiene que
preguntar y a la que el servidor nunca contesta con un `304` para la otra petición, no es
un problema. Una respuesta a una petición con `Authorization` se guarda solo como RFC 9111
§3.5 lo permite.

## Cómo se prueba

- **Contra una caché independiente,**
  [http-cache-semantics](https://crates.io/crates/http-cache-semantics) 2.1.1, que solo se
  usa en las pruebas. En 3,000 servicios al azar (proptest), que eligen un idioma o no,
  con la misma página para dos idiomas o no, con o sin `Vary`, también solo en algunas de
  sus respuestas, con 11 valores de `Cache-Control`, `ETag` o `Last-Modified`, y un
  servidor que contesta peticiones condicionales o no, y en otros 3,000 que eligen un
  idioma: los campos que nombra `MissingVary` son aquellos en los que esa caché,
  compartida o privada, le da la respuesta guardada para una petición a otra,
  preguntándole al servidor o sin preguntar. De 3,000 servicios hechos igual, en 1,469 esa
  caché da una respuesta equivocada, en 249 de ellos solo después de preguntar; de 3,000
  de los segundos, en 98 solo entre dos peticiones que no son la que se dio, como del
  francés al español. Sigue RFC 7234, y se le agregan dos puntos en los que RFC 9111
  permite más: una caché privada puede guardar una respuesta porque es `private` (§3), y
  una caché puede darle un tiempo propio a una respuesta que no trae uno explícito
  (§4.2.2), que ella solo hace a partir de `Last-Modified`.
- **Con los servicios de tower-http.**
  - `ServeDir` de la 0.6.11 con un archivo precomprimido da `MissingVary` por
    `Accept-Encoding`: cualquier caché puede darle los bytes en gzip a una petición sin él.
  - `ServeDir` de la 0.7.1 nombra `Accept-Encoding` en su `200 OK`, pero no en su
    `304 Not Modified`: `NotModifiedVary`.
  - `CompressionLayer` pasa, y también `CorsLayer` que refleja el origen; con
    `.vary([])`, da `MissingVary` por `Origin`.
- **Con un `Router` de axum 0.8**, con un cuerpo `String`, como en el uso de arriba.
- **Reglas rotas una por una**, con el mensaje exacto de cada una (32 pruebas), y errores
  (6). Entre ellas, estas nunca son un problema: una página que cambia cada n peticiones,
  con n de 1 a 60; una que elige al azar entre 2, 3 o 5 versiones, 300 veces cada una; y una
  que da vueltas entre 2 o 3, cambiando cada n peticiones, desde cada punto de la vuelta
  (9,150 casos).
- **112 errores puestos a propósito** en su propio código, como separar `Cache-Control` en
  las comas que van dentro de comillas, olvidar que un `206` se puede guardar, o no mandar
  una petición por tercera vez: las pruebas los detectan todos menos uno, que solo cambia
  cuántas peticiones se vuelven a mandar.

## Antes de usarla

- **Solo ve los campos y valores que prueba.** Una respuesta que cambia con un campo que
  no está en la lista, o solo con un valor que no se probó, no se ve. `Cookie` no se prueba
  si no se pide, porque solo el servicio sabe qué cookie importa:
  `.try_header("cookie", ["session=a"])`.
- **Revisa RFC 9111, no una caché en particular.** Algunas cachés ignoran `Vary`, o lo
  siguen solo para algunos campos; algunas guardan menos de lo que RFC 9111 permite. Un
  servicio que pasa está bien para una caché que sigue las reglas. Donde RFC 9111 deja a
  una caché guardar más, toma la caché que lo hace: `must-understand` con un código de
  estado que RFC 9110 define, y `private` con nombres de campos, que deja el resto a una
  caché compartida. De los campos para una clase de caché (RFC 9213), solo lee
  `CDN-Cache-Control`. `stale-if-error` (RFC 5861 §4), que deja a una caché dar una
  respuesta vencida cuando el servidor falla, no se toma en cuenta.
- **No avisa cuando `Vary` nombra de más.** Eso le cuesta aciertos a la caché, pero a nadie
  le da la respuesta equivocada.
- **`Authorization`, `Range` y los campos condicionales nunca se prueban**: no necesitan
  `Vary` (RFC 9110 §12.5.5), porque una caché contesta los rangos y las condiciones con la
  respuesta que guardó (RFC 9111 §3.3, §3.4, §4.3.2).
- **Manda peticiones de verdad**: dos por cada valor, una más por las que harían un
  problema, hasta 10 más si el servicio cambia solo, y algunas más con `If-None-Match` o
  `If-Modified-Since`. Con lo de costumbre, al menos 24 por URL. Solo `GET` y `HEAD`.
- **Cada cuerpo de respuesta se lee completo, en memoria**, hasta 16 MiB (`.limit()` lo
  cambia).
- **Una URL a la vez.** No sigue redirecciones.

## Versión mínima de Rust

Rust 1.88.

## Contribuir

Los reportes de errores, las ideas y los pull requests son bienvenidos. Lee primero
[CONTRIBUTING.md](../CONTRIBUTING.md), y usa
[Discussions](https://github.com/fernandodilland/varycheck/discussions) para preguntas.

## Licencia

[varycheck](https://github.com/fernandodilland/varycheck) se publica con la [licencia MIT](../LICENSE).
Copyright (c) 2026 [Fernando Dilland](https://github.com/fernandodilland).
