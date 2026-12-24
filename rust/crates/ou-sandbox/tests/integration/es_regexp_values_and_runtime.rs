//! Comprehensive ECMAScript conformance tests for RegExp translation + backtracking engine,
//! all 11 TypedArray kinds, `JsValue` conversions/equality/console formatting, `Date.parse`
//! lenient formats, `Object` prototype/freeze/seal/is, `JSON` reviver/replacer on arrays,
//! `Number`/`BigInt`/`Symbol`/`Boolean` prototype methods & RangeErrors, and parser edge cases
//! (#16230).

use async_trait::async_trait;
use ou_sandbox::{
    HttpBridge, HttpBridgeRequest, HttpBridgeResponse, SandboxError, SandboxOptions, SandboxResult,
    SandboxRunner,
};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

async fn eval_js(code: &str) -> SandboxResult {
    SandboxRunner::new()
        .run_code(
            code,
            SandboxOptions {
                script_timeout_ms: 5_000,
                ..SandboxOptions::default()
            },
        )
        .await
}

async fn eval_ok(code: &str) -> Value {
    let res = eval_js(code).await;
    assert_eq!(
        res.script_error, None,
        "unexpected JS error: {:?}",
        res.script_error
    );
    res.return_value.into()
}

#[tokio::test]
async fn regexp_translation_backtracking_and_replacement_templates() {
    let v = eval_ok(
        r#"
        // Replacement templates: $$, $&, $`, $', $<name>, $<missing>, $12, $1+digit, $99, $z
        const repNamed = "hello world".replace(/(?<w>\w+)/, "[$<w>|$&|$`|$'|$$|$z|$99|$<none>]");
        const repNoNamed = "abc".replace(/(a)/, "$<x>-$1-$2-$0");
        const rep12 = "abcdefghijkl".replace(
            /(a)(b)(c)(d)(e)(f)(g)(h)(i)(j)(k)(l)/,
            "$12-$11-$10-$19-$1"
        );
        const repOpt = "a".replace(/(a)(b)?/, "$1[$2]");

        // Automata engine translation features: \/, \b/\B, \< \>, \0, \cA, \u{...}, surrogate pairs,
        // \uXXXX, \u identity, identity escapes, [], [^], literal { }, literal [ / -- / && / ~~ in class, /i+/u, /m, /s
        const autoChecks = [
            /a\/b/.test("a/b"),
            /\bword\b/.test("a word!"),
            /\Bwor\B/.test("sword"),
            /\<tag\>/.test("<tag>"),
            /\0/.test("\0"),
            /\cA/.test("\x01"),
            /\u{1F600}/u.test("😀"),
            /\uD83D\uDE00/.test("😀"),
            /\u0041/.test("A"),
            /\u/.test("u"),
            /\a\z\A\Z/.test("azAZ"),
            /[]/.test("a"),
            /[^]/.test("\n"),
            /{not-quant}/.test("{not-quant}"),
            /[a[b]/.test("["),
            /[\w--b]/.test("-"),
            /[a&&b]/.test("&"),
            /[a~~b]/.test("~"),
            /[a-c]|d/i.test("B"),
            /[^k]/i.test("K"),
            /a.b/s.test("a\nb"),
            /abc/iu.test("ABC"),
            /a{2,4}/.test("aaa"),
            /(?<num>\d+)/.exec("id=42").groups.num,
        ];

        // Backtracking engine: lookahead, lookbehind, backrefs (\1..\10, \k<name>), \b/\B, \d\D\w\W\s\S,
        // \n\r\t\f\v, \0, octal \012 (non-u), \cA & \c9, \x41 & \xZZ, \u{1F600} & \u{bad}, surrogate pair,
        // \u0041 & \uZZ, negated char class, ranges, non-greedy quantifiers, large {60} repeat, multiline ^/$
        const btChecks = [
            /(?=\d)\d+/.exec("x123")[0],
            /(?!a)b/.test("b"),
            /(?<=a)b/.test("ab"),
            /(?<!a)b/.test("cb"),
            /(\w+)-\1/.test("foo-foo"),
            /(?<tag>\w+)-\k<tag>/.test("bar-bar"),
            /(?=\b\w+\b)\w+/.exec(" hi ")[0],
            /(?=\B\w)\w/.exec("ab")[0],
            /(?=.)\D\W\S\d\w\s/.test("a!x1a "),
            /(?=.)\n\r\t\f\v\0/.test("\n\r\t\x0c\x0b\0"),
            /(?=.)\012/.test("\n"),
            /(?=.)\cA\c9/.test("\x01c9"),
            /(?=.)\x41\xZZ/.test("AxZZ"),
            /(?=.)\u{1F600}\u{bad}/.test("😀u{bad}"),
            /(?=.)\uD83D\uDE00\u0041\uZZ/.test("😀AuZZ"),
            /(?=.)[^a-c][\d\D][\w\W][\s\S]/.test("z1a "),
            /(?=a)a+?/.exec("aaaa")[0],
            /(?=a)a*?/.exec("aaaa")[0],
            /(?=a)a??/.exec("a")[0],
            /(?=a)a{1,3}?/.exec("aaaa")[0],
            /a{60}/.test("a".repeat(60)),
            /^b$/m.test("a\rb\rc"),
            /^b$/m.test("a\u2028b\u2029c"),
            /(a)(b)(c)(d)(e)(f)(g)(h)(i)(j)\10/.test("abcdefghijj"),
            /(?=.)[\b]/.test("\x08"),
            /(?i:abc)def/.test("ABCdef"),
            /(?-i:abc)/i.test("abc"),
            /(?s:a.b)/.test("a\nb"),
            /(?m:^b$)/.test("a\nb"),
        ];

        // Syntax errors in RegExp (backtrack + automata)
        const reErrs = [];
        for (const [pat, fl] of [
            ["(", ""],
            ["[abc", ""],
            ["(?=a)\\", ""],
            ["(?<b>a)\\k<>", ""],
            ["(?=a)\\01", "u"],
            ["*", ""],
            ["a", "gg"],
            ["a", "q"],
            ["(?P<x>a)", ""],
            ["(?x:a)", ""],
            ["(?i-i:a)", ""],
        ]) {
            try { new RegExp(pat, fl); } catch (e) { reErrs.push(e.name); }
        }

        return { repNamed, repNoNamed, rep12, repOpt, autoChecks, btChecks, reErrs };
        "#,
    )
    .await;
    assert_eq!(
        v["repNamed"],
        json!("[hello|hello|| world|$|$z|$99|] world")
    );
    assert_eq!(v["repNoNamed"], json!("$<x>-a-$2-$0bc"));
    assert_eq!(v["rep12"], json!("l-k-j-a9-a"));
    assert_eq!(v["repOpt"], json!("a[]"));
    assert_eq!(v["autoChecks"][0], json!(true));
    assert_eq!(v["autoChecks"][11], json!(false));
    assert_eq!(v["autoChecks"][12], json!(true));
    assert_eq!(v["autoChecks"][19], json!(false));
    assert_eq!(v["autoChecks"][23], json!("42"));
    assert_eq!(v["btChecks"][0], json!("123"));
    assert_eq!(v["btChecks"][16], json!("a"));
    assert_eq!(v["btChecks"][17], json!(""));
    assert_eq!(v["btChecks"][20], json!(true));
    assert_eq!(v["btChecks"][21], json!(true));
    assert_eq!(v["btChecks"][22], json!(true));
    assert_eq!(v["btChecks"][23], json!(true));
    assert_eq!(v["reErrs"].as_array().map(Vec::len), Some(11));
}

#[tokio::test]
async fn typed_arrays_all_eleven_kinds_values_and_object_protocols() {
    let v = eval_ok(
        r#"
        // Exercise read_element, write_element, name() on all 11 TypedArrayKind variants
        const i8 = new Int8Array(2); i8[0] = -128; i8[1] = 127;
        const u8 = new Uint8Array(2); u8[0] = 0; u8[1] = 255;
        const u8c = new Uint8ClampedArray(4); u8c[0] = -5; u8c[1] = 300; u8c[2] = 2.5; u8c[3] = NaN;
        const i16 = new Int16Array(2); i16[0] = -32000; i16[1] = 32000;
        const u16 = new Uint16Array(2); u16[0] = 0; u16[1] = 65535;
        const i32 = new Int32Array(2); i32[0] = -100000; i32[1] = 100000;
        const u32 = new Uint32Array(2); u32[0] = 0; u32[1] = 4000000000;
        const f32 = new Float32Array(2); f32[0] = 1.5; f32[1] = -2.5;
        const f64 = new Float64Array(2); f64[0] = 3.14159; f64[1] = -0.25;
        const bi64 = new BigInt64Array(2); bi64[0] = -1234567890123n; bi64[1] = 42;
        const bu64 = new BigUint64Array(2); bu64[0] = 1234567890123n; bu64[1] = 99;
        // Out-of-bounds read & non-numeric key write on TypedArray
        const taOob = [i8[99] === undefined, i8["length"], (i8["nonIndex"] = 1)];

        const taTags = [i8, u8, u8c, i16, u16, i32, u32, f32, f64, bi64, bu64]
            .map(t => Object.prototype.toString.call(t));
        const taVals = [
            i8[0], u8[1], Array.from(u8c), i16[0], u16[1], i32[0], u32[1],
            f32[0], f64[1], bi64[0].toString(), bi64[1].toString(),
            bu64[0].toString(), bu64[1].toString(),
        ];

        // String(...) / console.log(...) / strict_eq / loose_eq across NativeHandle variants
        const m = new Map();
        const s = new Set();
        const wm = new WeakMap();
        const ws = new WeakSet();
        const ab = new ArrayBuffer(4);
        const dv = new DataView(ab);
        const fmt = new Intl.NumberFormat("en-US");
        function* g() { yield 1; }
        const gen = g();
        const px = new Proxy({}, {});
        const handles = [
            Map, Set, WeakMap, WeakSet, Symbol, BigInt, Reflect, Proxy, Intl,
            ArrayBuffer, DataView, Int8Array, URL, URLSearchParams, TextEncoder, TextDecoder,
            m, s, wm, ws, ab, dv, u8, fmt, gen, px,
            Object.prototype, Array.prototype, Error.prototype,
        ];
        const handleStrings = handles.map(h => String(h));
        console.log(m, s, ab, u8, gen, 1n, Symbol("x"));
        const eqChecks = [
            m === m, s === s, wm === wm, ws === ws, ab === ab, dv === dv, u8 === u8,
            fmt === fmt, gen === gen, px === px,
            m === new Map(), s === new Set(), u8 === new Uint8Array(2),
            1n == "1", "1" == 1n, 1n == 1, 1 == 1n, 1n == 1.5, 1n == true,
            Symbol("a") === Symbol("a"),
        ];

        // Object.getPrototypeOf / setPrototypeOf / freeze / seal / preventExtensions / is / Array.of
        class SubErr extends TypeError {}
        const subErr = new SubErr("boom");
        const protoReads = [
            Object.getPrototypeOf([]) === Array.prototype,
            Object.getPrototypeOf(() => {}) === Function.prototype,
            Object.getPrototypeOf(Promise.resolve(1)) === Promise.prototype,
            Object.getPrototypeOf(/a/) === RegExp.prototype,
            Object.getPrototypeOf(new Date(0)) === Date.prototype,
            Object.getPrototypeOf(Object.prototype) === null,
            Object.getPrototypeOf(Error.prototype) === Object.prototype,
            Object.getPrototypeOf(TypeError.prototype) === Error.prototype,
            Object.getPrototypeOf(Array.prototype) === Object.prototype,
            Object.getPrototypeOf(new TypeError("x")) === TypeError.prototype,
            Object.getPrototypeOf(subErr) === TypeError.prototype,
            Object.getPrototypeOf(5) === Object.prototype,
        ];
        const mutObj = { a: 1 };
        Object.setPrototypeOf(mutObj, null);
        Object.setPrototypeOf(mutObj, Object.prototype);
        Object.setPrototypeOf(mutObj, Error.prototype);
        let badProtoErr = "", badDefErr = "";
        try { Object.setPrototypeOf(mutObj, 123); } catch (e) { badProtoErr = e.name; }
        try { Object.defineProperty(5, "x", { value: 1 }); } catch (e) { badDefErr = e.name; }

        const frz = Object.freeze({ a: 1 });
        frz.a = 2;
        const sld = Object.seal({ a: 1 });
        delete sld.a;
        const pex = Object.preventExtensions({ a: 1 });
        pex.b = 2;
        const stateChecks = [
            Object.isFrozen(frz), Object.isFrozen([]), Object.isFrozen(5),
            Object.isSealed(sld), Object.isSealed([]), Object.isSealed(5),
            Object.isExtensible(pex), Object.isExtensible([]), Object.isExtensible(5),
            frz.a, sld.a, pex.b === undefined,
            Object.is(NaN, NaN), Object.is(+0, -0), Object.is(0, 0), Object.is(1, 1), Object.is({}, {}),
            Array.of(10, 20, 30),
        ];

        // JSON.stringify/parse with arrays + whitelist + circular array
        const jArr = JSON.stringify([1, { a: 2, b: 3 }], (k, v) => k === "b" ? undefined : v);
        const jWlNum = JSON.stringify({ 1: "one", 2: "two" }, [1]);
        const jParseArr = JSON.parse('[1, 2, {"x": 3}]', (k, v) => typeof v === "number" ? v + 1 : v);
        let jCycArr = "";
        const ca = []; ca.push(ca);
        try { JSON.stringify(ca, (k, v) => v); } catch (e) { jCycArr = e.name; }

        // Number / BigInt / Symbol / Boolean prototype methods + RangeErrors
        const primMethods = [
            (42).valueOf(), (1234.5).toLocaleString("en-US"), (1234.5).toPrecision(),
            (10n).valueOf().toString(), (10n).toString(2),
            Symbol("desc").toString(), Symbol("desc").valueOf().description,
            true.toString(), true.valueOf(),
        ];
        const primErrs = [];
        for (const fn of [
            () => (10).toString(1),
            () => (10).toFixed(200),
            () => (10).toExponential(200),
            () => (10).toPrecision(0),
            () => (10n).toString(40),
        ]) {
            try { fn(); } catch (e) { primErrs.push(e.name); }
        }

        // Date.parse lenient formats (all months, timezones, offsets, 2-digit years, comments, fractional secs)
        const parsedDates = [
            "2024-01-15 10:20:30.5 UTC",
            "2024-02-15 10:20:30 EST",
            "2024-03-15 10:20:30 EDT",
            "2024-04-15 10:20:30 CST",
            "2024-05-15 10:20:30 CDT",
            "2024-06-15 10:20:30 MST",
            "2024-07-15 10:20:30 MDT",
            "2024-08-15 10:20:30 PST",
            "2024-09-15 10:20:30 PDT",
            "2024-10-15 10:20:30 GMT+0200",
            "2024-11-15 10:20:30 UTC-05",
            "2024-12-15 10:20:30 GMT+05:30 (IST)",
            "Monday, 15-Jan-24 10:00:00 GMT",
            "Sunday, 15-Jan-99 24:00:00 GMT",
            "Jan 15 10:20:30 2024 GMT",
            "15 Jan 2024",
            "01/15/2024",
            "2024/1/5",
            "2024-01-15 10:20:30 GMT+99:00",
            "2024-01-15 10:20:30 GMT+1",
            "2024-01-15 1:2:3:4 UTC",
        ].map(s => Number.isFinite(Date.parse(s)));
        const invalidDates = [
            "2024-01-15 25:00:00 UTC",
            "2024-01-15 10:60:00 UTC",
            "2024-01-15 10:20:30.abc UTC",
            "not a date at all",
        ].map(s => Number.isNaN(Date.parse(s)));

        return {
            taOob, taTags, taVals, handleCount: handleStrings.length, eqChecks,
            protoReads, badProtoErr, badDefErr, stateChecks,
            jArr, jWlNum, jParseArr, jCycArr,
            primMethods, primErrs, parsedDates, invalidDates,
        };
        "#,
    )
    .await;
    assert_eq!(v["taOob"][0], json!(true));
    assert_eq!(v["taTags"].as_array().map(Vec::len), Some(11));
    assert_eq!(v["taVals"][2], json!([0, 255, 2, 0]));
    assert_eq!(v["taVals"][9], json!("-1234567890123"));
    assert_eq!(v["taVals"][11], json!("1234567890123"));
    assert_eq!(v["badProtoErr"], json!("TypeError"));
    assert_eq!(v["badDefErr"], json!("TypeError"));
    assert_eq!(v["stateChecks"][0], json!(true));
    assert_eq!(v["stateChecks"][9], json!(1));
    assert_eq!(v["stateChecks"][10], json!(1));
    assert_eq!(v["stateChecks"][11], json!(true));
    assert_eq!(v["stateChecks"][12], json!(true));
    assert_eq!(v["stateChecks"][13], json!(false));
    assert_eq!(v["stateChecks"][17], json!([10, 20, 30]));
    assert_eq!(v["jArr"], json!("[1,{\"a\":2}]"));
    assert_eq!(v["jWlNum"], json!("{\"1\":\"one\"}"));
    assert_eq!(v["jParseArr"], json!([2, 3, { "x": 4 }]));
    assert_eq!(v["jCycArr"], json!("TypeError"));
    assert_eq!(
        v["primErrs"],
        json!([
            "RangeError",
            "RangeError",
            "RangeError",
            "RangeError",
            "RangeError"
        ])
    );
    assert!(v["parsedDates"]
        .as_array()
        .is_some_and(|arr| arr.iter().all(|x| x == &json!(true))));
    assert!(v["invalidDates"]
        .as_array()
        .is_some_and(|arr| arr.iter().all(|x| x == &json!(true))));
}

#[tokio::test]
async fn parser_and_syntax_edge_cases() {
    // Exercise parser branches: numeric separators, legacy octal/hex/bin, optional chaining chains,
    // nullish coalescing, logical assignments (&&=, ||=, ??=), class static blocks/private fields/getters/setters,
    // async arrow/generator functions, switch fallthrough/default, try-catch without binding,
    // comma sequences, invalid syntax errors.
    let v = eval_ok(
        r#"
        let a = 0; a ||= 5;
        let b = 2; b &&= 7;
        let c = null; c ??= 9;
        const hex = 0x1_0;
        const bin = 0b1010_0001;
        const oct = 0o7_7;
        let caughtNoParam = false;
        try { throw "x"; } catch { caughtNoParam = true; }
        let sw = "";
        for (const k of [1, 2, 3]) {
            switch (k) {
                case 1: sw += "a";
                case 2: sw += "b"; break;
                default: sw += "d";
            }
        }
        const optObj = { fn: (x) => ({ y: [x + 1] }) };
        const chained = optObj?.fn?.(4)?.y?.[0];
        const shortNull = null?.a?.b?.();
        const asyncArrow = async (x = 1, ...rest) => x + rest.length;
        const aaRes = await asyncArrow(10, 1, 2, 3);
        const asyncFnExpr = async function named(v) { return v * 2; };
        const afeRes = await asyncFnExpr(6);
        const genExpr = function* () { yield "g1"; yield "g2"; };
        const genVals = [...genExpr()];
        return { a, b, c, hex, bin, oct, caughtNoParam, sw, chained, shortNull: shortNull === undefined, aaRes, afeRes, genVals };
        "#,
    )
    .await;
    assert_eq!(v["a"], json!(5));
    assert_eq!(v["b"], json!(7));
    assert_eq!(v["c"], json!(9));
    assert_eq!(v["hex"], json!(16));
    assert_eq!(v["bin"], json!(161));
    assert_eq!(v["oct"], json!(63));
    assert_eq!(v["caughtNoParam"], json!(true));
    assert_eq!(v["sw"], json!("abbd"));
    assert_eq!(v["chained"], json!(5));
    assert_eq!(v["shortNull"], json!(true));
    assert_eq!(v["aaRes"], json!(13));
    assert_eq!(v["afeRes"], json!(12));
    assert_eq!(v["genVals"], json!(["g1", "g2"]));

    // Syntax error paths in parser
    for bad in [
        "const =",
        "function (a, ) { return }",
        "if (true { }",
        "class { }",
        "switch (x) { case }",
        "try { }",
        "for (let a = 1; a < 2 { }",
        "const [a = ] = [1];",
        "const { a: } = {};",
        "1 ++ 2",
        "async => 1",
        "new (1",
    ] {
        let res = eval_js(bad).await;
        assert!(
            res.script_error.is_some(),
            "expected syntax error for {bad:?}"
        );
    }
}

#[derive(Debug)]
struct FailingBridge;

#[async_trait]
impl HttpBridge for FailingBridge {
    async fn execute(&self, _: HttpBridgeRequest) -> Result<HttpBridgeResponse, SandboxError> {
        tokio::time::sleep(Duration::from_millis(10)).await;
        Err(SandboxError::HttpError("boom".to_string()))
    }
}

#[tokio::test]
async fn final_edge_cases_across_members_values_expressions_and_backtracker() {
    let v = eval_ok(
        r#"
        // 1. Read native/prototype methods as first-class properties (`native_member_methods`)
        const m = new Map([["k", 1]]);
        const s = new Set([1]);
        const wm = new WeakMap();
        const ws = new WeakSet();
        const ab = new ArrayBuffer(4);
        const ta = new Uint8Array(ab);
        const dv = new DataView(ab);
        const nf = Intl.NumberFormat("en-US", { style: "decimal" });
        const dtf = Intl.DateTimeFormat("en-US");
        function* genFn() { yield 1; }
        const gen = genFn();
        const fnRefs = [
            Math.abs, Math.constructor, Math.prototype,
            Object.keys, Array.from, Promise.all, Date.now, (new Date(0)).getTime,
            m.get, s.add, wm.get, ws.add,
            Symbol.for, Symbol.unknownProp, BigInt.asIntN, Reflect.get, Proxy.revocable,
            Intl.NumberFormat, nf.format, dtf.format(),
            ArrayBuffer.isView, ab.slice, Uint8Array.from, ta.slice, dv.getInt8,
            gen.next, String.fromCharCode, Number.isNaN, Number.toString(),
            Object.prototype.noSuchProp, ta.noSuchProp, dv.noSuchProp,
        ];
        // ValueMethod reads on primitive/array/string/bytes/regexp/promise/function/bigint/symbol
        const vmRefs = [
            [1].push, "a".trim, (new TextEncoder().encode("a")).slice,
            /a/.test, Promise.resolve(1).then, (() => {}).bind,
            (1).toFixed, true.toString, (1n).toString, Symbol("x").toString,
            [1].noSuch, "a".noSuch, /a/.noSuch, Promise.resolve(1).noSuch,
            (() => {}).noSuch, (1).noSuch, true.noSuch, (1n).noSuch, Symbol("x").noSuch,
        ];

        // 2. WeakMap keys of every object-identity kind + === identity + Error formatting + console circular/BigInt
        class KClass {}
        const f1 = () => 1;
        const rx = /abc/;
        const pr = Promise.resolve(1);
        const dt = new Date(0);
        const px = new Proxy({ z: 1 }, {});
        const wmKeys = [f1, KClass, rx, pr, dt, m, s, wm, ws, ab, ta, dv, px];
        for (let i = 0; i < wmKeys.length; i++) wm.set(wmKeys[i], i);
        const wmRoundtrip = wmKeys.every((k, i) => wm.get(k) === i);
        const idChecks = [f1 === f1, KClass === KClass, rx === rx, pr === pr];

        const eEmptyName = new Error("only-msg"); eEmptyName.name = "";
        const eEmptyMsg = new Error("");
        const eUndefName = new Error("m"); eUndefName.name = undefined;
        const eUndefMsg = new Error("m"); eUndefMsg.message = undefined;
        const errStrings = [
            String(eEmptyName), String(eEmptyMsg), String(eUndefName), String(eUndefMsg),
            String(pr), String(KClass),
        ];
        const cyc = {}; cyc.self = cyc;
        console.log(cyc, { b: 1n });

        // 3. `in` operator on all object/native types + bitwise/shift/compound assignments
        const arrEx = [10]; arrEx.tag = "ok";
        const inChecks = [
            "tag" in arrEx,
            0 in ta, "length" in ta,
            "Math" in globalThis,
            "name" in KClass, "name" in f1, "length" in f1,
            "a" in rx, "a" in pr, "a" in new TextEncoder().encode("a"),
        ];
        let sh = 16; sh >>= 1; sh >>>= 1; sh <<= 2; sh ^= 3; sh |= 8; sh &= 15; sh **= 2; sh %= 7;
        const ushrVal = -1 >>> 1;
        const strObj = { k: "a" };
        strObj["k"] += "b";
        const strArr = ["x"];
        strArr[0] += "y";
        const frzStr = Object.freeze({ k: "f" });
        const frzAdd = (frzStr.k += "!");
        const assignErrs = [];
        const cConst = 1;
        for (const fn of [
            () => { cConst += 2; },
            () => { null[0] = 1; },
            () => { globalThis.noSuchGlobalFn(); },
        ]) {
            try { fn(); } catch (e) { assignErrs.push(e.name); }
        }

        // 4. Backtracking regex: lazy repeat backtracking, zero-width guard, min>1 capture clearing, sticky /y, past-end lastIndex
        const btLazy = /(?=(a)+?)(a)+?b/.exec("aaab")[0];
        const btZeroGreedy = /(?=(a?)+)(a?)+/.exec("aa")[0];
        const btZeroLazy = /(?=(a?)+?)(a?)+?b/.exec("ab")[0];
        const btMinCap = /(?=(a|b){2})(a|b){2}/.exec("ab");
        const btSticky = /(?=a)a/y;
        btSticky.lastIndex = 1;
        const btStickyHit = btSticky.test("ba");
        btSticky.lastIndex = 99;
        const btStickyOob = btSticky.test("ba");

        // 5. Promise.race([]) pending + sleep race
        const emptyRaceIsPromise = Promise.race([]) instanceof Promise;
        const sleepWin = await Promise.race([sleep(5), sleep(200)]);

        return {
            fnCount: fnRefs.length, vmCount: vmRefs.length,
            wmRoundtrip, idChecks, errStrings, inChecks,
            sh, ushrVal, strObjK: strObj.k, strArr0: strArr[0], frzAdd, assignErrs,
            btLazy, btZeroGreedy, btZeroLazy, btMinCap1: btMinCap[1],
            btStickyHit, btStickyOob, emptyRaceIsPromise, sleepWin: sleepWin === undefined,
            // Return rich values to exercise JsValue::to_json serialization branches
            serialized: {
                ta: new Uint8Array([3, 4]),
                px: new Proxy({ ok: 1 }, {}),
                badDate: new Date(NaN),
                map: new Map(),
                re: /x/,
                prom: Promise.resolve(1),
            },
        };
        "#,
    )
    .await;
    assert_eq!(v["wmRoundtrip"], json!(true));
    assert_eq!(v["idChecks"], json!([true, true, true, true]));
    assert_eq!(v["errStrings"][0], json!("only-msg"));
    assert_eq!(v["errStrings"][1], json!("Error"));
    assert_eq!(v["errStrings"][4], json!("[object Promise]"));
    assert_eq!(v["inChecks"][0], json!(true));
    assert_eq!(v["inChecks"][1], json!(true));
    assert_eq!(v["strObjK"], json!("ab"));
    assert_eq!(v["strArr0"], json!("xy"));
    assert_eq!(v["frzAdd"], json!("f!"));
    assert_eq!(
        v["assignErrs"],
        json!(["TypeError", "TypeError", "TypeError"])
    );
    assert_eq!(v["btLazy"], json!("aaab"));
    assert_eq!(v["btZeroLazy"], json!("ab"));
    assert_eq!(v["btMinCap1"], json!("b"));
    assert_eq!(v["btStickyHit"], json!(true));
    assert_eq!(v["btStickyOob"], json!(false));
    assert_eq!(v["emptyRaceIsPromise"], json!(true));
    assert_eq!(v["sleepWin"], json!(true));
    assert_eq!(v["serialized"]["ta"], json!({ "0": 3, "1": 4 }));
    assert_eq!(v["serialized"]["px"], json!({ "ok": 1 }));
    assert_eq!(v["serialized"]["badDate"], json!(null));

    // Returning a BigInt from script hits to_json BigInt error branch.
    let big_res = eval_js("return 123n;").await;
    assert!(
        big_res
            .script_error
            .as_deref()
            .is_some_and(|e| e.contains("BigInt")),
        "expected BigInt serialization error, got {:?}",
        big_res.script_error
    );

    // Promise.race with failing async HTTP bridge exercises rejected HTTP deferred op path.
    let race_res = SandboxRunner::new()
        .run_code(
            r#"
            // Also cover BigUint::shl_bits (exp2 >= 0), Intl DateTimeFormat short/numeric/midnight variants,
            // async Promise-return/throw/runtime-error, generator throw, computed null call, and Axios errors.
            const bigFixed = (1e18).toFixed(2);
            const midnight = Date.UTC(2025, 0, 1, 0, 5, 9);
            const dtfMore = [
                new Intl.DateTimeFormat("en-US", { month: "short", day: "numeric", year: "numeric" }).format(midnight),
                new Intl.DateTimeFormat("en-US", { month: "numeric", day: "numeric", year: "numeric" }).format(midnight),
                new Intl.DateTimeFormat("en-US", { hour: "numeric", minute: "2-digit", hour12: false }).format(midnight),
                new Intl.DateTimeFormat("en-US", { hour: "2-digit", minute: "2-digit", hour12: true }).format(midnight),
            ];
            const asyncRetP = await (async () => Promise.resolve(99))();
            let asyncThrowMsg = "";
            try { await (async () => { throw new Error("async-throw"); })(); } catch (e) { asyncThrowMsg = e.message; }
            let asyncErrName = "";
            try { await (async () => null.x)(); } catch (e) { asyncErrName = e.name; }
            let genErrMsg = "";
            try { (function* () { throw new Error("gen-throw"); })().next(); } catch (e) { genErrMsg = e.message; }
            let nullIdxCall = "";
            try { null["foo"](); } catch (e) { nullIdxCall = e.name; }
            const objProtoCall = ({ a: 1 }).toString();
            const objProtoIdx = ({ a: 1 })["toString"]();

            const axiosErrs = [];
            const cyc = {}; cyc.self = cyc;
            for (const fn of [
                () => axios.post("https://example.com/c", cyc),
                () => axios.post("https://example.com/b", 1n),
                () => axios.post("https://example.com/u", new TextEncoder().encode("raw")),
                () => axios.post("https://example.com/m", { a: "1" }, { headers: { "Content-Type": "multipart/form-data; boundary=custom" } }),
            ]) {
                try { await fn(); } catch (e) { axiosErrs.push(e.name); }
            }

            let raceErr = "";
            try {
                await Promise.race([
                    axios.get("https://example.com/fail"),
                    sleep(500),
                ]);
            } catch (e) {
                raceErr = e.message;
            }
            return {
                bigFixed, dtfMore, asyncRetP, asyncThrowMsg, asyncErrName, genErrMsg,
                nullIdxCall, objProtoCall, objProtoIdx, axiosErrCount: axiosErrs.length, raceErr,
            };
            "#,
            SandboxOptions {
                script_timeout_ms: 5_000,
                http_bridge: Some(Arc::new(FailingBridge)),
                ..SandboxOptions::default()
            },
        )
        .await;
    assert_eq!(
        race_res.script_error, None,
        "got {:?}",
        race_res.script_error
    );
    let rv = race_res.return_value;
    assert_eq!(rv["bigFixed"], json!("1000000000000000000.00"));
    assert_eq!(rv["asyncRetP"], json!(99));
    assert_eq!(rv["asyncThrowMsg"], json!("async-throw"));
    assert_eq!(rv["asyncErrName"], json!("TypeError"));
    assert_eq!(rv["genErrMsg"], json!("gen-throw"));
    assert_eq!(rv["nullIdxCall"], json!("TypeError"));
    assert_eq!(rv["objProtoCall"], json!("[object Object]"));
    assert_eq!(rv["objProtoIdx"], json!("[object Object]"));
    assert_eq!(rv["axiosErrCount"], json!(4));
    assert!(rv["raceErr"].as_str().unwrap_or("").contains("boom"));

    // Push properties, Date NaN/setter branches, BigUint word-shift, and native unknown-method errors.
    let extra = eval_ok(
        r#"
        // properties.rs: array.length grow/shrink, Object.create(null), Error/Class constructor & prototype chain `in`
        const arrGrow = [1];
        arrGrow.length = 4;
        arrGrow.length = 2;
        const nObj = Object.create(null);
        const errInst = new TypeError("t");
        class PBase { m() { return 1; } }
        class ESub extends Error {}
        const pInst = new PBase();
        const eSub = new ESub("x");
        const protoParent = { inherited: 1 };
        const protoChild = Object.create(protoParent);
        const pxIdx = new Proxy({ a: 7 }, {})["a"];
        const propChecks = [
            arrGrow.length, nObj.missing === undefined,
            errInst.constructor === TypeError, pInst.constructor === PBase, eSub.name,
            "m" in pInst, "inherited" in protoChild, pxIdx,
            (1e20).toFixed(2),
            unescape("%41%u0042"),
        ];

        // date.rs: invalid date stringifiers & NaN setters
        const dNan = new Date(NaN);
        const dNanStrs = [
            dNan.toString(), dNan.toDateString(), dNan.toTimeString(), dNan.toUTCString(),
            dNan.toLocaleString(), dNan.toLocaleDateString(), dNan.toLocaleTimeString(),
            Number.isNaN(dNan.setFullYear(2025)), Number.isNaN(dNan.setMonth(1)),
            Number.isNaN(dNan.setDate(1)), Number.isNaN(dNan.setHours(1)),
            Number.isNaN(dNan.setMinutes(1)), Number.isNaN(dNan.setSeconds(1)),
            Number.isNaN(dNan.setMilliseconds(1)),
        ];
        const dMut = new Date(Date.UTC(2025, 0, 1));
        dMut.setUTCFullYear(2026, 2, 15);
        const dMutBad = [
            Number.isNaN(dMut.setFullYear(NaN)),
            Number.isNaN((new Date(0)).setMonth(NaN)),
            Number.isNaN((new Date(0)).setDate(NaN)),
            Number.isNaN((new Date(0)).setHours(NaN)),
            Number.isNaN((new Date(0)).setMinutes(NaN)),
            Number.isNaN((new Date(0)).setSeconds(NaN)),
            Number.isNaN((new Date(0)).setMilliseconds(NaN)),
        ];

        // Promise.race rejecting via setTimeout
        let raceTimerRej = "";
        try {
            await Promise.race([
                new Promise((_, rej) => setTimeout(() => rej("t-rej"), 5)),
                sleep(200),
            ]);
        } catch (e) { raceTimerRej = String(e); }

        // Unknown method calls across native handles -> TypeError
        const wm = new WeakMap();
        const ws = new WeakSet();
        const ab = new ArrayBuffer(2);
        const nf = new Intl.NumberFormat("en-US");
        function* g() { yield 1; }
        const gen = g();
        let unkCount = 0;
        for (const fn of [
            () => Date.nope(), () => wm.nope(), () => ws.nope(), () => Symbol.nope(),
            () => BigInt.nope(), () => Proxy.nope(), () => ArrayBuffer.nope(),
            () => ab.nope(), () => Uint8Array.nope(), () => Intl.nope(),
            () => nf.nope(), () => gen.nope(), () => Math.nope(),
            () => String.nope(), () => Number.nope(), () => Object.nope(),
            () => Array.nope(), () => Promise.nope(), () => Reflect.nope(),
            () => (new Map()).nope(), () => (new Set()).nope(),
            () => (new Uint8Array(1)).nope(), () => (new DataView(ab)).nope(),
            () => (new TextEncoder().encode("a")).nope(),
        ]) {
            try { fn(); } catch (e) { if (e.name === "TypeError") unkCount++; }
        }

        return { propChecks, dNanStrs, dMutBad, raceTimerRej, unkCount };
        "#,
    )
    .await;
    assert_eq!(extra["propChecks"][0], json!(2));
    assert_eq!(extra["propChecks"][7], json!(7));
    assert_eq!(extra["propChecks"][9], json!("AB"));
    assert_eq!(extra["dNanStrs"][0], json!("Invalid Date"));
    assert_eq!(extra["raceTimerRej"], json!("t-rej"));
    assert_eq!(extra["unkCount"], json!(24));
}
