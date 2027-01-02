//! Values nest as deep as a script's memory holds them. What goes through all their levels at
//! once may go too deep: then the script fails, and never the server.

use ou_sandbox::{SandboxOptions, SandboxResult, SandboxRunner};
use serde_json::json;

const TOO_DEEP: &str = "Maximum call stack size exceeded";

async fn run_unbounded(code: &str) -> SandboxResult {
    SandboxRunner::new()
        .run_code(
            code,
            SandboxOptions {
                script_timeout_ms: 600_000,
                fuel_limit: u64::MAX,
                memory_limit_bytes: usize::MAX,
                ..SandboxOptions::default()
            },
        )
        .await
}

#[tokio::test]
async fn values_nest_as_deep_as_the_memory_holds() {
    let result = run_unbounded(
        "let a = []; for (let i = 0; i < 100000; i++) a = [a];
         let depth = 0; for (let b = a; b.length; b = b[0]) depth++;
         const made = { deep: JSON.parse('['.repeat(5000) + ']'.repeat(5000)) };
         return [depth, JSON.stringify(made).length];",
    )
    .await;
    assert_eq!(result.script_error, None);
    assert_eq!(result.return_value, json!([100_000, 10_009]));
}

/// Functions, lists and clients that each hold the one before, far more of them than any stack is
/// deep, are let go of: by the script itself, and with the run.
#[tokio::test]
async fn a_long_chain_of_values_that_hold_each_other_is_let_go_of() {
    for chain in [
        "const around = (held) => () => held;
         let last = 0; for (let i = 0; i < 1_000_000; i++) last = around(last);",
        "let last = axios; for (let i = 0; i < 50_000; i++) last = axios.create(last);",
        "let last = new Array(1_000_000).fill(0).reduce((held) => [held], []);",
        "let last = new Array(300_000).fill(0).reduce(Array.of);",
    ] {
        for end in ["last = null; return 'done';", "return 'done';"] {
            let result = run_unbounded(&format!("{chain} {end}")).await;
            assert_eq!(result.script_error, None, "{chain} {end}");
            assert_eq!(result.return_value, json!("done"), "{chain} {end}");
        }
    }
}

/// A script can catch what goes too deep in its own functions and in most built-in ones.
#[tokio::test]
async fn going_too_deep_can_be_caught() {
    for walk in [
        "JSON.stringify(a)",
        "String(a)",
        "(function down() { return down() + 1; })()",
    ] {
        let result = run_unbounded(&format!(
            "let a = []; for (let i = 0; i < 100000; i++) a = [a];
             try {{ {walk}; }} catch (error) {{ return [error.name, error.message]; }}"
        ))
        .await;
        assert_eq!(result.script_error, None, "{walk}");
        assert_eq!(
            result.return_value,
            json!(["RangeError", TOO_DEEP]),
            "{walk}"
        );
    }
}

#[tokio::test]
async fn whatever_goes_too_deep_ends_the_script_and_not_the_process() {
    for code in [
        "const a = []; a.push(a); return a.flat(Infinity);",
        "return JSON.parse('['.repeat(3000000) + ']'.repeat(3000000)).length;",
        "return new Function('return ' + '('.repeat(500000) + '1' + ')'.repeat(500000))();",
        "const down = () => down() + 1; return down();",
    ] {
        let result = run_unbounded(code).await;
        assert_eq!(result.script_error.as_deref(), Some(TOO_DEEP), "{code}");
        assert!(!result.has_engine_stopped, "{code}");
    }
}

/// What a script catches when it runs `code` after `given`, or what ended the run.
async fn caught(given: &str, code: &str) -> String {
    let code = format!(
        "{given} try {{ {code}; return 'nothing'; }} catch (e) {{ return e.name + ': ' + e.message; }}"
    );
    let ran = SandboxRunner::new()
        .run_code(&code, SandboxOptions::default())
        .await;
    match ran.script_error {
        Some(error) => format!("the run ended: {error}"),
        None => ran.return_value.as_str().unwrap_or_default().to_string(),
    }
}

/// What the engine reads by calling itself, 50,000 levels deep.
#[tokio::test]
async fn what_is_too_deep_to_read_is_an_error_the_script_can_catch() {
    let given = "const nested = (around, value) => {
             for (let n = 0; n < 50_000; n++) value = around(value);
             return value;
         };
         const proxy = () => nested((of) => new Proxy(of, {}), function () {});
         const source = (before, after, start = 'return ') =>
             new Function(start + before.repeat(50_000) + '1' + after.repeat(50_000));";
    let mut others = Vec::new();
    for read in [
        "nested((of) => [of], []).flat(Infinity)",
        "String(nested((of) => [of], []))",
        "JSON.stringify(nested((of) => [of], []))",
        "JSON.parse('['.repeat(50_000) + ']'.repeat(50_000), (key, value) => value)",
        "proxy().x",
        "proxy().x = 1",
        "'x' in proxy()",
        "delete proxy().x",
        "Object.keys(proxy())",
        "Object.getPrototypeOf(proxy())",
        "Object.setPrototypeOf(proxy(), null)",
        "Object.getOwnPropertyDescriptor(proxy(), 'x')",
        "Object.defineProperty(proxy(), 'x', { value: 1 })",
        "proxy()()",
        "new (proxy())()",
        "source('[', ']')",
        "source('(', ')')",
        "source('f(', ')')",
        "source('{ a: ', '}')",
        "source('`${', '}`')",
        "source('class { static a = ', '}')",
        "source('x => ', '')",
        "source('function () { return ', '}')",
        "source('1 ? 1 : ', '')",
        "source('a = ', '')",
        "source('new ', '')",
        "source('if (1) ', ';', '')",
        "source('{', '}', '')",
        "new Function('return ' + '2 ** '.repeat(70_000) + '1')",
    ] {
        let caught = caught(given, read).await;
        if caught != format!("RangeError: {TOO_DEEP}") {
            others.push((read, caught));
        }
    }
    // The engine reads these as deep as they are.
    for read in [
        "nested((of) => ({ of }), {})",
        "JSON.parse('['.repeat(50_000) + ']'.repeat(50_000))",
        "source('typeof ', '')",
        "source('!', '')",
        "source('- ', '')",
    ] {
        let caught = caught(given, read).await;
        if caught != "nothing" {
            others.push((read, caught));
        }
    }
    assert_eq!(others, []);
}

/// A function that calls itself through what calls it back.
#[tokio::test]
async fn going_too_deep_through_a_built_in_can_be_caught() {
    let mut others = Vec::new();
    for call in [
        "[1].map(f)",
        "[1].reduce(f, 0)",
        "[2, 1].sort(f)",
        "[[1]].flatMap(f)",
        "Array.from([1], f)",
        "new Map([[1, 1]]).forEach(f)",
        "'a'.replace('a', f)",
        "'a'.replace(/a/g, f)",
        "JSON.parse('[1]', f)",
        "JSON.stringify([1], f)",
        "JSON.stringify({ toJSON: f })",
        "f.call()",
        "f.apply(null, [1])",
        "Reflect.apply(f, null, [])",
        "f.bind(null)()",
        "`${{ toString: f }}`",
        "+{ valueOf: f }",
        "({ get x() { return f(); } }).x",
        "new Proxy({}, { get: f }).x",
        "[...{ [Symbol.iterator]: f }]",
        "new (class { constructor() { f(); } })()",
        "(function* () { f(); })().next()",
        "({}) instanceof { [Symbol.hasInstance]: f }",
        "new Function('f', 'f()')(f)",
    ] {
        let caught = caught(&format!("const f = () => {call};"), "f()").await;
        if caught != format!("RangeError: {TOO_DEEP}") {
            others.push((call, caught));
        }
    }
    assert_eq!(others, []);
}
