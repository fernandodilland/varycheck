# varycheck

[English](../README.md) · [Español](README.es.md) · [Português](README.pt-BR.md) · **Français** · [Deutsch](README.de.md) · [日本語](README.ja.md) · [简体中文](README.zh-CN.md)

[![Software License](https://img.shields.io/badge/license-MIT-brightgreen.svg?style=social)](../LICENSE)
[![crates.io version](https://img.shields.io/crates/v/varycheck?style=social&logo=rust)](https://crates.io/crates/varycheck)
[![crates.io downloads](https://img.shields.io/crates/d/varycheck?style=social&logo=rust)](https://crates.io/crates/varycheck)
[![docs.rs](https://img.shields.io/docsrs/varycheck?style=social&logo=docsdotrs)](https://docs.rs/varycheck)
[![CI](https://img.shields.io/github/actions/workflow/status/fernandodilland/varycheck/ci.yml?style=social&logo=githubactions&label=CI)](https://github.com/fernandodilland/varycheck/actions/workflows/ci.yml)

Vérifie qu'un service [tower](https://docs.rs/tower), comme un `Router` d'axum, nomme dans `Vary` les en-têtes
de la requête qui changent sa réponse, pour qu'aucun cache ne donne à une requête la réponse d'une autre.

Un serveur qui choisit gzip d'après `Accept-Encoding`, une langue d'après `Accept-Language` ou une origine
autorisée d'après `Origin` doit le dire dans `Vary` (RFC 9110 §12.5.5). S'il ne le fait pas, un cache (un CDN,
un proxy, le navigateur) garde la première réponse et la donne à la requête suivante : la page en espagnol à
quelqu'un qui l'a demandée en anglais, du gzip à un client qui ne sait pas le lire, l'en-tête CORS d'un site à
un autre, que le navigateur bloque alors. Les tests ne le voient pas, car ils n'ont pas de cache. `ServeDir`
de tower-http n'envoyait pas de `Vary` avec les fichiers précompressés avant la version 0.7
([tower-http#692](https://github.com/tower-rs/tower-http/pull/692)).

```text
GET /: 1 problem (28 requests)
- accept-language changes the response, but Vary does not name it:
  body, content-language change with accept-language: es: any cache may give the response to either request to the other, without asking the server (max-age=60)
```

C'est le rapport sur une page qui choisit sa langue et que les caches gardent une minute
([`examples/language.rs`](../examples/language.rs)). Avec `Vary: accept-language`, on obtient
`GET /: no problems (24 requests)`.

## Utilisation

```sh
cargo add --dev varycheck
```

Dans un test :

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

(« Accept, Accept-Encoding, Accept-Language et Origin, chacun avec quelques valeurs », et « D'autres en-têtes,
ou d'autres valeurs »)

Le corps est envoyé de nouveau avec chaque requête, il doit donc être `Clone` : une `String` ou un
`Full<Bytes>` pour axum, ou `()` pour un `service_fn` qui ne le lit pas.

## Ce qu'il vérifie

Pour chaque en-tête à essayer, et pour chaque valeur, il envoie la requête avec cette valeur, et aussi sans
l'en-tête si la requête l'avait. Il envoie chaque requête deux fois, et ce qui change entre deux requêtes
identiques (un corps qui contient l'heure) n'est pas comparé. Les requêtes dont les réponses poseraient
problème sont envoyées une fois de plus, après toutes les autres, pour que ce qui change avec le temps, comme
une horloge à la seconde, soit repéré quel que soit le moment où cela change. Quand une requête a déjà donné
deux réponses différentes, elles sont envoyées de nouveau, jusqu'à 10 fois, tant qu'elles diffèrent encore sur
ce point : une page qui choisit au hasard parmi quelques versions, comme un test A/B ou une publicité qui
tourne, peut donner trois fois la même. Il compare le statut, le corps, et `Content-Type`, `Content-Encoding`,
`Content-Language`, `Content-Location`, `Location`, `Access-Control-Allow-Origin` et
`Access-Control-Allow-Credentials` : chaque réponse avec celle de la requête telle que vous l'avez donnée, et
avec les autres réponses pour le même en-tête.

| Problème | Règle | Ce qui tourne mal |
|---|---|---|
| `MissingVary` : un en-tête change la réponse, et `Vary` ne le nomme pas | RFC 9110 §12.5.5, RFC 9111 §4.1 | Un cache donne la réponse d'une requête à l'autre requête : sans interroger le serveur, tant que la réponse est fraîche, ou après l'avoir interrogé et avoir reçu `304 Not Modified` |
| `SharedEtag` : deux réponses au contenu différent ont le même `ETag` fort | RFC 9110 §8.8.1, §8.8.3.3 | Un cache qui interroge le serveur sur l'une d'elles apprend que l'autre est toujours valable |
| `NotModifiedVary` : un `304 Not Modified` ne contient pas le `Vary` du `200 OK` | RFC 9110 §15.4.5, un MUST | |

Un `MissingVary` dit quels caches sont concernés (partagés, privés, un CDN qui lit `CDN-Cache-Control` de la
RFC 9213, ou n'importe lequel), et comment : aussi longtemps que le dit la réponse, même une fois périmée si
`stale-while-revalidate` (RFC 5861) le permet, ou pendant une durée choisie par le cache, ce que la RFC 9111
§4.2.2 lui permet quand la réponse n'en donne aucune. Une réponse qu'aucun cache ne peut stocker, ou pour
laquelle tout cache doit interroger le serveur sans que celui-ci réponde jamais `304` à l'autre requête, n'est
pas un problème. La réponse à une requête avec `Authorization` n'est stockée que dans les cas permis par la
RFC 9111 §3.5.

## Comment il est testé

- **Par comparaison avec un cache indépendant,**
  [http-cache-semantics](https://crates.io/crates/http-cache-semantics) 2.1.1, utilisé seulement dans les
  tests. Sur 3 000 services aléatoires (proptest), qui choisissent une langue ou non, avec la même page pour
  deux langues ou non, avec ou sans `Vary`, parfois sur certaines de leurs réponses seulement, avec 11 valeurs
  de `Cache-Control`, `ETag` ou `Last-Modified`, et un serveur qui répond ou non aux requêtes conditionnelles,
  et sur 3 000 autres qui choisissent une langue : les en-têtes que nomme `MissingVary` sont ceux pour
  lesquels ce cache, partagé ou privé, donne à une requête la réponse stockée pour une autre, en interrogeant
  le serveur ou non. Sur 3 000 services faits de la même façon, 1 469 reçoivent une mauvaise réponse de ce
  cache, dont 249 seulement après avoir interrogé le serveur ; sur 3 000 du second type, 98 seulement entre
  deux requêtes autres que celle de départ, par exemple du français à l'espagnol. Il suit la RFC 7234, et deux
  points où la RFC 9111 permet davantage lui sont ajoutés : un cache privé peut stocker une réponse parce
  qu'elle est `private` (§3), et un cache peut choisir lui-même la durée d'une réponse qui n'en donne pas
  explicitement (§4.2.2), ce qu'il ne fait qu'à partir de `Last-Modified`.
- **Sur les services de tower-http.**
  - `ServeDir` de la 0.6.11 avec un fichier précompressé donne `MissingVary` pour `Accept-Encoding` :
    n'importe quel cache peut donner les octets gzip à une requête sans cet en-tête.
  - `ServeDir` de la 0.7.1 nomme `Accept-Encoding` dans son `200 OK`, mais pas dans son `304 Not Modified` :
    `NotModifiedVary`.
  - `CompressionLayer` réussit, de même que `CorsLayer` quand il renvoie l'origine reçue ; avec `.vary([])`,
    il donne `MissingVary` pour `Origin`.
- **Sur un `Router` d'axum 0.8**, avec un corps `String`, comme dans l'exemple ci-dessus.
- **Des règles enfreintes une par une**, avec le message exact de chacune (32 tests), et des erreurs (6).
  Parmi ces tests, voici ce qui n'est jamais un problème : une page qui change toutes les n requêtes, pour n
  de 1 à 60 ; une qui choisit au hasard parmi 2, 3 ou 5 versions, 300 fois chacune ; et une qui en fait
  défiler 2 ou 3, en changeant toutes les n requêtes, à partir de chaque point du cycle (9 150 cas).
- **112 erreurs introduites exprès** dans son propre code, comme découper `Cache-Control` aussi aux virgules
  placées entre guillemets, oublier qu'un `206` peut être stocké, ou ne pas envoyer une requête une troisième
  fois : les tests les détectent toutes sauf une, qui ne change que le nombre de requêtes envoyées de nouveau.

## Avant de l'utiliser

- **Il ne voit que les en-têtes et les valeurs qu'il essaie.** Une réponse qui change avec un en-tête absent
  de la liste, ou seulement avec une valeur non essayée, n'est pas vue. `Cookie` n'est essayé que si vous le
  demandez, car seul le service sait quel cookie compte : `.try_header("cookie", ["session=a"])`.
- **Il vérifie la RFC 9111, pas un cache précis.** Certains caches ignorent `Vary`, ou ne le suivent que pour
  certains en-têtes ; d'autres stockent moins que ce que permet la RFC 9111. Un service qui réussit est
  correct pour un cache qui respecte les règles. Là où la RFC 9111 permet à un cache de stocker davantage, il
  considère le cache qui le fait : `must-understand` avec un code de statut défini par la RFC 9110, et
  `private` avec des noms d'en-têtes, qui laisse le reste à un cache partagé. Parmi les en-têtes destinés à un
  seul type de cache (RFC 9213), il ne lit que `CDN-Cache-Control`. `stale-if-error` (RFC 5861 §4), qui permet
  à un cache de donner une réponse périmée quand le serveur est en panne, n'est pas pris en compte.
- **Il ne dit pas quand `Vary` nomme trop d'en-têtes.** Le cache sert alors moins souvent, mais personne ne
  reçoit la mauvaise réponse.
- **`Authorization`, `Range` et les en-têtes conditionnels ne sont jamais essayés** : ils n'ont pas besoin de
  `Vary` (RFC 9110 §12.5.5), car un cache répond aux plages et aux conditions à partir de la réponse qu'il a
  stockée (RFC 9111 §3.3, §3.4, §4.3.2).
- **Il envoie de vraies requêtes** : deux pour chaque valeur, une de plus pour celles qui poseraient problème,
  jusqu'à 10 de plus si le service change tout seul, et quelques autres avec `If-None-Match` ou
  `If-Modified-Since`. Avec les valeurs par défaut, au moins 24 pour une URL. Seulement `GET` et `HEAD`.
- **Chaque corps de réponse est lu en entier, en mémoire**, jusqu'à 16 Mio (`.limit()` change cette limite).
- **Une URL à la fois.** Il ne suit pas les redirections.

## Version minimale de Rust prise en charge

Rust 1.88.

## Contribuer

Les signalements de bugs, les idées et les pull requests sont les bienvenus. Lisez d'abord
[CONTRIBUTING.md](../CONTRIBUTING.md), et utilisez les
[Discussions](https://github.com/fernandodilland/varycheck/discussions) pour vos questions.

## Licence

[varycheck](https://github.com/fernandodilland/varycheck) est distribué sous la [licence MIT](../LICENSE).
Copyright (c) 2026 [Fernando Dilland](https://github.com/fernandodilland).
