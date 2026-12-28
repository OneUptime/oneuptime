//! However deep a script nests, it runs or says that it goes too deep: it
//! never takes the server's own stack, which every other run would end with.

use crate::words::without_place;
use ou_sandbox::{SandboxOptions, SandboxResult, SandboxRunner};
use serde_json::{json, Value};
use std::error::Error;
use std::sync::mpsc;
use std::time::Duration;

async fn run(code: &str) -> SandboxResult {
    SandboxRunner::new()
        .run_code(code, SandboxOptions::default())
        .await
}

const TOO_DEEP: &str = "Maximum call stack size exceeded";
const DEEP: usize = 20_000;

/// Whatever nests deep is read and run, or the script says that it goes too deep, or that it takes
/// too much memory: each function keeps the text it is written as.
#[tokio::test]
async fn every_recursive_construct_runs_or_says_it_goes_too_deep() {
    let shapes: Vec<(&str, String, Value)> = vec![
        (
            "prefix operators",
            format!("return {}1;", "!".repeat(DEEP)),
            json!(true),
        ),
        (
            "typeof chain",
            format!("return {}1;", "typeof ".repeat(DEEP)),
            json!("string"),
        ),
        (
            "await chain",
            format!("return {}1;", "await ".repeat(DEEP)),
            json!(1),
        ),
        (
            "exponent chain",
            format!("return 1{};", " ** 1".repeat(DEEP)),
            json!(1),
        ),
        (
            "assignment chain",
            format!("let a; {}1; return a;", "a = ".repeat(DEEP)),
            json!(1),
        ),
        (
            "ternary chain",
            format!("return {}0;", "1 ? 1 : ".repeat(DEEP)),
            json!(1),
        ),
        (
            "nested arrays",
            format!("return {}1{}.length;", "[".repeat(DEEP), "]".repeat(DEEP)),
            json!(1),
        ),
        (
            "nested objects",
            format!(
                "return Object.keys({}1{});",
                "{a:".repeat(DEEP),
                "}".repeat(DEEP)
            ),
            json!(["a"]),
        ),
        (
            "nested calls",
            format!("return {}1{};", "String(".repeat(DEEP), ")".repeat(DEEP)),
            json!("1"),
        ),
        (
            "arrow chain",
            format!("return typeof ({}1);", "x => ".repeat(DEEP)),
            json!("function"),
        ),
        (
            "nested parentheses",
            format!("return {}1{};", "(".repeat(DEEP), ")".repeat(DEEP)),
            json!(1),
        ),
        (
            "nested template literals",
            format!("return {}1{};", "`${".repeat(DEEP), "}`".repeat(DEEP)),
            json!("1"),
        ),
        (
            "nested blocks",
            format!("{}return 1;{}", "{".repeat(DEEP), "}".repeat(DEEP)),
            json!(1),
        ),
        (
            "nested ifs",
            format!("{}return 1;", "if (true) ".repeat(DEEP)),
            json!(1),
        ),
    ];
    for (shape, code, value) in shapes {
        let result = run(&code).await;
        match result.script_error.as_deref() {
            None => assert_eq!(result.return_value, value, "{shape}"),
            Some(message) => assert!(
                message == TOO_DEEP || message.starts_with("Script memory limit exceeded"),
                "{shape}: {message}"
            ),
        }
    }
}

#[tokio::test]
async fn ordinary_nesting_still_parses_and_runs() {
    let parens = format!("return {}7{};", "(".repeat(60), ")".repeat(60));
    assert_eq!(run(&parens).await.return_value, json!(7));

    let arrays = format!("return {}7{};", "[".repeat(30), "]".repeat(30));
    let mut expected = json!(7);
    for _ in 0..30 {
        expected = json!([expected]);
    }
    assert_eq!(run(&arrays).await.return_value, expected);

    let negations = format!("return {}true;", "!".repeat(40));
    assert_eq!(run(&negations).await.return_value, json!(true));

    let powers = format!("return 2{};", " ** 1".repeat(40));
    assert_eq!(run(&powers).await.return_value, json!(2));

    let templates = format!("return {}7{};", "`${".repeat(20), "}`".repeat(20));
    assert_eq!(run(&templates).await.return_value, json!("7"));
}

/// Runs `code` on a thread of its own and waits at most `limit` for it, so a
/// parser that never finishes fails the test instead of hanging it.
fn run_within(code: String, limit: Duration) -> Result<SandboxResult, Box<dyn Error>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        if let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            let result =
                runtime.block_on(SandboxRunner::new().run_code(&code, SandboxOptions::default()));
            let _ = tx.send(result);
        }
    });
    Ok(rx.recv_timeout(limit)?)
}

#[test]
fn nested_parentheses_are_parsed_in_linear_time() -> Result<(), Box<dyn Error>> {
    // Each `(a = ...)` level used to be parsed once as arrow parameters and
    // again as an expression: 2^40 steps here, for ever in practice.
    let code = format!("let a; return {}1{};", "(a = ".repeat(40), ")".repeat(40));
    let result = run_within(code, Duration::from_secs(30))?;
    assert_eq!(result.script_error, None);
    assert_eq!(result.return_value, json!(1));
    Ok(())
}

/// Each construct is read once, however deep it nests.
#[test]
fn whatever_nests_is_parsed_in_a_time_in_line_with_its_length() -> Result<(), Box<dyn Error>> {
    let nested = |open: &str, middle: &str, close: &str, levels: usize| {
        format!("{}{middle}{}", open.repeat(levels), close.repeat(levels))
    };
    let cases = [
        (
            format!("let a, x; {};", nested("[a = ", "[x + 1] = 1", "] = 1", 40)),
            Err("Invalid destructuring assignment target"),
        ),
        (
            format!(
                "let a, x; ({});",
                nested("{a = ", "{a: x + 1} = 1", "} = 1", 40)
            ),
            Err("Invalid destructuring assignment target"),
        ),
        (
            format!(
                "let calls = 0; const call = (f) => {{ calls++; f(); }}; {} return calls;",
                nested("for (call(() => {", "", "}); false;) {}", 30)
            ),
            Ok(json!(30)),
        ),
        (
            format!(
                "let calls = 0; const call = (f) => {{ calls++; f(); }}; {} return calls;",
                nested("for (const {a = call(() => {", "", "})} of [{}]) {}", 30)
            ),
            Ok(json!(30)),
        ),
        (
            format!("return {};", nested("`${", "'}`'", "}`", 60_000)),
            Err(TOO_DEEP),
        ),
        (
            format!("return {};", nested("(", "1", ") / 1", 40_000)),
            Err(TOO_DEEP),
        ),
    ];
    for (code, expected) in cases {
        let shape: String = code.chars().take(90).collect();
        let result = run_within(code, Duration::from_secs(20))
            .map_err(|error| format!("{shape}: {error}"))?;
        match expected {
            Ok(value) => {
                assert_eq!(result.script_error, None, "{shape}");
                assert_eq!(result.return_value, value, "{shape}");
            }
            Err(message) => {
                let error = without_place(result.script_error.as_deref());
                assert_eq!(error, Some(message), "{shape}");
            }
        }
    }
    Ok(())
}

/// The script's own text, and one that it makes, end the script when they nest too deep.
#[tokio::test]
async fn templates_that_nest_too_deep_end_the_script() {
    for levels in [90_000, 1_000_000] {
        let open = "`${".repeat(levels);
        assert_eq!(
            run(&open).await.script_error.as_deref(),
            Some(TOO_DEEP),
            "{levels} levels"
        );
        let made = format!("return new Function('`${{'.repeat({levels}));");
        assert_eq!(
            run(&made).await.script_error.as_deref(),
            Some(TOO_DEEP),
            "{levels} levels, made by the script"
        );
    }
}

#[tokio::test]
async fn a_template_ends_where_javascript_ends_it() {
    let result = run(r#"
        const a = 2;
        function* asks() { yield `${yield}!`; }
        const asked = asks();
        asked.next();
        function* twoLines() { yield
            `a`; }
        return [
            `${`${a}`}`,
            `a${{ b: { c: 1 } }.b.c}d`,
            `${[1, 2].map((x) => { return `<${x}>`; }).join(`${";"}`)}`,
            `${"}"}${'`'}`,
            `${/[`}]/.test("`")}`,
            `${a /* } ` */}`,
            `${a // } `
            }`,
            `$${a}$`,
            `\${a}`,
            `{${a}}`,
            `}${a}${a}{`,
            `${a, `${(() => { if (a) { return "in"; } })()}`}`,
            `${a}` / 1,
            String.raw`\n${a}\t${`\r`}`,
            asked.next("yes").value,
            [...twoLines()],
        ];
        "#)
    .await;
    assert_eq!(result.script_error, None);
    assert_eq!(
        result.return_value,
        json!([
            "2",
            "a1d",
            "<1>;<2>",
            "}`",
            "true",
            "2",
            "2",
            "$2$",
            "${a}",
            "{2}",
            "}22{",
            "in",
            2,
            "\\n2\\t\r",
            "yes!",
            [null]
        ])
    );
    for (code, message) in [
        ("return `${}`;", "Unexpected token '}'"),
        ("return `${1 +}`;", "Unexpected token '}'"),
        ("return `${1 2}`;", "Missing } in template expression"),
        ("return `${1; 2}`;", "Missing } in template expression"),
        ("return `a${1}b", "Unexpected end of input"),
        ("return `a${1", "Unexpected end of input"),
        ("return `${{a: 1}`;", "Unexpected end of input"),
    ] {
        assert_eq!(
            without_place(run(code).await.script_error.as_deref()),
            Some(message),
            "{code}"
        );
    }
}

#[tokio::test]
async fn the_head_of_a_loop_says_what_it_goes_through() {
    let result = run(r#"
        const seen = [];
        const o = {};
        let of, x;
        for (of of [1, 2]) seen.push(of);
        for (let of of [3]) seen.push(of);
        for (let of = 4; of < 5; of++) seen.push(of);
        for (o.in of [5]) seen.push(o.in);
        for (o["of"] in { six: 6 }) seen.push(o.of);
        for ([x, o.y = 8] of [[7]]) seen.push(x, o.y);
        for ({ x, z: o.z } of [{ x: 9, z: 10 }]) seen.push(x, o.z);
        for (const { a: [b] } of [{ a: [11] }]) seen.push(b);
        for (x = ("a" in { a: 1 }) ? 12 : 0; x < 13; x++) seen.push(x);
        for (x = 13, of = 0; of < 1; of++) seen.push(x);
        for await (const later of [Promise.resolve(14)]) seen.push(later);
        for (; x < 15; x++) seen.push(x + 1);
        for (x && of; of < 2; of++) seen.push(15 + of);
        for (`${of}`; of < 3; of++) seen.push(15 + of);
        return seen;
        "#)
    .await;
    assert_eq!(result.script_error, None);
    assert_eq!(
        result.return_value,
        json!([1, 2, 3, 4, 5, "six", 7, 8, 9, 10, 11, 12, 13, 14, 14, 15, 16, 17])
    );
}

#[tokio::test]
async fn arrow_functions_are_still_told_from_parenthesised_expressions() {
    let result = run(r#"
        const withDefaults = (a = (1), b = [2, (3)], c = { d: (4) }) => a + b[1] + c.d;
        const asyncArrow = async (x) => x * 2;
        const grouped = (1 + 2) * (3);
        const called = ((x) => x + 1)(1);
        return [withDefaults(), await asyncArrow(4), grouped, called];
        "#)
    .await;
    assert_eq!(result.script_error, None);
    assert_eq!(result.return_value, json!([8, 8, 9, 2]));

    // Arrow parameters must be names, as in JavaScript.
    let bad = run("const f = (1) => 2;").await;
    assert_eq!(
        bad.script_error.as_deref(),
        Some("Invalid destructuring assignment target (line 1, column 12)")
    );
    let unclosed = run("const f = (a, b").await;
    assert!(unclosed.script_error.is_some());
}

/// The script's memory bounds how long it may be, and nothing else.
#[tokio::test]
async fn a_script_of_a_million_statements_runs() {
    let result = run(&format!("{}return 1;", "1;".repeat(1_000_000))).await;
    assert_eq!(result.script_error, None);
    assert_eq!(result.return_value, json!(1));
}
