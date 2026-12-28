//! Errors as a script sees and reports them, against Node running the same
//! code as `VMRunner` does. A script's error is reported by its `message`
//! alone. An object without one is shown as it is, and any other value that
//! is not a text is reported as "Sandbox script failed".

use ou_sandbox::{SandboxOptions, SandboxResult, SandboxRunner};
use serde_json::json;

async fn run(code: &str) -> SandboxResult {
    SandboxRunner::new()
        .run_code(code, SandboxOptions::default())
        .await
}

/// What an object without a message is reported by, before the object itself.
macro_rules! not_an_error {
    ($shown:literal) => {
        concat!("The script threw an object that is not an Error: ", $shown)
    };
}

#[tokio::test]
async fn a_scripts_error_is_reported_by_its_message() {
    for (code, message) in [
        ("return missing + 1;", "missing is not defined"),
        ("const o = {}; return o.nope();", "o.nope is not a function"),
        (
            "const o = {a: {}}; return o.a.b();",
            "o.a.b is not a function",
        ),
        (
            "const o = {}; const k = 'z'; return o[k]();",
            "o[k] is not a function",
        ),
        ("const o = {}; return o['q']();", "o.q is not a function"),
        (
            "const arr = [1]; return arr[0]();",
            "arr[0] is not a function",
        ),
        ("const s = 'ab'; return s();", "s is not a function"),
        (
            "const o = {a: {}}; return o.a.b.c();",
            "Cannot read properties of undefined (reading 'c')",
        ),
        (
            "const n = null; return n.x;",
            "Cannot read properties of null (reading 'x')",
        ),
        (
            "let u; return u[0];",
            "Cannot read properties of undefined (reading '0')",
        ),
        ("const f = 1; return new f();", "f is not a constructor"),
        (
            "const o = {a: {}}; return new o.a();",
            "o.a is not a constructor",
        ),
        (
            "return new crypto.Agent();",
            "crypto.Agent is not a constructor",
        ),
        ("throw 'plain';", "plain"),
        ("throw {message: 'obj msg'};", "obj msg"),
        ("throw new TypeError('te msg');", "te msg"),
        // A message is the script's own, whatever it starts with.
        ("throw new Error('TypeError: kept');", "TypeError: kept"),
        (
            "const f = () => { throw new Error('TypeError: kept'); }; f();",
            "TypeError: kept",
        ),
        ("return Promise.reject(new Error('rejected'));", "rejected"),
        ("await Promise.reject('why');", "why"),
        ("const f = () => { throw {message: 5}; }; f();", "5"),
        // An object without a message is shown, where Node only said that it is no Error.
        ("throw {code: 1};", not_an_error!("{\"code\":1}")),
        (
            "throw {message: {a: 1}};",
            not_an_error!("{\"message\":{\"a\":1}}"),
        ),
        ("throw Symbol('x');", not_an_error!("Symbol(x)")),
        ("throw [1, 2];", not_an_error!("[1,2]")),
        ("throw () => 1;", not_an_error!("() => 1")),
        (
            "await Promise.reject({code: 1});",
            not_an_error!("{\"code\":1}"),
        ),
        ("throw 42;", "Sandbox script failed"),
        ("await Promise.reject();", "Sandbox script failed"),
        ("throw '';", "Sandbox script failed"),
        ("throw new Error('');", "Sandbox script failed"),
    ] {
        let result = run(code).await;
        assert_eq!(result.script_error.as_deref(), Some(message), "{code}");
        assert_eq!(result.return_value, json!(null), "{code}");
    }
}

#[tokio::test]
async fn a_catch_gets_what_was_thrown() {
    let result = run("const r = [];
         try { undefinedFn(); } catch (e) { r.push([e.name, e.message]); }
         try { const o = {}; o.f(); } catch (e) { r.push([e.name, e.message]); }
         try { const n = null; n.x; } catch (e) { r.push([e.name, e.message]); }
         const thrower = (v) => { throw v; };
         try { thrower({code: 7, message: 'm'}); } catch (e) { r.push([e.code, e.message]); }
         try { thrower(42); } catch (e) { r.push(e); }
         try { thrower('s'); } catch (e) { r.push(e); }
         try { [1].map(() => thrower({deep: true})); } catch (e) { r.push(e.deep); }
         const e1 = new RangeError('r'); r.push([e1.name, e1.message]);
         const e2 = TypeError('t'); r.push([e2.name, e2.message]);
         const e3 = new Error(); r.push([e3.name, e3.message]);
         const e4 = new Error(undefined); r.push(e4.message);
         const e5 = new SyntaxError(5); r.push(e5.message);
         try { await Promise.reject({why: 'x'}); } catch (e) { r.push(e.why); }
         try { throw new URIError('u'); } catch (e) { r.push(e.name); }
         try { throw new EvalError('v'); } catch (e) { r.push(e.name); }
         try { throw new ReferenceError('w'); } catch (e) { r.push(e.name); }
         return r;")
    .await;
    assert_eq!(result.script_error, None);
    assert_eq!(
        result.return_value,
        json!([
            ["ReferenceError", "undefinedFn is not defined"],
            ["TypeError", "o.f is not a function"],
            ["TypeError", "Cannot read properties of null (reading 'x')"],
            [7, "m"],
            42,
            "s",
            true,
            ["RangeError", "r"],
            ["TypeError", "t"],
            ["Error", ""],
            "",
            "5",
            "x",
            "URIError",
            "EvalError",
            "ReferenceError"
        ])
    );
}

#[tokio::test]
async fn finally_runs_however_try_and_catch_end() {
    let result = run("const log = [];
         const f = () => { try { log.push('try'); null_fn(); } finally { log.push('finally'); } };
         try { f(); } catch (e) { log.push('caught ' + e.message); }
         const g = () => {
             try { throw new Error('first'); }
             catch (e) { log.push('catch'); undefined_fn(); }
             finally { log.push('finally 2'); }
         };
         try { g(); } catch (e) { log.push('caught ' + e.message); }
         const thrower = () => { throw {code: 9}; };
         const h = () => {
             try { thrower(); }
             finally { try { throw 'inner'; } catch (x) { log.push('inner ' + x); } }
         };
         try { h(); } catch (e) { log.push('code ' + e.code); }
         const k = () => { try { null_fn(); } finally { return 'finally wins'; } };
         log.push(k());
         try { try { throw 'a'; } finally { log.push('no catch'); } } catch (e) { log.push('outer ' + e); }
         return log;")
    .await;
    assert_eq!(result.script_error, None);
    assert_eq!(
        result.return_value,
        json!([
            "try",
            "finally",
            "caught null_fn is not defined",
            "catch",
            "finally 2",
            "caught undefined_fn is not defined",
            "inner inner",
            "code 9",
            "finally wins",
            "no catch",
            "outer a"
        ])
    );
}

#[tokio::test]
async fn finally_does_not_outlive_the_run() {
    // A run that ends (here, out of fuel) runs no more of the script, as
    // VMRunner's isolate does not.
    let result = SandboxRunner::new()
        .run_code(
            "try { while (true) {} } finally { console.log('finally'); }",
            SandboxOptions {
                fuel_limit: 10_000,
                ..SandboxOptions::default()
            },
        )
        .await;
    assert_eq!(
        result.script_error.as_deref(),
        Some("Script execution exceeded instruction fuel limit (10000)")
    );
    assert!(result.log_messages.is_empty());
}

#[tokio::test]
async fn a_method_nothing_has_is_named_as_v8_names_it() {
    for (code, message) in [
        ("JSON.foo();", "JSON.foo is not a function"),
        ("Math.foo();", "Math.foo is not a function"),
        ("Object.foo();", "Object.foo is not a function"),
        ("Array.foo();", "Array.foo is not a function"),
        ("Promise.foo();", "Promise.foo is not a function"),
        ("Date.foo();", "Date.foo is not a function"),
        ("console.warn('x');", "console.warn is not a function"),
        ("oneuptime.foo();", "oneuptime.foo is not a function"),
        ("crypto.foo();", "crypto.foo is not a function"),
        (
            "const h = crypto.createHash('sha256'); h.foo();",
            "h.foo is not a function",
        ),
        (
            "const m = crypto.createHmac('sha256', 'k'); m.foo();",
            "m.foo is not a function",
        ),
        ("'abc'.foo();", "\"abc\".foo is not a function"),
        ("const s = 'abc'; s.foo();", "s.foo is not a function"),
        ("const a = [1]; a.foo();", "a.foo is not a function"),
        ("const f = JSON.foo; f();", "f is not a function"),
        ("const x = Math; x.foo();", "x.foo is not a function"),
    ] {
        let result = run(&format!(
            "try {{ {code} }} catch (e) {{ return [e.name, e.message]; }}"
        ))
        .await;
        assert_eq!(result.return_value, json!(["TypeError", message]), "{code}");
    }
}
