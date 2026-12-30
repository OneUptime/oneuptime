//! The port says what Node's `DatabaseQueryRedactor` said of every input its own tests fed it:
//! `fixtures/database.json` (written by Scripts/RustCodegen/GenerateOutputRedactionFixtures.js)
//! holds each call, its arguments as Node received them and what Node returned.

use ou_command_redaction::database::{
    looks_like_sql_statement, normalize_sql_text, redact_database_output,
    redact_database_query_text, redact_redis_command_arguments,
};
use ou_command_redaction::OutputRedaction;
use ou_resource_policy::AiResourceType;
use serde::Deserialize;
use serde_json::{json, Value};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// One call Node answered.
#[derive(Deserialize)]
struct Case {
    #[serde(rename = "fn")]
    function: String,
    args: Vec<Value>,
    out: Value,
}

/// A text argument as Node's functions read it: anything that is not a string is "" (Node's
/// `typeof text !== "string"` answer and the empty text's are the same).
fn text_argument(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// JavaScript's `Number.prototype.toString` for the numbers a fixture holds.
fn js_number(number: &serde_json::Number) -> String {
    if let Some(integer) = number.as_i64() {
        return integer.to_string();
    }
    if let Some(integer) = number.as_u64() {
        return integer.to_string();
    }
    let float = number.as_f64().unwrap_or(f64::NAN);
    if float == 0.0 {
        "0".to_string()
    } else if float.fract() == 0.0 && float.abs() < 1e21 {
        format!("{float:.0}")
    } else {
        float.to_string()
    }
}

/// JavaScript's `String(arg ?? "")`, how Node's `redactRedisCommandArguments` read an argument
/// that is not a string.
fn js_string(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => js_number(number),
        Value::String(text) => text.clone(),
        Value::Array(items) => items
            .iter()
            .map(js_string)
            .collect::<Vec<String>>()
            .join(","),
        Value::Object(_) => "[object Object]".to_string(),
    }
}

fn redaction_json(redaction: &OutputRedaction) -> Value {
    json!({ "text": redaction.text, "redactionCount": redaction.redaction_count })
}

/// The port's answer to a call, in the shape Node's answer has.
fn rust_answer(case: &Case) -> Value {
    let first = case.args.first();
    match case.function.as_str() {
        "normalizeSqlText" => redaction_json(&normalize_sql_text(&text_argument(first))),
        "redactDatabaseQueryText" => json!(redact_database_query_text(&text_argument(first))),
        "looksLikeSqlStatement" => json!(looks_like_sql_statement(&text_argument(first))),
        "redactRedisCommandArguments" => {
            // What is not a list is no arguments at all.
            let args: Vec<String> = first
                .and_then(Value::as_array)
                .map(|items| items.iter().map(js_string).collect())
                .unwrap_or_default();
            json!(redact_redis_command_arguments(&args))
        }
        "redactDatabaseOutput" => {
            // A missing request reads as an empty text, as Node's `!data` did.
            let request = first.and_then(Value::as_object);
            let field = |name: &str| request.and_then(|request| request.get(name));
            let resource_type = field("resourceType")
                .and_then(Value::as_str)
                .and_then(AiResourceType::parse)
                .unwrap_or(AiResourceType::DatabaseServer);
            let program = text_argument(field("program"));
            let text = text_argument(field("text"));
            redaction_json(&redact_database_output(resource_type, &program, &text))
        }
        other => json!({ "unknown function": other }),
    }
}

#[test]
fn database_redaction_answers_every_fixture_as_node_did() -> TestResult {
    let path = format!(
        "{}/tests/fixtures/database.json",
        env!("CARGO_MANIFEST_DIR")
    );
    let cases: Vec<Case> = serde_json::from_str(&std::fs::read_to_string(&path)?)?;
    let mut mismatches = Vec::new();
    for case in &cases {
        let rust = rust_answer(case);
        if rust != case.out {
            mismatches.push(format!(
                "{}({})\nnode: {}\nrust: {}",
                case.function,
                serde_json::to_string(&case.args)?,
                case.out,
                rust
            ));
        }
    }

    // Every function Node exports is held to its answers.
    for function in [
        "normalizeSqlText",
        "redactDatabaseQueryText",
        "looksLikeSqlStatement",
        "redactRedisCommandArguments",
        "redactDatabaseOutput",
    ] {
        assert!(
            cases.iter().any(|case| case.function == function),
            "{path} holds no {function} case"
        );
    }
    assert!(
        mismatches.is_empty(),
        "{} of {} cases differ from Node. First ones:\n{}",
        mismatches.len(),
        cases.len(),
        mismatches
            .iter()
            .take(8)
            .cloned()
            .collect::<Vec<String>>()
            .join("\n---\n")
    );
    Ok(())
}

#[test]
fn database_redaction_covers_json_escapes_redis_quotes_and_auth_spacing_edges() {
    // 1. JSON queries with every JSON string escape (\\, \/, \b, \f, \n, \r, \t, \uXXXX, surrogate pairs,
    //    control chars, lone surrogates, unclosed strings, and non-query keys)
    let json_payload = concat!(
        r#"{"query":"SELECT * FROM users WHERE note = 'x\\y\/z\b\f\n\r\t\u0001\u0041\uD83D\uDE00' AND email = 'alice@corp.test'" ,"#,
        r#""sql":"SELECT 'a\"b\\c' FROM t WHERE id = 42","#,
        r#""statement":"SELECT '\u0000\u001f' FROM t WHERE pass = 'topsecret123'","#,
        r#""badEscape":"SELECT '\q' FROM t","#,
        r#""query":"SELECT '\uD800' FROM t WHERE k = 'secret'"}"#
    );
    let out = redact_database_output(AiResourceType::DatabaseServer, "psql", json_payload);
    assert!(out.redaction_count >= 1);
    assert!(!out.text.contains("alice@corp.test"));
    assert!(!out.text.contains("topsecret123"));

    // Unclosed JSON string on line 1 followed by valid query on line 2
    let unclosed_json =
        "{\"query\":\"SELECT 'unclosed\\\n\"query\":\"SELECT * FROM t WHERE s = 'secret_val'\"}\n";
    let unclosed_out =
        redact_database_output(AiResourceType::DatabaseServer, "psql", unclosed_json);
    assert!(!unclosed_out.text.contains("secret_val"));

    // 2. Plain-text SQL / Redis strings with escaped quotes, backslashes, line breaks, and AUTH spacing (>= 2 spaces)
    let plain_auth = concat!(
        "AUTH   default  mySuperSecretPass99\n",
        "AUTH    onlyPassWithWideGap!\n",
        "AUTH  \"quoted\\\"pass\\\\word\"\n",
        "AUTH  'single\\'pass\\\\word'\n",
        "HELLO 3 AUTH   myuser   myHelloPass42\n",
        "CONFIG SET requirepass   \"my\\\"redis\\\\pass\"\n",
        "CONFIG SET masterauth  'my\\'master\\\\pass'\n",
        "SELECT 'it\\'s a \\\\ test' FROM accounts WHERE token = 'abc123def456'\n",
        "SELECT \"col\\\"name\\\\x\" FROM accounts WHERE secret = 'xyz987'\n",
        "SELECT `tbl\\`name` FROM t WHERE a = 'hello\nworld' AND b = 'second'\n"
    );
    let plain_out = redact_database_output(AiResourceType::DatabaseServer, "redis-cli", plain_auth);
    assert!(!plain_out.text.contains("mySuperSecretPass99"));
    assert!(!plain_out.text.contains("onlyPassWithWideGap!"));
    assert!(!plain_out.text.contains("myHelloPass42"));

    // 3. Password phrases (IDENTIFIED WITH plugin BY/AS PASSWORD, UNENCRYPTED/ENCRYPTED PASSWORD,
    //    escaped quotes, doubled quotes, paren forms, unterminated line), plus JSON credential settings
    //    and lone-surrogate/invalid-escape JSON query strings.
    let phrases = concat!(
        "CREATE USER u1 IDENTIFIED WITH mysql_native_password BY PASSWORD 'mySqlSecret1'\n",
        "ALTER USER u2 IDENTIFIED WITH caching_sha2_password AS 'escaped\\'and''doubled\\\\pw'\n",
        "ALTER ROLE r1 UNENCRYPTED PASSWORD = ('pgUnencSecret2')\n",
        "ALTER ROLE r2 ENCRYPTED PASSWORD(\"pgEncSecret3\")\n",
        "CREATE USER u3 IDENTIFIED BY 'unterminatedSecret4\nnext line\n",
        "{\"setting_name\":\"replica_auth\",\"value\":\"jsonAuthSecret5\\\"quoted\"}\n",
        "{\"parameter\":\"db_password\",\"val\":\"paramSecret6\"}\n",
        "{\"query\":\"SELECT '\\uD800\\uDC00\\uD800\\uDC01' WHERE x = 'surrogateSecret7'\"}\n",
        "{\"query\":\"SELECT '\\uDC00' WHERE x = 'lowSurrogate8'\"}\n",
        "{\"query\":\"SELECT '\\q' WHERE x = 'badJsonEscSecret9'\"}\n",
        "{\"query\":\"SELECT 'unclosed\n",
        "\"query\":\"SELECT 1 WHERE p = 'afterNewline10'\"}\n"
    );
    let p_out = redact_database_output(AiResourceType::DatabaseServer, "mysql", phrases);
    assert!(!p_out.text.contains("mySqlSecret1"));
    assert!(!p_out.text.contains("pgUnencSecret2"));
    assert!(!p_out.text.contains("pgEncSecret3"));
    assert!(!p_out.text.contains("unterminatedSecret4"));
    assert!(!p_out.text.contains("jsonAuthSecret5"));
    assert!(!p_out.text.contains("paramSecret6"));
    assert!(!p_out.text.contains("surrogateSecret7"));
    assert!(!p_out.text.contains("lowSurrogate8"));
    assert!(!p_out.text.contains("badJsonEscSecret9"));
    assert!(!p_out.text.contains("afterNewline10"));
    assert!(!plain_out.text.contains("abc123def456"));
    assert!(!plain_out.text.contains("xyz987"));

    // 3. Redis CLI command arguments: ACL SETUSER, MIGRATE AUTH/AUTH2, CONFIG SET, HELLO AUTH, RESTORE
    let acl_args: Vec<String> = [
        "ACL",
        "SETUSER",
        "alice",
        "on",
        ">secretPw1",
        "<oldPw2",
        "#deadbeef",
        "!revoked",
    ]
    .iter()
    .map(|s| (*s).to_string())
    .collect();
    let acl_redacted = redact_redis_command_arguments(&acl_args);
    assert!(!acl_redacted.iter().any(|a| a.contains("secretPw1")));
    assert!(!acl_redacted.iter().any(|a| a.contains("oldPw2")));

    let migrate_args: Vec<String> = [
        "MIGRATE",
        "10.0.0.2",
        "6379",
        "k",
        "0",
        "5000",
        "AUTH2",
        "admin",
        "migSecret",
    ]
    .iter()
    .map(|s| (*s).to_string())
    .collect();
    let mig_redacted = redact_redis_command_arguments(&migrate_args);
    assert!(!mig_redacted.iter().any(|a| a.contains("migSecret")));

    // 4. normalize_sql_text + redact_database_query_text + looks_like_sql_statement edges
    let norm = normalize_sql_text(
        "/* block comment */ SELECT E'esc\\'str' FROM t WHERE x = $$dollar$$ AND y = 123.45e-2",
    );
    assert!(norm.redaction_count >= 1);
    assert!(!norm.text.contains("dollar"));
    assert!(looks_like_sql_statement(
        "WITH cte AS (SELECT 1) SELECT * FROM cte"
    ));
    assert!(!looks_like_sql_statement("hello world not sql"));
    assert!(redact_database_query_text("SELECT 'secret' FROM users").contains('?'));

    // 5. JSON statement escaping edges (\\, \b, \f, \r, \t, control char \u0007, emoji surrogate pair)
    //    and Redis command lines with optional second argument (AUTH user pass, HELLO 3 AUTH user pass).
    let json_esc = concat!(
        "{\"query\":\"SELECT col_😀\\\\x\\b\\f\\r\\t\\u0007 FROM t WHERE p = 'escSecret1'\"}\n",
        "AUTH redisUser redisSecretPass2\n",
        "HELLO 3 AUTH helloUser helloSecretPass3\n",
        "CONFIG SET masterauth masterSecret4\n",
    );
    let r_esc = redact_database_output(AiResourceType::DatabaseServer, "redis-cli", json_esc);
    assert!(!r_esc.text.contains("escSecret1"));
    assert!(!r_esc.text.contains("redisSecretPass2"));
    assert!(!r_esc.text.contains("helloSecretPass3"));
    assert!(!r_esc.text.contains("masterSecret4"));
    assert!(r_esc.text.contains("😀"));
    assert!(r_esc.text.contains("\\u0007"));
}
