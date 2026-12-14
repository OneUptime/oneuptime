//! Held to what Node's own functions make of each case
//! (`fixtures/node_log_redaction.json`, made by
//! `Scripts/RustCodegen/GenerateLogRedactionFixtures.js`).

use ou_log_redaction::{is_sensitive_log_key, redact_error_body, redact_log_string};
use serde_json::Value;

const FIXTURE: &str = include_str!("../fixtures/node_log_redaction.json");

fn fixture() -> Result<Value, serde_json::Error> {
    serde_json::from_str(FIXTURE)
}

fn cases<'a>(fixture: &'a Value, name: &str) -> &'a [Value] {
    fixture[name].as_array().map_or(&[], Vec::as_slice)
}

fn text<'a>(value: &'a Value, name: &str) -> &'a str {
    value[name].as_str().unwrap_or_default()
}

fn texts(value: &Value) -> Vec<String> {
    value
        .as_array()
        .map(|items| {
            items
                .iter()
                .map(|item| item.as_str().unwrap_or_default().to_string())
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn keys_are_judged_as_node_judges_them() -> Result<(), serde_json::Error> {
    let fixture = fixture()?;
    let keys = cases(&fixture, "keys");
    assert!(keys.len() > 100);
    for case in keys {
        let key = text(case, "key");
        let value = case.get("value");
        assert_eq!(
            is_sensitive_log_key(key, value),
            case["sensitive"].as_bool() == Some(true),
            "{key:?} {value:?}"
        );
    }
    Ok(())
}

#[test]
fn texts_are_redacted_as_node_redacts_them() -> Result<(), serde_json::Error> {
    let fixture = fixture()?;
    let strings = cases(&fixture, "strings");
    assert!(strings.len() > 150);
    for case in strings {
        let input = text(case, "input");
        assert_eq!(redact_log_string(input), text(case, "output"), "{input:?}");
    }
    Ok(())
}

#[test]
fn error_bodies_are_written_as_node_writes_them() -> Result<(), serde_json::Error> {
    let fixture = fixture()?;
    let bodies = cases(&fixture, "bodies");
    assert!(bodies.len() > 50);
    for case in bodies {
        let input = text(case, "input");
        assert_eq!(redact_error_body(input), text(case, "output"), "{input:?}");
    }
    Ok(())
}

/// mulberry32, as the generator draws it.
struct Random(u32);

impl Random {
    fn next(&mut self) -> usize {
        self.0 = self.0.wrapping_add(0x6d2b_79f5);
        let state = self.0;
        let mut t = (state ^ (state >> 15)).wrapping_mul(state | 1);
        t = t.wrapping_add((t ^ (t >> 7)).wrapping_mul(t | 61)) ^ t;
        (t ^ (t >> 14)) as usize
    }

    fn pick<'a>(&mut self, items: &'a [String]) -> &'a str {
        let index = self.next() % items.len().max(1);
        items.get(index).map_or("", String::as_str)
    }
}

/// FNV-1a over the UTF-8 bytes, as eight hex digits.
fn hash_text(text: &str) -> String {
    let mut hash: u32 = 0x811c_9dc5;
    for byte in text.bytes() {
        hash ^= u32::from(byte);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    format!("{hash:08x}")
}

struct BodyTokens {
    pieces: Vec<String>,
    keys: Vec<String>,
    numbers: Vec<String>,
    literals: Vec<String>,
    max_depth: usize,
}

fn random_body_value(random: &mut Random, tokens: &BodyTokens, depth: usize) -> String {
    let pick = random.next() % 10;
    if pick < 3 {
        let count = random.next() % 6;
        let mut text = String::from("\"");
        for _ in 0..count {
            text.push_str(random.pick(&tokens.pieces));
        }
        text.push('"');
        return text;
    }
    if pick == 3 {
        return random.pick(&tokens.numbers).to_string();
    }
    if pick == 4 {
        return random.pick(&tokens.literals).to_string();
    }
    if pick < 7 {
        if depth >= tokens.max_depth {
            return "[]".to_string();
        }
        let count = random.next() % 4;
        let items: Vec<String> = (0..count)
            .map(|_| random_body_value(random, tokens, depth + 1))
            .collect();
        return format!("[{}]", items.join(","));
    }
    if depth >= tokens.max_depth {
        return "{}".to_string();
    }
    let count = random.next() % 4;
    let members: Vec<String> = (0..count)
        .map(|_| {
            let key = random.pick(&tokens.keys).to_string();
            format!("{key}:{}", random_body_value(random, tokens, depth + 1))
        })
        .collect();
    format!("{{{}}}", members.join(","))
}

fn random_body(random: &mut Random, tokens: &BodyTokens) -> String {
    let body = random_body_value(random, tokens, 0);
    match random.next() % 16 {
        0 => format!("{body},"),
        1 => {
            let mut cut = body;
            cut.pop();
            cut
        }
        2 => format!(" {body}\n"),
        _ => body,
    }
}

/// Texts and bodies drawn from the generator's tokens, by its seed, each made into what Node
/// made of it.
#[test]
fn random_texts_and_bodies_come_out_as_they_did_in_node() -> Result<(), serde_json::Error> {
    let fixture = fixture()?;
    let random_cases = &fixture["random"];
    let seed = random_cases["seed"].as_u64().unwrap_or_default();
    let mut random = Random(u32::try_from(seed).unwrap_or_default());

    let string_tokens = texts(&random_cases["stringTokens"]);
    let string_count = random_cases["stringCount"].as_u64().unwrap_or_default();
    let string_hashes = text(random_cases, "stringHashes");
    assert_eq!(string_hashes.len() as u64, string_count * 8);
    for index in 0..string_count as usize {
        let count = 1 + random.next() % 16;
        let input: String = (0..count)
            .map(|_| random.pick(&string_tokens).to_string())
            .collect();
        let output = redact_log_string(&input);
        assert_eq!(
            hash_text(&output),
            &string_hashes[index * 8..index * 8 + 8],
            "text {index}: {input:?} became {output:?}"
        );
    }

    let tokens = BodyTokens {
        pieces: texts(&random_cases["bodyStringPieces"]),
        keys: texts(&random_cases["bodyKeys"]),
        numbers: texts(&random_cases["bodyNumbers"]),
        literals: texts(&random_cases["bodyLiterals"]),
        max_depth: random_cases["bodyMaxDepth"].as_u64().unwrap_or_default() as usize,
    };
    let body_count = random_cases["bodyCount"].as_u64().unwrap_or_default();
    let body_hashes = text(random_cases, "bodyHashes");
    assert_eq!(body_hashes.len() as u64, body_count * 8);
    for index in 0..body_count as usize {
        let input = random_body(&mut random, &tokens);
        let output = redact_error_body(&input);
        assert_eq!(
            hash_text(&output),
            &body_hashes[index * 8..index * 8 + 8],
            "body {index}: {input:?} became {output:?}"
        );
    }
    Ok(())
}
