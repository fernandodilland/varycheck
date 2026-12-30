//! The check against an independent cache, on services made at random.

mod common;

use std::collections::BTreeSet;

use common::{CACHE_CONTROL, ETAGS, Model, VARY, block_on, check, get, oracle, wrongs};
use http::{HeaderMap, HeaderValue, Request, header};
use proptest::prelude::*;
use proptest::strategy::ValueTree;
use proptest::test_runner::TestRunner;
use varycheck::Kind;

fn model() -> impl Strategy<Value = Model> {
    (
        any::<[bool; 3]>(),
        proptest::array::uniform3(0..2_u8),
        proptest::array::uniform3(proptest::bool::weighted(0.4)),
        any::<bool>(),
        proptest::sample::subsequence(VARY.to_vec(), 0..=2),
        any::<bool>(),
        proptest::sample::select(CACHE_CONTROL.to_vec()),
        proptest::sample::select(vec![200_u16, 200, 200, 404, 302]),
        proptest::sample::select(ETAGS.to_vec()),
        any::<[bool; 3]>(),
    )
        .prop_map(
            |(
                picks,
                pages,
                unvaried,
                language,
                vary,
                vary_when_present,
                cache_control,
                status,
                etag,
                flags,
            )| {
                Model {
                    picks,
                    pages,
                    unvaried,
                    language,
                    vary,
                    vary_when_present,
                    cache_control,
                    status,
                    etag,
                    last_modified: flags[0],
                    conditional: flags[1],
                    vary_in_304: flags[2],
                }
            },
        )
}

/// Services that pick a language, with `Vary: accept-language` on some of their responses
/// only: where a response may be given wrongly between two requests that are not the one
/// as given.
fn by_language() -> impl Strategy<Value = Model> {
    model().prop_map(|mut model| {
        model.picks = [true, false, false];
        model.vary = vec!["accept-language"];
        model.vary_when_present = false;
        model
    })
}

fn missing(model: &Model, request: Request<()>) -> BTreeSet<String> {
    let report = block_on(check().run(model.service(), request)).unwrap();
    report
        .problems()
        .iter()
        .filter(|p| p.kind() == Kind::MissingVary)
        .map(|p| p.field().unwrap().to_string())
        .collect()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(3_000))]

    #[test]
    fn the_check_says_what_the_cache_does(model in model(), spanish in any::<bool>()) {
        let mut request = get();
        if spanish {
            request.headers_mut().insert(header::ACCEPT_LANGUAGE, HeaderValue::from_static("es"));
        }
        let expected = oracle(&model, request.headers());
        prop_assert_eq!(missing(&model, request), expected, "{:?}", model);
    }

    #[test]
    fn the_check_says_what_the_cache_does_by_language(model in by_language(), spanish in any::<bool>()) {
        let mut request = get();
        *request.headers_mut() = base(spanish);
        let expected = oracle(&model, request.headers());
        prop_assert_eq!(missing(&model, request), expected, "{:?}", model);
    }
}

/// The request as given: without a language, or in Spanish.
fn base(spanish: bool) -> HeaderMap {
    let mut headers = HeaderMap::new();
    if spanish {
        headers.insert(header::ACCEPT_LANGUAGE, HeaderValue::from_static("es"));
    }
    headers
}

#[test]
fn the_services_made_at_random_get_many_wrong_responses() {
    // With a fixed seed: the arbiter above only means something if many of its services
    // are wrong, in each of the ways there are.
    let mut runner = TestRunner::deterministic();
    let mut count = |strategy: &BoxedStrategy<Model>| {
        let (mut wrong, mut asking, mut between) = (0, 0, 0);
        for i in 0..3_000 {
            let model = strategy.new_tree(&mut runner).unwrap().current();
            let ways = wrongs(&model, &base(i % 2 == 1));
            if !ways.is_empty() {
                wrong += 1;
                asking += usize::from(ways.iter().all(|w| w.asking));
                between += usize::from(ways.iter().all(|w| !w.given));
            }
        }
        println!(
            "of 3000: {wrong} get a wrong response, {asking} only after asking, {between} \
             only between two requests that are not the one as given"
        );
        [wrong, asking, between]
    };
    let [wrong, asking, _] = count(&model().boxed());
    assert!(wrong >= 900 && asking >= 100);
    let [wrong, _, between] = count(&by_language().boxed());
    assert!(wrong >= 900 && between >= 60);
}
