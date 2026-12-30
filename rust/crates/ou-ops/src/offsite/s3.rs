//! Offsite backup multipart upload, verification, and pruning for S3 destinations.

use std::time::Duration;

use object_store::aws::AmazonS3;
use object_store::{ClientOptions, RetryConfig};

use super::s3_streaming::{
    s3_part_size_for_limit, upload_file_to_s3_streaming, StreamingUploadOptions,
    S3_CONNECT_TIMEOUT, S3_MAX_PARTS,
};
use super::*;

// ============================================================================
// S3 backend (object_store::aws::AmazonS3)
// ============================================================================

fn build_amazon_s3(dest: &OffsiteDestination) -> Result<(Arc<AmazonS3>, String), String> {
    let OffsiteDestination::S3 {
        bucket,
        prefix,
        region,
        endpoint,
        access_key_id,
        secret_access_key,
    } = dest
    else {
        return Err("Destination is not S3.".to_string());
    };
    // Avoid object_store's 30s whole-request timeout ceiling (unless the operator explicitly set
    // AWS_TIMEOUT) so large backups over slower links are never aborted mid-transfer (#21810).
    let mut client_options = ClientOptions::new()
        .with_connect_timeout(S3_CONNECT_TIMEOUT)
        .with_pool_idle_timeout(Duration::from_secs(90))
        .with_http2_keep_alive_interval(Duration::from_secs(30))
        .with_http2_keep_alive_timeout(Duration::from_secs(30))
        .with_http2_keep_alive_while_idle();
    if std::env::var_os("AWS_TIMEOUT").is_none() {
        client_options = client_options.with_timeout_disabled();
    }
    // `object_store` 0.14 routes single-object `delete` through `DeleteObjects` (`POST /?delete`)
    // unless disabled, which some S3-compatible providers do not implement.
    let mut builder = AmazonS3Builder::from_env()
        .with_client_options(client_options)
        .with_retry(RetryConfig {
            retry_timeout: Duration::from_secs(30 * 60),
            ..RetryConfig::default()
        })
        .with_bucket_name(bucket)
        .with_region(region)
        .with_disable_bulk_delete(true);
    if let Some(ep) = endpoint {
        builder = builder
            .with_endpoint(ep)
            .with_virtual_hosted_style_request(false);
        if ep.starts_with("http://") {
            builder = builder.with_allow_http(true);
        }
    }
    if let (Some(key), Some(secret)) = (access_key_id, secret_access_key) {
        builder = builder
            .with_access_key_id(key)
            .with_secret_access_key(secret);
    }
    let store = builder
        .build()
        .map_err(|err| format!("Could not initialize S3 client: {err}"))?;
    Ok((Arc::new(store), prefix.clone()))
}

pub(super) fn build_s3_store(
    dest: &OffsiteDestination,
) -> Result<(Arc<dyn ObjectStore>, String), String> {
    let (s3, prefix) = build_amazon_s3(dest)?;
    let store: Arc<dyn ObjectStore> = s3;
    Ok((store, prefix))
}

pub(super) fn s3_object_path(prefix: &str, name: &str) -> Result<ObjectPath, String> {
    let joined = if prefix.is_empty() {
        name.trim_start_matches('/').to_string()
    } else {
        format!(
            "{}/{}",
            prefix.trim_matches('/'),
            name.trim_start_matches('/')
        )
    };
    ObjectPath::parse(&joined).map_err(|err| format!("Invalid S3 key {joined}: {err}"))
}

/// Streams `src` to `store` at `obj_path`, switching to S3 multipart upload when
/// the file exceeds `chunk_size` and dynamically growing the part size so the upload
/// never exceeds `max_parts` (10,000 on S3, `#21810`).
pub async fn upload_file_to_s3_with_limits(
    store: &Arc<dyn ObjectStore>,
    obj_path: &ObjectPath,
    src: &Path,
    chunk_size: usize,
    max_parts: u64,
) -> Result<u64, String> {
    let mut file = tokio::fs::File::open(src)
        .await
        .map_err(|err| format!("could not read {} ({err})", src.display()))?;
    let expected_size = file
        .metadata()
        .await
        .map_err(|err| format!("could not stat {} ({err})", src.display()))?
        .len();
    let part_size = s3_part_size_for_limit(expected_size, chunk_size.max(1), max_parts.max(1));

    if expected_size <= part_size as u64 {
        let mut buf = Vec::with_capacity(expected_size as usize);
        file.read_to_end(&mut buf)
            .await
            .map_err(|err| format!("could not read {} ({err})", src.display()))?;
        let written = buf.len() as u64;
        store
            .put(obj_path, Bytes::from(buf).into())
            .await
            .map_err(|err| err.to_string())?;
        return Ok(written);
    }

    let mut upload = store
        .put_multipart(obj_path)
        .await
        .map_err(|err| err.to_string())?;
    let mut total = 0u64;
    let mut read_buf = vec![0u8; 64 * 1024];
    let mut part_buf = Vec::with_capacity(part_size);

    loop {
        match file.read(&mut read_buf).await {
            Ok(0) => break,
            Ok(n) => {
                total = total.saturating_add(n as u64);
                let mut offset = 0usize;
                while offset < n {
                    let space = part_size.saturating_sub(part_buf.len());
                    let take = space.min(n - offset);
                    part_buf.extend_from_slice(&read_buf[offset..offset + take]);
                    offset += take;
                    if part_buf.len() >= part_size {
                        let chunk = std::mem::replace(&mut part_buf, Vec::with_capacity(part_size));
                        if let Err(err) = upload.put_part(Bytes::from(chunk).into()).await {
                            let _ = upload.abort().await;
                            return Err(err.to_string());
                        }
                    }
                }
            }
            Err(err) => {
                let _ = upload.abort().await;
                return Err(format!("could not read {} ({err})", src.display()));
            }
        }
    }

    if !part_buf.is_empty() {
        if let Err(err) = upload.put_part(Bytes::from(part_buf).into()).await {
            let _ = upload.abort().await;
            return Err(err.to_string());
        }
    }

    if let Err(err) = upload.complete().await {
        let _ = upload.abort().await;
        return Err(err.to_string());
    }
    Ok(total)
}

/// Streams `src` to `store` at `obj_path`, switching to S3 multipart upload when
/// the file exceeds `chunk_size` and dynamically growing the part size so the upload
/// never exceeds `S3_MAX_PARTS` (10,000 parts).
pub async fn upload_file_to_s3_with_chunk_size(
    store: &Arc<dyn ObjectStore>,
    obj_path: &ObjectPath,
    src: &Path,
    chunk_size: usize,
) -> Result<u64, String> {
    upload_file_to_s3_with_limits(store, obj_path, src, chunk_size, S3_MAX_PARTS).await
}

pub(super) async fn copy_to_s3(job: &OffsiteCopyJob<'_>, console: &mut Console<'_>) -> bool {
    let OffsiteCopyJob {
        env,
        install_folder,
        backup_folder,
        dest,
        dump_name,
        keep_days,
        ch_folder_name,
    } = *job;
    let shown = dest.shown();
    let (s3, prefix) = match build_amazon_s3(dest) {
        Ok(built) => built,
        Err(error) => {
            console.warn(&redact_secrets(&error, env));
            console.say(&format!(
                "Copying the backup off this server failed. The backup is still in {}.",
                backup_folder.display()
            ));
            return false;
        }
    };
    let store: Arc<dyn ObjectStore> = s3.clone();
    console.say(&format!(
        "Copying {dump_name} off this server, to {shown}...."
    ));
    let src_dump = backup_folder.join(dump_name);
    let obj_path = match s3_object_path(&prefix, dump_name) {
        Ok(path) => path,
        Err(error) => {
            console.say(&error);
            return false;
        }
    };
    let expected_size = match upload_file_to_s3_streaming(
        &s3,
        dest,
        &obj_path,
        &src_dump,
        StreamingUploadOptions::default(),
    )
    .await
    {
        Ok(size) => size,
        Err(error) => {
            console.warn(&redact_secrets(&error, env));
            console.say(&format!(
                    "Copying the backup off this server failed: could not write it to {shown} (what it said is above). The backup is still in {}.",
                    backup_folder.display()
                ));
            return false;
        }
    };
    match store.head(&obj_path).await {
        Ok(meta) if meta.size == expected_size => {}
        Ok(meta) => {
            console.say(&format!(
                "Copying the backup off this server failed: {} is {} bytes, and the backup {expected_size}. The backup is still in {}.",
                dest.shown_of(dump_name),
                meta.size,
                backup_folder.display()
            ));
            return false;
        }
        Err(error) => {
            console.warn(&redact_secrets(&error.to_string(), env));
            console.say(&format!(
                "Copying the backup off this server failed: could not verify {} (what it said is above). The backup is still in {}.",
                dest.shown_of(dump_name),
                backup_folder.display()
            ));
            return false;
        }
    }
    console.say(&format!(
        "Copied off this server: {}, {}, the backup's size.",
        dest.shown_of(dump_name),
        human_size(expected_size)
    ));

    let mut ok = true;
    let mut clickhouse_copied = true;
    if let Some(ch_name) = ch_folder_name {
        if !copy_clickhouse_s3(
            env,
            &s3,
            &store,
            &prefix,
            backup_folder,
            dest,
            ch_name,
            console,
        )
        .await
        {
            ok = false;
            clickhouse_copied = false;
        }
    }

    if includes_config(env) {
        if let Some((enc_name, ciphertext)) =
            prepare_encrypted_config(env, install_folder, dump_name, console)
        {
            match s3_object_path(&prefix, &enc_name) {
                Ok(cfg_path) => {
                    if let Err(error) = store.put(&cfg_path, Bytes::from(ciphertext).into()).await {
                        console.warn(&redact_secrets(&error.to_string(), env));
                        console.say(&format!(
                            "config.env was not copied off this server: it could not be written to {shown} (what was said is above)."
                        ));
                        ok = false;
                    } else {
                        console.say(&format!(
                            "Copied config.env off this server, encrypted with BACKUP_OFFSITE_PASSPHRASE: {}. To read it: {DECRYPT_COMMAND} -in {enc_name} -out config.env",
                            dest.shown_of(&enc_name)
                        ));
                    }
                }
                Err(error) => {
                    console.say(&error);
                    ok = false;
                }
            }
        } else {
            ok = false;
        }
    }

    if clickhouse_copied && keep_days > 0 {
        prune_s3(env, &store, &prefix, dest, dump_name, keep_days, console).await;
    }
    ok
}

#[allow(clippy::too_many_arguments)]
async fn copy_clickhouse_s3(
    env: &Environment,
    s3: &AmazonS3,
    store: &Arc<dyn ObjectStore>,
    prefix: &str,
    backup_folder: &Path,
    dest: &OffsiteDestination,
    ch_name: &str,
    console: &mut Console<'_>,
) -> bool {
    let src_dir = backup_folder.join(ch_name);
    if clickhouse_folder_made_at(ch_name).is_none() || !src_dir.is_dir() {
        console.say(&format!(
            "ClickHouse's part of the backup was not copied off this server: {} is not a ClickHouse folder backup.sh made.",
            src_dir.display()
        ));
        return false;
    }
    let files = match collect_relative_files(&src_dir) {
        Ok(files) if !files.is_empty() => files,
        _ => {
            console.say(&format!(
                "ClickHouse's part of the backup was not copied off this server: {} holds no file.",
                src_dir.display()
            ));
            return false;
        }
    };
    console.say(&format!(
        "Copying {ch_name}, ClickHouse's part of the backup, off this server, to {}....",
        dest.shown()
    ));
    let mut uploaded: Vec<ObjectPath> = Vec::new();
    let mut total = 0u64;
    let mut failure: Option<String> = None;
    for (rel, src_file, expected_size) in &files {
        let key_rel = format!("{ch_name}/{rel}");
        let obj_path = match s3_object_path(prefix, &key_rel) {
            Ok(path) => path,
            Err(err) => {
                failure = Some(err);
                break;
            }
        };
        if let Err(err) = upload_file_to_s3_streaming(
            s3,
            dest,
            &obj_path,
            src_file,
            StreamingUploadOptions::default(),
        )
        .await
        {
            failure = Some(redact_secrets(&err, env));
            break;
        }
        uploaded.push(obj_path.clone());
        match store.head(&obj_path).await {
            Ok(meta) if meta.size == *expected_size => {
                total = total.saturating_add(*expected_size);
            }
            Ok(meta) => {
                failure = Some(format!(
                    "{} is {} bytes, and the file here {expected_size}",
                    dest.shown_of(&key_rel),
                    meta.size
                ));
                break;
            }
            Err(err) => {
                failure = Some(redact_secrets(&err.to_string(), env));
                break;
            }
        }
    }
    if let Some(reason) = failure {
        let mut delete_failures = 0usize;
        for path in uploaded {
            if let Err(err) = store.delete(&path).await {
                delete_failures += 1;
                console.say(&format!(
                    "Could not delete partial off-site object {path}: {}.",
                    redact_secrets(&err.to_string(), env)
                ));
            }
        }
        console.say(&format!(
            "Copying ClickHouse's part of the backup off this server failed: {reason}."
        ));
        if delete_failures == 0 {
            console.say(&format!(
                "Deleted what was copied of it there, so that it does not pass for a whole one. It is still in {}.",
                src_dir.display()
            ));
        } else {
            console.say(&format!(
                "Warning: {delete_failures} partial object(s) could not be deleted off-site; clean up the partial ClickHouse backup directory manually. The local backup is still in {}.",
                src_dir.display()
            ));
        }
        return false;
    }
    console.say(&format!(
        "Copied off this server: {}, {} files, {}, each its size here.",
        dest.shown_of(ch_name),
        files.len(),
        human_size(total)
    ));
    true
}

async fn prune_s3(
    env: &Environment,
    store: &Arc<dyn ObjectStore>,
    prefix: &str,
    dest: &OffsiteDestination,
    kept_dump: &str,
    days: i64,
    console: &mut Console<'_>,
) {
    let Some(kept_stamp) = file_made_at(kept_dump) else {
        return;
    };
    let cutoff = day_of(&kept_stamp) - days;
    let kept_ch = clickhouse_folder(kept_dump);
    let kept_cfg = encrypted_config_name(kept_dump);
    let normalized_prefix = prefix.trim_matches('/');
    let list_prefix = if normalized_prefix.is_empty() {
        None
    } else {
        match ObjectPath::parse(normalized_prefix) {
            Ok(parsed) => Some(parsed),
            Err(error) => {
                console.warn(&format!(
                    "Skipped pruning off-site backups: invalid S3 prefix ({error})."
                ));
                return;
            }
        }
    };
    let objects = match store
        .list(list_prefix.as_ref())
        .try_collect::<Vec<_>>()
        .await
    {
        Ok(items) => items,
        Err(error) => {
            console.warn(&redact_secrets(&error.to_string(), env));
            return;
        }
    };
    let strip_prefix = if normalized_prefix.is_empty() {
        String::new()
    } else {
        format!("{normalized_prefix}/")
    };
    for meta in objects {
        let full = meta.location.as_ref();
        let rel = if strip_prefix.is_empty() {
            full
        } else {
            let Some(stripped) = full.strip_prefix(&strip_prefix) else {
                continue;
            };
            stripped
        };
        if let Some((folder, _rest)) = rel.split_once('/') {
            if folder == kept_ch {
                continue;
            }
            if let Some(made_at) = clickhouse_folder_made_at(folder) {
                if day_of(&made_at) <= cutoff && store.delete(&meta.location).await.is_ok() {
                    console.say(&format!(
                        "Deleted {}, a backup's ClickHouse part: from more than BACKUP_KEEP_DAYS ({days}) days before this backup.",
                        dest.shown_of(rel)
                    ));
                }
            }
            continue;
        }
        if rel == kept_dump || rel == kept_cfg {
            continue;
        }
        if let Some(made_at) = file_made_at(rel) {
            if day_of(&made_at) <= cutoff {
                if store.delete(&meta.location).await.is_ok() {
                    console.say(&format!(
                        "Deleted {}: from more than BACKUP_KEEP_DAYS ({days}) days before this backup.",
                        dest.shown_of(rel)
                    ));
                } else {
                    console.say(&format!(
                        "Could not delete {}, from more than BACKUP_KEEP_DAYS ({days}) days before this backup.",
                        dest.shown_of(rel)
                    ));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Settings;
    use object_store::memory::InMemory;
    use std::collections::HashMap;

    #[tokio::test]
    async fn prune_s3_does_not_delete_bucket_root_objects_on_invalid_or_double_slash_prefix(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let store: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
        let root_old = ObjectPath::parse("oneuptime-2025-01-01-000000.dump")?;
        store
            .put(&root_old, Bytes::from_static(b"old").into())
            .await?;

        let env = Environment::new(Settings::default(), HashMap::new());
        let dest = OffsiteDestination::S3 {
            bucket: "b".to_string(),
            prefix: "//backups".to_string(),
            region: "us-east-1".to_string(),
            endpoint: None,
            access_key_id: None,
            secret_access_key: None,
        };
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let mut input = std::io::empty();
        let mut console = Console::new(&mut out, &mut err, &mut input);

        // Leading double slash normalizes cleanly to "backups" and must never touch bucket root.
        prune_s3(
            &env,
            &store,
            "//backups",
            &dest,
            "oneuptime-2026-12-27-000000.dump",
            7,
            &mut console,
        )
        .await;
        assert!(store.head(&root_old).await.is_ok());

        // An unparseable prefix (e.g. containing "..") must skip pruning rather than list root.
        prune_s3(
            &env,
            &store,
            "../invalid",
            &dest,
            "oneuptime-2026-12-27-000000.dump",
            7,
            &mut console,
        )
        .await;
        assert!(store.head(&root_old).await.is_ok());
        Ok(())
    }

    /// Regression for #21810: part size stays at 8 MiB up to ~78 GiB and scales up in whole MiB
    /// beyond that so no file ever needs more than 10,000 parts.
    #[test]
    fn s3_part_size_scales_for_files_above_78_gib() {
        const MIB: u64 = 1024 * 1024;
        const GIB: u64 = 1024 * MIB;
        assert_eq!(
            s3_part_size(78 * GIB, S3_MULTIPART_CHUNK_SIZE),
            S3_MULTIPART_CHUNK_SIZE
        );
        let for_79_gib = s3_part_size(79 * GIB, S3_MULTIPART_CHUNK_SIZE);
        assert!(for_79_gib > S3_MULTIPART_CHUNK_SIZE, "got {for_79_gib}");
        assert_eq!(for_79_gib % (MIB as usize), 0);
        assert!((79 * GIB).div_ceil(for_79_gib as u64) <= S3_MAX_PARTS);

        let for_500_gib = s3_part_size(500 * GIB, S3_MULTIPART_CHUNK_SIZE);
        assert!((500 * GIB).div_ceil(for_500_gib as u64) <= S3_MAX_PARTS);
        assert_eq!(for_500_gib % (MIB as usize), 0);
    }

    /// Regression for #21810: `upload_file_to_s3_with_limits` and `upload_file_to_s3_streaming`
    /// grow the part size dynamically so uploading a file larger than `chunk_size * max_parts`
    /// stays within `max_parts` and transfers every byte intact.
    #[tokio::test]
    async fn upload_file_to_s3_with_limits_stays_within_max_parts(
    ) -> Result<(), Box<dyn std::error::Error>> {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        use tokio::net::TcpListener;

        let dir = tempfile::tempdir()?;
        let file = dir.path().join("big.bin");
        let payload: Vec<u8> = (0u8..=255).cycle().take(20_000).collect();
        fs::write(&file, &payload)?;

        // 1. ObjectStore fallback path preserves every byte when part size scales dynamically.
        let store: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
        let path = ObjectPath::parse("backups/big.bin")?;
        let written = upload_file_to_s3_with_limits(&store, &path, &file, 1024, 5).await?;
        assert_eq!(written, 20_000);
        let stored = store.get(&path).await?.bytes().await?;
        assert_eq!(stored.as_ref(), payload.as_slice());

        // 2. Streaming S3 multipart path actually sends <= max_parts PUT part requests and
        // delivers all 20,000 bytes cleanly (fixed 1024-byte chunks would need 20 parts > 5).
        let put_parts = Arc::new(AtomicUsize::new(0));
        let received = Arc::new(tokio::sync::Mutex::new(Vec::<u8>::new()));
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let parts_counter = Arc::clone(&put_parts);
        let received_buf = Arc::clone(&received);
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let mut hdr = Vec::new();
                let mut one = [0u8; 1];
                while !hdr.ends_with(b"\r\n\r\n") {
                    if sock.read_exact(&mut one).await.is_err() {
                        return;
                    }
                    hdr.push(one[0]);
                }
                let hdr_text = String::from_utf8_lossy(&hdr).into_owned();
                let content_len: usize = hdr_text
                    .lines()
                    .find_map(|line| {
                        let (k, v) = line.split_once(':')?;
                        k.eq_ignore_ascii_case("content-length")
                            .then(|| v.trim().parse::<usize>().ok())
                            .flatten()
                    })
                    .unwrap_or(0);
                let mut body = vec![0u8; content_len];
                if content_len > 0 && sock.read_exact(&mut body).await.is_err() {
                    return;
                }
                let first_line = hdr_text.lines().next().unwrap_or("");
                let resp = if first_line.starts_with("POST ") && first_line.contains("?uploads") {
                    let xml = "<InitiateMultipartUploadResult><UploadId>up-scale</UploadId></InitiateMultipartUploadResult>";
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{xml}",
                        xml.len()
                    )
                } else if first_line.starts_with("PUT ") {
                    let idx = parts_counter.fetch_add(1, Ordering::SeqCst) + 1;
                    received_buf.lock().await.extend_from_slice(&body);
                    format!(
                        "HTTP/1.1 200 OK\r\nETag: \"etag-{idx}\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    )
                } else {
                    let xml = "<CompleteMultipartUploadResult/>";
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{xml}",
                        xml.len()
                    )
                };
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });

        let dest = OffsiteDestination::S3 {
            bucket: "b".to_string(),
            prefix: "backups".to_string(),
            region: "us-east-1".to_string(),
            endpoint: Some(format!("http://{addr}")),
            access_key_id: Some("AKIA".to_string()),
            secret_access_key: Some("SECRET".to_string()),
        };
        let (s3, _) = build_amazon_s3(&dest)?;
        let opts = StreamingUploadOptions {
            min_part_size: 1024,
            max_parts: 5,
            connect_timeout: Duration::from_secs(2),
            idle_timeout: Duration::from_secs(5),
            retry_delays: [Duration::from_millis(10); 3],
            chunk_delay: Duration::ZERO,
        };
        let streamed = upload_file_to_s3_streaming(&s3, &dest, &path, &file, opts).await?;
        server.abort();
        assert_eq!(streamed, 20_000);
        let used = put_parts.load(Ordering::SeqCst);
        assert!(used > 1 && used <= 5, "expected 2..=5 parts, got {used}");
        assert_eq!(received.lock().await.as_slice(), payload.as_slice());
        Ok(())
    }

    /// Regression for #21810: a slow S3 upload where bytes keep moving succeeds even when total
    /// transfer time exceeds `idle_timeout`, while a stalled S3 server that stops answering fails
    /// cleanly after `idle_timeout` instead of hanging forever.
    #[tokio::test]
    async fn streaming_s3_upload_tolerates_slow_moving_link_and_aborts_on_stall(
    ) -> Result<(), Box<dyn std::error::Error>> {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        use tokio::net::TcpListener;

        // 1. Slow-moving server: reads body in tiny chunks with pauses well below idle_timeout,
        // so total upload time (~450ms) exceeds idle_timeout (250ms) while bytes keep moving.
        let slow_listener = TcpListener::bind("127.0.0.1:0").await?;
        let slow_addr = slow_listener.local_addr()?;
        let slow_server = tokio::spawn(async move {
            for _ in 0..4 {
                let Ok((mut sock, _)) = slow_listener.accept().await else {
                    break;
                };
                let mut hdr = Vec::new();
                let mut one = [0u8; 1];
                while !hdr.ends_with(b"\r\n\r\n") {
                    if sock.read_exact(&mut one).await.is_err() {
                        return;
                    }
                    hdr.push(one[0]);
                }
                let hdr_text = String::from_utf8_lossy(&hdr).into_owned();
                let content_len: usize = hdr_text
                    .lines()
                    .find_map(|line| {
                        let (k, v) = line.split_once(':')?;
                        k.eq_ignore_ascii_case("content-length")
                            .then(|| v.trim().parse::<usize>().ok())
                            .flatten()
                    })
                    .unwrap_or(0);
                let mut remaining = content_len;
                let mut buf = [0u8; 16 * 1024];
                while remaining > 0 {
                    let want = remaining.min(buf.len());
                    let Ok(n) = sock.read(&mut buf[..want]).await else {
                        return;
                    };
                    if n == 0 {
                        break;
                    }
                    remaining -= n;
                }
                let first_line = hdr_text.lines().next().unwrap_or("");
                let resp = if first_line.starts_with("POST ") && first_line.contains("?uploads") {
                    let body = "<InitiateMultipartUploadResult><UploadId>up-1</UploadId></InitiateMultipartUploadResult>";
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                } else if first_line.starts_with("PUT ") {
                    "HTTP/1.1 200 OK\r\nETag: \"etag-1\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string()
                } else {
                    let body = "<CompleteMultipartUploadResult/>";
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                };
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });

        let dir = tempfile::tempdir()?;
        let slow_file = dir.path().join("slow.bin");
        // 320 KiB uploaded in 16 KiB steps @ 35ms/step (~700ms total > 250ms idle timeout).
        let payload = vec![b'x'; 320 * 1024];
        fs::write(&slow_file, &payload)?;
        let slow_dest = OffsiteDestination::S3 {
            bucket: "b".to_string(),
            prefix: "p".to_string(),
            region: "us-east-1".to_string(),
            endpoint: Some(format!("http://{slow_addr}")),
            access_key_id: Some("AKIA".to_string()),
            secret_access_key: Some("SECRET".to_string()),
        };
        let (slow_s3, _) = build_amazon_s3(&slow_dest)?;
        let path = ObjectPath::parse("p/slow.bin")?;
        let opts = StreamingUploadOptions {
            min_part_size: 200 * 1024,
            max_parts: 10,
            connect_timeout: Duration::from_secs(2),
            idle_timeout: Duration::from_millis(250),
            retry_delays: [Duration::from_millis(10); 3],
            // 200 KiB part = 7 x 32 KiB chunks @ 60ms/chunk (~420ms > 250ms idle timeout).
            chunk_delay: Duration::from_millis(60),
        };
        let upload_started = std::time::Instant::now();
        let written = upload_file_to_s3_streaming(&slow_s3, &slow_dest, &path, &slow_file, opts)
            .await
            .map_err(|err| format!("slow moving upload should succeed: {err}"))?;
        assert_eq!(written, payload.len() as u64);
        assert!(
            upload_started.elapsed() >= Duration::from_millis(450),
            "expected slow upload to outlast idle_timeout, took {:?}",
            upload_started.elapsed()
        );
        slow_server.abort();

        // 2. Stalled server: accepts connection and never responds -> fails cleanly after idle_timeout.
        let stall_listener = TcpListener::bind("127.0.0.1:0").await?;
        let stall_addr = stall_listener.local_addr()?;
        let stall_server = tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((sock, _)) = stall_listener.accept().await {
                held.push(sock);
            }
        });
        let stall_dest = OffsiteDestination::S3 {
            bucket: "b".to_string(),
            prefix: "p".to_string(),
            region: "us-east-1".to_string(),
            endpoint: Some(format!("http://{stall_addr}")),
            access_key_id: Some("AKIA".to_string()),
            secret_access_key: Some("SECRET".to_string()),
        };
        let (stall_s3, _) = build_amazon_s3(&stall_dest)?;
        let small_file = dir.path().join("small.bin");
        fs::write(&small_file, b"hello")?;
        let stall_opts = StreamingUploadOptions {
            min_part_size: 1024,
            max_parts: 10,
            connect_timeout: Duration::from_secs(2),
            idle_timeout: Duration::from_millis(150),
            retry_delays: [Duration::from_millis(10); 3],
            chunk_delay: Duration::ZERO,
        };
        let started = std::time::Instant::now();
        let res =
            upload_file_to_s3_streaming(&stall_s3, &stall_dest, &path, &small_file, stall_opts)
                .await;
        assert!(res.is_err(), "stalled upload should fail cleanly");
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "stalled upload took too long: {:?}",
            started.elapsed()
        );
        stall_server.abort();
        Ok(())
    }
}
