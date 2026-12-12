//! Scripts and the answers Node's VMRunner gave for them, as
//! `{"returned", "ret", "err", "logs"}`: whether the script returned a value,
//! which, the error it failed with and what it logged. The interpreter gives
//! the same answers.

use ou_sandbox::{SandboxOptions, SandboxResult, SandboxRunner};
use serde_json::{json, Map, Value};

/// A run as VMRunner's answer is written down.
fn answer(result: &SandboxResult) -> Value {
    let mut answer = Map::new();
    answer.insert("returned".to_string(), json!(result.has_return_value));
    if result.has_return_value {
        answer.insert("ret".to_string(), result.return_value.clone());
    }
    if let Some(error) = &result.script_error {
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
            r#"{"returned":true,"ret":"2 is not a function","logs":[]}"#,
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
            r#"{"returned":true,"ret":"o[2] is not a function","logs":[]}"#,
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
            r#"{"returned":true,"ret":"undefined is not iterable","logs":[]}"#,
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
            r#"{"returned":true,"ret":"undefined is not iterable","logs":[]}"#,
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
            r#"{"returned":true,"ret":"number 1 is not iterable (cannot read property Symbol(Symbol.iterator))","logs":[]}"#,
        ),
        (
            r#"try { const [a] = (() => 5)(); return a; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"number 5 is not iterable (cannot read property Symbol(Symbol.iterator))","logs":[]}"#,
        ),
        (
            r#"try { const [a] = 'x'.length; return a; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"number 1 is not iterable (cannot read property Symbol(Symbol.iterator))","logs":[]}"#,
        ),
        (
            r#"try { const [a] = -1; return a; } catch (e) { return e.message; }"#,
            r#"{"returned":true,"ret":"-1 is not iterable","logs":[]}"#,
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
