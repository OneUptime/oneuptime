//! `POST /dsyms/v1/upload`, held to what Node's DsymIngestAPI tests ask of it
//! (`App/Tests/Telemetry/DsymIngestAPI.test.ts`), and the symbol tables it
//! keeps to `Common/Utils/Telemetry/AppleSymbols.ts`.

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use ou_ingest::auth::{KeyType, TelemetryKeyPolicy, TelemetryState};
use ou_ingest::dsym::{
    count_stored_apple_symbols, decode_apple_symbols, encode_apple_symbols, lookup_apple_symbol,
    normalize_apple_debug_id, read_symbol_files_from_json, AppleSymbolMatch, AppleSymbolTable,
    DsymStore, DSYM_PARTS_NOT_READ_MESSAGE, INVALID_JSON_MESSAGE, MAX_APPLE_SYMBOLS,
    MAX_DSYM_FILES_PER_REQUEST, NO_SYMBOL_FILES_MESSAGE, PINNED_KEY_DSYM_REFUSAL,
};
use ou_ingest::secondary;
use serde_json::{json, Value};
use tower::ServiceExt;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const APP_UUID: &str = "0A1B2C3D-4E5F-6071-8293-A4B5C6D7E8F9";
const FRAMEWORK_UUID: &str = "11111111-2222-3333-4444-555555555555";

/// What the CLI's `encodeAppleSymbols` writes of `_main` at 0x1000 and
/// `_helper` at 0x1040, the text ending at 0x2000.
const APP_TABLE: &str = "oneuptime-apple-symbols 1\n2000\n1000 _main\n40 _helper";

fn cli_file(debug_id: &str, binary_name: &str) -> Value {
    json!({
        "debugId": debug_id,
        "binaryName": binary_name,
        "architecture": "arm64",
        "symbols": APP_TABLE,
    })
}

struct Upload {
    status: StatusCode,
    body: Value,
}

async fn upload(
    app: &axum::Router,
    key: &str,
    content_type: &str,
    body: impl Into<Body>,
) -> Result<Upload, Box<dyn std::error::Error>> {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/dsyms/v1/upload")
                .header("x-oneuptime-token", key)
                .header("content-type", content_type)
                .body(body.into())?,
        )
        .await?;
    let status = response.status();
    let bytes = response.into_body().collect().await?.to_bytes();
    let body = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)?
    };
    Ok(Upload { status, body })
}

async fn upload_json(
    app: &axum::Router,
    body: &Value,
) -> Result<Upload, Box<dyn std::error::Error>> {
    upload(app, "build-key", "application/json", body.to_string()).await
}

fn setup() -> (TelemetryState, axum::Router) {
    let (state, store, _, _, _) = TelemetryState::in_memory();
    store.upsert_key(TelemetryKeyPolicy::server("k-build", "proj-1", "build-key"));
    store.upsert_key(TelemetryKeyPolicy::server("k-other", "proj-2", "other-key"));
    let mut pinned = TelemetryKeyPolicy::server("k-app", "proj-1", "app-key");
    pinned.pinned_service_name = Some("storefront-ios".to_string());
    store.upsert_key(pinned);
    let mut browser = TelemetryKeyPolicy::browser("k-web", "proj-1", "web-key");
    browser.allowed_origins = vec!["https://shop.example".to_string()];
    store.upsert_key(browser);
    let mut mobile = TelemetryKeyPolicy::server("k-mob", "proj-1", "mob-key");
    mobile.key_type = KeyType::Mobile;
    store.upsert_key(mobile);
    let app = secondary::router(state.clone());
    (state, app)
}

#[tokio::test]
async fn each_binary_is_stored_by_its_uuid_and_the_answer_lists_them() -> TestResult {
    let (state, app) = setup();
    let sent = upload_json(
        &app,
        &json!({
            "appName": " storefront-ios ",
            // As the CLI may write it: lower case, no dashes.
            "symbolFiles": [cli_file("0a1b2c3d4e5f60718293a4b5c6d7e8f9", "MyApp")],
        }),
    )
    .await?;
    assert_eq!(sent.status, StatusCode::OK, "{}", sent.body);
    let stored = state
        .dsyms
        .find("proj-1", APP_UUID)
        .ok_or("the dSYM was not stored")?;
    assert_eq!(
        sent.body,
        json!({
            "appName": "storefront-ios",
            "dsyms": [{
                "_id": stored.id,
                "debugId": APP_UUID,
                "architecture": "arm64",
                "binaryName": "MyApp",
                "symbolCount": 2,
            }],
        })
    );
    assert_eq!(stored.app_name.as_deref(), Some("storefront-ios"));
    assert_eq!(stored.symbols, APP_TABLE);
    assert_eq!(stored.size_in_bytes, APP_TABLE.len());
    assert!(format!("{stored:?}").contains("symbol_count: 2"));
    assert!(!format!("{stored:?}").contains("_main"));

    // Found again by UUID, however it is written, to name a crash's frames.
    let tables = state.dsyms.find_symbol_tables(
        "proj-1",
        &[
            "{0a1b2c3d-4e5f-6071-8293-a4b5c6d7e8f9}",
            APP_UUID,
            "not-a-uuid",
        ],
    );
    let table = tables.get(APP_UUID).ok_or("no table for the UUID")?;
    assert_eq!(tables.len(), 1);
    assert_eq!(
        lookup_apple_symbol(table, 0x1044),
        Some(AppleSymbolMatch {
            name: "_helper".to_string(),
            symbol_offset: 4,
        })
    );
    // Another project's crashes are not named by it.
    assert!(state
        .dsyms
        .find_symbol_tables("proj-2", &[APP_UUID])
        .is_empty());

    // Uploaded again, it replaces what was kept: one table per UUID.
    let again = upload(
        &app,
        "build-key",
        "application/json; charset=utf-8",
        json!({ "symbolFiles": [cli_file(APP_UUID, "MyApp")] }).to_string(),
    )
    .await?;
    assert_eq!(again.status, StatusCode::OK);
    assert_eq!(again.body["appName"], "");
    let replaced = state.dsyms.find("proj-1", APP_UUID).ok_or("gone")?;
    assert_ne!(replaced.id, stored.id);
    assert_eq!(replaced.app_name, None);
    assert_eq!(again.body["dsyms"][0]["_id"], json!(replaced.id));
    assert!(format!("{:?}", state.dsyms).contains("dsyms: 1"));
    Ok(())
}

#[tokio::test]
async fn the_key_comes_from_authorization_bearer_for_ci_tools_that_speak_only_that() -> TestResult {
    let (state, app) = setup();
    let response = app
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/dsyms/v1/upload")
                .header("authorization", "Bearer other-key")
                .header("content-type", "application/vnd.oneuptime+json")
                .body(Body::from(
                    json!({ "symbolFiles": [cli_file(APP_UUID, "MyApp")] }).to_string(),
                ))?,
        )
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(state.dsyms.find("proj-2", APP_UUID).is_some());
    assert!(state.dsyms.find("proj-1", APP_UUID).is_none());
    Ok(())
}

#[tokio::test]
async fn a_uuid_given_twice_is_stored_once_as_it_was_given_last() -> TestResult {
    let (state, app) = setup();
    let sent = upload_json(
        &app,
        &json!({
            "symbolFiles": [
                cli_file(APP_UUID, "Old"),
                cli_file(FRAMEWORK_UUID, "CartKit"),
                cli_file(APP_UUID, "MyApp"),
            ],
        }),
    )
    .await?;
    assert_eq!(sent.status, StatusCode::OK);
    let names: Vec<&str> = sent.body["dsyms"]
        .as_array()
        .ok_or("no dsyms")?
        .iter()
        .filter_map(|dsym| dsym["binaryName"].as_str())
        .collect();
    assert_eq!(names, ["CartKit", "MyApp"]);
    assert_eq!(
        state
            .dsyms
            .find("proj-1", APP_UUID)
            .map(|row| row.binary_name),
        Some("MyApp".to_string())
    );
    Ok(())
}

#[tokio::test]
async fn nothing_is_stored_when_any_binary_is_wrong() -> TestResult {
    let (state, app) = setup();
    let mut nameless = cli_file(FRAMEWORK_UUID, " ");
    nameless["architecture"] = json!("arm64");
    let mut no_architecture = cli_file(FRAMEWORK_UUID, "CartKit");
    no_architecture
        .as_object_mut()
        .ok_or("not an object")?
        .remove("architecture");
    let mut not_a_table = cli_file(FRAMEWORK_UUID, "CartKit");
    not_a_table["symbols"] = json!("1 main");
    let mut not_text = cli_file(FRAMEWORK_UUID, "CartKit");
    not_text["symbols"] = json!([1, "main"]);
    let cases = [
        (
            cli_file("nope", "CartKit"),
            "Symbol file 2 has no binary UUID: 32 hexadecimal digits, with or without dashes."
                .to_string(),
        ),
        (
            json!("not an object"),
            "Symbol file 2 has no binary UUID: 32 hexadecimal digits, with or without dashes."
                .to_string(),
        ),
        (
            nameless,
            "Symbol file 2 needs its binaryName and architecture.".to_string(),
        ),
        (
            no_architecture,
            "Symbol file 2 needs its binaryName and architecture.".to_string(),
        ),
        (
            not_a_table,
            format!("The symbols of CartKit ({FRAMEWORK_UUID}) are not a table the OneUptime CLI writes. Upload them again with the CLI, or upload the dSYM itself."),
        ),
        (
            not_text,
            format!("The symbols of CartKit ({FRAMEWORK_UUID}) are not a table the OneUptime CLI writes. Upload them again with the CLI, or upload the dSYM itself."),
        ),
    ];
    for (file, message) in cases {
        let sent = upload_json(
            &app,
            &json!({ "symbolFiles": [cli_file(APP_UUID, "MyApp"), file] }),
        )
        .await?;
        assert_eq!(sent.status, StatusCode::BAD_REQUEST);
        // Node's next(err): the refusal is in "error".
        assert_eq!(sent.body, json!({ "error": message }));
        assert!(state.dsyms.find("proj-1", APP_UUID).is_none());
    }
    Ok(())
}

#[tokio::test]
async fn an_upload_without_symbol_files_is_told_what_to_send() -> TestResult {
    let (state, app) = setup();
    let too_many: Vec<Value> = (0..=MAX_DSYM_FILES_PER_REQUEST)
        .map(|_| cli_file(APP_UUID, "MyApp"))
        .collect();
    let refusals = [
        (json!({}), NO_SYMBOL_FILES_MESSAGE.to_string()),
        (
            json!({ "symbolFiles": [] }),
            NO_SYMBOL_FILES_MESSAGE.to_string(),
        ),
        (
            json!({ "symbolFiles": "MyApp" }),
            NO_SYMBOL_FILES_MESSAGE.to_string(),
        ),
        (
            json!([cli_file(APP_UUID, "MyApp")]),
            NO_SYMBOL_FILES_MESSAGE.to_string(),
        ),
        (
            json!({ "symbolFiles": too_many }),
            format!(
                "At most {MAX_DSYM_FILES_PER_REQUEST} symbol files can be uploaded in one request."
            ),
        ),
    ];
    for (body, message) in refusals {
        let sent = upload_json(&app, &body).await?;
        assert_eq!(sent.status, StatusCode::BAD_REQUEST);
        assert_eq!(sent.body, json!({ "error": message }));
    }

    // A body that does not say it is JSON is not read as JSON.
    let body = json!({ "symbolFiles": [cli_file(APP_UUID, "MyApp")] }).to_string();
    for content_type in ["text/plain", "application/jsonx"] {
        let sent = upload(&app, "build-key", content_type, body.clone()).await?;
        assert_eq!(sent.status, StatusCode::BAD_REQUEST);
        assert_eq!(sent.body["error"], NO_SYMBOL_FILES_MESSAGE);
    }
    let empty = upload(&app, "build-key", "application/json", "").await?;
    assert_eq!(empty.body["error"], NO_SYMBOL_FILES_MESSAGE);

    // JSON that does not parse, or whose top level is no object or array.
    for body in ["{bad", "42", "\"text\""] {
        let sent = upload(&app, "build-key", "application/json", body).await?;
        assert_eq!(sent.status, StatusCode::BAD_REQUEST);
        assert_eq!(sent.body, json!({ "error": INVALID_JSON_MESSAGE }));
    }
    assert!(state.dsyms.find("proj-1", APP_UUID).is_none());
    Ok(())
}

#[tokio::test]
async fn dsym_files_sent_as_parts_are_refused_until_this_server_reads_them() -> TestResult {
    let (state, app) = setup();
    let with_file = "--d1\r\nContent-Disposition: form-data; name=\"appName\"\r\n\r\nios-app\r\n\
                     --d1\r\nContent-Disposition: form-data; name=\"dsym\"; filename=\"MyApp\"\r\n\r\nDATA\r\n--d1--\r\n";
    let sent = upload(
        &app,
        "build-key",
        "multipart/form-data; boundary=d1",
        with_file,
    )
    .await?;
    assert_eq!(sent.status, StatusCode::NOT_IMPLEMENTED);
    assert_eq!(sent.body, json!({ "error": DSYM_PARTS_NOT_READ_MESSAGE }));

    // Text fields alone hold no symbol files.
    let fields_only =
        "--d1\r\nContent-Disposition: form-data; name=\"appName\"\r\n\r\nios-app\r\n--d1--\r\n";
    let sent = upload(
        &app,
        "build-key",
        "multipart/form-data; boundary=d1",
        fields_only,
    )
    .await?;
    assert_eq!(sent.status, StatusCode::BAD_REQUEST);
    assert_eq!(sent.body["error"], NO_SYMBOL_FILES_MESSAGE);

    let unreadable = upload(&app, "build-key", "multipart/form-data", "--x--").await?;
    assert_eq!(unreadable.status, StatusCode::BAD_REQUEST);
    assert!(format!("{:?}", state.dsyms).contains("dsyms: 0"));
    Ok(())
}

#[tokio::test]
async fn only_an_unpinned_server_key_uploads_dsyms() -> TestResult {
    let (state, app) = setup();
    let body = json!({ "symbolFiles": [cli_file(APP_UUID, "MyApp")] }).to_string();

    // The key an app ships with, pinned to one service, would let it name
    // the frames of every app in the project.
    let pinned = upload(&app, "app-key", "application/json", body.clone()).await?;
    assert_eq!(pinned.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(pinned.body, json!({ "error": PINNED_KEY_DSYM_REFUSAL }));

    let browser = upload(&app, "web-key", "application/json", body.clone()).await?;
    assert_eq!(browser.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        browser.body["message"],
        "A browser ingestion key cannot be used for dSYM upload. Use a server ingestion key."
    );
    let mobile = upload(&app, "mob-key", "application/json", body.clone()).await?;
    assert_eq!(mobile.status, StatusCode::UNPROCESSABLE_ENTITY);
    let unknown = upload(&app, "no-such-key", "application/json", body).await?;
    assert!(unknown.status.is_client_error());
    assert!(state.dsyms.find("proj-1", APP_UUID).is_none());

    // With ingestion turned off, Node answers an empty success and keeps nothing.
    state.shedding.set_ingestion_disabled(true);
    let off = upload_json(
        &app,
        &json!({ "symbolFiles": [cli_file(APP_UUID, "MyApp")] }),
    )
    .await?;
    assert_eq!((off.status, off.body), (StatusCode::OK, json!({})));
    assert!(state.dsyms.find("proj-1", APP_UUID).is_none());
    Ok(())
}

#[tokio::test]
async fn a_stripped_binary_is_left_out_beside_the_others_and_refused_alone() -> TestResult {
    let (state, app) = setup();
    let mut stripped = cli_file(FRAMEWORK_UUID, "CartKit");
    stripped["symbols"] = json!("oneuptime-apple-symbols 1\n1100");
    let beside = upload_json(
        &app,
        &json!({ "symbolFiles": [stripped.clone(), cli_file(APP_UUID, "MyApp"), stripped.clone()] }),
    )
    .await?;
    assert_eq!(beside.status, StatusCode::OK);
    assert_eq!(beside.body["dsyms"].as_array().map(Vec::len), Some(1));
    assert!(state.dsyms.find("proj-1", FRAMEWORK_UUID).is_none());

    let alone = upload_json(&app, &json!({ "symbolFiles": [stripped] })).await?;
    assert_eq!(alone.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        alone.body["error"],
        format!("There are no function symbols in CartKit ({FRAMEWORK_UUID}): a binary stripped before its dSYM is made leaves none.")
    );
    Ok(())
}

#[test]
fn names_are_cut_where_node_cuts_them() -> TestResult {
    // 99 code units, then a character of two: the half that fits is U+FFFD.
    let long_name = format!("{}\u{1F600}", "a".repeat(99));
    let mut file = cli_file(APP_UUID, &long_name);
    file["architecture"] = json!(format!(" {} ", "b".repeat(120)));
    let read = read_symbol_files_from_json(&json!({ "symbolFiles": [file] }))?;
    let file = read.first().ok_or("nothing read")?;
    assert_eq!(file.binary_name, format!("{}\u{fffd}", "a".repeat(99)));
    assert_eq!(file.architecture, "b".repeat(100));

    let store = DsymStore::new();
    let row = store.replace_symbol_file("proj-1", file, Some(&"c".repeat(150)));
    assert_eq!(row.binary_name, file.binary_name);
    assert_eq!(row.app_name, Some("c".repeat(100)));
    Ok(())
}

#[test]
fn uuids_are_read_as_node_reads_them() {
    let canonical = Some(APP_UUID.to_string());
    for written in [
        APP_UUID,
        "0a1b2c3d4e5f60718293a4b5c6d7e8f9",
        "{0A1B2C3D-4E5F-6071-8293-A4B5C6D7E8F9}",
        " 0A1B2C3D 4E5F 6071 8293 A4B5C6D7E8F9\t",
        "\u{feff}0a1b2c3d-4e5f-6071-8293-a4b5c6d7e8f9\u{3000}",
    ] {
        assert_eq!(normalize_apple_debug_id(written), canonical, "{written}");
    }
    for not_one in [
        "",
        "0A1B2C3D-4E5F-6071-8293-A4B5C6D7E8F",
        "0A1B2C3D-4E5F-6071-8293-A4B5C6D7E8F90",
        "0G1B2C3D-4E5F-6071-8293-A4B5C6D7E8F9",
        "0A1B2C3D_4E5F_6071_8293_A4B5C6D7E8F9",
        "０A1B2C3D-4E5F-6071-8293-A4B5C6D7E8F",
    ] {
        assert_eq!(normalize_apple_debug_id(not_one), None, "{not_one}");
    }
}

#[test]
fn a_table_is_written_as_encode_apple_symbols_writes_it() {
    // Out of order, a duplicate offset (the first given is kept), a name over
    // two lines, an empty name and an offset past every safe integer.
    let symbols = [
        (0x1040, "_helper"),
        (0x1000, "_main"),
        (0x1040, "_shadowed"),
        (0x1080, "multi\r\n\nline"),
        (0x10c0, ""),
        (1u64 << 53, "_unsafe"),
    ];
    assert_eq!(
        encode_apple_symbols(0x2000, symbols),
        "oneuptime-apple-symbols 1\n2000\n1000 _main\n40 _helper\n40 multi line"
    );
    let long_name = format!("{}\u{1F600}", "n".repeat(4095));
    let table = encode_apple_symbols(0, [(0, long_name.as_str())]);
    assert!(table.ends_with(&format!("\n0 {}\u{fffd}", "n".repeat(4095))));
    assert_eq!(count_stored_apple_symbols(&table), 1);
    assert_eq!(
        count_stored_apple_symbols("oneuptime-apple-symbols 1\n0"),
        0
    );
    assert_eq!(count_stored_apple_symbols("oneuptime-apple-symbols 1"), 0);
    assert_eq!(count_stored_apple_symbols("something else\n0\n1 a"), 0);
}

#[test]
fn a_table_is_read_as_decode_apple_symbols_reads_it() -> TestResult {
    let read = |text: &str| decode_apple_symbols(text);
    let table = |text_end_offset: u64, symbols: &[(u64, &str)]| AppleSymbolTable {
        offsets: symbols.iter().map(|(offset, _)| *offset).collect(),
        names: symbols
            .iter()
            .map(|(_, name)| (*name).to_string())
            .collect(),
        text_end_offset,
    };
    assert_eq!(
        read(APP_TABLE),
        Some(table(0x2000, &[(0x1000, "_main"), (0x1040, "_helper")]))
    );

    // Not a table at all.
    for not_one in [
        "",
        "oneuptime-apple-symbols 1",
        "oneuptime-apple-symbols 2\n0",
        "oneuptime-apple-symbols 1\nzz",
        "oneuptime-apple-symbols 1\n-1",
        "oneuptime-apple-symbols 1\n0x",
        &format!("oneuptime-apple-symbols 1\n{}", "f".repeat(257)),
    ] {
        assert_eq!(read(not_one), None, "{not_one:?}");
    }

    // What parseInt(text, 16) reads of where the text ends.
    for (written, text_end_offset) in [
        ("-0", 0),
        ("+10", 0x10),
        ("0X1f", 0x1f),
        ("\t 7g", 7),
        (&format!("{}1", "0".repeat(300)), 1),
        (&"f".repeat(40), u64::MAX),
    ] {
        let text = format!("oneuptime-apple-symbols 1\n{written}");
        assert_eq!(
            read(&text).map(|t| t.text_end_offset),
            Some(text_end_offset),
            "{written:?}"
        );
    }

    // Reading stops at the first line that is no symbol; empty lines are passed over.
    let header = "oneuptime-apple-symbols 1\n0\n";
    for (lines, symbols) in [
        ("-0 first\n\n1 second", vec![(0, "first"), (1, "second")]),
        ("0x10 a b c\n+2 d", vec![(0x10, "a b c"), (0x12, "d")]),
        ("1 a\n0 zero", vec![(1, "a")]),
        ("1 a\n\n0 zero", vec![(1, "a")]),
        ("1 a\nnospace\n2 b", vec![(1, "a")]),
        ("1 a\n trailing\n2 b", vec![(1, "a")]),
        ("1 a\n2 \n3 b", vec![(1, "a")]),
        ("1 a\n-2 b", vec![(1, "a")]),
        ("1 a\nzz b", vec![(1, "a")]),
        ("1 a\n1fffffffffffff b", vec![(1, "a")]),
        ("1fffffffffffff top", vec![(0x1f_ffff_ffff_ffff, "top")]),
        ("1 a\r\n2 b\r", vec![(1, "a\r"), (3, "b\r")]),
    ] {
        let text = format!("{header}{lines}");
        let read = read(&text).ok_or("not read")?;
        assert_eq!(read, table(0, &symbols), "{lines:?}");
    }
    Ok(())
}

#[test]
fn a_table_holds_at_most_so_many_symbols() -> TestResult {
    let mut text = String::from("oneuptime-apple-symbols 1\n0");
    for _ in 0..=MAX_APPLE_SYMBOLS {
        text.push_str("\n1 f");
    }
    let table = decode_apple_symbols(&text).ok_or("not read")?;
    assert_eq!(table.offsets.len(), MAX_APPLE_SYMBOLS);

    let offsets: Vec<u64> = (0..=MAX_APPLE_SYMBOLS as u64).collect();
    let written = encode_apple_symbols(0, offsets.iter().map(|&offset| (offset, "f")));
    assert_eq!(count_stored_apple_symbols(&written), MAX_APPLE_SYMBOLS);
    Ok(())
}

#[test]
fn a_frame_is_named_by_the_symbol_it_falls_in() {
    let table = AppleSymbolTable {
        offsets: vec![0x1000, 0x1040],
        names: vec!["_main".to_string(), "_helper".to_string()],
        text_end_offset: 0x2000,
    };
    let named =
        |offset| lookup_apple_symbol(&table, offset).map(|found| (found.name, found.symbol_offset));
    assert_eq!(named(0xfff), None);
    assert_eq!(named(0x1000), Some(("_main".to_string(), 0)));
    assert_eq!(named(0x103f), Some(("_main".to_string(), 0x3f)));
    assert_eq!(named(0x1fff), Some(("_helper".to_string(), 0xfbf)));
    assert_eq!(named(0x2000), None);
    let unbounded = AppleSymbolTable {
        text_end_offset: 0,
        ..table.clone()
    };
    assert_eq!(
        lookup_apple_symbol(&unbounded, 0x9000).map(|found| found.name),
        Some("_helper".to_string())
    );
    let empty = AppleSymbolTable {
        offsets: Vec::new(),
        names: Vec::new(),
        text_end_offset: 0,
    };
    assert_eq!(lookup_apple_symbol(&empty, 0), None);
}
