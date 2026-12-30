# Changelog

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and
this project adheres to [Semantic Versioning](https://semver.org/).

## [Unreleased]

## [1.0.0] - 2026-12-30

First release.

### Added

- `check`, which sends a request to a tower service, then the same request with
  `Accept`, `Accept-Encoding`, `Accept-Language` or `Origin` changed, and finds the fields
  that change the response without being named in `Vary`, in a way that lets a cache of
  RFC 9111 give one response to the other request. Each response is compared with the one
  to the request as given and with the others for the same field, and the requests that
  would make a problem are sent again, so that what changes with time or by chance is not
  taken for a change. A CDN that reads `CDN-Cache-Control` (RFC 9213) is a cache of its own.
- `Check`, to try other request fields and values, and to set the longest body to read.
  `Authorization`, `Range` and the conditional fields are not tried, as they need no
  `Vary`.
- The same strong `ETag` on two different responses, and a `304 Not Modified` without the
  `Vary` of the `200 OK`, are found too.
- `Report`, `Problem`, `Kind` and `Error`.

[Unreleased]: https://github.com/fernandodilland/varycheck/compare/v1.0.0...HEAD
[1.0.0]: https://github.com/fernandodilland/varycheck/releases/tag/v1.0.0
