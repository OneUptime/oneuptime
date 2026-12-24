//! A script's regular expressions with look-aheads, look-behinds and parts that refer back to a
//! group find what they find in Node.js, in long texts too.

use ou_sandbox::js::regexp::{JsRegExp, RegExpMatch};
use ou_sandbox::{SandboxOptions, SandboxResult, SandboxRunner};
use serde_json::{json, Value};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Random patterns and texts, and what V8 (Node.js 26) finds: `[pattern, flags, [[text, place, the
/// match that starts there with the y flag, every match with the g flag], ...]]`, each match as
/// `[index, groups]`.
const NODE_PATTERNS: &str = include_str!("../fixtures/node_script_patterns.json");

async fn run(code: &str, options: SandboxOptions) -> SandboxResult {
    SandboxRunner::new().run_code(code, options).await
}

#[test]
fn a_pattern_finds_what_node_finds() -> TestResult {
    type Case = (String, String, Vec<(String, usize, Value, Value)>);
    let told = |found: &RegExpMatch| json!([found.utf16_index, found.groups]);
    for (pattern, flags, texts) in serde_json::from_str::<Vec<Case>>(NODE_PATTERNS)? {
        let expression = JsRegExp::compile(&pattern, &flags)?;
        for (text, place, there, every) in texts {
            let before: usize = text
                .chars()
                .scan(0, |units, c| {
                    *units += c.len_utf16();
                    (*units <= place).then_some(c.len_utf8())
                })
                .sum();
            let found = expression.match_at(&text, before, true);
            let found = found.as_ref().map_or(Value::Null, told);
            assert_eq!(found, there, "/{pattern}/{flags} at {place} of {text:?}");
            let found: Value = expression.find_all(&text).iter().map(told).collect();
            assert_eq!(found, every, "/{pattern}/{flags} in {text:?}");
        }
    }
    Ok(())
}

/// The same patterns and texts, in a script.
#[tokio::test]
async fn a_scripts_pattern_finds_what_node_finds() -> TestResult {
    let cases: Value = serde_json::from_str(NODE_PATTERNS)?;
    let options = SandboxOptions {
        args: json!({ "cases": cases }).into(),
        script_timeout_ms: 60_000,
        ..SandboxOptions::default()
    };
    let result = run(
        r"const wrong = [];
        let asked = 0;
        const told = found =>
            found && [found.index, [...found].map(group => group === undefined ? null : group)];
        const ask = (pattern, flags, text, found, there) => {
            asked++;
            if (JSON.stringify(found) !== JSON.stringify(there)) wrong.push([pattern, flags, text, found, there]);
        };
        for (const [pattern, flags, texts] of args.cases) {
            for (const [text, place, there, every] of texts) {
                const here = new RegExp(pattern, flags + 'y');
                here.lastIndex = place;
                ask(pattern, flags, text, told(here.exec(text)), there);
                const all = new RegExp(pattern, flags + 'g');
                ask(pattern, flags, text, [...text.matchAll(all)].map(told), every);
            }
        }
        return { wrong, asked };",
        options,
    )
    .await;
    assert_eq!(result.script_error, None);
    assert_eq!(result.return_value, json!({ "wrong": [], "asked": 1_416 }));
    Ok(())
}

#[tokio::test]
async fn patterns_people_write_match_long_texts() {
    let result = run(
        r#"const x = 'x'.repeat(200000);
        return {
            betweenTwoWords: ('START' + 'x\n'.repeat(100000) + 'END')
                .match(/START((?:(?!END)[\s\S])+?)END/)[1].length,
            whatTagsHold: ('<b>' + x + '</b> <b>y</b>').match(/<b>((?:(?!<\/b>).)*)<\/b>/g)
                .map(tag => tag.length),
            inQuotes: ('a="' + x + '"').match(/(["'])(?:\\.|(?!\1)[^\\])*\1/)[0].length,
            numbers: 'a1 22 3.5 b4c 77,'.repeat(12000)
                .match(/(?<![\w.])\d+(?:\.\d+)?(?![\w.])/g).length,
            password: /^(?=.*[a-z])(?=.*[A-Z])(?=.*\d)(?=.*[^\w\s]).{8,}$/.test(x + 'B1!'),
            jsonText: ('{"a":"' + x + '"}').match(/"((?:[^"\\]|\\.)*)"(?=\s*[,}])/)[1].length,
            inBrackets: ('[' + x + ']').match(/(?<=\[).*?(?=\])/)[0].length,
            sameTag: ('<p>' + x + '</p>').match(/<(\w+)[^>]*>([\s\S]*?)<\/\1>/)[2].length,
            aWordTwice: ('ab cd '.repeat(33333) + 'end end').match(/(\w+)\s+\1/)[0],
            wordsTwice: ('the the ' + x + ' end end').replace(/\b(\w+)\s+\1\b/g, '$1').length,
        };"#,
        SandboxOptions {
            script_timeout_ms: 60_000,
            ..SandboxOptions::default()
        },
    )
    .await;
    assert_eq!(result.script_error, None);
    assert_eq!(
        result.return_value,
        json!({
            "betweenTwoWords": 200_000,
            "whatTagsHold": [200_007, 8],
            "inQuotes": 200_002,
            "numbers": 36_000,
            "password": true,
            "jsonText": 200_000,
            "inBrackets": 200_000,
            "sameTag": 200_000,
            "aWordTwice": "end end",
            "wordsTwice": 200_008,
        })
    );
}

#[tokio::test]
async fn a_group_holds_what_it_captured_last() {
    let result = run(
        r"const groups = found => found.map(group => group === undefined ? 'undefined' : group);
        return [
            groups(/(z)((a+)?(b+)?(c))*/.exec('zaacbbbcac')),
            groups(/^(?:(\d+)|(\w+)|\s)+$/.exec('12 ab')),
            groups('1053'.match(/(?<=(\d+)(\d+))$/)),
            groups('x'.match(/x(a){0}/)),
            /a\1/.test('a\u0001'),
            groups('a\u0002'.match(/(a)\2/)),
            groups('k<b>'.match(/\k<b>/)),
            groups('aa'.match(/\k<b>(?<b>a)\k<b>/)),
        ];",
        SandboxOptions::default(),
    )
    .await;
    assert_eq!(result.script_error, None);
    assert_eq!(
        result.return_value,
        json!([
            ["zaacbbbcac", "z", "ac", "a", "undefined", "c"],
            ["12 ab", "undefined", "ab"],
            ["", "1", "053"],
            ["x", "undefined"],
            true,
            ["a\u{2}", "a"],
            ["k<b>"],
            ["aa", "a"],
        ])
    );
}

#[tokio::test]
async fn a_match_ends_with_the_scripts_time_and_memory() {
    // The engine itself is compiled for the first script.
    run("return 1;", SandboxOptions::default()).await;
    // A match that is not found in time is no answer: a look-ahead that must not match would hold.
    for code in [
        "return /(?=a)(a+)+c/.test('a'.repeat(50));",
        "return /(?!(a+)+c)/.test('a'.repeat(50));",
        "try { return /(?<=c(a+)+)b/.test('a'.repeat(50) + 'b'); } catch (error) { return 1; }",
    ] {
        let options = SandboxOptions {
            script_timeout_ms: 500,
            ..SandboxOptions::default()
        };
        let result = run(code, options).await;
        let said = result.script_error.as_deref();
        assert_eq!(said, Some("Script execution timed out."), "{code}");
    }

    let tag = "/<b>(?:(?!<.b>).)*<.b>/.test('<b>' + 'x'.repeat(LENGTH))";
    let options = SandboxOptions {
        memory_limit_bytes: 16 * 1024 * 1024,
        ..SandboxOptions::default()
    };
    let small = run(
        &format!("return {};", tag.replace("LENGTH", "2000000")),
        options,
    )
    .await;
    let said = small.script_error.unwrap_or_default();
    assert!(said.starts_with("Script memory limit exceeded"), "{said}");

    // What is left to try is in the script's memory too, and counts.
    let options = SandboxOptions {
        script_timeout_ms: 60_000,
        ..SandboxOptions::default()
    };
    let many = run(
        &format!("return {};", tag.replace("LENGTH", "5000000")),
        options,
    )
    .await;
    let said = many.script_error.unwrap_or_default();
    assert!(said.starts_with("Script memory limit exceeded"), "{said}");
}
