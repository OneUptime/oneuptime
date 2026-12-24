//! Scripts that go through a large answer step by step, as they do in monitors and workflows, end
//! within the usual limits (#17947). Counted are the steps: calls and turns of loops.

use ou_sandbox::{SandboxOptions, SandboxResult, SandboxRunner};
use serde_json::json;

async fn run(code: &str) -> SandboxResult {
    SandboxRunner::new()
        .run_code(code, SandboxOptions::default())
        .await
}

#[tokio::test]
async fn scripts_over_large_answers_end_in_time() {
    let scripts = [
        (
            "let sum = 0; for (let i = 0; i < 1000000; i++) sum += i % 7; return sum;",
            json!(2_999_997),
            2_000_000,
        ),
        (
            "const items = Array.from({length: 100000}, (_, i) => ({name: 'n' + i, value: i * 3 % 17}));
             const groups = {};
             for (const item of items) (groups[item.value] ??= []).push(item.name);
             const large = items.filter((item) => item.value > 3).map((item) => item.value);
             return [Object.keys(groups).length, large.reduce((sum, value) => sum + value, 0)];",
            json!([17, 764_702]),
            900_000,
        ),
        (
            r#"const text = Array.from({length: 5000}, (_, i) => `${i},"name, ${i}",${i % 7}\n`).join('');
               const rows = [];
               let row = [], cell = '', isQuoted = false;
               for (let i = 0; i < text.length; i++) {
                 const c = text[i];
                 if (c === '"') isQuoted = !isQuoted;
                 else if (c === ',' && !isQuoted) { row.push(cell); cell = ''; }
                 else if (c === '\n' && !isQuoted) { row.push(cell); rows.push(row); row = []; cell = ''; }
                 else cell += c;
               }
               return [rows.length, rows[4999]];"#,
            json!([5000, ["4999", "name, 4999", "1"]]),
            500_000,
        ),
        (
            "const table = Array.from({length: 256}, (_, n) => {
               for (let k = 0; k < 8; k++) n = n & 1 ? 0xEDB88320 ^ (n >>> 1) : n >>> 1;
               return n >>> 0;
             });
             const text = 'x'.repeat(50000);
             let crc = -1;
             for (let i = 0; i < text.length; i++) crc = (crc >>> 8) ^ table[(crc ^ text.charCodeAt(i)) & 255];
             return (crc ^ -1) >>> 0;",
            json!(3_052_281_818_u32),
            150_000,
        ),
    ];
    for (code, expected, most_steps) in scripts {
        let result = run(code).await;
        assert_eq!(result.script_error, None, "{code}");
        assert_eq!(result.return_value, expected, "{code}");
        let steps = result.fuel_consumed;
        assert!(steps <= most_steps * 11 / 10, "{steps} steps: {code}");
    }
}

/// Counting from the beginning each time, the last of these characters alone would take a million
/// steps, and all of them half a day.
#[tokio::test]
async fn a_character_is_read_at_once_wherever_it_is() {
    let result = run(
        "const text = 'abcdefghij'.repeat(100000), wide = 'äöüß€'.repeat(100000);
         let count = 0;
         for (let i = 0; i < text.length; i++) if (text[i] === 'j') count++;
         for (let i = 0; i < wide.length; i++) if (wide.charCodeAt(i) === 8364) count++;
         return count;",
    )
    .await;
    assert_eq!(result.script_error, None);
    assert_eq!(result.return_value, json!(200_000));
}
