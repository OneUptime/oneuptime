//! Offsite backup multipart upload, verification, and pruning for S3 destinations.

use super::*;

// ============================================================================
// S3 backend (object_store::aws::AmazonS3)
// ============================================================================

pub(super) fn build_s3_store(
    dest: &OffsiteDestination,
) -> Result<(Arc<dyn ObjectStore>, String), String> {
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
    let mut builder = AmazonS3Builder::from_env()
        .with_bucket_name(bucket)
        .with_region(region);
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
/// the file exceeds `chunk_size` so multi-gigabyte backups never buffer in RAM.
pub async fn upload_file_to_s3_with_chunk_size(
    store: &Arc<dyn ObjectStore>,
    obj_path: &ObjectPath,
    src: &Path,
    chunk_size: usize,
) -> Result<u64, String> {
    let part_size = chunk_size.max(1);
    let mut file = tokio::fs::File::open(src)
        .await
        .map_err(|err| format!("could not read {} ({err})", src.display()))?;
    let expected_size = file
        .metadata()
        .await
        .map_err(|err| format!("could not stat {} ({err})", src.display()))?
        .len();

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
    let (store, prefix) = match build_s3_store(dest) {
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
    let expected_size = match upload_file_to_s3_with_chunk_size(
        &store,
        &obj_path,
        &src_dump,
        S3_MULTIPART_CHUNK_SIZE,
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
        Ok(meta) if meta.size as u64 == expected_size => {}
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
        if !copy_clickhouse_s3(env, &store, &prefix, backup_folder, dest, ch_name, console).await {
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

async fn copy_clickhouse_s3(
    env: &Environment,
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
        if let Err(err) =
            upload_file_to_s3_with_chunk_size(store, &obj_path, src_file, S3_MULTIPART_CHUNK_SIZE)
                .await
        {
            failure = Some(redact_secrets(&err, env));
            break;
        }
        uploaded.push(obj_path.clone());
        match store.head(&obj_path).await {
            Ok(meta) if meta.size as u64 == *expected_size => {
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
}
