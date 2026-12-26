//! Comprehensive ECMAScript conformance tests for collections (`Map`, `Set`, `WeakMap`,
//! `WeakSet`), binary views (`ArrayBuffer`, `TypedArray`, `DataView`, `Buffer`), metaprogramming
//! (`Reflect`, `Proxy`, `Symbol`, `BigInt`, `Generator`, `Function.prototype`), Web/Node APIs
//! (`URL`, `URLSearchParams`, `TextEncoder`/`TextDecoder`, `Intl`), `Promise` combinators,
//! `Math`, `Number`, `Date`, `Object`, `JSON`, `encodeURI`/`decodeURI`, `escape`/`unescape`,
//! and Axios body encodings (#16230).

use async_trait::async_trait;
use ou_sandbox::{
    HttpBridge, HttpBridgeRequest, HttpBridgeResponse, SandboxError, SandboxOptions, SandboxResult,
    SandboxRunner,
};
use parking_lot::Mutex;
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

async fn eval_err(code: &str) -> String {
    let res = eval_js(code).await;
    res.script_error
        .unwrap_or_else(|| format!("<no error; return_value={:?}>", res.return_value))
}

#[derive(Debug, Default)]
struct RecordingBridge {
    requests: Mutex<Vec<HttpBridgeRequest>>,
    delay_ms: u64,
    fail_with: Option<String>,
}

#[async_trait]
impl HttpBridge for RecordingBridge {
    async fn execute(
        &self,
        request: HttpBridgeRequest,
    ) -> Result<HttpBridgeResponse, SandboxError> {
        self.requests.lock().push(request.clone());
        if self.delay_ms > 0 {
            tokio::time::sleep(Duration::from_millis(self.delay_ms)).await;
        }
        if let Some(msg) = &self.fail_with {
            return Err(SandboxError::HttpError(msg.clone()));
        }
        Ok(HttpBridgeResponse {
            status: 200,
            status_text: "OK".to_string(),
            headers: vec![("content-type".to_string(), "application/json".to_string())],
            body: br#"{"ok":true}"#.to_vec(),
            body_failure: None,
        })
    }
}

#[tokio::test]
async fn map_set_weakmap_weakset_full_method_surface() {
    let v = eval_ok(
        r#"
        const m = new Map([["a", 1], ["b", 2]]);
        m.set("b", 20).set(NaN, "nan").set(3, "three");
        const gotA = m.get("a");
        const gotB = m.get("b");
        const gotNan = m.get(NaN);
        const gotMissing = m.get("nope");
        const hasNan = m.has(NaN);
        const hasMissing = m.has("nope");
        const keys = Array.from(m.keys());
        const vals = Array.from(m.values());
        const entries = Array.from(m.entries());
        const seen = [];
        m.forEach(function(val, key, self) {
            seen.push([String(key), val, self.size, this.tag]);
        }, { tag: "ctx" });
        const delOk = m.delete("a");
        const delMiss = m.delete("a");
        const sizeAfterDel = m.size;
        m.clear();
        const sizeAfterClear = m.size;

        const s1 = new Set([1, 2, 2, NaN]);
        s1.add(3).add(3);
        const setHas = [s1.has(2), s1.has(NaN), s1.has(9)];
        const setKeys = Array.from(s1.keys());
        const setVals = Array.from(s1.values());
        const setEntries = Array.from(s1.entries());
        const setSeen = [];
        s1.forEach(function(v, v2, self) {
            setSeen.push([String(v), v === v2 || (v !== v && v2 !== v2), self.size, this.t]);
        }, { t: "s" });
        const s2 = new Set([2, 3, 4]);
        const u = Array.from(s1.union(s2)).map(String);
        const inter = Array.from(s1.intersection(s2));
        const diff = Array.from(s1.difference(s2)).map(String);
        const setDel = [s1.delete(1), s1.delete(1)];
        s1.clear();

        const wm = new WeakMap();
        const k1 = {};
        const k2 = [];
        wm.set(k1, "v1").set(k1, "v1b").set(k2, "v2");
        const wmOut = [
            wm.get(k1), wm.get(k2), wm.get({}), wm.get(42),
            wm.has(k1), wm.has({}), wm.has(null),
            wm.delete(k1), wm.delete(k1), wm.delete("prim"),
        ];
        let wmErr = "";
        try { wm.set(123, "bad"); } catch (e) { wmErr = e.message; }

        const ws = new WeakSet();
        ws.add(k1).add(k1).add(k2);
        const wsOut = [
            ws.has(k1), ws.has({}), ws.has(99),
            ws.delete(k1), ws.delete(k1), ws.delete(null),
        ];
        let wsErr = "";
        try { ws.add("bad"); } catch (e) { wsErr = e.message; }

        return {
            gotA, gotB, gotNan, gotMissing, hasNan, hasMissing,
            keysLen: keys.length, valsLen: vals.length, entriesLen: entries.length,
            seenLen: seen.length, delOk, delMiss, sizeAfterDel, sizeAfterClear,
            setHas, setKeysLen: setKeys.length, setValsLen: setVals.length,
            setEntriesLen: setEntries.length, setSeenLen: setSeen.length,
            u, inter, diff, setDel, setClearSize: s1.size,
            wmOut, wmErr, wsOut, wsErr,
        };
        "#,
    )
    .await;
    assert_eq!(v["gotA"], json!(1));
    assert_eq!(v["gotB"], json!(20));
    assert_eq!(v["gotNan"], json!("nan"));
    assert_eq!(v["hasNan"], json!(true));
    assert_eq!(v["hasMissing"], json!(false));
    assert_eq!(v["delOk"], json!(true));
    assert_eq!(v["delMiss"], json!(false));
    assert_eq!(v["sizeAfterDel"], json!(3));
    assert_eq!(v["sizeAfterClear"], json!(0));
    assert_eq!(v["setHas"], json!([true, true, false]));
    assert_eq!(v["inter"], json!([2, 3]));
    assert_eq!(v["setDel"], json!([true, false]));
    assert_eq!(v["setClearSize"], json!(0));
    assert_eq!(v["wmOut"][0], json!("v1b"));
    assert_eq!(v["wmOut"][1], json!("v2"));
    assert_eq!(v["wmOut"][4], json!(true));
    assert_eq!(v["wmOut"][7], json!(true));
    assert_eq!(v["wmOut"][8], json!(false));
    assert!(v["wmErr"].as_str().unwrap_or("").contains("weak map key"));
    assert_eq!(v["wsOut"], json!([true, false, false, true, false, false]));
    assert!(v["wsErr"].as_str().unwrap_or("").contains("weak set"));
}

#[tokio::test]
async fn reflect_proxy_symbol_bigint_and_generators() {
    let v = eval_ok(
        r#"
        const sym1 = Symbol("local");
        const g1 = Symbol.for("shared.key");
        const g2 = Symbol.for("shared.key");
        const obj = { a: 1, [sym1]: 2 };
        Reflect.set(obj, "b", 3);
        const rGet = Reflect.get(obj, "b");
        const rHas = [Reflect.has(obj, "a"), Reflect.has(obj, "z")];
        const rDel = Reflect.deleteProperty(obj, "a");
        const rOwn = Reflect.ownKeys(obj);
        const rArrOwn = Reflect.ownKeys([10, 20]);
        const rApply = Reflect.apply(function(x, y) { return this.base + x + y; }, { base: 10 }, [2, 3]);
        // A Set is no list of arguments: it has no length.
        const rApplySet = Reflect.apply((...given) => given.length, null, new Set([4, 5]));
        class Box { constructor(x) { this.x = x; } }
        const rConstruct = Reflect.construct(Box, [77]).x;
        const rConstructSet = Reflect.construct(Box, new Set([88])).x;
        const proto = { inherited: 9 };
        Reflect.setPrototypeOf(obj, proto);
        const rProto = Reflect.getPrototypeOf(obj) === proto;
        const rDef = Reflect.defineProperty(obj, "c", { value: 42, enumerable: false });
        let defineErr = "";
        try { Reflect.defineProperty(5, "c", { value: 1 }); } catch (e) { defineErr = e.message; }
        const rDesc = Reflect.getOwnPropertyDescriptor(obj, "c");
        const rExt1 = Reflect.isExtensible(obj);
        const rPrev = Reflect.preventExtensions(obj);
        const rExt2 = Reflect.isExtensible(obj);

        let ownKeysErr = "";
        try { Reflect.ownKeys(42); } catch (e) { ownKeysErr = e.message; }
        let keyForErr = "";
        try { Symbol.keyFor("not-a-symbol"); } catch (e) { keyForErr = e.message; }

        const rev = Proxy.revocable({ x: 5 }, { get(t, k) { return t[k] * 2; } });
        const revVal = rev.proxy.x;
        rev.revoke();

        const bigs = [
            BigInt(0n).toString(),
            BigInt(true).toString(),
            BigInt(42).toString(),
            BigInt("").toString(),
            BigInt("0x1f").toString(16),
            BigInt("0b1010").toString(2),
            BigInt("0o77").toString(8),
            BigInt("+123").toString(10),
            BigInt(0).toString(16),
            BigInt.asIntN(8, 255n).toString(),
            BigInt.asIntN(0, 10n).toString(),
            BigInt.asIntN(128, -5n).toString(),
            BigInt.asUintN(8, -1n).toString(),
            BigInt.asUintN(0, 10n).toString(),
            BigInt.asUintN(128, -1n) > 0n,
        ];
        const bigErrs = [];
        for (const fn of [() => BigInt(1.5), () => BigInt("xyz"), () => BigInt("-0xff"), () => BigInt({})]) {
            try { fn(); } catch (e) { bigErrs.push(e.name); }
        }

        function* gen() { yield 1; yield 2; return 99; }
        const g = gen();
        const gSteps = [g.next(), g.next(), g.next(), g.next()];
        const gEarly = gen();
        const gRet = gEarly.return("stopped");
        const gThrow = gen();
        let gThrown = "";
        try { gThrow.throw(new Error("boom")); } catch (e) { gThrown = e.message; }

        return {
            sameGlobal: g1 === g2,
            keyForGlobal: Symbol.keyFor(g1),
            keyForLocal: Symbol.keyFor(sym1),
            rGet, rHas, rDel, rOwnLen: rOwn.length, rArrOwn,
            rApply, rApplySet, rConstruct, rConstructSet: String(rConstructSet), rProto,
            rDef, defineErr, rDescVal: rDesc.value, rDescEnum: rDesc.enumerable,
            rExt1, rPrev, rExt2, ownKeysErr, keyForErr, revVal,
            bigs, bigErrs, gSteps, gRet, gThrown,
        };
        "#,
    )
    .await;
    assert_eq!(v["sameGlobal"], json!(true));
    assert_eq!(v["keyForGlobal"], json!("shared.key"));
    assert_eq!(v["keyForLocal"], json!(null));
    assert_eq!(v["rGet"], json!(3));
    assert_eq!(v["rHas"], json!([true, false]));
    assert_eq!(v["rDel"], json!(true));
    assert_eq!(v["rArrOwn"], json!(["0", "1", "length"]));
    assert_eq!(v["rApply"], json!(15));
    assert_eq!(v["rApplySet"], json!(0));
    assert_eq!(v["rConstruct"], json!(77));
    assert_eq!(v["rConstructSet"], json!("undefined"));
    assert_eq!(v["rProto"], json!(true));
    assert_eq!(v["rDef"], json!(true));
    assert_eq!(
        v["defineErr"],
        json!("Reflect.defineProperty called on non-object")
    );
    assert_eq!(v["rDescVal"], json!(42));
    assert_eq!(v["rDescEnum"], json!(false));
    assert_eq!(v["rExt1"], json!(true));
    assert_eq!(v["rPrev"], json!(true));
    assert_eq!(v["rExt2"], json!(false));
    assert_eq!(v["revVal"], json!(10));
    assert_eq!(
        v["bigs"],
        json!([
            "0", "1", "42", "0", "1f", "1010", "77", "123", "0", "-1", "0", "-5", "255", "0", true
        ])
    );
    assert_eq!(
        v["bigErrs"],
        json!(["RangeError", "SyntaxError", "SyntaxError", "SyntaxError"])
    );
    assert_eq!(v["gSteps"][0]["value"], json!(1));
    assert_eq!(v["gSteps"][2], json!({ "value": 99, "done": true }));
    assert_eq!(v["gSteps"][3]["done"], json!(true));
    assert_eq!(v["gRet"], json!({ "value": "stopped", "done": true }));
    assert_eq!(v["gThrown"], json!("boom"));
}

#[tokio::test]
async fn array_buffer_typed_arrays_dataview_and_buffer_full_surface() {
    let v = eval_ok(
        r#"
        const ab = new ArrayBuffer(16);
        const abSlice = ab.slice(2, 10);
        const te = new TextEncoder();
        const isViewChecks = [
            ArrayBuffer.isView(ab),
            ArrayBuffer.isView(new Uint8Array(ab)),
            ArrayBuffer.isView(new DataView(ab)),
            ArrayBuffer.isView(te.encode("hi")),
            ArrayBuffer.isView([1, 2]),
        ];

        const emptyTa = new Int16Array();
        const sizedTa = new Uint16Array(4);
        const fromBuf = new Uint16Array(ab, 2, 3);
        const fromIter = new Float32Array(new Set([1.5, 2.5, 3.5]));
        const fromStatic = Int32Array.from([1, 2, 3], (x, i) => x * 10 + i);
        const fromStaticPlain = Uint8Array.from([5, 6, 7]);
        const ofStatic = Float64Array.of(1.25, -2.5, 3.75);
        const taProps = [
            Uint16Array.BYTES_PER_ELEMENT,
            fromBuf.length, fromBuf.byteLength, fromBuf.byteOffset,
            fromBuf.BYTES_PER_ELEMENT, fromBuf.buffer.byteLength,
        ];

        const ta = new Int32Array([10, 20, 30, 40]);
        const sliced = Array.from(ta.slice(1, 3));
        const sub = ta.subarray(1, 3);
        sub.set([200, 300], 0);
        const afterSet = Array.from(ta);
        ta.fill(7, 1, 3);
        const afterFill = Array.from(ta);
        const mapped = Array.from(ta.map((x, i) => x + i));
        const filtered = Array.from(ta.filter(x => x > 8));
        const sumInit = ta.reduce((acc, x) => acc + x, 100);
        const sumNoInit = ta.reduce((acc, x) => acc + x);
        const fe = [];
        ta.forEach((x, i) => fe.push(x + i));
        const search = [
            ta.indexOf(7), ta.indexOf(999),
            ta.includes(40), ta.includes(999),
            ta.join("-"), ta.toString(),
            ta.at(0), ta.at(-1), ta.at(99),
        ];

        const taErrs = [];
        for (const fn of [
            () => new Uint16Array(ab, 3),
            () => new Uint16Array(ab, 0, 100),
            () => new Uint8Array(-1),
            () => ta.set([1, 2, 3, 4, 5], 0),
            () => (new Int32Array()).reduce((a, b) => a + b),
        ]) {
            try { fn(); } catch (e) { taErrs.push(e.name); }
        }

        // DataView: all widths, BE + LE, and bounds checks
        const dvBuf = new ArrayBuffer(16);
        const dv = new DataView(dvBuf, 0, 16);
        dv.setInt8(0, -42);
        dv.setUint8(1, 200);
        dv.setInt16(2, -1234, false);
        dv.setUint16(4, 54321, true);
        dv.setInt32(6, -100000, false);
        dv.setUint32(10, 3000000000, true);
        const dvVals1 = [
            dv.byteLength, dv.byteOffset, dv.buffer.byteLength,
            dv.getInt8(0), dv.getUint8(1),
            dv.getInt16(2, false), dv.getUint16(4, true),
            dv.getInt32(6, false), dv.getUint32(10, true),
        ];
        dv.setInt16(2, -55, true);
        dv.setUint16(4, 777, false);
        dv.setInt32(6, 123456, true);
        dv.setUint32(10, 654321, false);
        const dvVals2 = [
            dv.getInt16(2, true), dv.getUint16(4, false),
            dv.getInt32(6, true), dv.getUint32(10, false),
        ];
        dv.setFloat32(0, 1.5, false);
        const f32be = dv.getFloat32(0, false);
        dv.setFloat32(0, -2.5, true);
        const f32le = dv.getFloat32(0, true);
        dv.setFloat64(0, 3.14159, false);
        const f64be = dv.getFloat64(0, false);
        dv.setFloat64(0, -9.87654, true);
        const f64le = dv.getFloat64(0, true);

        const dvBoundsErrs = [];
        for (const fn of [
            () => dv.getInt8(16), () => dv.getUint8(16), () => dv.setInt8(16, 1),
            () => dv.getInt16(15), () => dv.setInt16(15, 1),
            () => dv.getInt32(13), () => dv.setInt32(13, 1),
            () => dv.getFloat64(9), () => dv.setFloat64(9, 1),
        ]) {
            try { fn(); } catch (e) { dvBoundsErrs.push(e.name); }
        }

        // TextEncoder / TextDecoder (all encoding modes & input shapes)
        const encoded = te.encode("héllo");
        const tdUtf8 = new TextDecoder();
        const tdLat = new TextDecoder("latin1");
        const tdAscii = new TextDecoder("ascii");
        const decoded = [
            te.encoding,
            tdUtf8.encoding,
            tdUtf8.decode(encoded),
            tdUtf8.decode(null),
            tdLat.decode(new Uint8Array([0x41, 0xe9])),
            tdAscii.decode(new Uint8Array([0x41, 0xc2])),
            tdUtf8.decode(abSlice).length,
            encoded.toString(),
            typeof encoded.toJSON,
            encoded.slice(0, 3).length,
            encoded.subarray(1, 3).length,
        ];

        return {
            abSliceLen: abSlice.byteLength, isViewChecks,
            emptyLen: emptyTa.length, sizedLen: sizedTa.length,
            fromIterLen: fromIter.length, fromStatic: Array.from(fromStatic),
            ofStatic: Array.from(ofStatic), taProps,
            sliced, afterSet, afterFill, mapped, filtered, sumInit, sumNoInit, fe, search, taErrs,
            dvVals1, dvVals2, f32be, f32le, f64be, f64le, dvBoundsCount: dvBoundsErrs.length,
            decoded,
        };
        "#,
    )
    .await;
    assert_eq!(v["abSliceLen"], json!(8));
    assert_eq!(v["isViewChecks"], json!([false, true, true, true, false]));
    assert_eq!(v["fromStatic"], json!([10, 21, 32]));
    assert_eq!(v["sliced"], json!([20, 30]));
    assert_eq!(v["afterSet"], json!([10, 200, 300, 40]));
    assert_eq!(v["afterFill"], json!([10, 7, 7, 40]));
    assert_eq!(v["sumInit"], json!(164));
    assert_eq!(v["sumNoInit"], json!(64));
    assert_eq!(
        v["taErrs"],
        json!([
            "RangeError",
            "RangeError",
            "RangeError",
            "RangeError",
            "TypeError"
        ])
    );
    assert_eq!(
        v["dvVals1"],
        json!([16, 0, 16, -42, 200, -1234, 54321, -100000, 3000000000i64])
    );
    assert_eq!(v["dvVals2"], json!([-55, 777, 123456, 654321]));
    assert_eq!(v["f32be"], json!(1.5));
    assert_eq!(v["f32le"], json!(-2.5));
    assert_eq!(v["dvBoundsCount"], json!(9));
    assert_eq!(v["decoded"][2], json!("héllo"));
    assert_eq!(v["decoded"][3], json!(""));
    assert_eq!(v["decoded"][4], json!("Aé"));
    // The label "ascii" is windows-1252 in the standard, as in browsers and in Node.
    assert_eq!(v["decoded"][5], json!("AÂ"));
    assert_eq!(v["decoded"][7], json!("104,195,169,108,108,111"));
    assert_eq!(v["decoded"][8], json!("undefined"));
    assert_eq!(v["decoded"][9], json!(3));
    assert_eq!(v["decoded"][10], json!(2));
}

#[tokio::test]
async fn url_search_params_intl_constructors_prototypes_and_tags() {
    let v = eval_ok(
        r#"
        const u1 = new URL("https://user:pass@example.com:8443/a/b?x=1&x=2#frag");
        const u2 = new URL("/rel?k=v", "http://host.local");
        const u3 = new URL("mailto:test@example.com");
        let urlErr1 = "", urlErr2 = "";
        try { new URL("not a url"); } catch (e) { urlErr1 = e.name; }
        try { new URL("/a", "not a base"); } catch (e) { urlErr2 = e.name; }

        const sp1 = new URLSearchParams("?a=1&b=2&a=3");
        sp1.append("c", "hello world");
        sp1.set("a", "9");
        sp1.set("d", "4");
        sp1.delete("b");
        const spObj = new URLSearchParams({ p: "1", q: "2" });
        const spArr = new URLSearchParams([["k1", "v1"], ["k2", "v2"]]);
        const spEmpty = new URLSearchParams();

        // Intl.DateTimeFormat styles, components, timezones, invalid time
        const ts = Date.UTC(2025, 2, 15, 14, 5, 9);
        const dtfStyles = [
            new Intl.DateTimeFormat("en-US", { dateStyle: "full", timeStyle: "full", timeZone: "UTC" }).format(ts),
            new Intl.DateTimeFormat("en-US", { dateStyle: "long", timeStyle: "medium", timeZone: "America/New_York" }).format(ts),
            new Intl.DateTimeFormat("en-US", { dateStyle: "medium", timeStyle: "short", timeZone: "Asia/Kolkata" }).format(ts),
            new Intl.DateTimeFormat("en-US", { dateStyle: "short", timeZone: "+02:30" }).format(ts),
            new Intl.DateTimeFormat("en-US", { timeZone: "-04:00" }).format(ts),
            new Intl.DateTimeFormat("en-US", { timeZone: "America/Chicago" }).format(ts),
            new Intl.DateTimeFormat("en-US", { timeZone: "America/Denver" }).format(ts),
            new Intl.DateTimeFormat("en-US", { timeZone: "America/Los_Angeles" }).format(ts),
            new Intl.DateTimeFormat("en-US", { timeZone: "Europe/Berlin" }).format(ts),
            new Intl.DateTimeFormat("en-US", { timeZone: "Asia/Tokyo" }).format(ts),
            new Intl.DateTimeFormat("en-US", { timeZone: "Australia/Sydney" }).format(ts),
            new Intl.DateTimeFormat("en-US", { timeZone: "Asia/Singapore" }).format(ts),
            new Intl.DateTimeFormat("en-US", {
                weekday: "long", month: "long", day: "2-digit", year: "2-digit",
                hour: "2-digit", minute: "2-digit", second: "2-digit", hour12: true,
            }).format(new Date(ts)),
            new Intl.DateTimeFormat("en-US", {
                weekday: "narrow", month: "narrow", day: "numeric", year: "numeric",
                hour: "numeric", minute: "2-digit", hour12: false,
            }).format(ts),
            new Intl.DateTimeFormat("en-US", {
                weekday: "short", month: "2-digit", day: "2-digit", year: "2-digit",
            }).format(ts),
            new Intl.DateTimeFormat("en-US", {
                hour: "2-digit", minute: "2-digit", hourCycle: "h23",
            }).format(ts),
        ];
        const unknownZones = ["EDT", "Unknown/Zone"].map((timeZone) => {
            try {
                return new Intl.DateTimeFormat("en-US", { timeZone }).format(ts);
            } catch (e) {
                return String(e);
            }
        });
        const dtfResolved = new Intl.DateTimeFormat("en-GB", { timeZone: "Europe/London" }).resolvedOptions();
        let dtfErr = "";
        try { new Intl.DateTimeFormat("en-US").format(NaN); } catch (e) { dtfErr = e.name; }

        // Intl.NumberFormat styles, currencies, grouping, NaN/Inf
        const nfOut = [
            new Intl.NumberFormat("en-US").format(1234567.89),
            new Intl.NumberFormat("en-US", { useGrouping: false }).format(12345.6),
            new Intl.NumberFormat("en-US", { style: "currency", currency: "USD" }).format(42.5),
            new Intl.NumberFormat("en-US", { style: "currency", currency: "EUR" }).format(-12.3),
            new Intl.NumberFormat("en-US", { style: "currency", currency: "GBP" }).format(7),
            new Intl.NumberFormat("en-US", { style: "currency", currency: "JPY" }).format(100),
            new Intl.NumberFormat("en-US", { style: "currency", currency: "INR" }).format(50),
            new Intl.NumberFormat("en-US", { style: "currency", currency: "CHF" }).format(10),
            new Intl.NumberFormat("en-US", { style: "percent", minimumFractionDigits: 1, maximumFractionDigits: 2 }).format(0.125),
            new Intl.NumberFormat("en-US").format(NaN),
            new Intl.NumberFormat("en-US").format(Infinity),
            new Intl.NumberFormat("en-US").format(-Infinity),
        ];
        const nfResolved = new Intl.NumberFormat("en-US", { style: "currency", currency: "USD" }).resolvedOptions();

        // Constructors, prototypes, well-known Symbols, Object.prototype.toString tags
        const tags = [
            Object.prototype.toString.call(undefined),
            Object.prototype.toString.call(null),
            Object.prototype.toString.call(true),
            Object.prototype.toString.call(1),
            Object.prototype.toString.call(1n),
            Object.prototype.toString.call(Symbol("x")),
            Object.prototype.toString.call("s"),
            Object.prototype.toString.call([]),
            Object.prototype.toString.call(new TextEncoder().encode("a")),
            Object.prototype.toString.call(() => {}),
            Object.prototype.toString.call(/a/),
            Object.prototype.toString.call(Promise.resolve(1)),
            Object.prototype.toString.call({ [Symbol.toStringTag]: "Custom" }),
            Object.prototype.toString.call(new Error("e")),
            Object.prototype.toString.call({}),
            Object.prototype.toString.call(new Date(0)),
            Object.prototype.toString.call(new Map()),
            Object.prototype.toString.call(new Set()),
            Object.prototype.toString.call(new WeakMap()),
            Object.prototype.toString.call(new WeakSet()),
            Object.prototype.toString.call(new ArrayBuffer(2)),
            Object.prototype.toString.call(new DataView(new ArrayBuffer(2))),
            Object.prototype.toString.call(new Uint8Array(2)),
            Object.prototype.toString.call(Math),
            Object.prototype.toString.call(JSON),
        ];
        const ctorsOk = (
            (new Date(0)).constructor === Date &&
            (new Map()).constructor === Map &&
            (new Set()).constructor === Set &&
            (new WeakMap()).constructor === WeakMap &&
            (new WeakSet()).constructor === WeakSet &&
            (new ArrayBuffer(1)).constructor === ArrayBuffer &&
            (new Uint8Array(1)).constructor === Uint8Array &&
            (new DataView(new ArrayBuffer(1))).constructor === DataView &&
            Object.constructor === Function &&
            Symbol.asyncIterator !== Symbol.hasInstance &&
            Symbol.toPrimitive !== Symbol.species &&
            Symbol.isConcatSpreadable !== Symbol.match &&
            Symbol.replace !== Symbol.search &&
            Symbol.split !== Symbol.iterator
        );
        const protosOk = Boolean(
            Object.prototype.hasOwnProperty &&
            Array.prototype.map &&
            String.prototype.trim &&
            Function.prototype.bind &&
            Promise.prototype.then &&
            Number.prototype.toFixed &&
            Date.prototype.getTime &&
            RegExp.prototype.test &&
            Map.prototype.get &&
            Set.prototype.add &&
            Boolean.prototype.toString &&
            Symbol.prototype.toString &&
            BigInt.prototype.toString &&
            Error.prototype.toString
        );

        const agg = new AggregateError([new Error("a")], "many", { cause: "root" });
        const errCause = new TypeError("bad", { cause: 404 });

        return {
            u1: {
                origin: u1.origin, host: u1.host, port: u1.port, username: u1.username,
                password: u1.password, pathname: u1.pathname, search: u1.search, hash: u1.hash,
                xAll: u1.searchParams.getAll("x"),
            },
            u2Href: u2.href, u3Origin: u3.origin, urlErr1, urlErr2,
            sp1: {
                a: sp1.get("a"), miss: sp1.get("miss"), hasC: sp1.has("c"), hasB: sp1.has("b"),
                keys: sp1.keys(), vals: sp1.values(), entries: sp1.entries(), str: sp1.toString(),
            },
            spObjStr: spObj.toString(), spArrStr: spArr.toString(), spEmptyStr: spEmpty.toString(),
            dtfStyles, unknownZones, dtfResolved, dtfErr,
            nfOut, nfResolved, tags, ctorsOk, protosOk,
            aggInfo: [agg.name, agg.message, agg.errors.length, agg.cause],
            errCause: [errCause.name, errCause.message, errCause.cause],
        };
        "#,
    )
    .await;
    assert_eq!(v["u1"]["origin"], json!("https://example.com:8443"));
    assert_eq!(v["u1"]["username"], json!("user"));
    assert_eq!(v["u1"]["password"], json!("pass"));
    assert_eq!(v["u1"]["xAll"], json!(["1", "2"]));
    assert_eq!(v["u2Href"], json!("http://host.local/rel?k=v"));
    assert_eq!(v["u3Origin"], json!("null"));
    assert_eq!(v["urlErr1"], json!("TypeError"));
    assert_eq!(v["urlErr2"], json!("TypeError"));
    assert_eq!(v["sp1"]["a"], json!("9"));
    assert_eq!(v["sp1"]["hasC"], json!(true));
    assert_eq!(v["sp1"]["hasB"], json!(false));
    assert_eq!(
        v["dtfStyles"],
        json!([
            "Saturday, March 15, 2025 at 2:05:09 PM Coordinated Universal Time",
            "March 15, 2025 at 10:05:09 AM",
            "Mar 15, 2025, 7:35 PM",
            "3/15/25",
            "3/15/2025",
            "3/15/2025",
            "3/15/2025",
            "3/15/2025",
            "3/15/2025",
            "3/15/2025",
            "3/16/2025",
            "3/15/2025",
            "Saturday, March 15, 25 at 02:05:09 PM",
            "S, M 15, 2025, 14:05",
            "Sat, 03/15/25",
            "14:05",
        ])
    );
    assert_eq!(
        v["unknownZones"],
        json!([
            "RangeError: Invalid time zone specified: EDT",
            "RangeError: Invalid time zone specified: Unknown/Zone",
        ])
    );
    assert_eq!(v["dtfErr"], json!("RangeError"));
    assert_eq!(
        v["dtfResolved"],
        json!({
            "locale": "en-GB",
            "calendar": "gregory",
            "numberingSystem": "latn",
            "timeZone": "Europe/London",
            "year": "numeric",
            "month": "2-digit",
            "day": "2-digit",
        })
    );
    assert_eq!(v["nfOut"][0], json!("1,234,567.89"));
    assert_eq!(v["nfOut"][1], json!("12345.6"));
    assert_eq!(v["nfOut"][2], json!("$42.50"));
    assert_eq!(v["nfOut"][3], json!("-€12.30"));
    assert_eq!(v["nfOut"][8], json!("12.5%"));
    assert_eq!(v["nfOut"][9], json!("NaN"));
    assert_eq!(v["nfOut"][10], json!("∞"));
    assert_eq!(v["nfOut"][11], json!("-∞"));
    assert_eq!(v["ctorsOk"], json!(true));
    assert_eq!(v["protosOk"], json!(true));
    assert_eq!(v["aggInfo"], json!(["AggregateError", "many", 1, "root"]));
    assert_eq!(v["errCause"], json!(["TypeError", "bad", 404]));
}

#[tokio::test]
async fn uri_escape_number_formatting_math_date_object_json_and_bound_methods() {
    let v = eval_ok(
        r#"
        // encodeURI / decodeURI (ASCII, reserved, multi-byte UTF-8, malformed)
        const uri = "https://example.com/a b/café/日本語/😀?q=1&r=2#h";
        const encUri = encodeURI(uri);
        const decUri = decodeURI(encUri);
        const keepReserved = decodeURI("a%2Fb%3Fc%23d%20e");
        const uriErrs = [];
        for (const bad of ["%ZZ", "%E0%A4", "%C0%AF", "%FF", "%E2%28%A1", "%F0%90%28%BC", "%E2%82"]) {
            try { decodeURI(bad); } catch (e) { uriErrs.push(e.name); }
        }

        // Annex B escape / unescape
        const esc = escape("A@*_+-./ !é😀");
        const unesc = unescape(esc + "%ZZ%uZZZZ");

        // Number formatting: toString(radix), toFixed, toExponential, toPrecision
        const numFmt = [
            (0).toString(16),
            (-255).toString(16),
            (1e31).toString(16).length > 10,
            (0.625).toString(2),
            (0.1).toString(16).startsWith("0.1999"),
            (Infinity).toString(16),
            (1e22).toFixed(2),
            (0).toFixed(3),
            (1e-200).toFixed(4),
            (123456789012345).toFixed(2),
            (0.0045).toFixed(3),
            (123.456).toExponential(),
            (123.456).toExponential(2),
            (0.00123).toExponential(1),
            (Infinity).toExponential(2),
            (0).toPrecision(3),
            (123.456).toPrecision(5),
            (0.000000123).toPrecision(2),
            (12345).toPrecision(2),
            (NaN).toPrecision(2),
        ];

        // Math full surface
        const mathOut = [
            Math.PI > 3, Math.E > 2, Math.LN2 > 0, Math.LN10 > 2,
            Math.LOG2E > 1, Math.LOG10E > 0, Math.SQRT1_2 > 0.7, Math.SQRT2 > 1.4,
            Math.cbrt(27), Math.log(1), Math.log2(8), Math.log10(1000), Math.log1p(0),
            Math.exp(0), Math.expm1(0), Math.sin(0), Math.cos(0), Math.tan(0),
            Math.asin(0), Math.acos(1), Math.atan(0), Math.atan2(0, 1),
            Math.sinh(0), Math.cosh(0), Math.tanh(0), Math.asinh(0), Math.acosh(1), Math.atanh(0),
            Math.fround(1.5), Math.imul(2, 3), Math.clz32(1),
            Math.hypot(), Math.hypot(3, 4), Math.hypot(0, 0), Math.hypot(Infinity, NaN),
            Number.isNaN(Math.hypot(1, NaN)),
            Math.sign(5), Math.sign(-5), Math.sign(0), Number.isNaN(Math.sign(NaN)),
            Math.min(3, -0, 0), Math.max(-0, 0, -5), Number.isNaN(Math.min(1, NaN)),
            Number.isNaN(Math.max(1, NaN)),
        ];

        // Number constants + static methods + String static methods
        const numStatic = [
            Number.MAX_SAFE_INTEGER > 0, Number.MIN_SAFE_INTEGER < 0,
            Number.MAX_VALUE > 0, Number.MIN_VALUE > 0, Number.EPSILON > 0,
            Number.POSITIVE_INFINITY === Infinity, Number.NEGATIVE_INFINITY === -Infinity,
            Number.isNaN(Number.NaN), Number.isFinite(1), Number.isInteger(4),
            Number.isSafeInteger(4), Number.parseInt("0x10"), Number.parseFloat("3.5"),
        ];
        const strStatic = [
            String.fromCharCode(65, 66),
            String.fromCodePoint(0x1f600),
            String.raw({ raw: ["a\\n", "b"] }, 1),
        ];
        let cpErr = "";
        try { String.fromCodePoint(-1); } catch (e) { cpErr = e.name; }

        // Date getters/setters/formatters (valid + invalid)
        const d = new Date(Date.UTC(2025, 0, 15, 10, 20, 30, 400));
        const dRead = [
            d.getYear(), d.getDay(), d.getSeconds(), d.getMilliseconds(),
            d.getTimezoneOffset(), d.toJSON(), d.toDateString().length > 0,
            d.toTimeString().length > 0, d.toUTCString().includes("2025"),
            d.toLocaleString().length > 0, d.toLocaleDateString().length > 0,
            d.toLocaleTimeString().length > 0, Date.UTC(), Date.UTC(2025),
        ];
        d.setYear(98);
        const y98 = d.getUTCFullYear();
        d.setYear(2026);
        const y2026 = d.getUTCFullYear();
        d.setMonth(5, 10);
        d.setDate(11);
        d.setHours(12, 13, 14, 15);
        d.setMinutes(25, 26, 27);
        d.setSeconds(35, 36);
        d.setMilliseconds(45);
        d.setTime(0);
        const dBad = new Date(NaN);
        const dBadChecks = [
            dBad.toJSON(),
            Number.isNaN(dBad.getTimezoneOffset()),
            Number.isNaN(dBad.setYear(NaN)),
        ];

        // Object.* inspection & mutation
        const sym = Symbol("k");
        const base = { p: 1, [sym]: 2 };
        Object.defineProperties(base, {
            hidden: { value: 9, enumerable: false },
            acc: { get() { return this.p * 2; }, set(v) { this.p = v; } },
        });
        base.acc = 5;
        const accVal = base.acc;
        const descs = Object.getOwnPropertyDescriptors(base);
        const arrDescLen = Object.getOwnPropertyDescriptor([10, 20], "length");
        const arrDesc0 = Object.getOwnPropertyDescriptor([10, 20], "0");
        const arrDescMiss = Object.getOwnPropertyDescriptor([10], "5");
        const primDesc = Object.getOwnPropertyDescriptor(5, "x");
        const ownNames = [
            Object.getOwnPropertyNames(base).includes("hidden"),
            Object.getOwnPropertyNames([1, 2]),
            Object.getOwnPropertyNames("hi"),
            Object.getOwnPropertyNames(42),
            Object.getOwnPropertySymbols(base).length,
            Object.getOwnPropertySymbols(42).length,
            Object.hasOwn(base, "p"),
            Object.hasOwn([1, 2], "length"),
            Object.hasOwn([1, 2], "0"),
            Object.hasOwn(5, "x"),
            Object.keys(Object.groupBy([1, 2, 3, 4], x => x % 2 === 0 ? "even" : "odd")),
        ];
        const protoNull = Object.create(null);
        const protoObj = Object.create(Object.prototype);
        const protoErr = Object.create(Error.prototype);
        const protoCustom = Object.create({ z: 1 });
        Object.assign(protoObj, null, undefined, { a: 1 });
        const fromEnt = Object.fromEntries([["x", 10], ["y", 20]]);

        // JSON.stringify (replacer fn, whitelist, toJSON, BigInt, circular) & JSON.parse reviver
        const jStr = [
            JSON.stringify({ a: 1, b: 2 }, ["a"]),
            JSON.stringify({ a: 1, b: 2 }, (k, v) => k === "b" ? undefined : v, 2),
            JSON.stringify({ toJSON() { return { ok: 1 }; } }),
            JSON.stringify(undefined, () => undefined),
        ];
        const jRev = JSON.parse('{"a":1,"b":2}', (k, v) => typeof v === "number" ? v * 10 : v);
        const jErrs = [];
        const cyc = {}; cyc.self = cyc;
        for (const fn of [
            () => JSON.stringify(1n),
            () => JSON.stringify(cyc),
            () => JSON.stringify({ toJSON() { return 1n; } }),
        ]) {
            try { fn(); } catch (e) { jErrs.push(e.name); }
        }

        // Function.prototype.{call,apply,bind,toString} on ValueMethod, NativeMethod, BuiltinFn & globalThis
        const boundTrim = String.prototype.trim.bind("  hi  ");
        const vmCall = String.prototype.slice.call("hello", 1, 4);
        const vmApply = String.prototype.slice.apply("hello", [1, 3]);
        const vmApplyIter = String.prototype.slice.apply("hello", new Set([0, 2]));
        const vmStr = String.prototype.trim.toString();
        const nmCall = Math.max.call(null, 3, 9);
        const nmApply = Math.max.apply(null, [3, 9]);
        const nmApplyIter = Math.max.apply(null, new Set([4, 8]));
        const nmBind = Math.max.bind(null)(2, 7);
        const nmStr = Math.max.toString();
        const bfCall = Number.call(null, "42");
        const bfApply = Number.apply(null, ["43"]);
        const bfApplyNull = Number.apply(null, null);
        const bfBind = Number.bind(null)("44");
        const gtParse = globalThis.parseInt("15", 10);

        return {
            decMatches: decUri === uri, keepReserved, uriErrCount: uriErrs.length,
            unescOk: unesc.startsWith("A@*_+-./ !é😀"),
            numFmt, mathOut, numStatic, strStatic, cpErr,
            dRead, y98, y2026, dZero: d.getTime(), dBadChecks,
            accVal, hasDescs: Boolean(descs.hidden && descs.acc),
            arrDescLen: arrDescLen.value, arrDesc0: arrDesc0.value,
            arrDescMiss: arrDescMiss === undefined, primDesc: primDesc === undefined,
            ownNames, protoChecks: [
                Object.getPrototypeOf(protoNull),
                Object.getPrototypeOf(protoCustom).z,
                protoErr instanceof Error,
            ],
            fromEnt, jStr, jRev, jErrs,
            boundCalls: [
                boundTrim(), vmCall, vmApply, vmApplyIter, vmStr.includes("native code"),
                nmCall, nmApply, nmApplyIter, nmBind, nmStr.includes("native code"),
                bfCall, bfApply, bfApplyNull, bfBind, gtParse,
            ],
        };
        "#,
    )
    .await;
    assert_eq!(v["decMatches"], json!(true));
    assert_eq!(v["keepReserved"], json!("a%2Fb%3Fc%23d e"));
    assert_eq!(v["uriErrCount"], json!(7));
    assert_eq!(v["unescOk"], json!(true));
    assert_eq!(v["numFmt"][0], json!("0"));
    assert_eq!(v["numFmt"][1], json!("-ff"));
    assert_eq!(v["numFmt"][2], json!(true));
    assert_eq!(v["numFmt"][3], json!("0.101"));
    assert_eq!(v["numFmt"][12], json!("1.23e+2"));
    assert_eq!(v["numFmt"][13], json!("1.2e-3"));
    assert_eq!(v["numFmt"][16], json!("123.46"));
    assert_eq!(v["mathOut"][8], json!(3));
    assert_eq!(v["mathOut"][32], json!(5));
    assert_eq!(v["cpErr"], json!("RangeError"));
    assert_eq!(v["y98"], json!(1998));
    assert_eq!(v["y2026"], json!(2026));
    assert_eq!(v["dZero"], json!(0));
    assert_eq!(v["accVal"], json!(10));
    assert_eq!(v["jRev"], json!({ "a": 10, "b": 20 }));
    assert_eq!(v["jErrs"], json!(["TypeError", "TypeError", "TypeError"]));
    assert_eq!(
        v["boundCalls"],
        // A Set is no list of arguments: `slice` gets none, and `Math.max` of none is -Infinity.
        json!(["hi", "ell", "el", "hello", true, 9, 9, null, 7, true, 42, 43, 0, 44, 15])
    );
}

#[tokio::test]
async fn promise_combinators_race_with_timers_and_http_and_axios_body_modes() {
    let bridge = Arc::new(RecordingBridge::default());
    let res = SandboxRunner::new()
        .run_code(
            r#"
            const pResolved = await Promise.resolve(Promise.resolve(7));
            const pAll = await Promise.all([1, Promise.resolve(2)]);
            let allNonIter = "";
            try { await Promise.all(123); } catch (e) { allNonIter = e.name; }
            let allRej = "";
            try { await Promise.all([Promise.resolve(1), Promise.reject(new Error("fail"))]); }
            catch (e) { allRej = e.message; }

            const settled = await Promise.allSettled([
                Promise.resolve("ok"),
                Promise.reject("nope"),
            ]);
            const anyOk = await Promise.any([Promise.reject("e1"), Promise.resolve("win")]);
            let anyAgg = 0;
            try { await Promise.any([Promise.reject("e1"), Promise.reject("e2")]); }
            catch (e) { anyAgg = e.errors.length; }

            // Promise.race: non-promise, already fulfilled, already rejected, sleep race, HTTP race
            const rImm = await Promise.race([42, Promise.resolve(1)]);
            const rFul = await Promise.race([Promise.resolve("fast")]);
            let rRej = "";
            try { await Promise.race([Promise.reject("bad")]); } catch (e) { rRej = String(e); }
            const rSleep = await Promise.race([
                new Promise(res => setTimeout(() => res("timer"), 10)),
                new Promise(res => setTimeout(() => res("slow"), 200)),
            ]);
            const rHttp = await Promise.race([
                axios.post("https://example.com/json", "hello", { headers: { "Content-Type": "application/json" } }),
                new Promise(res => setTimeout(() => res("timeout"), 1000)),
            ]);

            // Axios body encoding variants: null+json, form-urlencoded (nested/array/null), multipart (Buffer + string)
            await axios({ method: "post", url: "https://example.com/null", data: null, headers: { "Content-Type": "application/json" } });
            await axios.post("https://example.com/form", { a: "1", b: null, arr: [1, 2], nested: { k: "v" } }, {
                headers: { "Content-Type": "application/x-www-form-urlencoded" },
            });
            await axios.post("https://example.com/multi", { field: "val", bin: new TextEncoder().encode("XYZ") }, {
                headers: { "Content-Type": "multipart/form-data" },
            });
            await axios.post("https://example.com/bool", true, { headers: { "Content-Type": "application/json" } });
            await axios.post("https://example.com/empty", "");

            return {
                pResolved, pAll, allNonIter, allRej, settled, anyOk, anyAgg,
                rImm, rFul, rRej, rSleep, rHttpStatus: rHttp.status,
            };
            "#,
            SandboxOptions {
                script_timeout_ms: 5_000,
                http_bridge: Some(bridge.clone()),
                ..SandboxOptions::default()
            },
        )
        .await;
    assert_eq!(
        res.script_error, None,
        "unexpected error: {:?}",
        res.script_error
    );
    let v = res.return_value;
    assert_eq!(v["pResolved"], json!(7));
    assert_eq!(v["pAll"], json!([1, 2]));
    assert_eq!(v["allNonIter"], json!("TypeError"));
    assert_eq!(v["allRej"], json!("fail"));
    assert_eq!(v["settled"][0]["status"], json!("fulfilled"));
    assert_eq!(v["settled"][1]["status"], json!("rejected"));
    assert_eq!(v["anyOk"], json!("win"));
    assert_eq!(v["anyAgg"], json!(2));
    assert_eq!(v["rImm"], json!(42));
    assert_eq!(v["rFul"], json!("fast"));
    assert_eq!(v["rRej"], json!("bad"));
    assert_eq!(v["rSleep"], json!("timer"));
    assert_eq!(v["rHttpStatus"], json!(200));

    {
        let reqs = bridge.requests.lock();
        assert_eq!(reqs.len(), 6);
        assert_eq!(reqs[0].body.as_deref(), Some(br#""hello""#.as_slice()));
        assert_eq!(reqs[1].body.as_deref(), Some(b"null".as_slice()));
        let form_body = String::from_utf8_lossy(reqs[2].body.as_deref().unwrap_or_default());
        assert!(form_body.contains("a=1") && form_body.contains("nested%5Bk%5D=v"));
        let multi_body = String::from_utf8_lossy(reqs[3].body.as_deref().unwrap_or_default());
        assert!(multi_body.contains("form-data; name=\"field\"") && multi_body.contains("XYZ"));
        assert_eq!(reqs[4].body.as_deref(), Some(b"true".as_slice()));
        assert_eq!(reqs[5].body, None);
    }

    // Also test non-callable source_text formatting & rejected HTTP race.
    let err_msg = eval_err("const a = { x: 1 }; (1 + 2, [1, , ...[2]], true ? 1 : 2, 1n)();").await;
    assert!(err_msg.contains("is not a function"), "got {err_msg}");
    let err_msg2 = eval_err("({ a: 1 }).missing();").await;
    assert!(err_msg2.contains("is not a function"), "got {err_msg2}");
    let err_msg3 = eval_err("const x = 1; (x != 2)();").await;
    assert!(err_msg3.contains("is not a function"), "got {err_msg3}");
    let err_msg4 = eval_err("(-3)();").await;
    assert!(err_msg4.contains("is not a function"), "got {err_msg4}");
}
