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

/// Runs `little`, and then `much`, which has no memory left for all it wants.
async fn stops_within_its_memory(little: &str, much: &str) -> TestResult {
    let error = keeps_to_its_memory(little, much).await?;
    assert!(
        error.starts_with("Script memory limit exceeded ("),
        "{error}"
    );
    Ok(())
}

/// Runs `little`, and then `much`, which takes about the 16 MB it may beside what any script
/// takes. Gives what it ended with, nothing if it came to its end.
async fn keeps_to_its_memory(
    little: &str,
    much: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    let run = |code: &str| {
        let options = SandboxOptions {
            script_timeout_ms: 30_000,
            memory_limit_bytes: 16 * 1024 * 1024,
            ..SandboxOptions::default()
        };
        let code = code.to_string();
        async move { SandboxRunner::new().run_code(&code, options).await }
    };
    // The first script of a process makes the engine ready.
    assert_eq!(run(little).await.script_error, None);
    // Each script needs some memory of its own to run in. Depending on the machine, the process has
    // it still from the script before or asks for it once more.
    let mut took = Vec::new();
    let mut error = String::new();
    for code in [little, much] {
        ou_testkit::forget_most_memory()?;
        let before = ou_testkit::most_memory_kb()?;
        error = run(code).await.script_error.unwrap_or_default();
        took.push(ou_testkit::most_memory_kb()? - before);
    }
    let holds = took[1].saturating_sub(took[0]);
    // The engine takes a few MB more while it runs one that fills its memory, up to 4.5 MB.
    assert!(holds < 24_000, "{holds} kB of {took:?}, {error}");
    Ok(error)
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
    promises_of_lists: "Promise.all([new Promise(() => {})])",
    proxies: "new Proxy(parent, parent)",
    hashes: "crypto.createHash('sha256')",
}

/// A list that is an item of itself is not copied for each time it is met.
#[tokio::test]
async fn a_list_inside_itself() -> TestResult {
    for read in [
        "list.flat(Infinity)",
        "list.toLocaleString()",
        "String(list)",
        "JSON.stringify(list)",
    ] {
        let inside_itself = |count: usize| {
            format!(
                "const list = Array({count}).fill(1);
                 list[0] = list;
                 try {{ {read}; }} catch {{}}"
            )
        };
        assert_eq!(
            keeps_to_its_memory(&inside_itself(10), &inside_itself(3_000)).await?,
            ""
        );
    }
    Ok(())
}

/// Calls inside each other are on a stack of their own, which has an end.
#[tokio::test]
async fn calls_inside_each_other() -> TestResult {
    let calls = |times: &str| {
        format!("const f = (n) => n ? 1 + f(n - 1) : 0; try {{ f({times}); }} catch {{}}")
    };
    let error = keeps_to_its_memory(&calls("50"), &calls("Infinity")).await?;
    assert_eq!(error, "");
    Ok(())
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

/// Lets a function run `step`, in which it is called again, until that is done thirty times.
async fn holds_what_is_counted(step: &str) -> TestResult {
    let inside_itself = |times: u32| {
        format!(
            "const list = Array(50000).fill(1), text = 'x'.repeat(1000000), sink = () => 0;
             let left = {times};
             function f() {{ if (--left === 0) throw 'done'; {step}; }}
             try {{ f(); }} catch (thrown) {{ if (thrown !== 'done') throw thrown; }}"
        )
    };
    let error = keeps_to_its_memory(&inside_itself(2), &inside_itself(30)).await?;
    assert!(
        error.is_empty() || error.starts_with("Script memory limit exceeded ("),
        "{error}"
    );
    Ok(())
}

macro_rules! hold_what_is_counted {
    ($($name:ident: $step:expr,)+) => {
        $(#[tokio::test]
        async fn $name() -> TestResult {
            holds_what_is_counted($step).await
        })+
    };
}

hold_what_is_counted! {
    a_list_gone_through: "list.forEach(() => f())",
    a_list_gone_through_backwards: "list.findLast(() => f())",
    a_list_made_from_a_list: "list.map(() => f())",
    a_list_of_chosen_items: "list.filter(() => f())",
    a_list_reduced: "list.reduce(() => f())",
    a_list_of_lists: "[0, 1].flatMap((n) => n ? f() : list)",
    a_list_put_in_order: "list.sort(() => f())",
    a_list_from_items: "Array.from(list, () => f())",
    items_in_groups: "Object.groupBy(list, () => f())",
    arguments_of_a_function: "sink(...list, f())",
    arguments_of_a_built_in: "Math.max(...list, f())",
    a_text_of_parts: "`${text}${f()}`",
    a_text_with_replaced_parts: "text.replace(/$/, f)",
    a_text_with_a_replaced_part: "text.replace('x', f)",
    the_name_of_a_property: "({ [text]: f() })",
    a_list_written_as_json: "JSON.stringify(list, (name, value) => name ? f() : value)",
    numbers_of_a_view: "new Uint8Array(50000).map(() => f())",
}
