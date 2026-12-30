# varycheck

[English](../README.md) · [Español](README.es.md) · **Português** · [Français](README.fr.md) · [Deutsch](README.de.md) · [日本語](README.ja.md) · [简体中文](README.zh-CN.md)

[![Software License](https://img.shields.io/badge/license-MIT-brightgreen.svg?style=social)](../LICENSE)
[![crates.io version](https://img.shields.io/crates/v/varycheck?style=social&logo=rust)](https://crates.io/crates/varycheck)
[![crates.io downloads](https://img.shields.io/crates/d/varycheck?style=social&logo=rust)](https://crates.io/crates/varycheck)
[![docs.rs](https://img.shields.io/docsrs/varycheck?style=social&logo=docsdotrs)](https://docs.rs/varycheck)
[![CI](https://img.shields.io/github/actions/workflow/status/fernandodilland/varycheck/ci.yml?style=social&logo=githubactions&label=CI)](https://github.com/fernandodilland/varycheck/actions/workflows/ci.yml)

Verifica se um serviço do [tower](https://docs.rs/tower), como um `Router` do axum, cita no `Vary` os
cabeçalhos da requisição que mudam a sua resposta, para que nenhum cache entregue a uma requisição a resposta
de outra.

Um servidor que escolhe gzip pelo `Accept-Encoding`, um idioma pelo `Accept-Language` ou uma origem permitida
pelo `Origin` precisa dizer isso no `Vary` (RFC 9110 §12.5.5). Se não diz, um cache (uma CDN, um proxy, o
navegador) guarda a primeira resposta e a entrega à próxima requisição: a página em espanhol para quem pediu
em inglês, gzip para um cliente que não sabe lê-lo, o cabeçalho de CORS de um site para outro, que o navegador
então bloqueia. Os testes não veem isso, porque neles não há cache. O `ServeDir` do tower-http só passou a
enviar `Vary` com arquivos pré-comprimidos na 0.7
([tower-http#692](https://github.com/tower-rs/tower-http/pull/692)).

```text
GET /: 1 problem (28 requests)
- accept-language changes the response, but Vary does not name it:
  body, content-language change with accept-language: es: any cache may give the response to either request to the other, without asking the server (max-age=60)
```

Esse é o relatório de uma página que escolhe o idioma e que os caches guardam por um minuto
([`examples/language.rs`](../examples/language.rs)). Com `Vary: accept-language`, sai
`GET /: no problems (24 requests)`.

## Uso

```sh
cargo add --dev varycheck
```

Em um teste:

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

(“Accept, Accept-Encoding, Accept-Language e Origin, cada um com alguns valores”, e “Outros cabeçalhos, ou
outros valores”)

O corpo é enviado de novo em cada requisição, então precisa ser `Clone`: uma `String` ou um `Full<Bytes>` para
o axum, ou `()` para um `service_fn` que não o lê.

## O que ele verifica

Para cada cabeçalho a testar, e para cada valor, ele envia a requisição com esse valor, e também sem o
cabeçalho, se a requisição o tinha. Envia cada requisição duas vezes, e o que muda entre duas requisições
iguais (um corpo com a hora) não é comparado. As requisições cujas respostas dariam um problema são enviadas
mais uma vez, depois de todas as outras, para que o que muda com o tempo, como um relógio em segundos, seja
percebido, não importa quando mude. Quando alguma requisição já deu duas respostas diferentes, elas são
enviadas de novo, até 10 vezes, enquanto ainda forem diferentes nessa parte: uma página que escolhe ao acaso
entre poucas versões, como um teste A/B ou um anúncio que se alterna, pode dar a mesma três vezes. Ele compara
o status, o corpo e `Content-Type`, `Content-Encoding`, `Content-Language`, `Content-Location`, `Location`,
`Access-Control-Allow-Origin` e `Access-Control-Allow-Credentials`: cada resposta com a da requisição
original, e com as outras do mesmo cabeçalho.

| Problema | Regra | O que dá errado |
|---|---|---|
| `MissingVary`: um cabeçalho muda a resposta, e o `Vary` não o cita | RFC 9110 §12.5.5, RFC 9111 §4.1 | Um cache entrega a resposta de uma requisição à outra: sem perguntar ao servidor, enquanto a resposta ainda é válida, ou depois de perguntar e receber `304 Not Modified` |
| `SharedEtag`: duas respostas com conteúdo diferente têm o mesmo `ETag` forte | RFC 9110 §8.8.1, §8.8.3.3 | Um cache que pergunta ao servidor sobre uma delas fica sabendo que a outra continua válida |
| `NotModifiedVary`: um `304 Not Modified` não traz o `Vary` do `200 OK` | RFC 9110 §15.4.5, um MUST | |

Um `MissingVary` diz quais caches (compartilhados, privados, uma CDN que lê o `CDN-Cache-Control` da RFC 9213,
ou qualquer um), e como: pelo tempo que a resposta diz, também já expirada se o `stale-while-revalidate` (RFC
5861) permite, ou por um tempo que o próprio cache define, como a RFC 9111 §4.2.2 permite quando a resposta
não traz nenhum. Uma resposta que nenhum cache pode guardar, ou sobre a qual cada cache precisa perguntar ao
servidor, sem que este jamais responda `304` à outra requisição, não é um problema. A resposta a uma
requisição com `Authorization` só é guardada nos casos que a RFC 9111 §3.5 permite.

## Como é testado

- **Em comparação com um cache independente,** o
  [http-cache-semantics](https://crates.io/crates/http-cache-semantics) 2.1.1, usado só nos testes. Em 3.000
  serviços aleatórios (proptest), que escolhem um idioma ou não, com a mesma página para dois idiomas ou não,
  com ou sem `Vary`, às vezes só em algumas das respostas, com 11 valores de `Cache-Control`, `ETag` ou
  `Last-Modified`, e um servidor que responde a requisições condicionais ou não, e em mais 3.000 que escolhem
  um idioma: os cabeçalhos que o `MissingVary` cita são aqueles para os quais esse cache, compartilhado ou
  privado, entrega a uma requisição a resposta guardada para outra, perguntando ou não ao servidor. De 3.000
  serviços feitos da mesma forma, 1.469 recebem uma resposta errada desse cache, 249 deles só depois de
  perguntar; de 3.000 do segundo tipo, 98 só entre duas requisições que não são a original, como do francês
  para o espanhol. Ele segue a RFC 7234, e dois pontos em que a RFC 9111 permite mais foram acrescentados a
  ele: um cache privado pode guardar uma resposta porque ela é `private` (§3), e um cache pode definir o tempo
  de uma resposta que não traz um explícito (§4.2.2), o que ele só faz a partir de `Last-Modified`.
- **Com os serviços do tower-http.**
  - O `ServeDir` da 0.6.11 com um arquivo pré-comprimido dá `MissingVary` para `Accept-Encoding`: qualquer
    cache pode entregar os bytes em gzip a uma requisição sem esse cabeçalho.
  - O `ServeDir` da 0.7.1 cita `Accept-Encoding` no seu `200 OK`, mas não no seu `304 Not Modified`:
    `NotModifiedVary`.
  - O `CompressionLayer` passa, e também o `CorsLayer` que devolve a origem recebida; com `.vary([])`, ele dá
    `MissingVary` para `Origin`.
- **Com um `Router` do axum 0.8**, com um corpo `String`, como no exemplo acima.
- **Regras quebradas uma a uma**, com a mensagem exata de cada uma (32 testes), e erros (6). Entre esses
  testes, isto nunca é um problema: uma página que muda a cada n requisições, com n de 1 a 60; uma que escolhe
  ao acaso entre 2, 3 ou 5 versões, 300 vezes cada; e uma que percorre 2 ou 3 em ciclo, mudando a cada n
  requisições, a partir de cada ponto do ciclo (9.150 casos).
- **112 erros introduzidos de propósito** no próprio código, como dividir o `Cache-Control` também nas
  vírgulas que estão entre aspas, esquecer que um `206` pode ser guardado, ou não enviar uma requisição pela
  terceira vez: os testes detectam todos menos um, que só muda quantas requisições são enviadas de novo.

## Antes de usar

- **Ele só vê os cabeçalhos e os valores que testa.** Uma resposta que muda com um cabeçalho que não está na
  lista, ou só com um valor que não foi testado, não é vista. `Cookie` só é testado se você pedir, porque só o
  serviço sabe qual cookie importa: `.try_header("cookie", ["session=a"])`.
- **Ele verifica a RFC 9111, não um cache específico.** Alguns caches ignoram o `Vary`, ou o seguem só para
  alguns cabeçalhos; outros guardam menos do que a RFC 9111 permite. Um serviço que passa está certo para um
  cache que cumpre as regras. Onde a RFC 9111 deixa um cache guardar mais, ele considera o cache que faz isso:
  `must-understand` com um código de status que a RFC 9110 define, e `private` com nomes de cabeçalhos, que
  deixa o resto para um cache compartilhado. Dos cabeçalhos para um só tipo de cache (RFC 9213), ele lê apenas
  o `CDN-Cache-Control`. O `stale-if-error` (RFC 5861 §4), que deixa um cache entregar uma resposta expirada
  quando o servidor falha, não é levado em conta.
- **Ele não avisa quando o `Vary` cita cabeçalhos demais.** Com isso o cache é menos aproveitado, mas ninguém
  recebe a resposta errada.
- **`Authorization`, `Range` e os cabeçalhos condicionais nunca são testados**: eles não precisam de `Vary`
  (RFC 9110 §12.5.5), porque um cache responde aos intervalos e às condições a partir da resposta que guardou
  (RFC 9111 §3.3, §3.4, §4.3.2).
- **Ele envia requisições de verdade**: duas para cada valor, mais uma para as que dariam um problema, até 10
  a mais se o serviço muda sozinho, e mais algumas com `If-None-Match` ou `If-Modified-Since`. Com os valores
  padrão, pelo menos 24 para uma URL. Só `GET` e `HEAD`.
- **Cada corpo de resposta é lido inteiro, na memória**, até 16 MiB (`.limit()` muda esse valor).
- **Uma URL de cada vez.** Ele não segue redirecionamentos.

## Versão mínima de Rust suportada

Rust 1.88.

## Como contribuir

Relatos de bugs, ideias e pull requests são bem-vindos. Leia primeiro o [CONTRIBUTING.md](../CONTRIBUTING.md)
e use as [Discussions](https://github.com/fernandodilland/varycheck/discussions) para perguntas.

## Licença

O [varycheck](https://github.com/fernandodilland/varycheck) é distribuído sob a [licença MIT](../LICENSE).
Copyright (c) 2026 [Fernando Dilland](https://github.com/fernandodilland).
