//! Full ECMAScript & legacy Node `VMRunner` parity tests (#13959):
//! - Ported legacy `VMRunnerIsolation.test.ts` and `VMRunnerHashChunksAndTimers.test.ts` scripts
//! - `this`, classes (`extends`, `super`, `static`, `get`/`set`, fields, `instanceof`)
//! - Regular expressions (literals, `new RegExp`, `test`, `exec`, String regex methods, ReDoS safety)
//! - `Array.prototype.sort`, `Array(n)` / `new Array(n)`, `.fill`, `.splice`, etc.
//! - `new Promise`, `.then`/`.catch`/`.finally`, `Promise.{all,allSettled,race,any}` with timers
//! - Real `Error` instances, ES2015 object key insertion order, UTF-16 string indexing
//! - `var` hoisting/function-scoping, bare `for ([a, b] of x)`, large loops under default fuel

use async_trait::async_trait;
use ou_config::js_json::JsValue;
use ou_sandbox::{
    HttpBridge, HttpBridgeRequest, HttpBridgeResponse, SandboxError, SandboxOptions, SandboxResult,
    SandboxRunner,
};
use serde_json::json;
use std::sync::Arc;

async fn run(code: &str) -> SandboxResult {
    SandboxRunner::new()
        .run_code(code, SandboxOptions::default())
        .await
}

#[derive(Debug)]
struct MockBridge;

#[async_trait]
impl HttpBridge for MockBridge {
    async fn execute(&self, _req: HttpBridgeRequest) -> Result<HttpBridgeResponse, SandboxError> {
        Ok(HttpBridgeResponse {
            status: 200,
            status_text: "OK".to_string(),
            headers: vec![("x-test".to_string(), "copied".to_string())],
            body: br#"{"ok":true}"#.to_vec(),
            body_failure: None,
        })
    }
}

#[tokio::test]
async fn legacy_vmrunner_isolation_scripts_run_unchanged() {
    // 1. No private host globals or isolated-vm Reference methods exposed.
    let res = run(r#"
        const privateNames = [
          '_log', '_captureMetric', '_args', '_axiosRef', '_cryptoRef', '_sleepRef',
          '__oneuptimeHostLogCallback', '__oneuptimeHostMetricCallback',
          '__oneuptimeCopiedArgs', '__oneuptimeHostAxiosCallback',
        ];
        const referenceMethods = [
          'applySync', 'applySyncPromise', 'copy', 'copySync', 'deref',
          'derefInto', 'getSync', 'release', 'setSync',
        ];
        const publicValues = [
          console, console.log, oneuptime, oneuptime.captureMetric,
          args, axios, axios.get, crypto, crypto.randomUUID, setTimeout, sleep,
        ];
        return {
          privateNamesPresent: privateNames.filter(name => name in globalThis),
          valuesWithReferenceMethods: publicValues.map((value, index) => ({
            index,
            methods: referenceMethods.filter(method => {
              try { return typeof value[method] !== 'undefined'; }
              catch (_) { return true; }
            }),
          })).filter(entry => entry.methods.length > 0),
        };
    "#)
    .await;
    assert_eq!(res.script_error, None, "{res:?}");
    assert_eq!(
        res.return_value,
        json!({ "privateNamesPresent": [], "valuesWithReferenceMethods": [] })
    );

    // 2. Public function constructors remain in the sandbox realm.
    let res = run(r#"
        const functions = [
          console.log, oneuptime.captureMetric, axios, axios.get,
          crypto.randomUUID, setTimeout, sleep, http.Agent, https.Agent,
        ];
        return {
          directFunction: Function('return typeof process')(),
          constructors: functions.map(fn =>
            fn.constructor.constructor('return typeof process')()
          ),
        };
    "#)
    .await;
    assert_eq!(res.script_error, None, "{res:?}");
    assert_eq!(
        res.return_value,
        json!({
            "directFunction": "undefined",
            "constructors": vec!["undefined"; 9],
        })
    );

    // 3. Promises returned by async shims stay in the sandbox realm.
    let res = run(r#"
        const sleepPromise = sleep(0);
        const axiosPromise = axios.get('http://127.0.0.1:8080/');
        const promiseRealms = [sleepPromise, axiosPromise].map(promise =>
          promise.constructor.constructor('return typeof process')()
        );
        await sleepPromise;
        try { await axiosPromise; } catch (_) {}
        return promiseRealms;
    "#)
    .await;
    assert_eq!(res.script_error, None, "{res:?}");
    assert_eq!(res.return_value, json!(["undefined", "undefined"]));

    // 4. args deep-copy & prototype check.
    let res = SandboxRunner::new()
        .run_code(
            r#"
                args.nested.value = 'isolate value';
                args.items.push(4);
                return {
                  nestedValue: args.nested.value,
                  itemCount: args.items.length,
                  objectPrototypeIsLocal: Object.getPrototypeOf(args) === Object.prototype,
                  constructorRealm: args.constructor.constructor('return typeof process')(),
                };
            "#,
            SandboxOptions {
                args: json!({ "nested": { "value": "host value" }, "items": [1, 2, 3] }).into(),
                ..SandboxOptions::default()
            },
        )
        .await;
    assert_eq!(res.script_error, None, "{res:?}");
    assert_eq!(
        res.return_value,
        json!({
            "nestedValue": "isolate value",
            "itemCount": 4,
            "objectPrototypeIsLocal": true,
            "constructorRealm": "undefined",
        })
    );

    // 5. Timer behavior with `new Promise(resolve => setTimeout(resolve, 10))`.
    let res = run(r#"
        let cancelledTimerFired = false;
        const cancelledTimer = setTimeout(() => { cancelledTimerFired = true; }, 5);
        clearTimeout(cancelledTimer);

        const startedAt = Date.now();
        await new Promise(resolve => setTimeout(resolve, 10));
        const elapsed = Date.now() - startedAt;

        setTimeout(() => console.log('late timer'), 60000);
        await sleep(5);

        return { cancelledTimerFired, elapsed };
    "#)
    .await;
    assert_eq!(res.script_error, None, "{res:?}");
    assert_eq!(res.return_value["cancelledTimerFired"], json!(false));
    assert!(
        matches!(res.return_value["elapsed"], JsValue::Number(elapsed) if elapsed >= 5.0),
        "{:?}",
        res.return_value
    );
    assert!(!res.log_messages.iter().any(|m| m.contains("late timer")));

    // 6. Fulfilled axios response + unawaited axios promise realm check.
    let res = SandboxRunner::new()
        .run_code(
            r#"
                const response = await axios.get('https://8.8.8.8/health');
                return {
                  status: response.status,
                  header: response.headers['x-test'],
                  data: response.data,
                  promiseRealm: axios.get('https://8.8.8.8/second')
                    .constructor.constructor('return typeof process')(),
                };
            "#,
            SandboxOptions {
                http_bridge: Some(Arc::new(MockBridge)),
                ..SandboxOptions::default()
            },
        )
        .await;
    assert_eq!(res.script_error, None, "{res:?}");
    assert_eq!(
        res.return_value,
        json!({
            "status": 200,
            "header": "copied",
            "data": { "ok": true },
            "promiseRealm": "undefined",
        })
    );

    // 7. Crypto + Agent + RegExp literal test verbatim from VMRunnerIsolation.
    let res = run(r#"
        const httpAgent = new http.Agent({ keepAlive: true });
        const httpsAgent = new https.Agent({ rejectUnauthorized: false });
        return {
          hash: crypto.createHash('sha256').update('oneuptime').digest('hex'),
          uuidLooksValid: /^[0-9a-f-]{36}$/.test(crypto.randomUUID()),
          randomIntInRange: (() => {
            const value = crypto.randomInt(2, 5);
            return value >= 2 && value < 5;
          })(),
          httpAgent,
          httpsAgent,
        };
    "#)
    .await;
    assert_eq!(res.script_error, None, "{res:?}");
    assert_eq!(
        res.return_value,
        json!({
            "hash": "35a18a92a1ae8387b173763364c1497950fa0bfe2589e545c0bf1f4d0f01f94e",
            "uuidLooksValid": true,
            "randomIntInRange": true,
            "httpAgent": { "__agentType": "__http_agent__", "options": { "keepAlive": true } },
            "httpsAgent": { "__agentType": "__https_agent__", "options": { "rejectUnauthorized": false } },
        })
    );
}

#[tokio::test]
async fn legacy_vmrunner_hundred_timers_with_new_promise_and_promise_all() {
    let res = SandboxRunner::new()
        .run_code(
            r#"
                const fired = [];
                const all = [];
                for (let i = 0; i < 99; i++) {
                  all.push(new Promise((resolve) => setTimeout(() => { fired.push(i); resolve(); }, 10)));
                }
                await sleep(10);
                await Promise.all(all);
                return fired.length;
            "#,
            SandboxOptions {
                script_timeout_ms: 15_000,
                ..SandboxOptions::default()
            },
        )
        .await;
    assert_eq!(res.script_error, None, "{res:?}");
    assert_eq!(res.return_value, json!(99));
}

#[tokio::test]
async fn this_classes_inheritance_getters_setters_and_instanceof() {
    let res = run(r#"
        class Animal {
          species = 'unknown';
          static count = 0;

          constructor(name) {
            this.name = name;
            Animal.count += 1;
          }

          speak() {
            return `${this.name} makes a sound`;
          }

          get label() {
            return `[${this.name}]`;
          }

          static create(name) {
            return new Animal(name);
          }
        }

        class Dog extends Animal {
          constructor(name, breed) {
            super(name);
            this.breed = breed;
            this._treats = 0;
          }

          speak() {
            return `${super.speak()} (woof)`;
          }

          get treats() {
            return this._treats;
          }

          set treats(n) {
            this._treats = n * 2;
          }
        }

        class CustomError extends Error {
          constructor(msg, code) {
            super(msg);
            this.name = 'CustomError';
            this.code = code;
          }
        }

        const d = new Dog('Rex', 'Husky');
        d.treats = 3;
        const a = Animal.create('Cat');

        // Lexical `this` in arrow inside method, plus call/apply/bind
        const counter = {
          base: 10,
          addAll(nums) {
            return nums.map(n => this.base + n);
          },
          sum(x, y) {
            return this.base + x + y;
          },
        };
        const boundSum = counter.sum.bind({ base: 100 }, 5);

        const ce = new CustomError('boom', 42);
        const te = new TypeError('bad type');

        return {
          speak: d.speak(),
          label: d.label,
          treats: d.treats,
          count: Animal.count,
          catName: a.name,
          instDog: d instanceof Dog,
          instAnimal: d instanceof Animal,
          instObject: d instanceof Object,
          catIsDog: a instanceof Dog,
          arrowThis: counter.addAll([1, 2]),
          callThis: counter.sum.call({ base: 20 }, 3, 4),
          applyThis: counter.sum.apply({ base: 30 }, [1, 2]),
          bindThis: boundSum(7),
          ceInstCustom: ce instanceof CustomError,
          ceInstErr: ce instanceof Error,
          ceMsg: ce.message,
          ceCode: ce.code,
          teInstType: te instanceof TypeError,
          teInstErr: te instanceof Error,
          teStr: String(te),
          teKeys: Object.keys(te),
        };
    "#)
    .await;

    assert_eq!(res.script_error, None, "{res:?}");
    assert_eq!(
        res.return_value,
        json!({
            "speak": "Rex makes a sound (woof)",
            "label": "[Rex]",
            "treats": 6,
            "count": 2,
            "catName": "Cat",
            "instDog": true,
            "instAnimal": true,
            "instObject": true,
            "catIsDog": false,
            "arrowThis": [11, 12],
            "callThis": 27,
            "applyThis": 33,
            "bindThis": 112,
            "ceInstCustom": true,
            "ceInstErr": true,
            "ceMsg": "boom",
            "ceCode": 42,
            "teInstType": true,
            "teInstErr": true,
            "teStr": "TypeError: bad type",
            "teKeys": [],
        })
    );
}

#[tokio::test]
async fn regular_expressions_and_redos_safety() {
    let res = run(r#"
        const re = /(\w+)=(\d+)/g;
        const text = 'a=1 b=22 c=333';
        const execHits = [];
        let m;
        while ((m = re.exec(text)) !== null) {
          execHits.push([m[0], m[1], m[2], m.index]);
        }

        const named = /(?<year>\d{4})-(?<month>\d{2})/.exec('date: 2026-12');
        const dyn = new RegExp('foo\\d+', 'i');

        // ReDoS adversarial pattern completes in linear time on regex-automata
        const evil = /^(a+)+b$/;
        const evilHit = evil.test('a'.repeat(40) + 'c');

        return {
          execHits,
          namedGroups: named.groups,
          dynTest: dyn.test('FOO99'),
          matchAll: 'x1 y2 z3'.match(/\d+/g),
          searchIdx: 'hello world'.search(/wor/),
          replaceDollar: 'foo 123 bar'.replace(/(\w+)\s(\d+)/, '$2-$1'),
          replaceFn: 'a1 b2'.replace(/([a-z])(\d)/g, (_, ch, d) => ch.toUpperCase() + Number(d) * 10),
          replaceAllRe: 'a-b-c'.replaceAll(/-/g, ':'),
          splitRe: 'a, b;  c'.split(/[,;]\s*/),
          evilHit,
          instRe: dyn instanceof RegExp,
          reStr: String(/abc/gi),
        };
    "#)
    .await;

    assert_eq!(res.script_error, None, "{res:?}");
    assert_eq!(
        res.return_value,
        json!({
            "execHits": [["a=1", "a", "1", 0], ["b=22", "b", "22", 4], ["c=333", "c", "333", 9]],
            "namedGroups": { "year": "2026", "month": "12" },
            "dynTest": true,
            "matchAll": ["1", "2", "3"],
            "searchIdx": 6,
            "replaceDollar": "123-foo bar",
            "replaceFn": "A10 B20",
            "replaceAllRe": "a:b:c",
            "splitRe": ["a", "b", "c"],
            "evilHit": false,
            "instRe": true,
            "reStr": "/abc/gi",
        })
    );
}

#[tokio::test]
async fn array_sort_constructor_promises_utf16_key_order_var_and_bare_destructuring() {
    let res = run(r#"
        // 1. Array(n), new Array(n), Array.prototype.sort (default + numeric + stability)
        const filled = Array(4).fill('x');
        const constructed = new Array(3);
        const defaultSort = [10, 2, undefined, 1, 'a'].sort();
        const nums = [10, 2, 30, 5];
        const alias = nums;
        nums.sort((a, b) => a - b);
        const stable = [{ k: 1, v: 'a' }, { k: 2, v: 'b' }, { k: 1, v: 'c' }];
        stable.sort((x, y) => x.k - y.k);
        let badLenErr = '';
        try { new Array(-1); } catch (e) { badLenErr = e.name + ': ' + e.message; }

        // 2. Promise chaining: then / catch / finally / allSettled / race / any
        const chain = await Promise.resolve(2)
          .then(v => v * 3)
          .then(v => { throw new Error('step-' + v); })
          .catch(e => e.message + '-recovered');
        let finallyRan = false;
        const finVal = await Promise.resolve('ok').finally(() => { finallyRan = true; });
        const settled = await Promise.allSettled([Promise.resolve(1), Promise.reject('no')]);
        const raced = await Promise.race([
          new Promise(r => setTimeout(() => r('slow'), 40)),
          new Promise(r => setTimeout(() => r('fast'), 5)),
        ]);
        const anyVal = await Promise.any([Promise.reject('e1'), Promise.resolve('win')]);

        // 3. UTF-16 string length & indexing
        const emoji = 'a😀b';
        const utf16 = {
          len: emoji.length,
          hi: emoji.charCodeAt(1),
          lo: emoji.charCodeAt(2),
          cp: emoji.codePointAt(1),
          slice: emoji.slice(1, 3),
          idxB: emoji.indexOf('b'),
        };

        // 4. ES2015 object key insertion order
        const ordered = { z: 1, b: 2, 10: 3, a: 4, 2: 5 };
        ordered.z = 99;
        delete ordered.b;
        ordered.b = 77;
        const keyOrder = Object.keys(ordered);
        const jsonOrder = JSON.stringify(ordered);

        // 5. `var` hoisting and function scoping in loops
        const varFns = [];
        for (var i = 0; i < 3; i++) {
          varFns.push(() => i);
        }
        const varAfterLoop = i;
        const varClosures = varFns.map(f => f());

        // 6. Bare destructuring head `for ([a, b] of x)` + defaults
        let x, y;
        const pairs = [];
        for ([x, y = 10] of [[1, 2], [3]]) {
          pairs.push(x + y);
        }

        // 7. Large loop exceeding old 1,000,000-step cap finishes under default fuel limit
        let sum = 0;
        for (let k = 0; k < 250000; k++) {
          sum += 1;
        }

        return {
          filled,
          constructedLen: constructed.length,
          defaultSort,
          numsAlias: alias,
          stableVals: stable.map(s => s.v),
          badLenErr,
          chain,
          finallyRan,
          finVal,
          settled,
          raced,
          anyVal,
          utf16,
          keyOrder,
          jsonOrder,
          varAfterLoop,
          varClosures,
          pairs,
          lastXY: [x, y],
          sum,
        };
    "#)
    .await;

    assert_eq!(res.script_error, None, "{res:?}");
    assert_eq!(
        res.return_value,
        json!({
            "filled": ["x", "x", "x", "x"],
            "constructedLen": 3,
            "defaultSort": [1, 10, 2, "a", null],
            "numsAlias": [2, 5, 10, 30],
            "stableVals": ["a", "c", "b"],
            "badLenErr": "RangeError: Invalid array length",
            "chain": "step-6-recovered",
            "finallyRan": true,
            "finVal": "ok",
            "settled": [
                { "status": "fulfilled", "value": 1 },
                { "status": "rejected", "reason": "no" }
            ],
            "raced": "fast",
            "anyVal": "win",
            "utf16": {
                "len": 4,
                "hi": 0xD83D,
                "lo": 0xDE00,
                "cp": 0x1F600,
                "slice": "😀",
                "idxB": 3
            },
            "keyOrder": ["2", "10", "z", "a", "b"],
            "jsonOrder": "{\"2\":5,\"10\":3,\"z\":99,\"a\":4,\"b\":77}",
            "varAfterLoop": 3,
            "varClosures": [3, 3, 3],
            "pairs": [3, 13],
            "lastXY": [3, 10],
            "sum": 250000,
        })
    );
}
