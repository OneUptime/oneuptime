//! Wave 4 Node/V8 parity regression suite for `ou-sandbox` (#14459 Findings 1-9).

use async_trait::async_trait;
use ou_sandbox::{
    HttpBridge, HttpBridgeRequest, HttpBridgeResponse, SandboxError, SandboxOptions, SandboxResult,
    SandboxRunner,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{Duration, Instant};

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

async fn eval_with_args(code: &str, args: Value) -> SandboxResult {
    SandboxRunner::new()
        .run_code(
            code,
            SandboxOptions {
                args: args.into(),
                script_timeout_ms: 5_000,
                ..SandboxOptions::default()
            },
        )
        .await
}

async fn eval_with_bridge(code: &str, bridge: Arc<dyn HttpBridge>) -> SandboxResult {
    SandboxRunner::new()
        .run_code(
            code,
            SandboxOptions {
                script_timeout_ms: 5_000,
                http_bridge: Some(bridge),
                ..SandboxOptions::default()
            },
        )
        .await
}

async fn assert_js(code: &str, expected: Value) {
    let res = eval_js(code).await;
    assert_eq!(
        res.script_error, None,
        "unexpected error for:\n{code}\n{res:?}"
    );
    assert_eq!(res.return_value, expected, "mismatch for:\n{code}");
}

#[derive(Debug)]
struct CaptureBridge {
    requests: Arc<Mutex<Vec<HttpBridgeRequest>>>,
    delay: Duration,
    body: Value,
}

#[async_trait]
impl HttpBridge for CaptureBridge {
    async fn execute(
        &self,
        request: HttpBridgeRequest,
    ) -> Result<HttpBridgeResponse, SandboxError> {
        self.requests.lock().push(request);
        if !self.delay.is_zero() {
            tokio::time::sleep(self.delay).await;
        }
        Ok(HttpBridgeResponse {
            status: 200,
            status_text: "OK".to_string(),
            headers: vec![("content-type".to_string(), "application/json".to_string())],
            body: serde_json::to_vec(&self.body).unwrap_or_default(),
            body_failure: None,
        })
    }
}

#[tokio::test]
async fn finding1_regexp_lookarounds_backrefs_and_catchable_errors() {
    assert_js(
        r#"
        const posAhead = "foo1 bar2".match(/\w+(?=\d)/g);
        const negAhead = "foo1 bar baz2".match(/[a-z]+(?!\d)\b/g);
        const posBehind = "$100 €200 $30".match(/(?<=\$)\d+/g);
        const negBehind = "foo_bar baz".match(/(?<!foo_)bar|baz/g);
        const backref = /(\w+)-\1/.exec("ok-ok")[0];
        const namedRef = /(?<word>\w+)=\k<word>/.exec("abc=abc")[0];
        const largeQuant = /^a{1,255}$/.test("a".repeat(200));
        const asciiWord = /^\w+$/.test("café");
        const identityEsc = /\<tag\>/.test("<tag>");
        const lineTerm = /^.$/.test("\u2028");
        let syntaxName = null;
        try {
            new RegExp("[unterminated");
        } catch (e) {
            syntaxName = e.name;
        }
        return {
            posAhead,
            negAhead,
            posBehind,
            negBehind,
            backref,
            namedRef,
            largeQuant,
            asciiWord,
            identityEsc,
            lineTerm,
            syntaxName,
        };
        "#,
        json!({
            "posAhead": ["foo", "bar"],
            "negAhead": ["bar"],
            "posBehind": ["100", "30"],
            "negBehind": ["baz"],
            "backref": "ok-ok",
            "namedRef": "abc=abc",
            "largeQuant": true,
            "asciiWord": false,
            "identityEsc": true,
            "lineTerm": false,
            "syntaxName": "SyntaxError",
        }),
    )
    .await;
}

#[tokio::test]
async fn finding2_core_js_semantics_and_json_hooks() {
    assert_js(
        r#"
        // 1. Floating-point toString(radix)
        const binHalf = (0.5).toString(2);
        const randId = Math.random().toString(36).slice(2);

        // 2. toFixed round-half-away-from-zero
        const fixed = [
            (2.5).toFixed(0),
            (-2.5).toFixed(0),
            (1.125).toFixed(2),
            (0.145).toFixed(2),
            Infinity.toFixed(0),
            NaN.toFixed(0),
        ];

        // 3. Live for..of array mutation
        const queue = [1, 2];
        const visited = [];
        for (const x of queue) {
            visited.push(x);
            if (x === 2) queue.push(3);
        }

        // 4. Subclass field overrides parent field
        class Base { x = 1; constructor() { this.y = 10; } }
        class Sub extends Base { x = 2; y = 20; constructor() { super(); } }
        const sub = new Sub();

        // 5. Switch block scoping does not leak to outer variable
        let outer = "before";
        switch (1) {
            case 1:
                let outer = "inside";
                break;
        }

        // 6. const reassignment throws catchable TypeError
        const frozenVar = 42;
        let constErr = null;
        try {
            frozenVar = 99;
        } catch (e) {
            constErr = e.name;
        }

        // 7. Custom valueOf / toString
        const numObj = { valueOf() { return 10; } };
        const strObj = { toString() { return "hello"; } };
        const addNum = numObj + 5;
        const cmpNum = numObj > 5;
        const tplStr = `${strObj}!`;
        const castStr = String(strObj);

        // 8. JSON.stringify replacer, whitelist, toJSON & JSON.parse reviver
        const withToJson = { a: 1, toJSON() { return { wrapped: this.a * 2 }; } };
        const sToJson = JSON.stringify(withToJson);
        const sWhitelist = JSON.stringify({ b: 2, a: 1, c: 3 }, ["c", "a"]);
        const sReplacer = JSON.stringify({ a: 1, secret: "x" }, (k, v) => k === "secret" ? undefined : v);
        const revived = JSON.parse('{"n":5,"drop":1}', (k, v) => k === "drop" ? undefined : (k === "n" ? v * 10 : v));

        // 9. String.prototype.replace string search $ patterns
        const rep = "foo bar".replace("bar", "[$&-$$-`$`-`$'']");
        const repSimple = "hello world".replace("world", "$&!");

        // 10. Custom properties on functions and arrays + global alias
        function tagged() { return 1; }
        tagged.label = "v1";
        const arr = [1, 2];
        arr.meta = "ok";
        const globalMatches = global === globalThis;

        return {
            binHalf,
            randIdLenOk: randId.length > 3,
            fixed,
            visited,
            subX: sub.x,
            subY: sub.y,
            outer,
            constErr,
            addNum,
            cmpNum,
            tplStr,
            castStr,
            sToJson,
            sWhitelist,
            sReplacer,
            revived,
            repSimple,
            repHasDollar: rep.includes("$"),
            fnLabel: tagged.label,
            arrMeta: arr.meta,
            globalMatches,
        };
        "#,
        json!({
            "binHalf": "0.1",
            "randIdLenOk": true,
            "fixed": ["3", "-3", "1.13", "0.14", "Infinity", "NaN"],
            "visited": [1, 2, 3],
            "subX": 2,
            "subY": 20,
            "outer": "before",
            "constErr": "TypeError",
            "addNum": 15,
            "cmpNum": true,
            "tplStr": "hello!",
            "castStr": "hello",
            "sToJson": "{\"wrapped\":2}",
            "sWhitelist": "{\"c\":3,\"a\":1}",
            "sReplacer": "{\"a\":1}",
            "revived": { "n": 50 },
            "repSimple": "hello world!",
            "repHasDollar": true,
            "fnLabel": "v1",
            "arrMeta": "ok",
            "globalMatches": true,
        }),
    )
    .await;

    // Circular return value resolves to undefined without script_error.
    let circ = eval_js("const a = {}; a.self = a; return a;").await;
    assert_eq!(circ.script_error, None);
    assert_eq!(circ.return_value, Value::Null);
}

#[tokio::test]
async fn finding3_axios_auth_params_body_encoding_and_key_order() {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let bridge = Arc::new(CaptureBridge {
        requests: Arc::clone(&requests),
        delay: Duration::ZERO,
        body: json!({ "ok": true }),
    });
    let res = eval_with_bridge(
        r#"
            await axios.post(
                "https://api.example.com/v1/items",
                { z: 1, a: 2, m: 3 },
                {
                    auth: { username: "alice", password: "secret" },
                    params: { ids: [1, 2], filter: { status: "open" } },
                    headers: { "X-Tags": ["alpha", "beta"] },
                }
            );
            await axios.post(
                "https://api.example.com/v1/form",
                { grant_type: "client_credentials", scope: "read write" },
                { headers: { "Content-Type": "application/x-www-form-urlencoded" } }
            );
            await axios.post(
                "https://api.example.com/v1/upload",
                { name: "report", count: 3 },
                { headers: { "Content-Type": "multipart/form-data" } }
            );
            await axios.post(
                "https://api.example.com/v1/primitive",
                42,
                { headers: { "Content-Type": "application/json" } }
            );
            let badHeaderErr = null;
            try {
                await axios.get("https://api.example.com/bad", { headers: { "Bad\r\nHeader": "x" } });
            } catch (e) {
                badHeaderErr = e.message;
            }
            return { badHeaderErr };
        "#,
        bridge,
    )
    .await;
    assert_eq!(res.script_error, None, "{res:?}");
    assert!(
        res.return_value["badHeaderErr"]
            .as_str()
            .is_some_and(|m| m.contains("Invalid")),
        "invalid header must error: {:?}",
        res.return_value
    );

    let reqs = requests.lock();
    assert_eq!(reqs.len(), 4);

    // 1. JSON key order preserved, Basic auth, bracket params, array header, default Accept/UA
    assert_eq!(
        String::from_utf8_lossy(reqs[0].body.as_deref().unwrap_or_default()),
        r#"{"z":1,"a":2,"m":3}"#
    );
    assert_eq!(
        reqs[0].headers.get("authorization").map(String::as_str),
        Some("Basic YWxpY2U6c2VjcmV0")
    );
    assert_eq!(
        reqs[0].headers.get("x-tags").map(String::as_str),
        Some("alpha, beta")
    );
    assert!(reqs[0].headers.contains_key("accept"));
    assert!(reqs[0].headers.contains_key("user-agent"));
    assert!(reqs[0].url.contains("ids%5B%5D=1&ids%5B%5D=2") || reqs[0].url.contains("ids[]=1"));
    assert!(
        reqs[0].url.contains("filter%5Bstatus%5D=open")
            || reqs[0].url.contains("filter[status]=open")
    );

    // 2. Form-urlencoded body
    assert_eq!(
        String::from_utf8_lossy(reqs[1].body.as_deref().unwrap_or_default()),
        "grant_type=client_credentials&scope=read+write"
    );

    // 3. Multipart body with boundary
    let mp_ct = reqs[2]
        .headers
        .get("content-type")
        .cloned()
        .unwrap_or_default();
    assert!(
        mp_ct.contains("multipart/form-data; boundary="),
        "got {mp_ct}"
    );
    let mp_body = String::from_utf8_lossy(reqs[2].body.as_deref().unwrap_or_default());
    assert!(mp_body.contains("name=\"name\""));
    assert!(mp_body.contains("report"));

    // 4. Explicit application/json encodes primitive number
    assert_eq!(
        String::from_utf8_lossy(reqs[3].body.as_deref().unwrap_or_default()),
        "42"
    );
}

#[tokio::test]
async fn finding4_standard_library_builtins() {
    assert_js(
        r#"
        // Map & Set
        const m = new Map([["a", 1], ["b", 2]]);
        m.set("c", 3);
        const s = new Set([1, 2, 2, 3]);
        s.add(4);

        // WeakMap & WeakSet
        const keyObj = {};
        const wm = new WeakMap([[keyObj, "secret"]]);
        const ws = new WeakSet([keyObj]);

        // Symbol & BigInt
        const sym = Symbol("id");
        const symFor = Symbol.for("shared") === Symbol.for("shared");
        const objWithSym = { [sym]: 99, visible: 1 };
        const bi = (10n + 20n) * 2n;

        // ArrayBuffer, TypedArray, DataView, TextEncoder/TextDecoder (Buffer stays undefined as in VMRunner)
        const ab = new ArrayBuffer(8);
        const dv = new DataView(ab);
        dv.setInt32(0, 0x12345678, false);
        const u8 = new Uint8Array(ab);
        const encoded = new TextEncoder().encode("hello");
        const decoded = new TextDecoder().decode(encoded);
        const noGlobalBuffer = typeof Buffer === "undefined";

        // Proxy & Reflect
        const target = { count: 1 };
        const proxy = new Proxy(target, {
            get(t, p) { return p === "double" ? t.count * 2 : Reflect.get(t, p); }
        });

        // Intl
        const usd = new Intl.NumberFormat("en-US", { style: "currency", currency: "USD" }).format(1234.5);
        const fmtDate = new Intl.DateTimeFormat("en-US", { timeZone: "UTC", year: "numeric", month: "2-digit", day: "2-digit" }).format(new Date("2024-01-15T00:00:00Z"));

        // URI, Object, Array, Math, String, Number, Prototype .call, Error cause
        const encUri = encodeURI("https://example.com/a b?x=1");
        const decUri = decodeURI(encUri);
        const sealed = Object.seal({ a: 1 });
        sealed.b = 2;
        delete sealed.a;
        const grouped = Object.groupBy([1, 2, 3, 4], n => n % 2 === 0 ? "even" : "odd");
        const hasOwnCall = Object.prototype.hasOwnProperty.call({ a: 1 }, "a");
        const sliceCall = Array.prototype.slice.call([10, 20, 30], 1);
        const thenType = typeof Promise.resolve(1).then;
        const err = new Error("outer", { cause: "root" });
        const url = new URL("https://oneuptime.com:8443/api/v1?foo=bar");

        return {
            mapSize: m.size,
            mapC: m.get("c"),
            mapKeys: [...m.keys()],
            setSize: s.size,
            wmVal: wm.get(keyObj),
            wsHas: ws.has(keyObj),
            symFor,
            symCount: Object.getOwnPropertySymbols(objWithSym).length,
            symKeys: Object.keys(objWithSym),
            biStr: bi.toString(),
            dvByte0: u8[0],
            decoded,
            noGlobalBuffer,
            proxyDouble: proxy.double,
            usd,
            fmtDate,
            decUri,
            sealedKeys: Object.keys(sealed),
            isSealed: Object.isSealed(sealed),
            groupedEven: grouped.even,
            hasOwnCall,
            sliceCall,
            thenType,
            errCause: err.cause,
            errHasStack: typeof err.stack === "string" && err.stack.includes("outer"),
            hypot: Math.hypot(3, 4),
            cbrt: Math.cbrt(27),
            arrWith: [1, 2, 3].with(1, 99),
            arrSpliced: [1, 2, 3].toSpliced(1, 1, 8, 9),
            urlHost: url.host,
            urlFoo: url.searchParams.get("foo"),
        };
        "#,
        json!({
            "mapSize": 3,
            "mapC": 3,
            "mapKeys": ["a", "b", "c"],
            "setSize": 4,
            "wmVal": "secret",
            "wsHas": true,
            "symFor": true,
            "symCount": 1,
            "symKeys": ["visible"],
            "biStr": "60",
            "dvByte0": 0x12,
            "decoded": "hello",
            "noGlobalBuffer": true,
            "proxyDouble": 2,
            "usd": "$1,234.50",
            "fmtDate": "01/15/2024",
            "decUri": "https://example.com/a b?x=1",
            "sealedKeys": ["a"],
            "isSealed": true,
            "groupedEven": [2, 4],
            "hasOwnCall": true,
            "sliceCall": [20, 30],
            "thenType": "function",
            "errCause": "root",
            "errHasStack": true,
            "hypot": 5,
            "cbrt": 3,
            "arrWith": [1, 99, 3],
            "arrSpliced": [1, 8, 9, 3],
            "urlHost": "oneuptime.com:8443",
            "urlFoo": "bar",
        }),
    )
    .await;
}

#[tokio::test]
async fn finding5_es_syntax_labels_generators_private_fields_and_templates() {
    assert_js(
        r#"
        // Labeled loop break/continue
        let hits = 0;
        outer: for (let i = 0; i < 4; i++) {
            for (let j = 0; j < 4; j++) {
                if (j === 1) continue outer;
                hits++;
                if (i === 2) break outer;
            }
        }

        // Catch destructuring
        let caughtMsg = null;
        try {
            throw new Error("boom");
        } catch ({ message }) {
            caughtMsg = message;
        }

        // Member destructuring swap & computed destructuring
        const arr = [10, 20, 30];
        [arr[0], arr[2]] = [arr[2], arr[0]];
        const dynKey = "target";
        const { [dynKey]: extracted } = { target: "found" };

        // Generators & yield*
        function* subGen() { yield 2; yield 3; }
        function* mainGen() { yield 1; yield* subGen(); yield 4; }
        const genVals = [...mainGen()];

        // for await..of
        const asyncVals = [];
        for await (const v of [Promise.resolve(10), Promise.resolve(20)]) {
            asyncVals.push(v);
        }

        // Private class fields, static blocks, computed methods, new.target
        const methodKey = "compute";
        class Counter {
            #secret = 7;
            static initDone = false;
            static {
                this.initDone = true;
            }
            constructor() {
                this.ctorName = new.target ? new.target.name : null;
            }
            [methodKey](x) {
                return this.#secret + x;
            }
        }
        const c = new Counter();

        // Compound bitwise/power assignments
        let n = 2;
        n **= 3;
        n |= 1;
        n &= 7;
        n ^= 2;
        n <<= 1;

        // Tagged templates, String.raw, regex inside template interpolation, if (...) /re/
        const raw = String.raw`line1\nline2`;
        const clean = `${"it's ok".replace(/'/g, "")}`;
        let ifRe = false;
        if (true) ifRe = /ok/.test(clean);
        const holes = [1, , 3];

        return {
            hits,
            caughtMsg,
            arr,
            extracted,
            genVals,
            asyncVals,
            computed: c.compute(5),
            staticInit: Counter.initDone,
            ctorName: c.ctorName,
            n,
            raw,
            clean,
            ifRe,
            holesLen: holes.length,
        };
        "#,
        json!({
            "hits": 3,
            "caughtMsg": "boom",
            "arr": [30, 20, 10],
            "extracted": "found",
            "genVals": [1, 2, 3, 4],
            "asyncVals": [10, 20],
            "computed": 12,
            "staticInit": true,
            "ctorName": "Counter",
            "n": 6,
            "raw": "line1\\nline2",
            "clean": "its ok",
            "ifRe": true,
            "holesLen": 3,
        }),
    )
    .await;
}

#[tokio::test]
async fn finding6_dates_and_extended_crypto_algorithms() {
    assert_js(
        r#"
        const d = new Date(Date.UTC(2024, 0, 15, 10, 20, 30, 500));
        d.setUTCDate(16);
        d.setUTCHours(14, 30, 0, 0);
        const utcStr = d.toUTCString();
        const sha224 = crypto.createHash("sha224").update("abc").digest("hex");
        const sha512_256 = crypto.createHash("sha512-256").update("abc").digest("hex");
        const sha3_256 = crypto.createHash("sha3-256").update("abc").digest("hex");
        const ripemd160 = crypto.createHash("ripemd160").update("abc").digest("hex");
        const hmacSha3 = crypto.createHmac("sha3-256", "key").update("msg").digest("hex");
        return {
            year: d.getUTCFullYear(),
            month: d.getUTCMonth(),
            date: d.getUTCDate(),
            hours: d.getUTCHours(),
            minutes: d.getUTCMinutes(),
            utcStr,
            sha224,
            sha512_256,
            sha3_256,
            ripemd160,
            hmacSha3Len: hmacSha3.length,
        };
        "#,
        json!({
            "year": 2024,
            "month": 0,
            "date": 16,
            "hours": 14,
            "minutes": 30,
            "utcStr": "Tue, 16 Jan 2024 14:30:00 GMT",
            "sha224": "23097d223405d8228642a477bda255b32aadbce4bda0b3f7e36c9da7",
            "sha512_256": "53048e2681941ef99b2e29b76b4c7dabe4c2d0c634fc6d46e0e2f13107e7af23",
            "sha3_256": "3a985da74fe225b2045c172d6bd390bd855f086e3e9d525b46bfe24511431532",
            "ripemd160": "8eb208f7e05d987a9b044a8e98c6b087f15a0bfc",
            "hmacSha3Len": 64,
        }),
    )
    .await;
}

#[tokio::test]
async fn finding7_concurrent_promise_all_and_promise_race_timeout() {
    // 1. Promise.all runs three requests of a second each side by side: one after the other they take 3 s.
    let bridge_all = Arc::new(CaptureBridge {
        requests: Arc::new(Mutex::new(Vec::new())),
        delay: Duration::from_secs(1),
        body: json!({ "ok": true }),
    });
    // The first script waits until the engine is ready.
    SandboxRunner::new()
        .run_code("return 1;", SandboxOptions::default())
        .await;
    let start = Instant::now();
    let res_all = eval_with_bridge(
        r#"
            const urls = [
                "https://api.example.com/1",
                "https://api.example.com/2",
                "https://api.example.com/3",
            ];
            const res = await Promise.all(urls.map(u => axios.get(u)));
            return res.map(r => r.data.ok);
        "#,
        bridge_all,
    )
    .await;
    let elapsed_all = start.elapsed();
    assert_eq!(res_all.script_error, None, "{res_all:?}");
    assert_eq!(res_all.return_value, json!([true, true, true]));
    assert!(
        elapsed_all < Duration::from_millis(2_500),
        "Promise.all must run axios requests concurrently, took {elapsed_all:?}"
    );

    // 2. Promise.race settles when its timer fires and does not wait for the slow request.
    let bridge_slow = Arc::new(CaptureBridge {
        requests: Arc::new(Mutex::new(Vec::new())),
        delay: Duration::from_secs(10),
        body: json!({ "slow": true }),
    });
    let start_race = Instant::now();
    let res_race = eval_with_bridge(
        r#"
            const winner = await Promise.race([
                axios.get("https://api.example.com/slow"),
                new Promise(resolve => setTimeout(() => resolve("timed-out"), 40)),
            ]);
            return winner;
        "#,
        bridge_slow,
    )
    .await;
    let elapsed_race = start_race.elapsed();
    assert_eq!(res_race.script_error, None, "{res_race:?}");
    assert_eq!(res_race.return_value, json!("timed-out"));
    assert!(
        elapsed_race < Duration::from_secs(5),
        "Promise.race must settle on its timer without waiting for the request, took {elapsed_race:?}"
    );
}

#[tokio::test]
async fn finding9_shipped_workflow_template_scripts_execute_without_error() {
    // Execute representative real scripts extracted from packages/Common/Types/Workflow/Templates.ts
    // (Jira, Zabbix, Datadog, New Relic, Dynamics 365, Slack webhook formatter).
    let zabbix_script = r#"
        const readJson = (raw) => {
            if (raw && typeof raw === "object") return raw;
            if (typeof raw !== "string" || !raw.trim()) return null;
            try { return JSON.parse(raw); } catch { return null; }
        };
        const payload = readJson(args.payload) || {};
        const eventId = String(payload.event_id || "").trim();
        if (!eventId || !/^\d+$/.test(eventId)) return { proceed: false, reason: "missing event_id" };
        const sevMap = { "0": "Info", "1": "Info", "2": "Warning", "3": "Minor", "4": "Major", "5": "Critical" };
        const sevNum = Number(payload.severity || 0);
        const status = String(payload.event_status || "").toUpperCase();
        const whatHappened = status === "RESOLVED" ? "resolved" : (status === "ACKNOWLEDGED" ? "acknowledged" : "opened");
        return {
            proceed: true,
            eventId,
            whatHappened,
            severity: sevMap[String(sevNum)] || "Minor",
            severityNumber: sevNum,
            title: `Zabbix: ${String(payload.event_name || "Problem").replace(/\s+/g, " ").trim()}`,
        };
    "#;
    let res = eval_with_args(
        zabbix_script,
        json!({
            "payload": {
                "event_id": "987654",
                "event_status": "PROBLEM",
                "severity": "4",
                "event_name": "High   CPU on web-01"
            }
        }),
    )
    .await;
    assert_eq!(res.script_error, None, "{res:?}");
    assert_eq!(
        res.return_value,
        json!({
            "proceed": true,
            "eventId": "987654",
            "whatHappened": "opened",
            "severity": "Major",
            "severityNumber": 4,
            "title": "Zabbix: High CPU on web-01"
        })
    );

    // Jira / Dynamics / Datadog / New Relic template helper patterns (regexes, JSON, Dates, Map)
    let jira_and_datadog = r#"
        const ISSUE_KEY = /^[A-Z][A-Z0-9_]*-\d+$/;
        const defuse = (text) => String(text).replace(/(^|\n)([=+@-])/g, "$1'$2");
        const payload = typeof args.payload === "string" ? JSON.parse(args.payload) : (args.payload || {});
        const keyOk = ISSUE_KEY.test(payload.issueKey || "");
        const safe = defuse("=CMD()\n+note\nnormal");
        const ts = new Date("2024-01-15 10:20:30 UTC").toISOString();
        return { keyOk, safe, ts };
    "#;
    let res2 = eval_with_args(
        jira_and_datadog,
        json!({ "payload": r#"{"issueKey":"OPS-42"}"# }),
    )
    .await;
    assert_eq!(res2.script_error, None, "{res2:?}");
    assert_eq!(
        res2.return_value,
        json!({
            "keyOk": true,
            "safe": "'=CMD()\n'+note\nnormal",
            "ts": "2024-01-15T10:20:30.000Z"
        })
    );
}

/// JavaScript's `i` flag without `u` upper-cases characters to compare them, and never matches
/// one outside ASCII to one inside it: `k` is not the Kelvin sign, nor `s` the long s, whichever
/// engine runs the expression (#15601). With the `u` flag it folds case as Unicode does. The
/// answers are V8's.
#[tokio::test]
async fn ignore_case_without_u_matches_letters_as_javascript_does() {
    assert_js(
        r#"
        const kelvin = "K";
        const longS = "ſ";
        return {
            kelvin: /^k$/i.test(kelvin),
            longS: /^s$/i.test(longS),
            upperCase: /^K$/i.test("k") && /^s$/i.test("S"),
            kelvinItself: /^K$/i.test(kelvin),
            kelvinToK: /^K$/i.test("k"),
            hexEscape: /^\x6b$/i.test(kelvin),
            range: /^[a-z]+$/i.test("Kelvin"),
            rangeKelvin: /^[a-z]$/i.test(kelvin),
            rangeLongS: /^[a-z]$/i.test(longS),
            negated: /[^k]/i.test("K"),
            negatedKelvin: /[^k]/i.test(kelvin),
            accented: /^é$/i.test("É"),
            sigma: /^σ$/i.test("ς"),
            sharpS: /^ß$/i.test("ẞ"),
            ohm: /^ω$/i.test("Ω"),
            word: /^\w$/i.test(longS),
            notWord: /^\W$/i.test(longS),
            replaced: "Kelvin kelvin Kelvin".replace(/kelvin/gi, "x"),
            lookahead: /(?=k)k/i.test(kelvin),
            backreference: /(k)\1/i.test("k" + kelvin),
            backreferenceCase: /(k)\1/i.test("kK"),
            multiline: /^s$/im.test("a\n" + longS),
            multilineCase: /^s$/im.test("a\nS"),
            unicodeKelvin: /^k$/iu.test(kelvin),
            unicodeLongS: /^s$/iu.test(longS),
            constructed: new RegExp("^k$", "i").test(kelvin),
        };
        "#,
        json!({
            "kelvin": false,
            "longS": false,
            "upperCase": true,
            "kelvinItself": true,
            "kelvinToK": false,
            "hexEscape": false,
            "range": true,
            "rangeKelvin": false,
            "rangeLongS": false,
            "negated": false,
            "negatedKelvin": true,
            "accented": true,
            "sigma": true,
            "sharpS": false,
            "ohm": false,
            "word": false,
            "notWord": true,
            "replaced": "x x \u{212A}elvin",
            "lookahead": false,
            "backreference": false,
            "backreferenceCase": true,
            "multiline": false,
            "multilineCase": true,
            "unicodeKelvin": true,
            "unicodeLongS": true,
            "constructed": false,
        }),
    )
    .await;
}

/// JavaScript's `\s` matches its WhiteSpace and LineTerminator characters: U+FEFF (ZERO WIDTH
/// NO-BREAK SPACE), and not U+0085 (NEXT LINE), the other way round from Unicode's
/// `White_Space`. `\w`, `\d`, `\s` and their negations match inside a class what they match
/// outside it, and none is one end of a range, whichever engine runs the expression (#15805).
/// The answers are V8's.
#[tokio::test]
async fn class_escapes_match_what_javascript_matches_by_them() {
    assert_js(
        r#"
        const nel = "\u0085", bom = "﻿";
        return {
            space: [/\s/.test(nel), /\s/.test(bom)],
            notSpace: [/\S/.test(nel), /\S/.test(bom)],
            spaceInClass: [/[\s]/.test(nel), /[\s]/.test(bom)],
            negatedSpaceClass: [/[^\s]/.test(nel), /[^\s]/.test(bom)],
            notSpaceInClass: [/[\S]/.test(nel), /[\S]/.test(bom)],
            unicodeSpace: [/\s/u.test(nel), /\s/u.test(bom)],
            backtrackSpace: [
                /(?=\s)\s/.test(nel),
                /(?=\s)\s/.test(bom),
                /(?=[^\S])./.test(bom),
                /(?=[^\S])./.test(nel),
            ],
            split: "a\u0085b﻿c".split(/\s/),
            replaced: "a\u0085b﻿c d".replace(/\s+/g, "_"),
            wordInClass: [/[\W]/.test("a"), /[\W]/.test("-"), /[^\W]/.test("a")],
            digitInClass: [
                /[\D]/.test("5"),
                /[\D]/.test("a"),
                /[\D]/.test("٣"),
                /[^\D]/.test("5"),
            ],
            backtrackInClass: [/(?=[\W])./.test("a"), /(?=[\D])./.test("5")],
            mixed: [
                /[a\S]/.test(" "),
                /[\s\d]/.test(bom),
                /[^\S\n]/.test("\n"),
                /[^\S\n]/.test(" "),
            ],
            rangeAfterEscape: [
                /[\w-]/.test("-"),
                /^[\w-x]+$/.test("a-x"),
                /[\w-x]/.test("`"),
                /[\s-x]/.test("-"),
            ],
            caseless: [/[\W]/i.test("k"), /[^\S]/i.test(bom), /\s/i.test(nel)],
        };
        "#,
        json!({
            "space": [false, true],
            "notSpace": [true, false],
            "spaceInClass": [false, true],
            "negatedSpaceClass": [true, false],
            "notSpaceInClass": [true, false],
            "unicodeSpace": [false, true],
            "backtrackSpace": [false, true, true, false],
            "split": ["a\u{85}b", "c"],
            "replaced": "a\u{85}b_c_d",
            "wordInClass": [false, true, true],
            "digitInClass": [false, true, true, true],
            "backtrackInClass": [false, false],
            "mixed": [false, true, false, true],
            "rangeAfterEscape": [true, true, false, true],
            "caseless": [false, true, false],
        }),
    )
    .await;
}

/// A script tells letters and signs of any language apart by their Unicode property (#17144). The
/// answers are V8's.
#[tokio::test]
async fn a_script_finds_letters_and_signs_of_any_language_by_their_property() {
    assert_js(
        r#"
        const answer = (pattern, flags) => {
            try {
                return String(new RegExp(pattern, flags));
            } catch (error) {
                return `${error.name}: ${error.message}`;
            }
        };
        return {
            words: "Größe, 中文 ٣!".match(/[\p{L}\p{Nd}]+/gu),
            ascii: "naïve café".replace(/\P{ASCII}/gu, "?"),
            parts: "a, b; c – d".split(/\s*\p{P}\s*/u),
            capitals: [..."aÀbΩ𝐀"].filter((c) => /^\p{Lu}$/u.test(c)),
            cyrillic: "Ω и я".replace(/\p{Script=Cyrillic}/gu, "x"),
            sets: "Ab1".match(/\p{L}/gv),
            withoutFlag: ["p{L}".replace(/\p{L}/, "x"), /\p{L}/.test("a")],
            names: [
                answer("\\p{Foo}", "u"),
                answer("[\\p{script=greek}]", "v"),
                answer("\\p{Foo}", ""),
            ],
        };
        "#,
        json!({
            "words": ["Größe", "中文", "٣"],
            "ascii": "na?ve caf?",
            "parts": ["a", "b", "c", "d"],
            "capitals": ["À", "Ω", "𝐀"],
            "cyrillic": "Ω x x",
            "sets": ["A", "b"],
            "withoutFlag": ["x", false],
            "names": [
                "SyntaxError: Invalid regular expression: /\\p{Foo}/u: Invalid property name",
                "SyntaxError: Invalid regular expression: /[\\p{script=greek}]/v: Invalid property name in character class",
                "/\\p{Foo}/",
            ],
        }),
    )
    .await;
}
