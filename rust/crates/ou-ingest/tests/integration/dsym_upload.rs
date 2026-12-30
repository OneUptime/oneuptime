//! `POST /dsyms/v1/upload`, held to what Node's DsymIngestAPI tests ask of it
//! (`App/Tests/Telemetry/DsymIngestAPI.test.ts`), and the symbol tables it
//! keeps to `Common/Utils/Telemetry/AppleSymbols.ts`.

use axum::body::Body;
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use flate2::write::DeflateEncoder;
use flate2::{Compression, Crc};
use http_body_util::BodyExt;
use ou_db_pg::testing::fresh_pool;
use ou_ingest::auth::{KeyType, TelemetryKeyPolicy, TelemetryState};
use ou_ingest::dsym::{
    count_stored_apple_symbols, decode_apple_symbols, encode_apple_symbols, lookup_apple_symbol,
    normalize_apple_debug_id, read_symbol_files_from_json, upload_dsyms, upload_dsyms_async,
    AppleSymbolMatch, AppleSymbolTable, DsymStore, DsymStoreBackend, DsymStoreError, DsymUpload,
    DsymUploadWorker, PgDsymStore, StoredAppleSymbolFile, TelemetryDsym, UploadedDsymPart,
    DSYM_UPLOAD_BUSY_RETRY_AFTER_SECS, INVALID_JSON_MESSAGE, MAX_APPLE_SYMBOLS,
    MAX_DSYM_FILES_PER_REQUEST, MAX_DSYM_SYMBOLS_SIZE_IN_BYTES, NO_SYMBOL_FILES_MESSAGE,
    PINNED_KEY_DSYM_REFUSAL,
};
use ou_ingest::dsym_zip::{
    ZipLimits, DSYM_UPLOAD_MAX_ZIP_ENTRY_BYTES, DSYM_UPLOAD_MAX_ZIP_TOTAL_BYTES,
    DSYM_UPLOAD_ZIP_LIMITS,
};
use ou_ingest::secondary;
use serde_json::{json, Value};
use std::io::Write;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;
use uuid::Uuid;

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
    headers: HeaderMap,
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
    let headers = response.headers().clone();
    let bytes = response.into_body().collect().await?.to_bytes();
    let body = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)?
    };
    Ok(Upload {
        status,
        headers,
        body,
    })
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
async fn dsym_files_sent_as_invalid_parts_are_refused_with_bad_request() -> TestResult {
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
    assert_eq!(sent.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        sent.body,
        json!({ "error": "MyApp is neither a dSYM's DWARF file nor a zip of dSYMs." })
    );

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

/// #20733.
#[tokio::test]
async fn an_upload_of_too_many_symbol_files_is_told_how_many_it_may_hold() -> TestResult {
    let (state, _) = setup();
    let set_lower = state.clone().with_upload_max_files_per_request(2);
    for (state, most) in [(state, 50), (set_lower, 2)] {
        let files = vec![("dsym", "MyApp", &b"DATA"[..]); most + 1];
        let sent = upload(
            &secondary::router(state),
            "build-key",
            "multipart/form-data; boundary=d1",
            multipart_body("d1", Some("ios-app"), &files),
        )
        .await?;
        assert_eq!(sent.status, StatusCode::PAYLOAD_TOO_LARGE);
        let said = format!(
            "At most {most} files can be uploaded in one request. Split the upload across requests."
        );
        assert_eq!(sent.body, json!({ "error": said }));
    }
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

// ============================================================================
// #13881 Multipart DWARF, Universal Mach-O, Zip, Zip Limits, 429, and 64 MiB Cap
// ============================================================================

const CPU_TYPE_ARM64: u32 = 0x0100_000c;
const CPU_TYPE_X86_64: u32 = 0x0100_0007;
const PURE_INSTRUCTIONS: u32 = 0x8000_0400;
const TEXT_BASE: u64 = 0x1_0000_0000;

fn uuid_bytes(uuid: &str) -> [u8; 16] {
    let hex: Vec<u8> = uuid.bytes().filter(|b| *b != b'-').collect();
    let mut out = [0u8; 16];
    for (idx, slot) in out.iter_mut().enumerate() {
        let pair = std::str::from_utf8(&hex[idx * 2..idx * 2 + 2]).unwrap_or("00");
        *slot = u8::from_str_radix(pair, 16).unwrap_or_default();
    }
    out
}

/// Builds a valid 64-bit little-endian thin Mach-O dSYM binary for `cpu_type` and `uuid`.
fn build_thin_mach_o_64(uuid: &str, cpu_type: u32, symbols: &[(&str, u64, bool)]) -> Vec<u8> {
    let mut out = Vec::new();
    let header_size = 32usize;
    let uuid_cmd_size = 24usize;
    let seg_cmd_size = 72 + 80; // __TEXT with 1 section (__text)
    let symtab_cmd_size = 24usize;
    let commands_size = uuid_cmd_size + seg_cmd_size + symtab_cmd_size;
    let symtab_offset = header_size + commands_size;

    // mach_header_64
    out.extend_from_slice(&0xfeed_facf_u32.to_le_bytes());
    out.extend_from_slice(&cpu_type.to_le_bytes());
    out.extend_from_slice(&0_u32.to_le_bytes()); // cpusubtype
    out.extend_from_slice(&0xa_u32.to_le_bytes()); // MH_DSYM
    out.extend_from_slice(&3_u32.to_le_bytes()); // ncmds
    out.extend_from_slice(&(commands_size as u32).to_le_bytes());
    out.extend_from_slice(&0_u32.to_le_bytes()); // flags
    out.extend_from_slice(&0_u32.to_le_bytes()); // reserved

    // LC_UUID
    out.extend_from_slice(&0x1b_u32.to_le_bytes());
    out.extend_from_slice(&(uuid_cmd_size as u32).to_le_bytes());
    out.extend_from_slice(&uuid_bytes(uuid));

    // LC_SEGMENT_64 (__TEXT)
    out.extend_from_slice(&0x19_u32.to_le_bytes());
    out.extend_from_slice(&(seg_cmd_size as u32).to_le_bytes());
    let mut seg_name = [0u8; 16];
    seg_name[..6].copy_from_slice(b"__TEXT");
    out.extend_from_slice(&seg_name);
    out.extend_from_slice(&TEXT_BASE.to_le_bytes()); // vmaddr
    out.extend_from_slice(&0x1_0000_u64.to_le_bytes()); // vmsize
    out.extend_from_slice(&0_u64.to_le_bytes()); // fileoff
    out.extend_from_slice(&0_u64.to_le_bytes()); // filesize
    out.extend_from_slice(&5_u32.to_le_bytes()); // maxprot
    out.extend_from_slice(&5_u32.to_le_bytes()); // initprot
    out.extend_from_slice(&1_u32.to_le_bytes()); // nsects
    out.extend_from_slice(&0_u32.to_le_bytes()); // flags

    // section_64 (__text)
    let mut sec_name = [0u8; 16];
    sec_name[..6].copy_from_slice(b"__text");
    out.extend_from_slice(&sec_name);
    out.extend_from_slice(&seg_name);
    out.extend_from_slice(&(TEXT_BASE + 0x4000).to_le_bytes()); // addr
    out.extend_from_slice(&0x1000_u64.to_le_bytes()); // size
    for _ in 0..4 {
        out.extend_from_slice(&0_u32.to_le_bytes());
    }
    out.extend_from_slice(&PURE_INSTRUCTIONS.to_le_bytes());
    for _ in 0..3 {
        out.extend_from_slice(&0_u32.to_le_bytes());
    }

    // Build string table + nlist_64 table
    let mut strings = vec![0u8];
    let mut str_indexes = Vec::with_capacity(symbols.len());
    for (name, _, _) in symbols {
        str_indexes.push(strings.len() as u32);
        strings.extend_from_slice(name.as_bytes());
        strings.push(0);
    }
    let strings_offset = symtab_offset + symbols.len() * 16;

    // LC_SYMTAB
    out.extend_from_slice(&0x2_u32.to_le_bytes());
    out.extend_from_slice(&(symtab_cmd_size as u32).to_le_bytes());
    out.extend_from_slice(&(symtab_offset as u32).to_le_bytes());
    out.extend_from_slice(&(symbols.len() as u32).to_le_bytes());
    out.extend_from_slice(&(strings_offset as u32).to_le_bytes());
    out.extend_from_slice(&(strings.len() as u32).to_le_bytes());

    for ((_, offset, external), strx) in symbols.iter().zip(str_indexes) {
        out.extend_from_slice(&strx.to_le_bytes());
        out.push(0x0e | u8::from(*external)); // N_SECT | optional N_EXT
        out.push(1); // section 1 (__text)
        out.extend_from_slice(&0_u16.to_le_bytes());
        out.extend_from_slice(&(TEXT_BASE + offset).to_le_bytes());
    }
    out.extend_from_slice(&strings);
    out
}

fn build_universal_mach_o(slices: &[(u32, u32, Vec<u8>)]) -> Vec<u8> {
    let mut offset = (8 + 20 * slices.len()).next_multiple_of(16);
    let mut out = Vec::new();
    out.extend_from_slice(&0xcafe_babe_u32.to_be_bytes());
    out.extend_from_slice(&(slices.len() as u32).to_be_bytes());
    let mut placed = Vec::new();
    for (cpu_type, cpu_subtype, bytes) in slices {
        out.extend_from_slice(&cpu_type.to_be_bytes());
        out.extend_from_slice(&cpu_subtype.to_be_bytes());
        out.extend_from_slice(&(offset as u32).to_be_bytes());
        out.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
        out.extend_from_slice(&4_u32.to_be_bytes());
        placed.push((offset, bytes));
        offset = (offset + bytes.len()).next_multiple_of(16);
    }
    for (at, bytes) in placed {
        out.resize(at, 0);
        out.extend_from_slice(bytes);
    }
    out
}

fn build_zip(entries: &[(&str, &[u8], bool)]) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for &(name, data, deflate) in entries {
        let local_offset = out.len() as u32;
        let mut crc = Crc::new();
        crc.update(data);
        let crc_sum = crc.sum();
        let (method, payload): (u16, Vec<u8>) = if deflate {
            let mut enc = DeflateEncoder::new(Vec::new(), Compression::fast());
            enc.write_all(data)?;
            (8, enc.finish()?)
        } else {
            (0, data.to_vec())
        };
        let name_bytes = name.as_bytes();
        // Local file header
        out.extend_from_slice(&0x0403_4b50_u32.to_le_bytes());
        out.extend_from_slice(&20_u16.to_le_bytes());
        out.extend_from_slice(&0x0800_u16.to_le_bytes()); // UTF-8
        out.extend_from_slice(&method.to_le_bytes());
        out.extend_from_slice(&0_u32.to_le_bytes());
        out.extend_from_slice(&crc_sum.to_le_bytes());
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        out.extend_from_slice(&0_u16.to_le_bytes());
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(&payload);

        // Central directory entry
        central.extend_from_slice(&0x0201_4b50_u32.to_le_bytes());
        central.extend_from_slice(&20_u16.to_le_bytes());
        central.extend_from_slice(&20_u16.to_le_bytes());
        central.extend_from_slice(&0x0800_u16.to_le_bytes());
        central.extend_from_slice(&method.to_le_bytes());
        central.extend_from_slice(&0_u32.to_le_bytes());
        central.extend_from_slice(&crc_sum.to_le_bytes());
        central.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        central.extend_from_slice(&0_u16.to_le_bytes()); // extra
        central.extend_from_slice(&0_u16.to_le_bytes()); // comment
        central.extend_from_slice(&0_u16.to_le_bytes()); // disk
        central.extend_from_slice(&0_u16.to_le_bytes()); // internal attrs
        central.extend_from_slice(&0_u32.to_le_bytes()); // external attrs
        central.extend_from_slice(&local_offset.to_le_bytes());
        central.extend_from_slice(name_bytes);
    }
    let cd_offset = out.len() as u32;
    let cd_size = central.len() as u32;
    out.extend_from_slice(&central);
    // End of central directory
    out.extend_from_slice(&0x0605_4b50_u32.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    Ok(out)
}

fn multipart_body(
    boundary: &str,
    app_name: Option<&str>,
    files: &[(&str, &str, &[u8])],
) -> Vec<u8> {
    let mut out = Vec::new();
    if let Some(name) = app_name {
        out.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"appName\"\r\n\r\n{name}\r\n"
            )
            .as_bytes(),
        );
    }
    for &(field, filename, bytes) in files {
        out.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{field}\"; filename=\"{filename}\"\r\nContent-Type: application/octet-stream\r\n\r\n"
            )
            .as_bytes(),
        );
        out.extend_from_slice(bytes);
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    out
}

#[tokio::test]
async fn multipart_thin_universal_and_zipped_dsyms_are_parsed_and_symbolicated() -> TestResult {
    assert_eq!(DSYM_UPLOAD_MAX_ZIP_ENTRY_BYTES, 256 * 1024 * 1024);
    assert_eq!(DSYM_UPLOAD_MAX_ZIP_TOTAL_BYTES, 512 * 1024 * 1024);
    assert_eq!(DSYM_UPLOAD_ZIP_LIMITS.max_entry_bytes, 256 * 1024 * 1024);
    assert_eq!(DSYM_UPLOAD_ZIP_LIMITS.max_total_bytes, 512 * 1024 * 1024);

    let (state, app) = setup();

    // 1. Raw thin Mach-O DWARF file sent as multipart part with appName.
    let app_mach_o = build_thin_mach_o_64(
        APP_UUID,
        CPU_TYPE_ARM64,
        &[
            ("_main", 0x4000, true),
            ("_checkout", 0x4080, true),
            ("_$s5MyApp4runyyF", 0x4100, true),
        ],
    );
    let body = multipart_body(
        "ds1",
        Some(" storefront-ios "),
        &[("dsym", "MyApp", &app_mach_o)],
    );
    let sent = upload(&app, "build-key", "multipart/form-data; boundary=ds1", body).await?;
    assert_eq!(sent.status, StatusCode::OK, "{}", sent.body);
    assert_eq!(sent.body["appName"], "storefront-ios");
    assert_eq!(sent.body["dsyms"][0]["debugId"], APP_UUID);
    assert_eq!(sent.body["dsyms"][0]["binaryName"], "MyApp");
    assert_eq!(sent.body["dsyms"][0]["architecture"], "arm64");
    assert_eq!(sent.body["dsyms"][0]["symbolCount"], 3);

    let tables = state.dsyms.find_symbol_tables("proj-1", &[APP_UUID]);
    let table = tables.get(APP_UUID).ok_or("missing stored table")?;
    assert_eq!(
        lookup_apple_symbol(table, 0x4088),
        Some(AppleSymbolMatch {
            name: "checkout".to_string(),
            symbol_offset: 8,
        })
    );

    // 2. Universal (fat) Mach-O file containing arm64 + x86_64 slices.
    let x86_uuid = "22222222-3333-4444-5555-666666666666";
    let arm_slice = build_thin_mach_o_64(
        FRAMEWORK_UUID,
        CPU_TYPE_ARM64,
        &[("_kitInit", 0x4000, true)],
    );
    let x86_slice =
        build_thin_mach_o_64(x86_uuid, CPU_TYPE_X86_64, &[("_kitInitX86", 0x4010, true)]);
    let fat = build_universal_mach_o(&[
        (CPU_TYPE_ARM64, 0, arm_slice),
        (CPU_TYPE_X86_64, 0, x86_slice),
    ]);
    let body = multipart_body("ds2", Some("fat-app"), &[("dsym", "CartKit", &fat)]);
    let sent = upload(&app, "build-key", "multipart/form-data; boundary=ds2", body).await?;
    assert_eq!(sent.status, StatusCode::OK, "{}", sent.body);
    assert_eq!(sent.body["dsyms"].as_array().map(Vec::len), Some(2));
    assert!(state.dsyms.find("proj-1", FRAMEWORK_UUID).is_some());
    assert!(state.dsyms.find("proj-1", x86_uuid).is_some());

    // 3. Zip archive of .dSYM bundles (deflated + stored) with __MACOSX and hidden ._ files ignored.
    let zip_uuid = "33333333-4444-5555-6666-777777777777";
    let zip_mach_o = build_thin_mach_o_64(zip_uuid, CPU_TYPE_ARM64, &[("_zipFunc", 0x4020, true)]);
    let archive = build_zip(&[
        (
            "__MACOSX/App.app.dSYM/Contents/Resources/DWARF/._App",
            b"not mach-o",
            false,
        ),
        (
            "App.app.dSYM/Contents/Resources/DWARF/._App",
            b"not mach-o",
            false,
        ),
        ("App.app.dSYM/Contents/Info.plist", b"<plist/>", false),
        (
            "App.app.dSYM/Contents/Resources/DWARF/ZippedApp",
            &zip_mach_o,
            true,
        ),
    ])?;
    let body = multipart_body("ds3", Some("zip-ios"), &[("file", "dSYMs.zip", &archive)]);
    let sent = upload(&app, "build-key", "multipart/form-data; boundary=ds3", body).await?;
    assert_eq!(sent.status, StatusCode::OK, "{}", sent.body);
    assert_eq!(sent.body["dsyms"][0]["debugId"], zip_uuid);
    assert_eq!(sent.body["dsyms"][0]["binaryName"], "ZippedApp");
    assert_eq!(sent.body["dsyms"][0]["symbolCount"], 1);

    // 4. Empty part and zip without DWARF entries are refused with exact Node messages.
    let empty_part = multipart_body("ds4", None, &[("dsym", "EmptyApp", b"")]);
    let sent = upload(
        &app,
        "build-key",
        "multipart/form-data; boundary=ds4",
        empty_part,
    )
    .await?;
    assert_eq!(sent.status, StatusCode::BAD_REQUEST);
    assert_eq!(sent.body, json!({ "error": "EmptyApp is empty." }));

    let empty_zip = build_zip(&[("README.txt", b"no dsym here", false)])?;
    let no_dwarf = multipart_body("ds5", None, &[("file", "Empty.zip", &empty_zip)]);
    let sent = upload(
        &app,
        "build-key",
        "multipart/form-data; boundary=ds5",
        no_dwarf,
    )
    .await?;
    assert_eq!(sent.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        sent.body,
        json!({
            "error": "Empty.zip holds no binary with a UUID and function symbols. Upload the .dSYM's DWARF file, or a zip of .dSYM bundles."
        })
    );
    Ok(())
}

#[tokio::test]
async fn multipart_zip_limits_and_pg_dsym_64_mib_cap_are_enforced() -> TestResult {
    // 1. Tight zip limits reject oversized deflated entries cleanly with HTTP 400.
    let (mut state, store, _, _, _) = TelemetryState::in_memory();
    store.upsert_key(TelemetryKeyPolicy::server("k1", "proj-1", "tight-key"));
    state.dsym_worker = Arc::new(DsymUploadWorker::with_config(
        8,
        Duration::from_secs(30),
        DSYM_UPLOAD_BUSY_RETRY_AFTER_SECS,
        ZipLimits {
            max_entry_bytes: 128,
            max_total_bytes: 256,
        },
    ));
    let app = secondary::router(state);
    let big_mach_o = build_thin_mach_o_64(APP_UUID, CPU_TYPE_ARM64, &[("_main", 0x4000, true)]);
    assert!(big_mach_o.len() > 128);
    let archive = build_zip(&[(
        "MyApp.app.dSYM/Contents/Resources/DWARF/MyApp",
        &big_mach_o,
        true,
    )])?;
    let body = multipart_body("lim1", None, &[("file", "Big.zip", &archive)]);
    let sent = upload(
        &app,
        "tight-key",
        "multipart/form-data; boundary=lim1",
        body,
    )
    .await?;
    assert_eq!(sent.status, StatusCode::BAD_REQUEST);
    assert!(
        sent.body["error"]
            .as_str()
            .is_some_and(|m| m.contains("more than the 128 OneUptime reads from one zip entry")),
        "got: {}",
        sent.body
    );

    // 2. Live PostgreSQL PgDsymStore: persists multipart upload AND enforces 64 MiB symbol-table cap!
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'dSYM Proj', $2)"#,
    )
    .bind(project_id)
    .bind(format!("dsym-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    let pg_store = Arc::new(PgDsymStore::new(pool.clone()));

    // Multipart upload persisted straight into PostgreSQL TelemetryDsym.
    let (mut pg_state, pg_keys, _, _, _) = TelemetryState::in_memory();
    pg_keys.upsert_key(TelemetryKeyPolicy::server(
        "k-pg",
        project_id.to_string(),
        "pg-build-key",
    ));
    pg_state.dsym_store = Some(pg_store.clone());
    let pg_app = secondary::router(pg_state);
    let mp = multipart_body("pg1", Some("prod-ios"), &[("file", "dSYMs.zip", &archive)]);
    let resp = upload(
        &pg_app,
        "pg-build-key",
        "multipart/form-data; boundary=pg1",
        mp,
    )
    .await?;
    assert_eq!(resp.status, StatusCode::OK, "{}", resp.body);
    assert_eq!(resp.headers.get(header::RETRY_AFTER), None);

    let persisted = pg_store
        .find(&project_id.to_string(), APP_UUID)
        .await?
        .ok_or("dSYM not stored in PostgreSQL")?;
    assert_eq!(persisted.app_name.as_deref(), Some("prod-ios"));
    assert_eq!(persisted.binary_name, "MyApp");
    assert_eq!(persisted.symbol_count, 1);

    // 64 MiB + 1 byte symbol table is rejected by PgDsymStore::replace_symbol_file with BadData.
    let mut oversized = String::from("oneuptime-apple-symbols 1\nffff\n1 ");
    oversized.push_str(&"a".repeat(MAX_DSYM_SYMBOLS_SIZE_IN_BYTES));
    assert!(oversized.len() > MAX_DSYM_SYMBOLS_SIZE_IN_BYTES);
    let bad_file = StoredAppleSymbolFile {
        debug_id: FRAMEWORK_UUID.to_string(),
        architecture: "arm64".to_string(),
        binary_name: "HugeApp".to_string(),
        symbols: oversized,
        symbol_count: 1,
    };
    let err = pg_store
        .replace_symbol_file(&project_id.to_string(), &bad_file, None)
        .await;
    match err {
        Err(DsymStoreError::BadData(msg)) => {
            assert_eq!(
                msg,
                "The dSYM's symbols are too large: at most 64\u{00A0}MB are kept per binary."
            );
        }
        other => {
            return Err(format!("expected BadData for >64 MiB symbol table, got {other:?}").into());
        }
    }
    assert!(pg_store
        .find(&project_id.to_string(), FRAMEWORK_UUID)
        .await?
        .is_none());
    Ok(())
}

#[derive(Debug)]
struct FailingDsymStore {
    bad_data: bool,
}

#[async_trait::async_trait]
impl DsymStoreBackend for FailingDsymStore {
    async fn replace_symbol_file(
        &self,
        _project_id: &str,
        _file: &StoredAppleSymbolFile,
        _app_name: Option<&str>,
    ) -> Result<TelemetryDsym, DsymStoreError> {
        if self.bad_data {
            Err(DsymStoreError::BadData("too big".to_string()))
        } else {
            Err(DsymStoreError::Database("pg down".to_string()))
        }
    }

    async fn find(
        &self,
        _project_id: &str,
        _debug_id: &str,
    ) -> Result<Option<TelemetryDsym>, DsymStoreError> {
        Ok(None)
    }

    async fn find_symbol_tables(
        &self,
        _project_id: &str,
        _debug_ids: &[&str],
    ) -> Result<std::collections::HashMap<String, AppleSymbolTable>, DsymStoreError> {
        Ok(std::collections::HashMap::new())
    }
}

#[tokio::test]
async fn upload_dsyms_sync_and_async_cover_json_parts_pinned_and_store_errors() -> TestResult {
    let store = DsymStore::default();
    let key = TelemetryKeyPolicy::server("k-ds", "proj-ds", "sec-ds");
    let mut pinned = key.clone();
    pinned.pinned_service_name = Some("ios-svc".to_string());

    // 1. Sync `upload_dsyms`: pinned key -> 422, valid JSON -> 200, valid Parts -> 200, bad JSON -> 400
    let pin_err = upload_dsyms(&store, &pinned, &DsymUpload::Json(json!({})))
        .err()
        .ok_or("expected pinned refusal")?;
    assert_eq!(pin_err.status, StatusCode::UNPROCESSABLE_ENTITY);

    let json_ok = upload_dsyms(
        &store,
        &key,
        &DsymUpload::Json(json!({
            "appName": "  MyIosApp  ",
            "symbolFiles": [cli_file(APP_UUID, "MyApp")]
        })),
    )
    .map_err(|e| format!("unexpected upload_dsyms err: {e:?}"))?;
    assert_eq!(json_ok["appName"], "MyIosApp");
    assert_eq!(json_ok["dsyms"][0]["debugId"], APP_UUID);

    // Sync `upload_dsyms` with Parts (bad zip part -> 400)
    let bad_parts = upload_dsyms(
        &store,
        &key,
        &DsymUpload::Parts {
            app_name: "MyIosApp".to_string(),
            parts: vec![UploadedDsymPart {
                field_name: "file".to_string(),
                file_name: "empty.dSYM.zip".to_string(),
                bytes: b"not-a-zip".to_vec(),
            }],
        },
    );
    assert_eq!(
        bad_parts.err().map(|e| e.status),
        Some(StatusCode::BAD_REQUEST)
    );

    // Sync `upload_dsyms` rejects missing symbolFiles JSON with 400 BadData
    let missing_files = upload_dsyms(
        &store,
        &key,
        &DsymUpload::Json(json!({ "appName": "Empty" })),
    );
    assert_eq!(
        missing_files.err().map(|e| e.status),
        Some(StatusCode::BAD_REQUEST)
    );

    // 2. Async `upload_dsyms_async`: pinned key -> 422, BadData -> 400, Database -> 500
    let payload = DsymUpload::Json(json!({
        "appName": "AsyncApp",
        "symbolFiles": [cli_file(APP_UUID, "MyApp")]
    }));
    assert_eq!(
        upload_dsyms_async(&store, &pinned, &payload)
            .await
            .err()
            .map(|e| e.status),
        Some(StatusCode::UNPROCESSABLE_ENTITY)
    );
    assert_eq!(
        upload_dsyms_async(&FailingDsymStore { bad_data: true }, &key, &payload)
            .await
            .err()
            .map(|e| e.status),
        Some(StatusCode::BAD_REQUEST)
    );
    assert_eq!(
        upload_dsyms_async(&FailingDsymStore { bad_data: false }, &key, &payload)
            .await
            .err()
            .map(|e| e.status),
        Some(StatusCode::INTERNAL_SERVER_ERROR)
    );

    // 3. `upload_dsyms_async` happy path into in-memory DsymStore
    let async_ok = upload_dsyms_async(&store, &key, &payload)
        .await
        .map_err(|e| format!("unexpected async err: {e:?}"))?;
    assert_eq!(async_ok["appName"], "AsyncApp");
    Ok(())
}
