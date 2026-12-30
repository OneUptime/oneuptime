//! Comprehensive ECMAScript language & method conformance tests covering `String.prototype.*`,
//! `Array.prototype.*`, expressions & BigInt operators, `Proxy` traps, `class` / `super` /
//! constructors, property descriptors/chains, `instanceof`, labeled loops, `for..in`/`for..of`/
//! `for await..of`, and destructuring patterns (#16230).

use ou_sandbox::{SandboxOptions, SandboxResult, SandboxRunner};
use serde_json::{json, Value};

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
async fn string_methods_edge_cases_and_async_custom_iterables() {
    let v = eval_ok(
        r#"
        // Custom [Symbol.iterator] and [Symbol.asyncIterator] (including fallback to sync iterator)
        const syncIterable = {
            [Symbol.iterator]() {
                let i = 0;
                return { next() { return i < 3 ? { value: i++, done: false } : { done: true }; } };
            }
        };
        const asyncIterable = {
            [Symbol.asyncIterator]() {
                let i = 10;
                return { next() { return Promise.resolve(i < 12 ? { value: i++, done: false } : { done: true }); } };
            }
        };
        const syncItems = [...syncIterable];
        const asyncItems = [];
        for await (const x of asyncIterable) asyncItems.push(x);
        const asyncFallback = [];
        for await (const x of syncIterable) asyncFallback.push(x);

        // Object.entries on Proxy & TypedArray
        const pEntries = Object.entries(new Proxy({ a: 1, b: 2 }, {}));
        const taEntries = Object.entries(new Uint8Array([9, 8]));

        // String.prototype methods
        const cmp = ["a".localeCompare("b"), "b".localeCompare("b"), "c".localeCompare("b")];
        const norm = ["abc".normalize(), "abc".normalize("NFD"), "abc".normalize("NFKC"), "abc".normalize("NFKD")];
        let normErr = "";
        try { "abc".normalize("BAD"); } catch (e) { normErr = e.name; }

        const charChecks = [
            "hi".charAt(0), "hi".charAt(-1), "hi".charAt(99),
            Number.isNaN("hi".charCodeAt(-1)),
            "hi".codePointAt(-1) === undefined,
            "hello".at(1), "hello".at(-1), "hello".at(99),
            "ababa".lastIndexOf("ba"),
            "ababa".lastIndexOf("ba", 2),
            "ababa".lastIndexOf("ba", NaN),
            "ababa".lastIndexOf("ba", -5),
            "ababa".lastIndexOf("zz"),
            "hi".padStart(1), "hi".padStart(5), "hi".padStart(5, ""), "hi".padStart(6, "01"),
            "hi".padEnd(5, "."), "hi".padEnd(1),
            "abcdef".substr(2, 3), "abcdef".substr(-2), "abcdef".substr(10, 2),
        ];

        const reArgErrs = [];
        for (const fn of [
            () => "abc".includes(/a/),
            () => "abc".startsWith(/a/),
            () => "abc".endsWith(/a/),
            () => "abc".matchAll(/a/),
            () => "abc".replaceAll(/a/, "x"),
        ]) {
            try { fn(); } catch (e) { reArgErrs.push(e.name); }
        }

        // match / matchAll / search / split / replace / replaceAll edge cases
        const matchChecks = [
            "abc".match(),
            "abc".match("b")[0],
            "abc".match(/z/g),
            "abc".match(/z/),
            "a1b2".matchAll(/\d/g).map(m => m[0]),
            "aba".matchAll("a").length,
            "x".matchAll().length,
            "hello".search(),
            "hello".search("ll"),
            "hello".search(/zz/),
            "a,b,c".split(",", 0),
            "a,b,c".split(/(,)/, 3),
            "ab".split(/(?:)/, 2),
            "a1b2".split(/(\d)|(z)/),
        ];

        const repChecks = [
            "ab".replaceAll("", (m, idx) => `[${idx}]`),
            "a-b-a".replaceAll("a", (m, idx) => `${m}${idx}`),
            "hello".replace("ell", (m, idx) => m.toUpperCase() + idx),
            "hello".replace("zzz", () => "X"),
            "ab".replaceAll("", "$&|"),
            "a-b".replace(/([a-z])/g, (m, g1, idx) => `${g1}${idx}`),
            "a1".replace(/(\d)|(z)/, (m, g1, g2) => `${g1}:${g2}`),
        ];

        return {
            syncItems, asyncItems, asyncFallback, pEntries, taEntries,
            cmp, norm, normErr, charChecks, reArgErrs, matchChecks, repChecks,
        };
        "#,
    )
    .await;
    assert_eq!(v["syncItems"], json!([0, 1, 2]));
    assert_eq!(v["asyncItems"], json!([10, 11]));
    assert_eq!(v["asyncFallback"], json!([0, 1, 2]));
    assert_eq!(v["pEntries"], json!([["a", 1], ["b", 2]]));
    assert_eq!(v["taEntries"], json!([["0", 9], ["1", 8]]));
    assert_eq!(v["cmp"], json!([-1, 0, 1]));
    assert_eq!(v["normErr"], json!("RangeError"));
    assert_eq!(
        v["reArgErrs"],
        json!([
            "TypeError",
            "TypeError",
            "TypeError",
            "TypeError",
            "TypeError"
        ])
    );
    assert_eq!(v["repChecks"][0], json!("[0]a[1]b[2]"));
    assert_eq!(v["repChecks"][1], json!("a0-b-a4"));
    assert_eq!(v["repChecks"][2], json!("hELL1o"));
    assert_eq!(v["repChecks"][3], json!("hello"));
    assert_eq!(v["repChecks"][4], json!("|a|b|"));
}

#[tokio::test]
async fn array_methods_full_edge_cases() {
    let v = eval_ok(
        r#"
        const emptyShift = [].shift();
        const a = [1, 2, 3];
        const shifted = a.shift();
        const unLen = a.unshift({ x: 1 }, [9]);
        const rev = [1, 2, 3].toReversed();
        const spUndef = [1, 2].splice();
        const spArr = [1, 2, 3, 4];
        const spNeg = spArr.splice(-2, undefined, { z: 1 });
        const filled = [1, 2, 3].fill({ k: 1 }, 1, 2);
        const sorted = [3, 1, 2].toSorted((x, y) => x - y);
        let withErr = "";
        try { [1, 2].with(5, 9); } catch (e) { withErr = e.name; }
        const toSpl = [
            [1, 2, 3].toSpliced(),
            [1, 2, 3].toSpliced(-1, 1, 9),
            [1, 2, 3].toSpliced(1),
        ];
        const cw = [1, 2, 3, 4, 5].copyWithin(0, -2);
        const cw2 = [1, 2, 3, 4, 5].copyWithin(-2, 0, 2);
        const atVals = [[10, 20].at(0), [10, 20].at(-1), [10, 20].at(9)];
        const searches = [
            [1, 2, 3, 2].includes(2, 2),
            [1, 2, 3, 2].indexOf(2, 2),
            [].lastIndexOf(1),
            [1, 2, 1].lastIndexOf(1),
            [1, 2, 1].lastIndexOf(1, 1),
            [1, 2, 1].lastIndexOf(1, -2),
            [1, 2, 1].lastIndexOf(1, -99),
        ];
        const iters = [
            Array.from(["a", "b"].entries()),
            Array.from(["a", "b"].keys()),
            Array.from(["a", "b"].values()),
        ];
        const fm = [1, 2].flatMap(x => x * 10);
        const rr = [
            ["a", "b", "c"].reduceRight((acc, x) => acc + x),
            ["a", "b"].reduceRight((acc, x) => acc + x, "0"),
        ];
        let rrErr = "";
        try { [].reduceRight((a, b) => a + b); } catch (e) { rrErr = e.name; }
        const finds = [
            [1, 2, 3, 2].findIndex(x => x === 2),
            [1, 2, 3].findIndex(x => x === 9),
            [1, 2, 3, 2].findLast(x => x % 2 === 0),
            [1, 3].findLast(x => x % 2 === 0) === undefined,
            [1, 2, 3, 2].findLastIndex(x => x === 2),
            [1, 3].findLastIndex(x => x === 2),
        ];

        return {
            emptyShift: emptyShift === undefined, shifted, unLen, rev, spUndef, spNeg,
            filledLen: filled.length, sorted, withErr, toSpl, cw, cw2, atVals,
            searches, iters, fm, rr, rrErr, finds,
        };
        "#,
    )
    .await;
    assert_eq!(v["emptyShift"], json!(true));
    assert_eq!(v["shifted"], json!(1));
    assert_eq!(v["unLen"], json!(4));
    assert_eq!(v["rev"], json!([3, 2, 1]));
    assert_eq!(v["spNeg"], json!([]));
    assert_eq!(v["sorted"], json!([1, 2, 3]));
    assert_eq!(v["withErr"], json!("RangeError"));
    assert_eq!(v["cw"], json!([4, 5, 3, 4, 5]));
    assert_eq!(v["cw2"], json!([1, 2, 3, 1, 2]));
    assert_eq!(v["searches"], json!([true, 3, -1, 2, 0, 0, -1]));
    assert_eq!(v["fm"], json!([10, 20]));
    assert_eq!(v["rr"], json!(["cba", "0ba"]));
    assert_eq!(v["rrErr"], json!("TypeError"));
    assert_eq!(v["finds"], json!([1, -1, 2, true, 3, -1]));
}

#[tokio::test]
async fn expressions_bigint_proxy_traps_primitives_and_tagged_templates() {
    let v = eval_ok(
        r#"
        // Tagged template: standalone function & object method
        function tag(strings, a, b) { return `${strings[0]}[${a}]${strings[1]}[${b}]${strings[2]}`; }
        const tagger = { prefix: "P:", fmt(strings, v) { return this.prefix + strings.join("") + v; } };
        const t1 = tag`x${1}y${2}z`;
        const t2 = tagger.fmt`val=${9}`;

        // Object literal getters/setters & [Symbol.toPrimitive] / toString / valueOf
        const box = { _v: 3, get v() { return this._v; }, set v(x) { this._v = x * 2; } };
        box.v = 5;
        const primObj = { [Symbol.toPrimitive](hint) { return hint === "string" ? "S" : 7; } };
        const badPrim = { [Symbol.toPrimitive]() { return {}; } };
        const fallbackStr = { toString() { return {}; }, valueOf() { return 42; } };
        let badPrimErr = "";
        try { +badPrim; } catch (e) { badPrimErr = e.name; }

        // BigInt unary, update, binary, comparison & errors
        let bi = 10n;
        const biPreInc = ++bi;
        const biPostDec = bi--;
        const biObj = { n: 5n };
        const biMem = ++biObj.n;
        const biArr = [2n];
        const biIdx = biArr[0]++;
        const biOps = [
            (-5n).toString(), (~0n).toString(),
            (10n === 10n), (10n !== 11n), (10n == 10), (10n != 11),
            (5n < 10n), (5n <= 5), (10 > 5n), (10 >= 10n),
            (10n - 3n).toString(), (10n / 3n).toString(), (10n % 3n).toString(),
            (2n ** 5n).toString(), (6n & 3n).toString(), (6n | 1n).toString(),
            (6n ^ 3n).toString(), (1n << 4n).toString(), (16n >> 2n).toString(),
            (biPreInc + biPostDec + biMem + biIdx + biArr[0]).toString(),
        ];
        const biErrs = [];
        for (const fn of [
            () => +1n, () => 1n + 2, () => 1n / 0n, () => 1n % 0n, () => 2n ** -1n, () => 4n >>> 1n,
        ]) {
            try { fn(); } catch (e) { biErrs.push(e.name); }
        }

        // Proxy traps: get, set, has, deleteProperty, apply, construct (both trapped & fallthrough)
        const target = { a: 1, b: 2 };
        const log = [];
        const pTrapped = new Proxy(target, {
            get(t, k) { log.push("get:" + String(k)); return t[k]; },
            set(t, k, val) { log.push("set:" + String(k)); t[k] = val; return true; },
            has(t, k) { log.push("has:" + String(k)); return k in t; },
            deleteProperty(t, k) { log.push("del:" + String(k)); delete t[k]; return true; },
        });
        pTrapped.c = 3;
        const pHas = "c" in pTrapped;
        const pDel1 = delete pTrapped.a;
        const pDel2 = delete pTrapped["b"];
        const pPlain = new Proxy({ x: 1, y: 2 }, {});
        pPlain.z = 3;
        const pPlainHas = "z" in pPlain;
        const pPlainDel1 = delete pPlain.x;
        const pPlainDel2 = delete pPlain["y"];
        const fnProxyTrap = new Proxy(x => x + 1, { apply(t, thisArg, args) { return t(args[0]) * 10; } });
        const fnProxyPlain = new Proxy(x => x + 1, {});
        class Item { constructor(v) { this.v = v; } }
        const ctorProxyTrap = new Proxy(Item, { construct(t, args) { return { v: args[0] * 100 }; } });
        const ctorProxyPlain = new Proxy(Item, {});
        const pMethod = new Proxy({ hi(n) { return n + 5; } }, {});

        // Delete on array index, array extra property, non-member, function prop, class static
        const arr = [10, 20];
        arr.extra = "yes";
        delete arr[0];
        delete arr["extra"];
        const delLit = delete 42;
        function fWithProp() { return 1; }
        fWithProp.custom = () => 77;
        const fCall = fWithProp.custom();
        delete fWithProp.custom;
        arr.fn = () => 88;
        const aCall = arr.fn();
        delete arr.fn;
        class CStat {}
        CStat.s = 9;
        delete CStat.s;

        return {
            t1, t2, boxV: box.v,
            primNum: +primObj, primStr: `${primObj}`, fallbackStr: `${fallbackStr}`, badPrimErr,
            biOps, biErrs, log, pHas, pDel1, pDel2, pPlainHas, pPlainDel1, pPlainDel2,
            proxyCalls: [
                fnProxyTrap(4), fnProxyPlain(4),
                (new ctorProxyTrap(3)).v, (new ctorProxyPlain(3)).v,
                pMethod.hi(2), pMethod.missing?.(),
            ],
            arr0Undef: arr[0] === undefined, delLit, fCall, aCall,
        };
        "#,
    )
    .await;
    assert_eq!(v["t1"], json!("x[1]y[2]z"));
    assert_eq!(v["t2"], json!("P:val=9"));
    assert_eq!(v["boxV"], json!(10));
    assert_eq!(v["primNum"], json!(7));
    assert_eq!(v["primStr"], json!("S"));
    assert_eq!(v["fallbackStr"], json!("42"));
    assert_eq!(v["badPrimErr"], json!("TypeError"));
    assert_eq!(
        v["biErrs"],
        json!([
            "TypeError",
            "TypeError",
            "RangeError",
            "RangeError",
            "RangeError",
            "TypeError"
        ])
    );
    assert_eq!(v["pHas"], json!(true));
    assert_eq!(v["proxyCalls"], json!([50, 5, 300, 3, 7, null]));
    assert_eq!(v["fCall"], json!(77));
    assert_eq!(v["aCall"], json!(88));
}

#[tokio::test]
async fn classes_super_constructors_properties_instanceof_loops_and_destructuring() {
    let v = eval_ok(
        r#"
        // Class inheritance, default constructors, Error subclass with cause, static getters/setters, computed instance fields, super.*
        class Base {
            static _s = 1;
            static get s() { return this._s * 10; }
            static set s(v) { this._s = v; }
            static greet() { return "base"; }
            get label() { return "L:" + this.name; }
            constructor(name) { this.name = name; }
        }
        const dynField = "computed";
        class Child extends Base {
            [dynField] = 42;
            static greetChild() { return super.greet() + "+child"; }
            readSuperLabel() { return super.label; }
        }
        class MyErr extends Error {}
        class NullBase extends null {}
        Base.s = 3;
        const c = new Child("bob");
        const me = new MyErr("oops", { cause: "why" });
        let nullBaseErr = "";
        try { new NullBase(); } catch (e) { nullBaseErr = e.message; }

        // Function constructor (`new Foo()`), returning object vs primitive, class-without-new TypeError
        function Pair(a, b) { this.sum = a + b; }
        function Override() { return { custom: true }; }
        const p1 = new Pair(3, 4);
        const p2 = new Override();
        const ctorErrs = [];
        for (const fn of [
            () => Base("x"),
            () => new Map(123),
            () => new Set(123),
            () => new WeakMap([[123, "bad"]]),
            () => new WeakSet([123]),
            () => new ArrayBuffer(-1),
            () => new DataView("not-ab"),
            () => new DataView(new ArrayBuffer(4), 10),
            () => new DataView(new ArrayBuffer(4), 2, 10),
            () => new Proxy(1, {}),
            () => new Promise(42),
            () => new Promise(() => { throw new Error("exec-throw"); }),
            () => Array(-1),
            () => { const a = []; a.length = -1; },
        ]) {
            try {
                const r = fn();
                if (r && typeof r.catch === "function") r.catch(() => {});
            } catch (e) { ctorErrs.push(e.name); }
        }

        // Constructor calls with Map/Set/WeakMap/WeakSet iterables + RegExp(re, flags) + Date() + Object() + Symbol()
        const kObj = {};
        const wmInit = new WeakMap([[kObj, 1], [kObj, 2]]);
        const wsInit = new WeakSet([kObj, kObj]);
        const reClone = new RegExp(/abc/i, "g");
        const reEmpty = new RegExp(undefined, "m");
        const dateStr = Date();
        const objCoerce = [Object(), Object(5), Symbol().description === undefined];

        // Object.prototype methods (propertyIsEnumerable, isPrototypeOf, toString, valueOf) + computed calls
        const proto1 = { p: 1 };
        const sub1 = Object.create(proto1);
        sub1.own = 2;
        Object.defineProperty(sub1, "hidden", { value: 3, enumerable: false });
        const protoChecks = [
            sub1.propertyIsEnumerable("own"),
            sub1.propertyIsEnumerable("hidden"),
            proto1.isPrototypeOf(sub1),
            proto1.isPrototypeOf(42),
            sub1.valueOf() === sub1,
            sub1["hasOwnProperty"]("own"),
            [() => 123][0](),
            [null][0]?.(),
            ("hi")["toUpperCase"](),
            ("hi").missing?.(),
            ("hi")["missing"]?.(),
        ];

        // Property reads on Bytes, RegExp, Promise, Function, Number, Bool, BigInt, Symbol + globalThis write
        const bytes = new TextEncoder().encode("AB");
        const rx = /a/gimsuy;
        rx.lastIndex = 3;
        rx.lastIndex = -5;
        globalThis.__covGlobal = 99;
        const propReads = [
            bytes.byteLength, bytes.byteOffset, bytes.buffer.byteLength, bytes[0], bytes[99] === undefined,
            rx.source, rx.flags, rx.global, rx.ignoreCase, rx.multiline, rx.dotAll, rx.unicode, rx.sticky, rx.lastIndex,
            rx.constructor === RegExp, Promise.resolve(1).constructor === Promise,
            Pair.name, Pair.length, Pair.constructor === Function, typeof Pair.prototype,
            Base.name, Base.constructor === Function, Child.s,
            (5).constructor === Number, true.constructor === Boolean, (1n).constructor === BigInt,
            Symbol("d").description, Symbol("d").constructor === Symbol,
            globalThis.__covGlobal,
        ];

        // instanceof across every builtin + Proxy + class + Function constructor + non-callable error
        const instChecks = [
            {} instanceof Object,
            [] instanceof Array,
            new Date(0) instanceof Date,
            /a/ instanceof RegExp,
            Promise.resolve(1) instanceof Promise,
            (() => {}) instanceof Function,
            new Map() instanceof Map,
            new Set() instanceof Set,
            new WeakMap() instanceof WeakMap,
            new WeakSet() instanceof WeakSet,
            new ArrayBuffer(1) instanceof ArrayBuffer,
            new Uint8Array(1) instanceof Uint8Array,
            bytes instanceof Uint8Array,
            new DataView(new ArrayBuffer(1)) instanceof DataView,
            me instanceof Error,
            me instanceof MyErr,
            c instanceof Base,
            c instanceof Child,
            p1 instanceof Pair,
            new Proxy(p1, {}) instanceof Pair,
            42 instanceof Object,
        ];
        let instErr = "";
        try { ({}) instanceof 42; } catch (e) { instErr = e.name; }

        // Labeled while / do-while / for-of / block + for-in on TypedArray/String/Object-chain + destructuring
        let wSum = 0;
        outerWhile: while (wSum < 5) {
            wSum++;
            if (wSum === 2) continue outerWhile;
            if (wSum === 4) break outerWhile;
        }
        let dwSum = 0;
        outerDo: do {
            dwSum++;
            if (dwSum === 1) continue outerDo;
            if (dwSum === 3) break outerDo;
        } while (dwSum < 10);
        const foCollected = [];
        outerForOf: for (const x of new Set([1, 2, 3, 4])) {
            if (x === 2) continue outerForOf;
            if (x === 4) break outerForOf;
            foCollected.push(x);
        }
        let blockBroke = false;
        blk: {
            blockBroke = true;
            break blk;
            blockBroke = false;
        }
        const forInTa = [];
        for (const k in new Uint8Array([7, 8])) forInTa.push(k);
        const forInChain = [];
        for (const k in sub1) forInChain.push(k);

        // Destructuring assignment targets (member, index), computed key with default, object rest, array holes + string/bytes rest
        const dst = { a: 0, arr: [0] };
        ({ x: dst.a, ["y"]: dst.arr[0] = 55, ...restObj } = { x: 11, extra: 22 });
        const [firstChar, , ...restChars] = "abcd";
        const [b0, ...bRest] = bytes;
        var { a: hv1, ["b"]: hv2, ...hrest } = { a: 1, b: 2, c: 3 };
        var [ha, , ...harr] = [10, 20, 30];

        return {
            cName: c.name, cComp: c.computed, superGreet: Child.greetChild(),
            superLabel: c.readSuperLabel(), meInfo: [me.name, me.message, me.cause],
            nullBaseErr,
            p1Sum: p1.sum, p2Custom: p2.custom, ctorErrCount: ctorErrs.length,
            wmVal: wmInit.get(kObj), wsHas: wsInit.has(kObj),
            reFlags: [reClone.flags, reEmpty.flags], dateStrLen: dateStr.length > 0, objCoerce,
            protoChecks, propReads, instChecks, instErr,
            loops: [wSum, dwSum, foCollected, blockBroke, forInTa, forInChain],
            destr: [dst.a, dst.arr[0], restObj, firstChar, restChars, b0, bRest, hv1, hv2, hrest, ha, harr],
        };
        "#,
    )
    .await;
    assert_eq!(
        v["nullBaseErr"],
        json!("Super constructor null of NullBase is not a constructor")
    );
    assert_eq!(v["cName"], json!("bob"));
    assert_eq!(v["cComp"], json!(42));
    assert_eq!(v["superGreet"], json!("base+child"));
    assert_eq!(v["superLabel"], json!("L:bob"));
    assert_eq!(v["meInfo"], json!(["Error", "oops", "why"]));
    assert_eq!(v["p1Sum"], json!(7));
    assert_eq!(v["p2Custom"], json!(true));
    assert_eq!(v["ctorErrCount"], json!(13));
    assert_eq!(v["wmVal"], json!(2));
    assert_eq!(v["wsHas"], json!(true));
    assert_eq!(v["instErr"], json!("TypeError"));
    assert_eq!(v["loops"][0], json!(4));
    assert_eq!(v["loops"][1], json!(3));
    assert_eq!(v["loops"][2], json!([1, 3]));
    assert_eq!(v["loops"][3], json!(true));
    assert_eq!(v["loops"][4], json!(["0", "1"]));
    assert_eq!(v["destr"][0], json!(11));
    assert_eq!(v["destr"][1], json!(55));
    assert_eq!(v["destr"][3], json!("a"));
    assert_eq!(v["destr"][4], json!(["c", "d"]));
    assert_eq!(v["destr"][5], json!(65));
    assert_eq!(v["destr"][6], json!([66]));
}
