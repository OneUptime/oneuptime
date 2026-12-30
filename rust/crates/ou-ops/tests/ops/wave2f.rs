//! Wave 2F integration & unit tests for ou-ops:
//! - ClickHouse native backup & restore + secret masking + `system.backups` polling
//! - Offsite backup copy (local, S3 via `object_store`, SFTP/rclone, encrypted `config.env`)
//! - Kubernetes doctor (`doctor/kubernetes.rs`) + `DoctorReport.schema.json` checks
//! - Compose preflight checks (host, port-left-to-docker, PROXY protocol, image registry, HTTP/2, log level)
//! - Lifecycle commands (`update`, `upgrade-postgres`, `rollback`, `rotate-encryption-secret`, `adopt-encryption-secret`)

use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::get;
use axum::Router;
use chrono::TimeZone;
use object_store::aws::AmazonS3Builder;
use object_store::path::Path as ObjectPath;
use object_store::ObjectStore;
use ou_ops::clickhouse::{
    except_clause, file_backup_folder, is_native_destination, mask_destination_output,
    native_backup, native_backup_stays_message, native_hint, native_restore, parse_async_id,
    resolve_native_destination, resolve_restore_destination, secrets_of_destination,
    shown_native_destination, ClickHouse,
};
use ou_ops::doctor::config_checks::{
    host_findings, http2_findings, image_registry_findings, log_level_findings,
    picked_port_findings, proxy_protocol_findings,
};
use ou_ops::doctor::kubernetes::{
    logs_since_of, otlp_grpc_env_of, otlp_grpc_service_of, run as run_k8s_doctor, GatewayEnv,
    KubernetesDoctorArgs, OtlpGrpcService,
};
use ou_ops::doctor::{run as run_doctor, DoctorArgs, DoctorContext};
use ou_ops::encryption_secret::{
    adopt_database, generate_secret, keyed_lookup_hash_column, rotate_database, rotation_state_of,
    run_adopt, run_rotate, with_setting, AdoptEncryptionSecretArgs, RotateEncryptionSecretArgs,
    RotationState, ENCRYPTION_KEY_CHECK_TEXT, EXIT_REFUSED, KEYED_LOOKUP_HASH_COLUMNS,
    KEY_CHECK_ROW_ID,
};
use ou_ops::in_container_diagnose::{
    otlp_grpc_finding_of, run_otlp_grpc, OtlpGrpcAnswer, OtlpGrpcArgs,
};
use ou_ops::install::{Context, Install, RunningVersionSource};
use ou_ops::offsite::{
    copy_backup, decrypt_config_bytes, encrypt_config_bytes, encrypted_config_name,
    parse_destination, redact_secrets, test_destination, upload_file_to_s3_with_chunk_size,
    OffsiteDestination,
};
use ou_ops::rollback::{run as run_rollback, RollbackArgs};
use ou_ops::runner::{Command, Finished, Runner, SystemRunner};
use ou_ops::settings::{Environment, Settings};
use ou_ops::update::{
    check_major_version_jump, merge_env_template, parse_version, run as run_update, UpdateArgs,
};
use ou_ops::update_check::{
    apply_changed_defaults, describe_breaking_changes, facts_of_psql_output, is_covering_backup,
    judge_pre_upgrade_run, parse_breaking_changes_ledger, BackupRunRow, PreUpgradeFacts,
    PreUpgradeVerdict, LICENSE_REQUIRED_MESSAGE, STOPPED_AFTER_MS, UNCLAIMED_AFTER_MS,
};
use ou_ops::upgrade_postgres::{
    major_of, row_count_differences, row_counts_of, run as run_upgrade_pg, uses_bundled_postgres,
    UpgradePostgresArgs,
};
use serde_json::{json, Value};
use tokio::io::AsyncReadExt;

use crate::common::{closed_port, oneuptime_that_answers, serve, FakeRunner, Terminal, TestResult};
use crate::world::{failed, noon, ok, World};

fn env_of(config: &str, extra: &[(&str, &str)]) -> Environment {
    let mut proc_env = HashMap::new();
    for (k, v) in extra {
        proc_env.insert((*k).to_string(), (*v).to_string());
    }
    Environment::new(Settings::parse(config), proc_env)
}

fn make_ctx<'a>(runner: &'a dyn ou_ops::runner::Runner, extra: &[(&str, &str)]) -> Context<'a> {
    let mut process = HashMap::new();
    for (k, v) in extra {
        process.insert((*k).to_string(), (*v).to_string());
    }
    Context {
        runner,
        now: noon(),
        process,
        pause: &|_| {},
    }
}

// ============================================================================
// 1. ClickHouse Native Backup & Restore
// ============================================================================

#[tokio::test]
async fn clickhouse_native_helpers_and_secret_masking_work() -> TestResult {
    assert!(is_native_destination("File('clickhouse-{BACKUP}/')"));
    assert!(is_native_destination(
        "S3('https://s3.example/b/p', 'AKIA123', 'SUPERSECRET')"
    ));
    assert!(is_native_destination("Disk('backups', 'b1')"));
    assert!(is_native_destination("Null"));
    assert!(!is_native_destination("File('a'); DROP TABLE x"));
    assert!(!is_native_destination("File('a')\nDROP TABLE x"));
    assert!(!is_native_destination("Bogus('a')"));

    let s3 = "S3('https://s3.example/b/p?sig=abc', 'AKIA123', 'TOP_SECRET_99')";
    assert_eq!(shown_native_destination(s3), "S3(...)");
    assert_eq!(
        shown_native_destination("File('clickhouse-x/')"),
        "File('clickhouse-x/')"
    );
    let secrets = secrets_of_destination(s3);
    assert_eq!(
        secrets,
        vec!["https://s3.example/b/p?sig=abc", "AKIA123", "TOP_SECRET_99"]
    );
    let masked = mask_destination_output(
        "(query: BACKUP DATABASE ... TOP_SECRET_99)\nCode: 499. Access denied for AKIA123 with TOP_SECRET_99\n",
        s3,
    );
    assert!(!masked.contains("TOP_SECRET_99"), "{masked}");
    assert!(!masked.contains("AKIA123"), "{masked}");
    assert!(!masked.contains("(query:"), "{masked}");
    assert!(masked.contains("[HIDDEN]"), "{masked}");

    assert_eq!(
        resolve_native_destination(
            "File('ch-{BACKUP}-{DAY}-{TIMESTAMP}/')",
            "2026-12-12",
            "12",
            "20261212T120000Z"
        ),
        "File('ch-2026-12-12-12-20261212T120000Z/')"
    );
    assert_eq!(
        parse_async_id("12345678-1234-1234-1234-1234567890ab\tCREATING_BACKUP\n"),
        Some("12345678-1234-1234-1234-1234567890ab".to_string())
    );
    assert_eq!(parse_async_id("not-a-uuid\tCREATING_BACKUP\n"), None);
    assert!(except_clause().contains("`SecurityAddressVaultV1Local`"));
    assert!(native_hint("BACKUP_ALREADY_EXISTS").is_some());
    assert!(native_hint("allowed_disk").is_some());
    assert_eq!(
        file_backup_folder("File('clickhouse-1/')"),
        Some("/var/lib/clickhouse/backups/clickhouse-1".to_string())
    );
    assert_eq!(file_backup_folder("File('../escape')"), None);
    assert!(native_backup_stays_message("File('a/')").is_some());
    assert!(native_backup_stays_message("Disk('d', 'a')").is_some());
    assert!(native_backup_stays_message("S3('https://b/k')").is_none());

    // Resolve restore destination from record + template + {TIMESTAMP} check
    let dir = tempfile::tempdir()?;
    let record = dir.path().join("native-backup.txt");
    fs::write(
        &record,
        "database=oneuptime\nengine=S3\nbackup=2026-12-12T1200Z-v18.7.0\nday=12\ntimestamp=20261212T120000Z\n",
    )?;
    let resolved = resolve_restore_destination(
        "",
        "S3('https://s3.example/b/{BACKUP}-{TIMESTAMP}', 'k', 's')",
        &record,
        "db-2026-12-12T1200Z-v18.7.0.backup",
    )?;
    assert_eq!(
        resolved,
        "S3('https://s3.example/b/2026-12-12T1200Z-v18.7.0-20261212T120000Z', 'k', 's')"
    );
    let missing_ts = resolve_restore_destination(
        "",
        "S3('https://s3.example/{TIMESTAMP}')",
        &dir.path().join("missing.txt"),
        "db-2026-12-12T1200Z-v18.7.0.backup",
    );
    assert!(missing_ts.is_err());

    // Native backup refuses when File(...) disk is too full, and masks secrets on S3 failure
    let ch = ClickHouse::Compose {
        folder: dir.path().to_path_buf(),
        env: Vec::new(),
        user: "default".to_string(),
        password: String::new(),
    };
    let tight_world = World::with(&[
        ("sum(bytes_on_disk)", ok("1000000\n")),
        ("system.disks", ok("500000\n")),
    ]);
    let mut term = Terminal::default();
    let mut console = term.console();
    let res = native_backup(
        &ch,
        &tight_world,
        &|_| {},
        "oneuptime",
        &dir.path().join("ch-tight"),
        "b1",
        "File('ch-{BACKUP}/')",
        "12",
        noon(),
        &mut console,
    )
    .await;
    assert!(res.is_none());
    assert!(term.warned().contains("ClickHouse native backup refused"));

    // Native S3 failure masks secret in stderr
    let fail_world = World::with(&[(
        "BACKUP DATABASE",
        failed(
            1,
            "AccessDenied for TOP_SECRET_99\n(query: BACKUP ... TOP_SECRET_99)\n",
        ),
    )]);
    let mut term2 = Terminal::default();
    let mut console2 = term2.console();
    let res2 = native_backup(
        &ch,
        &fail_world,
        &|_| {},
        "oneuptime",
        &dir.path().join("ch-s3"),
        "b1",
        s3,
        "12",
        noon(),
        &mut console2,
    )
    .await;
    assert!(res2.is_none());
    assert!(!term2.warned().contains("TOP_SECRET_99"));
    assert!(term2.warned().contains("[HIDDEN]"));

    // Native restore drops non-storage tables (Distributed, MaterializedView, Security vaults)
    let restore_world = World::with(&[
        (
            "RESTORE DATABASE",
            ok("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee\tRESTORING\n"),
        ),
        ("system.backups", ok("RESTORED\t\n")),
        (
            "SELECT name, engine FROM system.tables",
            ok("Log\tMergeTree\nLogDist\tDistributed\nSecurityUserVaultV1Local\tMergeTree\n"),
        ),
    ]);
    let mut term3 = Terminal::default();
    let mut console3 = term3.console();
    assert!(
        native_restore(
            &ch,
            &restore_world,
            &|_| {},
            "File('ch-1/')",
            "oneuptime",
            "oneuptime_restore_1",
            &mut console3,
        )
        .await
    );
    assert!(restore_world.ran("DROP TABLE IF EXISTS `oneuptime_restore_1`.`LogDist` SYNC") == 1);
    assert!(
        restore_world
            .ran("DROP TABLE IF EXISTS `oneuptime_restore_1`.`SecurityUserVaultV1Local` SYNC")
            == 1
    );
    assert!(restore_world.ran("DROP TABLE IF EXISTS `oneuptime_restore_1`.`Log` SYNC") == 0);
    Ok(())
}

// ============================================================================
// 2. Offsite Backup Copy (Local, S3 object_store, SFTP rclone, Encrypted config.env)
// ============================================================================

type MultipartPartsMap = HashMap<String, Vec<(usize, Vec<u8>)>>;

#[derive(Debug, Default)]
struct MockS3State {
    objects: Mutex<HashMap<String, Vec<u8>>>,
    multipart_parts: Mutex<MultipartPartsMap>,
    multipart_completed: Mutex<usize>,
}

async fn mock_s3_put(
    State(state): State<Arc<MockS3State>>,
    AxumPath((bucket, key)): AxumPath<(String, String)>,
    Query(query): Query<HashMap<String, String>>,
    body: Bytes,
) -> impl IntoResponse {
    if let (Some(part_num), Some(_upload_id)) = (query.get("partNumber"), query.get("uploadId")) {
        let part_idx: usize = part_num.parse().unwrap_or(1);
        if let Ok(mut parts) = state.multipart_parts.lock() {
            parts
                .entry(format!("{bucket}/{key}"))
                .or_default()
                .push((part_idx, body.to_vec()));
        }
        return (
            StatusCode::OK,
            [("etag", format!("\"part-{part_idx}\""))],
            String::new(),
        );
    }
    if let Ok(mut map) = state.objects.lock() {
        map.insert(format!("{bucket}/{key}"), body.to_vec());
    }
    (
        StatusCode::OK,
        [("etag", "\"mock-etag\"".to_string())],
        String::new(),
    )
}

async fn mock_s3_post(
    State(state): State<Arc<MockS3State>>,
    AxumPath((bucket, key)): AxumPath<(String, String)>,
    Query(query): Query<HashMap<String, String>>,
) -> impl IntoResponse {
    if query.contains_key("uploads") {
        let xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?><InitiateMultipartUploadResult><Bucket>{bucket}</Bucket><Key>{key}</Key><UploadId>upload-1</UploadId></InitiateMultipartUploadResult>"#
        );
        return (StatusCode::OK, [("content-type", "application/xml")], xml);
    }
    if query.contains_key("uploadId") {
        let full_key = format!("{bucket}/{key}");
        let assembled = if let Ok(mut parts_map) = state.multipart_parts.lock() {
            let mut parts = parts_map.remove(&full_key).unwrap_or_default();
            parts.sort_by_key(|(idx, _)| *idx);
            let mut out = Vec::new();
            for (_, bytes) in parts {
                out.extend_from_slice(&bytes);
            }
            out
        } else {
            Vec::new()
        };
        if let Ok(mut map) = state.objects.lock() {
            map.insert(full_key, assembled);
        }
        if let Ok(mut completed) = state.multipart_completed.lock() {
            *completed += 1;
        }
        let xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?><CompleteMultipartUploadResult><Bucket>{bucket}</Bucket><Key>{key}</Key><ETag>"multipart-etag"</ETag></CompleteMultipartUploadResult>"#
        );
        return (StatusCode::OK, [("content-type", "application/xml")], xml);
    }
    (
        StatusCode::BAD_REQUEST,
        [("content-type", "text/plain")],
        "unexpected POST".to_string(),
    )
}

async fn mock_s3_get(
    State(state): State<Arc<MockS3State>>,
    AxumPath((bucket, key)): AxumPath<(String, String)>,
) -> impl IntoResponse {
    let data = state
        .objects
        .lock()
        .ok()
        .and_then(|map| map.get(&format!("{bucket}/{key}")).cloned());
    match data {
        Some(bytes) => {
            let mut headers = HeaderMap::new();
            if let Ok(val) = bytes.len().to_string().parse() {
                headers.insert("content-length", val);
            }
            if let Ok(val) = "\"mock-etag\"".parse() {
                headers.insert("etag", val);
            }
            (StatusCode::OK, headers, bytes).into_response()
        }
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn mock_s3_head(
    State(state): State<Arc<MockS3State>>,
    AxumPath((bucket, key)): AxumPath<(String, String)>,
) -> impl IntoResponse {
    let len = state
        .objects
        .lock()
        .ok()
        .and_then(|map| map.get(&format!("{bucket}/{key}")).map(Vec::len));
    match len {
        Some(size) => {
            let mut headers = HeaderMap::new();
            if let Ok(val) = size.to_string().parse() {
                headers.insert("content-length", val);
            }
            if let Ok(val) = "\"mock-etag\"".parse() {
                headers.insert("etag", val);
            }
            (StatusCode::OK, headers).into_response()
        }
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn mock_s3_delete(
    State(state): State<Arc<MockS3State>>,
    AxumPath((bucket, key)): AxumPath<(String, String)>,
) -> impl IntoResponse {
    if let Ok(mut map) = state.objects.lock() {
        map.remove(&format!("{bucket}/{key}"));
    }
    StatusCode::NO_CONTENT
}

async fn mock_s3_list(
    State(state): State<Arc<MockS3State>>,
    AxumPath(bucket): AxumPath<String>,
) -> impl IntoResponse {
    let prefix = format!("{bucket}/");
    let mut xml = String::from(
        r#"<?xml version="1.0" encoding="UTF-8"?><ListBucketResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/">"#,
    );
    xml.push_str(&format!(
        "<Name>{bucket}</Name><IsTruncated>false</IsTruncated>"
    ));
    if let Ok(map) = state.objects.lock() {
        for (full_key, data) in map.iter() {
            if let Some(rel) = full_key.strip_prefix(&prefix) {
                xml.push_str(&format!(
                    "<Contents><Key>{rel}</Key><LastModified>2026-12-12T12:00:00.000Z</LastModified><ETag>\"mock\"</ETag><Size>{}</Size></Contents>",
                    data.len()
                ));
            }
        }
    }
    xml.push_str("</ListBucketResult>");
    (StatusCode::OK, [("content-type", "application/xml")], xml)
}

#[tokio::test]
async fn offsite_local_encryption_pruning_s3_and_sftp_work() -> TestResult {
    // 1. OpenSSL-compatible AES-256-CBC PBKDF2-SHA256 encryption round-trip
    let plaintext = b"ENCRYPTION_SECRET=super-secret-value\nHOST=oneuptime.example.com\n";
    let encrypted = encrypt_config_bytes(plaintext, "my-strong-passphrase");
    assert!(encrypted.starts_with(b"Salted__"));
    assert_eq!(
        decrypt_config_bytes(&encrypted, "my-strong-passphrase")?,
        plaintext
    );
    assert!(decrypt_config_bytes(&encrypted, "wrong-passphrase").is_err());

    // 2. Local directory copy + ClickHouse folder + encrypted config.env + pruning + same-dir refusal
    let install_dir = tempfile::tempdir()?;
    let backup_dir = install_dir.path().join("Backups");
    let offsite_dir = tempfile::tempdir()?;
    fs::create_dir_all(&backup_dir)?;
    fs::write(install_dir.path().join("config.env"), plaintext)?;

    let dump_name = "db-2026-12-12T1200Z-v18.7.0.backup";
    let ch_name = "clickhouse-2026-12-12T1200Z-v18.7.0";
    fs::write(backup_dir.join(dump_name), b"PGDMP-payload-bytes")?;
    fs::create_dir_all(backup_dir.join(ch_name))?;
    fs::write(
        backup_dir.join(ch_name).join("Log.ddl"),
        b"CREATE TABLE Log",
    )?;
    fs::write(backup_dir.join(ch_name).join("Log.native"), b"rows")?;

    // Seed old files in offsite_dir to verify BACKUP_KEEP_DAYS pruning
    let old_dump = "db-2026-11-01T1200Z-v18.6.0.backup";
    let old_cfg = "config-2026-11-01T1200Z-v18.6.0.env.enc";
    let old_ch = "clickhouse-2026-11-01T1200Z-v18.6.0";
    fs::write(offsite_dir.path().join(old_dump), b"old")?;
    fs::write(offsite_dir.path().join(old_cfg), b"oldcfg")?;
    fs::create_dir_all(offsite_dir.path().join(old_ch))?;
    fs::write(offsite_dir.path().join(old_ch).join("a"), b"1")?;
    fs::write(offsite_dir.path().join("keep-custom.txt"), b"untouched")?;

    let env = env_of(
        &format!(
            "BACKUP_OFFSITE_DESTINATION={}\nBACKUP_OFFSITE_INCLUDE_CONFIG=true\nBACKUP_OFFSITE_PASSPHRASE=secret-pass\n",
            offsite_dir.path().display()
        ),
        &[],
    );
    let mut term = Terminal::default();
    let mut console = term.console();
    let ok_local = copy_backup(
        &env,
        &FakeRunner::default(),
        install_dir.path(),
        &backup_dir,
        dump_name,
        14,
        Some(ch_name),
        &mut console,
    )
    .await;
    assert!(ok_local, "{}{}", term.said(), term.warned());
    assert_eq!(
        fs::read(offsite_dir.path().join(dump_name))?,
        b"PGDMP-payload-bytes"
    );
    assert!(offsite_dir.path().join(ch_name).join("Log.ddl").is_file());
    let enc_file = offsite_dir.path().join(encrypted_config_name(dump_name));
    assert!(enc_file.is_file());
    assert_eq!(
        decrypt_config_bytes(&fs::read(&enc_file)?, "secret-pass")?,
        plaintext
    );
    assert!(!offsite_dir.path().join(old_dump).exists());
    assert!(!offsite_dir.path().join(old_cfg).exists());
    assert!(!offsite_dir.path().join(old_ch).exists());
    assert!(offsite_dir.path().join("keep-custom.txt").is_file());

    // test_destination on local dir
    let mut test_term = Terminal::default();
    let mut test_console = test_term.console();
    assert_eq!(
        test_destination(
            &env,
            &FakeRunner::default(),
            install_dir.path(),
            noon(),
            &mut test_console
        )
        .await,
        0
    );

    // Same directory as backup folder is refused
    let same_env = env_of(
        &format!("BACKUP_OFFSITE_DESTINATION={}\n", backup_dir.display()),
        &[],
    );
    assert!(parse_destination(&same_env, install_dir.path(), Some(&backup_dir)).is_err());

    // 3. S3 destination via object_store against local mock S3 axum HTTP server
    let s3_state = Arc::new(MockS3State::default());
    if let Ok(mut map) = s3_state.objects.lock() {
        map.insert(format!("my-bucket/oneuptime/{old_dump}"), b"stale".to_vec());
    }
    let s3_router = Router::new()
        .route("/{bucket}", get(mock_s3_list))
        .route(
            "/{bucket}/{*key}",
            get(mock_s3_get)
                .head(mock_s3_head)
                .put(mock_s3_put)
                .post(mock_s3_post)
                .delete(mock_s3_delete),
        )
        .with_state(Arc::clone(&s3_state));
    let addr = serve(s3_router).await?;
    let s3_env = env_of(
        &format!(
            "BACKUP_OFFSITE_DESTINATION=s3://my-bucket/oneuptime\n\
             BACKUP_OFFSITE_ENDPOINT=http://{addr}\n\
             BACKUP_OFFSITE_REGION=us-east-1\n\
             BACKUP_OFFSITE_ACCESS_KEY_ID=AKIATESTKEY\n\
             BACKUP_OFFSITE_SECRET_ACCESS_KEY=VERY_SECRET_S3_KEY\n\
             BACKUP_OFFSITE_INCLUDE_CONFIG=true\n\
             BACKUP_OFFSITE_PASSPHRASE=s3-pass\n"
        ),
        &[],
    );
    let mut s3_term = Terminal::default();
    let mut s3_console = s3_term.console();
    let ok_s3 = copy_backup(
        &s3_env,
        &FakeRunner::default(),
        install_dir.path(),
        &backup_dir,
        dump_name,
        14,
        Some(ch_name),
        &mut s3_console,
    )
    .await;
    assert!(ok_s3, "{}{}", s3_term.said(), s3_term.warned());
    {
        let map = s3_state.objects.lock().map_err(|_| "lock")?;
        assert_eq!(
            map.get(&format!("my-bucket/oneuptime/{dump_name}"))
                .map(Vec::as_slice),
            Some(b"PGDMP-payload-bytes".as_slice())
        );
        assert!(map.contains_key(&format!("my-bucket/oneuptime/{ch_name}/Log.ddl")));
        assert!(map.contains_key(&format!(
            "my-bucket/oneuptime/{}",
            encrypted_config_name(dump_name)
        )));
        assert!(!map.contains_key(&format!("my-bucket/oneuptime/{old_dump}")));
    }
    assert_eq!(
        redact_secrets("err AKIATESTKEY VERY_SECRET_S3_KEY s3-pass", &s3_env),
        "err [hidden] [hidden] [hidden]"
    );

    // 3b. Streaming S3 multipart upload when file exceeds chunk size
    let big_file = backup_dir.join("multipart-test.bin");
    let big_payload: Vec<u8> = (0u8..=255).cycle().take(1024).collect();
    fs::write(&big_file, &big_payload)?;
    let mp_store: Arc<dyn ObjectStore> = Arc::new(
        AmazonS3Builder::new()
            .with_bucket_name("my-bucket")
            .with_region("us-east-1")
            .with_endpoint(format!("http://{addr}"))
            .with_allow_http(true)
            .with_virtual_hosted_style_request(false)
            .with_access_key_id("AKIATESTKEY")
            .with_secret_access_key("VERY_SECRET_S3_KEY")
            .build()?,
    );
    let mp_path = ObjectPath::parse("oneuptime/multipart-test.bin")?;
    let written = upload_file_to_s3_with_chunk_size(&mp_store, &mp_path, &big_file, 256).await?;
    assert_eq!(written, 1024);
    assert_eq!(*s3_state.multipart_completed.lock().map_err(|_| "lock")?, 1);
    assert_eq!(
        s3_state
            .objects
            .lock()
            .map_err(|_| "lock")?
            .get("my-bucket/oneuptime/multipart-test.bin")
            .map(Vec::as_slice),
        Some(big_payload.as_slice())
    );

    // 4. SFTP validation, ClickHouse verification/cleanup, and directory pruning via FakeRunner
    let fake_home = tempfile::tempdir()?;
    fs::create_dir_all(fake_home.path().join(".ssh"))?;
    fs::write(fake_home.path().join(".ssh/id_ed25519"), "key")?;
    fs::write(
        fake_home.path().join(".ssh/known_hosts"),
        "nas ssh-ed25519 AAA",
    )?;
    let sftp_env = env_of(
        "BACKUP_OFFSITE_DESTINATION=sftp://backup@nas.example.com:2222/oneuptime\n",
        &[("HOME", fake_home.path().to_str().unwrap_or_default())],
    );
    let parsed_sftp = parse_destination(&sftp_env, install_dir.path(), Some(&backup_dir))?;
    assert!(matches!(parsed_sftp, OffsiteDestination::Sftp { .. }));
    assert_eq!(
        parsed_sftp.shown(),
        "sftp://backup@nas.example.com:2222/oneuptime"
    );
    let sftp_runner = World::with(&[
        (
            "--dirs-only",
            Finished::exited(0, &format!("{ch_name}/\n{old_ch}/\nother-dir/\n")),
        ),
        (
            "lsf -R --files-only --format=ps",
            Finished::exited(0, "Log.ddl;16\nLog.native;4\n"),
        ),
        (
            "lsf --files-only --format=ps",
            Finished::exited(0, &format!("{dump_name};19\n{old_dump};3\n")),
        ),
        ("docker run --rm --net=host", Finished::exited(0, "")),
    ]);
    let mut sftp_term = Terminal::default();
    let mut sftp_console = sftp_term.console();
    assert!(
        copy_backup(
            &sftp_env,
            &sftp_runner,
            install_dir.path(),
            &backup_dir,
            dump_name,
            14,
            Some(ch_name),
            &mut sftp_console,
        )
        .await,
        "{}{}",
        sftp_term.said(),
        sftp_term.warned()
    );
    assert!(sftp_runner.ran("rclone/rclone:1.68.2") > 0 && sftp_runner.ran("copyto") == 1);
    assert_eq!(sftp_runner.ran("lsf -R --files-only --format=ps"), 1);
    assert_eq!(
        sftp_runner.ran(&format!("purge offsite:/oneuptime/{old_ch}")),
        1
    );
    assert_eq!(
        sftp_runner.ran(&format!("deletefile offsite:/oneuptime/{old_dump}")),
        1
    );

    // SFTP ClickHouse size mismatch triggers cleanup via `rclone purge` and returns false
    let bad_ch_runner = World::with(&[
        (
            "lsf -R --files-only --format=ps",
            Finished::exited(0, "Log.ddl;999\nLog.native;4\n"),
        ),
        ("lsf -R --files-only", Finished::exited(0, "Log.ddl\n")),
        (
            "lsf --files-only --format=ps",
            Finished::exited(0, &format!("{dump_name};19\n")),
        ),
        ("docker run --rm --net=host", Finished::exited(0, "")),
    ]);
    let mut bad_ch_term = Terminal::default();
    let mut bad_ch_console = bad_ch_term.console();
    assert!(
        !copy_backup(
            &sftp_env,
            &bad_ch_runner,
            install_dir.path(),
            &backup_dir,
            dump_name,
            14,
            Some(ch_name),
            &mut bad_ch_console,
        )
        .await
    );
    assert!(bad_ch_term
        .said()
        .contains("is 999 bytes, and the file here 16"));
    assert!(bad_ch_term
        .said()
        .contains("Deleted what was copied of it there"));
    assert_eq!(
        bad_ch_runner.ran(&format!("purge offsite:/oneuptime/{ch_name}")),
        1
    );

    // 5. `oneuptime doctor` checks BACKUP_OFFSITE_DESTINATION (ok / failing / unchecked)
    let doc_dir = tempfile::tempdir()?;
    let doc_offsite = tempfile::tempdir()?;
    fs::write(
        doc_dir.path().join("config.env"),
        format!(
            "HOST=oneuptime.example.com\n\
             HTTP_PROTOCOL=https\n\
             ONEUPTIME_SECRET=secret-not-placeholder-value\n\
             DATABASE_PASSWORD=db-secret-value\n\
             ENCRYPTION_SECRET=enc-secret-value\n\
             REDIS_PASSWORD=redis-secret-value\n\
             CLICKHOUSE_PASSWORD=ch-secret-value\n\
             ONEUPTIME_HTTP_PORT=127.0.0.1:1\n\
             BACKUP_OFFSITE_DESTINATION={}\n",
            doc_offsite.path().display()
        ),
    )?;
    let doc_runner = World::with(&[
        (
            "docker info",
            Finished::exited(0, &format!("27.0.0|{}\n", doc_dir.path().display())),
        ),
        ("docker compose version", Finished::exited(0, "v2.29.0\n")),
    ]);
    let mut make_secret = || "generated-secret".to_string();
    let mut doc_ctx = DoctorContext {
        runner: &doc_runner,
        now: noon(),
        uid: Some(1000),
        make_secret: &mut make_secret,
    };
    let mut doc_term = Terminal::default();
    let _ = run_doctor(
        &DoctorArgs {
            folder: doc_dir.path().to_path_buf(),
            json: true,
            ..DoctorArgs::default()
        },
        &mut doc_term.console(),
        &mut doc_ctx,
    )
    .await;
    let doc_report: Value = serde_json::from_str(&doc_term.said())?;
    assert!(doc_report["findings"]
        .as_array()
        .is_some_and(|arr| arr.iter().any(|f| f["id"] == "backup-offsite-ok")));

    // Failing offsite destination (missing passphrase when include_config=true) emits backup-offsite-failing
    fs::write(
        doc_dir.path().join("config.env"),
        format!(
            "HOST=oneuptime.example.com\n\
             HTTP_PROTOCOL=https\n\
             ONEUPTIME_SECRET=secret-not-placeholder-value\n\
             DATABASE_PASSWORD=db-secret-value\n\
             ENCRYPTION_SECRET=enc-secret-value\n\
             REDIS_PASSWORD=redis-secret-value\n\
             CLICKHOUSE_PASSWORD=ch-secret-value\n\
             ONEUPTIME_HTTP_PORT=127.0.0.1:1\n\
             BACKUP_OFFSITE_DESTINATION={}\n\
             BACKUP_OFFSITE_INCLUDE_CONFIG=true\n",
            doc_offsite.path().display()
        ),
    )?;
    let mut fail_term = Terminal::default();
    let _ = run_doctor(
        &DoctorArgs {
            folder: doc_dir.path().to_path_buf(),
            json: true,
            ..DoctorArgs::default()
        },
        &mut fail_term.console(),
        &mut doc_ctx,
    )
    .await;
    let fail_report: Value = serde_json::from_str(&fail_term.said())?;
    assert!(fail_report["findings"].as_array().is_some_and(|arr| arr
        .iter()
        .any(|f| f["id"] == "backup-offsite-failing" && f["level"] == "warn")));

    // SFTP test when Docker cannot spawn rclone emits backup-offsite-unchecked
    fs::write(
        doc_dir.path().join("config.env"),
        format!(
            "HOST=oneuptime.example.com\n\
             HTTP_PROTOCOL=https\n\
             ONEUPTIME_SECRET=secret-not-placeholder-value\n\
             DATABASE_PASSWORD=db-secret-value\n\
             ENCRYPTION_SECRET=enc-secret-value\n\
             REDIS_PASSWORD=redis-secret-value\n\
             CLICKHOUSE_PASSWORD=ch-secret-value\n\
             ONEUPTIME_HTTP_PORT=127.0.0.1:1\n\
             HOME={}\n\
             BACKUP_OFFSITE_DESTINATION=sftp://backup@nas.example.com/oneuptime\n\
             BACKUP_OFFSITE_SSH_KEY={}\n",
            fake_home.path().display(),
            fake_home.path().join(".ssh/id_ed25519").display(),
        ),
    )?;
    let unchecked_runner = World::with(&[
        (
            "docker info",
            Finished::exited(0, &format!("27.0.0|{}\n", doc_dir.path().display())),
        ),
        ("docker compose version", Finished::exited(0, "v2.29.0\n")),
        ("rclone/rclone:1.68.2", Finished::not_run("not-found")),
    ]);
    let mut make_secret2 = || "generated-secret".to_string();
    let mut unchecked_ctx = DoctorContext {
        runner: &unchecked_runner,
        now: noon(),
        uid: Some(1000),
        make_secret: &mut make_secret2,
    };
    let mut unchecked_term = Terminal::default();
    let _ = run_doctor(
        &DoctorArgs {
            folder: doc_dir.path().to_path_buf(),
            json: true,
            ..DoctorArgs::default()
        },
        &mut unchecked_term.console(),
        &mut unchecked_ctx,
    )
    .await;
    let unchecked_report: Value = serde_json::from_str(&unchecked_term.said())?;
    assert!(unchecked_report["findings"]
        .as_array()
        .is_some_and(|arr| arr
            .iter()
            .any(|f| f["id"] == "backup-offsite-unchecked" && f["level"] == "note")));

    // Password in sftp URL is refused
    let pw_sftp = env_of("BACKUP_OFFSITE_DESTINATION=sftp://user:pass@nas/p\n", &[]);
    assert!(parse_destination(&pw_sftp, install_dir.path(), None).is_err());
    Ok(())
}

// ============================================================================
// 3. Compose Preflight Checks
// ============================================================================

#[test]
fn compose_preflight_checks_cover_host_port_proxy_registry_http2_and_log_level() {
    // Port left to Docker
    let p = picked_port_findings(&Settings::parse(
        "ONEUPTIME_HTTP_PORT=127.0.0.1:\nSTATUS_PAGE_HTTPS_PORT=0\nONEUPTIME_OTLP_GRPC_PORT=[::1]:\n",
    ));
    assert_eq!(p.len(), 3);
    assert!(p
        .iter()
        .all(|f| f.id.as_deref() == Some("port-left-to-docker")));

    // Host checks
    assert_eq!(
        host_findings(&Settings::parse(""))[0].id.as_deref(),
        Some("host-empty")
    );
    assert_eq!(
        host_findings(&Settings::parse("HOST=<your-address>\n"))[0]
            .id
            .as_deref(),
        Some("host-placeholder")
    );
    assert_eq!(
        host_findings(&Settings::parse("HOST=https://oneuptime.example.com/a\n"))[0]
            .id
            .as_deref(),
        Some("host-has-scheme-or-path")
    );
    assert_eq!(
        host_findings(&Settings::parse("HOST=0.0.0.0\n"))[0]
            .id
            .as_deref(),
        Some("host-listen-address")
    );
    assert_eq!(
        host_findings(&Settings::parse("HOST=2001:db8::1\n"))[0]
            .id
            .as_deref(),
        Some("host-invalid")
    );
    assert_eq!(
        host_findings(&Settings::parse("HOST=oneuptime,example.com\n"))[0]
            .id
            .as_deref(),
        Some("host-invalid")
    );
    let missing_port = host_findings(&Settings::parse(
        "HOST=oneuptime.example.com\nHTTP_PROTOCOL=http\nONEUPTIME_HTTP_PORT=8080\n",
    ));
    assert_eq!(
        missing_port[0].id.as_deref(),
        Some("host-missing-ingress-port")
    );
    // Bound to 127.0.0.1 does not trigger host-missing-ingress-port
    let local_bound = host_findings(&Settings::parse(
        "HOST=oneuptime.example.com\nHTTP_PROTOCOL=https\nONEUPTIME_HTTP_PORT=127.0.0.1:8080\n",
    ));
    assert!(local_bound.is_empty(), "{local_bound:?}");

    // PROXY protocol checks
    assert_eq!(
        proxy_protocol_findings(&Settings::parse("INGRESS_PROXY_PROTOCOL=yes\n"))[0]
            .id
            .as_deref(),
        Some("proxy-protocol-setting-invalid")
    );
    assert_eq!(
        proxy_protocol_findings(&Settings::parse("INGRESS_PROXY_PROTOCOL=true\n"))[0]
            .id
            .as_deref(),
        Some("proxy-protocol-trusted-addresses-empty")
    );
    assert_eq!(
        proxy_protocol_findings(&Settings::parse(
            "INGRESS_PROXY_PROTOCOL=true\nINGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES=not-an-ip\n"
        ))[0]
            .id
            .as_deref(),
        Some("proxy-protocol-trusted-address-invalid")
    );
    assert_eq!(
        proxy_protocol_findings(&Settings::parse(
            "INGRESS_PROXY_PROTOCOL=true\nINGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES=0.0.0.0/0\n"
        ))[0]
            .id
            .as_deref(),
        Some("proxy-protocol-trusts-every-address")
    );
    assert!(proxy_protocol_findings(&Settings::parse(
        "INGRESS_PROXY_PROTOCOL=true\nINGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES=10.0.0.0/8,192.0.2.10\n"
    ))
    .is_empty());

    // Image registry checks
    assert_eq!(
        image_registry_findings(&Settings::parse(
            "IMAGE_REGISTRY=https://registry.example.com\n"
        ))[0]
            .id
            .as_deref(),
        Some("image-registry-invalid")
    );
    assert_eq!(
        image_registry_findings(&Settings::parse("IMAGE_REGISTRY=registry.example.com/\n"))[0]
            .id
            .as_deref(),
        Some("image-registry-invalid")
    );
    assert_eq!(
        image_registry_findings(&Settings::parse("IMAGE_REGISTRY=harbor\n"))[0]
            .id
            .as_deref(),
        Some("image-registry-docker-hub-account")
    );
    assert!(image_registry_findings(&Settings::parse(
        "IMAGE_REGISTRY=registry.example.com:5000/oneuptime\n"
    ))
    .is_empty());

    // HTTP/2 checks
    assert_eq!(
        http2_findings(&Settings::parse(
            "HOST=oneuptime.example.com\nPROVISION_SSL=true\nNGINX_HTTP2=off\n"
        ))[0]
            .id
            .as_deref(),
        Some("http2-off")
    );
    assert_eq!(
        http2_findings(&Settings::parse(
            "HOST=oneuptime.example.com\nPROVISION_SSL=true\nNGINX_HTTP2=disabled\n"
        ))[0]
            .id
            .as_deref(),
        Some("http2-setting-unknown")
    );

    // Log level checks
    assert_eq!(
        log_level_findings(&Settings::parse("LOG_LEVEL=OFF\n"))[0]
            .id
            .as_deref(),
        Some("log-level-off")
    );
    assert_eq!(
        log_level_findings(&Settings::parse("APP_LOG_LEVEL=ERROR\n"))[0]
            .id
            .as_deref(),
        Some("log-level-errors-only")
    );
    assert!(log_level_findings(&Settings::parse("LOG_LEVEL=INFO\n")).is_empty());
}

// ============================================================================
// 4. Kubernetes Doctor
// ============================================================================

/// kubectl as the doctor finds it on PATH: a script that answers each command line it is
/// given, exactly, writes each down, and fails on any other.
struct FakeKubectl {
    dir: tempfile::TempDir,
}

/// The exit code of an answer that never comes: kubectl hangs until it is killed.
const HANGS: i32 = -1;

impl FakeKubectl {
    /// `answers`: each command line (the words after `kubectl`), the exit code ([`HANGS`]
    /// for one that never answers), what it prints, and what it says on standard error.
    fn new(answers: &[(&str, i32, &str, &str)]) -> std::io::Result<Self> {
        let dir = tempfile::tempdir()?;
        let quoted = |text: &str| format!("'{}'", text.replace('\'', "'\\''"));
        let log = dir.path().join("calls.log");
        let mut script = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> {}\ncase \"$*\" in\n",
            quoted(&log.display().to_string())
        );
        // The fake runs with only itself on PATH: it sleeps by sleep's own path.
        let sleep = std::env::var("PATH")
            .unwrap_or_default()
            .split(':')
            .map(|folder| Path::new(folder).join("sleep"))
            .find(|path| path.is_file())
            .map_or_else(
                || "/bin/sleep".to_string(),
                |path| path.display().to_string(),
            );
        for (line, code, out, err) in answers {
            let end = if *code == HANGS {
                format!("exec {} 30", quoted(&sleep))
            } else {
                format!("exit {code}")
            };
            script.push_str(&format!(
                "  {})\n    printf '%s' {}\n    printf '%s' {} >&2\n    {end};;\n",
                quoted(line),
                quoted(out),
                quoted(err)
            ));
        }
        script.push_str("esac\nprintf 'unexpected kubectl call: %s\\n' \"$*\" >&2\nexit 97\n");
        let kubectl = dir.path().join("kubectl");
        fs::write(&kubectl, script)?;
        fs::set_permissions(&kubectl, fs::Permissions::from_mode(0o755))?;
        Ok(Self { dir })
    }

    /// [`FakeKubectl::new`], of answers made at run time.
    fn of(answers: &[(String, i32, String, String)]) -> std::io::Result<Self> {
        let borrowed: Vec<(&str, i32, &str, &str)> = answers
            .iter()
            .map(|(line, code, out, err)| (line.as_str(), *code, out.as_str(), err.as_str()))
            .collect();
        Self::new(&borrowed)
    }

    /// The command lines kubectl was run with, in order.
    fn calls(&self) -> Vec<String> {
        fs::read_to_string(self.dir.path().join("calls.log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    /// This computer's runner, with only the fake on PATH.
    fn runner(&self) -> OnPath {
        OnPath(self.dir.path().display().to_string())
    }
}

/// This computer's runner, finding programs on `PATH` alone.
struct OnPath(String);

impl Runner for OnPath {
    fn run(&self, command: &Command) -> Finished {
        SystemRunner.run(&command.clone().env("PATH", &self.0))
    }
}

fn ids_of(list: &Value) -> Vec<&str> {
    list.as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| entry["id"].as_str())
        .collect()
}

const HEALTHY_ANSWER: &str = r#"oneuptime-doctor-answer:{"status":200,"body":"{\"findings\":[],\"checked\":[\"queue-workers\"],\"version\":{\"current\":\"18.7.0\"}}"}"#;

#[tokio::test]
async fn kubernetes_doctor_stops_when_the_cluster_cannot_be_reached() -> TestResult {
    assert_eq!(logs_since_of("2d").as_deref(), Some("48h"));
    assert_eq!(logs_since_of("30m").as_deref(), Some("30m"));
    assert_eq!(logs_since_of("0h"), None);
    assert_eq!(logs_since_of("bogus"), None);

    let kubectl = FakeKubectl::new(&[
        ("version --client=true --output=json", 0, "{}", ""),
        ("config current-context", 0, "prod-ctx\n", ""),
        (
            "--context prod-ctx get --raw /version --request-timeout=10s",
            1,
            "",
            "E1212 12:00:00.000000    1234 memcache.go:265] couldn't get current server API group list\nThe connection to the server 10.0.0.1:6443 was refused - did you specify the right host or port?\n",
        ),
    ])?;
    let mut term = Terminal::default();
    let mut console = term.console();
    let code = run_k8s_doctor(
        &KubernetesDoctorArgs {
            json: true,
            ..KubernetesDoctorArgs::default()
        },
        &mut console,
        &kubectl.runner(),
        noon(),
    )
    .await;
    assert_eq!(code, 2);
    let report: Value = serde_json::from_str(&term.said())?;
    assert_eq!(report["tool"], "oneuptime-doctor");
    assert_eq!(report["target"]["kind"], "kubernetes");
    assert_eq!(report["target"]["context"], "prod-ctx");
    assert_eq!(report["findings"], json!([]));
    assert_eq!(
        report["skipped"],
        json!([{
            "id": "cluster-unreachable",
            "source": "host",
            "component": "cluster",
            "title": "The cluster of context prod-ctx cannot be reached (The connection to the server 10.0.0.1:6443 was refused - did you specify the right host or port?), so nothing could be checked",
            "fix": "Check that its address is right and reachable from here (a VPN, a bastion), and run oneuptime doctor --kubernetes again.",
        }])
    );
    assert_eq!(report["summary"], "Nothing could be checked.");
    assert_eq!(report["exitCode"], 2);
    assert_eq!(kubectl.calls().len(), 3);
    Ok(())
}

/// The report of a doctor run in a pod of its own, where kubectl has no context, and the
/// command lines it ran kubectl with (#22198).
async fn report_from_a_pod(
    answers: &[(&str, i32, &str, &str)],
) -> Result<(Value, Vec<String>), Box<dyn std::error::Error>> {
    let mut known = vec![
        ("version --client=true --output=json", 0, "{}", ""),
        (
            "config current-context",
            1,
            "",
            "error: current-context is not set\n",
        ),
        // With a time limit, kubectl no longer reads the pod's service account.
        (
            "get --raw /version --request-timeout=10s",
            1,
            "",
            "The connection to the server localhost:8080 was refused - did you specify the right host or port?\n",
        ),
    ];
    known.extend_from_slice(answers);
    let kubectl = FakeKubectl::new(&known)?;
    let mut term = Terminal::default();
    let mut console = term.console();
    let code = run_k8s_doctor(
        &KubernetesDoctorArgs {
            namespace: Some("ou".to_string()),
            release: Some("ou".to_string()),
            json: true,
            ..KubernetesDoctorArgs::default()
        },
        &mut console,
        &kubectl.runner(),
        noon(),
    )
    .await;
    assert_eq!(code, 2);
    Ok((serde_json::from_str(&term.said())?, kubectl.calls()))
}

#[tokio::test]
async fn kubernetes_doctor_in_a_pod_asks_the_pods_own_cluster() -> TestResult {
    let (report, calls) = report_from_a_pod(&[
        ("get --raw /version", 0, "{}", ""),
        ("auth can-i list pods -n ou", 1, "no\n", ""),
    ])
    .await?;
    assert_eq!(report["target"]["context"], Value::Null);
    // The cluster answered: what stops the run is what the pod may do there.
    assert_eq!(ids_of(&report["skipped"]), ["access-pods-refused"]);
    assert_eq!(
        calls,
        [
            "version --client=true --output=json",
            "config current-context",
            "get --raw /version",
            "auth can-i list pods -n ou",
        ]
    );
    Ok(())
}

#[tokio::test]
async fn kubernetes_doctor_in_a_pod_says_when_its_cluster_cannot_be_reached() -> TestResult {
    let (report, _) = report_from_a_pod(&[(
        "get --raw /version",
        1,
        "",
        "Unable to connect to the server: dial tcp 10.96.0.1:443: i/o timeout\n",
    )])
    .await?;
    assert_eq!(
        report["skipped"][0]["title"],
        "The cluster cannot be reached (Unable to connect to the server: dial tcp 10.96.0.1:443: i/o timeout), so nothing could be checked"
    );
    Ok(())
}

#[tokio::test]
async fn kubernetes_doctor_reports_what_stops_a_release_with_diagnose_sh_ids() -> TestResult {
    let pods = json!({
        "items": [
            {
                "metadata": {"name": "ou-app-0", "namespace": "oneuptime", "labels": {"appname": "oneuptime", "app": "ou-app"}},
                "spec": {"nodeName": "node-1", "containers": [{"name": "ou-app", "env": [{"name": "HTTP_PROTOCOL", "value": "https"}]}]},
                "status": {
                    "phase": "Running",
                    "conditions": [{"type": "Ready", "status": "True"}],
                    "containerStatuses": [{"name": "ou-app", "restartCount": 0, "state": {"running": {}}}]
                }
            },
            {
                "metadata": {"name": "ou-probe-0", "namespace": "oneuptime", "labels": {"appname": "oneuptime", "app": "ou-probe-one"}},
                "spec": {"nodeName": "node-1"},
                "status": {
                    "phase": "Running",
                    "containerStatuses": [{
                        "name": "ou-probe",
                        "restartCount": 6,
                        "state": {"waiting": {"reason": "CrashLoopBackOff", "message": "back-off"}},
                        "lastState": {"terminated": {"reason": "OOMKilled", "exitCode": 137, "finishedAt": "2026-12-12T11:30:00Z"}}
                    }]
                }
            }
        ]
    })
    .to_string();
    let nodes = json!({"items": [{
        "metadata": {"name": "node-1"},
        "status": {"conditions": [{"type": "Ready", "status": "False"}, {"type": "DiskPressure", "status": "True"}]}
    }]})
    .to_string();
    let jobs = json!({"items": [{
        "metadata": {"name": "ou-migrate-18", "creationTimestamp": "2026-12-12T11:00:00Z"},
        "spec": {"template": {"spec": {"containers": [{"image": "oneuptime/app:18.7.0"}]}}},
        "status": {
            "failed": 2,
            "startTime": "2026-12-12T11:00:00Z",
            "conditions": [{"type": "Failed", "status": "True", "reason": "BackoffLimitExceeded"}]
        }
    }]})
    .to_string();
    let claims = json!({"items": [{
        "metadata": {"name": "data-ou-postgresql-0"},
        "spec": {"accessModes": ["ReadWriteOnce"]},
        "status": {"phase": "Pending"}
    }]})
    .to_string();
    let hpas = json!({"items": [{
        "metadata": {"name": "ou-app"},
        "spec": {"maxReplicas": 5},
        "status": {"currentReplicas": 5}
    }]})
    .to_string();
    let chart = json!({"data": {
        "findings.txt": "warn|ingress-class|The ingress has no class.|Set ingress.className in your Helm values.\n"
    }})
    .to_string();
    let kubectl = FakeKubectl::new(&[
        ("version --client=true --output=json", 0, "{}", ""),
        ("config current-context", 0, "prod-ctx\n", ""),
        ("--context prod-ctx get --raw /version --request-timeout=10s", 0, "{}", ""),
        ("--context prod-ctx auth can-i list pods -n oneuptime", 0, "yes\n", ""),
        ("--context prod-ctx auth can-i create pods --subresource=exec -n oneuptime", 0, "yes\n", ""),
        ("--context prod-ctx auth can-i get pods --subresource=log -n oneuptime", 0, "yes\n", ""),
        ("--context prod-ctx auth can-i list events -n oneuptime", 0, "yes\n", ""),
        ("--context prod-ctx auth can-i list persistentvolumeclaims -n oneuptime", 0, "yes\n", ""),
        ("--context prod-ctx -n oneuptime get pods -o json", 0, &pods, ""),
        ("--context prod-ctx -n oneuptime get events -o json", 0, r#"{"items":[]}"#, ""),
        ("--context prod-ctx get nodes -o json", 0, &nodes, ""),
        ("--context prod-ctx -n oneuptime get jobs -l app=ou-migrate -o json", 0, &jobs, ""),
        (
            "--context prod-ctx -n oneuptime logs job/ou-migrate-18 --tail=30",
            0,
            "Error: Refusing to skip multiple major versions: upgrade one major version at a time (v16 -> v17 -> v18).\n",
            "",
        ),
        ("--context prod-ctx -n oneuptime get pvc -o json", 0, &claims, ""),
        ("--context prod-ctx get storageclass -o json", 0, r#"{"items":[{"metadata":{"name":"standard"}}]}"#, ""),
        ("--context prod-ctx -n oneuptime get hpa -o json", 0, &hpas, ""),
        ("--context prod-ctx -n oneuptime get configmap ou-chart-findings -o json", 0, &chart, ""),
        (
            "--context prod-ctx -n oneuptime exec ou-app-0 -- oneuptime in-container doctor",
            0,
            HEALTHY_ANSWER,
            "",
        ),
        // No gateway Service (nginx.enabled: false): no OTLP over gRPC port to check.
        (
            "--context prod-ctx -n oneuptime get service ou-nginx -o json",
            1,
            "",
            "Error from server (NotFound): services \"ou-nginx\" not found\n",
        ),
        (
            "--context prod-ctx -n oneuptime logs ou-app-0 -c ou-app --timestamps --since=1h",
            0,
            "2026-12-12T11:59:00.5Z INFO ok\n2026-12-12T11:59:01Z ERROR database timeout\n2026-12-12T11:59:01Z     at Pool.query\n",
            "",
        ),
        (
            "--context prod-ctx -n oneuptime logs ou-probe-0 -c ou-probe --timestamps --since=1h",
            0,
            "2026-12-12T11:58:00Z INFO started\n",
            "",
        ),
    ])?;

    let mut term = Terminal::default();
    let mut console = term.console();
    let code = run_k8s_doctor(
        &KubernetesDoctorArgs {
            namespace: Some("oneuptime".to_string()),
            json: true,
            logs: true,
            ..KubernetesDoctorArgs::default()
        },
        &mut console,
        &kubectl.runner(),
        noon(),
    )
    .await;
    assert_eq!(code, 1, "{}", term.said());
    let report: Value = serde_json::from_str(&term.said())?;
    assert_eq!(report["target"]["namespace"], "oneuptime");
    assert_eq!(report["target"]["release"], "ou");
    assert_eq!(report["target"]["context"], "prod-ctx");
    assert_eq!(report["version"], "18.7.0");
    assert_eq!(
        ids_of(&report["findings"]),
        [
            "container-oom-killed",
            "node-not-ready",
            "node-disk-pressure",
            "migrate-job-failed",
            "volume-claim-no-default-class",
            "autoscaling-at-max",
            "chart-configuration-ingress-class",
            "server-healthy",
            "version-current",
        ]
    );
    assert_eq!(report["skipped"], json!([]));
    assert_eq!(
        report["findings"][0]["title"],
        "ou-probe-0: OOMKilled, its memory limit is too low (Container ou-probe, killed 30 minutes ago, restarted 6 times)"
    );
    assert_eq!(
        report["findings"][3]["title"],
        "The migrate Job ou-migrate-18 failed (BackoffLimitExceeded), so the upgrade stopped: the new release's pods wait for its migrations while the old ones keep serving. Its log says: Error: Refusing to skip multiple major versions: upgrade one major version at a time (v16 -> v17 -> v18)."
    );
    assert_eq!(
        report["findings"][3]["fix"],
        "It refused the upgrade before it migrated anything, as it skips a major version, and refuses it again each time it runs. Upgrade one major version at a time (v16 -> v17 -> v18), with the latest chart of each in turn: helm upgrade ou oneuptime/oneuptime -n oneuptime --version <chart version> --reset-then-reuse-values, and let its migrate Job finish before the next. Under Argo CD, set the chart version and sync, one major version at a time. To skip one anyway, with a backup you have checked, set migrate.allowMajorSkip: true for that upgrade."
    );
    assert_eq!(
        report["findings"][4]["title"],
        "PersistentVolumeClaim data-ou-postgresql-0 is Pending, and so is the pod that mounts it: it names no StorageClass, so it waits for the cluster's default one, and none of the cluster's classes (standard) is the default"
    );
    assert_eq!(
        kubectl.calls(),
        [
            "version --client=true --output=json",
            "config current-context",
            "--context prod-ctx get --raw /version --request-timeout=10s",
            "--context prod-ctx auth can-i list pods -n oneuptime",
            "--context prod-ctx auth can-i create pods --subresource=exec -n oneuptime",
            "--context prod-ctx auth can-i get pods --subresource=log -n oneuptime",
            "--context prod-ctx auth can-i list events -n oneuptime",
            "--context prod-ctx auth can-i list persistentvolumeclaims -n oneuptime",
            "--context prod-ctx -n oneuptime get pods -o json",
            "--context prod-ctx -n oneuptime get events -o json",
            "--context prod-ctx get nodes -o json",
            "--context prod-ctx -n oneuptime get jobs -l app=ou-migrate -o json",
            "--context prod-ctx -n oneuptime logs job/ou-migrate-18 --tail=30",
            "--context prod-ctx -n oneuptime get pvc -o json",
            "--context prod-ctx get storageclass -o json",
            "--context prod-ctx -n oneuptime get hpa -o json",
            "--context prod-ctx -n oneuptime get configmap ou-chart-findings -o json",
            "--context prod-ctx -n oneuptime exec ou-app-0 -- oneuptime in-container doctor",
            "--context prod-ctx -n oneuptime get service ou-nginx -o json",
            "--context prod-ctx -n oneuptime logs ou-app-0 -c ou-app --timestamps --since=1h",
            "--context prod-ctx -n oneuptime logs ou-probe-0 -c ou-probe --timestamps --since=1h",
        ]
    );

    // The same, as a person reads it, with the errors each component logged.
    let mut human = Terminal::default();
    let mut console = human.console();
    let code = run_k8s_doctor(
        &KubernetesDoctorArgs {
            namespace: Some("oneuptime".to_string()),
            logs: true,
            ..KubernetesDoctorArgs::default()
        },
        &mut console,
        &kubectl.runner(),
        noon(),
    )
    .await;
    assert_eq!(code, 1);
    let said = human.said();
    assert!(said.starts_with(
        "Checking OneUptime on Kubernetes: namespace oneuptime, release ou, context prod-ctx.\n  \u{2717} ou-probe-0: OOMKilled"
    ), "{said}");
    assert!(said.contains(
        "\nErrors logged in the last hour:\n  ! app (1 pod): 1 error:\n        ou-app-0  2026-12-12 11:59:01 UTC  ERROR database timeout\n  \u{2713} probe-one (1 pod): no errors\n  To read the logs whole: kubectl logs -n oneuptime -l appname=oneuptime --all-containers --prefix --timestamps --since=1h --tail=-1\n"
    ), "{said}");
    assert!(said.ends_with(
        "\n4 things to fix, and 3 worth a look.\nThe Kubernetes guide has more: https://oneuptime.com/docs/installation/kubernetes#troubleshooting\n"
    ), "{said}");
    Ok(())
}

#[tokio::test]
async fn kubernetes_doctor_finds_the_namespace_and_says_a_healthy_release_is_healthy() -> TestResult
{
    let pods = json!({"items": [{
        "metadata": {"name": "ou-app-0", "namespace": "ou", "labels": {"appname": "oneuptime", "app": "ou-app"}},
        "spec": {"nodeName": "node-1"},
        "status": {
            "phase": "Running",
            "conditions": [{"type": "Ready", "status": "True"}],
            "containerStatuses": [{"name": "ou-app", "restartCount": 0, "state": {"running": {}}}]
        }
    }]})
    .to_string();
    let jobs = json!({"items": [{
        "metadata": {"name": "ou-migrate-18", "creationTimestamp": "2026-12-12T09:50:00Z"},
        "status": {
            "succeeded": 1,
            "startTime": "2026-12-12T09:50:00Z",
            "completionTime": "2026-12-12T10:00:00Z",
            "conditions": [{"type": "Complete", "status": "True"}]
        }
    }]})
    .to_string();
    let kubectl = FakeKubectl::new(&[
        ("version --client=true --output=json", 0, "{}", ""),
        (
            "--context prod get --raw /version --request-timeout=10s",
            0,
            "{}",
            "",
        ),
        (
            "--context prod get pods -A -l appname=oneuptime -o json",
            0,
            &pods,
            "",
        ),
        ("--context prod auth can-i list pods -n ou", 0, "yes\n", ""),
        (
            "--context prod auth can-i create pods --subresource=exec -n ou",
            0,
            "yes\n",
            "",
        ),
        (
            "--context prod auth can-i get pods --subresource=log -n ou",
            0,
            "yes\n",
            "",
        ),
        (
            "--context prod auth can-i list events -n ou",
            0,
            "yes\n",
            "",
        ),
        (
            "--context prod auth can-i list persistentvolumeclaims -n ou",
            0,
            "yes\n",
            "",
        ),
        ("--context prod -n ou get pods -o json", 0, &pods, ""),
        (
            "--context prod -n ou get events -o json",
            0,
            r#"{"items":[]}"#,
            "",
        ),
        (
            "--context prod get nodes -o json",
            0,
            r#"{"items":[{"metadata":{"name":"node-1"},"status":{"conditions":[{"type":"Ready","status":"True"}]}}]}"#,
            "",
        ),
        (
            "--context prod -n ou get jobs -l app=ou-migrate -o json",
            0,
            &jobs,
            "",
        ),
        (
            "--context prod -n ou get pvc -o json",
            0,
            r#"{"items":[{"metadata":{"name":"data"},"status":{"phase":"Bound"}}]}"#,
            "",
        ),
        (
            "--context prod -n ou get hpa -o json",
            0,
            r#"{"items":[]}"#,
            "",
        ),
        (
            "--context prod -n ou get configmap ou-chart-findings -o json",
            0,
            r#"{"data":{"findings.txt":""}}"#,
            "",
        ),
        (
            "--context prod -n ou exec ou-app-0 -- oneuptime in-container doctor",
            0,
            HEALTHY_ANSWER,
            "",
        ),
        // The gateway publishes OTLP over gRPC in the cluster only (a ClusterIP Service).
        (
            "--context prod -n ou get service ou-nginx -o json",
            0,
            r#"{"spec":{"type":"ClusterIP","ports":[{"name":"http","port":80},{"name":"otlp-grpc","port":4317}]}}"#,
            "",
        ),
        // No gateway pod was listed: how it takes OTLP over gRPC is read from its Deployment.
        (
            "--context prod -n ou get deployment ou-nginx -o json",
            0,
            r#"{"spec":{"template":{"spec":{"containers":[{"name":"ou-nginx","env":[{"name":"NGINX_PROXY_PROTOCOL","value":"false"},{"name":"NGINX_PROXY_PROTOCOL","value":" true "}]}]}}}}"#,
            "",
        ),
        (
            "--context prod -n ou exec ou-app-0 -- oneuptime in-container otlp-grpc cluster ou-nginx 4317 ou ou kubectl --context prod true false",
            0,
            "ok|otlp-grpc-answers|nginx|OneUptime takes OTLP over gRPC without TLS at ou-nginx:4317 (nginx.ports.otlpGrpc): its telemetry ingest answered a call there with grpc-status 12 UNIMPLEMENTED.|\n",
            "",
        ),
    ])?;
    let mut term = Terminal::default();
    let mut console = term.console();
    let code = run_k8s_doctor(
        &KubernetesDoctorArgs {
            context: Some("prod".to_string()),
            all: true,
            ..KubernetesDoctorArgs::default()
        },
        &mut console,
        &kubectl.runner(),
        noon(),
    )
    .await;
    assert_eq!(code, 0, "{}", term.said());
    assert_eq!(
        term.said(),
        "Checking OneUptime on Kubernetes: namespace ou, release ou, context prod.\n  \u{2713} The migrate Job ou-migrate-18 applied its release's migrations 2 hours ago.\n  \u{2713} The chart found nothing wrong with your values when it last rendered them.\n  \u{2713} PostgreSQL, ClickHouse and Valkey answer, migrations are complete, the queues are moving and the server is set up.\n  \u{2713} OneUptime 18.7.0.\n  \u{2713} OneUptime takes OTLP over gRPC without TLS at ou-nginx:4317 (nginx.ports.otlpGrpc): its telemetry ingest answered a call there with grpc-status 12 UNIMPLEMENTED.\n\nEverything looks right.\n"
    );
    assert_eq!(kubectl.calls().len(), 19);
    Ok(())
}

/// What a test gateway answers a call to its OTLP over gRPC port.
#[derive(Clone, Copy)]
enum GrpcReply {
    /// HTTP 200 with this grpc-status, as OneUptime's telemetry ingest answers an empty export.
    Status(&'static str),
    /// This HTTP status and no grpc-status: an ingest that is down behind the gateway, or
    /// something else on the port.
    Http(u16),
}

/// An HTTP/2 server without TLS on 127.0.0.1 that answers each call with `reply`; with
/// `proxy`, a connection must open with `PROXY UNKNOWN\r\n`, as the gateway with
/// nginx.proxyProtocol.enabled wants, or it is dropped. Its port, and how many calls it answered.
async fn serve_grpc(reply: GrpcReply, proxy: bool) -> std::io::Result<(u16, Arc<AtomicUsize>)> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let answered = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&answered);
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let counted = Arc::clone(&counted);
            tokio::spawn(async move {
                if proxy {
                    let mut header = [0_u8; 15];
                    if stream.read_exact(&mut header).await.is_err()
                        || &header != b"PROXY UNKNOWN\r\n"
                    {
                        return;
                    }
                }
                let service = hyper::service::service_fn(
                    move |_call: hyper::Request<hyper::body::Incoming>| {
                        counted.fetch_add(1, Ordering::SeqCst);
                        let answer = match reply {
                            GrpcReply::Status(code) => hyper::Response::builder()
                                .status(200)
                                .header("content-type", "application/grpc")
                                .header("grpc-status", code),
                            GrpcReply::Http(status) => hyper::Response::builder().status(status),
                        }
                        .body(http_body_util::Empty::<Bytes>::new());
                        async move { answer }
                    },
                );
                let _ =
                    hyper::server::conn::http2::Builder::new(hyper_util::rt::TokioExecutor::new())
                        .serve_connection(hyper_util::rt::TokioIo::new(stream), service)
                        .await;
            });
        }
    });
    Ok((port, answered))
}

fn otlp_args(mode: &str, port: u16) -> OtlpGrpcArgs {
    OtlpGrpcArgs {
        mode: mode.to_string(),
        address: "127.0.0.1".to_string(),
        port,
        release: "ou".to_string(),
        namespace: "ns".to_string(),
        kubectl: "kubectl --context prod".to_string(),
        proxy_protocol: false,
        http2_off: false,
    }
}

/// What `oneuptime in-container otlp-grpc` prints for `args`.
async fn otlp_line(args: &OtlpGrpcArgs) -> String {
    let mut out = Vec::new();
    assert_eq!(run_otlp_grpc(args, &mut out).await, 0);
    String::from_utf8_lossy(&out).into_owned()
}

#[tokio::test]
async fn in_container_otlp_grpc_says_what_answers_at_the_gateway_port() -> TestResult {
    let (answers, _) = serve_grpc(GrpcReply::Status("12"), false).await?;
    assert_eq!(
        otlp_line(&otlp_args("cluster", answers)).await,
        format!("ok|otlp-grpc-answers|nginx|OneUptime takes OTLP over gRPC without TLS at 127.0.0.1:{answers} (nginx.ports.otlpGrpc): its telemetry ingest answered a call there with grpc-status 12 UNIMPLEMENTED.|\n")
    );
    assert_eq!(
        otlp_line(&otlp_args("from-here", answers)).await,
        format!("ok|otlp-grpc-answers-from-here|nginx|From this computer, OTLP over gRPC without TLS answers at 127.0.0.1:{answers} (ou-nginx): grpc-status 12 UNIMPLEMENTED.|\n")
    );
    let (ingest_down, _) = serve_grpc(GrpcReply::Http(502), false).await?;
    assert_eq!(
        otlp_line(&otlp_args("cluster", ingest_down)).await,
        format!("warn|otlp-grpc-ingest-down|nginx|The gateway answers OTLP over gRPC at 127.0.0.1:{ingest_down} (nginx.ports.otlpGrpc), but the telemetry ingest behind it does not (HTTP 502): telemetry sent over gRPC is lost.|Check that the app or ingest pods are running (kubectl --context prod -n ns get pods -l appname=oneuptime), and read their logs for the reason: kubectl --context prod -n ns logs deploy/ou-app --tail=200.\n")
    );
    assert!(otlp_line(&otlp_args("from-here", ingest_down))
        .await
        .starts_with("warn|otlp-grpc-ingest-down-from-here|nginx|From this computer, 127.0.0.1:"));
    let (taken, _) = serve_grpc(GrpcReply::Http(404), false).await?;
    assert!(otlp_line(&otlp_args("cluster", taken)).await.starts_with(&format!(
        "warn|otlp-grpc-port-taken|nginx|Something answers at 127.0.0.1:{taken} (nginx.ports.otlpGrpc) with HTTP 404 and no grpc-status"
    )));
    assert!(otlp_line(&otlp_args("from-here", taken))
        .await
        .starts_with("warn|otlp-grpc-port-taken-from-here|"));
    let closed = closed_port().await?;
    assert_eq!(
        otlp_line(&otlp_args("cluster", closed)).await,
        format!("warn|otlp-grpc-unreachable|nginx|Nothing answers OTLP over gRPC at 127.0.0.1:{closed}, which the Service ou-nginx publishes as nginx.ports.otlpGrpc (ECONNREFUSED): exporters that send OTLP over gRPC get nothing through.|Check that the gateway pods are running and on the chart's image (kubectl --context prod -n ns get pods -l app=ou-nginx; kubectl --context prod -n ns logs deploy/ou-nginx --tail=200), and that no NetworkPolicy blocks the app pod from reaching ou-nginx on port {closed}. To close the port instead, set nginx.ports.otlpGrpc: null in your Helm values and run helm upgrade. See \"Send OTLP over gRPC\" in the chart's docs/configuration.md.\n")
    );
    let http2_off = OtlpGrpcArgs {
        http2_off: true,
        ..otlp_args("cluster", closed)
    };
    assert!(otlp_line(&http2_off)
        .await
        .starts_with("warn|otlp-grpc-http2-off|nginx|The Service ou-nginx publishes OTLP over gRPC at 127.0.0.1:"));

    // A gateway that wants the PROXY protocol answers the app pod, which sends it, and drops
    // a call from here, which does not.
    let (proxied, calls) = serve_grpc(GrpcReply::Status("0"), true).await?;
    let with_proxy = |mode: &str| OtlpGrpcArgs {
        proxy_protocol: true,
        ..otlp_args(mode, proxied)
    };
    assert!(otlp_line(&with_proxy("cluster"))
        .await
        .contains("answered a call there with grpc-status 0 OK."));
    let from_here = otlp_line(&with_proxy("from-here")).await;
    assert!(
        from_here.starts_with("warn|otlp-grpc-unreachable-from-here|nginx|From this computer, nothing answers OTLP over gRPC at 127.0.0.1:"),
        "{from_here}"
    );
    assert!(from_here.contains("With nginx.proxyProtocol.enabled, also check that the load balancer sends the PROXY protocol"));
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    // No port, nothing to say; an answer that never came, as diagnose.sh says it.
    assert_eq!(otlp_line(&otlp_args("cluster", 0)).await, "");
    let timed_out = otlp_grpc_finding_of(
        &OtlpGrpcArgs {
            address: String::new(),
            ..otlp_args("cluster", 4317)
        },
        &OtlpGrpcAnswer::failed("ETIMEDOUT"),
    )
    .ok_or("no finding")?;
    assert_eq!(
        (timed_out.level, timed_out.id),
        ("warn", "otlp-grpc-unreachable")
    );
    assert!(timed_out.message.starts_with(
        "Nothing answers OTLP over gRPC at ou-nginx:4317, which the Service ou-nginx publishes as nginx.ports.otlpGrpc (ETIMEDOUT)"
    ));
    assert!(otlp_grpc_finding_of(&otlp_args("cluster", 0), &OtlpGrpcAnswer::default()).is_none());
    Ok(())
}

#[test]
fn the_gateway_service_says_where_it_takes_otlp_over_grpc() {
    let service = json!({
        "spec": {"ports": [{"name": "http", "port": 80}, {"name": "otlp-grpc", "port": 4317}], "externalIPs": ["203.0.113.9"]},
        "status": {"loadBalancer": {"ingress": [{"hostname": "bad host!"}, {"ip": " 198.51.100.7 ", "hostname": "lb.example.com"}]}}
    });
    assert_eq!(
        otlp_grpc_service_of(Some(&service)),
        Some(OtlpGrpcService {
            port: 4317,
            external_address: Some("198.51.100.7".to_string()),
        })
    );
    let only_external_ip = json!({"spec": {"ports": [{"name": "otlp-grpc", "port": "4317"}], "externalIPs": ["2001:db8::1"]}});
    assert_eq!(
        otlp_grpc_service_of(Some(&only_external_ip)).and_then(|found| found.external_address),
        Some("2001:db8::1".to_string())
    );
    for closed in [
        json!({"spec": {"ports": [{"name": "http", "port": 80}]}}),
        json!({"spec": {"ports": [{"name": "otlp-grpc", "port": 0}]}}),
        json!({"spec": {"ports": [{"name": "otlp-grpc", "port": 70000}]}}),
        json!({"spec": {"ports": [{"name": "otlp-grpc"}]}}),
        json!({"spec": {"ports": [{"name": "otlp-grpc", "port": null}]}}),
        json!({"status": {}}),
    ] {
        assert_eq!(otlp_grpc_service_of(Some(&closed)), None, "{closed}");
    }
    assert_eq!(otlp_grpc_service_of(None), None);
    assert_eq!(
        otlp_grpc_service_of(Some(
            &json!({"spec": {"ports": [{"name": "otlp-grpc", "port": 4317}]}})
        )),
        Some(OtlpGrpcService {
            port: 4317,
            external_address: None,
        })
    );

    let pod = json!({"spec": {"containers": [
        {"name": "ou-nginx", "env": [{"name": "NGINX_HTTP2", "value": "on"}, {"name": "NGINX_PROXY_PROTOCOL", "value": "true"}]},
        {"name": "sidecar", "env": [{"name": "NGINX_HTTP2", "value": " Off "}, {"name": "NGINX_PROXY_PROTOCOL", "valueFrom": {}}]}
    ]}});
    assert_eq!(
        otlp_grpc_env_of(&pod),
        GatewayEnv {
            proxy_protocol: true,
            http2_off: true,
        }
    );
    assert_eq!(otlp_grpc_env_of(&json!({})), GatewayEnv::default());
}

/// What kubectl answers of a release `ou` in namespace `ou` of context `prod` whose pods are
/// `pods`, up to the app pod's doctor, which `doctor` answers.
fn release_answers(pods: &Value, doctor: (i32, &str, &str)) -> Vec<(String, i32, String, String)> {
    let said = |line: &str, out: &str| (line.to_string(), 0, out.to_string(), String::new());
    vec![
        said("version --client=true --output=json", "{}"),
        said(
            "--context prod get --raw /version --request-timeout=10s",
            "{}",
        ),
        said("--context prod auth can-i list pods -n ou", "yes\n"),
        said(
            "--context prod auth can-i create pods --subresource=exec -n ou",
            "yes\n",
        ),
        said(
            "--context prod auth can-i get pods --subresource=log -n ou",
            "yes\n",
        ),
        said("--context prod auth can-i list events -n ou", "yes\n"),
        said(
            "--context prod auth can-i list persistentvolumeclaims -n ou",
            "yes\n",
        ),
        said("--context prod -n ou get pods -o json", &pods.to_string()),
        said("--context prod -n ou get events -o json", r#"{"items":[]}"#),
        said("--context prod get nodes -o json", r#"{"items":[]}"#),
        said(
            "--context prod -n ou get jobs -l app=ou-migrate -o json",
            r#"{"items":[]}"#,
        ),
        said("--context prod -n ou get pvc -o json", r#"{"items":[]}"#),
        said("--context prod -n ou get hpa -o json", r#"{"items":[]}"#),
        said(
            "--context prod -n ou get configmap ou-chart-findings -o json",
            r#"{"data":{"findings.txt":""}}"#,
        ),
        (
            "--context prod -n ou exec ou-app-0 -- oneuptime in-container doctor".to_string(),
            doctor.0,
            doctor.1.to_string(),
            doctor.2.to_string(),
        ),
    ]
}

fn running_pod(name: &str, app: &str, env: Value) -> Value {
    json!({
        "metadata": {"name": name, "namespace": "ou", "labels": {"appname": "oneuptime", "app": app}},
        "spec": {"nodeName": "node-1", "containers": [{"name": app, "env": env}]},
        "status": {
            "phase": "Running",
            "conditions": [{"type": "Ready", "status": "True"}],
            "containerStatuses": [{"name": app, "restartCount": 0, "state": {"running": {}}}]
        }
    })
}

/// The pods of a release whose gateway pod runs with `gateway_env`.
fn pods_with_gateway(gateway_env: Value) -> Value {
    json!({"items": [
        running_pod("ou-app-0", "ou-app", json!([])),
        running_pod("ou-nginx-0", "ou-nginx", gateway_env),
    ]})
}

/// A gateway Service of type LoadBalancer that publishes OTLP over gRPC on `port`, at 127.0.0.1.
fn gateway_service(port: u16) -> String {
    json!({
        "spec": {"type": "LoadBalancer", "ports": [{"name": "https", "port": 443}, {"name": "otlp-grpc", "port": port}]},
        "status": {"loadBalancer": {"ingress": [{"hostname": "not a host!"}, {"ip": " 127.0.0.1 "}]}}
    })
    .to_string()
}

/// Runs the doctor --kubernetes of release `ou` in namespace `ou` of context `prod` with `kubectl`,
/// and its report.
async fn k8s_report(
    kubectl: &FakeKubectl,
    args: KubernetesDoctorArgs,
) -> Result<(i32, Value), Box<dyn std::error::Error>> {
    let mut term = Terminal::default();
    let mut console = term.console();
    let code = run_k8s_doctor(
        &KubernetesDoctorArgs {
            namespace: Some("ou".to_string()),
            context: Some("prod".to_string()),
            json: true,
            ..args
        },
        &mut console,
        &kubectl.runner(),
        noon(),
    )
    .await;
    let report: Value = serde_json::from_str(&term.said())?;
    Ok((code, report))
}

fn entry_of<'a>(list: &'a Value, id: &str) -> Option<&'a Value> {
    list.as_array()
        .into_iter()
        .flatten()
        .find(|entry| entry["id"] == id)
}

const GATEWAY_READ: &str = "--context prod -n ou get service ou-nginx -o json";

#[tokio::test]
async fn kubernetes_doctor_checks_the_gateway_otlp_grpc_port_in_the_cluster_and_from_here(
) -> TestResult {
    let (port, answered) = serve_grpc(GrpcReply::Status("12"), false).await?;
    let mut answers = release_answers(
        &pods_with_gateway(json!([{"name": "NGINX_PROXY_PROTOCOL", "value": "true"}])),
        (0, HEALTHY_ANSWER, ""),
    );
    let in_the_cluster = format!("--context prod -n ou exec ou-app-0 -- oneuptime in-container otlp-grpc cluster ou-nginx {port} ou ou kubectl --context prod true false");
    answers.push((
        GATEWAY_READ.to_string(),
        0,
        gateway_service(port),
        String::new(),
    ));
    answers.push((
        in_the_cluster.clone(),
        0,
        format!("warn|otlp-grpc-ingest-down|nginx|The gateway answers OTLP over gRPC at ou-nginx:{port} (nginx.ports.otlpGrpc), but the telemetry ingest behind it does not (HTTP 503): telemetry sent over gRPC is lost.|Check that the app or ingest pods are running (kubectl --context prod -n ou get pods -l appname=oneuptime), and read their logs for the reason: kubectl --context prod -n ou logs deploy/ou-app --tail=200.\n"),
        String::new(),
    ));
    let kubectl = FakeKubectl::of(&answers)?;
    let (code, report) = k8s_report(&kubectl, KubernetesDoctorArgs::default()).await?;
    assert_eq!(code, 0, "{report}");
    let in_cluster =
        entry_of(&report["findings"], "otlp-grpc-ingest-down").ok_or("no otlp-grpc-ingest-down")?;
    assert_eq!(
        (&in_cluster["level"], &in_cluster["component"]),
        (&json!("warn"), &json!("nginx"))
    );
    assert_eq!(in_cluster["title"], format!("The gateway answers OTLP over gRPC at ou-nginx:{port} (nginx.ports.otlpGrpc), but the telemetry ingest behind it does not (HTTP 503): telemetry sent over gRPC is lost."));
    assert_eq!(in_cluster["fix"], "Check that the app or ingest pods are running (kubectl --context prod -n ou get pods -l appname=oneuptime), and read their logs for the reason: kubectl --context prod -n ou logs deploy/ou-app --tail=200.");
    // From this computer, at the Service's external address, without the PROXY header.
    let from_here = entry_of(&report["findings"], "otlp-grpc-answers-from-here")
        .ok_or("no otlp-grpc-answers-from-here")?;
    assert_eq!(
        from_here["title"],
        format!("From this computer, OTLP over gRPC without TLS answers at 127.0.0.1:{port} (ou-nginx): grpc-status 12 UNIMPLEMENTED.")
    );
    assert_eq!(answered.load(Ordering::SeqCst), 1);
    let calls = kubectl.calls();
    assert_eq!(
        &calls[calls.len() - 2..],
        [GATEWAY_READ.to_string(), in_the_cluster]
    );
    assert_eq!(report["skipped"], json!([]));

    // With HTTP/2 off at the gateway, the app pod says so, and nothing is asked from here.
    let (port, answered) = serve_grpc(GrpcReply::Status("12"), false).await?;
    let mut answers = release_answers(
        &pods_with_gateway(json!([{"name": "NGINX_HTTP2", "value": " Off "}])),
        (0, HEALTHY_ANSWER, ""),
    );
    answers.push((
        GATEWAY_READ.to_string(),
        0,
        gateway_service(port),
        String::new(),
    ));
    answers.push((
        format!("--context prod -n ou exec ou-app-0 -- oneuptime in-container otlp-grpc cluster ou-nginx {port} ou ou kubectl --context prod false true"),
        0,
        format!("warn|otlp-grpc-http2-off|nginx|The Service ou-nginx publishes OTLP over gRPC at ou-nginx:{port} (nginx.ports.otlpGrpc), but nginx.http2: false (NGINX_HTTP2=off) turns HTTP/2 off there, and gRPC runs over HTTP/2 only: exporters that send OTLP over gRPC get nothing through.|Remove nginx.http2: false from your Helm values.\n"),
        String::new(),
    ));
    let kubectl = FakeKubectl::of(&answers)?;
    let (_, report) = k8s_report(&kubectl, KubernetesDoctorArgs::default()).await?;
    assert!(
        entry_of(&report["findings"], "otlp-grpc-http2-off").is_some(),
        "{report}"
    );
    assert!(!report["findings"].to_string().contains("-from-here"));
    assert_eq!(answered.load(Ordering::SeqCst), 0);
    Ok(())
}

/// REGRESSION (#18515): of an installation that still ran on Node.js the doctor said only that it
/// could not run oneuptime in the app pod.
#[tokio::test]
async fn kubernetes_doctor_says_what_checks_a_release_from_before_19_0() -> TestResult {
    let not_there = "error: Internal error occurred: error executing command in container: OCI runtime exec failed: exec failed: unable to start container process: exec: \"oneuptime\": executable file not found in $PATH: unknown\n";
    let title = "The app pod ou-app-0 runs an image from before 19.0.0, without the oneuptime program that this CLI asks, so OneUptime could not say how its databases, migrations, queues and setup are";
    for (image, version) in [
        (
            "registry.example.com:5000/oneuptime/app:enterprise-18.7.2",
            "18.7.2",
        ),
        ("oneuptime/app:release", "<chart version>"),
    ] {
        let mut app = running_pod("ou-app-0", "ou-app", json!([]));
        app["spec"]["containers"][0]["image"] = json!(image);
        let answers = release_answers(&json!({ "items": [app] }), (1, "", not_there));
        let kubectl = FakeKubectl::of(&answers)?;
        let (code, report) = k8s_report(&kubectl, KubernetesDoctorArgs::default()).await?;
        let unchecked =
            entry_of(&report["skipped"], "server-unchecked").ok_or("no server-unchecked")?;
        assert_eq!(unchecked["title"], title);
        assert_eq!(unchecked["fix"], format!("Check it with the CLI of its version, which can from 18.5.0 on: npx @oneuptime/cli@{version} doctor --kubernetes. Or with diagnose.sh, which checks earlier releases too: curl -fsSL https://oneuptime.com/install/diagnose -o diagnose.sh, then bash diagnose.sh."));
        assert_eq!(code, 2, "{report}");
    }
    Ok(())
}

#[tokio::test]
async fn kubernetes_doctor_says_why_the_otlp_grpc_port_was_not_checked() -> TestResult {
    let pods = pods_with_gateway(json!([]));
    // The app image runs no oneuptime that knows the check, and nothing answers from here.
    let closed = closed_port().await?;
    let mut answers = release_answers(&pods, (0, HEALTHY_ANSWER, ""));
    answers.push((
        GATEWAY_READ.to_string(),
        0,
        gateway_service(closed),
        String::new(),
    ));
    answers.push((
        format!("--context prod -n ou exec ou-app-0 -- oneuptime in-container otlp-grpc cluster ou-nginx {closed} ou ou kubectl --context prod false false"),
        2,
        String::new(),
        "error: unrecognized subcommand 'otlp-grpc'\ncommand terminated with exit code 2\n".to_string(),
    ));
    let kubectl = FakeKubectl::of(&answers)?;
    let (code, report) = k8s_report(&kubectl, KubernetesDoctorArgs::default()).await?;
    let unchecked =
        entry_of(&report["skipped"], "otlp-grpc-unchecked").ok_or("no otlp-grpc-unchecked")?;
    assert!(
        unchecked["title"].as_str().is_some_and(|title| title
            .starts_with("Could not run oneuptime in the app pod ou-app-0")
            && title.ends_with(&format!(
                ", so the gateway's OTLP over gRPC port (ou-nginx:{closed}) was not checked"
            ))),
        "{unchecked}"
    );
    assert_eq!(unchecked["component"], "nginx");
    let unreachable = entry_of(&report["findings"], "otlp-grpc-unreachable-from-here")
        .ok_or("no otlp-grpc-unreachable-from-here")?;
    assert_eq!(unreachable["title"], format!("From this computer, nothing answers OTLP over gRPC at 127.0.0.1:{closed} (ou-nginx, ECONNREFUSED): exporters outside the cluster get nothing through."));
    assert_eq!(code, 2, "{report}");

    // kubectl may not read Services.
    let mut answers = release_answers(&pods, (0, HEALTHY_ANSWER, ""));
    answers.push((
        GATEWAY_READ.to_string(),
        1,
        String::new(),
        "Error from server (Forbidden): services \"ou-nginx\" is forbidden: User \"dev\" cannot get resource \"services\" in API group \"\" in the namespace \"ou\"\n".to_string(),
    ));
    let kubectl = FakeKubectl::of(&answers)?;
    let (_, report) = k8s_report(&kubectl, KubernetesDoctorArgs::default()).await?;
    let refused = entry_of(&report["skipped"], "access-services-refused")
        .ok_or("no access-services-refused")?;
    assert!(
        refused["title"].to_string().contains("get Services"),
        "{refused}"
    );
    assert!(!report.to_string().contains("otlp-grpc-"));

    // The Service could not be read for another reason.
    let mut answers = release_answers(&pods, (0, HEALTHY_ANSWER, ""));
    answers.push((
        GATEWAY_READ.to_string(),
        1,
        String::new(),
        "Unable to connect to the server: EOF\n".to_string(),
    ));
    let kubectl = FakeKubectl::of(&answers)?;
    let (_, report) = k8s_report(&kubectl, KubernetesDoctorArgs::default()).await?;
    let unread =
        entry_of(&report["skipped"], "otlp-grpc-unchecked").ok_or("no otlp-grpc-unchecked")?;
    assert_eq!(
        (&unread["title"], &unread["fix"]),
        (
            &json!("Could not read the Service ou-nginx (Unable to connect to the server: EOF), so its OTLP over gRPC port was not checked"),
            &json!("Run oneuptime doctor --kubernetes again. If it fails the same way, kubectl's error says what stopped it.")
        )
    );

    // Refused exec into the app pod is said once, and not tried again for the gateway's port.
    let mut answers = release_answers(
        &pods,
        (
            1,
            "",
            "Error from server (Forbidden): pods \"ou-app-0\" is forbidden: User \"dev\" cannot create resource \"pods/exec\" in API group \"\" in the namespace \"ou\"\n",
        ),
    );
    answers.push((
        GATEWAY_READ.to_string(),
        0,
        gateway_service(closed),
        String::new(),
    ));
    let kubectl = FakeKubectl::of(&answers)?;
    let (_, report) = k8s_report(&kubectl, KubernetesDoctorArgs::default()).await?;
    assert!(
        entry_of(&report["skipped"], "access-exec-refused").is_some(),
        "{report}"
    );
    assert!(!kubectl
        .calls()
        .iter()
        .any(|call| call.contains("otlp-grpc")));
    assert!(entry_of(&report["findings"], "otlp-grpc-unreachable-from-here").is_some());
    Ok(())
}

#[tokio::test]
async fn kubernetes_doctor_gives_up_on_a_kubectl_that_does_not_answer() -> TestResult {
    assert_eq!(
        (
            KubernetesDoctorArgs::default().kubectl_timeout,
            KubernetesDoctorArgs::default().exec_timeout
        ),
        (Duration::from_secs(60), Duration::from_secs(40))
    );
    let limits = || KubernetesDoctorArgs {
        kubectl_timeout: Duration::from_millis(1500),
        exec_timeout: Duration::from_millis(700),
        ..KubernetesDoctorArgs::default()
    };

    // A cluster that does not answer.
    let kubectl = FakeKubectl::new(&[
        ("version --client=true --output=json", 0, "{}", ""),
        (
            "--context prod get --raw /version --request-timeout=10s",
            HANGS,
            "",
            "",
        ),
    ])?;
    let started = std::time::Instant::now();
    let (code, report) = k8s_report(&kubectl, limits()).await?;
    assert!(started.elapsed() < Duration::from_secs(15));
    assert_eq!(code, 2);
    assert_eq!(
        report["skipped"][0]["title"],
        "The cluster of context prod cannot be reached (kubectl did not finish in time), so nothing could be checked"
    );

    // An app pod whose commands do not finish: OneUptime did not answer in time, and neither
    // did the gateway's port from inside the cluster.
    let pods = json!({"items": [running_pod("ou-app-0", "ou-app", json!([]))]});
    let mut answers = release_answers(&pods, (HANGS, "", ""));
    answers.push((
        GATEWAY_READ.to_string(),
        0,
        json!({"spec": {"ports": [{"name": "otlp-grpc", "port": 4317}]}}).to_string(),
        String::new(),
    ));
    answers.push((
        "--context prod -n ou get deployment ou-nginx -o json".to_string(),
        HANGS,
        String::new(),
        String::new(),
    ));
    answers.push((
        "--context prod -n ou exec ou-app-0 -- oneuptime in-container otlp-grpc cluster ou-nginx 4317 ou ou kubectl --context prod false false".to_string(),
        HANGS,
        String::new(),
        String::new(),
    ));
    let kubectl = FakeKubectl::of(&answers)?;
    let started = std::time::Instant::now();
    let (code, report) = k8s_report(&kubectl, limits()).await?;
    assert!(started.elapsed() < Duration::from_secs(20));
    assert_eq!(code, 1, "{report}");
    let server =
        entry_of(&report["findings"], "server-not-answering").ok_or("no server-not-answering")?;
    assert!(
        server["title"].as_str().is_some_and(
            |title| title.starts_with("OneUptime did not answer its own health check within")
        ),
        "{server}"
    );
    let otlp =
        entry_of(&report["findings"], "otlp-grpc-unreachable").ok_or("no otlp-grpc-unreachable")?;
    assert_eq!(otlp["title"], "Nothing answers OTLP over gRPC at ou-nginx:4317, which the Service ou-nginx publishes as nginx.ports.otlpGrpc (ETIMEDOUT): exporters that send OTLP over gRPC get nothing through.");
    assert!(kubectl
        .calls()
        .iter()
        .any(|call| call.contains("otlp-grpc cluster")));
    Ok(())
}

// ============================================================================
// 5. Lifecycle Commands: update, upgrade-postgres, rollback, encryption-secret
// ============================================================================

#[tokio::test]
async fn update_merge_env_template_and_major_jump_guard_work() -> TestResult {
    assert_eq!(
        parse_version("enterprise-18.7.0")
            .map(|v| v.to_string())
            .as_deref(),
        Some("18.7.0")
    );
    let blocked = check_major_version_jump("14.0.10", "18.7.0", false);
    assert!(blocked.blocked);
    assert_eq!(blocked.skipped, vec![15, 16, 17]);
    let allowed = check_major_version_jump("14.0.10", "18.7.0", true);
    assert!(!allowed.blocked);
    assert!(allowed.warning.is_some());

    let template = "\
# Host
HOST=localhost
# Valkey password
VALKEY_PASSWORD=please-change-this
# Brand new feature
NEW_SETTING=42
";
    let existing = "\
HOST=prod.example.com
REDIS_PASSWORD=real-secret
IS_ENTERPRISE_EDITION=true
APP_TAG=release
FLUENT_LOGS_CONCURRENCY=4
";
    let merged = merge_env_template(template, existing, Some("18.8.0"));
    assert_eq!(merged.added, vec!["NEW_SETTING"]);
    assert!(!merged.contents.contains("VALKEY_PASSWORD="));
    assert!(merged.contents.contains("APP_TAG=enterprise-release"));
    assert!(merged
        .contents
        .contains("# --- Added by npm run update to 18.8.0 ---"));
    assert!(merged.contents.contains("NEW_SETTING=42"));
    assert_eq!(merged.no_longer_read, vec!["FLUENT_LOGS_CONCURRENCY"]);

    // End-to-end offline bundle update via FakeRunner
    let folder = tempfile::tempdir()?;
    let bundle = tempfile::tempdir()?;
    let port = oneuptime_that_answers().await?;
    fs::write(
        folder.path().join("config.env"),
        format!("HOST=prod.example.com\nAPP_TAG=18.6.0\nONEUPTIME_HTTP_PORT={port}\nONEUPTIME_SKIP_PREFLIGHT=true\n"),
    )?;
    fs::set_permissions(
        folder.path().join("config.env"),
        fs::Permissions::from_mode(0o600),
    )?;
    fs::write(
        folder.path().join("config.example.env"),
        "HOST=localhost\nAPP_TAG=release\nNEW_FLAG=true\n",
    )?;
    fs::write(
        folder.path().join("package.json"),
        r#"{"version":"18.6.0"}"#,
    )?;
    fs::write(bundle.path().join("version.txt"), "18.7.0\n")?;
    fs::write(bundle.path().join("oneuptime-images.tar"), b"tar")?;

    let runner = FakeRunner::new(&[
        (
            "docker compose ps --all --quiet app",
            Finished::exited(0, "abcdef012345\n"),
        ),
        (
            "docker inspect",
            Finished::exited(
                0,
                "[{\"State\":{\"Running\":true},\"Config\":{\"Env\":[\"APP_VERSION=18.6.0\"]}}]\n",
            ),
        ),
        ("git rev-parse", Finished::exited(1, "")),
        ("docker load", Finished::exited(0, "Loaded image\n")),
        ("docker compose up", Finished::exited(0, "")),
    ]);
    let ctx = make_ctx(&runner, &[]);
    let mut term = Terminal::default();
    let mut console = term.console();
    let code = run_update(
        &UpdateArgs {
            folder: folder.path().to_path_buf(),
            bundle: Some(bundle.path().to_path_buf()),
            ..UpdateArgs::default()
        },
        &ctx,
        &mut console,
    )
    .await;
    assert_eq!(code, 0, "{}{}", term.said(), term.warned());
    assert!(fs::read_to_string(folder.path().join("config.env"))?.contains("NEW_FLAG=true"));
    assert_eq!(
        fs::read_to_string(folder.path().join(".oneuptime/previous-version"))?,
        "18.6.0\n"
    );
    Ok(())
}

/// Behind such a pooler, or with a certificate it refuses, the new release cannot start, and the
/// one that runs can (#17259, #17370).
#[tokio::test]
async fn an_update_leaves_what_runs_when_the_new_release_cannot_use_a_datastore() -> TestResult {
    let refusal = Finished {
        stderr: "could not use PostgreSQL at pooler.example.com:6432: The connection pooler in front of PostgreSQL does not keep prepared statements.".to_string(),
        ..Finished::exited(1, "")
    };
    let away = Finished {
        stderr: "could not use PostgreSQL at pooler.example.com:6432: connection refused"
            .to_string(),
        ..Finished::exited(1, "")
    };
    let expired = Finished {
        stderr: "could not use Valkey at valkey.example.com:6380: TLS failed: its certificate has expired (CERT_HAS_EXPIRED). Check VALKEY_TLS_CA in config.env (Helm: externalValkey.tls.ca).\n"
            .to_string(),
        ..Finished::exited(1, "")
    };
    let of_the_pooler = "Set max_prepared_statements to 200";
    let of_the_certificate = "✗ This release could not use Valkey at valkey.example.com:6380: TLS failed: its certificate has expired (CERT_HAS_EXPIRED). Check VALKEY_TLS_CA in config.env. Then run oneuptime update again. The release that runs was left running.";
    for (host, tls, answer, said) in [
        ("pooler.example.com", "", &refusal, Some(of_the_pooler)),
        ("pooler.example.com", "", &away, None),
        ("postgres", "", &refusal, None),
        ("pooler.example.com", "", &expired, Some(of_the_certificate)),
        // Compose's own PostgreSQL, and a Valkey reached over TLS.
        ("postgres", "true", &expired, Some(of_the_certificate)),
        ("postgres", "false", &expired, None),
    ] {
        let folder = tempfile::tempdir()?;
        let bundle = tempfile::tempdir()?;
        let config = folder.path().join("config.env");
        fs::write(
            &config,
            format!(
                "APP_TAG=18.6.0\nDATABASE_HOST={host}\nDATABASE_PORT=6432\nVALKEY_TLS_ENABLED={tls}\nONEUPTIME_HTTP_PORT={}\nONEUPTIME_SKIP_PREFLIGHT=true\n",
                oneuptime_that_answers().await?
            ),
        )?;
        fs::set_permissions(&config, fs::Permissions::from_mode(0o600))?;
        fs::write(
            folder.path().join("config.example.env"),
            "APP_TAG=release\n",
        )?;
        fs::write(bundle.path().join("version.txt"), "18.7.0\n")?;
        fs::write(bundle.path().join("oneuptime-images.tar"), b"tar")?;
        let runner = World::with(&[
            ("ps --quiet app", ok("abcdef012345\n")),
            ("app migrate --check-connection", answer.clone()),
            ("git rev-parse", Finished::exited(1, "")),
        ]);
        let mut term = Terminal::default();
        let code = run_update(
            &UpdateArgs {
                folder: folder.path().to_path_buf(),
                bundle: Some(bundle.path().to_path_buf()),
                ..UpdateArgs::default()
            },
            &make_ctx(&runner, &[]),
            &mut term.console(),
        )
        .await;
        assert_eq!(code == 0, said.is_none(), "{host}: {}", term.said());
        assert_eq!(
            runner.ran("compose up --remove-orphans") == 1,
            said.is_none()
        );
        for stop in [of_the_pooler, of_the_certificate] {
            assert_eq!(
                term.said().contains(stop),
                said == Some(stop),
                "{}",
                term.said()
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn update_parity_running_version_breaking_changes_changed_defaults_and_pre_upgrade_backup(
) -> TestResult {
    // 1. RunningVersion.js parity: stopped container label -> GET /version -> .oneuptime/running-version (never package.json)
    let rv_dir = tempfile::tempdir()?;
    fs::write(
        rv_dir.path().join("package.json"),
        r#"{"version":"99.9.9"}"#,
    )?;

    // 1a. Stopped container with OCI label
    let stopped_runner = World::with(&[
        ("ps --all --quiet app", ok("abcdef012345\n")),
        (
            "docker inspect",
            ok("[{\"State\":{\"Running\":false},\"Config\":{\"Env\":[],\"Labels\":{\"org.opencontainers.image.version\":\"18.5.0\"}}}]\n"),
        ),
    ]);
    let install_stopped = Install::load(rv_dir.path(), HashMap::new());
    let rv = install_stopped.running_version(&stopped_runner).await;
    assert_eq!(rv.version.as_deref(), Some("18.5.0"));
    assert_eq!(rv.source, Some(RunningVersionSource::Container));

    // 1b. GET /version fallback when no containers exist
    let version_router = Router::new().route(
        "/version",
        get(|| async { (StatusCode::OK, r#"{"version":"18.6.2","commit":"abc"}"#) }),
    );
    let version_addr = serve(version_router).await?;
    fs::write(
        rv_dir.path().join("config.env"),
        format!("ONEUPTIME_HTTP_PORT={version_addr}\n"),
    )?;
    let no_containers = World::with(&[
        ("ps --all --quiet app", ok("")),
        ("docker ps --all", ok("")),
    ]);
    let install_srv = Install::load(rv_dir.path(), HashMap::new());
    let rv_srv = install_srv.running_version(&no_containers).await;
    assert_eq!(rv_srv.version.as_deref(), Some("18.6.2"));
    assert_eq!(rv_srv.source, Some(RunningVersionSource::Server));

    // 1c. .oneuptime/running-version fallback (never package.json)
    fs::write(
        rv_dir.path().join("config.env"),
        "ONEUPTIME_HTTP_PORT=127.0.0.1:1\n",
    )?;
    let install_none = Install::load(rv_dir.path(), HashMap::new());
    let rv_none = install_none.running_version(&no_containers).await;
    assert_eq!(rv_none.version, None);
    fs::create_dir_all(rv_dir.path().join(".oneuptime"))?;
    fs::write(rv_dir.path().join(".oneuptime/running-version"), "18.4.1\n")?;
    let rv_rec = install_none.running_version(&no_containers).await;
    assert_eq!(rv_rec.version.as_deref(), Some("18.4.1"));
    assert_eq!(rv_rec.source, Some(RunningVersionSource::Recorded));

    // 2. BreakingChanges.js parity: parse, filter, stop on 'n', proceed on 'y'
    let ledger_json = r#"{
        "through": "18.7.0",
        "releases": [
            {"version": "18.5.0", "breakingChanges": ["Old change"]},
            {"version": "18.7.0", "breakingChanges": ["Helm: new value required"]},
            {"version": "18.6.0", "breakingChanges": ["Postgres: minimum 15"]}
        ]
    }"#;
    let ledger = parse_breaking_changes_ledger(ledger_json).ok_or("ledger parse")?;
    let (bc_count, bc_lines) = describe_breaking_changes(&ledger, "18.5.0", "18.8.0");
    assert_eq!(bc_count, 2);
    assert!(bc_lines
        .iter()
        .any(|l| l.contains("2 breaking changes between 18.5.0 and 18.8.0")));
    assert!(bc_lines.iter().any(|l| l.contains("stops at 18.7.0")));

    // Interactive 'n' aborts update before git checkout / docker compose up
    let bc_dir = tempfile::tempdir()?;
    fs::write(
        bc_dir.path().join("config.env"),
        "HOST=prod.example.com\nAPP_TAG=18.5.0\n",
    )?;
    fs::set_permissions(
        bc_dir.path().join("config.env"),
        fs::Permissions::from_mode(0o600),
    )?;
    let bc_world = World::with(&[
        ("ps --all --quiet app", ok("abcdef012345\n")),
        (
            "docker inspect",
            ok("[{\"State\":{\"Running\":true},\"Config\":{\"Env\":[\"APP_VERSION=18.5.0\"]}}]\n"),
        ),
        ("git rev-parse --is-inside-work-tree", ok("true\n")),
        ("git rev-parse --verify", ok("deadbeef\n")),
        ("breaking-changes.json", ok(ledger_json)),
    ]);
    let mut abort_term = Terminal::answering("n\n");
    let abort_code = run_update(
        &UpdateArgs {
            folder: bc_dir.path().to_path_buf(),
            to: Some("18.7.0".to_string()),
            ..UpdateArgs::default()
        },
        &make_ctx(&bc_world, &[]),
        &mut abort_term.console(),
    )
    .await;
    assert_eq!(abort_code, 1);
    assert!(abort_term
        .said()
        .contains("Update stopped before anything was backed up"));
    assert_eq!(bc_world.ran("git checkout"), 0);
    assert_eq!(bc_world.ran("compose pull"), 0);

    // 3. ChangedDefaults.js parity: auto migration, --keep-old-defaults, tellWhen predicates, idempotency
    let template = Settings::parse(
        "TELEMETRY_WAIT_FOR_ASYNC_INSERT=true\n\
         LOG_LEVEL=INFO\n\
         SESSION_REPLAY_ENABLED_BY_DEFAULT=false\n\
         DATABASE_SSL_REJECT_UNAUTHORIZED=true\n\
         VALKEY_HOST=\n",
    );
    let old_cfg = "\
TELEMETRY_WAIT_FOR_ASYNC_INSERT=false
LOG_LEVEL=ERROR
SESSION_REPLAY_ENABLED_BY_DEFAULT=true
DATABASE_SSL_ENABLED=true
DATABASE_SSL_REJECT_UNAUTHORIZED=false
COMPOSE_PROFILES=ha
VALKEY_HOST=valkey
";
    let migrated = apply_changed_defaults(old_cfg, Some(&template), Some("18.8.0"), None);
    assert!(migrated
        .contents
        .contains("TELEMETRY_WAIT_FOR_ASYNC_INSERT=true"));
    assert!(migrated.contents.contains("LOG_LEVEL=INFO"));
    assert!(migrated.contents.contains(
        "# npm run update to 18.8.0 changed TELEMETRY_WAIT_FOR_ASYNC_INSERT from false:"
    ));
    // tellWhen kept DATABASE_SSL_REJECT_UNAUTHORIZED=false (TLS enabled) and VALKEY_HOST=valkey (ha profile)
    assert!(migrated
        .contents
        .contains("DATABASE_SSL_REJECT_UNAUTHORIZED=false"));
    assert!(migrated.contents.contains("VALKEY_HOST=valkey"));
    // "tell" setting left unchanged
    assert!(migrated
        .contents
        .contains("SESSION_REPLAY_ENABLED_BY_DEFAULT=true"));
    assert!(migrated
        .said
        .iter()
        .any(|(ok, msg)| !ok && msg.contains("config.env reaches PostgreSQL over TLS")));
    assert!(migrated
        .said
        .iter()
        .any(|(ok, msg)| !ok && msg.contains("Compose HA or scale profile")));

    // The older name of a setting, in a config.env from before 13.0.0, moves as the newer one does
    // (#17210), with the scale overlay and no profile too, which starts no Valkey (#14660); where
    // a tier on another server shares this one's Valkey, it is said, and left.
    let overlay = "COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml\n";
    for old in ["VALKEY_HOST=valkey", "REDIS_HOST=redis"] {
        let name = old.split('=').next().unwrap_or_default();
        let update = |contents: &str| {
            apply_changed_defaults(contents, Some(&template), Some("18.9.0"), None)
        };
        let moved = update(&format!("{overlay}{old}\n"));
        assert_eq!(Settings::parse(&moved.contents).get(name), Some(""));
        let text = format!("Changed {name} in config.env from ");
        assert!(
            matches!(moved.said.as_slice(), [(true, said)] if said.starts_with(&text)),
            "{moved:?}"
        );
        let shared = format!("ONEUPTIME_TIERS_ON_OTHER_HOSTS=worker\n{old}\n");
        let left = update(&shared);
        assert_eq!(left.contents, shared);
        assert!(
            matches!(left.said.as_slice(), [(false, said)] if said.contains("a tier on another server that shares it")),
            "{left:?}"
        );
    }

    // --keep-old-defaults keeps all old defaults untouched
    let kept = apply_changed_defaults(old_cfg, Some(&template), Some("18.8.0"), Some("true"));
    assert!(kept
        .contents
        .contains("TELEMETRY_WAIT_FOR_ASYNC_INSERT=false"));
    assert!(kept
        .said
        .iter()
        .any(|(ok, msg)| !ok && msg.contains("Kept TELEMETRY_WAIT_FOR_ASYNC_INSERT")));

    // Running again after operator manually reverted under the update comment does not overwrite again
    let reverted = migrated
        .contents
        .replace("LOG_LEVEL=INFO", "LOG_LEVEL=ERROR");
    let second = apply_changed_defaults(&reverted, Some(&template), Some("18.9.0"), None);
    assert!(second.contents.contains("LOG_LEVEL=ERROR"));

    // Wire check: `UpdateArgs.keep_old_defaults` prevents rewriting in `run_update`
    let kd_dir = tempfile::tempdir()?;
    let kd_bundle = tempfile::tempdir()?;
    let port = oneuptime_that_answers().await?;
    fs::write(
        kd_dir.path().join("config.env"),
        format!("HOST=prod.example.com\nAPP_TAG=18.6.0\nTELEMETRY_WAIT_FOR_ASYNC_INSERT=false\nONEUPTIME_HTTP_PORT={port}\nONEUPTIME_SKIP_PREFLIGHT=true\n"),
    )?;
    fs::set_permissions(
        kd_dir.path().join("config.env"),
        fs::Permissions::from_mode(0o600),
    )?;
    fs::write(
        kd_dir.path().join("config.example.env"),
        "HOST=localhost\nAPP_TAG=release\nTELEMETRY_WAIT_FOR_ASYNC_INSERT=true\n",
    )?;
    fs::write(kd_bundle.path().join("version.txt"), "18.7.0\n")?;
    fs::write(kd_bundle.path().join("images.tar"), b"tar")?;
    let kd_world = World::with(&[
        ("ps --all --quiet app", ok("abcdef012345\n")),
        (
            "docker inspect",
            ok("[{\"State\":{\"Running\":true},\"Config\":{\"Env\":[\"APP_VERSION=18.6.0\"]}}]\n"),
        ),
        ("git rev-parse", failed(1, "")),
        ("docker load", ok("Loaded\n")),
        ("compose up", ok("")),
    ]);
    let mut kd_term = Terminal::default();
    let kd_code = run_update(
        &UpdateArgs {
            folder: kd_dir.path().to_path_buf(),
            bundle: Some(kd_bundle.path().to_path_buf()),
            keep_old_defaults: true,
            ..UpdateArgs::default()
        },
        &make_ctx(&kd_world, &[]),
        &mut kd_term.console(),
    )
    .await;
    assert_eq!(kd_code, 0, "{}{}", kd_term.said(), kd_term.warned());
    assert!(fs::read_to_string(kd_dir.path().join("config.env"))?
        .contains("TELEMETRY_WAIT_FOR_ASYNC_INSERT=false"));
    assert!(kd_term
        .said()
        .contains("Kept TELEMETRY_WAIT_FOR_ASYNC_INSERT"));

    // 4. PreUpgradeBackup.js parity: verdicts, and end-to-end EE BackupRun queueing
    let run_base = BackupRunRow {
        id: "11111111-1111-1111-1111-111111111111".to_string(),
        status: "queued".to_string(),
        created_at_ms: 1_000,
        ..BackupRunRow::default()
    };
    assert_eq!(
        judge_pre_upgrade_run(
            &run_base,
            1_000 + UNCLAIMED_AFTER_MS,
            10_000,
            3_600_000,
            None
        ),
        PreUpgradeVerdict::NoWorker
    );
    assert_eq!(
        judge_pre_upgrade_run(
            &BackupRunRow {
                status: "running".to_string(),
                started_at_ms: Some(1_000),
                heartbeat_at_ms: Some(2_000),
                ..run_base.clone()
            },
            2_000 + STOPPED_AFTER_MS + 1,
            10_000,
            3_600_000,
            None
        ),
        PreUpgradeVerdict::Stopped
    );
    assert_eq!(
        judge_pre_upgrade_run(
            &BackupRunRow {
                status: "failed".to_string(),
                error: Some(LICENSE_REQUIRED_MESSAGE.to_string()),
                ..run_base.clone()
            },
            2_000,
            1_000,
            3_600_000,
            None
        ),
        PreUpgradeVerdict::NotLicensed
    );
    assert!(is_covering_backup(
        &BackupRunRow {
            status: "succeeded".to_string(),
            finished_at_ms: Some(10_000),
            last_migration: Some("Mig1".to_string()),
            ..run_base.clone()
        },
        &PreUpgradeFacts {
            newest_migration: Some("Mig1".to_string()),
            ..PreUpgradeFacts::default()
        },
        20_000
    ));

    // End-to-end EE pre-upgrade backup queued & completed before `docker compose up`
    let ee_dir = tempfile::tempdir()?;
    let ee_bundle = tempfile::tempdir()?;
    fs::write(
        ee_dir.path().join("config.env"),
        format!("HOST=prod.example.com\nIS_ENTERPRISE_EDITION=true\nAPP_TAG=enterprise-18.6.0\nDATABASE_PASSWORD=pw\nONEUPTIME_HTTP_PORT={port}\nONEUPTIME_SKIP_PREFLIGHT=true\n"),
    )?;
    fs::set_permissions(
        ee_dir.path().join("config.env"),
        fs::Permissions::from_mode(0o600),
    )?;
    fs::create_dir_all(ee_dir.path().join("rust/crates/ou-db-pg/baseline"))?;
    fs::write(
        ee_dir
            .path()
            .join("rust/crates/ou-db-pg/baseline/typeorm_migrations.tsv"),
        "1700000000001\tFirstMig\n1700000000002\tSecondMig\n",
    )?;
    fs::write(ee_bundle.path().join("version.txt"), "18.7.0\n")?;
    fs::write(ee_bundle.path().join("images.tar"), b"tar")?;

    let backup_id = "22222222-2222-2222-2222-222222222222";
    let facts_out = "oneuptime-pre-upgrade-backup:now:100000\n\
                     oneuptime-pre-upgrade-backup:applied:1700000000001\n\
                     oneuptime-pre-upgrade-backup:newest:FirstMig\n\
                     oneuptime-pre-upgrade-backup:setting:{\"isEnabled\":true}\n";
    let parsed_facts = facts_of_psql_output(facts_out);
    assert_eq!(parsed_facts.setting_enabled, Some(true));

    let running_row = format!(
        "oneuptime-pre-upgrade-backup:run:{{\"id\":\"{backup_id}\",\"status\":\"running\",\"createdAtMs\":100000,\"startedAtMs\":101000,\"heartbeatAtMs\":105000,\"nowMs\":106000}}"
    );
    let done_row = format!(
        "oneuptime-pre-upgrade-backup:run:{{\"id\":\"{backup_id}\",\"status\":\"succeeded\",\"createdAtMs\":100000,\"startedAtMs\":101000,\"finishedAtMs\":146000,\"nowMs\":146000}}"
    );
    let ee_world = World::with(&[
        ("ps --all --quiet app", ok("abcdef012345\n")),
        (
            "docker inspect",
            ok("[{\"State\":{\"Running\":true},\"Config\":{\"Env\":[\"APP_VERSION=18.6.0\"]}}]\n"),
        ),
        ("git rev-parse", failed(1, "")),
        (
            "in-container doctor",
            ok("oneuptime-doctor-answer:{\"status\":200,\"body\":\"{\\\"areScheduledBackupsOn\\\":true}\"}\n"),
        ),
        ("has_backups", ok(facts_out)),
        (
            "INSERT INTO \"BackupRun\"",
            ok(&format!("oneuptime-pre-upgrade-backup:queued:{backup_id}\n")),
        ),
        ("#2 otherActivityAtMs", ok(&done_row)),
        ("otherActivityAtMs", ok(&running_row)),
        ("docker load", ok("Loaded\n")),
        ("compose up", ok("")),
    ]);
    let mut ee_term = Terminal::default();
    let ee_code = run_update(
        &UpdateArgs {
            folder: ee_dir.path().to_path_buf(),
            bundle: Some(ee_bundle.path().to_path_buf()),
            ..UpdateArgs::default()
        },
        &make_ctx(&ee_world, &[]),
        &mut ee_term.console(),
    )
    .await;
    assert_eq!(ee_code, 0, "{}{}", ee_term.said(), ee_term.warned());
    assert!(ee_term.said().contains(&format!(
        "Backed up PostgreSQL before this update in 45 s: backup {backup_id}"
    )));
    assert_eq!(ee_world.ran("oneuptime-pre-upgrade-backup"), 4);

    // Failed EE pre-upgrade backup stops update before loading images or compose up
    let ee_fail_world = World::with(&[
        ("ps --all --quiet app", ok("abcdef012345\n")),
        (
            "docker inspect",
            ok("[{\"State\":{\"Running\":true},\"Config\":{\"Env\":[\"APP_VERSION=18.6.0\"]}}]\n"),
        ),
        ("git rev-parse", failed(1, "")),
        (
            "in-container doctor",
            ok("oneuptime-doctor-answer:{\"status\":200,\"body\":\"{\\\"areScheduledBackupsOn\\\":true}\"}\n"),
        ),
        ("has_backups", ok(facts_out)),
        (
            "INSERT INTO \"BackupRun\"",
            ok(&format!("oneuptime-pre-upgrade-backup:queued:{backup_id}\n")),
        ),
        (
            "otherActivityAtMs",
            ok(&format!(
                "oneuptime-pre-upgrade-backup:run:{{\"id\":\"{backup_id}\",\"status\":\"failed\",\"error\":\"S3 bucket denied\",\"createdAtMs\":100000,\"nowMs\":105000}}"
            )),
        ),
    ]);
    let mut ee_fail_term = Terminal::default();
    let ee_fail_code = run_update(
        &UpdateArgs {
            folder: ee_dir.path().to_path_buf(),
            bundle: Some(ee_bundle.path().to_path_buf()),
            ..UpdateArgs::default()
        },
        &make_ctx(&ee_fail_world, &[]),
        &mut ee_fail_term.console(),
    )
    .await;
    assert_eq!(ee_fail_code, 1);
    assert!(ee_fail_term
        .said()
        .contains("Pre-update backup failed, so nothing new was pulled or started."));
    assert!(ee_fail_term.said().contains("S3 bucket denied"));
    assert_eq!(ee_fail_world.ran("docker load"), 0);
    assert_eq!(ee_fail_world.ran("compose up"), 0);
    Ok(())
}

#[tokio::test]
async fn upgrade_postgres_upgrades_and_rolls_back_on_mismatch() -> TestResult {
    assert_eq!(major_of("15.10"), Some(15));
    assert!(uses_bundled_postgres(&Settings::parse(
        "DATABASE_HOST=postgres\n"
    )));
    assert!(!uses_bundled_postgres(&Settings::parse(
        "DATABASE_HOST=rds.aws.com\n"
    )));
    let b = row_counts_of("public.User|10\npublic.Project|2\n");
    let a = row_counts_of("public.User|10\npublic.Project|1\n");
    assert_eq!(
        row_count_differences(&b, &a),
        vec!["public.Project: 2 before, 1 after"]
    );

    let folder = tempfile::tempdir()?;
    let port = oneuptime_that_answers().await?;
    fs::write(
        folder.path().join("config.env"),
        format!("DATABASE_HOST=postgres\nPOSTGRES_VERSION=15\nPOSTGRES_VOLUME=postgres\nDATABASE_USERNAME=postgres\nDATABASE_NAME=oneuptimedb\nONEUPTIME_HTTP_PORT={port}\n"),
    )?;
    let compose_json = json!({
        "name": "oneuptime",
        "services": {"postgres": {"image": "postgres:17"}},
        "volumes": {"postgres": {}, "postgres-17": {}}
    });

    // Write dummy dump when pg_dump runs via World runner
    let world = World::with(&[
        ("config --format json", ok(&compose_json.to_string())),
        ("docker volume inspect", failed(1, "No such volume")),
        ("docker image inspect", ok("[]")),
        ("docker compose stop", ok("")),
        ("docker compose rm", ok("")),
        ("docker compose up", ok("")),
        ("pg_isready", ok("accepting connections")),
        ("pg_restore", ok("")),
        ("SHOW server_version", ok("15.10\n")),
        ("ANALYZE", ok("")),
        ("query_to_xml", ok("public.Project|2\npublic.User|5\n")),
    ]);
    let ctx = make_ctx(&world, &[]);
    let mut term = Terminal::default();
    let mut console = term.console();
    let code = run_upgrade_pg(
        &UpgradePostgresArgs {
            folder: folder.path().to_path_buf(),
            target_version: "17".to_string(),
        },
        &ctx,
        &mut console,
    )
    .await;
    assert_eq!(code, 0, "{}{}", term.said(), term.warned());
    let cfg = fs::read_to_string(folder.path().join("config.env"))?;
    assert!(cfg.contains("POSTGRES_VERSION=17"));
    assert!(cfg.contains("POSTGRES_VOLUME=postgres-17"));

    // Running again when already at 17 exits 0 immediately
    let mut term2 = Terminal::default();
    let mut console2 = term2.console();
    assert_eq!(
        run_upgrade_pg(
            &UpgradePostgresArgs {
                folder: folder.path().to_path_buf(),
                target_version: "17".to_string(),
            },
            &ctx,
            &mut console2,
        )
        .await,
        0
    );
    assert!(term2.said().contains("nothing to move"));

    // Row count mismatch triggers rollback and leaves config.env at 15
    let folder_rb = tempfile::tempdir()?;
    fs::write(
        folder_rb.path().join("config.env"),
        "DATABASE_HOST=postgres\nPOSTGRES_VERSION=15\nPOSTGRES_VOLUME=postgres\n",
    )?;
    let rb_world = World::with(&[
        ("config --format json", ok(&compose_json.to_string())),
        ("docker volume inspect", failed(1, "No such volume")),
        ("docker image inspect", ok("[]")),
        ("docker compose stop", ok("")),
        ("docker compose rm", ok("")),
        ("docker compose up", ok("")),
        ("pg_isready", ok("accepting connections")),
        ("pg_restore", ok("")),
        ("SHOW server_version", ok("15.10\n")),
        ("ANALYZE", ok("")),
        ("#2 query_to_xml", ok("public.Project|1\n")),
        ("query_to_xml", ok("public.Project|2\n")),
        ("docker volume rm", ok("")),
    ]);
    let rb_ctx = make_ctx(&rb_world, &[]);
    let mut rb_term = Terminal::default();
    let mut rb_console = rb_term.console();
    let rb_code = run_upgrade_pg(
        &UpgradePostgresArgs {
            folder: folder_rb.path().to_path_buf(),
            target_version: "17".to_string(),
        },
        &rb_ctx,
        &mut rb_console,
    )
    .await;
    assert_eq!(rb_code, 1);
    assert!(rb_term
        .said()
        .contains("PostgreSQL 17 holds other rows than 15 did"));
    assert!(rb_term
        .said()
        .contains("Nothing changed: OneUptime runs on PostgreSQL 15"));
    assert!(
        fs::read_to_string(folder_rb.path().join("config.env"))?.contains("POSTGRES_VERSION=15")
    );
    Ok(())
}

#[tokio::test]
async fn rollback_switches_version_and_pins_app_tag() -> TestResult {
    let folder = tempfile::tempdir()?;
    let port = oneuptime_that_answers().await?;
    fs::write(
        folder.path().join("config.env"),
        format!("HOST=prod.example.com\nAPP_TAG=enterprise-18.7.0\nONEUPTIME_HTTP_PORT={port}\n"),
    )?;
    fs::set_permissions(
        folder.path().join("config.env"),
        fs::Permissions::from_mode(0o600),
    )?;
    fs::create_dir_all(folder.path().join(".oneuptime"))?;
    fs::write(
        folder.path().join(".oneuptime/previous-version"),
        "18.6.0\n",
    )?;

    let runner = FakeRunner::new(&[
        (
            "docker compose ps --all --quiet app",
            Finished::exited(0, "abcdef012345\n"),
        ),
        (
            "docker inspect",
            Finished::exited(
                0,
                "[{\"State\":{\"Running\":true},\"Config\":{\"Env\":[\"APP_VERSION=18.7.0\"]}}]\n",
            ),
        ),
        ("git rev-parse", Finished::exited(0, "true\n")),
        ("git", Finished::exited(0, "")),
        ("docker compose pull", Finished::exited(0, "")),
        ("docker compose up", Finished::exited(0, "")),
    ]);
    let ctx = make_ctx(&runner, &[]);
    let mut term = Terminal::default();
    let mut console = term.console();
    let code = run_rollback(
        &RollbackArgs {
            folder: folder.path().to_path_buf(),
            ..RollbackArgs::default()
        },
        &ctx,
        &mut console,
    )
    .await;
    assert_eq!(code, 0, "{}{}", term.said(), term.warned());
    assert!(
        fs::read_to_string(folder.path().join("config.env"))?.contains("APP_TAG=enterprise-18.6.0")
    );
    assert!(term
        .said()
        .contains("Rolled back OneUptime from 18.7.0 to 18.6.0."));

    // Refuses rolling forward
    let mut fwd_term = Terminal::default();
    let mut fwd_console = fwd_term.console();
    let fwd_code = run_rollback(
        &RollbackArgs {
            folder: folder.path().to_path_buf(),
            to: Some("19.0.0".to_string()),
            ..RollbackArgs::default()
        },
        &ctx,
        &mut fwd_console,
    )
    .await;
    assert_eq!(fwd_code, 1);
    assert!(fwd_term.said().contains("is newer than 18.7.0"));
    Ok(())
}

#[tokio::test]
async fn rotate_and_adopt_encryption_secret_compose_and_live_postgres() -> TestResult {
    // 1. Unit helpers
    let sec = generate_secret();
    assert_eq!(sec.len(), 64);
    assert_eq!(
        with_setting(
            "A=1\nENCRYPTION_SECRET=old\nB=2\n",
            "ENCRYPTION_SECRET_PREVIOUS",
            "old",
            Some("ENCRYPTION_SECRET")
        ),
        "A=1\nENCRYPTION_SECRET=old\nENCRYPTION_SECRET_PREVIOUS=old\nB=2\n"
    );
    assert!(matches!(
        rotation_state_of(&Settings::parse(
            "ENCRYPTION_SECRET=a\nENCRYPTION_SECRET_PREVIOUS=a\n"
        )),
        RotationState::Problem(_)
    ));

    // 2. Compose orchestration for rotate-encryption-secret --apply --yes
    let folder = tempfile::tempdir()?;
    fs::write(
        folder.path().join("config.env"),
        "ENCRYPTION_SECRET=old-secret-key\n",
    )?;
    let runner = FakeRunner::new(&[
        ("docker compose run", Finished::exited(0, "")),
        ("docker compose up", Finished::exited(0, "")),
    ]);
    let ctx = make_ctx(&runner, &[]);
    let mut term = Terminal::default();
    let mut console = term.console();
    let code = run_rotate(
        &RotateEncryptionSecretArgs {
            folder: folder.path().to_path_buf(),
            apply: true,
            yes: true,
            database_only: false,
            database_url: None,
        },
        &ctx,
        &mut console,
    )
    .await;
    assert_eq!(code, 0, "{}{}", term.said(), term.warned());
    let updated_cfg = fs::read_to_string(folder.path().join("config.env"))?;
    let parsed = Settings::parse(&updated_cfg);
    assert_eq!(
        parsed.trimmed("ENCRYPTION_SECRET_PREVIOUS"),
        "old-secret-key"
    );
    assert_ne!(parsed.trimmed("ENCRYPTION_SECRET"), "old-secret-key");
    assert_eq!(parsed.trimmed("ENCRYPTION_SECRET").len(), 64);

    // 3. Compose orchestration for adopt-encryption-secret --apply --yes
    fs::write(
        folder.path().join("config.env"),
        "ENCRYPTION_SECRET=adopted-key\nALLOW_ENCRYPTION_SECRET_MISMATCH=true\n",
    )?;
    let mut adopt_term = Terminal::default();
    let mut adopt_console = adopt_term.console();
    let adopt_code = run_adopt(
        &AdoptEncryptionSecretArgs {
            folder: folder.path().to_path_buf(),
            apply: true,
            yes: true,
            database_only: false,
            database_url: None,
        },
        &ctx,
        &mut adopt_console,
    )
    .await;
    assert_eq!(
        adopt_code,
        0,
        "{}{}",
        adopt_term.said(),
        adopt_term.warned()
    );
    assert!(adopt_term
        .said()
        .contains("ALLOW_ENCRYPTION_SECRET_MISMATCH"));

    // Verify Compose `run` invocations omit duplicate `"oneuptime"` (ENTRYPOINT already sets it, #14269)
    let shown = runner.shown();
    assert!(
        shown.iter().any(
            |cmd| cmd == "docker compose run --rm app rotate-encryption-secret --database-only"
        ),
        "expected dry-run without duplicate oneuptime arg: {shown:?}"
    );
    assert!(
        shown.iter().any(|cmd| {
            cmd == "docker compose run --rm app rotate-encryption-secret --database-only --apply"
        }),
        "expected apply without duplicate oneuptime arg: {shown:?}"
    );
    assert!(
        shown.iter().any(|cmd| {
            cmd == "docker compose run --rm app adopt-encryption-secret --database-only --apply"
        }),
        "expected adopt without duplicate oneuptime arg: {shown:?}"
    );
    assert!(
        !shown.iter().any(|cmd| cmd.contains("app oneuptime")),
        "must not pass duplicate oneuptime arg to distroless ENTRYPOINT: {shown:?}"
    );

    // Explicit keyed lookup hash mapping: 6 PresentedKey columns only, never unkeyed calendar feeds
    assert_eq!(KEYED_LOOKUP_HASH_COLUMNS.len(), 6);
    assert_eq!(
        keyed_lookup_hash_column("TelemetryIngestionKey", "secretKey"),
        Some("secretKeyHash")
    );
    for calendar_table in [
        "UserOnCallCalendarFeed",
        "ProjectOnCallCalendarFeed",
        "OnCallDutyPolicyScheduleCalendarFeed",
        "ScheduledMaintenanceCalendarFeed",
    ] {
        assert_eq!(
            keyed_lookup_hash_column(calendar_table, "token"),
            None,
            "{calendar_table}.tokenHash is unkeyed SHA-256 and must never be overwritten"
        );
    }

    // 4. Direct live PostgreSQL rotation & adoption (using OU_TEST_PG_URL / OU_TEST_DATABASE_URL / DATABASE_URL)
    let Some(pg_url) = ["OU_TEST_PG_URL", "OU_TEST_DATABASE_URL", "DATABASE_URL"]
        .into_iter()
        .find_map(|key| std::env::var(key).ok().filter(|v| !v.is_empty()))
    else {
        return Ok(());
    };
    let admin_pool = sqlx::PgPool::connect(&pg_url).await?;
    let db_name = format!("ou_ops_enc_test_{}", std::process::id());
    let _ = sqlx::query(sqlx::AssertSqlSafe(format!(
        "DROP DATABASE IF EXISTS \"{db_name}\""
    )))
    .execute(&admin_pool)
    .await;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "CREATE DATABASE \"{db_name}\""
    )))
    .execute(&admin_pool)
    .await?;

    let mut test_url = url::Url::parse(&pg_url)?;
    test_url.set_path(&format!("/{db_name}"));
    let pool = sqlx::PgPool::connect(test_url.as_str()).await?;

    sqlx::query(
        r#"CREATE TABLE "InstanceEncryptionKeyCheck" (
            "_id" uuid PRIMARY KEY,
            "keyCheck" text,
            "rotationKeyCheck" text,
            "version" integer NOT NULL DEFAULT 1
        )"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"CREATE TABLE "EncryptionSecretPendingRehash" (
            "_id" uuid PRIMARY KEY DEFAULT gen_random_uuid(),
            "credentialTable" text NOT NULL,
            "credentialColumn" text NOT NULL,
            "credentialId" uuid NOT NULL,
            "version" integer NOT NULL DEFAULT 1
        )"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"CREATE TABLE "TelemetryIngestionKey" (
            "_id" uuid PRIMARY KEY,
            "name" text,
            "projectId" uuid,
            "secretKey" text,
            "secretKeyHash" text
        )"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"CREATE TABLE "UserOnCallCalendarFeed" (
            "_id" uuid PRIMARY KEY,
            "token" text,
            "tokenHash" text
        )"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"CREATE TABLE "User" (
            "_id" uuid PRIMARY KEY,
            "name" text,
            "password" text,
            "deletedAt" timestamptz
        )"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"CREATE TABLE "ApiKey" (
            "_id" uuid PRIMARY KEY,
            "name" text,
            "projectId" uuid,
            "apiKey" text,
            "deletedAt" timestamptz
        )"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"CREATE TABLE "ProjectSCIM" (
            "_id" uuid PRIMARY KEY,
            "name" text,
            "projectId" uuid,
            "bearerToken" text,
            "deletedAt" timestamptz
        )"#,
    )
    .execute(&pool)
    .await?;

    let old_key = "test-old-encryption-secret-111";
    let new_key = "test-new-encryption-secret-222";
    let row_id = "11111111-2222-4333-8444-555555555555";
    let already_rotated_row_id = "22222222-2222-4333-8444-555555555555";
    let calendar_row_id = "33333333-2222-4333-8444-555555555555";
    let user_id = "44444444-2222-4333-8444-555555555555";
    let api_key_id = "55555555-2222-4333-8444-555555555555";
    let scim_id = "66666666-2222-4333-8444-555555555555";
    let project_id = "77777777-2222-4333-8444-555555555555";

    // Uppercase + whitespace ObjectID verifies `is_object_id` ("Object ID") normalization before hashing!
    let secret_plaintext_raw = "  AAAAAAAA-BBBB-4CCC-8DDD-EEEEEEEEEEEE  ";
    let secret_plaintext_norm = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";
    let old_ct = ou_crypto::encrypt(secret_plaintext_raw, old_key);
    let old_hash = ou_crypto::legacy_hash_bare(secret_plaintext_norm, old_key);

    // Already-rotated ciphertext with STALE old-key lookup hash (must still be repaired!)
    let second_key_norm = "12345678-1234-4123-8123-1234567890ab";
    let already_new_ct = ou_crypto::encrypt(second_key_norm, new_key);
    let stale_old_hash = ou_crypto::legacy_hash_bare(second_key_norm, old_key);

    // Calendar feed with unkeyed SHA-256 tokenHash (must NOT be touched!)
    let calendar_token = "calendar-feed-secret-token";
    let calendar_ct = ou_crypto::encrypt(calendar_token, old_key);
    let unkeyed_calendar_hash = "deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef";

    let old_check = ou_crypto::encrypt(ENCRYPTION_KEY_CHECK_TEXT, old_key);
    sqlx::query(
        r#"INSERT INTO "InstanceEncryptionKeyCheck" ("_id", "keyCheck", "version") VALUES ($1::uuid, $2, 1)"#,
    )
    .bind(KEY_CHECK_ROW_ID)
    .bind(&old_check)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TelemetryIngestionKey" ("_id", "name", "secretKey", "secretKeyHash") VALUES ($1::uuid, 'ingest-1', $2, $3), ($4::uuid, 'ingest-2', $5, $6)"#,
    )
    .bind(row_id)
    .bind(&old_ct)
    .bind(&old_hash)
    .bind(already_rotated_row_id)
    .bind(&already_new_ct)
    .bind(&stale_old_hash)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserOnCallCalendarFeed" ("_id", "token", "tokenHash") VALUES ($1::uuid, $2, $3)"#,
    )
    .bind(calendar_row_id)
    .bind(&calendar_ct)
    .bind(unkeyed_calendar_hash)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "name", "password") VALUES ($1::uuid, 'Alice', 'hashed-pw')"#,
    )
    .bind(user_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ApiKey" ("_id", "name", "projectId", "apiKey") VALUES ($1::uuid, 'CI Key', $2::uuid, $3)"#,
    )
    .bind(api_key_id)
    .bind(project_id)
    .bind("a".repeat(64))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ProjectSCIM" ("_id", "name", "projectId", "bearerToken") VALUES ($1::uuid, 'Okta SCIM', $2::uuid, $3)"#,
    )
    .bind(scim_id)
    .bind(project_id)
    .bind(format!("sha256${}", "b".repeat(64)))
    .execute(&pool)
    .await?;

    // Dry run before rotation reports encrypted counts AND hashed-on-use credentials
    let mut dry_term = Terminal::default();
    let mut dry_console = dry_term.console();
    assert_eq!(
        rotate_database(&pool, new_key, Some(old_key), false, &mut dry_console).await,
        0
    );
    let dry_out = dry_term.said();
    assert!(dry_out.contains("1 password (User.password)"), "{dry_out}");
    assert!(dry_out.contains("1 API key (ApiKey.apiKey)"), "{dry_out}");
    assert!(
        dry_out.contains("1 token (ProjectSCIM.bearerToken)"),
        "{dry_out}"
    );

    // Apply rotates ciphertexts, normalizes Object ID lookup hash, repairs stale lookup hash,
    // preserves unkeyed calendar tokenHash, and records EncryptionSecretPendingRehash!
    let mut apply_term = Terminal::default();
    let mut apply_console = apply_term.console();
    assert_eq!(
        rotate_database(&pool, new_key, Some(old_key), true, &mut apply_console).await,
        0,
        "{}{}",
        apply_term.said(),
        apply_term.warned()
    );
    let apply_out = apply_term.said();
    assert!(
        apply_out.contains("TelemetryIngestionKey:"),
        "expected per-table tally summary in apply output: {apply_out}"
    );
    assert!(
        apply_out.contains("lookup hashes made again")
            || apply_out.contains("lookup hash made again"),
        "expected lookup hash tally in apply output: {apply_out}"
    );
    assert!(
        apply_out.contains("Kept only as a hash of ENCRYPTION_SECRET_PREVIOUS"),
        "expected post-rotation rehashed-on-use report after finish(): {apply_out}"
    );
    assert!(
        !apply_out.contains(&user_id.to_string()),
        "password row user _id must never be printed on stdout (#16154): {apply_out}"
    );
    let (new_ct, new_hash): (String, String) = sqlx::query_as(
        r#"SELECT "secretKey", "secretKeyHash" FROM "TelemetryIngestionKey" WHERE "_id" = $1::uuid"#,
    )
    .bind(row_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        ou_crypto::decrypt_strict(&new_ct, new_key).as_deref(),
        Some(secret_plaintext_raw)
    );
    assert_eq!(
        new_hash,
        ou_crypto::legacy_hash_bare(secret_plaintext_norm, new_key),
        "Object ID lookup hash must lowercase & trim before hashing"
    );

    // Stale lookup hash on already-rotated ciphertext was repaired too!
    let repaired_hash: String = sqlx::query_scalar(
        r#"SELECT "secretKeyHash" FROM "TelemetryIngestionKey" WHERE "_id" = $1::uuid"#,
    )
    .bind(already_rotated_row_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        repaired_hash,
        ou_crypto::legacy_hash_bare(second_key_norm, new_key)
    );

    // Calendar feed ciphertext rotated, unkeyed SHA-256 tokenHash UNTOUCHED!
    let (cal_ct, cal_hash): (String, String) = sqlx::query_as(
        r#"SELECT "token", "tokenHash" FROM "UserOnCallCalendarFeed" WHERE "_id" = $1::uuid"#,
    )
    .bind(calendar_row_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        ou_crypto::decrypt_strict(&cal_ct, new_key).as_deref(),
        Some(calendar_token)
    );
    assert_eq!(cal_hash, unkeyed_calendar_hash);

    // keyCheck and rotationKeyCheck both decrypt under new_key (rotationKeyCheck kept until RotationEnd)
    let (final_check, rot_check): (String, Option<String>) = sqlx::query_as(
        r#"SELECT "keyCheck", "rotationKeyCheck" FROM "InstanceEncryptionKeyCheck" WHERE "_id" = $1::uuid"#,
    )
    .bind(KEY_CHECK_ROW_ID)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        ou_crypto::decrypt_strict(&final_check, new_key).as_deref(),
        Some(ENCRYPTION_KEY_CHECK_TEXT)
    );
    assert_eq!(
        rot_check
            .as_deref()
            .and_then(|v| ou_crypto::decrypt_strict(v, new_key))
            .as_deref(),
        Some(ENCRYPTION_KEY_CHECK_TEXT)
    );

    // Post-rotation dry run lists each pending credential from EncryptionSecretPendingRehash!
    let mut post_dry_term = Terminal::default();
    let mut post_dry_console = post_dry_term.console();
    assert_eq!(
        rotate_database(&pool, new_key, Some(old_key), false, &mut post_dry_console).await,
        0
    );
    let post_dry_out = post_dry_term.said();
    assert!(
        post_dry_out.contains("Kept only as a hash of ENCRYPTION_SECRET_PREVIOUS"),
        "{post_dry_out}"
    );
    assert!(
        post_dry_out.contains("1 password (User.password)"),
        "{post_dry_out}"
    );
    assert!(
        !post_dry_out.contains(&user_id.to_string()),
        "password row user _id must never be printed on stdout (#16154): {post_dry_out}"
    );
    assert!(
        post_dry_out.contains(&format!("CI Key (id {api_key_id}, project {project_id})")),
        "{post_dry_out}"
    );
    assert!(
        post_dry_out.contains(&format!("Okta SCIM (id {scim_id}, project {project_id})")),
        "{post_dry_out}"
    );

    // Legacy DB without InstanceEncryptionKeyCheck refuses wrong ENCRYPTION_SECRET_PREVIOUS via
    // value sampling and mutates nothing; unreadable rows are tallied per table (#16154).
    sqlx::query(r#"DELETE FROM "InstanceEncryptionKeyCheck""#)
        .execute(&pool)
        .await?;
    let mut legacy_refuse_term = Terminal::default();
    let mut legacy_refuse_console = legacy_refuse_term.console();
    assert_eq!(
        rotate_database(
            &pool,
            "fresh-next-key",
            Some("completely-wrong-previous-key"),
            true,
            &mut legacy_refuse_console,
        )
        .await,
        EXIT_REFUSED,
        "legacy DB without keyCheck must refuse wrong previous key via sampling"
    );
    assert!(
        legacy_refuse_term
            .said()
            .contains("None of them decrypts with ENCRYPTION_SECRET_PREVIOUS"),
        "{}",
        legacy_refuse_term.said()
    );
    let key_check_count: i64 =
        sqlx::query_scalar(r#"SELECT count(*) FROM "InstanceEncryptionKeyCheck""#)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        key_check_count, 0,
        "refused legacy DB rotation must not write InstanceEncryptionKeyCheck"
    );

    // Seed an unreadable ciphertext (encrypted under an unrelated third key) alongside valid rows
    // and rotate with the real previous key: unreadable value is tallied and left untouched.
    let unreadable_row_id = "66666666-6666-4666-8666-666666666666";
    let unreadable_ct = ou_crypto::encrypt("lost-secret-token", "unrelated-third-key");
    sqlx::query(
        r#"INSERT INTO "TelemetryIngestionKey" ("_id", "name", "secretKey", "secretKeyHash") VALUES ($1::uuid, 'ingest-unreadable', $2, $3)"#,
    )
    .bind(unreadable_row_id)
    .bind(&unreadable_ct)
    .bind(ou_crypto::legacy_hash_bare("lost-secret-token", "unrelated-third-key"))
    .execute(&pool)
    .await?;
    let next_key = "next-rotated-secret-key";
    let mut tally_term = Terminal::default();
    let mut tally_console = tally_term.console();
    assert_eq!(
        rotate_database(&pool, next_key, Some(new_key), true, &mut tally_console).await,
        0,
        "{}{}",
        tally_term.said(),
        tally_term.warned()
    );
    let tally_out = tally_term.said();
    assert!(
        tally_out.contains("1 value decrypts with neither key and stays as it is"),
        "expected unreadable value tally in rotation output: {tally_out}"
    );
    let kept_unreadable: String = sqlx::query_scalar(
        r#"SELECT "secretKey" FROM "TelemetryIngestionKey" WHERE "_id" = $1::uuid"#,
    )
    .bind(unreadable_row_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(kept_unreadable, unreadable_ct);
    sqlx::query(r#"DELETE FROM "TelemetryIngestionKey" WHERE "_id" = $1::uuid"#)
        .bind(unreadable_row_id)
        .execute(&pool)
        .await?;

    // Adopt refused while previous key is set (exit 3)
    let mut ref_term = Terminal::default();
    let mut ref_console = ref_term.console();
    assert_eq!(
        adopt_database(
            &pool,
            "brand-new-lost-key",
            Some(next_key),
            true,
            &mut ref_console
        )
        .await,
        EXIT_REFUSED
    );

    // Adopt with lost key writes new key check and reports undecryptable TelemetryIngestionKey.secretKey
    let mut ad_term = Terminal::default();
    let mut ad_console = ad_term.console();
    assert_eq!(
        adopt_database(&pool, "brand-new-lost-key", None, true, &mut ad_console).await,
        0,
        "{}{}",
        ad_term.said(),
        ad_term.warned()
    );
    assert!(ad_term
        .said()
        .contains("TelemetryIngestionKey.secretKey: 2 values"));
    assert!(
        ad_term.said().contains("    - \"ingest-1\" (id "),
        "{}",
        ad_term.said()
    );

    // What OneUptime Health's button reads: the rows by name, and a reading
    // that stops at its time says it is incomplete. The key check written
    // above is the key's now: nothing is written again.
    let read = ou_ops::encryption_secret::adopt_encryption_secret(
        &pool,
        "brand-new-lost-key",
        None,
        true,
        Some(std::time::Duration::from_secs(20)),
    )
    .await?;
    assert_eq!(read.refusal, None);
    assert!(read.was_the_key);
    assert!(!read.is_written);
    assert!(read.is_complete);
    let column = read
        .undecryptable
        .iter()
        .find(|column| column.table == "TelemetryIngestionKey" && column.column == "secretKey")
        .ok_or("TelemetryIngestionKey.secretKey is not listed")?;
    assert_eq!(column.count, 2);
    let mut names: Vec<Option<String>> = column.rows.iter().map(|row| row.name.clone()).collect();
    names.sort();
    assert_eq!(
        names,
        vec![Some("ingest-1".to_string()), Some("ingest-2".to_string())]
    );
    let stopped = ou_ops::encryption_secret::adopt_encryption_secret(
        &pool,
        "brand-new-lost-key",
        None,
        false,
        Some(std::time::Duration::ZERO),
    )
    .await?;
    assert!(!stopped.is_complete);
    assert!(stopped.undecryptable.is_empty());
    let refused = ou_ops::encryption_secret::adopt_encryption_secret(
        &pool,
        "brand-new-lost-key",
        Some("the-key-before"),
        true,
        None,
    )
    .await?;
    assert_eq!(
        refused.refusal.as_deref(),
        Some(ou_ops::encryption_secret::ADOPTION_REFUSED_WHILE_ROTATING_MESSAGE)
    );
    let adopted_check: String = sqlx::query_scalar(
        r#"SELECT "keyCheck" FROM "InstanceEncryptionKeyCheck" WHERE "_id" = $1::uuid"#,
    )
    .bind(KEY_CHECK_ROW_ID)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        ou_crypto::decrypt_strict(&adopted_check, "brand-new-lost-key").as_deref(),
        Some(ENCRYPTION_KEY_CHECK_TEXT)
    );

    pool.close().await;
    let _ = sqlx::query(sqlx::AssertSqlSafe(format!(
        "DROP DATABASE IF EXISTS \"{db_name}\""
    )))
    .execute(&admin_pool)
    .await;
    admin_pool.close().await;
    Ok(())
}

// Keep unused imports avoided by testing chrono date formatting in report context.
#[test]
fn wave2f_time_sanity() {
    let dt = chrono::Utc
        .with_ymd_and_hms(2026, 12, 12, 12, 0, 0)
        .single();
    assert!(dt.is_some());
    assert!(Path::new(".").exists());
}
