//! Parity coverage for `ou-intl` across calendars, ISO durations, Unicode SpecialCasing,
//! `Intl.Locale`, `Intl.PluralRules.selectRange`, `Intl.ListFormat`, `Intl.DisplayNames`,
//! `Intl.Collator` search usage, `Intl.RelativeTimeFormat`, `Intl.Segmenter`, and range parts.

use ou_intl::{lower_case, supported_values_of, upper_case, ErrorKind, Formatter, Value};

const JULY: f64 = 1_782_907_200_000.0;
const JANUARY: f64 = 1_767_268_800_000.0;
const MARCH_21_2024: f64 = 1_711_022_400_000.0;
const JAN_1_2025: f64 = 1_735_732_800_000.0;
const MAR_8_2026: f64 = 1_772_971_200_000.0;
const JUN_15_2026: f64 = 1_781_524_800_000.0;
const JAN_1_1500: f64 = -14_831_726_400_000.0;

fn text(s: &str) -> Value {
    Value::Text(s.to_string())
}

fn opts(entries: &[(&str, Value)]) -> Value {
    Value::Object(
        entries
            .iter()
            .map(|(k, v)| ((*k).to_string(), v.clone()))
            .collect(),
    )
}

#[test]
fn unicode_special_casing_for_lithuanian_turkish_and_greek_matches_node() {
    // Lithuanian upper & lower, including intervening combining marks (#21236).
    assert_eq!(
        upper_case("i\u{307}\u{301}", &text("lt")),
        Ok("I\u{301}".to_string())
    );
    assert_eq!(
        upper_case("i\u{323}\u{307}", &text("lt")),
        Ok("I\u{323}".to_string())
    );
    assert_eq!(
        upper_case("i\u{301}\u{307}", &text("lt")),
        Ok("I\u{301}\u{307}".to_string())
    );
    assert_eq!(
        lower_case("I\u{323}\u{301}", &text("lt")),
        Ok("i\u{307}\u{323}\u{301}".to_string())
    );
    assert_eq!(
        lower_case("\u{cc}\u{cd}\u{128}J\u{300}\u{12e}\u{301}", &text("lt")),
        Ok(
            "i\u{307}\u{300}i\u{307}\u{301}i\u{307}\u{303}j\u{307}\u{300}\u{12f}\u{307}\u{301}"
                .to_string()
        )
    );

    // Turkish / Azeri Before_Dot lookahead past non-above marks (#21236).
    assert_eq!(lower_case("I\u{307}", &text("tr")), Ok("i".to_string()));
    assert_eq!(
        lower_case("I\u{323}\u{307}", &text("tr")),
        Ok("i\u{323}".to_string())
    );
    assert_eq!(
        lower_case("I\u{301}\u{307}", &text("tr")),
        Ok("\u{131}\u{301}\u{307}".to_string())
    );
    assert_eq!(
        lower_case("\u{130}I", &text("az")),
        Ok("i\u{131}".to_string())
    );

    // Greek uppercase strips accents, keeps diaeresis / adds dialytika, preserves standalone ή.
    assert_eq!(
        upper_case("άννα άι έυ ή α ή β ᾄ", &text("el")),
        Ok("ΑΝΝΑ ΑΪ ΕΫ Ή Α Ή Β ΑΙ".to_string())
    );
}

#[test]
fn plural_rules_resolved_and_select_range_rejects_bigint_and_invalid_ends() {
    let fmt = Formatter::new(
        "PluralRules",
        &text("ar"),
        &opts(&[("type", text("cardinal")), ("notation", text("compact"))]),
    );
    assert!(fmt.is_ok(), "{fmt:?}");
    if let Ok(fmt) = fmt {
        let resolved = fmt.call("resolvedOptions", &[]);
        assert!(resolved.is_ok(), "{resolved:?}");
        if let Ok(resolved) = resolved {
            assert_eq!(resolved.get("locale"), &text("ar"));
            assert_eq!(resolved.get("type"), &text("cardinal"));
            assert_eq!(resolved.get("notation"), &text("compact"));
            assert_eq!(resolved.get("compactDisplay"), &text("short"));
            assert_eq!(
                resolved.get("pluralCategories"),
                &Value::List(vec![
                    text("zero"),
                    text("one"),
                    text("two"),
                    text("few"),
                    text("many"),
                    text("other"),
                ])
            );
        }
    }

    let sl = Formatter::new("PluralRules", &text("sl"), &Value::Undefined);
    assert!(sl.is_ok(), "{sl:?}");
    if let Ok(sl) = sl {
        assert_eq!(
            sl.call("selectRange", &[Value::Number(1.0), Value::Number(2.0)]),
            Ok(text("two"))
        );
        let undef_err = sl.call("selectRange", &[Value::Undefined, Value::Number(1.0)]);
        assert_eq!(
            undef_err.as_ref().err().map(|e| e.kind),
            Some(ErrorKind::Type)
        );
        let nan_err = sl.call(
            "selectRange",
            &[Value::Number(f64::NAN), Value::Number(1.0)],
        );
        assert_eq!(
            nan_err.as_ref().err().map(|e| e.kind),
            Some(ErrorKind::Range)
        );
        // BigInt must fail with TypeError just like V8 / Node (#21236).
        let bigint_err = sl.call(
            "selectRange",
            &[
                Value::BigInt("1".to_string()),
                Value::BigInt("2".to_string()),
            ],
        );
        assert_eq!(
            bigint_err.as_ref().err().map(|e| e.kind),
            Some(ErrorKind::Type)
        );
    }
}

#[test]
fn duration_format_iso_parsing_fractions_parts_and_resolved_options() {
    let digital = Formatter::new(
        "DurationFormat",
        &text("en"),
        &opts(&[("style", text("digital"))]),
    );
    assert!(digital.is_ok(), "{digital:?}");
    if let Ok(digital) = digital {
        let resolved = digital.call("resolvedOptions", &[]);
        assert!(resolved.is_ok(), "{resolved:?}");
        if let Ok(resolved) = resolved {
            assert_eq!(resolved.get("style"), &text("digital"));
            assert_eq!(resolved.get("hours"), &text("numeric"));
            assert_eq!(resolved.get("minutes"), &text("2-digit"));
            assert_eq!(resolved.get("seconds"), &text("2-digit"));
        }
    }

    let long = Formatter::new(
        "DurationFormat",
        &text("en"),
        &opts(&[("style", text("long"))]),
    );
    assert!(long.is_ok(), "{long:?}");
    if let Ok(long) = long {
        assert_eq!(
            long.call("format", &[text("PT1.5H")]),
            Ok(text("1 hour, 30 minutes"))
        );
        assert_eq!(
            long.call("format", &[text("-PT2M30.25S")]),
            Ok(text("-2 minutes, 30 seconds, 250 milliseconds"))
        );
        assert_eq!(long.call("format", &[text("+PT1H")]), Ok(text("1 hour")));
        assert_eq!(
            long.call("format", &[text("PT0.123456789S")]),
            Ok(text("123 milliseconds, 456 microseconds, 789 nanoseconds"))
        );
        let parts = long.call("formatToParts", &[text("P1Y2M3W4DT5H6M7.5S")]);
        assert!(parts.is_ok(), "{parts:?}");
        if let Ok(Value::List(items)) = parts {
            assert!(items.len() >= 10);
        }
        // Invalid ISO strings fail with RangeError.
        for bad in [
            "",
            "X1D",
            "P",
            "PT",
            "P1DT",
            "P1.5D",
            "PT1.1234567890S",
            "PT1.5H2M",
            "P1Q",
        ] {
            let err = long.call("format", &[text(bad)]);
            assert_eq!(
                err.as_ref().err().map(|e| e.kind),
                Some(ErrorKind::Range),
                "expected RangeError for {bad:?}, got {err:?}"
            );
        }
    }
}

#[test]
fn calendars_date_ranges_numerals_and_zones_match_node() {
    let fmt =
        |locale: &str, entries: &[(&str, Value)], ts: f64| -> Result<String, ou_intl::Error> {
            let f = Formatter::new("DateTimeFormat", &text(locale), &opts(entries))?;
            Ok(f.call("format", &[Value::Number(ts)])?.to_text())
        };
    let era_ymd = [
        ("timeZone", text("UTC")),
        ("era", text("short")),
        ("year", text("numeric")),
        ("month", text("numeric")),
        ("day", text("numeric")),
    ];

    assert_eq!(
        fmt("en-US", &[("timeZone", text("UTC"))], JAN_1_1500),
        Ok("1/1/1500".to_string())
    );
    assert_eq!(
        fmt("en-US-u-ca-indian", &era_ymd, MARCH_21_2024),
        Ok("1/1/1946 Śaka".to_string())
    );
    assert_eq!(
        fmt("en-US-u-ca-indian", &era_ymd, JAN_1_2025),
        Ok("10/11/1946 Śaka".to_string())
    );
    assert_eq!(
        fmt("en-US-u-ca-japanese", &era_ymd, JUN_15_2026),
        Ok("6/15/8 Reiwa".to_string())
    );
    assert_eq!(
        fmt("en-US-u-ca-coptic", &era_ymd, JUN_15_2026),
        Ok("10/8/1742 AM".to_string())
    );
    assert_eq!(
        fmt(
            "zh-CN-u-ca-chinese",
            &[("timeZone", text("UTC")), ("dateStyle", text("full"))],
            MAR_8_2026
        ),
        Ok("2026丙午年正月二十星期日".to_string())
    );
    assert_eq!(
        fmt(
            "ko-KR-u-ca-dangi",
            &[("timeZone", text("UTC")), ("dateStyle", text("long"))],
            MAR_8_2026
        ),
        Ok("병오년 1월 20일".to_string())
    );
    assert_eq!(
        fmt(
            "he-IL-u-ca-hebrew",
            &[("timeZone", text("UTC")), ("dateStyle", text("full"))],
            JUN_15_2026
        ),
        Ok("יום שני, ל׳ בסיוון תשפ״ו".to_string())
    );
    assert_eq!(
        fmt(
            "en-US",
            &[("timeZone", text("UTC")), ("weekday", text("short"))],
            JULY
        ),
        Ok("Wed".to_string())
    );
    assert_eq!(
        fmt(
            "en-US",
            &[("timeZone", text("UTC")), ("dayPeriod", text("long"))],
            JULY
        ),
        Ok("noon".to_string())
    );

    // Range to parts & metazone fallback formatting.
    let dtf_range = Formatter::new(
        "DateTimeFormat",
        &text("en-US"),
        &opts(&[
            ("timeZone", text("UTC")),
            ("month", text("short")),
            ("day", text("numeric")),
        ]),
    );
    assert!(dtf_range.is_ok(), "{dtf_range:?}");
    if let Ok(dtf_range) = dtf_range {
        let parts = dtf_range.call(
            "formatRangeToParts",
            &[Value::Number(JANUARY), Value::Number(JULY)],
        );
        assert!(parts.is_ok(), "{parts:?}");
        if let Ok(Value::List(items)) = parts {
            assert!(items.iter().any(|p| p.get("source") == &text("startRange")));
            assert!(items.iter().any(|p| p.get("source") == &text("shared")));
            assert!(items.iter().any(|p| p.get("source") == &text("endRange")));
        }
    }

    // Zone differing from primary family member exercises zone::with_place.
    let phoenix = fmt(
        "en-US",
        &[
            ("timeZone", text("America/Phoenix")),
            ("timeZoneName", text("longGeneric")),
        ],
        JULY,
    );
    assert!(phoenix.is_ok(), "{phoenix:?}");
}

#[test]
fn locale_object_collator_list_display_names_number_relative_time_and_segmenter() {
    // Intl.Locale properties, methods, weekInfo, textInfo, replace_region.
    let ar = Formatter::new(
        "Locale",
        &text("ar-EG-u-ca-islamic-hc-h12-kf-upper-kn-true-nu-arab-fw-sat"),
        &Value::Undefined,
    );
    assert!(ar.is_ok(), "{ar:?}");
    if let Ok(ar) = ar {
        assert_eq!(ar.call("baseName", &[]), Ok(text("ar-EG")));
        assert_eq!(ar.call("language", &[]), Ok(text("ar")));
        assert_eq!(ar.call("region", &[]), Ok(text("EG")));
        assert_eq!(ar.call("calendar", &[]), Ok(text("islamic")));
        assert_eq!(ar.call("caseFirst", &[]), Ok(text("upper")));
        assert_eq!(ar.call("hourCycle", &[]), Ok(text("h12")));
        assert_eq!(ar.call("numeric", &[]), Ok(Value::Bool(true)));
        assert_eq!(ar.call("numberingSystem", &[]), Ok(text("arab")));
        assert_eq!(
            ar.call("getCalendars", &[]),
            Ok(Value::List(vec![text("islamic")]))
        );
        assert_eq!(
            ar.call("getHourCycles", &[]),
            Ok(Value::List(vec![text("h12")]))
        );
        assert_eq!(
            ar.call("getNumberingSystems", &[]),
            Ok(Value::List(vec![text("arab")]))
        );
        assert_eq!(
            ar.call("getTimeZones", &[]),
            Ok(Value::List(vec![text("Africa/Cairo")]))
        );
        let text_info = ar.call("getTextInfo", &[]);
        assert!(text_info.is_ok());
        if let Ok(ti) = text_info {
            assert_eq!(ti.get("direction"), &text("rtl"));
        }
        let week_info = ar.call("getWeekInfo", &[]);
        assert!(week_info.is_ok());
        if let Ok(wi) = week_info {
            assert_eq!(wi.get("firstDay"), &Value::Number(6.0));
        }
        assert!(ar.call("getCollations", &[]).is_ok());
        assert_eq!(
            ar.call("unknownMethod", &[]).err().map(|e| e.kind),
            Some(ErrorKind::Type)
        );
    }

    for (tag, expected_region) in [("sr-YU", "RS"), ("en-DD", "DE")] {
        let loc = Formatter::new("Locale", &text(tag), &Value::Undefined);
        assert!(loc.is_ok(), "{tag}: {loc:?}");
        if let Ok(loc) = loc {
            assert_eq!(loc.call("region", &[]), Ok(text(expected_region)));
        }
    }
    let iso_loc = Formatter::new("Locale", &text("en-US-u-ca-iso8601"), &Value::Undefined);
    assert!(iso_loc.is_ok());
    if let Ok(iso_loc) = iso_loc {
        assert!(iso_loc.call("getWeekInfo", &[]).is_ok());
        assert!(iso_loc.call("getHourCycles", &[]).is_ok());
        assert!(iso_loc.call("getTextInfo", &[]).is_ok());
    }

    // Collator search usage & Debug & resolvedOptions.
    for loc in ["de", "sv", "sr-Latn", "en"] {
        let col = Formatter::new("Collator", &text(loc), &opts(&[("usage", text("search"))]));
        assert!(col.is_ok(), "{loc}: {col:?}");
        if let Ok(col) = col {
            assert!(!format!("{col:?}").is_empty());
            let res = col.call("resolvedOptions", &[]);
            assert!(res.is_ok());
            assert!(col.compare("a", "b").is_some());
        }
    }

    // NumberFormat roundingIncrement (decimal::times) and formatRangeToParts (tidy & range_value).
    let nf = Formatter::new(
        "NumberFormat",
        &text("en-US"),
        &opts(&[
            ("minimumFractionDigits", Value::Number(2.0)),
            ("maximumFractionDigits", Value::Number(2.0)),
            ("roundingIncrement", Value::Number(5.0)),
        ]),
    );
    assert!(nf.is_ok(), "{nf:?}");
    if let Ok(nf) = nf {
        assert_eq!(nf.call("format", &[Value::Number(1.23)]), Ok(text("1.25")));
    }
    let nf_cur = Formatter::new(
        "NumberFormat",
        &text("en-US"),
        &opts(&[("style", text("currency")), ("currency", text("USD"))]),
    );
    assert!(nf_cur.is_ok(), "{nf_cur:?}");
    if let Ok(nf_cur) = nf_cur {
        let range = nf_cur.call(
            "formatRangeToParts",
            &[Value::Number(3.0), Value::Number(5.0)],
        );
        assert!(range.is_ok(), "{range:?}");
    }

    // ListFormat Hebrew conjunction, formatToParts, resolvedOptions, error cases.
    let lf = Formatter::new(
        "ListFormat",
        &text("he"),
        &opts(&[("type", text("conjunction"))]),
    );
    assert!(lf.is_ok(), "{lf:?}");
    if let Ok(lf) = lf {
        assert!(lf.call("resolvedOptions", &[]).is_ok());
        assert_eq!(
            lf.call("format", &[Value::List(vec![text("א"), text("123")])]),
            Ok(text("א ו-123"))
        );
        assert!(lf
            .call(
                "formatToParts",
                &[Value::List(vec![text("א"), text("123")])]
            )
            .is_ok());
        assert_eq!(lf.call("format", &[Value::Undefined]), Ok(text("")));
        assert!(lf.call("format", &[text("ab")]).is_ok());
        assert_eq!(
            lf.call("format", &[Value::List(vec![Value::Number(1.0)])])
                .err()
                .map(|e| e.kind),
            Some(ErrorKind::Type)
        );
        assert_eq!(
            lf.call("format", &[Value::Number(5.0)])
                .err()
                .map(|e| e.kind),
            Some(ErrorKind::Type)
        );
    }

    // DisplayNames resolvedOptions & supportedValuesOf.
    let dn = Formatter::new(
        "DisplayNames",
        &text("en-US"),
        &opts(&[("type", text("language")), ("fallback", text("none"))]),
    );
    assert!(dn.is_ok(), "{dn:?}");
    if let Ok(dn) = dn {
        let res = dn.call("resolvedOptions", &[]);
        assert!(res.is_ok());
        if let Ok(res) = res {
            assert_eq!(res.get("languageDisplay"), &text("dialect"));
            assert_eq!(res.get("fallback"), &text("none"));
        }
    }
    assert!(supported_values_of(&text("calendar")).is_ok());
    assert_eq!(
        supported_values_of(&text("nonexistent"))
            .err()
            .map(|e| e.kind),
        Some(ErrorKind::Range)
    );

    // RelativeTimeFormat resolvedOptions & error branches.
    let rtf = Formatter::new(
        "RelativeTimeFormat",
        &text("en"),
        &opts(&[("numeric", text("auto"))]),
    );
    assert!(rtf.is_ok(), "{rtf:?}");
    if let Ok(rtf) = rtf {
        assert!(rtf.call("resolvedOptions", &[]).is_ok());
        assert!(rtf
            .call("formatToParts", &[Value::Number(-1.0), text("day")])
            .is_ok());
        assert_eq!(
            rtf.call("format", &[Value::BigInt("1".to_string()), text("day")])
                .err()
                .map(|e| e.kind),
            Some(ErrorKind::Type)
        );
        assert_eq!(
            rtf.call("format", &[Value::Number(1.0), text("fortnight")])
                .err()
                .map(|e| e.kind),
            Some(ErrorKind::Range)
        );
        assert_eq!(
            rtf.call("format", &[Value::Number(f64::INFINITY), text("day")])
                .err()
                .map(|e| e.kind),
            Some(ErrorKind::Range)
        );
    }

    // Segmenter resolvedOptions.
    let seg = Formatter::new(
        "Segmenter",
        &text("en"),
        &opts(&[("granularity", text("word"))]),
    );
    assert!(seg.is_ok(), "{seg:?}");
    if let Ok(seg) = seg {
        let res = seg.call("resolvedOptions", &[]);
        assert!(res.is_ok());
        if let Ok(res) = res {
            assert_eq!(res.get("granularity"), &text("word"));
        }
    }

    // Value formatting conversions (to_text & number_text & text_number).
    assert_eq!(Value::Undefined.to_text(), "undefined");
    assert_eq!(Value::Null.to_text(), "null");
    assert_eq!(Value::Bool(true).to_text(), "true");
    assert_eq!(Value::Number(f64::NAN).to_text(), "NaN");
    assert_eq!(Value::Number(f64::INFINITY).to_text(), "Infinity");
    assert_eq!(Value::Number(f64::NEG_INFINITY).to_text(), "-Infinity");
    assert_eq!(Value::Number(-0.0).to_text(), "0");
    assert_eq!(Value::BigInt("99".to_string()).to_text(), "99");
    assert_eq!(
        Value::List(vec![Value::Undefined, Value::Null, text("x")]).to_text(),
        ",,x"
    );
    assert_eq!(Value::Object(vec![]).to_text(), "[object Object]");
}
