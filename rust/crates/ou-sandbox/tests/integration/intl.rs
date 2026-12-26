//! `Intl` and the methods that write for people, in scripts: each expected value is what Node.js
//! answers in UTC, where OneUptime runs scripts (#16972).

use ou_sandbox::{SandboxOptions, SandboxResult, SandboxRunner};
use serde_json::{json, Value};

async fn run(code: &str) -> SandboxResult {
    SandboxRunner::new()
        .run_code(code, SandboxOptions::default())
        .await
}

async fn returns(code: &str, expected: Value) {
    let result = run(code).await;
    assert_eq!(result.script_error, None, "{code}");
    assert_eq!(result.return_value, expected, "{code}");
}

#[tokio::test]
async fn a_date_is_written_for_a_language_a_time_zone_and_its_summer_time() {
    returns(
        "const winter = new Date('2026-01-01T12:00:00Z'), summer = new Date('2026-07-01T12:00:00Z');
         const berlin = {timeZone: 'Europe/Berlin'};
         return [winter.toLocaleString('de-DE', berlin), summer.toLocaleString('de-DE', berlin),
                 summer.toLocaleDateString('en-GB', {dateStyle: 'full'}),
                 summer.toLocaleTimeString('en-US', {timeZone: 'America/New_York', timeZoneName: 'short'}),
                 summer.toLocaleDateString('ja-JP', {weekday: 'long', month: 'long', day: 'numeric'}),
                 summer.toLocaleDateString(), summer.toLocaleString()];",
        json!([
            "1.1.2026, 13:00:00",
            "1.7.2026, 14:00:00",
            "Wednesday, 1 July 2026",
            "8:00:00 AM EDT",
            "7月1日水曜日",
            "7/1/2026",
            "7/1/2026, 12:00:00 PM"
        ]),
    )
    .await;
}

#[tokio::test]
async fn an_unknown_zone_language_or_option_fails_and_says_so() {
    returns(
        "const tell = (work) => { try { return work(); } catch (e) { return `${e.name}: ${e.message}`; } };
         const now = new Date(0);
         return [tell(() => now.toLocaleString('en-US', {timeZone: 'Mars/Base'})),
                 tell(() => now.toLocaleString('en_US')),
                 tell(() => now.toLocaleString('en-US', {month: 'wide'})),
                 tell(() => (1).toLocaleString('en-US', {style: 'currency'})),
                 tell(() => 'a'.normalize('nfc')),
                 tell(() => Intl.PluralRules('en'))];",
        json!([
            "RangeError: Invalid time zone specified: Mars/Base",
            "RangeError: Invalid language tag: en_US",
            "RangeError: Value wide out of range for Date.prototype.toLocaleString options property month",
            "TypeError: Currency code is required with currency style.",
            "RangeError: The normalization form should be one of NFC, NFD, NFKC, NFKD.",
            "TypeError: Constructor Intl.PluralRules requires 'new'"
        ]),
    )
    .await;
}

#[tokio::test]
async fn numbers_and_money_are_written_for_a_language() {
    returns(
        "const euros = new Intl.NumberFormat('de-DE', {style: 'currency', currency: 'EUR'});
         return [(1234567.891).toLocaleString(), (1234567.891).toLocaleString('de-DE'),
                 (12345678901234567890n).toLocaleString('en-US'), [1, 2.5].map(euros.format),
                 [1234.5, new Date(0), null, 'x'].toLocaleString('de-DE'),
                 new Intl.NumberFormat('en-US', {notation: 'compact'}).format(1234567),
                 new Intl.NumberFormat('en-US', {style: 'unit', unit: 'megabyte'}).format(3)];",
        json!([
            "1,234,567.891",
            "1.234.567,891",
            "12,345,678,901,234,567,890",
            ["1,00\u{a0}€", "2,50\u{a0}€"],
            "1.234,5,1.1.1970, 00:00:00,,x",
            "1.2M",
            "3 MB"
        ]),
    )
    .await;
}

#[tokio::test]
async fn names_are_sorted_as_the_language_does() {
    returns(
        "const names = ['Zoe', 'Ärzte', 'anna', 'Bob', 'zürich', 'file10', 'file9'];
         return [[...names].sort((a, b) => a.localeCompare(b, 'de')),
                 [...names].sort((a, b) => a.localeCompare(b, 'sv', {numeric: true})),
                 [...names].sort(new Intl.Collator('de', {numeric: true}).compare),
                 'a'.localeCompare('B'), 'résumé'.localeCompare('resume', 'en', {sensitivity: 'base'})];",
        json!([
            ["anna", "Ärzte", "Bob", "file10", "file9", "Zoe", "zürich"],
            ["anna", "Bob", "file9", "file10", "Zoe", "zürich", "Ärzte"],
            ["anna", "Ärzte", "Bob", "file9", "file10", "Zoe", "zürich"],
            -1,
            0
        ]),
    )
    .await;
}

#[tokio::test]
async fn accents_and_letters_are_text_as_people_read_it() {
    returns(
        "const decomposed = 'Cafe\\u0301';
         return ['Café'.normalize('NFD').replace(/[\\u0300-\\u036f]/g, ''), decomposed.normalize() === 'Café',
                 'ﬁ'.normalize('NFKC'), 'i'.toLocaleUpperCase('tr'), 'TITLE'.toLocaleLowerCase('tr'),
                 [...new Intl.Segmenter('en', {granularity: 'word'}).segment(\"Don't stop.\")]
                     .filter((part) => part.isWordLike).map((part) => [part.segment, part.index])];",
        json!([
            "Cafe",
            true,
            "fi",
            "İ",
            "tıtle",
            [["Don't", 0], ["stop", 6]]
        ]),
    )
    .await;
}

#[tokio::test]
async fn the_other_services_of_intl_answer_too() {
    returns(
        "const locale = new Intl.Locale('de-Latn-AT-u-hc-h23');
         return [new Intl.ListFormat('en').format(['a', 'b', 'c']),
                 new Intl.RelativeTimeFormat('en', {numeric: 'auto'}).format(-1, 'day'),
                 [1, 2, 3, 11].map((n) => new Intl.PluralRules('en', {type: 'ordinal'}).select(n)),
                 new Intl.DisplayNames('en', {type: 'region'}).of('DE'),
                 new Intl.DurationFormat('en').format({hours: 1, minutes: 30}),
                 [locale.language, locale.region, locale.hourCycle, String(locale), locale.minimize().baseName],
                 Intl.getCanonicalLocales('EN-us'), Intl.DateTimeFormat.supportedLocalesOf(['de', 'xx']),
                 Intl.DateTimeFormat().resolvedOptions().timeZone];",
        json!([
            "a, b, and c",
            "yesterday",
            ["one", "two", "few", "other"],
            "Germany",
            "1 hr, 30 min",
            ["de", "AT", "h23", "de-Latn-AT-u-hc-h23", "de-AT"],
            ["en-US"],
            ["de"],
            "UTC"
        ]),
    )
    .await;
}

/// A script holds one long text a thousand times at no cost, or a list that names itself. What
/// `Intl` would copy of them is far more than the script may hold: the script ends, not the
/// server.
#[tokio::test]
async fn what_intl_copies_counts_as_the_scripts_memory() {
    for code in [
        "const list = Array(100000).fill('x'.repeat(1000000)); return new Intl.ListFormat('en').format(list).length;",
        "const list = []; for (let i = 0; i < 2000; i++) list.push(list); return new Intl.ListFormat('en').format(list);",
        "const list = Array(100000).fill('x'.repeat(1000000)); return new Intl.NumberFormat(list).format(1);",
        "const options = {}; for (let i = 0; i < 2000; i++) options['o' + i] = options;
         return (1).toLocaleString('en-US', options);",
        "return 'ﷺ'.repeat(1000000).normalize('NFKD').length;",
    ] {
        let options = SandboxOptions {
            memory_limit_bytes: 32 * 1024 * 1024,
            ..SandboxOptions::default()
        };
        let result = SandboxRunner::new().run_code(code, options).await;
        let error = result.script_error.unwrap_or_default();
        assert!(error.contains("memory"), "{code}: {error}");
    }
}

#[tokio::test]
async fn a_long_text_is_cut_into_letters_that_share_it() {
    returns(
        "const letters = [...new Intl.Segmenter('en').segment('ab'.repeat(10000))];
         return [letters.length, letters[19999].segment, letters[19999].index, letters[5].input.length];",
        json!([20000, "b", 19999, 20000]),
    )
    .await;
}
