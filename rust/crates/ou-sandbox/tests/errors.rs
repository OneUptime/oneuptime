//! Errors as a script sees and reports them, against Node running the same
//! code as `VMRunner` does. A script's error is reported by its `message`
//! alone; a thrown value that is not a string, nor an object with a string
//! message, is reported as "Sandbox script failed".

use ou_sandbox::{SandboxOptions, SandboxResult, SandboxRunner};
use serde_json::json;

async fn run(code: &str) -> SandboxResult {
    SandboxRunner::new()
        .run_code(code, SandboxOptions::default())
        .await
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
        // Nothing VMRunner can report a message by.
        ("throw 42;", "Sandbox script failed"),
        ("throw {code: 1};", "Sandbox script failed"),
        (
            "const f = () => { throw {message: 5}; }; f();",
            "Sandbox script failed",
        ),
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
