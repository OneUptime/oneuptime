//! Scripts and the answers Node's VMRunner gave for them, as
//! `{"returned", "ret", "err", "logs"}`: whether the script returned a value,
//! which, the error it failed with and what it logged. The engine gives the
//! same answers. An error names an expression as the script has it, where V8
//! first computes `1 + 1` and turns `a !== b` around.

use crate::words::without_place;
use ou_sandbox::{SandboxOptions, SandboxResult, SandboxRunner};
use serde_json::{json, Map, Value};

/// A run as VMRunner's answer is written down.
fn answer(result: &SandboxResult) -> Value {
    let mut answer = Map::new();
    answer.insert("returned".to_string(), json!(result.has_return_value));
    if result.has_return_value {
        answer.insert("ret".to_string(), result.return_value.clone().into());
    }
    if let Some(error) = without_place(result.script_error.as_deref()) {
        answer.insert("err".to_string(), json!(error));
    }
    answer.insert("logs".to_string(), json!(result.log_messages));
    Value::Object(answer)
}

/// Runs each script and holds it to VMRunner's answer.
async fn check(cases: &[(&str, &str)]) -> Result<(), serde_json::Error> {
    for (code, node) in cases {
        let result = SandboxRunner::new()
            .run_code(code, SandboxOptions::default())
            .await;
        assert_eq!(
            answer(&result),
            serde_json::from_str::<Value>(node)?,
            "{code}"
        );
    }
    Ok(())
}

/// `Buffer` is not one of VMRunner's globals; `http.Agent`, `Math`,
/// `Object` and `Array` are.
#[tokio::test]
async fn globals_vmrunner_has_and_has_not() -> Result<(), serde_json::Error> {
    check(&[
        (
            r#"return typeof Buffer;"#,
            r#"{"returned":true,"ret":"undefined","logs":[]}"#,
        ),
        (
            r#"return Buffer.from('68656c6c6f', 'hex').toString();"#,
            r#"{"returned":false,"err":"Buffer is not defined","logs":[]}"#,
        ),
        (
            r#"const b = Buffer.from('hi'); return [b.length, b[0], b.toString('base64')];"#,
            r#"{"returned":false,"err":"Buffer is not defined","logs":[]}"#,
        ),
        (
            r#"return typeof http + ' ' + typeof https + ' ' + typeof http.Agent;"#,
            r#"{"returned":true,"ret":"object object function","logs":[]}"#,
        ),
        (
            r#"const a = new https.Agent({ rejectUnauthorized: false }); return typeof a;"#,
            r#"{"returned":true,"ret":"object","logs":[]}"#,
        ),
        (
            r#"const a = new http.Agent({ keepAlive: true }); return JSON.stringify(a);"#,
            r#"{"returned":true,"ret":"{\"__agentType\":\"__http_agent__\",\"options\":{\"keepAlive\":true}}","logs":[]}"#,
        ),
        (
            r#"return [typeof oneuptime, typeof Math.PI, Math.PI, Math.E];"#,
            r#"{"returned":true,"ret":["object","number",3.141592653589793,2.718281828459045],"logs":[]}"#,
        ),
        (
            r#"return typeof Math.foo;"#,
            r#"{"returned":true,"ret":"undefined","logs":[]}"#,
        ),
        (
            r#"return [typeof Object.freeze, Object.freeze({a:1}), Object.values({a:1,b:[2]}), Object.entries({x:1})];"#,
            r#"{"returned":true,"ret":["function",{"a":1},[1,[2]],[["x",1]]],"logs":[]}"#,
        ),
        (
            r#"return Array.from('abc');"#,
            r#"{"returned":true,"ret":["a","b","c"],"logs":[]}"#,
        ),
        (
            r#"return Array.isArray([1]) && !Array.isArray('a');"#,
            r#"{"returned":true,"ret":true,"logs":[]}"#,
        ),
        (
            r#"return Array.from({length: 2});"#,
            r#"{"returned":true,"ret":[null,null],"logs":[]}"#,
        ),
    ])
    .await
}

/// Statements, operators, destructuring and calls of what is no function,
/// with V8's words for what fails.
#[tokio::test]
async fn statements_operators_and_built_ins_answer_as_in_vmrunner() -> Result<(), serde_json::Error>
{
    check(&[
        (
            r#"if (false) { return 1 } else { return 2 }"#,
            r#"{"returned":true,"ret":2,"logs":[]}"#,
        ),
        (
            r#"let i = 0; while (true) { i++; if (i > 3) break; } return i;"#,
            r#"{"returned":true,"ret":4,"logs":[]}"#,
        ),
        (
            r#"let i = 0; while (i < 10) { i++; if (i === 4) return 'w' + i; } return 'end';"#,
            r#"{"returned":true,"ret":"w4","logs":[]}"#,
        ),
        (
            r#"for (let i = 0; i < 10; i++) { if (i === 3) return 'f' + i; } return 'end';"#,
            r#"{"returned":true,"ret":"f3","logs":[]}"#,
        ),
        (
            r#"let n = 0; for (let i = 0; i < 3;) { i++; n += i; } return n;"#,
            r#"{"returned":true,"ret":6,"logs":[]}"#,
        ),
        (
            r#"for (const x of [1, 2, 3]) { if (x === 2) break; } return 'b';"#,
            r#"{"returned":true,"ret":"b","logs":[]}"#,
        ),
        (
            r#"for (const x of [1, 2, 3]) { if (x === 2) return 'r' + x; } return 'end';"#,
            r#"{"returned":true,"ret":"r2","logs":[]}"#,
        ),
        (
            r#"switch (3) { case 1: return 'one'; case 2: return 'two'; } return 'none';"#,
            r#"{"returned":true,"ret":"none","logs":[]}"#,
        ),
        (
            r#"try { throw new Error('x') } catch { return 'caught' }"#,
            r#"{"returned":true,"ret":"caught","logs":[]}"#,
        ),
        (
            r#"function f() { return; } return [f(), typeof f()];"#,
            r#"{"returned":true,"ret":[null,"undefined"],"logs":[]}"#,
        ),
        (
            r#"const { a } = 5; return [typeof a];"#,
            r#"{"returned":true,"ret":["undefined"],"logs":[]}"#,
        ),
        (
            r#"try { const { a } = null; return 'no'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"Cannot destructure property 'a' of 'null' as it is null.","logs":[]}"#,
        ),
        (
            r#"try { const { a } = undefined; return 'no'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"Cannot destructure property 'a' of 'undefined' as it is undefined.","logs":[]}"#,
        ),
        (
            r#"const [x] = 'xy'; return x;"#,
            r#"{"returned":true,"ret":"x","logs":[]}"#,
        ),
        (
            r#"try { const [y] = 5; return 'no ' + y; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"5 is not iterable","logs":[]}"#,
        ),
        (
            r#"try { const [y] = {}; return 'no ' + y; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"{} is not iterable","logs":[]}"#,
        ),
        (
            r#"return [1 != '1', 1 != 2, null != undefined, 'a' < 'b', 'b' <= 'a', 'a' <= 'a', 2 <= 3, 3 <= 2, 'b' >= 'a', 'a' >= 'b'];"#,
            r#"{"returned":true,"ret":[false,true,false,true,false,true,true,false,true,false],"logs":[]}"#,
        ),
        (
            r#"try { undeclared.x = 1; return 'no'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"undeclared is not defined","logs":[]}"#,
        ),
        (
            r#"let a = 1; a ||= 2; let b = 0; b &&= 5; return [a, b];"#,
            r#"{"returned":true,"ret":[1,0],"logs":[]}"#,
        ),
        (
            r#"const arr = [1, 2]; return [arr.foo, arr['length'], arr[-1], arr[1.5], arr['1']];"#,
            r#"{"returned":true,"ret":[null,2,null,null,2],"logs":[]}"#,
        ),
        (
            r#"const s = 'abc'; return [s[1], s['length'], s[5], s[-1], s[1.5], s.foo];"#,
            r#"{"returned":true,"ret":["b",3,null,null,null,null],"logs":[]}"#,
        ),
        (
            r#"return [(5)[0], true['x'], (5).foo];"#,
            r#"{"returned":true,"ret":[null,null,null],"logs":[]}"#,
        ),
        (
            r#"const f = () => 1; return [f.x, f[0]];"#,
            r#"{"returned":true,"ret":[null,null],"logs":[]}"#,
        ),
        (
            r#"try { (5).foo(); return 'no'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"5.foo is not a function","logs":[]}"#,
        ),
        (
            r#"try { const n = 5; n.foo(); return 'no'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"n.foo is not a function","logs":[]}"#,
        ),
        (
            r#"try { 'abc'.nope(); return 'no'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"\"abc\".nope is not a function","logs":[]}"#,
        ),
        (
            r#"try { true.x(); return 'no'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"true.x is not a function","logs":[]}"#,
        ),
        (
            r#"clearTimeout(-1); clearTimeout(NaN); clearTimeout('x'); clearTimeout(); return 'ok';"#,
            r#"{"returned":true,"ret":"ok","logs":[]}"#,
        ),
        (
            r#"oneuptime.captureMetric('m', 1, 'notobject'); oneuptime.captureMetric('m', 1, [1]); return 'ok';"#,
            r#"{"returned":true,"ret":"ok","logs":[]}"#,
        ),
        (
            r#"try { return crypto.randomInt(); } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"The \"max\" argument must be a safe integer. Received type number (NaN)","logs":[]}"#,
        ),
        (
            r#"try { return crypto.randomInt('a'); } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"The \"max\" argument must be a safe integer. Received type number (NaN)","logs":[]}"#,
        ),
        (
            r#"try { return crypto.randomInt(5, 5); } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"The value of \"max\" is out of range. It must be greater than the value of \"min\" (5). Received 5","logs":[]}"#,
        ),
        (
            r#"return crypto.randomInt(1.9, 2.9);"#,
            r#"{"returned":true,"ret":1,"logs":[]}"#,
        ),
        (
            r#"try { crypto.foo(); return 'no'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"crypto.foo is not a function","logs":[]}"#,
        ),
        (
            r#"try { console.error('x'); return 'no'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"console.error is not a function","logs":[]}"#,
        ),
        (
            r#"return [Object.keys(5), Object.values('ab'), Object.entries(null === null ? 7 : 1)];"#,
            r#"{"returned":true,"ret":[[],["a","b"],[]],"logs":[]}"#,
        ),
        (
            r#"return [Object.keys([4, 5]), Object.values([4, 5]), Object.entries([4])];"#,
            r#"{"returned":true,"ret":[["0","1"],[4,5],[["0",4]]],"logs":[]}"#,
        ),
        (
            r#"return Object.assign({}, { a: 1 }, null, { b: 2 });"#,
            r#"{"returned":true,"ret":{"a":1,"b":2},"logs":[]}"#,
        ),
        (
            r#"return Object.assign(5, { a: 1 });"#,
            r#"{"returned":true,"ret":5,"logs":[]}"#,
        ),
        (
            r#"return Object.fromEntries([['a', 1], ['b'], 'xy', 5]);"#,
            r#"{"returned":false,"err":"Iterator value xy is not an entry object","logs":[]}"#,
        ),
        (
            r#"return Object.freeze([1]);"#,
            r#"{"returned":true,"ret":[1],"logs":[]}"#,
        ),
        (
            r#"return [Object.freeze(), typeof Object.freeze(5)];"#,
            r#"{"returned":true,"ret":[null,"number"],"logs":[]}"#,
        ),
        (
            r#"try { Object.foo(); return 'no'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"Object.foo is not a function","logs":[]}"#,
        ),
        (
            r#"return [Array.from([1, 2]), Array.from(5), Array.from(null === null ? {} : 1)];"#,
            r#"{"returned":true,"ret":[[1,2],[],[]],"logs":[]}"#,
        ),
        (
            r#"try { Array.foo(); return 'no'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"Array.foo is not a function","logs":[]}"#,
        ),
        (
            r#"try { Array.from(); return 'no'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"undefined is not iterable (cannot read property Symbol(Symbol.iterator))","logs":[]}"#,
        ),
        (
            r#"try { Array.from(null); return 'no'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"object null is not iterable (cannot read property Symbol(Symbol.iterator))","logs":[]}"#,
        ),
        (
            r#"try { JSON.foo(); return 'no'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"JSON.foo is not a function","logs":[]}"#,
        ),
        (
            r#"try { Date.foo(); return 'no'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"Date.foo is not a function","logs":[]}"#,
        ),
        (
            r#"try { new Date(0).foo(); return 'no'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"(intermediate value).foo is not a function","logs":[]}"#,
        ),
        (
            r#"try { Promise.foo(); return 'no'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"Promise.foo is not a function","logs":[]}"#,
        ),
        (
            r#"try { axios.foo('http://example.com'); return 'no'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"axios.foo is not a function","logs":[]}"#,
        ),
        (
            r#"try { await axios.get('http://exa mple.com/'); return 'no'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"Request URL is not a valid URL. Use the full address, such as https://example.com.","logs":[]}"#,
        ),
        (
            r#"try { await axios.get('http://[::1'); return 'no'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"Request URL is not a valid URL. Use the full address, such as https://example.com.","logs":[]}"#,
        ),
        (
            r#"try { crypto.createHash('sha256').update('x'.repeat(10485761)); return 'no'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"no","logs":[]}"#,
        ),
        (
            r#"try { return crypto.createHash('sha256').update('x'.repeat(10485760)).digest('hex').length; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":64,"logs":[]}"#,
        ),
        (
            r#"try { undefined(); return 'no'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"undefined is not a function","logs":[]}"#,
        ),
        (
            r#"try { null(); return 'no'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"null is not a function","logs":[]}"#,
        ),
        (
            r#"try { (1 + 1)(); return 'no'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"(1 + 1) is not a function","logs":[]}"#,
        ),
        (
            r#"try { undefined.x(); return 'no'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"Cannot read properties of undefined (reading 'x')","logs":[]}"#,
        ),
        (
            r#"const o = { f: 1 }; try { o['f'](); return 'no'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"o.f is not a function","logs":[]}"#,
        ),
        (
            r#"const o = { f: 1 }; try { o[1 + 1](); return 'no'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"o[(1 + 1)] is not a function","logs":[]}"#,
        ),
        (
            r#"const o = { 2: 1 }; try { o[2](); return 'no'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"o[2] is not a function","logs":[]}"#,
        ),
        (
            r#"try { 'x'(); return 'no'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"\"x\" is not a function","logs":[]}"#,
        ),
        (
            r#"try { true(); return 'no'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"true is not a function","logs":[]}"#,
        ),
    ])
    .await
}

/// Members of the built-ins, `Array.from`, `Object`'s functions and
/// destructuring, with V8's words for what fails.
#[tokio::test]
async fn members_and_destructuring_answer_as_in_vmrunner() -> Result<(), serde_json::Error> {
    check(&[
        (
            r#"return [typeof Math.floor, typeof Math.foo, typeof JSON.parse, typeof JSON.foo, typeof crypto.createHash, typeof crypto.foo, typeof axios.get, typeof axios.foo, typeof axios.create, typeof axios.isAxiosError, typeof console.log, typeof console.foo, typeof Object.keys, typeof Object.foo, typeof Array.from, typeof Array.foo, typeof Date.now, typeof Date.foo, typeof Promise.all, typeof Promise.foo, typeof oneuptime.captureMetric, typeof oneuptime.foo, typeof http.Agent, typeof http.foo, typeof https.request];"#,
            r#"{"returned":true,"ret":["function","undefined","function","undefined","function","undefined","function","undefined","function","function","function","undefined","function","undefined","function","undefined","function","undefined","function","undefined","function","undefined","function","undefined","undefined"],"logs":[]}"#,
        ),
        (
            r#"const h = crypto.createHash('sha256'); return [typeof h.update, typeof h.digest, typeof h.foo];"#,
            r#"{"returned":true,"ret":["function","function","undefined"],"logs":[]}"#,
        ),
        (
            r#"const r = crypto.randomBytes(2); return [typeof r.toString, typeof r.foo, typeof r.length, r.length];"#,
            r#"{"returned":true,"ret":["function","undefined","undefined",null],"logs":[]}"#,
        ),
        (
            r#"return [Array.from({length: 2}), Array.from({length: 2, 0: 'a'}), Array.from({length: '2'}), Array.from({length: -1}), Array.from({length: 2.5})];"#,
            r#"{"returned":true,"ret":[[null,null],["a",null],[null,null],[],[null,null]],"logs":[]}"#,
        ),
        (
            r#"return [Array.from([1, 2], (x) => x * 2), Array.from({length: 3}, (_, i) => i), Array.from('ab', (c, i) => c + i)];"#,
            r#"{"returned":true,"ret":[[2,4],[0,1,2],["a0","b1"]],"logs":[]}"#,
        ),
        (
            r#"try { Array.from([1], 5); return 'no'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"number 5 is not a function","logs":[]}"#,
        ),
        (
            r#"try { Array.from({length: 1e10}); return 'no'; } catch (e) { return e.name + ': ' + e.message; }"#,
            r#"{"returned":true,"ret":"RangeError: Invalid array length","logs":[]}"#,
        ),
        (
            r#"try { const [a] = null; return 'no'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"null is not iterable","logs":[]}"#,
        ),
        (
            r#"try { const [a] = undefined; return 'no'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"undefined is not iterable","logs":[]}"#,
        ),
        (
            r#"const v = null; try { const [a] = v; return 'no'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"v is not iterable","logs":[]}"#,
        ),
        (
            r#"const v = 5; try { const [a] = v; return 'no'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"v is not iterable","logs":[]}"#,
        ),
        (
            r#"const o = { p: 5 }; try { const [a] = o.p; return 'no'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"number 5 is not iterable (cannot read property Symbol(Symbol.iterator))","logs":[]}"#,
        ),
        (
            r#"try { const [a] = true; return 'no'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"true is not iterable","logs":[]}"#,
        ),
        (
            r#"const f = () => 1; try { const [a] = f; return 'no'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"f is not iterable","logs":[]}"#,
        ),
        (
            r#"const v = null; try { const { a, b } = v; return 'no'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"Cannot destructure property 'a' of 'v' as it is null.","logs":[]}"#,
        ),
        (
            r#"try { const {} = null; return 'no'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"Cannot destructure 'null' as it is null.","logs":[]}"#,
        ),
        (
            r#"const { length } = 'abc'; return length;"#,
            r#"{"returned":true,"ret":3,"logs":[]}"#,
        ),
        (
            r#"const [p, q] = 'a😀'; return [p, q];"#,
            r#"{"returned":true,"ret":["a","😀"],"logs":[]}"#,
        ),
        (
            r#"return [Object.keys(null === null ? 'ab' : 1), Object.entries('ab'), Object.values(5), Object.values(true)];"#,
            r#"{"returned":true,"ret":[["0","1"],[["0","a"],["1","b"]],[],[]],"logs":[]}"#,
        ),
        (
            r#"try { Object.keys(null); return 'no'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"Cannot convert undefined or null to object","logs":[]}"#,
        ),
        (
            r#"try { Object.keys(); return 'no'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"Cannot convert undefined or null to object","logs":[]}"#,
        ),
        (
            r#"try { Object.values(undefined); return 'no'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"Cannot convert undefined or null to object","logs":[]}"#,
        ),
        (
            r#"try { Object.entries(null); return 'no'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"Cannot convert undefined or null to object","logs":[]}"#,
        ),
        (
            r#"try { Object.assign(null, {}); return 'no'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"Cannot convert undefined or null to object","logs":[]}"#,
        ),
        (
            r#"try { Object.assign(); return 'no'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"Cannot convert undefined or null to object","logs":[]}"#,
        ),
        (
            r#"return [Object.assign([1, 2], { a: 3 }), Object.assign('x', { a: 3 }), Object.assign({}, 'ab'), Object.assign({}, [7]), Object.assign({}, 5)];"#,
            r#"{"returned":true,"ret":[[1,2],"x",{"0":"a","1":"b"},{"0":7},{}],"logs":[]}"#,
        ),
        (
            r#"try { Object.fromEntries(); return 'no'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"undefined is not iterable (cannot read property Symbol(Symbol.iterator))","logs":[]}"#,
        ),
        (
            r#"try { Object.fromEntries(5); return 'no'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"number 5 is not iterable (cannot read property Symbol(Symbol.iterator))","logs":[]}"#,
        ),
        (
            r#"try { Object.fromEntries([5]); return 'no'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"Iterator value 5 is not an entry object","logs":[]}"#,
        ),
        (
            r#"try { Object.fromEntries([null]); return 'no'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"Iterator value null is not an entry object","logs":[]}"#,
        ),
        (
            r#"return [Object.fromEntries([[1, 2]]), Object.fromEntries([{0: 'k', 1: 'v'}]), Object.fromEntries([[]]), Object.fromEntries('')];"#,
            r#"{"returned":true,"ret":[{"1":2},{"k":"v"},{},{}],"logs":[]}"#,
        ),
        (
            r#"try { Object.fromEntries('ab'); return 'no'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"Iterator value a is not an entry object","logs":[]}"#,
        ),
        (
            r#"try { Object.fromEntries({}); return 'no'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"object is not iterable (cannot read property Symbol(Symbol.iterator))","logs":[]}"#,
        ),
    ])
    .await
}

/// `crypto.randomInt`, `Object.fromEntries`, destructuring of what a member
/// or a call gave, and the built-ins' constants.
#[tokio::test]
async fn built_ins_read_their_arguments_as_in_vmrunner() -> Result<(), serde_json::Error> {
    check(&[
        (
            r#"try { return crypto.randomInt(); } catch (e) { return [e.name, e.message, e.code]; }"#,
            r#"{"returned":true,"ret":["TypeError","The \"max\" argument must be a safe integer. Received type number (NaN)",null],"logs":[]}"#,
        ),
        (
            r#"try { return crypto.randomInt(5, 5); } catch (e) { return [e.name, e.message, e.code]; }"#,
            r#"{"returned":true,"ret":["RangeError","The value of \"max\" is out of range. It must be greater than the value of \"min\" (5). Received 5",null],"logs":[]}"#,
        ),
        (
            r#"return [crypto.randomInt('0x10', '0x11'), crypto.randomInt(' 7', '8.9'), crypto.randomInt('1e3', 2), crypto.randomInt(-0, 1)];"#,
            r#"{"returned":true,"ret":[16,7,1,0],"logs":[]}"#,
        ),
        (
            r#"try { return crypto.randomInt('9'.repeat(400)); } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"The \"max\" argument must be a safe integer. Received type number (Infinity)","logs":[]}"#,
        ),
        (
            r#"try { return crypto.randomInt(0, 2 ** 53); } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"The \"max\" argument must be a safe integer. Received type number (9007199254740992)","logs":[]}"#,
        ),
        (
            r#"try { return crypto.randomInt(0, '12345678901234567890'); } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"The \"max\" argument must be a safe integer. Received type number (12345678901234567000)","logs":[]}"#,
        ),
        (
            r#"try { return crypto.randomInt({}, 5); } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"The \"min\" argument must be a safe integer. Received type number (NaN)","logs":[]}"#,
        ),
        (
            r#"try { return crypto.randomInt(0, 2 ** 48); } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"The value of \"max - min\" is out of range. It must be <= 281474976710655. Received 281_474_976_710_656","logs":[]}"#,
        ),
        (
            r#"try { Object.fromEntries(null); return 'no'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"object null is not iterable (cannot read property Symbol(Symbol.iterator))","logs":[]}"#,
        ),
        (
            r#"try { Object.fromEntries(true); return 'no'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"boolean true is not iterable (cannot read property Symbol(Symbol.iterator))","logs":[]}"#,
        ),
        (
            r#"const f = () => 1; try { Object.fromEntries(f); return 'no'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"function is not iterable (cannot read property Symbol(Symbol.iterator))","logs":[]}"#,
        ),
        (
            r#"try { const o = { p: null }; const { a } = o.p; return 'no'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"Cannot destructure property 'a' of 'o.p' as it is null.","logs":[]}"#,
        ),
        (
            r#"try { const { a } = (() => null)(); return 'no'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"Cannot destructure property 'a' of '(intermediate value)(...)' as it is null.","logs":[]}"#,
        ),
        (
            r#"const o = { p: [1] }; try { const [a] = o['p']; return a; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":1,"logs":[]}"#,
        ),
        (
            r#"const o = { p: 5 }; try { const [a] = o['p']; return a; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"number 5 is not iterable (cannot read property Symbol(Symbol.iterator))","logs":[]}"#,
        ),
        (
            r#"try { const [a] = {}; return a; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"{} is not iterable","logs":[]}"#,
        ),
        (
            r#"try { const [a] = { x: 1 }; return a; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"{(intermediate value)} is not iterable","logs":[]}"#,
        ),
        (
            r#"try { const [a] = [1].length; return a; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"[1].length is not iterable","logs":[]}"#,
        ),
        (
            r#"try { const [a] = (() => 5)(); return a; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"(intermediate value) is not a function or its return value is not iterable","logs":[]}"#,
        ),
        (
            r#"try { const [a] = 'x'.length; return a; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"number 1 is not iterable (cannot read property Symbol(Symbol.iterator))","logs":[]}"#,
        ),
        (
            r#"try { const [a] = -1; return a; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"number -1 is not iterable (cannot read property Symbol(Symbol.iterator))","logs":[]}"#,
        ),
        (
            r#"const { log } = console; log('via destructure'); return typeof log;"#,
            r#"{"returned":true,"ret":"function","logs":["via destructure"]}"#,
        ),
        (
            r#"return [typeof crypto['createHash'], crypto['randomUUID']().length, typeof Math['floor'], Math['PI']];"#,
            r#"{"returned":true,"ret":["function",36,"function",3.141592653589793],"logs":[]}"#,
        ),
        (
            r#"return JSON.stringify(new http.Agent());"#,
            r#"{"returned":true,"ret":"{\"__agentType\":\"__http_agent__\",\"options\":{}}","logs":[]}"#,
        ),
        (
            r#"return JSON.stringify(new https.Agent(null));"#,
            r#"{"returned":true,"ret":"{\"__agentType\":\"__https_agent__\",\"options\":{}}","logs":[]}"#,
        ),
        (
            r#"return [Math.LN2, Math.LN10, Math.LOG2E, Math.LOG10E, Math.SQRT1_2, Math.SQRT2];"#,
            r#"{"returned":true,"ret":[0.6931471805599453,2.302585092994046,1.4426950408889634,0.4342944819032518,0.7071067811865476,1.4142135623730951],"logs":[]}"#,
        ),
    ])
    .await
}

/// Literals in every radix, escapes, names and reserved words, where a
/// statement ends without a semicolon, declarations and commas, and the
/// SyntaxError V8 gives a script it cannot read, before anything runs. V8
/// ends that message with where in VMRunner's wrapper it stopped
/// (` [<isolated-vm>:3:18]`); the interpreter does not say where, and the
/// answers here are VMRunner's without it.
#[tokio::test]
async fn scripts_are_read_as_v8_reads_them() -> Result<(), serde_json::Error> {
    check(&[
        (
            r#"return 'abc\"#,
            r#"{"returned":false,"err":"Invalid or unexpected token","logs":[]}"#,
        ),
        (
            r#"return 'abc"#,
            r#"{"returned":false,"err":"Invalid or unexpected token","logs":[]}"#,
        ),
        (
            r#"return `a${'b'}c`;"#,
            r#"{"returned":true,"ret":"abc","logs":[]}"#,
        ),
        (
            r#"return `a${'}'}c`;"#,
            r#"{"returned":true,"ret":"a}c","logs":[]}"#,
        ),
        (
            r#"return `a${"x"}c`;"#,
            r#"{"returned":true,"ret":"axc","logs":[]}"#,
        ),
        (
            r#"return `a${1"#,
            r#"{"returned":false,"err":"Unexpected end of input","logs":[]}"#,
        ),
        (
            r#"return `a${1}"#,
            r#"{"returned":false,"err":"Unexpected end of input","logs":[]}"#,
        ),
        (
            r#"return `abc"#,
            r#"{"returned":false,"err":"Unexpected end of input","logs":[]}"#,
        ),
        (
            r#"return 0x;"#,
            r#"{"returned":false,"err":"Invalid or unexpected token","logs":[]}"#,
        ),
        (
            r#"return 0xg;"#,
            r#"{"returned":false,"err":"Invalid or unexpected token","logs":[]}"#,
        ),
        (
            r#"return 0xFF;"#,
            r#"{"returned":true,"ret":255,"logs":[]}"#,
        ),
        (
            r#"return 1e;"#,
            r#"{"returned":false,"err":"Invalid or unexpected token","logs":[]}"#,
        ),
        (
            r#"return 1e+;"#,
            r#"{"returned":false,"err":"Invalid or unexpected token","logs":[]}"#,
        ),
        (
            r#"return 1.5e3;"#,
            r#"{"returned":true,"ret":1500,"logs":[]}"#,
        ),
        (
            r#"return .5;"#,
            r#"{"returned":true,"ret":0.5,"logs":[]}"#,
        ),
        (
            r#"return 5.;"#,
            r#"{"returned":true,"ret":5,"logs":[]}"#,
        ),
        (
            r#"return 1_000;"#,
            r#"{"returned":true,"ret":1000,"logs":[]}"#,
        ),
        (
            r#"return 0b101;"#,
            r#"{"returned":true,"ret":5,"logs":[]}"#,
        ),
        (
            r#"return 0o17;"#,
            r#"{"returned":true,"ret":15,"logs":[]}"#,
        ),
        (
            r#"return 017;"#,
            r#"{"returned":true,"ret":15,"logs":[]}"#,
        ),
        (
            r#"return 08;"#,
            r#"{"returned":true,"ret":8,"logs":[]}"#,
        ),
        (
            r#"return '\0';"#,
            r#"{"returned":true,"ret":"\u0000","logs":[]}"#,
        ),
        (
            r#"var x = 1; var x = 2; return x;"#,
            r#"{"returned":true,"ret":2,"logs":[]}"#,
        ),
        (
            r#"if (1 != 2) { return 'a' } else { return 'b' }"#,
            r#"{"returned":true,"ret":"a","logs":[]}"#,
        ),
        (
            r#"return 1 <= 2;"#,
            r#"{"returned":true,"ret":true,"logs":[]}"#,
        ),
        (
            r#"return @;"#,
            r#"{"returned":false,"err":"Invalid or unexpected token","logs":[]}"#,
        ),
        (
            r#"return #;"#,
            r#"{"returned":false,"err":"Invalid or unexpected token","logs":[]}"#,
        ),
        (
            r#"let a = 1; a = ; return a;"#,
            r#"{"returned":false,"err":"Unexpected token ';'","logs":[]}"#,
        ),
        (
            r#"return {a: 1,}.a;"#,
            r#"{"returned":true,"ret":1,"logs":[]}"#,
        ),
        (
            r#"const o = { 1: 'a', 2.5: 'b' }; return o;"#,
            r#"{"returned":true,"ret":{"1":"a","2.5":"b"},"logs":[]}"#,
        ),
        (
            r#"const o = { (a): 1 }; return o;"#,
            r#"{"returned":false,"err":"Unexpected token '('","logs":[]}"#,
        ),
        (
            r#"async function f() { return 1 } return await f();"#,
            r#"{"returned":true,"ret":1,"logs":[]}"#,
        ),
        (
            r#"function f() { return } return f();"#,
            r#"{"returned":false,"logs":[]}"#,
        ),
        (
            r#"switch (1) { case 1: ; ; case 2: return 'x' } return 'y';"#,
            r#"{"returned":true,"ret":"x","logs":[]}"#,
        ),
        (
            r#"switch (1) { foo: 1 }"#,
            r#"{"returned":false,"err":"Unexpected identifier 'foo'","logs":[]}"#,
        ),
        (
            r#"{ ; ; } return 1;"#,
            r#"{"returned":true,"ret":1,"logs":[]}"#,
        ),
        (
            r#"try { throw 1 } catch { } return 2;"#,
            r#"{"returned":true,"ret":2,"logs":[]}"#,
        ),
        (
            r#"try { return 1 } finally { }"#,
            r#"{"returned":true,"ret":1,"logs":[]}"#,
        ),
        (
            r#"for (;;) { break; } return 1;"#,
            r#"{"returned":true,"ret":1,"logs":[]}"#,
        ),
        (
            r#"return [1, 2, 3].length"#,
            r#"{"returned":true,"ret":3,"logs":[]}"#,
        ),
        (
            r#"const f = function () { return 1 }; return f();"#,
            r#"{"returned":true,"ret":1,"logs":[]}"#,
        ),
        (
            r#"const f = async function () { return 1 }; return await f();"#,
            r#"{"returned":true,"ret":1,"logs":[]}"#,
        ),
        (
            r#"const f = async () => 1; return await f();"#,
            r#"{"returned":true,"ret":1,"logs":[]}"#,
        ),
        (
            r#"const f = async x => x; return await f(3);"#,
            r#"{"returned":true,"ret":3,"logs":[]}"#,
        ),
        (
            r#"return (() => {})();"#,
            r#"{"returned":false,"logs":[]}"#,
        ),
        (
            r#"return typeof (() => {});"#,
            r#"{"returned":true,"ret":"function","logs":[]}"#,
        ),
        (
            r#"return [typeof null, typeof undefined, void 0];"#,
            r#"{"returned":true,"ret":["object","undefined",null],"logs":[]}"#,
        ),
        (
            r#"return new Date(0).getTime();"#,
            r#"{"returned":true,"ret":0,"logs":[]}"#,
        ),
        (
            r#"return new 5;"#,
            r#"{"returned":false,"err":"5 is not a constructor","logs":[]}"#,
        ),
        (
            r#"const x = 5; return new x();"#,
            r#"{"returned":false,"err":"x is not a constructor","logs":[]}"#,
        ),
        (
            r#"return new Math.floor(1);"#,
            r#"{"returned":false,"err":"Math.floor is not a constructor","logs":[]}"#,
        ),
        (
            r#"return new http.Agent().options;"#,
            r#"{"returned":true,"ret":{},"logs":[]}"#,
        ),
        (
            r#"return 1; /* abc"#,
            r#"{"returned":false,"err":"Invalid or unexpected token","logs":[]}"#,
        ),
        (
            r#"return 'a
b';"#,
            r#"{"returned":false,"err":"Invalid or unexpected token","logs":[]}"#,
        ),
        (
            r#"return 'a\
b';"#,
            r#"{"returned":true,"ret":"ab","logs":[]}"#,
        ),
        (
            r#"return 0xFFFFFFFFFFFFFFFFFF;"#,
            r#"{"returned":true,"ret":4.722366482869645e+21,"logs":[]}"#,
        ),
        (
            r#"return [0x1_0, 0b1_1, 1_0.5_0];"#,
            r#"{"returned":true,"ret":[16,3,10.5],"logs":[]}"#,
        ),
        (
            r#"return 0x20000000000001;"#,
            r#"{"returned":true,"ret":9007199254740992,"logs":[]}"#,
        ),
        (
            r#"return [018, 019.5, 07.5];"#,
            r#"{"returned":false,"err":"Unexpected number","logs":[]}"#,
        ),
        (
            r#"const x = 1 const y = 2; return y;"#,
            r#"{"returned":false,"err":"Unexpected token 'const'","logs":[]}"#,
        ),
        (
            r#"const f = (1) => 2;"#,
            r#"{"returned":false,"err":"Invalid destructuring assignment target","logs":[]}"#,
        ),
        (
            r#"const f = (a, b"#,
            r#"{"returned":false,"err":"Unexpected end of input","logs":[]}"#,
        ),
        (
            r#"let a = 1; a = ; return a;"#,
            r#"{"returned":false,"err":"Unexpected token ';'","logs":[]}"#,
        ),
        (
            r#"switch (1) { foo: 1 }"#,
            r#"{"returned":false,"err":"Unexpected identifier 'foo'","logs":[]}"#,
        ),
        (
            r#"const o = { (a): 1 }; return o;"#,
            r#"{"returned":false,"err":"Unexpected token '('","logs":[]}"#,
        ),
        (
            r#"return @;"#,
            r#"{"returned":false,"err":"Invalid or unexpected token","logs":[]}"#,
        ),
        (
            r#"return 'abc"#,
            r#"{"returned":false,"err":"Invalid or unexpected token","logs":[]}"#,
        ),
        (
            r#"return `abc"#,
            r#"{"returned":false,"err":"Unexpected end of input","logs":[]}"#,
        ),
        (
            r#"return `a${1"#,
            r#"{"returned":false,"err":"Unexpected end of input","logs":[]}"#,
        ),
        (
            r#"return 1; /* abc"#,
            r#"{"returned":false,"err":"Invalid or unexpected token","logs":[]}"#,
        ),
        (
            r#"return 0x;"#,
            r#"{"returned":false,"err":"Invalid or unexpected token","logs":[]}"#,
        ),
        (
            r#"return 1e+;"#,
            r#"{"returned":false,"err":"Invalid or unexpected token","logs":[]}"#,
        ),
        (
            r#"return [018, 019.5, 07.5];"#,
            r#"{"returned":false,"err":"Unexpected number","logs":[]}"#,
        ),
        (
            r#"return [0b101, 0o17, 017, 08, 0xFFFFFFFFFFFFFFFFFF, 0x20000000000001, 0x1_0, 0b1_1, 1_0.5_0];"#,
            r#"{"returned":true,"ret":[5,15,15,8,4.722366482869645e+21,9007199254740992,16,3,10.5],"logs":[]}"#,
        ),
        (
            r#"const o = { a: 1 }; return [o.if, o.default, o.new];"#,
            r#"{"returned":true,"ret":[null,null,null],"logs":[]}"#,
        ),
        (
            r#"let x = 1; x = ;"#,
            r#"{"returned":false,"err":"Unexpected token ';'","logs":[]}"#,
        ),
        (
            r#"const = 5;"#,
            r#"{"returned":false,"err":"Unexpected token '='","logs":[]}"#,
        ),
        (
            r#"let 5 = 1;"#,
            r#"{"returned":false,"err":"Unexpected number","logs":[]}"#,
        ),
        (
            r#"if (1 { }"#,
            r#"{"returned":false,"err":"Unexpected token '{'","logs":[]}"#,
        ),
        (
            r#"function (a) { }"#,
            r#"{"returned":false,"err":"Function statements require a function name","logs":[]}"#,
        ),
        (
            r#"return 1 +;"#,
            r#"{"returned":false,"err":"Unexpected token ';'","logs":[]}"#,
        ),
        (
            r#"return [1, 2;"#,
            r#"{"returned":false,"err":"Unexpected token ';'","logs":[]}"#,
        ),
        (
            r#"return { a: 1;"#,
            r#"{"returned":false,"err":"Unexpected token ';'","logs":[]}"#,
        ),
        (
            r#"foo(1, 2;"#,
            r#"{"returned":false,"err":"missing ) after argument list","logs":[]}"#,
        ),
        (
            r#"return 'a' 'b';"#,
            r#"{"returned":false,"err":"Unexpected string","logs":[]}"#,
        ),
        (
            r#"return 1 2;"#,
            r#"{"returned":false,"err":"Unexpected number","logs":[]}"#,
        ),
        (
            r#"return x y;"#,
            r#"{"returned":false,"err":"Unexpected identifier 'y'","logs":[]}"#,
        ),
        (
            r#"return )"#,
            r#"{"returned":false,"err":"Unexpected token ')'","logs":[]}"#,
        ),
        (
            r#"return ];"#,
            r#"{"returned":false,"err":"Unexpected token ']'","logs":[]}"#,
        ),
        (
            r#"return }"#,
            r#"{"returned":false,"err":"Unexpected token '}'","logs":[]}"#,
        ),
        (
            r#"for (const x of) {}"#,
            r#"{"returned":false,"err":"Unexpected token ')'","logs":[]}"#,
        ),
        (
            r#"try {} catch ("#,
            r#"{"returned":false,"err":"Unexpected end of input","logs":[]}"#,
        ),
        (
            r#"new;"#,
            r#"{"returned":false,"err":"Unexpected token ';'","logs":[]}"#,
        ),
        (
            r#"return ...x;"#,
            r#"{"returned":false,"err":"Unexpected token '...'","logs":[]}"#,
        ),
        (
            r#"let x = 1, y = 2; return [x, y];"#,
            r#"{"returned":true,"ret":[1,2],"logs":[]}"#,
        ),
        (
            r#"let a, b; return [a, b];"#,
            r#"{"returned":true,"ret":[null,null],"logs":[]}"#,
        ),
        (
            r#"const x = 1, y = x + 1; return y;"#,
            r#"{"returned":true,"ret":2,"logs":[]}"#,
        ),
        (
            r#"for (let i = 0, j = 10; i < j; i++, j--) {} return 1;"#,
            r#"{"returned":true,"ret":1,"logs":[]}"#,
        ),
        (
            r#"return (1, 2);"#,
            r#"{"returned":true,"ret":2,"logs":[]}"#,
        ),
        (
            r#"let n = 0; const r = (n++, n++, n); return r;"#,
            r#"{"returned":true,"ret":2,"logs":[]}"#,
        ),
        (
            r#"return
  42;"#,
            r#"{"returned":false,"logs":[]}"#,
        ),
        (
            r#"let a = 1
let b = 2
return a + b"#,
            r#"{"returned":true,"ret":3,"logs":[]}"#,
        ),
        (
            r#"let i = 1
let j = i
++i
return [i, j]"#,
            r#"{"returned":true,"ret":[2,1],"logs":[]}"#,
        ),
        (
            r#"const f = () => 1
(2)
return 0"#,
            r#"{"returned":true,"ret":0,"logs":[]}"#,
        ),
        (
            r#"throw
new Error('x')"#,
            r#"{"returned":false,"err":"Illegal newline after throw","logs":[]}"#,
        ),
        (
            r#"if (1) 2 else 3"#,
            r#"{"returned":false,"err":"Unexpected token 'else'","logs":[]}"#,
        ),
        (
            r#"const x = 1 const y = 2; return y;"#,
            r#"{"returned":false,"err":"Unexpected token 'const'","logs":[]}"#,
        ),
        (
            r#"let x = 5; x
++
x; return x;"#,
            r#"{"returned":true,"ret":6,"logs":[]}"#,
        ),
        (
            r#"return [1, 2,].length;"#,
            r#"{"returned":true,"ret":2,"logs":[]}"#,
        ),
        (
            r#"return {a: 1,};"#,
            r#"{"returned":true,"ret":{"a":1},"logs":[]}"#,
        ),
        (
            r#"function f(a, b,) { return a + b; } return f(1, 2,);"#,
            r#"{"returned":true,"ret":3,"logs":[]}"#,
        ),
        (
            r#"const café = 1; return café;"#,
            r#"{"returned":true,"ret":1,"logs":[]}"#,
        ),
        (
            "const a\u{a0}= 1; return a;",
            r#"{"returned":true,"ret":1,"logs":[]}"#,
        ),
        (
            r#"// comment
return 1;"#,
            r#"{"returned":true,"ret":1,"logs":[]}"#,
        ),
        (
            r#"return 1 // trailing"#,
            r#"{"returned":true,"ret":1,"logs":[]}"#,
        ),
        (
            r#"return 1 /* a
b */ + 2;"#,
            r#"{"returned":true,"ret":3,"logs":[]}"#,
        ),
        (
            r#"let x = 1 /* a
 */ let y = 2; return y;"#,
            r#"{"returned":true,"ret":2,"logs":[]}"#,
        ),
        (
            r#"return `${1 2}`;"#,
            r#"{"returned":false,"err":"Missing } in template expression","logs":[]}"#,
        ),
        (
            r#"return `${1, 2}`;"#,
            r#"{"returned":true,"ret":"2","logs":[]}"#,
        ),
        (
            r#"const x;"#,
            r#"{"returned":false,"err":"Missing initializer in const declaration","logs":[]}"#,
        ),
        (
            r#"const {a};"#,
            r#"{"returned":false,"err":"Missing initializer in destructuring declaration","logs":[]}"#,
        ),
        (
            r#"let [b];"#,
            r#"{"returned":false,"err":"Missing initializer in destructuring declaration","logs":[]}"#,
        ),
        (
            r#"let a, b = 2, c; return [a, b, c];"#,
            r#"{"returned":true,"ret":[null,2,null],"logs":[]}"#,
        ),
        (
            r#"var q = 1, r = q + 1; return r;"#,
            r#"{"returned":true,"ret":2,"logs":[]}"#,
        ),
        (
            r#"const a = 1, b = a * 2, c = b * 2; return [a, b, c];"#,
            r#"{"returned":true,"ret":[1,2,4],"logs":[]}"#,
        ),
        (
            r#"for (let i = 0, j = 3; i < j; i++, j--) { if (i === 1) return [i, j]; } return 'end';"#,
            r#"{"returned":true,"ret":[1,2],"logs":[]}"#,
        ),
        (
            r#"let n = 0; for (n = 1, n += 1; n < 5; n++) {} return n;"#,
            r#"{"returned":true,"ret":5,"logs":[]}"#,
        ),
        (
            r#"const f = (a, b = (1, 2)) => a + b; return f(1);"#,
            r#"{"returned":true,"ret":3,"logs":[]}"#,
        ),
        (
            r#"const f = x => x, y = 2; return [f(1), y];"#,
            r#"{"returned":true,"ret":[1,2],"logs":[]}"#,
        ),
        (
            r#"for (const x of [1, 2], [3]) {} return 1;"#,
            r#"{"returned":false,"err":"Unexpected token ','","logs":[]}"#,
        ),
        (
            r#"let s = 0; for (const k in {a: 1}, {b: 2}) { s += k; } return s;"#,
            r#"{"returned":true,"ret":"0b","logs":[]}"#,
        ),
        (
            r#"const o = {a: 1}; return o['x', 'a'];"#,
            r#"{"returned":true,"ret":1,"logs":[]}"#,
        ),
        (
            r#"switch (1, 2) { case (3, 2): return 'two'; } return 'none';"#,
            r#"{"returned":true,"ret":"two","logs":[]}"#,
        ),
        (
            r#"if (0, 1) return 'yes'; return 'no';"#,
            r#"{"returned":true,"ret":"yes","logs":[]}"#,
        ),
        (
            r#"let i = 0; while (i++, i < 3) {} return i;"#,
            r#"{"returned":true,"ret":3,"logs":[]}"#,
        ),
        (
            r#"return"#,
            r#"{"returned":false,"logs":[]}"#,
        ),
        (
            r#"return /* a
 */ 5;"#,
            r#"{"returned":false,"logs":[]}"#,
        ),
        (
            r#"return /* a */ 5;"#,
            r#"{"returned":true,"ret":5,"logs":[]}"#,
        ),
        (
            r#"let a = 1
;[2, 3].forEach(x => a += x)
return a"#,
            r#"{"returned":true,"ret":6,"logs":[]}"#,
        ),
        (
            r#"let x = 1
x
--
x
return x"#,
            r#"{"returned":true,"ret":0,"logs":[]}"#,
        ),
        (
            r#"let t = 0; try { throw 1 } catch (e) { t = e } return t"#,
            r#"{"returned":true,"ret":1,"logs":[]}"#,
        ),
        (
            r#"const f = () => { return }
return f()"#,
            r#"{"returned":false,"logs":[]}"#,
        ),
        (
            "let a = 1; a\u{2028}return a",
            r#"{"returned":true,"ret":1,"logs":[]}"#,
        ),
        (
            "const é = 2; const $ = 3; const _x\u{200d} = 4; return é + $ + _x\u{200d};",
            r#"{"returned":true,"ret":9,"logs":[]}"#,
        ),
        (
            "const été = 'summer';\u{a0}return été;",
            r#"{"returned":true,"ret":"summer","logs":[]}"#,
        ),
        (
            "return\u{3000} 1;",
            r#"{"returned":true,"ret":1,"logs":[]}"#,
        ),
        (
            "return 1\u{b}+ 1;",
            r#"{"returned":true,"ret":2,"logs":[]}"#,
        ),
        (
            "// a\rreturn 1",
            r#"{"returned":true,"ret":1,"logs":[]}"#,
        ),
        (
            r#"const x = 1 let y = 2;"#,
            r#"{"returned":false,"err":"Unexpected identifier 'let'","logs":[]}"#,
        ),
        (
            r#"const x = 1 async"#,
            r#"{"returned":false,"err":"Unexpected token 'async'","logs":[]}"#,
        ),
        (
            r#"const x = 1 undefined"#,
            r#"{"returned":false,"err":"Unexpected identifier 'undefined'","logs":[]}"#,
        ),
        (
            r#"const x = 1 of"#,
            r#"{"returned":false,"err":"Unexpected token 'of'","logs":[]}"#,
        ),
        (
            r#"for (;;) { break
}
return 'out';"#,
            r#"{"returned":true,"ret":"out","logs":[]}"#,
        ),
    ])
    .await
}

/// Conversions, comparisons, indexes that are no index, how built-ins and
/// what is no function are printed, JSON's escapes and the place of an
/// error in what it could not read, and what nothing reaches unless the
/// script asks.
#[tokio::test]
async fn values_convert_compare_and_print_as_in_vmrunner() -> Result<(), serde_json::Error> {
    check(&[
        (
            r#"undeclared = 5; return undeclared;"#,
            r#"{"returned":true,"ret":5,"logs":[]}"#,
        ),
        (
            r#"return [null * 2, +null, null + 1];"#,
            r#"{"returned":true,"ret":[0,0,1],"logs":[]}"#,
        ),
        (
            r#"return [String([null, undefined, 1]), [undefined] + '', [[null]] + ''];"#,
            r#"{"returned":true,"ret":[",,1","",""],"logs":[]}"#,
        ),
        (
            r#"return [String(Math.floor), String(parseInt), `${Math.max}`];"#,
            r#"{"returned":true,"ret":["function floor() { [native code] }","function parseInt() { [native code] }","function max() { [native code] }"],"logs":[]}"#,
        ),
        (
            r#"return [true === true, false === true, 2 == true, 1 == true, '1' == 1, '1,2' == [1, 2], [1, 2] == '1,2', 3 == [3], [] == 0, ({}) == '[object Object]'];"#,
            r#"{"returned":true,"ret":[true,false,false,true,true,true,true,true,true,true],"logs":[]}"#,
        ),
        (
            r#"return {a: {b: () => 1}};"#,
            r#"{"returned":true,"ret":{"a":{}},"logs":[]}"#,
        ),
        (
            r#"return [1, {a: [2, () => 1]}];"#,
            r#"{"returned":true,"ret":[1,{"a":[2,null]}],"logs":[]}"#,
        ),
        (
            r#"return {a: 1, b: [1, 2]};"#,
            r#"{"returned":true,"ret":{"a":1,"b":[1,2]},"logs":[]}"#,
        ),
        (
            r#"let a = 1; a ??= 2; let b = null; b ??= 3; return [a, b];"#,
            r#"{"returned":true,"ret":[1,3],"logs":[]}"#,
        ),
        (
            r#"return [typeof parseInt.foo, typeof Math.floor.foo, typeof crypto.createHash.x];"#,
            r#"{"returned":true,"ret":["undefined","undefined","undefined"],"logs":[]}"#,
        ),
        (
            r#"const tries = [() => (3 - 1)(), () => (2 * 3)(), () => (1 / 2)(), () => (5 % 3)(), () => (2 ** 3)(), () => (1 < 2)(), () => (-(1))()]; return tries.map((t) => { try { t(); return 'no'; } catch (e) { return e.message; } });"#,
            r#"{"returned":true,"ret":["(3 - 1) is not a function","(2 * 3) is not a function","(1 / 2) is not a function","(5 % 3) is not a function","(2 ** 3) is not a function","(1 < 2) is not a function","(-1) is not a function"],"logs":[]}"#,
        ),
        (
            r#"return [[1, 2][null], [1, 2][true], 'ab'[null], [1, 2][{}], ({ null: 5 })[null], ({ true: 6 })[true]];"#,
            r#"{"returned":true,"ret":[null,null,null,null,5,6],"logs":[]}"#,
        ),
        (
            r#"return JSON.stringify([false, Math.floor, { f: parseInt, g: 1 }, true]);"#,
            r#"{"returned":true,"ret":"[false,null,{\"g\":1},true]","logs":[]}"#,
        ),
        (
            r#"return JSON.stringify(JSON.parse('"\\b\\f\\r\\t"'));"#,
            r#"{"returned":true,"ret":"\"\\b\\f\\r\\t\"","logs":[]}"#,
        ),
        (
            r#"try { return JSON.parse('"\\ud800\\uZZZZ"'); } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"Bad Unicode escape in JSON at position 9 (line 1 column 10)","logs":[]}"#,
        ),
        (
            r#"try { return JSON.parse('["' + '\u{1F600}'.repeat(12) + '" x]'); } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"Expected ',' or ']' after array element in JSON at position 28 (line 1 column 29)","logs":[]}"#,
        ),
        (
            r#"try { return JSON.parse('[1, "' + '\u{1F600}'.repeat(12) + '" x]'); } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"Expected ',' or ']' after array element in JSON at position 31 (line 1 column 32)","logs":[]}"#,
        ),
        (
            r#"try { return JSON.parse('["' + '\u{1F600}'.repeat(3) + '", ' + 'x'.repeat(5) + ']'); } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"Unexpected token 'x', \"[\"😀😀😀\", xxxxx]\" is not valid JSON","logs":[]}"#,
        ),
        (
            r#"return [new Date('2020-01-01T00:00:00X').getTime(), new Date('2020-01-01T00:00:00+0100').getTime(), new Date('2020-01-01T00:00:00Q').getTime()];"#,
            r#"{"returned":true,"ret":[null,1577833200000,null],"logs":[]}"#,
        ),
        (
            r#";;return 1"#,
            r#"{"returned":true,"ret":1,"logs":[]}"#,
        ),
        (
            r#"function f(1) {}"#,
            r#"{"returned":false,"err":"Unexpected number","logs":[]}"#,
        ),
        (
            r#"try { crypto.createHmac('sha256', 'k'.repeat(10485761)).update('x').digest('hex'); return 'no'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"crypto.createHmac input exceeds maximum allowed size (10485760 characters).","logs":[]}"#,
        ),
        (
            r#"try { crypto.randomBytes(2).foo(); return 'no'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"crypto.randomBytes(...).foo is not a function","logs":[]}"#,
        ),
        (
            r#"try { undeclared[0] = 1; return 'no'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"undeclared is not defined","logs":[]}"#,
        ),
        (
            r#"try { undeclared.x += 1; return 'no'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"undeclared is not defined","logs":[]}"#,
        ),
        (
            r#"try { undeclared.x++; return 'no'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"undeclared is not defined","logs":[]}"#,
        ),
        (
            r#"try { undeclared.push(1); return 'no'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"undeclared is not defined","logs":[]}"#,
        ),
        (
            r#"try { throw 1; } catch { return 'no binding'; }"#,
            r#"{"returned":true,"ret":"no binding","logs":[]}"#,
        ),
        (
            r#"return [Object, Array, Date, Promise, JSON.parse, JSON.stringify, Math.floor, parseInt, parseFloat, String, Number, Boolean, isNaN, Error, TypeError, Object.keys, Array.isArray, Date.now, Promise.all, new Date(0).getTime].map((f) => String(f));"#,
            r#"{"returned":true,"ret":["function Object() { [native code] }","function Array() { [native code] }","function Date() { [native code] }","function Promise() { [native code] }","function parse() { [native code] }","function stringify() { [native code] }","function floor() { [native code] }","function parseInt() { [native code] }","function parseFloat() { [native code] }","function String() { [native code] }","function Number() { [native code] }","function Boolean() { [native code] }","function isNaN() { [native code] }","function Error() { [native code] }","function TypeError() { [native code] }","function keys() { [native code] }","function isArray() { [native code] }","function now() { [native code] }","function all() { [native code] }","function getTime() { [native code] }"],"logs":[]}"#,
        ),
        (
            r#"const a = 1, b = 2; const t = [() => (a < b)(), () => (a && b)(), () => (a + 'x')(), () => (!a)(), () => (typeof a)(), () => (a ? b : 1)(), () => [1][0](), () => (a, b)(), () => ('x')(), () => (a === b)(), () => (a ?? b)(), () => (a - b)(), () => (-a)(), () => (a + 1)(), () => (1 + a * 2)()]; return t.map((f) => { try { f(); return 'no'; } catch (e) { return e.message; } });"#,
            r#"{"returned":true,"ret":["(a < b) is not a function","(a && b) is not a function","(a + \"x\") is not a function","(!a) is not a function","(typeof a) is not a function","(intermediate value)(intermediate value)(intermediate value) is not a function","[1][0] is not a function","(a , b) is not a function","\"x\" is not a function","(a === b) is not a function","(a ?? b) is not a function","(a - b) is not a function","(-a) is not a function","(a + 1) is not a function","(1 + (a * 2)) is not a function"],"logs":[]}"#,
        ),
        (
            r#"if `a` {}"#,
            r#"{"returned":false,"err":"Unexpected template string","logs":[]}"#,
        ),
        (
            r#"return [String(Math), String(JSON), String(console), String(crypto), String(oneuptime), String(http), String(crypto.createHash('md5')), `${Math}`];"#,
            r#"{"returned":true,"ret":["[object Math]","[object JSON]","[object Object]","[object Object]","[object Object]","[object Object]","[object Object]","[object Math]"],"logs":[]}"#,
        ),
        (
            r#"const t = [() => [1, 2][0](), () => [][0](), () => ({ a: 1 }).a(), () => (void 0)(), () => (+'1')(), () => (1 in {})(), () => (2 ** 2 ** 1)()]; return t.map((f) => { try { f(); return 'no'; } catch (e) { return e.message; } });"#,
            r#"{"returned":true,"ret":["[1,2][0] is not a function","[][0] is not a function","{(intermediate value)}.a is not a function","(void 0) is not a function","(+\"1\") is not a function","(1 in {}) is not a function","(2 ** (2 ** 1)) is not a function"],"logs":[]}"#,
        ),
        (
            r#"const x = [3]; const t = [() => [...x][0](), () => [1, [2, 3]][0]()]; return t.map((f) => { try { f(); return 'no'; } catch (e) { return e.message; } });"#,
            r#"{"returned":true,"ret":["[(...x)][0] is not a function","[1,[2,3]][0] is not a function"],"logs":[]}"#,
        ),
    ])
    .await
}

/// What V8 says of an operation that is no function, booleans as numbers,
/// where JSON.parse says it stopped, and URLs too long for OneUptime's URL
/// parser.
#[tokio::test]
async fn operators_and_urls_answer_as_in_vmrunner() -> Result<(), serde_json::Error> {
    check(&[
        (
            r#"const s = '["' + 'a'.repeat(0) + '\u{1F600}' + 'b'.repeat(9) + '" x' + 'c'.repeat(30); try { JSON.parse(s); return 'parsed'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"Expected ',' or ']' after array element in JSON at position 15 (line 1 column 16)","logs":[]}"#,
        ),
        (
            r#"const s = '["' + 'a'.repeat(1) + '\u{1F600}' + 'b'.repeat(9) + '" x' + 'c'.repeat(30); try { JSON.parse(s); return 'parsed'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"Expected ',' or ']' after array element in JSON at position 16 (line 1 column 17)","logs":[]}"#,
        ),
        (
            r#"const s = '["' + 'a'.repeat(2) + '\u{1F600}' + 'b'.repeat(9) + '" x' + 'c'.repeat(30); try { JSON.parse(s); return 'parsed'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"Expected ',' or ']' after array element in JSON at position 17 (line 1 column 18)","logs":[]}"#,
        ),
        (
            r#"const s = '["' + 'a'.repeat(3) + '\u{1F600}' + 'b'.repeat(9) + '" x' + 'c'.repeat(30); try { JSON.parse(s); return 'parsed'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"Expected ',' or ']' after array element in JSON at position 18 (line 1 column 19)","logs":[]}"#,
        ),
        (
            r#"const s = '[1 x' + 'c'.repeat(6) + '\u{1F600}' + 'd'.repeat(30); try { JSON.parse(s); return 'parsed'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"Expected ',' or ']' after array element in JSON at position 3 (line 1 column 4)","logs":[]}"#,
        ),
        (
            r#"const s = '[1 x' + 'c'.repeat(7) + '\u{1F600}' + 'd'.repeat(30); try { JSON.parse(s); return 'parsed'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"Expected ',' or ']' after array element in JSON at position 3 (line 1 column 4)","logs":[]}"#,
        ),
        (
            r#"const s = '[1 x' + 'c'.repeat(8) + '\u{1F600}' + 'd'.repeat(30); try { JSON.parse(s); return 'parsed'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"Expected ',' or ']' after array element in JSON at position 3 (line 1 column 4)","logs":[]}"#,
        ),
        (
            r#"const s = '[1 x' + 'c'.repeat(9) + '\u{1F600}' + 'd'.repeat(30); try { JSON.parse(s); return 'parsed'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"Expected ',' or ']' after array element in JSON at position 3 (line 1 column 4)","logs":[]}"#,
        ),
        (
            r#"const s = 'e'.repeat(30) + '[1 x' + 'c'.repeat(6) + '\u{1F600}' + 'd'.repeat(30); try { JSON.parse('[' + JSON.stringify(s).slice(1, -1) + ']'); return 'parsed'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"Unexpected token 'e', \"[eeeeeeeeee\"... is not valid JSON","logs":[]}"#,
        ),
        (
            r#"const s = 'e'.repeat(30) + '[1 x' + 'c'.repeat(7) + '\u{1F600}' + 'd'.repeat(30); try { JSON.parse('[' + JSON.stringify(s).slice(1, -1) + ']'); return 'parsed'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"Unexpected token 'e', \"[eeeeeeeeee\"... is not valid JSON","logs":[]}"#,
        ),
        (
            r#"const s = 'e'.repeat(30) + '[1 x' + 'c'.repeat(8) + '\u{1F600}' + 'd'.repeat(30); try { JSON.parse('[' + JSON.stringify(s).slice(1, -1) + ']'); return 'parsed'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"Unexpected token 'e', \"[eeeeeeeeee\"... is not valid JSON","logs":[]}"#,
        ),
        (
            r#"const s = 'e'.repeat(30) + '[1 x' + 'c'.repeat(9) + '\u{1F600}' + 'd'.repeat(30); try { JSON.parse('[' + JSON.stringify(s).slice(1, -1) + ']'); return 'parsed'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"Unexpected token 'e', \"[eeeeeeeeee\"... is not valid JSON","logs":[]}"#,
        ),
        (
            r#"const a = 1, b = 2; const t = [() => (a / b)(), () => (a % b)(), () => (a ** b)(), () => (a !== b)(), () => (a == b)(), () => (a != b)(), () => (a <= b)(), () => (a > b)(), () => (a >= b)(), () => (a || b)(), () => (a & b)(), () => (a | b)(), () => (a ^ b)(), () => (a << b)(), () => (a >> b)()]; return t.map((f) => { try { f(); return 'no'; } catch (e) { return e.message; } });"#,
            r#"{"returned":true,"ret":["(a / b) is not a function","(a % b) is not a function","(a ** b) is not a function","(a !== b) is not a function","(a == b) is not a function","(a != b) is not a function","(a <= b) is not a function","(a > b) is not a function","(a >= b) is not a function","(a || b) is not a function","(a & b) is not a function","(a | b) is not a function","(a ^ b) is not a function","(a << b) is not a function","(a >> b) is not a function"],"logs":[]}"#,
        ),
        (
            r#"return [+false, false * 2, false + 1, +true, true * 3, false - true, [false] == 0, -false];"#,
            r#"{"returned":true,"ret":[0,0,1,1,3,-1,false,0],"logs":[]}"#,
        ),
        (
            r#"const host = Array.from({ length: 9 }, () => 'a'.repeat(63)).join('.'); try { await axios.get('http://' + host + '/'); return 'sent'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"Request URL is not a valid URL. Use the full address, such as https://example.com.","logs":[]}"#,
        ),
        (
            r#"const host = 'u:p@' + Array.from({ length: 8 }, () => 'a'.repeat(63)).join('.') + ':8080'; try { await axios.get('http://' + host + '/'); return 'sent'; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"Request URL is not a valid URL. Use the full address, such as https://example.com.","logs":[]}"#,
        ),
    ])
    .await
}

/// Loops whose heads take their items apart, and what V8 calls an item it
/// cannot take apart.
#[tokio::test]
async fn loops_take_their_items_apart_as_in_vmrunner() -> Result<(), serde_json::Error> {
    check(&[
        (
            r#"const out = []; for (const [a, b] of [[1, 2], [3, 4]]) out.push(a + b); return out;"#,
            r#"{"returned":true,"ret":[3,7],"logs":[]}"#,
        ),
        (
            r#"const out = []; for (const { a, b } of [{ a: 1, b: 2 }]) out.push(a + b); return out;"#,
            r#"{"returned":true,"ret":[3],"logs":[]}"#,
        ),
        (
            r#"const out = []; for (let [a, b] of [[1, 2]]) out.push(a * b); return out;"#,
            r#"{"returned":true,"ret":[2],"logs":[]}"#,
        ),
        (
            r#"const out = []; for (const [k, v] of Object.entries({ x: 1, y: 2 })) out.push(k + v); return out;"#,
            r#"{"returned":true,"ret":["x1","y2"],"logs":[]}"#,
        ),
        (
            r#"const out = []; for (const x of [1, 2]) out.push(x); return out;"#,
            r#"{"returned":true,"ret":[1,2],"logs":[]}"#,
        ),
        (
            r#"const out = []; for (const [a, b] in { p: 1 }) out.push(a); return out;"#,
            r#"{"returned":true,"ret":["p"],"logs":[]}"#,
        ),
        (
            r#"const t = [() => { for (const { a } of [null]) {} }, () => { for (const { a } of [undefined]) {} }, () => { for (const [a] of [null]) {} }, () => { for (const [a] of [5]) {} }, () => { for (const {} of [null]) {} }, () => { const x = [null]; for (const { a } of x) {} }, () => { for (const { a } in { p: 1 }) { return a; } }, () => { for (const [a, b] in { pq: 1 }) { return [a, b]; } }];
return t.map((f) => { try { return f() ?? 'ok'; } catch (e) { return e.name + ': ' + e.message; } });"#,
            r#"{"returned":true,"ret":["TypeError: Cannot destructure property 'a' of 'object null' as it is null.","TypeError: Cannot destructure property 'a' of 'undefined' as it is undefined.","TypeError: object null is not iterable (cannot read property Symbol(Symbol.iterator))","TypeError: number 5 is not iterable (cannot read property Symbol(Symbol.iterator))","TypeError: Cannot destructure 'object null' as it is null.","TypeError: Cannot destructure property 'a' of 'object null' as it is null.","ok",["p","q"]],"logs":[]}"#,
        ),
        (
            r#"const out = []; for (const { a, b: c } of [{ a: 1, b: 2 }, { a: 3 }]) out.push([a, c]); return out;"#,
            r#"{"returned":true,"ret":[[1,2],[3,null]],"logs":[]}"#,
        ),
        (
            r#"const out = []; for (const [a, b] of ['xy', 'z']) out.push([a, b]); return out;"#,
            r#"{"returned":true,"ret":[["x","y"],["z",null]],"logs":[]}"#,
        ),
        (
            r#"const out = []; for (const [a] of [[1], [2]]) { if (a === 2) break; out.push(a); } return out;"#,
            r#"{"returned":true,"ret":[1],"logs":[]}"#,
        ),
        (
            r#"const fs = []; for (const [a] of [[1], [2]]) fs.push(() => a); return fs.map((f) => f());"#,
            r#"{"returned":true,"ret":[1,2],"logs":[]}"#,
        ),
    ])
    .await
}

/// The `args` a run is given are a copy of the JSON it was given, as
/// VMRunner copies them into the isolate.
#[tokio::test]
async fn args_are_the_json_the_run_was_given() {
    let result = SandboxRunner::new()
        .run_code(
            "return [args.a, args.b, args.c, args.d, typeof args.a, typeof args.b, Array.isArray(args.c), args.e];",
            SandboxOptions {
                args: json!({ "a": null, "b": true, "c": [false, 1.5, "x", null], "d": { "e": false, "f": [] }, "e": "s" }).into(),
                ..SandboxOptions::default()
            },
        )
        .await;
    assert_eq!(
        answer(&result),
        json!({ "returned": true, "ret": [null, true, [false, 1.5, "x", null], { "e": false, "f": [] }, "object", "boolean", true, "s"], "logs": [] })
    );
}

/// A function the script wrote prints its own text (#13959), and any other as V8 prints its own.
#[tokio::test]
async fn a_function_without_its_source_prints_as_a_function() {
    let result = SandboxRunner::new()
        .run_code(
            "return [String(() => 1), String(function f(a) { return a; }), String(setTimeout),
                     String(clearTimeout), String(sleep), String(console.log), String(axios),
                     String(axios.get), String(crypto.randomUUID), String(oneuptime.captureMetric)];",
            SandboxOptions::default(),
        )
        .await;
    assert_eq!(
        result.return_value,
        json!([
            "() => 1",
            "function f(a) { return a; }",
            "function setTimeout() { [native code] }",
            "function clearTimeout() { [native code] }",
            "function sleep() { [native code] }",
            "function log() { [native code] }",
            "function instance() { [native code] }",
            "function () { [native code] }",
            "function randomUUID() { [native code] }",
            "function captureMetric() { [native code] }"
        ]),
        "{result:?}"
    );
}
