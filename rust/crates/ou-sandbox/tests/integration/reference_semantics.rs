//! Reference semantics for objects and arrays (#14165): an object or array
//! reached through two names stays one value, while strings keep copy-on-write.

use ou_sandbox::{SandboxOptions, SandboxResult, SandboxRunner};
use serde_json::json;

async fn run(code: &str) -> SandboxResult {
    SandboxRunner::new()
        .run_code(code, SandboxOptions::default())
        .await
}

#[tokio::test]
async fn issue_14165_all_five_scripts_match_node() {
    let cases = [
        (
            "const o = { list: [] }; const l = o.list; l.push(1); const items = [{ n: 1 }]; const first = items[0]; first.n = 2; return [o.list.length, items[0].n];",
            json!([1, 2]),
        ),
        (
            "const a = [1]; const b = a; a.push(2); return [a.length, b.length];",
            json!([2, 2]),
        ),
        (
            "let a = [1]; const n = a.push((() => { a = 'x'; return 2; })()); return [n, a];",
            json!([2, "x"]),
        ),
        (
            "const o = { list: [1] }; const n = o.list.push((() => { o.list = []; return 2; })()); return [n, o.list];",
            json!([2, []]),
        ),
        (
            "const o = { list: [1] }; const n = o.list?.push(2); const m = o?.list.push(3); return [n, m, o.list];",
            json!([2, 3, [1, 2, 3]]),
        ),
    ];

    for (code, expected) in cases {
        let res = run(code).await;
        assert_eq!(res.script_error, None, "{code}");
        assert_eq!(res.return_value, expected, "{code}");
    }
}

#[tokio::test]
async fn identity_and_aliasing_across_mutations_and_cycles() {
    let res = run(r#"
        const a = [3, 1, 2];
        const alias = a;
        const sorted = a.sort();
        const sameArr = (a === alias) && (sorted === a) && (a !== [1, 2, 3]);

        const obj = { count: 1 };
        const refObj = obj;
        Object.assign(refObj, { extra: true });
        obj.count += 4;
        const sameObj = (obj === refObj) && (obj !== { count: 5, extra: true });

        // Strings stay immutable value types.
        let s1 = "hello";
        const s2 = s1;
        s1 += " world";

        // Circular object/array references are caught by JSON.stringify without hanging or leaking.
        const cycArr = [];
        cycArr.push(cycArr);
        let arrJsonErr = "";
        try { JSON.stringify(cycArr); } catch (e) { arrJsonErr = e.name + ": " + e.message; }

        const cycObj = { a: 1 };
        cycObj.self = cycObj;
        let objJsonErr = "";
        try { JSON.stringify(cycObj); } catch (e) { objJsonErr = e.name + ": " + e.message; }

        return {
            sameArr,
            alias,
            sameObj,
            obj,
            s1,
            s2,
            arrJsonErr,
            objJsonErr,
            cycSelf: cycObj.self === cycObj,
            cycElem: cycArr[0] === cycArr,
        };
    "#)
    .await;

    assert_eq!(res.script_error, None, "{res:?}");
    assert_eq!(
        res.return_value,
        json!({
            "sameArr": true,
            "alias": [1, 2, 3],
            "sameObj": true,
            "obj": { "count": 5, "extra": true },
            "s1": "hello world",
            "s2": "hello",
            "arrJsonErr": "TypeError: Converting circular structure to JSON\n    --> starting at object with constructor 'Array'\n    --- index 0 closes the circle",
            "objJsonErr": "TypeError: Converting circular structure to JSON\n    --> starting at object with constructor 'Object'\n    --- property 'self' closes the circle",
            "cycSelf": true,
            "cycElem": true,
        })
    );

    // Returning a cyclic structure to host JSON resolves to `undefined` with no script
    // error, matching Node's `VMRunner.serializeReturnValue` (`#14459` Finding 2).
    let cyclic_return = run("const o = {}; o.self = o; return o;").await;
    assert_eq!(cyclic_return.script_error, None);
    assert!(!cyclic_return.has_return_value);
}

/// Reading the values of an object can lead back to it: it may hold itself, or an object that
/// inherits from it.
#[tokio::test]
async fn a_built_in_reads_an_object_that_holds_itself() {
    let cases = [
        (
            "const o = { n: 1 }; o.o = o; return new URLSearchParams(o).toString();",
            json!("n=1&o=%5Bobject+Object%5D"),
        ),
        (
            "const o = { n: 1 }; o.heir = Object.create(o); return new URLSearchParams(o).toString();",
            json!("n=1&heir=%5Bobject+Object%5D"),
        ),
        (
            "const o = { timeZone: 'UTC' }; o.o = o; return new Intl.DateTimeFormat('en-US', o).format(new Date(0));",
            json!("1/1/1970"),
        ),
        (
            "const o = {}; o.value = o; return Object.defineProperties({}, o).value === o;",
            json!(true),
        ),
        (
            "const o = {}; o.value = o; return Object.defineProperties(o, o) === o;",
            json!(true),
        ),
    ];
    for (code, expected) in cases {
        let result = run(code).await;
        assert_eq!(result.script_error, None, "{code}");
        assert_eq!(result.return_value, expected, "{code}");
    }
}
