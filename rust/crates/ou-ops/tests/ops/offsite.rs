//! Comprehensive tests for `offsite.rs`: S3 (via loopback HTTP S3 server + InMemory),
//! SFTP/rclone (via FakeRunner), Local directory copies, encryption, verification, pruning, and `--test`.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::get;
use axum::Router;
use chrono::{TimeZone, Utc};
use object_store::memory::InMemory;
use object_store::path::Path as ObjectPath;
use object_store::{ObjectStore, ObjectStoreExt};
use ou_ops::offsite::{
    copy_backup, decrypt_config_bytes, encrypt_config_bytes, encrypted_config_name, file_made_at,
    parse_destination, redact_secrets, test_destination, upload_file_to_s3_with_chunk_size,
    OffsiteDestination,
};
use ou_ops::runner::Finished;
use ou_ops::settings::{Environment, Settings};

use crate::common::{serve, FakeRunner, Terminal, TestResult};

#[derive(Default)]
struct FakeS3State {
    objects: HashMap<String, Vec<u8>>,
    fail_put_substr: Option<String>,
    fail_head_substr: Option<String>,
    wrong_head_size_substr: Option<String>,
    fail_get_substr: Option<String>,
    fail_delete_substr: Option<String>,
    fail_list: bool,
}

type SharedS3 = Arc<Mutex<FakeS3State>>;

async fn s3_list(
    State(state): State<SharedS3>,
    AxumPath(bucket): AxumPath<String>,
    Query(params): Query<HashMap<String, String>>,
) -> impl IntoResponse {
    let guard = match state.lock() {
        Ok(g) => g,
        Err(_) => return (StatusCode::INTERNAL_SERVER_ERROR, String::new()),
    };
    if guard.fail_list {
        return (StatusCode::FORBIDDEN, "list error".to_string());
    }
    let prefix = params.get("prefix").cloned().unwrap_or_default();
    let mut contents = String::new();
    let mut keys: Vec<(&String, &Vec<u8>)> = guard
        .objects
        .iter()
        .filter(|(k, _)| k.starts_with(&prefix))
        .collect();
    keys.sort_by(|a, b| a.0.cmp(b.0));
    for (k, v) in keys {
        contents.push_str(&format!(
            "<Contents><Key>{k}</Key><LastModified>2026-12-01T00:00:00.000Z</LastModified><ETag>\"etag\"</ETag><Size>{}</Size></Contents>",
            v.len()
        ));
    }
    let xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
         <ListBucketResult xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\">\
         <Name>{bucket}</Name><Prefix>{prefix}</Prefix><IsTruncated>false</IsTruncated>\
         {contents}</ListBucketResult>"
    );
    (StatusCode::OK, xml)
}

async fn s3_put(
    State(state): State<SharedS3>,
    AxumPath((_bucket, key)): AxumPath<(String, String)>,
    body: Bytes,
) -> impl IntoResponse {
    let mut guard = match state.lock() {
        Ok(g) => g,
        Err(_) => return (StatusCode::INTERNAL_SERVER_ERROR, HeaderMap::new()),
    };
    if guard
        .fail_put_substr
        .as_deref()
        .is_some_and(|s| key.contains(s))
    {
        return (StatusCode::FORBIDDEN, HeaderMap::new());
    }
    guard.objects.insert(key, body.to_vec());
    let mut headers = HeaderMap::new();
    headers.insert(header::ETAG, header::HeaderValue::from_static("\"etag\""));
    (StatusCode::OK, headers)
}

async fn s3_get(
    State(state): State<SharedS3>,
    AxumPath((_bucket, key)): AxumPath<(String, String)>,
) -> impl IntoResponse {
    let guard = match state.lock() {
        Ok(g) => g,
        Err(_) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                HeaderMap::new(),
                Vec::new(),
            )
        }
    };
    if guard
        .fail_get_substr
        .as_deref()
        .is_some_and(|s| key.contains(s))
    {
        return (StatusCode::FORBIDDEN, HeaderMap::new(), Vec::new());
    }
    match guard.objects.get(&key) {
        Some(data) => {
            let mut headers = HeaderMap::new();
            if let Ok(len) = data.len().to_string().parse() {
                headers.insert(header::CONTENT_LENGTH, len);
            }
            headers.insert(header::ETAG, header::HeaderValue::from_static("\"etag\""));
            headers.insert(
                header::LAST_MODIFIED,
                header::HeaderValue::from_static("Tue, 01 Dec 2026 00:00:00 GMT"),
            );
            (StatusCode::OK, headers, data.clone())
        }
        None => (StatusCode::NOT_FOUND, HeaderMap::new(), Vec::new()),
    }
}

async fn s3_head(
    State(state): State<SharedS3>,
    AxumPath((_bucket, key)): AxumPath<(String, String)>,
) -> impl IntoResponse {
    let guard = match state.lock() {
        Ok(g) => g,
        Err(_) => return (StatusCode::INTERNAL_SERVER_ERROR, HeaderMap::new()),
    };
    if guard
        .fail_head_substr
        .as_deref()
        .is_some_and(|s| key.contains(s))
    {
        return (StatusCode::FORBIDDEN, HeaderMap::new());
    }
    match guard.objects.get(&key) {
        Some(data) => {
            let reported = if guard
                .wrong_head_size_substr
                .as_deref()
                .is_some_and(|s| key.contains(s))
            {
                data.len() + 99
            } else {
                data.len()
            };
            let mut headers = HeaderMap::new();
            if let Ok(len) = reported.to_string().parse() {
                headers.insert(header::CONTENT_LENGTH, len);
            }
            headers.insert(header::ETAG, header::HeaderValue::from_static("\"etag\""));
            headers.insert(
                header::LAST_MODIFIED,
                header::HeaderValue::from_static("Tue, 01 Dec 2026 00:00:00 GMT"),
            );
            (StatusCode::OK, headers)
        }
        None => (StatusCode::NOT_FOUND, HeaderMap::new()),
    }
}

async fn s3_delete(
    State(state): State<SharedS3>,
    AxumPath((_bucket, key)): AxumPath<(String, String)>,
) -> impl IntoResponse {
    let mut guard = match state.lock() {
        Ok(g) => g,
        Err(_) => return StatusCode::INTERNAL_SERVER_ERROR,
    };
    if guard
        .fail_delete_substr
        .as_deref()
        .is_some_and(|s| key.contains(s))
    {
        return StatusCode::FORBIDDEN;
    }
    guard.objects.remove(&key);
    StatusCode::NO_CONTENT
}

async fn spawn_fake_s3(state: SharedS3) -> Result<SocketAddr, std::io::Error> {
    let router = Router::new()
        .route("/{bucket}", get(s3_list))
        .route(
            "/{bucket}/{*key}",
            get(s3_get).put(s3_put).head(s3_head).delete(s3_delete),
        )
        .with_state(state);
    serve(router).await
}

fn env_from(pairs: &[(&str, &str)]) -> Environment {
    let mut raw = String::new();
    for (k, v) in pairs {
        raw.push_str(&format!("{k}={v}\n"));
    }
    Environment::new(Settings::parse(&raw), HashMap::new())
}

#[test]
fn parse_destination_debug_shown_and_validation_errors() -> TestResult {
    let dir = tempfile::tempdir()?;
    let home = dir.path().join("home");
    let ssh_dir = home.join(".ssh");
    fs::create_dir_all(&ssh_dir)?;
    let backup_dir = dir.path().join("backups");
    fs::create_dir_all(&backup_dir)?;
    let home_str = home.display().to_string();

    // S3 validation errors
    let bad_bucket = env_from(&[("BACKUP_OFFSITE_DESTINATION", "s3://-bad/prefix")]);
    assert!(parse_destination(&bad_bucket, dir.path(), None).is_err());

    let half_keys = env_from(&[
        ("BACKUP_OFFSITE_DESTINATION", "s3://valid-bucket"),
        ("BACKUP_OFFSITE_ACCESS_KEY_ID", "AKIAONLY"),
    ]);
    assert!(parse_destination(&half_keys, dir.path(), None)
        .err()
        .is_some_and(|e| e.contains("go together")));

    let bad_ep = env_from(&[
        ("BACKUP_OFFSITE_DESTINATION", "s3://valid-bucket"),
        ("BACKUP_OFFSITE_ENDPOINT", "ftp://invalid endpoint"),
    ]);
    assert!(parse_destination(&bad_ep, dir.path(), None)
        .err()
        .is_some_and(|e| e.contains("BACKUP_OFFSITE_ENDPOINT")));

    let s3_no_prefix = parse_destination(
        &env_from(&[("BACKUP_OFFSITE_DESTINATION", "s3://my-bucket")]),
        dir.path(),
        None,
    )?;
    assert_eq!(s3_no_prefix.shown(), "s3://my-bucket");

    // SFTP validation errors: missing @, password in user, invalid host/port, no key, unreadable key, no known_hosts
    assert!(parse_destination(
        &env_from(&[(
            "BACKUP_OFFSITE_DESTINATION",
            "sftp://no-user.example.com/dir"
        )]),
        dir.path(),
        None,
    )
    .is_err());
    assert!(parse_destination(
        &env_from(&[(
            "BACKUP_OFFSITE_DESTINATION",
            "sftp://user:pass@nas.example.com/dir"
        )]),
        dir.path(),
        None,
    )
    .err()
    .is_some_and(|e| e.contains("has a password in it")));
    assert!(parse_destination(
        &env_from(&[(
            "BACKUP_OFFSITE_DESTINATION",
            "sftp://user@nas.example.com:badport/dir"
        )]),
        dir.path(),
        None,
    )
    .is_err());

    // No SSH key in ~/.ssh
    let no_key_env = env_from(&[
        (
            "BACKUP_OFFSITE_DESTINATION",
            "sftp://backup@nas.example.com:2222/~",
        ),
        ("HOME", &home_str),
    ]);
    assert!(parse_destination(&no_key_env, dir.path(), None)
        .err()
        .is_some_and(|e| e.contains("no SSH key")));

    // Configured relative key missing
    let missing_rel_key = env_from(&[
        (
            "BACKUP_OFFSITE_DESTINATION",
            "sftp://backup@nas.example.com/oneuptime",
        ),
        ("HOME", &home_str),
        ("BACKUP_OFFSITE_SSH_KEY", "rel.key"),
    ]);
    assert!(parse_destination(&missing_rel_key, dir.path(), None)
        .err()
        .is_some_and(|e| e.contains("not a file this user can read")));

    // ~/key present, but known_hosts missing
    fs::write(ssh_dir.join("custom_key"), "PRIVATE")?;
    let no_kh = env_from(&[
        (
            "BACKUP_OFFSITE_DESTINATION",
            "sftp://backup@nas.example.com:2222",
        ),
        ("HOME", &home_str),
        ("BACKUP_OFFSITE_SSH_KEY", "~/.ssh/custom_key"),
    ]);
    assert!(parse_destination(&no_kh, dir.path(), None)
        .err()
        .is_some_and(|e| e.contains("known_hosts")));

    // Valid SFTP with auto-discovered key & custom port & Debug
    fs::write(ssh_dir.join("id_ed25519"), "PRIVATE")?;
    fs::write(
        ssh_dir.join("known_hosts"),
        "nas.example.com ssh-ed25519 AAAA\n",
    )?;
    let sftp_dest = parse_destination(
        &env_from(&[
            (
                "BACKUP_OFFSITE_DESTINATION",
                "sftp://backup@nas.example.com:2222/~",
            ),
            ("HOME", &home_str),
        ]),
        dir.path(),
        None,
    )?;
    assert_eq!(sftp_dest.shown(), "sftp://backup@nas.example.com:2222/~");
    assert!(format!("{sftp_dest:?}").contains("Sftp"));

    // Local validation errors: not a dir, same as backup_dir, unknown scheme
    assert!(parse_destination(
        &env_from(&[(
            "BACKUP_OFFSITE_DESTINATION",
            "/nonexistent-oneuptime-path-xyz"
        )]),
        dir.path(),
        None,
    )
    .is_err());
    assert!(parse_destination(
        &env_from(&[(
            "BACKUP_OFFSITE_DESTINATION",
            &backup_dir.display().to_string()
        )]),
        dir.path(),
        Some(&backup_dir),
    )
    .err()
    .is_some_and(|e| e.contains("folder the backups are made in")));
    assert!(parse_destination(
        &env_from(&[("BACKUP_OFFSITE_DESTINATION", "gcs://unsupported")]),
        dir.path(),
        None,
    )
    .is_err());

    let local_dest = OffsiteDestination::Local {
        path: dir.path().to_path_buf(),
    };
    assert!(format!("{local_dest:?}").contains("Local"));

    // decrypt_config_bytes bad header & wrong passphrase
    assert!(decrypt_config_bytes(b"short", "pw").is_err());
    let enc = encrypt_config_bytes(b"SECRET=1\n", "right-pass");
    assert!(decrypt_config_bytes(&enc, "wrong-pass").is_err());
    assert_eq!(
        encrypted_config_name("db-2026-12-10T0200Z-v18.8.0.backup"),
        "config-2026-12-10T0200Z-v18.8.0.env.enc"
    );
    assert_eq!(
        file_made_at("config-2026-12-10T0200Z-v18.8.0.env.enc").as_deref(),
        Some("2026-12-10T0200")
    );
    Ok(())
}

#[tokio::test]
async fn s3_multipart_copy_clickhouse_prune_and_test_destination_end_to_end() -> TestResult {
    // 1. Multipart upload via InMemory store with small chunk_size (multiple parts + remainder + missing file)
    let mem: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
    let dir = tempfile::tempdir()?;
    let big_file = dir.path().join("big.backup");
    let big_bytes: Vec<u8> = (0..5000).map(|i| (i % 251) as u8).collect();
    fs::write(&big_file, &big_bytes)?;
    let path = ObjectPath::from("backups/big.backup");
    let uploaded = upload_file_to_s3_with_chunk_size(&mem, &path, &big_file, 1024).await?;
    assert_eq!(uploaded, 5000);
    assert_eq!(
        mem.get(&path).await?.bytes().await?.as_ref(),
        big_bytes.as_slice()
    );

    // Missing source file fails cleanly
    assert!(upload_file_to_s3_with_chunk_size(
        &mem,
        &ObjectPath::from("missing"),
        &dir.path().join("no-such-file"),
        1024
    )
    .await
    .is_err());

    // 2. Full end-to-end S3 copy_backup + ClickHouse + encrypted config + pruning via loopback S3 HTTP server
    let s3_state: SharedS3 = Arc::new(Mutex::new(FakeS3State::default()));
    {
        let mut g = s3_state.lock().map_err(|e| e.to_string())?;
        // Pre-seed old objects that should be pruned (> 7 days before 2026-12-12)
        g.objects.insert(
            "ou/db-2026-12-01T0200Z-v18.7.0.backup".to_string(),
            b"old-dump".to_vec(),
        );
        g.objects.insert(
            "ou/config-2026-12-01T0200Z-v18.7.0.env.enc".to_string(),
            b"old-cfg".to_vec(),
        );
        g.objects.insert(
            "ou/clickhouse-2026-12-01T0200Z-v18.7.0/table.tsv".to_string(),
            b"old-ch".to_vec(),
        );
    }
    let s3_addr = spawn_fake_s3(Arc::clone(&s3_state)).await?;
    let endpoint = format!("http://{s3_addr}");

    let install_dir = dir.path().join("install");
    let backup_dir = dir.path().join("backups");
    fs::create_dir_all(&install_dir)?;
    fs::create_dir_all(&backup_dir)?;
    fs::write(
        install_dir.join("config.env"),
        "HOST=oneuptime.example.com\n",
    )?;
    let dump_name = "db-2026-12-12T0200Z-v18.8.0.backup";
    let ch_name = "clickhouse-2026-12-12T0200Z-v18.8.0";
    fs::write(backup_dir.join(dump_name), b"PGDMP-payload-12345")?;
    fs::create_dir_all(backup_dir.join(ch_name).join("nested"))?;
    fs::write(
        backup_dir.join(ch_name).join("nested/Monitor.tsv"),
        b"row1\nrow2\n",
    )?;

    let env = env_from(&[
        ("BACKUP_OFFSITE_DESTINATION", "s3://backups/ou"),
        ("BACKUP_OFFSITE_ENDPOINT", &endpoint),
        ("BACKUP_OFFSITE_REGION", "us-east-1"),
        ("BACKUP_OFFSITE_ACCESS_KEY_ID", "AKIATEST"),
        ("BACKUP_OFFSITE_SECRET_ACCESS_KEY", "SECRETTESTKEY"),
        ("BACKUP_OFFSITE_INCLUDE_CONFIG", "true"),
        ("BACKUP_OFFSITE_PASSPHRASE", "passphrase-secret"),
    ]);

    let runner = FakeRunner::default();
    let mut term = Terminal::default();
    assert!(
        copy_backup(
            &env,
            &runner,
            &install_dir,
            &backup_dir,
            dump_name,
            7,
            Some(ch_name),
            &mut term.console(),
        )
        .await,
        "{}{}",
        term.said(),
        term.warned()
    );
    assert!(term
        .said()
        .contains("Copied off this server: s3://backups/ou/db-2026-12-12"));
    assert!(term.said().contains("Copied config.env off this server"));
    assert!(term
        .said()
        .contains("Deleted s3://backups/ou/db-2026-12-01"));
    assert!(term.said().contains("a backup's ClickHouse part"));
    {
        let g = s3_state.lock().map_err(|e| e.to_string())?;
        let keys: HashSet<&String> = g.objects.keys().collect();
        assert!(keys.contains(&format!("ou/{dump_name}")));
        assert!(keys.contains(&format!("ou/{ch_name}/nested/Monitor.tsv")));
        assert!(keys.contains(&format!("ou/{}", encrypted_config_name(dump_name))));
        assert!(!keys.contains(&"ou/db-2026-12-01T0200Z-v18.7.0.backup".to_string()));
    }

    // 3. S3 error paths: dump upload fail, head size mismatch, head error, ClickHouse invalid/empty/size-mismatch+rollback/delete-fail, config put fail, prune list/delete fail
    {
        let mut g = s3_state.lock().map_err(|e| e.to_string())?;
        g.fail_put_substr = Some(dump_name.to_string());
    }
    let mut t = Terminal::default();
    assert!(
        !copy_backup(
            &env,
            &runner,
            &install_dir,
            &backup_dir,
            dump_name,
            0,
            None,
            &mut t.console()
        )
        .await
    );
    assert!(t.said().contains("could not write it to s3://backups/ou"));

    {
        let mut g = s3_state.lock().map_err(|e| e.to_string())?;
        g.fail_put_substr = None;
        g.wrong_head_size_substr = Some(dump_name.to_string());
    }
    let mut t = Terminal::default();
    assert!(
        !copy_backup(
            &env,
            &runner,
            &install_dir,
            &backup_dir,
            dump_name,
            0,
            None,
            &mut t.console()
        )
        .await
    );
    assert!(t.said().contains("bytes, and the backup"));

    {
        let mut g = s3_state.lock().map_err(|e| e.to_string())?;
        g.wrong_head_size_substr = None;
        g.fail_head_substr = Some(dump_name.to_string());
    }
    let mut t = Terminal::default();
    assert!(
        !copy_backup(
            &env,
            &runner,
            &install_dir,
            &backup_dir,
            dump_name,
            0,
            None,
            &mut t.console()
        )
        .await
    );
    assert!(t.said().contains("could not verify"));

    // ClickHouse bad name & empty dir
    {
        let mut g = s3_state.lock().map_err(|e| e.to_string())?;
        g.fail_head_substr = None;
    }
    let mut t = Terminal::default();
    assert!(
        !copy_backup(
            &env,
            &runner,
            &install_dir,
            &backup_dir,
            dump_name,
            0,
            Some("not-ch"),
            &mut t.console()
        )
        .await
    );
    assert!(t.said().contains("is not a ClickHouse folder"));

    let empty_ch = "clickhouse-2026-12-12T0300Z-v18.8.0";
    fs::create_dir_all(backup_dir.join(empty_ch))?;
    let mut t = Terminal::default();
    assert!(
        !copy_backup(
            &env,
            &runner,
            &install_dir,
            &backup_dir,
            dump_name,
            0,
            Some(empty_ch),
            &mut t.console()
        )
        .await
    );
    assert!(t.said().contains("holds no file"));

    // ClickHouse head size mismatch triggers rollback deletion (success + delete failure warning)
    {
        let mut g = s3_state.lock().map_err(|e| e.to_string())?;
        g.wrong_head_size_substr = Some("Monitor.tsv".to_string());
    }
    let mut t = Terminal::default();
    assert!(
        !copy_backup(
            &env,
            &runner,
            &install_dir,
            &backup_dir,
            dump_name,
            0,
            Some(ch_name),
            &mut t.console()
        )
        .await
    );
    assert!(t.said().contains("Deleted what was copied of it there"));

    {
        let mut g = s3_state.lock().map_err(|e| e.to_string())?;
        g.wrong_head_size_substr = None;
        g.fail_head_substr = Some("Monitor.tsv".to_string());
        g.fail_delete_substr = Some("Monitor.tsv".to_string());
    }
    let mut t = Terminal::default();
    assert!(
        !copy_backup(
            &env,
            &runner,
            &install_dir,
            &backup_dir,
            dump_name,
            0,
            Some(ch_name),
            &mut t.console()
        )
        .await
    );
    assert!(t.said().contains("partial object(s) could not be deleted"));

    // Config upload fail + prune delete fail + prune list fail
    {
        let mut g = s3_state.lock().map_err(|e| e.to_string())?;
        g.fail_head_substr = None;
        g.fail_put_substr = Some(".env.enc".to_string());
        g.fail_delete_substr = Some("db-2026-12-02".to_string());
        g.objects.insert(
            "ou/db-2026-12-02T0200Z-v18.7.0.backup".to_string(),
            b"old".to_vec(),
        );
    }
    let mut t = Terminal::default();
    assert!(
        !copy_backup(
            &env,
            &runner,
            &install_dir,
            &backup_dir,
            dump_name,
            7,
            None,
            &mut t.console()
        )
        .await
    );
    assert!(t.said().contains("config.env was not copied"));
    assert!(t.said().contains("Could not delete"));

    {
        let mut g = s3_state.lock().map_err(|e| e.to_string())?;
        g.fail_put_substr = None;
        g.fail_delete_substr = None;
        g.fail_list = true;
    }
    let mut t = Terminal::default();
    assert!(
        copy_backup(
            &env,
            &runner,
            &install_dir,
            &backup_dir,
            dump_name,
            7,
            None,
            &mut t.console()
        )
        .await
    );

    // 4. test_destination for S3: success, put fail, get fail, delete fail, config-without-passphrase
    let now = Utc
        .with_ymd_and_hms(2026, 12, 12, 12, 0, 0)
        .single()
        .unwrap_or_default();
    {
        let mut g = s3_state.lock().map_err(|e| e.to_string())?;
        g.fail_list = false;
    }
    let mut t = Terminal::default();
    assert_eq!(
        test_destination(&env, &runner, &install_dir, now, &mut t.console()).await,
        0
    );
    assert!(t
        .said()
        .contains("wrote, read, listed and deleted a test file"));

    let env_no_pw = env_from(&[
        ("BACKUP_OFFSITE_DESTINATION", "s3://backups/ou"),
        ("BACKUP_OFFSITE_ENDPOINT", &endpoint),
        ("BACKUP_OFFSITE_ACCESS_KEY_ID", "AKIATEST"),
        ("BACKUP_OFFSITE_SECRET_ACCESS_KEY", "SECRETTESTKEY"),
        ("BACKUP_OFFSITE_INCLUDE_CONFIG", "true"),
    ]);
    let mut t = Terminal::default();
    assert_eq!(
        test_destination(&env_no_pw, &runner, &install_dir, now, &mut t.console()).await,
        1
    );
    assert!(t.said().contains("BACKUP_OFFSITE_PASSPHRASE"));

    for mode in ["put", "get", "head", "delete"] {
        {
            let mut g = s3_state.lock().map_err(|e| e.to_string())?;
            g.fail_put_substr = (mode == "put").then(|| "oneuptime-offsite-test-".to_string());
            g.fail_get_substr = (mode == "get").then(|| "oneuptime-offsite-test-".to_string());
            g.fail_head_substr = (mode == "head").then(|| "oneuptime-offsite-test-".to_string());
            g.fail_delete_substr =
                (mode == "delete").then(|| "oneuptime-offsite-test-".to_string());
        }
        let mut t = Terminal::default();
        assert_eq!(
            test_destination(&env, &runner, &install_dir, now, &mut t.console()).await,
            1
        );
    }
    Ok(())
}

#[tokio::test]
async fn local_and_sftp_offsite_copy_prune_errors_and_test_destination() -> TestResult {
    let dir = tempfile::tempdir()?;
    let install_dir = dir.path().join("install");
    let backup_dir = dir.path().join("backups");
    let local_dest = dir.path().join("nas");
    let home = dir.path().join("home");
    let ssh_dir = home.join(".ssh");
    fs::create_dir_all(&install_dir)?;
    fs::create_dir_all(&backup_dir)?;
    fs::create_dir_all(&local_dest)?;
    fs::create_dir_all(&ssh_dir)?;
    fs::write(ssh_dir.join("id_ed25519"), "KEY")?;
    fs::write(ssh_dir.join("known_hosts"), "nas ssh-ed25519 AAAA\n")?;

    let dump_name = "db-2026-12-12T0200Z-v18.8.0.backup";
    let ch_name = "clickhouse-2026-12-12T0200Z-v18.8.0";
    fs::write(backup_dir.join(dump_name), b"PGDMP-local")?;
    fs::create_dir_all(backup_dir.join(ch_name))?;
    fs::write(backup_dir.join(ch_name).join("a.tsv"), b"12345")?;
    // Seed old local dump & clickhouse folder to prune
    fs::write(
        local_dest.join("db-2026-12-01T0200Z-v18.7.0.backup"),
        b"old",
    )?;
    fs::create_dir_all(local_dest.join("clickhouse-2026-12-01T0200Z-v18.7.0"))?;
    fs::write(
        local_dest.join("clickhouse-2026-12-01T0200Z-v18.7.0/t.tsv"),
        b"old",
    )?;

    let runner = FakeRunner::default();
    let now = Utc
        .with_ymd_and_hms(2026, 12, 12, 12, 0, 0)
        .single()
        .unwrap_or_default();

    // Local: invalid destination, missing dump, missing config.env, empty passphrase, bad/empty ClickHouse, success + prune
    let bad_env = env_from(&[("BACKUP_OFFSITE_DESTINATION", "bad://dest")]);
    let mut t = Terminal::default();
    assert!(
        !copy_backup(
            &bad_env,
            &runner,
            &install_dir,
            &backup_dir,
            dump_name,
            0,
            None,
            &mut t.console()
        )
        .await
    );
    assert_eq!(
        test_destination(&bad_env, &runner, &install_dir, now, &mut t.console()).await,
        1
    );

    let empty_env = env_from(&[]);
    let mut t = Terminal::default();
    assert_eq!(
        test_destination(&empty_env, &runner, &install_dir, now, &mut t.console()).await,
        0
    );

    let local_env = env_from(&[
        (
            "BACKUP_OFFSITE_DESTINATION",
            &local_dest.display().to_string(),
        ),
        ("BACKUP_OFFSITE_INCLUDE_CONFIG", "true"),
        ("BACKUP_OFFSITE_PASSPHRASE", ""),
    ]);
    let mut t = Terminal::default();
    assert!(
        !copy_backup(
            &local_env,
            &runner,
            &install_dir,
            &backup_dir,
            "missing.backup",
            0,
            None,
            &mut t.console()
        )
        .await
    );
    assert!(t.said().contains("could not read"));

    // Empty passphrase & bad ClickHouse folder & empty ClickHouse folder
    let empty_ch = "clickhouse-2026-12-12T0300Z-v18.8.0";
    fs::create_dir_all(backup_dir.join(empty_ch))?;
    let mut t = Terminal::default();
    assert!(
        !copy_backup(
            &local_env,
            &runner,
            &install_dir,
            &backup_dir,
            dump_name,
            0,
            Some("bad-ch"),
            &mut t.console()
        )
        .await
    );
    assert!(t.said().contains("is not a ClickHouse folder"));
    assert!(t
        .said()
        .contains("BACKUP_OFFSITE_PASSPHRASE, the passphrase it is encrypted with, is empty"));

    let local_env_pw = env_from(&[
        (
            "BACKUP_OFFSITE_DESTINATION",
            &local_dest.display().to_string(),
        ),
        ("BACKUP_OFFSITE_INCLUDE_CONFIG", "true"),
        ("BACKUP_OFFSITE_PASSPHRASE", "pw123"),
    ]);
    let mut t = Terminal::default();
    // config.env not present yet + empty ClickHouse folder
    assert!(
        !copy_backup(
            &local_env_pw,
            &runner,
            &install_dir,
            &backup_dir,
            dump_name,
            0,
            Some(empty_ch),
            &mut t.console()
        )
        .await
    );
    assert!(t.said().contains("holds no file"));
    assert!(t.said().contains("there is no config.env"));

    // Create config.env and succeed + prune old local files & ClickHouse folder
    fs::write(install_dir.join("config.env"), "HOST=local.example.com\n")?;
    let mut t = Terminal::default();
    assert!(
        copy_backup(
            &local_env_pw,
            &runner,
            &install_dir,
            &backup_dir,
            dump_name,
            7,
            Some(ch_name),
            &mut t.console()
        )
        .await
    );
    assert!(!local_dest
        .join("db-2026-12-01T0200Z-v18.7.0.backup")
        .exists());
    assert!(!local_dest
        .join("clickhouse-2026-12-01T0200Z-v18.7.0")
        .exists());
    assert_eq!(
        test_destination(&local_env_pw, &runner, &install_dir, now, &mut t.console()).await,
        0
    );

    // SFTP comprehensive branches via FakeRunner
    let home_str = home.display().to_string();
    let sftp_env = env_from(&[
        (
            "BACKUP_OFFSITE_DESTINATION",
            "sftp://backup@nas.example.com/~/ou",
        ),
        ("HOME", &home_str),
        ("IMAGE_REGISTRY", "registry.internal"),
        ("BACKUP_OFFSITE_INCLUDE_CONFIG", "true"),
        ("BACKUP_OFFSITE_PASSPHRASE", "secret-pw"),
    ]);
    assert!(redact_secrets("err secret-pw here", &sftp_env).contains("[hidden]"));

    // 1. copyto fails
    let r_fail_copy = FakeRunner::new(&[(
        "docker run",
        Finished {
            stderr: "ssh refused secret-pw".to_string(),
            ..Finished::exited(1, "")
        },
    )]);
    let mut t = Terminal::default();
    assert!(
        !copy_backup(
            &sftp_env,
            &r_fail_copy,
            &install_dir,
            &backup_dir,
            dump_name,
            7,
            None,
            &mut t.console()
        )
        .await
    );
    assert!(t.warned().contains("[hidden]"));

    // Helper runner matching specific rclone subcommands inside `docker run ...`
    struct SubcmdRunner(Vec<(String, Finished)>);
    impl ou_ops::runner::Runner for SubcmdRunner {
        fn run(&self, command: &ou_ops::runner::Command) -> Finished {
            let shown = command.shown();
            self.0
                .iter()
                .find(|(needle, _)| shown.contains(needle.as_str()))
                .map_or_else(|| Finished::exited(0, ""), |(_, f)| f.clone())
        }
    }

    // 2. lsf fails, wrong size, missing file
    for (lsf_res, expected) in [
        (
            Finished {
                stderr: "lsf err".to_string(),
                ..Finished::exited(1, "")
            },
            "rclone could not list",
        ),
        (
            Finished::exited(0, &format!("{dump_name};999\n")),
            "is 999 bytes",
        ),
        (Finished::exited(0, "other.backup;10\n"), "is not there"),
    ] {
        let r = SubcmdRunner(vec![
            (" copyto ".to_string(), Finished::exited(0, "")),
            (" lsf ".to_string(), lsf_res),
        ]);
        let mut t = Terminal::default();
        assert!(
            !copy_backup(
                &sftp_env,
                &r,
                &install_dir,
                &backup_dir,
                dump_name,
                7,
                None,
                &mut t.console()
            )
            .await
        );
        assert!(t.said().contains(expected), "{}", t.said());
    }

    // 3. Full SFTP success + ClickHouse + rcat fail + deletefile fail + prune_clickhouse_sftp (success + fail)
    let dump_len = fs::metadata(backup_dir.join(dump_name))?.len();
    let r_full = SubcmdRunner(vec![
        (" copyto ".to_string(), Finished::exited(0, "")),
        (
            " --dirs-only ".to_string(),
            Finished::exited(
                0,
                "clickhouse-2026-12-01T0200Z-v18.7.0/\nclickhouse-2026-12-02T0200Z-v18.7.0/\nclickhouse-2026-12-12T0200Z-v18.8.0/\nnot-a-ch/\n",
            ),
        ),
        (
            " -R --files-only --format=ps ".to_string(),
            Finished::exited(0, "a.tsv;5\n"),
        ),
        (
            " --files-only --format=ps ".to_string(),
            Finished::exited(
                0,
                &format!(
                    "{dump_name};{dump_len}\ndb-2026-12-01T0200Z-v18.7.0.backup;10\ndb-2026-12-02T0200Z-v18.7.0.backup;10\n"
                ),
            ),
        ),
        (
            " rcat ".to_string(),
            Finished {
                stderr: "rcat failed".to_string(),
                ..Finished::exited(1, "")
            },
        ),
        (
            "db-2026-12-02T0200Z-v18.7.0.backup".to_string(),
            Finished::exited(1, ""),
        ),
        (
            "clickhouse-2026-12-02T0200Z-v18.7.0".to_string(),
            Finished {
                stderr: "purge err".to_string(),
                ..Finished::exited(1, "")
            },
        ),
    ]);
    let mut t = Terminal::default();
    assert!(
        !copy_backup(
            &sftp_env,
            &r_full,
            &install_dir,
            &backup_dir,
            dump_name,
            7,
            Some(ch_name),
            &mut t.console()
        )
        .await
    );
    assert!(t
        .said()
        .contains("Deleted sftp://backup@nas.example.com/~/ou/db-2026-12-01"));
    assert!(t
        .said()
        .contains("Could not delete sftp://backup@nas.example.com/~/ou/db-2026-12-02"));
    assert!(t
        .said()
        .contains("Deleted sftp://backup@nas.example.com/~/ou/clickhouse-2026-12-01"));
    assert!(t
        .said()
        .contains("Could not delete sftp://backup@nas.example.com/~/ou/clickhouse-2026-12-02"));

    // 4. SFTP ClickHouse failures: bad name, empty dir, copy fail + forget purge ok, lsf fail + forget purge fail, size mismatch, missing file, prune dirs-only list fail
    let r_ch_bad = SubcmdRunner(vec![
        (
            " --files-only --format=ps ".to_string(),
            Finished::exited(0, &format!("{dump_name};{dump_len}\n")),
        ),
        (
            " --dirs-only ".to_string(),
            Finished {
                stderr: "dirs err".to_string(),
                ..Finished::exited(1, "")
            },
        ),
    ]);
    let mut t = Terminal::default();
    assert!(
        !copy_backup(
            &sftp_env,
            &r_ch_bad,
            &install_dir,
            &backup_dir,
            dump_name,
            7,
            Some("bad"),
            &mut t.console()
        )
        .await
    );
    assert!(
        !copy_backup(
            &sftp_env,
            &r_ch_bad,
            &install_dir,
            &backup_dir,
            dump_name,
            7,
            Some(empty_ch),
            &mut t.console()
        )
        .await
    );
    assert!(
        copy_backup(
            &sftp_env,
            &r_ch_bad,
            &install_dir,
            &backup_dir,
            dump_name,
            7,
            None,
            &mut t.console()
        )
        .await
    );
    assert!(t.said().contains("Could not list the folders"));

    for (ch_copy, ch_lsf, ch_purge, expected) in [
        (
            Finished {
                stderr: "copy err".to_string(),
                ..Finished::exited(1, "")
            },
            Finished::exited(0, "a.tsv\n"),
            Finished::exited(0, ""),
            "Deleted what was copied of it there",
        ),
        (
            Finished::exited(0, ""),
            Finished {
                stderr: "lsf err".to_string(),
                ..Finished::exited(1, "")
            },
            Finished {
                stderr: "purge fail".to_string(),
                ..Finished::exited(1, "")
            },
            "rclone could not list",
        ),
        (
            Finished::exited(0, ""),
            Finished::exited(0, "a.tsv;99\n"),
            Finished {
                stderr: "purge fail".to_string(),
                ..Finished::exited(1, "")
            },
            "is 99 bytes",
        ),
        (
            Finished::exited(0, ""),
            Finished::exited(0, "other.tsv;5\n"),
            Finished::exited(0, ""),
            "is not there",
        ),
    ] {
        let r = SubcmdRunner(vec![
            (" copyto ".to_string(), Finished::exited(0, "")),
            (" copy ".to_string(), ch_copy),
            (" -R --files-only --format=ps ".to_string(), ch_lsf),
            (
                " -R --files-only ".to_string(),
                Finished::exited(0, "a.tsv\n"),
            ),
            (
                " --files-only --format=ps ".to_string(),
                Finished::exited(0, &format!("{dump_name};{dump_len}\n")),
            ),
            (" purge ".to_string(), ch_purge),
        ]);
        let mut t = Terminal::default();
        assert!(
            !copy_backup(
                &sftp_env,
                &r,
                &install_dir,
                &backup_dir,
                dump_name,
                0,
                Some(ch_name),
                &mut t.console()
            )
            .await
        );
        assert!(t.said().contains(expected), "{}", t.said());
    }

    // 5. test_destination for SFTP: spawn error -> exit 2, write/read/delete stderr & success -> exit 0
    let r_spawn_err = FakeRunner::new(&[("docker run", Finished::not_run("no docker"))]);
    let mut t = Terminal::default();
    assert_eq!(
        test_destination(&sftp_env, &r_spawn_err, &install_dir, now, &mut t.console()).await,
        2
    );

    let probe_body = "OneUptime wrote this file to check that npm run backup can copy backups here. It is deleted right away; if it is still here, delete it.\n";
    let r_sftp_test = SubcmdRunner(vec![
        (
            " rcat ".to_string(),
            Finished {
                stderr: "warn1".to_string(),
                ..Finished::exited(0, "")
            },
        ),
        (
            " cat ".to_string(),
            Finished {
                stderr: "warn2".to_string(),
                ..Finished::exited(0, probe_body)
            },
        ),
        (
            " deletefile ".to_string(),
            Finished {
                stderr: "warn3".to_string(),
                ..Finished::exited(0, "")
            },
        ),
    ]);
    let mut t = Terminal::default();
    assert_eq!(
        test_destination(&sftp_env, &r_sftp_test, &install_dir, now, &mut t.console()).await,
        0
    );
    Ok(())
}
