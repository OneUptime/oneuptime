//! The checks of a RUM application's settings, over the cases of Node's tests
//! (`SessionReplayPolicyValidation`, `SessionReplayFrustrationSettingsValidation` and
//! `RumApplicationProductAnalyticsSettings`).

use super::*;
use serde_json::Map;

const NOT_A_PAGE_START: &str = "A page pattern starts with / (or with * to match the end of any path), such as /checkout/error.";

/// What a write of `value` in `column` stores, or the words it is refused with.
pub(super) fn saved(column: &str, value: Value) -> Result<Value, String> {
    let mut data = Map::from_iter([(column.to_string(), value)]);
    match check_settings(&mut data) {
        Ok(()) => Ok(data.remove(column).unwrap_or_default()),
        Err(DbError::BadData(words)) => Err(words),
        Err(other) => Err(format!("refused, but not as a bad request: {other}")),
    }
}

fn signals(value: Value) -> Result<Value, String> {
    saved(FRUSTRATION_SIGNALS, value)
}

fn one_signal(signal: Value) -> Result<Value, String> {
    signals(json!({ "customSignals": [signal] }))
}

pub(super) fn words<T: std::fmt::Debug>(result: Result<T, String>) -> String {
    result.map_or_else(|words| words, |stored| format!("stored {stored:?}"))
}

fn numbered(prefix: &str, count: usize) -> Vec<String> {
    (0..count).map(|n| format!("{prefix}{n}")).collect()
}

#[test]
fn a_write_is_not_judged_on_the_settings_it_leaves_alone() -> Result<(), DbError> {
    let mut data = Map::from_iter([("name".to_string(), json!("Checkout"))]);
    check_settings(&mut data)?;
    assert_eq!(json!(data), json!({"name": "Checkout"}));
    Ok(())
}

#[test]
fn a_page_list_is_stored_trimmed_and_each_path_once() {
    for column in [RECORD_ONLY_PAGES, NEVER_RECORD_PAGES] {
        assert_eq!(
            saved(
                column,
                json!([" /admin* ", "/admin*", "/account/*", "*/settings"])
            ),
            Ok(json!(["/admin*", "/account/*", "*/settings"]))
        );
        // The settings page sends an emptied box as a blank text.
        for cleared in [json!(null), json!([]), json!("")] {
            assert_eq!(saved(column, cleared), Ok(json!([])));
        }
        let as_text = json!("[\"/admin*\", \"/account\"]");
        assert_eq!(saved(column, as_text), Ok(json!(["/admin*", "/account"])));
        // Repeats are one path.
        let mut paths = numbered("/page-", 50);
        paths.extend(["/page-0".to_string(), " /page-1".to_string()]);
        assert_eq!(
            saved(column, json!(paths)),
            Ok(json!(numbered("/page-", 50)))
        );
    }
}

#[test]
fn a_page_path_that_can_never_match_is_refused_in_words_that_name_it() {
    for (column, title) in [
        (RECORD_ONLY_PAGES, "Record only these pages"),
        (NEVER_RECORD_PAGES, "Never record these pages"),
    ] {
        let long = format!("/{}", "a".repeat(200));
        for (path, problem) in [
            ("checkout", NOT_A_PAGE_START),
            ("https://shop.example.com/account", NOT_A_PAGE_START),
            ("#/route", NOT_A_PAGE_START),
            ("/x?y=1", "Match the page's path only, without ? or #."),
            ("/#/admin", "Match the page's path only, without ? or #."),
            ("/a\tb", "Match the page's path only, without ? or #."),
            ("   ", "Enter the page's path, such as /checkout/error."),
            (&long, "A page pattern can be at most 200 characters."),
        ] {
            assert_eq!(
                words(saved(column, json!(["/ok", path]))),
                format!(
                    "{title}: \"{}\" is not a page path. {problem}",
                    js::trim(path)
                )
            );
        }
        for no_list in [
            json!("/admin"),
            json!(5),
            json!({"path": "/admin"}),
            json!(["/admin", 3]),
        ] {
            assert_eq!(
                words(saved(column, no_list)),
                format!("{title} must be a list of page paths, such as [\"/checkout*\"].")
            );
        }
        assert_eq!(
            words(saved(column, json!(numbered("/page-", 51)))),
            format!(
                "{title} can name at most 50 page paths. Use a * to name many pages with one path."
            )
        );
    }
}

#[test]
fn readable_event_properties_are_checked_and_stored_as_the_recorders_read_them() {
    let column = "sessionReplayReadableEventProperties";
    assert_eq!(
        saved(column, json!([" step ", "step", "setup", "", "plan"])),
        Ok(json!(["step", "setup", "plan"]))
    );
    for cleared in [json!(null), json!("")] {
        assert_eq!(saved(column, cleared), Ok(json!([])));
    }
    for no_list in [
        json!("step"),
        json!(3),
        json!({"step": true}),
        json!(["step", 4]),
    ] {
        assert_eq!(
            words(saved(column, no_list)),
            "Readable event properties must be a list of property keys, such as [\"plan\", \"step\"]."
        );
    }
    // Refused, not cut short: cut, it would name another key.
    assert_eq!(
        words(saved(column, json!(["k".repeat(200)]))),
        format!(
            "Readable event properties: a property key can be at most 40 characters, and \"{}\" is longer.",
            "k".repeat(60)
        )
    );
    assert!(saved(column, json!(["k".repeat(40)])).is_ok());
    assert_eq!(
        words(saved(column, json!(numbered("key", 21)))),
        "Readable event properties can name at most 20 property keys."
    );
    assert_eq!(
        saved(column, json!(numbered("key", 20))),
        Ok(json!(numbered("key", 20)))
    );
}

#[test]
fn the_traits_product_analytics_keeps_are_stored_as_the_recorders_read_them() {
    let column = "productAnalyticsUserPropertyKeys";
    for (sent, stored) in [
        (
            json!([" plan ", "Plan", "company", "", "   ", 7, null, {"key": "role"}, "role", "__proto__", "PLAN"]),
            json!(["plan", "company", "role"]),
        ),
        (
            json!(["companySize", "Region"]),
            json!(["companySize", "Region"]),
        ),
        (json!(["k".repeat(45)]), json!(["k".repeat(40)])),
        (json!(numbered("trait", 25)), json!(numbered("trait", 20))),
        (json!([]), json!([])),
        (json!(null), json!([])),
        (json!(""), json!([])),
    ] {
        assert_eq!(saved(column, sent), Ok(stored));
    }
    for no_list in [json!("plan"), json!({"plan": true}), json!(5), json!(true)] {
        assert_eq!(
            words(saved(column, no_list)),
            "Product analytics user properties must be a list of trait keys."
        );
    }
}

#[test]
fn product_analytics_is_kept_for_one_of_the_choices() {
    let column = "productAnalyticsRetentionInMonths";
    for months in [3, 6, 13, 25] {
        assert_eq!(saved(column, json!(months)), Ok(json!(months)));
    }
    assert_eq!(saved(column, json!(null)), Ok(json!(13)));
    for other in [
        json!(0),
        json!(4),
        json!(12),
        json!(26),
        json!(-6),
        json!(6.5),
        json!("6"),
        json!(true),
        json!([6]),
    ] {
        assert_eq!(
            words(saved(column, other)),
            "Product analytics can be kept for 3, 6, 13 or 25 months. Choose one of these."
        );
    }
}

#[test]
fn signs_of_frustration_are_stored_with_every_rule() {
    assert_eq!(signals(json!(null)), Ok(json!(null)));
    assert_eq!(
        signals(json!({})),
        Ok(json!({
            "rageClick": {"isEnabled": true, "clickCount": 3, "windowMs": 1000, "radiusPx": 30, "ignoreSelectors": []},
            "deadClick": {"isEnabled": true, "timeoutMs": 3000, "ignoreSelectors": []},
            "errorClick": {"isEnabled": true, "windowMs": 1000},
            "refreshRage": {"isEnabled": true, "reloadCount": 3, "windowSeconds": 60},
            "customSignals": [],
        }))
    );
    assert_eq!(
        signals(json!({
            "rageClick": {"clickCount": 10, "windowMs": 300, "radiusPx": 200, "ignoreSelectors": [" .stepper ", ".stepper", ""]},
            "deadClick": {"isEnabled": false, "timeoutMs": 10000},
            "errorClick": {"windowMs": 100},
            "refreshRage": {"reloadCount": 2, "windowSeconds": 600},
            "customSignals": null,
        })),
        Ok(json!({
            "rageClick": {"isEnabled": true, "clickCount": 10, "windowMs": 300, "radiusPx": 200, "ignoreSelectors": [".stepper"]},
            "deadClick": {"isEnabled": false, "timeoutMs": 10000, "ignoreSelectors": []},
            "errorClick": {"isEnabled": true, "windowMs": 100},
            "refreshRage": {"isEnabled": true, "reloadCount": 2, "windowSeconds": 600},
            "customSignals": [],
        }))
    );
}

#[test]
fn a_rule_no_recorder_could_follow_is_refused_in_words_that_name_it() {
    for no_object in [json!(1), json!("x"), json!([]), json!(true)] {
        assert_eq!(
            words(signals(no_object)),
            "Frustration signals must be an object."
        );
    }
    let selectors = numbered(".x", 21);
    for (settings, problem) in [
        (json!({"rageClick": 3}), "Rage clicks must be an object."),
        (json!({"rageClick": {"clickCount": 1}}), "Rage clicks: the number of clicks must be a whole number from 3 to 10."),
        (json!({"rageClick": {"windowMs": 5001}}), "Rage clicks: the time between clicks in milliseconds must be a whole number from 300 to 5000."),
        (json!({"rageClick": {"radiusPx": 4}}), "Rage clicks: the distance in pixels must be a whole number from 5 to 200."),
        (json!({"deadClick": {"timeoutMs": 400}}), "Dead clicks: the wait in milliseconds must be a whole number from 500 to 10000."),
        (json!({"errorClick": {"windowMs": 1000.5}}), "Error clicks: the time after a click in milliseconds must be a whole number from 100 to 5000."),
        (json!({"refreshRage": {"reloadCount": "4"}}), "Refresh rage: the number of loads must be a whole number from 2 to 10."),
        (json!({"refreshRage": {"windowSeconds": 601}}), "Refresh rage: the time in seconds must be a whole number from 10 to 600."),
        (json!({"deadClick": {"isEnabled": "off"}}), "Dead clicks: On must be true or false."),
        (json!({"deadClick": {"ignoreSelectors": ".x"}}), "Dead clicks: elements to ignore must be a list of CSS selectors."),
        (json!({"deadClick": {"ignoreSelectors": [3]}}), "Dead clicks: elements to ignore must be a list of CSS selectors."),
        (json!({"deadClick": {"ignoreSelectors": ["a {"]}}), "Dead clicks: elements to ignore: \"a {\" is not a CSS selector."),
        (json!({"rageClick": {"ignoreSelectors": [format!(".{}", "x".repeat(200))]}}), "Rage clicks: elements to ignore: a selector can be at most 200 characters."),
        (json!({"rageClick": {"ignoreSelectors": selectors}}), "Rage clicks: elements to ignore: list at most 20 selectors."),
        (json!({"customSignals": "x"}), "Custom signals must be a list."),
    ] {
        assert_eq!(words(signals(settings)), problem);
    }
}

#[test]
fn signals_of_its_own_are_stored_trimmed_and_each_with_an_id() -> Result<(), String> {
    let stored = signals(json!({"customSignals": [
        {"id": "keep-me", "name": " Payment failed ", "trigger": "event", "match": " payment_failed ", "isFrustration": true, "isEnabled": true},
        {"name": "Help opened", "trigger": "click", "match": "#help", "isFrustration": false},
        // Another's id is replaced, so two signals never share one.
        {"id": "keep-me", "name": "Sold out", "trigger": "page", "match": "/sold-out*"},
        {"id": "x".repeat(65), "name": "Pay tapped", "trigger": "tap", "match": " pay-button "},
        {"name": "Broken", "trigger": "error", "match": "TypeError", "isEnabled": false},
    ]}))?;
    let kept = stored["customSignals"].as_array().ok_or("no list")?;
    let ids: Vec<&str> = kept.iter().filter_map(|s| s["id"].as_str()).collect();
    assert_eq!(ids[0], "keep-me");
    for id in &ids[1..] {
        assert!(uuid::Uuid::parse_str(id).is_ok(), "{id}");
    }
    assert_eq!(ids.into_iter().collect::<HashSet<_>>().len(), 5);
    let without_ids: Vec<Value> = kept
        .iter()
        .map(|signal| {
            json!([
                signal["name"],
                signal["trigger"],
                signal["match"],
                signal["isFrustration"],
                signal["isEnabled"]
            ])
        })
        .collect();
    assert_eq!(
        json!(without_ids),
        json!([
            ["Payment failed", "event", "payment_failed", true, true],
            ["Help opened", "click", "#help", false, true],
            ["Sold out", "page", "/sold-out*", true, true],
            ["Pay tapped", "tap", "pay-button", true, true],
            ["Broken", "error", "TypeError", true, false],
        ])
    );
    Ok(())
}

#[test]
fn a_signal_that_would_never_fire_is_refused_in_words_that_name_it() {
    let many: Vec<Value> = numbered("Signal ", 25)
        .into_iter()
        .map(|name| json!({"name": name, "trigger": "event", "match": "x"}))
        .collect();
    assert_eq!(
        words(signals(json!({ "customSignals": many }))),
        "An application can have at most 20 signals of its own."
    );
    assert_eq!(
        words(signals(json!({"customSignals": [
            {"name": "Sold out", "trigger": "page", "match": "/a"},
            {"name": "SOLD OUT", "trigger": "page", "match": "/b"},
        ]}))),
        "Two custom signals are named \"SOLD OUT\". Give each its own name."
    );
    for (signal, problem) in [
        (json!(7), "Custom signal 1 must be an object."),
        (json!(null), "Custom signal 1: Give the signal a name."),
        (
            json!({"trigger": "event", "match": "x"}),
            "Custom signal 1: Give the signal a name.",
        ),
        (
            json!({"name": "x".repeat(41), "trigger": "event", "match": "x"}),
            "Custom signal 1: A name can be at most 40 characters.",
        ),
        (
            json!({"name": "a\u{0}b", "trigger": "event", "match": "x"}),
            "Custom signal 1: A name cannot contain line breaks or control characters.",
        ),
        (
            json!({"name": "Rage clicks", "trigger": "event", "match": "x"}),
            "Custom signal 1: \"Rage clicks\" is a built-in signal. Give yours its own name.",
        ),
        (
            json!({"name": "A", "trigger": "hover", "match": "x"}),
            "Custom signal \"A\": choose what it reacts to (click, tap, page, event or error).",
        ),
        (
            json!({"name": "A", "trigger": "event"}),
            "Custom signal \"A\": enter what it matches.",
        ),
        (
            json!({"name": "A", "trigger": "event", "match": "x", "isEnabled": "no"}),
            "Custom signal \"A\": On must be true or false.",
        ),
        (
            json!({"name": "A", "trigger": "event", "match": "x", "isFrustration": null}),
            "Custom signal \"A\": Counts as frustration must be true or false.",
        ),
    ] {
        assert_eq!(words(one_signal(signal)), problem);
    }
    let long = "e".repeat(201);
    for (trigger, matched, problem) in [
        ("page", "checkout", NOT_A_PAGE_START),
        (
            "page",
            "/a?b=1",
            "Match the page's path only, without ? or #.",
        ),
        (
            "page",
            "",
            "Enter the page's path, such as /checkout/error.",
        ),
        ("click", "button[", "\"button[\" is not a CSS selector."),
        (
            "click",
            "",
            "Enter the CSS selector of the element, such as #pay-button or .checkout-submit.",
        ),
        ("click", &long, "A selector can be at most 200 characters."),
        (
            "tap",
            "  ",
            "Enter the testID of the view, such as pay-button.",
        ),
        (
            "tap",
            "*",
            "Put * only at the end of a testID, after its start, such as product-card-*.",
        ),
        (
            "tap",
            "*-card",
            "Put * only at the end of a testID, after its start, such as product-card-*.",
        ),
        (
            "tap",
            "product-*-card",
            "Put * only at the end of a testID, after its start, such as product-card-*.",
        ),
        (
            "tap",
            "product**",
            "Put * only at the end of a testID, after its start, such as product-card-*.",
        ),
        (
            "tap",
            "pay\nbutton",
            "A testID cannot contain line breaks or control characters.",
        ),
        ("tap", &long, "A testID can be at most 200 characters."),
        (
            "event",
            "",
            "Enter the event name your code passes to track(), at most 64 characters.",
        ),
        (
            "event",
            &long[..65],
            "Enter the event name your code passes to track(), at most 64 characters.",
        ),
        (
            "event",
            "a\nb",
            "An event name cannot contain line breaks or control characters.",
        ),
        (
            "error",
            "",
            "Enter the text the error contains, at most 200 characters.",
        ),
        (
            "error",
            &long,
            "Enter the text the error contains, at most 200 characters.",
        ),
        (
            "error",
            "a\tb",
            "The error text cannot contain line breaks or control characters.",
        ),
    ] {
        let signal = json!({"name": "A", "trigger": trigger, "match": matched});
        assert_eq!(
            words(one_signal(signal)),
            format!("Custom signal \"A\": {problem}")
        );
    }
    for (trigger, matched) in [
        ("page", "*/failed"),
        ("tap", " product-card-* "),
        ("tap", &long[..200]),
        ("event", &long[..64]),
        ("error", &long[..200]),
    ] {
        let signal = json!({"name": "A", "trigger": trigger, "match": matched});
        assert!(one_signal(signal).is_ok(), "{trigger} {matched}");
    }
}

#[test]
fn a_css_selector_is_told_from_what_no_parser_would_take() {
    let is_selector = |selector: &str| {
        one_signal(json!({"name": "A", "trigger": "click", "match": selector})).is_ok()
    };
    for selector in [
        "#pay-button",
        ".checkout .submit",
        "button.primary > span",
        "a ~ b",
        "li + li",
        "button[data-action='pay']",
        "input[name=\"q\"]",
        "[class~=x]",
        "li:nth-child(2n+1)",
        "a, button",
        ":is(.a, .b) > .c",
        ".icon\\:large",
        "[data-x='a,b']",
    ] {
        assert!(is_selector(selector), "{selector}");
    }
    for no_selector in [
        "",
        "   ",
        "a {",
        "a { color: red }",
        "div;",
        "button[",
        "button]",
        "a)",
        "(a",
        "a,,b",
        ", a",
        "a,",
        "> a",
        "a >",
        "a > > b",
        "a + ~ b",
        "'unclosed",
        "a\nb",
    ] {
        assert!(!is_selector(no_selector), "{no_selector}");
    }
}

/// What an earlier build stored without a check is put right once: the path of an address,
/// without its query, or a hash router's route, from its first "/".
#[test]
fn stored_page_paths_that_match_no_page_are_put_right() {
    let stored = Map::from_iter([
        (
            RECORD_ONLY_PAGES.to_string(),
            json!(["checkout", "/checkout", "cart*"]),
        ),
        (
            NEVER_RECORD_PAGES.to_string(),
            json!([
                "/admin*",
                " checkout ",
                "https://shop.example.com/account",
                "https://shop.example.com",
                "shop.example.com/orders?id=1",
                "localhost:3000/basket",
                "v1.2/docs",
                "/x?y=1",
                "#/route",
                "/#!/settings?tab=2",
                "/docs#prices",
                "",
                "?page=1",
                "#prices",
                "a\nb",
            ]),
        ),
        (
            FRUSTRATION_SIGNALS.to_string(),
            json!({"customSignals": [
                {"id": "a", "name": "Failed", "trigger": "page", "match": "checkout/failed"},
                {"id": "b", "name": "Help", "trigger": "click", "match": "help"},
            ]}),
        ),
    ]);
    let right = put_page_paths_right(&stored);
    assert_eq!(
        right.settings[RECORD_ONLY_PAGES],
        json!(["/checkout", "/cart*"])
    );
    assert_eq!(
        right.settings[NEVER_RECORD_PAGES],
        json!([
            "/admin*",
            "/checkout",
            "/account",
            "/",
            "/orders",
            "/basket",
            "/v1.2/docs",
            "/x",
            "/route",
            "/settings",
            "/docs",
            "?page=1",
            "#prices",
            "a\nb",
        ])
    );
    let signals = &right.settings[FRUSTRATION_SIGNALS];
    assert_eq!(
        signals["customSignals"][0]["match"],
        json!("/checkout/failed")
    );
    assert_eq!(signals["customSignals"][1]["match"], json!("help"));
    // As a save stores them.
    assert_eq!(signals["rageClick"]["clickCount"], json!(3));
    assert_eq!(right.unclear, ["?page=1", "#prices", "a\nb"]);
}

#[test]
fn stored_settings_that_say_what_they_do_stay_as_they_are() -> Result<(), String> {
    let kept = signals(json!({"customSignals": [
        {"id": "a", "name": "Failed", "trigger": "page", "match": "/failed"},
    ]}))?;
    for stored in [
        json!({RECORD_ONLY_PAGES: [], NEVER_RECORD_PAGES: ["/admin*"], FRUSTRATION_SIGNALS: null}),
        json!({FRUSTRATION_SIGNALS: kept}),
        // No list of paths: no page is recorded at all, and that is not made less.
        json!({RECORD_ONLY_PAGES: "checkout", NEVER_RECORD_PAGES: ["checkout", 5]}),
        json!({}),
    ] {
        let stored = stored.as_object().ok_or("no row")?;
        assert_eq!(put_page_paths_right(stored), PutRight::default());
    }
    Ok(())
}
