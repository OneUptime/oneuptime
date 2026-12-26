//! A script's time counts for every step of it: one step that goes on and on ends with the
//! script's time, and the script's thread with it.

use ou_sandbox::js::regexp::JsRegExp;
use ou_sandbox::{SandboxOptions, SandboxResult, SandboxRunner};
use serde_json::json;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// What a script's own thread says once its time is over. Its caller, who gives up on it five
/// seconds later, says so without the full stop.
const OVER: &str = "Script execution timed out.";

/// `wide` is a small list, but there are very many ways through it.
const WIDE: &str = "let wide = []; for (let i = 0; i < 40; i++) wide = [wide, wide];";

/// `many` holds one long text many times, and `other` is only different at its end.
const MANY: &str = "const long = '1'.repeat(1000000), one = long + '2', other = long + '3';
    const many = new Array(100000).fill(one);";

async fn run(code: String) -> SandboxResult {
    let options = SandboxOptions {
        script_timeout_ms: 1_000,
        ..SandboxOptions::default()
    };
    SandboxRunner::new().run_code(&code, options).await
}

/// Each of `steps` goes on after `before` until the script's time is over.
async fn assert_each_ends(before: &str, steps: &[&str]) -> TestResult {
    let scripts = steps.iter().map(|step| {
        let code = format!("{before} console.log('at it'); {step}");
        (step, tokio::spawn(run(code)))
    });
    for (step, script) in scripts.collect::<Vec<_>>() {
        let result = script.await?;
        assert_eq!(result.script_error.as_deref(), Some(OVER), "{step}");
        assert_eq!(result.log_messages, ["at it"], "{step}");
    }
    Ok(())
}

#[tokio::test]
async fn the_text_of_a_value_is_written_until_the_scripts_time_is_over() -> TestResult {
    let steps = [
        "return String(wide);",
        "return `${wide}`;",
        "return wide.join('');",
        "return wide == 'x';",
        "return Math.max(wide);",
        "const o = {}; o[wide] = 1; return o;",
        "throw new Error(wide);",
        "return new URLSearchParams({ wide }).toString();",
        "return Object.fromEntries([[wide, 1]]);",
    ];
    assert_each_ends(WIDE, &steps).await
}

#[tokio::test]
async fn a_value_is_walked_through_until_the_scripts_time_is_over() -> TestResult {
    let empty = "const empty = {}; for (let i = 0; i < 1000; i++) empty['k' + i] = undefined;";
    let steps = [
        "return wide.flat(Infinity).length;",
        "return [wide, 'x', wide].sort().length;",
        "return Promise.all(new Array(100000).fill(wide)).then(all => all.map(String));",
        "return JSON.stringify(new Array(1000000).fill(empty)).length;",
        "return Object.assign({}, ...new Array(100000).fill(empty));",
    ];
    assert_each_ends(&format!("{WIDE} {empty}"), &steps).await
}

#[tokio::test]
async fn long_texts_are_compared_until_the_scripts_time_is_over() -> TestResult {
    let steps = [
        "return many.includes(other);",
        "return many.indexOf(other);",
        "return many.concat(new Array(100000).fill(other)).sort().length;",
        "return new Set(many).size;",
        "return JSON.stringify({ x: 1 }, many);",
        "return Math.max(...many);",
    ];
    assert_each_ends(MANY, &steps).await
}

#[tokio::test]
async fn a_match_is_looked_for_until_the_scripts_time_is_over() -> TestResult {
    let text = "const text = 'a'.repeat(200000), heavy = /(?:a{1,90}){1,90}b/;";
    let steps = [
        "return heavy.test(text);",
        "return heavy.exec(text);",
        "return text.match(heavy);",
        "return text.search(heavy);",
        "return text.replace(heavy, '');",
        "return text.split(heavy);",
        "return [...text.matchAll(/a.*z|a/g)].length;",
    ];
    assert_each_ends(text, &steps).await
}

/// Without a script's clock, the matches of a pattern somebody wrote have so many steps for a text.
#[test]
fn a_pattern_whose_matches_take_very_long_is_given_up() -> TestResult {
    let heavy = JsRegExp::compile("(?:a{1,90}){1,90}b", "g")?;
    let text = "a".repeat(20_000);
    let given_up = "RangeError: Regular expression execution step limit exceeded";
    let ranges = heavy.match_ranges(&text).map_err(|error| error.to_string());
    assert_eq!(ranges, Err(given_up.to_string()));
    let first = heavy.first_match(&text).map_err(|error| error.to_string());
    assert_eq!(first, Err(given_up.to_string()));
    // The same pattern is read to the end of a short text.
    let found = heavy.match_ranges("aaaab, aab and ab")?;
    assert_eq!(found, [(0, 5), (7, 10), (15, 17)]);
    Ok(())
}

/// Looking for a text takes time that grows with both texts, not with one times the other. The name
/// of a property is read once, however often the same text names it.
#[tokio::test]
async fn a_long_text_is_looked_for_in_a_long_text_in_no_time() {
    let result = SandboxRunner::new()
        .run_code(
            "const half = 'a'.repeat(300000), text = half + half, part = half + 'b';
             return [text.indexOf(part), text.lastIndexOf('b' + half), text.includes(part),
                 text.split(part).length, text.replace(part, '').length, text.indexOf(half, 7),
                 text.lastIndexOf(half), text.lastIndexOf(half, 9), text.endsWith(half),
                 text.startsWith(part), Object.keys(Object.fromEntries(
                     new Array(100000).fill(part).map(name => [name, 1]))).length];",
            SandboxOptions::default(),
        )
        .await;
    assert_eq!(result.script_error, None);
    assert_eq!(
        result.return_value,
        json!([-1, -1, false, 1, 600_000, 7, 300_000, 9, true, false, 1])
    );
}

/// One list of thousands of words is looked for in one pass, however long the text is.
#[tokio::test]
async fn thousands_of_words_are_looked_for_in_a_long_text() {
    let result = SandboxRunner::new()
        .run_code(
            "const words = Array.from({ length: 12000 }, (_, place) => `word${place}x`);
             const text = 'word and word '.repeat(100000) + 'word42x or word11999x';
             return text.match(new RegExp(words.join('|'), 'g'));",
            SandboxOptions::default(),
        )
        .await;
    assert_eq!(result.script_error, None);
    assert_eq!(result.return_value, json!(["word42x", "word11999x"]));
}

/// Where Node.js 26 finds a text, from each place on: also from the middle of a character that
/// counts as two.
#[tokio::test]
async fn a_text_is_found_where_javascript_counts_it() {
    let result = SandboxRunner::new()
        .run_code(
            "const text = 'a\u{1F600}b\u{1F600}', places = [undefined, 0, 1, 2, 3, 4, 5, 6, 7, 99];
             return ['a', 'b', '\u{1F600}', '', 'b\u{1F600}', 'x'].map(part => places.map(at => [
                 text.indexOf(part, at), text.lastIndexOf(part, at), text.includes(part, at),
                 text.startsWith(part, at), text.endsWith(part, at),
             ].map(Number).join(' ')).join(', '));",
            SandboxOptions::default(),
        )
        .await;
    assert_eq!(result.script_error, None);
    assert_eq!(
        result.return_value,
        json!([
            "0 0 1 1 0, 0 0 1 1 0, -1 0 0 0 1, -1 0 0 0 0, -1 0 0 0 0, \
             -1 0 0 0 0, -1 0 0 0 0, -1 0 0 0 0, -1 0 0 0 0, -1 0 0 0 0",
            "3 3 1 0 0, 3 -1 1 0 0, 3 -1 1 0 0, 3 -1 1 0 0, 3 3 1 1 0, \
             -1 3 0 0 1, -1 3 0 0 0, -1 3 0 0 0, -1 3 0 0 0, -1 3 0 0 0",
            "1 4 1 0 1, 1 -1 1 0 0, 1 1 1 1 0, 4 1 1 0 0, 4 1 1 0 1, \
             4 4 1 1 0, -1 4 0 0 0, -1 4 0 0 1, -1 4 0 0 1, -1 4 0 0 1",
            "0 6 1 1 1, 0 0 1 1 1, 1 1 1 1 1, 2 2 1 1 1, 3 3 1 1 1, \
             4 4 1 1 1, 5 5 1 1 1, 6 6 1 1 1, 6 6 1 1 1, 6 6 1 1 1",
            "3 3 1 0 1, 3 -1 1 0 0, 3 -1 1 0 0, 3 -1 1 0 0, 3 3 1 1 0, \
             -1 3 0 0 0, -1 3 0 0 0, -1 3 0 0 1, -1 3 0 0 1, -1 3 0 0 1",
            "-1 -1 0 0 0, -1 -1 0 0 0, -1 -1 0 0 0, -1 -1 0 0 0, -1 -1 0 0 0, \
             -1 -1 0 0 0, -1 -1 0 0 0, -1 -1 0 0 0, -1 -1 0 0 0, -1 -1 0 0 0"
        ])
    );
}
