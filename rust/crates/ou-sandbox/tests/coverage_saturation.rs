//! Additional JS language/operator/builtin/error saturation tests for `ou-sandbox`.

use ou_sandbox::{SandboxOptions, SandboxRunner};
use serde_json::json;

#[tokio::test]
async fn js_language_operators_escapes_try_catch_and_builtins(
) -> Result<(), Box<dyn std::error::Error>> {
    let runner = SandboxRunner::new();
    let code = r#"
        // Escapes: \n \r \t \\ \' \" \u0041
        const esc = "line1\nline2\r\t\\\'\"\u0041";

        // Object literal with keyword & numeric keys, member & index mutation
        let obj = { default: 1, in: 2, 10: 3, nested: { v: 4 } };
        obj.extra = 5;
        obj["computed"] = 6;
        let arr = [10, 20];
        arr[0] = 11;
        arr[4] = 44;

        // Unary / update / ternary / loose equality / conversions
        let i = 1;
        ++i;
        i++;
        --i;
        i--;
        const tern = i > 0 ? "pos" : "neg";
        const loose1 = (null == undefined);
        const loose2 = (1 == "1");
        const loose3 = (false == 0);
        const strict = (1 === 1 && 1 !== "1");
        const conv = [Number("42"), String(99), Boolean(1), [1, 2, null].join(",")];

        // Arrow functions, named function expr, async function expr, user method call
        const add1 = x => x + 1;
        const mul = function multiply(a, b) { return a * b; };
        const asyncFn = async function compute(v) { return v + 10; };
        const holder = { run: (x) => x * 3 };
        const ran = holder.run(7);

        // Try / catch / finally with thrown object message
        let caughtMsg = "";
        let finRan = false;
        try {
            throw { message: "custom-boom" };
        } catch (e) {
            caughtMsg = e.message || String(e);
        } finally {
            finRan = true;
        }

        // String, Array, Math, Object, JSON helpers
        const s = "  hello world  ".trim().toUpperCase().toLowerCase().replace("world", "rust");
        const parts = s.split(" ");
        const mapped = [1, 2, 3].map(n => n * 2).filter(n => n > 2);
        const reduced = mapped.reduce((acc, v) => acc + v, 0);
        const keys = Object.keys(obj);
        const vals = Object.values({ a: 1, b: 2 });
        const entries = Object.entries({ a: 1 });
        const m = Math.max(1, 5, 2) + Math.min(3, 1) + Math.floor(2.9) + Math.ceil(2.1) + Math.abs(-4);

        // Switch / while / for..of
        let sw = 0;
        switch (2) {
            case 1: sw = 10; break;
            case 2: sw = 20; break;
            default: sw = 30;
        }
        let sum = 0;
        for (const x of [1, 2, 3]) { sum += x; }

        const asyncOut = await asyncFn(5);

        return {
            escLen: esc.length,
            objExtra: obj.extra,
            objComp: obj.computed,
            arrLen: arr.length,
            tern,
            loose1,
            loose2,
            loose3,
            strict,
            conv,
            add1: add1(4),
            mul: mul(3, 4),
            ran,
            caughtMsg,
            finRan,
            parts,
            reduced,
            keysLen: keys.length,
            valsLen: vals.length,
            entriesLen: entries.length,
            m,
            sw,
            sum,
            asyncOut
        };
    "#;

    let res = runner.run_code(code, SandboxOptions::default()).await;
    assert!(
        res.script_error.is_none(),
        "unexpected error: {:?}",
        res.script_error
    );
    assert_eq!(res.return_value["objExtra"], json!(5));
    assert_eq!(res.return_value["objComp"], json!(6));
    assert_eq!(res.return_value["arrLen"], json!(5));
    assert_eq!(res.return_value["tern"], json!("pos"));
    assert_eq!(res.return_value["loose1"], json!(true));
    assert_eq!(res.return_value["loose2"], json!(true));
    assert_eq!(res.return_value["loose3"], json!(true));
    assert_eq!(res.return_value["strict"], json!(true));
    assert_eq!(res.return_value["add1"], json!(5));
    assert_eq!(res.return_value["mul"], json!(12));
    assert_eq!(res.return_value["ran"], json!(21));
    assert_eq!(res.return_value["caughtMsg"], json!("custom-boom"));
    assert_eq!(res.return_value["finRan"], json!(true));
    assert_eq!(res.return_value["reduced"], json!(10));
    assert_eq!(res.return_value["sw"], json!(20));
    assert_eq!(res.return_value["sum"], json!(6));
    assert_eq!(res.return_value["asyncOut"], json!(15));

    // Syntax error / unexpected character / incomplete unicode escape
    assert!(runner
        .run_code("const a = @;", SandboxOptions::default())
        .await
        .script_error
        .is_some());
    assert!(runner
        .run_code(r#"const s = "\u12";"#, SandboxOptions::default())
        .await
        .script_error
        .is_some());
    assert!(runner
        .run_code(
            "throw { message: 'uncaught-err' };",
            SandboxOptions::default()
        )
        .await
        .script_error
        .is_some());

    Ok(())
}
