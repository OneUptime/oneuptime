//! The memory limit counts what a script holds: every value that is alive,
//! what copies of a value share counted once, and nothing that has been
//! dropped.

use ou_config::js_json::JsValue;
use ou_sandbox::js::regexp::JsRegExp;
use ou_sandbox::{SandboxOptions, SandboxResult, SandboxRunner};
use serde_json::json;
use std::sync::Arc;

/// With all the time it needs in an unoptimized build on a busy machine: it is the memory that ends it.
async fn run(code: &str) -> SandboxResult {
    SandboxRunner::new()
        .run_code(
            code,
            SandboxOptions {
                script_timeout_ms: 120_000,
                ..SandboxOptions::default()
            },
        )
        .await
}

fn ran_out_of_memory(result: &SandboxResult) -> bool {
    result
        .script_error
        .as_deref()
        .is_some_and(|error| error.starts_with("Script memory limit exceeded ("))
}

const FOUR_MIB: usize = 4 * 1024 * 1024;

/// Runs `code` with four megabytes of memory.
async fn run_in_little_memory(code: &str) -> SandboxResult {
    SandboxRunner::new()
        .run_code(
            code,
            SandboxOptions {
                script_timeout_ms: 30_000,
                memory_limit_bytes: FOUR_MIB,
                ..SandboxOptions::default()
            },
        )
        .await
}

#[tokio::test]
async fn an_expression_counts_as_long_as_the_script_holds_it() {
    let another = r"new RegExp(`item ${i} of ([a-z]{2,40}) at [0-9]{2}:[0-9]{2}`)";
    let held = run_in_little_memory(&format!(
        "const held = []; for (let i = 0; i < 5000; i++) held.push({another}); return held.length;"
    ))
    .await;
    assert!(ran_out_of_memory(&held), "{held:?}");

    // Let go of one after the other, they are never more than one.
    let dropped = run_in_little_memory(&format!(
        "let found = 0;
         for (let i = 0; i < 600; i++) if ({another}.test('item 7 of pears at 12:30')) found++;
         return found;"
    ))
    .await;
    assert_eq!(dropped.script_error, None);
    assert_eq!(dropped.return_value, json!(1));

    // One that many values share is held once.
    let shared = run_in_little_memory(
        r"const held = [];
          for (let i = 0; i < 5000; i++) held.push(/item ([a-z]{2,40}) at [0-9]{2}:[0-9]{2}/);
          return held.length;",
    )
    .await;
    assert_eq!(shared.script_error, None);
    assert_eq!(shared.return_value, json!(5000));
}

/// Each part of a pattern is written once for `regex-automata`, and none of one with more parts
/// than fit into an automaton.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn compiling_a_long_expression_takes_little_more_than_is_counted_for_it(
) -> std::io::Result<()> {
    let compile = |part: &str, count: usize| {
        format!("return new RegExp({part:?}.repeat({count})).source.length;")
    };
    run(&compile("a.", 10)).await;
    let before = ou_testkit::most_memory_kb()?;
    for part in [".", r"\d", r"\S", "[^]", "a?", "|", "(a)", r"[^\w-]"] {
        for length in [40_000, 80_000, 200_000] {
            let compiled = run(&compile(part, length / part.len())).await;
            assert_eq!(compiled.script_error, None, "{part}");
        }
    }
    // With what the allocator keeps for the thread of each script. It used to be over 500 MB.
    let took = ou_testkit::most_memory_kb()? - before;
    assert!(took < 200_000, "{took} kB");
    Ok(())
}

/// The matches of a global expression are used one after the other: all of them at once would be
/// many times as large as the text.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn replacing_every_match_of_a_text_takes_little_more_than_the_text() -> std::io::Result<()> {
    let replace = |count: usize| {
        format!(
            "const text = 'ab,'.repeat({count}).replace(/(a)(b),/g, '$2$1;');
             return [text.length, text.slice(0, 6)];"
        )
    };
    run(&replace(10)).await;
    let before = ou_testkit::most_memory_kb()?;
    let replaced = run(&replace(200_000)).await;
    let took = ou_testkit::most_memory_kb()? - before;
    assert_eq!(replaced.script_error, None);
    assert_eq!(replaced.return_value, json!([600_000, "ba;ba;"]));
    assert!(took < 20_000, "{took} kB");
    Ok(())
}

#[tokio::test]
async fn copies_of_a_value_share_what_it_holds() {
    // V8 holds a string once, however many variables and slots refer to it,
    // and so does the interpreter: twenty copies of 4 MiB are 4 MiB, where
    // each copy used to be a string of its own (#14098).
    let copies = run(&format!(
        "const s = 'x'.repeat(4 * 1024 * 1024); const copies = [{}]; return copies.length;",
        vec!["s"; 20].join(", ")
    ))
    .await;
    assert_eq!(copies.script_error, None);
    assert_eq!(copies.return_value, json!(20));
    assert!(
        copies.peak_memory_bytes < 2 * FOUR_MIB,
        "{}",
        copies.peak_memory_bytes
    );

    // A closure keeps the scope it was made in, and the copy bound there.
    let closures = run("const s = 'x'.repeat(4 * 1024 * 1024); const keep = [];
         for (let i = 0; i < 20; i++) { const copy = s; keep.push(() => copy.length); }
         return keep.length;")
    .await;
    assert_eq!(closures.script_error, None);
    assert_eq!(closures.return_value, json!(20));
    assert!(
        closures.peak_memory_bytes < 2 * FOUR_MIB,
        "{}",
        closures.peak_memory_bytes
    );
}

/// The guides to monitors and runbooks say 128 MB, which is what Node's isolate had.
#[tokio::test]
async fn a_script_may_hold_as_much_as_the_guides_say() {
    let hold = |mib: usize| {
        format!(
            "const held = [];
             for (let i = 0; i < {mib}; i++) {{ held.push('x'.repeat(1024 * 1024)); }}
             return held.length;"
        )
    };
    let fits = run(&hold(100)).await;
    assert_eq!(fits.script_error, None);
    assert_eq!(fits.return_value, json!(100));
    let too_much = run(&hold(130)).await;
    assert!(ran_out_of_memory(&too_much), "{:?}", too_much.script_error);
}

#[tokio::test]
async fn each_character_iterated_is_a_string_of_its_own() {
    // Iterating a string makes a string of each character, each in a slot
    // and a holder of its own: 4 Mi of them are past the limit. V8, which
    // keeps one string for each such character, takes this loop.
    let characters = run(
        "const s = 'x'.repeat(4 * 1024 * 1024); let n = 0; for (const c of s) { n++; } return n;",
    )
    .await;
    assert!(
        ran_out_of_memory(&characters),
        "{:?}",
        characters.script_error
    );
}

#[tokio::test]
async fn memory_a_script_lets_go_of_is_free_again() {
    // Each `+=` drops the shorter string it replaces. Counting every string
    // ever made, the limit used to be reached at about 11,500 characters.
    let built =
        run("let s = ''; for (let i = 0; i < 20000; i++) { s += 'x'; } return s.length;").await;
    assert_eq!(built.script_error, None);
    assert_eq!(built.return_value, json!(20000));

    // Fifty calls each copy 8 MiB into the callee's scope, one at a time.
    let calls = run(
        "const big = 'x'.repeat(8 * 1024 * 1024); function size(v) { return v.length; }
         let total = 0; for (let i = 0; i < 50; i++) { total += size(big); } return total;",
    )
    .await;
    assert_eq!(calls.script_error, None);
    assert_eq!(calls.return_value, json!(50 * 8 * 1024 * 1024));

    // A value that is no longer bound anywhere no longer counts.
    let replaced = run(
        "let big = ''; for (let i = 0; i < 40; i++) { big = 'x'.repeat(4 * 1024 * 1024) + i; }
         return big.length;",
    )
    .await;
    assert_eq!(replaced.script_error, None);
    assert_eq!(replaced.return_value, json!(4 * 1024 * 1024 + 2));
}

#[tokio::test]
async fn backtrack_regex_large_quantifier_does_not_overflow_stack() {
    // Previously `/(?=a)a+/.test("a".repeat(50000))` pushed ~3 Rust stack frames per
    // character in `Matcher::eval_repeat`, crashing the thread stack (`#16104`).
    let ok = run("return /(?=a)a+/.test('a'.repeat(50000));").await;
    assert_eq!(ok.script_error, None, "{ok:?}");
    assert_eq!(ok.return_value, json!(true));

    // Lazy single-char quantifier on large input also runs iteratively in O(1) stack.
    let lazy = run("return /(?=a)a+?b/.test('a'.repeat(50000) + 'b');").await;
    assert_eq!(lazy.script_error, None, "{lazy:?}");
    assert_eq!(lazy.return_value, json!(true));

    // Non-atomic quantified group hits the hard recursion depth guard cleanly
    // instead of overflowing the native stack.
    let deep_group = run("return /(?=a)(?:a)+/.test('a'.repeat(50000));").await;
    assert!(
        deep_group
            .script_error
            .as_deref()
            .is_some_and(|e| e.contains("recursion limit exceeded")),
        "expected recursion limit error, got {deep_group:?}"
    );
}

#[tokio::test]
async fn backtrack_regex_catastrophic_redos_aborts_fast_with_error() {
    // Previously `BacktrackRegex::match_at` reset `matcher.steps = 0` on every start
    // position `pos`, multiplying MAX_BACKTRACK_STEPS by input length and silently
    // returning `false` (`#16104`).
    let started = std::time::Instant::now();
    let res = SandboxRunner::new()
        .run_code(
            "return /(?=a)(a+)+c/.test('a'.repeat(50000));",
            SandboxOptions {
                script_timeout_ms: 20_000,
                ..SandboxOptions::default()
            },
        )
        .await;
    let elapsed = started.elapsed();
    assert!(
        res.script_error.as_deref().is_some_and(|e| {
            e.contains("step limit exceeded")
                || e.contains("recursion limit exceeded")
                || e.contains("timed out")
        }),
        "expected catastrophic regex to fail loudly (not silent false): {res:?}"
    );
    assert!(
        elapsed.as_secs() < 10,
        "catastrophic regex took {:?} (expected <10s): {res:?}",
        elapsed
    );

    // Negative lookahead must propagate budget errors rather than treating budget
    // exhaustion as a non-match (which would falsely invert `(?!...)` to true).
    let neg_lookahead = SandboxRunner::new()
        .run_code(
            "return /(?!(a+)+c)/.test('a'.repeat(30) + '!');",
            SandboxOptions {
                script_timeout_ms: 20_000,
                ..SandboxOptions::default()
            },
        )
        .await;
    assert!(
        neg_lookahead.script_error.is_some(),
        "negative lookahead must propagate step limit error instead of returning true: {neg_lookahead:?}"
    );

    // Quadratic backtracking and chained medium ReDoS chunks must also abort fast.
    for expr in [
        "return /(?=a)a.*c/.test('a'.repeat(50000));",
        "return /(?=a)(a+)+c/.test(('a'.repeat(16) + '!').repeat(50));",
    ] {
        let started_q = std::time::Instant::now();
        let quad = SandboxRunner::new()
            .run_code(
                expr,
                SandboxOptions {
                    script_timeout_ms: 20_000,
                    ..SandboxOptions::default()
                },
            )
            .await;
        assert!(
            quad.script_error
                .as_deref()
                .is_some_and(|e| e.contains("step limit exceeded") || e.contains("timed out")),
            "expected step limit error for {expr}, got {quad:?}"
        );
        assert!(
            started_q.elapsed().as_secs() < 10,
            "pathological regex {expr} took {:?}",
            started_q.elapsed()
        );
    }

    // Respects tight wall-clock script timeout during backtracking too.
    let timed = SandboxRunner::new()
        .run_code(
            "return /(?=a)(a+)+c/.test('a'.repeat(40));",
            SandboxOptions {
                script_timeout_ms: 50,
                fuel_limit: u64::MAX,
                ..SandboxOptions::default()
            },
        )
        .await;
    assert!(timed.script_error.is_some(), "{timed:?}");
}

#[tokio::test]
async fn regexp_linear_scan_on_large_inputs_finds_trailing_matches() {
    // 1. Bounded-quantifier SQL pattern (`{1,240}`) over 400k+ chars of unclosed brackets
    //    must compile to linear-time matching and find trailing ALTER TABLE statements.
    let ident = r#"(?:"[^"]{1,240}"|`[^`]{1,240}`|\[[^\]]{1,240}\]|[A-Za-z_][A-Za-z0-9_$]*)"#;
    let qualified = format!(r"{ident}(?:\s*\.\s*{ident}){{0,2}}");
    let alter_re = JsRegExp::compile(
        &format!(r"\bALTER\s+TABLE\s+(?:IF\s+EXISTS\s+)?(?:ONLY\s+)?({qualified})\s+([^;]*)"),
        "i",
    );
    assert!(alter_re.is_ok(), "{alter_re:?}");
    if let Ok(re) = alter_re {
        let large_sql = format!(
            "{}\nALTER TABLE orders DROP COLUMN total;",
            "ALTER TABLE [".repeat(31_000)
        );
        assert!(large_sql.len() > 400_000);
        let matches = re.find_all(&large_sql);
        assert_eq!(matches.len(), 1, "{matches:?}");
        assert_eq!(
            matches[0].groups.get(1).and_then(Option::as_deref),
            Some("orders")
        );
        assert_eq!(
            matches[0].groups.get(2).and_then(Option::as_deref),
            Some("DROP COLUMN total")
        );
    }

    // 2. Forced-backtrack lookahead pattern scanning linearly across 500k+ chars must NOT
    //    exhaust MAX_BACKTRACK_STEPS and must find all trailing matches.
    let lookahead_re =
        JsRegExp::compile(r"(?=\b)ALTER\s+TABLE\s+(\w+)\s+DROP\s+COLUMN\s+(\w+)", "gi");
    assert!(lookahead_re.is_ok(), "{lookahead_re:?}");
    if let Ok(re) = lookahead_re {
        let large_text = format!(
            "{}\nALTER TABLE orders DROP COLUMN total;\nALTER TABLE invoices DROP COLUMN legacy;",
            "SELECT 1; -- padding line\n".repeat(20_000)
        );
        assert!(large_text.len() > 500_000);
        let matches = re.find_all(&large_text);
        assert_eq!(matches.len(), 2, "{matches:?}");
        assert_eq!(
            matches[0].groups.get(1).and_then(Option::as_deref),
            Some("orders")
        );
        assert_eq!(
            matches[1].groups.get(1).and_then(Option::as_deref),
            Some("invoices")
        );
    }

    // 3. Single-char quantified backtrack pattern over 600k chars runs linearly without tripping
    //    the backtracking step limit.
    let ok = run("return /(?=a)a+/.test('a'.repeat(600000));").await;
    assert_eq!(ok.script_error, None, "{ok:?}");
    assert_eq!(ok.return_value, json!(true));
}

#[tokio::test]
async fn array_flat_dag_and_cycles_fail_fast_within_memory_limit() {
    // 52-element DAG that expands to 2^26 elements (~2.1 GiB) if unchecked (`#16104`).
    let dag = SandboxRunner::new()
        .run_code(
            "let a = [1, 2]; for (let i = 0; i < 26; i++) { a = [a, a]; } return a.flat(26).length;",
            SandboxOptions {
                script_timeout_ms: 5_000,
                memory_limit_bytes: 8 * 1024 * 1024,
                ..SandboxOptions::default()
            },
        )
        .await;
    assert!(
        ran_out_of_memory(&dag),
        "expected DAG flat to hit memory limit before allocating: {dag:?}"
    );
    assert!(
        dag.peak_memory_bytes <= 10 * 1024 * 1024,
        "peak memory should stay bounded near limit, got {}",
        dag.peak_memory_bytes
    );

    // Self-referential array with `flat(Infinity)` hits recursion guard cleanly.
    let cycle = run("const a = []; a.push(a); return a.flat(Infinity);").await;
    assert!(
        cycle
            .script_error
            .as_deref()
            .is_some_and(|e| e.contains("Maximum call stack size exceeded")),
        "expected cyclic flat(Infinity) to throw call stack error: {cycle:?}"
    );
}

#[tokio::test]
async fn string_replace_all_and_concat_and_buffer_concat_check_before_allocate() {
    let opts = || SandboxOptions {
        script_timeout_ms: 5_000,
        memory_limit_bytes: 8 * 1024 * 1024,
        ..SandboxOptions::default()
    };

    // `$'` substitution expands each match by up to s.len() (~5 GiB total if unchecked).
    let dollar_expand = SandboxRunner::new()
        .run_code(
            "return 'a'.repeat(100000).replaceAll('a', \"$'\").length;",
            opts(),
        )
        .await;
    assert!(
        ran_out_of_memory(&dollar_expand),
        "expected replaceAll($') to fail with memory limit: {dollar_expand:?}"
    );

    // Single `replace` with repeated `$'` also checks before allocating.
    let single_dollar = SandboxRunner::new()
        .run_code(
            "return 'a'.repeat(100000).replace('a', \"$'\".repeat(1000)).length;",
            opts(),
        )
        .await;
    assert!(
        ran_out_of_memory(&single_dollar),
        "expected replace($' * 1000) to fail with memory limit: {single_dollar:?}"
    );

    // Callback `replaceAll` checks room inside the loop.
    let cb_replace = SandboxRunner::new()
        .run_code(
            "const big = 'x'.repeat(1024 * 1024); return 'a'.repeat(20).replaceAll('a', () => big).length;",
            opts(),
        )
        .await;
    assert!(
        ran_out_of_memory(&cb_replace),
        "expected callback replaceAll to fail with memory limit: {cb_replace:?}"
    );

    // `String.prototype.concat` checks total length before allocating output string.
    let str_concat = SandboxRunner::new()
        .run_code(
            "const big = 'x'.repeat(2 * 1024 * 1024); return big.concat(big, big, big, big).length;",
            opts(),
        )
        .await;
    assert!(
        ran_out_of_memory(&str_concat),
        "expected String.concat to fail with memory limit: {str_concat:?}"
    );

    // `Array.prototype.concat` checks total slots before allocating output array.
    let arr_concat = SandboxRunner::new()
        .run_code(
            "const big = new Array(50000).fill(1); return big.concat(big, big, big, big, big).length;",
            opts(),
        )
        .await;
    assert!(
        ran_out_of_memory(&arr_concat),
        "expected Array.concat to fail with memory limit: {arr_concat:?}"
    );

    // `Array.prototype.flatMap` checks room inside the loop.
    let flat_map = SandboxRunner::new()
        .run_code(
            "const big = new Array(50000).fill(1); return [1,2,3,4,5,6].flatMap(() => big).length;",
            opts(),
        )
        .await;
    assert!(
        ran_out_of_memory(&flat_map),
        "expected Array.flatMap to fail with memory limit: {flat_map:?}"
    );

    // `TextEncoder.encode` (backed by `Buffer.from`) checks room before copying.
    let encoded = SandboxRunner::new()
        .run_code(
            "const big = 'x'.repeat(5 * 1024 * 1024); return new TextEncoder().encode(big).byteLength;",
            opts(),
        )
        .await;
    assert!(
        ran_out_of_memory(&encoded),
        "expected TextEncoder.encode / Buffer.from to fail with memory limit: {encoded:?}"
    );
}

#[tokio::test]
async fn adversarial_array_buffer_typed_array_and_dataview_enforce_memory_caps() {
    let opts = || SandboxOptions {
        script_timeout_ms: 5_000,
        memory_limit_bytes: 4 * 1024 * 1024,
        ..SandboxOptions::default()
    };

    // Cumulative ArrayBuffer allocations in a loop must trip MemoryLimitExceeded (R2-T8-06 / R2-T8-16).
    let ab_loop = SandboxRunner::new()
        .run_code(
            "const bufs = []; for (let i = 0; i < 16; i++) bufs.push(new ArrayBuffer(512 * 1024)); return bufs.length;",
            opts(),
        )
        .await;
    assert!(
        ran_out_of_memory(&ab_loop),
        "expected cumulative ArrayBuffer loop to hit memory limit: {ab_loop:?}"
    );
    assert!(
        ab_loop.peak_memory_bytes <= 5 * 1024 * 1024,
        "peak memory must stay bounded near 4 MiB limit, got {}",
        ab_loop.peak_memory_bytes
    );

    // Cumulative TypedArray (Float64Array = 8 bytes/element) allocations must trip MemoryLimitExceeded.
    let ta_loop = SandboxRunner::new()
        .run_code(
            "const arrs = []; for (let i = 0; i < 16; i++) arrs.push(new Float64Array(64 * 1024)); return arrs.length;",
            opts(),
        )
        .await;
    assert!(
        ran_out_of_memory(&ta_loop),
        "expected cumulative Float64Array loop to hit memory limit: {ta_loop:?}"
    );

    // ArrayBuffer.prototype.slice copies bytes and must be charged against the memory cap.
    let ab_slice = SandboxRunner::new()
        .run_code(
            "const base = new ArrayBuffer(1024 * 1024); const copies = []; for (let i = 0; i < 10; i++) copies.push(base.slice(0)); return copies.length;",
            opts(),
        )
        .await;
    assert!(
        ran_out_of_memory(&ab_slice),
        "expected ArrayBuffer.slice loop to hit memory limit: {ab_slice:?}"
    );

    // DataView sharing an existing ArrayBuffer does NOT double-charge, while new backing buffers do.
    let dv_shared = SandboxRunner::new()
        .run_code(
            "const ab = new ArrayBuffer(512 * 1024); const views = []; for (let i = 0; i < 100; i++) { const dv = new DataView(ab); dv.setUint32(0, i); views.push(dv.getUint32(0)); } return views[views.length - 1];",
            opts(),
        )
        .await;
    assert_eq!(dv_shared.return_value, serde_json::json!(99));
    assert!(
        dv_shared.peak_memory_bytes >= 512 * 1024,
        "backing ArrayBuffer must be recorded in peak_memory_bytes: {dv_shared:?}"
    );
}

#[tokio::test]
async fn adversarial_map_set_weakmap_nested_cycles_and_overwrites_and_fuel() {
    // 1. Overwriting the same Map key repeatedly must NOT leak memory past the cap.
    let overwrite = SandboxRunner::new()
        .run_code(
            "const m = new Map(); for (let i = 0; i < 2000; i++) m.set('same', i); return m.get('same');",
            SandboxOptions {
                script_timeout_ms: 5_000,
                memory_limit_bytes: 256 * 1024,
                fuel_limit: 2_000_000,
                ..SandboxOptions::default()
            },
        )
        .await;
    assert_eq!(overwrite.return_value, serde_json::json!(1999));
    assert!(overwrite.script_error.is_none());

    // 2. Deeply nested cyclic graph combining Map, Set, WeakMap, WeakSet, Object, Array, and
    //    closures holding large binary buffers must break all cycles on exit and leave zero bytes.
    let host = Arc::new(ou_sandbox::HostRuntime::new(
        5_000,
        2_000_000,
        8 * 1024 * 1024,
        ou_http_kit::SsrfPolicy::default(),
        None,
        None,
    ));
    let cycle_res = ou_sandbox::js::execute_js(
        "const m = new Map(); const s = new Set(); const wm = new WeakMap(); const ws = new WeakSet();\n\
         const obj = { map: m, set: s, buf: new Uint8Array(512 * 1024) };\n\
         const arr = [obj, m, s, new ArrayBuffer(512 * 1024)];\n\
         obj.arr = arr; obj.fn = () => [obj, m, s, arr];\n\
         m.set(obj, arr); m.set('self', m); m.set('set', s);\n\
         s.add(s); s.add(m); s.add(obj); s.add(arr);\n\
         wm.set(obj, m); wm.set(arr, s); ws.add(obj); ws.add(arr);\n\
         return m.size + s.size + (wm.has(obj) ? 1 : 0) + (ws.has(arr) ? 1 : 0);",
        &JsValue::Null,
        Arc::clone(&host),
    )
    .await;
    assert_eq!(cycle_res.ok().flatten(), Some(JsValue::Number(9.0)));
    assert!(
        host.memory.peak_bytes() >= 1024 * 1024,
        "expected >= 1 MiB tracked peak bytes, got {}",
        host.memory.peak_bytes()
    );
    assert_eq!(
        host.memory.current_bytes(),
        0,
        "nested Map/Set/WeakMap/WeakSet/Object/Array/closure cycles must drop to 0 tracked bytes"
    );

    // 3. A lookup costs the same however many entries a map or a set has.
    let lookups = SandboxRunner::new()
        .run_code(
            "const m = new Map(); const s = new Set();\n\
             for (let i = 0; i < 20000; i++) { m.set(i, i); s.add('k' + i); }\n\
             let hits = 0;\n\
             for (let i = 0; i < 20000; i++) { if (m.get(i) === i) hits++; if (s.delete('k' + i)) hits++; }\n\
             return [hits, m.size, s.size];",
            SandboxOptions {
                script_timeout_ms: 30_000,
                fuel_limit: 2_000_000,
                ..SandboxOptions::default()
            },
        )
        .await;
    assert_eq!(lookups.script_error, None);
    assert_eq!(lookups.return_value, serde_json::json!([40000, 20000, 0]));
}

#[tokio::test]
async fn code_that_waits_counts_towards_the_memory_limit() {
    let run = |waiting: u32| async move {
        let code = format!(
            "const never = new Promise(() => {{}});
             async function waits(n) {{ if (n > 0) await waits(n - 1); await never; }}
             for (let i = 0; i < {waiting}; i++) waits(9);
             await sleep(1);
             return 'done';"
        );
        SandboxRunner::new()
            .run_code(&code, SandboxOptions::default())
            .await
    };
    // Ten calls wait in each round.
    let some = run(500).await;
    assert_eq!(some.script_error, None);
    assert_eq!(some.return_value, serde_json::json!("done"));
    assert!(some.peak_memory_bytes > 5_000 * 2_048);
    let too_many = run(100_000).await;
    let error = too_many.script_error.unwrap_or_default();
    assert!(error.contains("memory"), "{error}");
}

/// What a built-in makes of texts and lists is held to the script's memory while it is made, also
/// what it needs only for a while.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn what_a_built_in_makes_counts_while_it_is_made() -> std::io::Result<()> {
    // One text of 1 MB in 5,000 places.
    let texts = "const list = Array(5000).fill('x'.repeat(1e6));";
    let lists = "const list = Array(5000).fill(['x'.repeat(1e6)]);";
    let long = "const text = 'ab'.repeat(3e7);";
    let bytes = "const bytes = new Uint8Array(6e7);";
    let numbers = "const numbers = new Float64Array(1e7).fill(1 / 3);";
    let many = "const many = Array(3e6).fill(1);";
    let own = "let n = 0; const own = () => 'x'.repeat(1e6) + n++;";
    for (given, made) in [
        (lists, "list.sort()"),
        (lists, "list.toSorted()"),
        (texts, "String.raw({ raw: list })"),
        (texts, "''.concat(...list)"),
        (texts, "new Function(...list)"),
        (lists, "new URLSearchParams(list.map(item => [item, '1']))"),
        (long, "new URL('https://example.com/?' + text)"),
        (own, "Object.groupBy(Array(5000).fill(1), own)"),
        (long, "text.split('')"),
        (long, "Object.keys(text)"),
        (long, "Object.entries(text)"),
        (long, "Object.assign({}, text)"),
        (long, "Object.getOwnPropertyNames(text)"),
        (bytes, "Object.keys(bytes)"),
        (bytes, "Object.values(bytes)"),
        (bytes, "String(bytes)"),
        (numbers, "String(numbers)"),
        (many, "Object.getOwnPropertyNames(many)"),
        (many, "Reflect.ownKeys(many)"),
    ] {
        let before = ou_testkit::most_memory_kb()?;
        let result = run(&format!("{given} const made = {made}; return typeof made;")).await;
        assert!(ran_out_of_memory(&result), "{made}: {result:?}");
        // The 128 MB, and what it takes to make the last piece.
        let took = ou_testkit::most_memory_kb()? - before;
        assert!(took < 400_000, "{made}: {took} kB");
    }
    Ok(())
}

/// The names given to `JSON.stringify` are read once each, however often they are given and
/// however many objects are written.
#[tokio::test]
async fn names_given_to_stringify_are_read_once_each() {
    for (written, json) in [
        (
            "{ b: 1, a: 2, 7: 3, c: 4 }, ['a', 'b', 'a', 7, 'missing', '7']",
            r#"{"a":2,"b":1,"7":3}"#,
        ),
        // More names than the object has.
        (
            "{ b: { a: 1, x: 2 }, a: 2 }, ['q', 'r', 'a', 's', 'b']",
            r#"{"a":2,"b":{"a":1}}"#,
        ),
        (
            "[{ toJSON: () => ({ a: 5, b: 6, c: 7 }) }], ['q', 'r', 'b', 's', 'a']",
            r#"[{"b":6,"a":5}]"#,
        ),
        ("{ a: 1 }, Array(5000).fill('x'.repeat(1e6))", "{}"),
    ] {
        let result = run(&format!("return JSON.stringify({written});")).await;
        assert_eq!(result.return_value, json!(json), "{written}: {result:?}");
    }
    let result = run("const names = Object.keys('x'.repeat(50000));
         return JSON.stringify(Array(50000).fill({ 9: 1 }), names).length;")
    .await;
    assert_eq!(result.return_value, json!(50_000 * 8 + 1), "{result:?}");
}

#[tokio::test]
async fn built_ins_make_the_same_of_small_values() {
    for (code, value) in [
        (
            "['b', 'a', 10, 9, null, undefined, 'B', [2, 1]].sort().join('|')",
            "10|2,1|9|B|a|b||",
        ),
        // By their UTF-16 units, not by their code points.
        (
            r"['\u{1F600}', '\uFFFD', '\uE000', 'z'].sort().map(t => t.codePointAt(0).toString(16)).join()",
            "7a,1f600,e000,fffd",
        ),
        (r"String.raw`a${1}b\n${[2, 3]}c`", r"a1b\n2,3c"),
        ("String.raw({ raw: 'xyz' }, 1, 2, 3)", "x1y2z"),
        (
            "'a'.concat(1, null, [2, 3], undefined)",
            "a1null2,3undefined",
        ),
        (
            "new Function('a', 'b', 'return a + b')(1, 2) + ':' + new Function()()",
            "3:undefined",
        ),
        (
            "'a\u{e9}b'.split('').join('|') + '/' + 'abc'.split('', 2) + '/' + 'a,b,c'.split(',', 2)",
            "a|\u{e9}|b/a,b/a,b",
        ),
        (
            "Object.entries('ab').join(';') + '|' + Object.getOwnPropertyNames('ab') + '|' + Reflect.ownKeys([1, 2])",
            "0,a;1,b|0,1,length|0,1,length",
        ),
        (
            "String(new Uint8Array([1, 2])) + '|' + String(new Float32Array([0.5, 2])) + '|' + new Int16Array(0)",
            "1,2|0.5,2|",
        ),
        (
            "Object.entries(Object.groupBy([1, 2, 3], n => n % 2 ? 'odd' : 'even')).join(';')",
            "odd,1,3;even,2",
        ),
        (
            "new URLSearchParams([['a', 1], ['b', [2, 3]], ['c']]).toString()",
            "a=1&b=2%2C3",
        ),
        (
            "new URLSearchParams('?a=1&a=%20&b').toString() + '|' + new URLSearchParams({ q: 'a b', n: 1 })",
            "a=1&a=+&b=|q=a+b&n=1",
        ),
        (
            "new URL('/p?q=1#h', 'https://example.com').searchParams.get('q')",
            "1",
        ),
    ] {
        let result = run(&format!("return {code};")).await;
        assert_eq!(result.return_value, json!(value), "{code}: {result:?}");
    }
    let logged =
        run("console.log('a', { b: 1 }, [2], null); console.log('x'.repeat(1e6), 'y');").await;
    let messages: Vec<usize> = logged.log_messages.iter().map(String::len).collect();
    assert_eq!(logged.log_messages[0], r#"a {"b":1} [2] null"#);
    assert_eq!(messages.len(), 2, "{messages:?}");
}

/// The names of getters and of what classes have, the code of functions made of texts, and the
/// texts of formatters count towards the script's memory as long as the script holds them.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn what_functions_and_classes_hold_counts() -> std::io::Result<()> {
    for held in [
        "{ get [name + i]() { return 1; } }",
        "{ set [name + i](value) {} }",
        "Object.defineProperty({}, name + i, { get() { return 1; } })",
        "class { [name + i]() {} }",
        "class { get [name + i]() { return 1; } }",
        "class { set [name + i](value) {} }",
        "class { static [name + i]() {} }",
        "class { static get [name + i]() { return 1; } }",
        "new Function(code)",
        "new Function(code).bind({})",
        "new Function('a = () => {' + code + '}', '')",
        "new Function('return function* () {' + code + '}')()()",
        "new Intl.DateTimeFormat(name + i)",
        "new Intl.DateTimeFormat('en', { timeZone: name + i })",
        "new Intl.NumberFormat('en', { currency: name + i })",
    ] {
        let before = ou_testkit::most_memory_kb()?;
        let result = run(&format!(
            "const name = 'x'.repeat(100000);
             const code = 'a;'.repeat(15000);
             const list = [];
             for (let i = 0; i < 20000; i++) list.push({held});
             return list.length;"
        ))
        .await;
        assert!(ran_out_of_memory(&result), "{held}: {result:?}");
        let took = ou_testkit::most_memory_kb()? - before;
        assert!(took < 400_000, "{held}: {took} kB");
    }
    // And the script's own code.
    let result = run_in_little_memory(&"1;".repeat(20_000)).await;
    assert!(ran_out_of_memory(&result), "{result:?}");
    Ok(())
}

/// The text and the code of functions and classes are there once, however many are made of them.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn functions_and_classes_share_their_code() -> std::io::Result<()> {
    let nested = format!(
        "{} return '{}'.length; {} return f().length;",
        "function f() {".repeat(100),
        "x".repeat(2_000_000),
        "} return f();".repeat(99) + "}",
    );
    let numbers = "1,".repeat(10_000);
    let each = |made: &str| {
        format!(
            "const code = 'a => 1;'.repeat(5000);
             const list = [];
             for (let i = 0; i < 1000; i++) {{ {made}; }}
             return 1;"
        )
    };
    for code in [
        nested,
        each(&format!("list.push(class {{ numbers = [{numbers}]; }})")),
        each("list.push(new URLSearchParams('a=1'))"),
        each("list.push(new TextEncoder(), new TextDecoder())"),
        each("if (i < 100) new Function(code)"),
    ] {
        let before = ou_testkit::most_memory_kb()?;
        let result = run(&code).await;
        let shown: String = code.chars().take(200).collect();
        assert_eq!(result.script_error, None, "{shown}");
        let took = ou_testkit::most_memory_kb()? - before;
        assert!(took < 80_000, "{shown}: {took} kB");
    }
    Ok(())
}

#[tokio::test]
async fn functions_and_classes_show_the_text_they_are_written_as() {
    for (code, text) in [
        (
            "function add(a, b) { return a + b; } return String(add);",
            "function add(a, b) { return a + b; }",
        ),
        (
            "const add = a => b => a + b; return add + ' | ' + add(1);",
            "a => b => a + b | b => a + b",
        ),
        (
            "return String({ \u{e9}t\u{e9}(a) { return a; } }.\u{e9}t\u{e9});",
            "\u{e9}t\u{e9}(a) { return a; }",
        ),
        (
            "class A { b = 1; static c() { return class D {}; } } return A + ' | ' + A.c();",
            "class A { b = 1; static c() { return class D {}; } } | class D {}",
        ),
        (
            "return String(new Function('a', 'b', 'return a'));",
            "function anonymous(a,b\n) {\nreturn a\n}",
        ),
        (
            "const make = new Function('a = c => c', 'return b => a(b)'); return make() + ' | ' + make()(2);",
            "b => a(b) | 2",
        ),
        ("return new Function('a // the first', 'return a')(3) + '';", "3"),
        (
            "return (a => a).bind(1) + ' | ' + new URLSearchParams('').get;",
            "function () { [native code] } | function get() { [native code] }",
        ),
        (
            "try { new Function('/*', '*/) {'); } catch (error) { return error.name; }",
            "SyntaxError",
        ),
        (
            "try { new Function('a) { } (b', ''); } catch (error) { return error.name; }",
            "SyntaxError",
        ),
        (
            "const o = { get a() { return 1; }, set a(b) { this.c = b; }, get d() { return 2; } };
             o.a = 5; return [o.a, o.c, o.d].join();",
            "1,5,2",
        ),
        (
            "class A { static get a() { return 1; } static b() { return 2; } static c = 3; #d = 4; e = this.#d;
             get f() { return this.e + 1; } set g(h) { this.e = h; } }
             const a = new A(); a.g = 9; return [A.a, A.b(), A.c, a.e, a.f].join();",
            "1,2,3,9,10",
        ),
        (
            "const f = new Intl.NumberFormat('en-US', { style: 'currency', currency: 'USD' });
             return f.format(1234.5) + new Intl.DateTimeFormat('en-US', { timeZone: 'UTC' }).format(new Date(0));",
            "$1,234.501/1/1970",
        ),
    ] {
        let result = run(code).await;
        assert_eq!(result.return_value, json!(text), "{code}: {result:?}");
    }
}
