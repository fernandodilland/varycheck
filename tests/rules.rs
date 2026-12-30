//! Each rule, with a service that breaks it and one that keeps it, and the exact message.

mod common;

use std::sync::atomic::{AtomicUsize, Ordering};

use common::{answer, block_on, get, languages, serve, spanish};
use http::{Request, header};
use varycheck::{Check, Kind, Report};

fn kinds(report: &Report) -> Vec<Kind> {
    report
        .problems()
        .iter()
        .map(varycheck::Problem::kind)
        .collect()
}

/// A service that picks the language by `Accept-Language`, with these other fields.
fn by_language(fields: &'static [(&'static str, &'static str)]) -> Report {
    let service = serve(move |request| {
        let body = if spanish(request) { "hola" } else { "hello" };
        answer(200, fields, body)
    });
    block_on(languages().run(service, get())).unwrap()
}

#[test]
fn a_response_picked_by_a_field_that_vary_does_not_name_is_found() {
    let report = by_language(&[("cache-control", "max-age=60")]);
    assert_eq!(
        report.to_string(),
        "GET /: 1 problem (6 requests)\n\
         - accept-language changes the response, but Vary does not name it:\n  \
         body changes with accept-language: es: any cache may give the response to either \
         request to the other, without asking the server (max-age=60)"
    );
    assert_eq!(report.problems()[0].field().unwrap(), "accept-language");
    assert!(report.storable());
    // Twice each, and once more each before they are compared.
    assert_eq!(report.requests(), 6);
}

#[test]
fn a_response_that_names_the_field_in_vary_passes() {
    for vary in [
        &[("vary", "accept-language")][..],
        &[("vary", "Accept-Encoding, ACCEPT-LANGUAGE")],
        &[("vary", "accept-encoding"), ("vary", "accept-language")],
        &[("vary", "*")],
    ] {
        let fields: &'static [(&str, &str)] = Box::leak(
            [&[("cache-control", "max-age=60")], vary]
                .concat()
                .into_boxed_slice(),
        );
        let report = by_language(fields);
        assert!(report.is_ok(), "{report}");
    }
}

#[test]
fn vary_on_one_of_the_two_responses_is_not_enough() {
    // Names it only when the request has it, as if the field had been looked at only then.
    let service = serve(|request| {
        if spanish(request) {
            answer(
                200,
                &[("cache-control", "max-age=60"), ("vary", "accept-language")],
                "hola",
            )
        } else {
            answer(200, &[("cache-control", "max-age=60")], "hello")
        }
    });
    let report = block_on(languages().run(service, get())).unwrap();
    assert_eq!(
        report.problems()[0].to_string(),
        "accept-language changes the response, but Vary does not name it:\n  \
         body changes with accept-language: es: any cache may give the response to the request \
         without accept-language to the request with accept-language: es, without asking the \
         server (max-age=60)"
    );
}

#[test]
fn which_caches_may_give_it_and_for_how_long() {
    let cases: [(&[(&str, &str)], &str); 5] = [
        (
            &[("cache-control", "private, max-age=60")],
            "a private cache may give the response to either request to the other, without \
             asking the server (max-age=60)",
        ),
        (
            &[("cache-control", "s-maxage=60, max-age=0")],
            "a shared cache may give the response to either request to the other, without \
             asking the server (s-maxage=60)",
        ),
        (
            &[],
            "any cache may give the response to either request to the other, without asking \
             the server, for a lifetime of its own (RFC 9111 §4.2.2)",
        ),
        (
            &[
                ("date", "Wed, 21 Oct 2015 07:28:00 GMT"),
                ("expires", "Wed, 21 Oct 2015 07:29:00 GMT"),
            ],
            "any cache may give the response to either request to the other, without asking \
             the server (Expires, 60 s after Date)",
        ),
        (
            &[("cache-control", "public, max-age=30"), ("age", "10")],
            "any cache may give the response to either request to the other, without asking \
             the server (max-age=30)",
        ),
    ];
    for (fields, how) in cases {
        let fields: &'static [(&str, &str)] = Box::leak(fields.to_vec().into_boxed_slice());
        let report = by_language(fields);
        let message = report.problems()[0].to_string();
        assert!(message.ends_with(how), "{message}");
    }
}

#[test]
fn a_stale_response_is_given_without_asking_only_where_a_directive_allows_it() {
    let run = |cache_control: &'static str, age: &'static str| {
        let fields: &'static [(&str, &str)] =
            Box::leak(vec![("cache-control", cache_control), ("age", age)].into_boxed_slice());
        by_language(fields)
            .problems()
            .first()
            .map(ToString::to_string)
    };
    let how = "may give the response to either request to the other, without asking the \
               server (stale-while-revalidate=60)";
    for (cache_control, age, caches) in [
        // Stale at once, and then usable for a minute (RFC 5861 §3).
        (
            "max-age=0, stale-while-revalidate=60",
            "0",
            Some("any cache"),
        ),
        (
            "max-age=10, stale-while-revalidate=60",
            "69",
            Some("any cache"),
        ),
        // Past the window, or with nothing that allows it, only after asking.
        ("max-age=10, stale-while-revalidate=60", "70", None),
        ("max-age=0, stale-while-revalidate=0", "0", None),
        ("max-age=0", "0", None),
        // A directive that forbids it (RFC 9111 §4.2.4).
        (
            "max-age=0, must-revalidate, stale-while-revalidate=60",
            "0",
            None,
        ),
        (
            "max-age=0, proxy-revalidate, stale-while-revalidate=60",
            "0",
            Some("a private cache"),
        ),
    ] {
        let want = caches.map(|caches| format!("{caches} {how}"));
        let got = run(cache_control, age);
        assert_eq!(
            got.as_deref().map(|got| got.rsplit(": ").next().unwrap()),
            want.as_deref(),
            "{cache_control}, age {age}"
        );
    }
    // s-maxage implies proxy-revalidate in a shared cache (RFC 9111 §5.2.2.10); a private
    // cache ignores it, and takes a lifetime of its own.
    let got = run("s-maxage=0, stale-while-revalidate=60", "0").unwrap();
    assert!(
        got.ends_with(
            "a private cache may give the response to either request to the other, without \
             asking the server, for a lifetime of its own (RFC 9111 §4.2.2)"
        ),
        "{got}"
    );
}

#[test]
fn a_response_that_no_cache_gives_without_asking_and_has_no_validator_passes() {
    for fields in [
        &[("cache-control", "no-store")][..],
        &[("cache-control", "no-cache")],
        &[("cache-control", "max-age=0")],
        &[("cache-control", "max-age=soon")],
        &[("cache-control", "max-age=30"), ("age", "30")],
        &[("expires", "0")],
        &[
            ("date", "Wed, 21 Oct 2015 07:28:00 GMT"),
            ("expires", "Wed, 21 Oct 2015 07:28:00 GMT"),
        ],
    ] {
        let fields: &'static [(&str, &str)] = Box::leak(fields.to_vec().into_boxed_slice());
        let report = by_language(fields);
        assert!(report.is_ok(), "{fields:?}: {report}");
    }
}

#[test]
fn a_response_that_no_cache_may_store_says_so() {
    let report = by_language(&[("cache-control", "no-store")]);
    assert!(!report.storable());
    assert_eq!(
        report.to_string(),
        "GET /: no problems (4 requests)\n\
         note: no cache may store these responses, so none can be given to the wrong request"
    );
    // A 302 with no lifetime is not stored either; with one, it is.
    let found = |fields: &'static [(&'static str, &'static str)]| {
        let service = serve(move |request| {
            let body = if spanish(request) { "/es" } else { "/en" };
            answer(302, fields, body)
        });
        block_on(languages().run(service, get())).unwrap()
    };
    assert!(found(&[]).is_ok());
    assert!(!found(&[]).storable());
    assert_eq!(
        kinds(&found(&[("cache-control", "max-age=60")])),
        [Kind::MissingVary]
    );
}

/// Picks the language by `Accept-Language`, with no lifetime, and the same strong tag for
/// both languages; answers 304 when the tag matches.
fn same_tag(cache_control: &'static str, tag: &'static str) -> Report {
    let service = serve(move |request: &Request<()>| {
        let fields = [("cache-control", cache_control), ("etag", tag)];
        if request
            .headers()
            .get(header::IF_NONE_MATCH)
            .is_some_and(|t| t == tag)
        {
            return answer(304, &fields, "");
        }
        answer(
            200,
            &fields,
            if spanish(request) { "hola" } else { "hello" },
        )
    });
    block_on(languages().run(service, get())).unwrap()
}

#[test]
fn a_304_for_the_other_response_mixes_them_after_asking() {
    let report = same_tag("no-cache", "\"v1\"");
    assert_eq!(kinds(&report), [Kind::MissingVary, Kind::SharedEtag]);
    assert_eq!(
        report.problems()[0].to_string(),
        "accept-language changes the response, but Vary does not name it:\n  \
         body changes with accept-language: es: any cache may give the response to either \
         request to the other, after asking the server with if-none-match: \"v1\" and getting \
         304 Not Modified"
    );
    assert_eq!(
        report.problems()[1].to_string(),
        "the responses to the request as given and to the request with accept-language: es \
         have the same strong ETag \"v1\", but a different body"
    );
    // A weak tag may be shared, but the 304 still mixes them.
    let report = same_tag("no-cache", "W/\"v1\"");
    assert_eq!(kinds(&report), [Kind::MissingVary]);
}

#[test]
fn an_own_tag_for_each_response_keeps_them_apart_after_asking() {
    let service = serve(|request: &Request<()>| {
        let tag = if spanish(request) { "\"es\"" } else { "\"en\"" };
        let fields = [("cache-control", "no-cache"), ("etag", tag)];
        if request
            .headers()
            .get(header::IF_NONE_MATCH)
            .is_some_and(|t| t == tag)
        {
            return answer(304, &fields, "");
        }
        answer(
            200,
            &fields,
            if spanish(request) { "hola" } else { "hello" },
        )
    });
    let report = block_on(languages().run(service, get())).unwrap();
    assert!(report.is_ok(), "{report}");
}

#[test]
fn a_304_must_carry_the_vary_of_the_200() {
    let service = serve(|request: &Request<()>| {
        if request.headers().contains_key(header::IF_NONE_MATCH) {
            return answer(304, &[("etag", "\"a\"")], "");
        }
        let fields = [
            ("cache-control", "max-age=60"),
            ("etag", "\"a\""),
            ("vary", "accept-encoding"),
        ];
        answer(200, &fields, "same")
    });
    let report = block_on(Check::empty().run(service, get())).unwrap();
    assert_eq!(
        report.to_string(),
        "GET /: 1 problem (3 requests)\n\
         - the 304 Not Modified to the request as given with if-none-match: \"a\" has no Vary, \
         but the 200 OK has Vary: accept-encoding"
    );
}

#[test]
fn a_private_cache_stores_a_response_to_a_request_with_authorization() {
    let mut request = get();
    request
        .headers_mut()
        .insert(header::AUTHORIZATION, "Bearer abc".parse().unwrap());
    let run = |cache_control: &'static str| {
        let service = serve(move |request| {
            answer(
                200,
                &[("cache-control", cache_control)],
                if spanish(request) { "hola" } else { "hello" },
            )
        });
        let mut copy = Request::get("/").body(()).unwrap();
        *copy.headers_mut() = request.headers().clone();
        block_on(languages().run(service, copy)).unwrap().problems()[0].to_string()
    };
    assert!(run("max-age=60").contains("a private cache may give"));
    // Each of these lets a shared cache store it too (RFC 9111 §3.5).
    assert!(run("public, max-age=60").contains("any cache may give"));
    assert!(run("must-revalidate, max-age=60").contains("any cache may give"));
    assert!(run("s-maxage=60").contains("a shared cache may give"));
}

#[test]
fn what_changes_between_equal_requests_is_not_compared() {
    // The body has a counter in it; the language is in Content-Language.
    let count = AtomicUsize::new(0);
    let service = serve(move |request| {
        let n = count.fetch_add(1, Ordering::SeqCst);
        let language = if spanish(request) { "es" } else { "en" };
        let fields = [
            ("cache-control", "max-age=60"),
            ("content-language", language),
        ];
        answer(200, &fields, &format!("page {n}"))
    });
    let report = block_on(languages().run(service, get())).unwrap();
    assert_eq!(report.unstable(), ["body"]);
    // Twice each, once more: the body that changes makes no more rounds, as the language
    // did not change by itself.
    assert_eq!(report.requests(), 6);
    assert!(
        report.problems()[0]
            .to_string()
            .contains("content-language changes with accept-language: es:"),
        "{report}"
    );
    assert!(
        report
            .to_string()
            .ends_with("note: not compared, as they changed between equal requests: body")
    );
}

#[test]
fn a_field_that_the_request_has_is_also_tried_without_it() {
    let service = serve(|request| {
        answer(
            200,
            &[("cache-control", "max-age=60")],
            if spanish(request) { "hola" } else { "hello" },
        )
    });
    let mut request = get();
    request
        .headers_mut()
        .insert(header::ACCEPT_LANGUAGE, "es".parse().unwrap());
    let check = Check::empty().try_header("accept-language", ["es", "fr"]);
    let report = block_on(check.run(service, request)).unwrap();
    // As given, without it, and with "fr", twice each and once more: "es" is the one given.
    assert_eq!(report.requests(), 9);
    let message = report.problems()[0].to_string();
    assert!(
        message.contains("body changes without accept-language:"),
        "{message}"
    );
    assert!(
        message.contains("body changes with accept-language: fr:"),
        "{message}"
    );
}

#[test]
fn head_is_checked_by_its_header_fields() {
    let service = serve(|request| {
        let language = if spanish(request) { "es" } else { "en" };
        answer(
            200,
            &[
                ("cache-control", "max-age=60"),
                ("content-language", language),
            ],
            "",
        )
    });
    let request = Request::head("/").body(()).unwrap();
    let report = block_on(languages().run(service, request)).unwrap();
    assert!(
        report.to_string().starts_with("HEAD /: 1 problem"),
        "{report}"
    );
}

#[test]
fn an_origin_reflected_without_vary_is_found() {
    let service = serve(|request| {
        let mut fields = vec![("cache-control", "max-age=60")];
        let origin = request
            .headers()
            .get(header::ORIGIN)
            .map(|o| o.to_str().unwrap().to_owned());
        let origin: &'static str = origin.map_or("", |o| Box::leak(o.into_boxed_str()));
        if !origin.is_empty() {
            fields.push(("access-control-allow-origin", origin));
        }
        answer(200, &fields, "data")
    });
    let report = block_on(varycheck::check(service, get())).unwrap();
    assert_eq!(kinds(&report), [Kind::MissingVary]);
    assert_eq!(report.problems()[0].field().unwrap(), "origin");
    // Two values, each against the request as given, in both directions.
    assert_eq!(report.problems()[0].to_string().lines().count(), 3);
}

#[test]
fn the_fields_to_try_can_be_changed() {
    let service = serve(|request| {
        let partial = request.headers().contains_key("hx-request");
        answer(
            200,
            &[("cache-control", "max-age=60")],
            if partial { "<p>" } else { "<html>" },
        )
    });
    let check = Check::new().try_header("hx-request", ["true"]);
    let report = block_on(check.run(&mut { service }, get())).unwrap();
    assert_eq!(report.problems()[0].field().unwrap(), "hx-request");
    // Without the defaults, only hx-request is tried.
    let none = Check::new()
        .try_header("accept", Vec::<&str>::new())
        .try_header("accept-encoding", Vec::<&str>::new())
        .try_header("accept-language", Vec::<&str>::new())
        .try_header("origin", Vec::<&str>::new());
    let service = serve(|_| answer(200, &[], "same"));
    assert_eq!(block_on(none.run(service, get())).unwrap().requests(), 2);
    // Not even without it, when the request has it.
    let service = serve(|_| answer(200, &[], "same"));
    let request = Request::get("/")
        .header("origin", "https://a.example")
        .body(())
        .unwrap();
    assert_eq!(block_on(none.run(service, request)).unwrap().requests(), 2);
}

#[test]
fn some_statuses_are_stored_only_with_a_lifetime_or_a_directive() {
    let report = |status: u16, cache_control: &'static str| {
        let service = serve(move |request| {
            let language = if spanish(request) { "es" } else { "en" };
            answer(
                status,
                &[
                    ("cache-control", cache_control),
                    ("content-language", language),
                ],
                "",
            )
        });
        block_on(languages().run(service, get())).unwrap()
    };
    // 302 is not heuristically cacheable; public, or private in a private cache, store it.
    assert!(report(302, "must-revalidate").is_ok());
    assert!(
        report(302, "public").problems()[0]
            .to_string()
            .contains("any cache may give")
    );
    assert!(
        report(302, "private").problems()[0]
            .to_string()
            .contains("a private cache may give")
    );
    // 206 is, for a cache that understands it.
    assert_eq!(kinds(&report(206, "must-revalidate")), [Kind::MissingVary]);
    // A 304 or an informational status is never stored as a response of its own.
    assert!(report(304, "max-age=60").is_ok());
    assert!(report(103, "max-age=60").is_ok());
    // With must-understand, only a cache that knows the status code stores it (RFC 9111 §3).
    assert!(report(299, "must-understand, max-age=60").is_ok());
    assert!(!report(299, "max-age=60").is_ok());
    assert!(!report(426, "must-understand, no-store, max-age=60").is_ok());
}

#[test]
fn what_a_shared_cache_may_store_is_said_where_it_comes_from() {
    let message = |fields: &'static [(&'static str, &'static str)]| {
        by_language(fields).problems()[0].to_string()
    };
    assert!(
        message(&[("cache-control", "max-age=99999999999999999999999")])
            .ends_with("(max-age=99999999999999999999999)")
    );
    assert!(
        message(&[("cache-control", "private=\"set-cookie\", s-maxage=60")]).ends_with(
            "a shared cache may give the response to either request to the other, without \
             asking the server (s-maxage=60)"
        )
    );
    assert!(
        message(&[("cache-control", "private, s-maxage=60")]).ends_with(
            "a private cache may give the response to either request to the other, without \
             asking the server, for a lifetime of its own (RFC 9111 §4.2.2)"
        )
    );
}

#[test]
fn a_cdn_reads_cdn_cache_control_in_place_of_the_others() {
    let report = |cache_control: &'static str, cdn: &'static str| {
        let fields = Box::leak(
            vec![("cache-control", cache_control), ("cdn-cache-control", cdn)].into_boxed_slice(),
        );
        by_language(fields)
    };
    let message = |cache_control, cdn| report(cache_control, cdn).problems()[0].to_string();
    assert!(message("no-store", "max-age=60").ends_with(
        "a CDN that reads CDN-Cache-Control may give the response to either request to the \
             other, without asking the server (CDN-Cache-Control: max-age=60)"
    ));
    assert!(
        message("private", "max-age=60").contains("a CDN that reads CDN-Cache-Control may give")
    );
    assert!(message("max-age=60", "no-store").ends_with(
        "a private cache, or a shared cache that does not read CDN-Cache-Control, may give \
             the response to either request to the other, without asking the server \
             (max-age=60)"
    ));
    assert!(
        message("max-age=60", "private")
            .contains("a private cache, or a shared cache that does not read")
    );
    assert!(message("max-age=30", "max-age=60").ends_with(
        "any cache may give the response to either request to the other, without asking \
             the server (max-age=30; CDN-Cache-Control: max-age=60)"
    ));
    assert!(message("s-maxage=60, max-age=0", "no-store").ends_with(
        "a shared cache that does not read CDN-Cache-Control may give the response to \
             either request to the other, without asking the server (s-maxage=60)"
    ));
    assert!(message("private, max-age=60", "max-age=60").ends_with(
        "a private cache, or a CDN that reads CDN-Cache-Control, may give the response to \
             either request to the other, without asking the server (CDN-Cache-Control: \
             max-age=60; max-age=60)"
    ));
    // Expires is for the others only (RFC 9213 §2.2).
    let fields = &[
        ("date", "Wed, 21 Oct 2015 07:28:00 GMT"),
        ("expires", "Wed, 21 Oct 2015 07:29:00 GMT"),
        ("cdn-cache-control", "public"),
    ];
    assert!(
        by_language(fields).problems()[0]
            .to_string()
            .contains("a private cache, or a shared cache that does not read CDN-Cache-Control,")
    );
    // A Dictionary of Structured Fields (RFC 8941): what is not one is ignored.
    for cdn in [
        "Max-Age=60",
        "max-age=60,",
        "max-age=60,,private",
        "max-age= 60",
        "max-age=60;",
        "max-age=60;A=1",
        "max-age=6 0",
        "max-age=1234567890123456",
        "max-age=60, x=\"a\\b\"",
        "max-age=60, x=:YW#:",
        "max-age=60, x=:Y:",
        "max-age=60, x=:YWJjZ:",
        "max-age=60, x=:YW=:",
        "max-age=60, x=:Y===:",
        "max-age=60, x=:YWJj====:",
        "max-age=60, x=:Y=Jj:",
        "max-age=60, x=(a",
        "max-age=60, x=(a\"b\")",
        "max-age=60, x=1.2345",
        "",
        " ",
    ] {
        assert!(report("no-store", cdn).is_ok(), "{cdn:?}");
    }
    for cdn in [
        "max-age=60",
        " max-age=60 ",
        "max-age=60;a=1;b",
        "max-age=60, private=?0",
        "private, max-age=60, private=?0",
        "max-age=0, max-age=60",
        "max-age=60, x=(a \"b, c\";d 1.5);e=?1, y=:YWJj:, z=*t/x:y, w=-7",
        "max-age=60, x=:YQ==:, y=:YQ:, z=::",
        "max-age=60, x=\"a\\\"b\"",
    ] {
        let message = message("no-store", cdn);
        assert!(
            message.contains("a CDN that reads CDN-Cache-Control may give"),
            "{cdn:?}"
        );
    }
    // A String is not a number, and a true Boolean is the directive.
    assert!(report("no-store", "max-age=\"60\"").is_ok());
    assert!(report("no-store", "max-age=60, no-store=?1").is_ok());
    assert!(report("no-store", "max-age=60, private").is_ok());
    assert!(report("no-store", "max-age=60, private=?1").is_ok());
}

#[test]
fn a_body_that_changes_in_time_is_never_taken_for_a_change() {
    // The body changes every n requests, as the time in seconds changes on a server that
    // takes a while: the change falls anywhere among the requests of the check.
    for n in 1..=60 {
        for etag in [false, true] {
            let count = AtomicUsize::new(0);
            let service = serve(move |_| {
                let epoch = count.fetch_add(1, Ordering::SeqCst) / n;
                let mut fields = vec![("cache-control", "max-age=60")];
                if etag {
                    fields.push(("etag", "\"t\""));
                }
                answer(200, &fields, &format!("it is {epoch}"))
            });
            let report = block_on(varycheck::check(service, get())).unwrap();
            assert!(report.is_ok(), "{n}: {report}");
        }
    }
}

/// The same page whatever the request, with one of a few versions in its body, as told.
fn versions(pick: impl Fn() -> u64 + 'static) -> Report {
    let service = serve(move |_| {
        answer(
            200,
            &[("cache-control", "max-age=60")],
            &format!("ad {}", pick()),
        )
    });
    block_on(varycheck::check(service, get())).unwrap()
}

#[test]
fn a_page_that_picks_at_random_among_a_few_is_not_a_change() {
    // An A/B test that draws its version when there is no cookie, or an ad that rotates:
    // three equal responses come by chance. From a fixed sequence (splitmix64).
    let state = std::rc::Rc::new(std::cell::Cell::new(7_u64));
    let next = move || {
        let s = state.get().wrapping_add(0x9e37_79b9_7f4a_7c15);
        state.set(s);
        let z = (s ^ (s >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        let z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    };
    for k in [2, 3, 5] {
        for run in 0..300 {
            let next = next.clone();
            let report = versions(move || next() % k);
            assert!(report.is_ok(), "{k} versions, run {run}: {report}");
            assert_eq!(report.unstable(), ["body"]);
        }
    }
}

#[test]
fn a_page_that_cycles_among_a_few_is_not_a_change() {
    // It changes every n requests, from each place in the cycle.
    for versions_count in [2, 3] {
        for n in 1..=60 {
            for start in 0..n * versions_count {
                let count = std::cell::Cell::new(start);
                let report = versions(move || {
                    count.set(count.get() + 1);
                    count.get() / n % versions_count
                });
                assert!(
                    report.is_ok(),
                    "{versions_count}, every {n}, from {start}: {report}"
                );
            }
        }
    }
}

#[test]
fn responses_are_also_compared_with_each_other() {
    // French is the same page as the one asked without a language, but without Vary: a
    // cache keeps it and gives it to whoever asks for Spanish.
    let service = serve(|request: &Request<()>| {
        let language = request.headers().get(header::ACCEPT_LANGUAGE);
        let vary = [("cache-control", "max-age=60"), ("vary", "accept-language")];
        match language.map(http::HeaderValue::as_bytes) {
            Some(b"es") => answer(200, &vary, "hola"),
            Some(b"fr") => answer(200, &vary[..1], "hello"),
            _ => answer(200, &vary, "hello"),
        }
    });
    let check = Check::empty().try_header("accept-language", ["fr", "es"]);
    let report = block_on(check.run(service, get())).unwrap();
    assert_eq!(
        report.to_string(),
        "GET /: 1 problem (8 requests)\n\
         - accept-language changes the response, but Vary does not name it:\n  \
         body changes between the requests with accept-language: fr and with accept-language: \
         es: any cache may give the response to the request with accept-language: fr to the \
         request with accept-language: es, without asking the server (max-age=60)"
    );
    // What the one as given already says is not said again: that the response to French
    // or to Spanish is given to it, or that its response is given to Spanish.
    let lines = |pages: [&'static str; 3], varies: [bool; 3]| {
        let service = serve(move |request: &Request<()>| {
            let i = match request.headers().get(header::ACCEPT_LANGUAGE) {
                None => 0,
                Some(l) if l == "fr" => 1,
                Some(_) => 2,
            };
            let mut fields = vec![("cache-control", "max-age=60")];
            if varies[i] {
                fields.push(("vary", "accept-language"));
            }
            answer(200, &fields, pages[i])
        });
        let report = block_on(check.run(service, get())).unwrap();
        let message = report.problems()[0].to_string();
        assert!(!message.contains("between"), "{message}");
        message.lines().count() - 1
    };
    assert_eq!(lines(["hello", "salut", "hola"], [false; 3]), 2);
    assert_eq!(lines(["hello", "salut", "hola"], [true, false, false]), 2);
    assert_eq!(lines(["hello", "hello", "hola"], [false, false, true]), 1);
}

#[test]
fn directives_are_read_as_rfc_9111_writes_them() {
    for (cache_control, found) in [
        // Only the plain no-cache asks for every reuse.
        ("no-cache=\"set-cookie\", max-age=60", true),
        // A comma or an escaped quote inside a quoted argument ends nothing.
        ("max-age=60, ext=\"a, no-store, b\"", true),
        ("max-age=60, ext=\"a\\\", no-store, b\"", true),
        ("max-age=60, ext=\"a\", no-store", false),
        // The first max-age is the one used.
        ("max-age=60, max-age=0", true),
        ("Max-Age=0, max-age=60", false),
        // An argument may be quoted (RFC 9111 §5.2).
        ("max-age=\"60\"", true),
        // Too large is the largest there is (RFC 9111 §1.2.2); a sign is not a number.
        ("max-age=99999999999999999999999", true),
        ("max-age=+60", false),
        // Only the plain private keeps it out of a shared cache (RFC 9111 §5.2.2.7).
        ("private=\"set-cookie\", s-maxage=60", true),
        ("private, s-maxage=60", true),
        // A cache that knows the status code may store it in spite of no-store
        // (RFC 9111 §5.2.2.3).
        ("must-understand, no-store, max-age=60", true),
        ("no-store, max-age=60", false),
    ] {
        let fields: &'static [(&str, &str)] =
            Box::leak(vec![("cache-control", cache_control)].into_boxed_slice());
        assert_eq!(!by_language(fields).is_ok(), found, "{cache_control}");
    }
}

/// Picks the language, with the same strong tag for all, and `Content-Encoding` as asked.
fn tagged(check: &Check) -> Report {
    let service = serve(|request: &Request<()>| {
        let encoding = request
            .headers()
            .get(header::ACCEPT_ENCODING)
            .map(|e| e.to_str().unwrap());
        let mut fields = vec![
            ("vary", "accept-language, accept-encoding"),
            ("etag", "\"t\""),
        ];
        if let Some(encoding) = encoding {
            fields.push(("content-encoding", encoding));
        }
        let body = match request
            .headers()
            .get(header::ACCEPT_LANGUAGE)
            .map(http::HeaderValue::as_bytes)
        {
            Some(b"es") => "hola",
            Some(b"fr") => "salut",
            _ => "hello",
        };
        answer(200, &fields, body)
    });
    block_on(check.run(service, get())).unwrap()
}

#[test]
fn a_strong_tag_must_change_with_the_bytes() {
    // Three requests, three times each, and a conditional one each for the Vary of the 304.
    let report = tagged(&Check::empty().try_header("accept-language", ["es", "fr"]));
    assert_eq!(
        report.to_string(),
        "GET /: 1 problem (12 requests)\n\
         - the responses to the request as given and to the request with accept-language: es \
         have the same strong ETag \"t\", but a different body (and 2 more pairs)"
    );
    // The same bytes in another coding are another representation (RFC 9110 §8.8.3.3).
    let report = tagged(&Check::empty().try_header("accept-encoding", ["gzip"]));
    assert!(
        report.problems()[0]
            .to_string()
            .ends_with("but a different content-encoding")
    );
}

#[test]
fn a_tag_on_a_body_that_changes_by_itself_is_not_compared() {
    let count = AtomicUsize::new(0);
    let service = serve(move |_| {
        let n = count.fetch_add(1, Ordering::SeqCst);
        answer(200, &[("etag", "\"t\"")], &format!("page {n}"))
    });
    let report = block_on(languages().run(service, get())).unwrap();
    assert!(report.is_ok(), "{report}");
}

#[test]
fn the_names_in_vary_of_a_304_may_come_in_another_order_or_twice() {
    let service = serve(|request: &Request<()>| {
        if request.headers().contains_key(header::IF_NONE_MATCH) {
            return answer(
                304,
                &[
                    ("etag", "\"a\""),
                    ("vary", "Origin, accept-encoding"),
                    ("vary", "origin"),
                ],
                "",
            );
        }
        answer(
            200,
            &[("etag", "\"a\""), ("vary", "accept-encoding, origin")],
            "same",
        )
    });
    let report = block_on(Check::empty().run(service, get())).unwrap();
    assert!(report.is_ok(), "{report}");
}

#[test]
fn a_date_alone_is_asked_for_with_if_modified_since() {
    let service = serve(|request: &Request<()>| {
        let fields = [
            ("cache-control", "no-cache"),
            ("last-modified", common::LAST_MODIFIED),
        ];
        if request.headers().contains_key(header::IF_MODIFIED_SINCE) {
            return answer(304, &fields, "");
        }
        answer(
            200,
            &fields,
            if spanish(request) { "hola" } else { "hello" },
        )
    });
    let report = block_on(languages().run(service, get())).unwrap();
    assert!(
        report.problems()[0].to_string().ends_with(
            "after asking the server with if-modified-since: Wed, 21 Oct 2015 07:28:00 GMT and \
             getting 304 Not Modified"
        ),
        "{report}"
    );
}

#[test]
fn a_report_with_more_than_one_problem_counts_them() {
    // As given and with "es", three times each; one conditional request each way to mix
    // them; and one to see the Vary of the 304 of each.
    let report = same_tag("no-cache", "\"v1\"");
    assert!(
        report
            .to_string()
            .starts_with("GET /: 2 problems (10 requests)\n- "),
        "{report}"
    );
}

#[test]
fn each_way_is_told_when_they_differ() {
    // The Spanish page is private; the English one is for everyone.
    let service = serve(|request| {
        if spanish(request) {
            answer(200, &[("cache-control", "private, max-age=60")], "hola")
        } else {
            answer(200, &[("cache-control", "max-age=60")], "hello")
        }
    });
    let report = block_on(languages().run(service, get())).unwrap();
    assert_eq!(
        report.problems()[0].to_string(),
        "accept-language changes the response, but Vary does not name it:\n  \
         body changes with accept-language: es: any cache may give the response to the request \
         without accept-language to the request with accept-language: es, without asking the \
         server (max-age=60)\n  \
         body changes with accept-language: es: a private cache may give the response to the \
         request with accept-language: es to the request without accept-language, without \
         asking the server (max-age=60)"
    );
}

#[test]
fn a_status_that_changes_is_a_change() {
    let service = serve(|request| {
        let status = if spanish(request) { 404 } else { 200 };
        answer(status, &[("cache-control", "max-age=60")], "")
    });
    let report = block_on(languages().run(service, get())).unwrap();
    assert!(
        report.problems()[0]
            .to_string()
            .contains("status changes with accept-language: es:"),
        "{report}"
    );
}

#[test]
fn only_the_304_to_what_would_be_a_200_must_carry_its_vary() {
    let service = serve(|request: &Request<()>| {
        if request.headers().contains_key(header::IF_NONE_MATCH) {
            return answer(304, &[("etag", "\"gone\"")], "");
        }
        answer(
            404,
            &[("etag", "\"gone\""), ("vary", "accept-encoding")],
            "not here",
        )
    });
    let report = block_on(Check::empty().run(service, get())).unwrap();
    assert!(report.is_ok(), "{report}");
}
