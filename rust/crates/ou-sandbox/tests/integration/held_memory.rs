//! What a script holds takes about as much memory as is counted for it, whatever it is made of,
//! and no more while all of it is let go. Each test measures the process it has for itself.

use ou_sandbox::{SandboxOptions, SandboxRunner};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Lets a script make values as `made` says until it holds the 16 MB it may.
async fn takes_what_is_counted(made: &str) -> TestResult {
    let make = |count: &str| {
        format!(
            "class Point {{ constructor(x) {{ this.x = x; }} }}
             const parent = {{}}, buffer = new ArrayBuffer(8), list = [];
             for (let n = 0; n < {count}; n++) {{ list.push({made}); }}"
        )
    };
    stops_within_its_memory(&make("10"), &make("Infinity")).await
}

/// Runs `little`, and then `much`, which takes no more than the 16 MB it may.
async fn stops_within_its_memory(little: &str, much: &str) -> TestResult {
    let run = |code: &str| {
        let options = SandboxOptions {
            script_timeout_ms: 30_000,
            memory_limit_bytes: 16 * 1024 * 1024,
            ..SandboxOptions::default()
        };
        let code = code.to_string();
        async move { SandboxRunner::new().run_code(&code, options).await }
    };
    assert_eq!(run(little).await.script_error, None);
    let before = ou_testkit::most_memory_kb()?;
    let error = run(much).await.script_error.unwrap_or_default();
    let took = ou_testkit::most_memory_kb()? - before;
    assert!(
        error.starts_with("Script memory limit exceeded ("),
        "{error}"
    );
    assert!(took < 19_000, "{took} kB");
    Ok(())
}

macro_rules! take_what_is_counted {
    ($($name:ident: $made:expr,)+) => {
        $(#[tokio::test]
        async fn $name() -> TestResult {
            takes_what_is_counted($made).await
        })+
    };
}

take_what_is_counted! {
    objects: "{ x: n }",
    objects_of_ten_names: "{ a: 1, b: 2, c: 3, d: 4, e: 5, f: 6, g: 7, h: 8, i: 9, j: 10 }",
    objects_with_names_of_their_own: "{ ['name ' + n]: n }",
    objects_with_getters: "{ get x() { return n; } }",
    objects_with_numbered_places: "{ 1: n }",
    objects_read_from_json: "JSON.parse('{\"a\": [1], \"b\": {\"c\": 2}}')",
    objects_with_a_parent: "Object.create(parent)",
    instances: "new Point(n)",
    classes: "class { a = n; b() {} }",
    functions: "function () { return n; }",
    functions_in_a_scope: "(() => { const a = n, b = n; return () => a + b; })()",
    functions_of_a_loop: "() => n",
    methods_read_from_a_value: "list.push",
    maps: "new Map([[n, n]])",
    iterators: "[n].values()",
    matches: "'abc'.matchAll(/b/g)",
    expressions: "/a/g",
    dates: "new Date(n)",
    big_integers: "BigInt(n)",
    symbols: "Symbol.for('name ' + n)",
    views_of_a_buffer: "new Uint8Array(buffer), new DataView(buffer)",
    promises: "Promise.resolve(n).then(() => n)",
    proxies: "new Proxy(parent, parent)",
    hashes: "crypto.createHash('sha256')",
}

/// What a script returns is copied for whoever ran it.
#[tokio::test]
async fn the_copy_of_a_result() -> TestResult {
    for one in ["{ a: 1 }", "{ 1: 1 }", "[1]", "new Uint8Array(1)", "'a'"] {
        let results = |count: usize| format!("return Array({count}).fill({one});");
        stops_within_its_memory(&results(10), &results(300_000)).await?;
    }
    Ok(())
}
