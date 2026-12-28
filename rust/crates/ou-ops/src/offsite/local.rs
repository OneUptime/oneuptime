//! Offsite backup copy and retention pruning for local directory destinations.

use super::*;

// ============================================================================
// Local directory backend
// ============================================================================

pub(super) fn copy_to_local(
    job: &OffsiteCopyJob<'_>,
    dest_dir: &Path,
    console: &mut Console<'_>,
) -> bool {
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
    console.say(&format!(
        "Copying {dump_name} off this server, to {shown}...."
    ));
    let src_dump = backup_folder.join(dump_name);
    let src_size = match fs::metadata(&src_dump) {
        Ok(meta) => meta.len(),
        Err(error) => {
            console.say(&format!(
                "Copying the backup off this server failed: could not read {} ({error}). The backup is still in {}.",
                src_dump.display(),
                backup_folder.display()
            ));
            return false;
        }
    };
    let tmp_dump = dest_dir.join(format!("{dump_name}.partial"));
    let final_dump = dest_dir.join(dump_name);
    if let Err(error) = fs::copy(&src_dump, &tmp_dump)
        .and_then(|_| crate::files::set_private_file_mode(&tmp_dump))
        .and_then(|()| fs::rename(&tmp_dump, &final_dump))
    {
        let _ = fs::remove_file(&tmp_dump);
        console.say(&format!(
            "Copying the backup off this server failed: could not write to {shown} ({error}). The backup is still in {}.",
            backup_folder.display()
        ));
        return false;
    }
    let copied_size = fs::metadata(&final_dump).map(|m| m.len()).unwrap_or(0);
    if copied_size != src_size {
        let _ = fs::remove_file(&final_dump);
        console.say(&format!(
            "Copying the backup off this server failed: {} is {copied_size} bytes, and the backup {src_size}. The backup is still in {}.",
            dest.shown_of(dump_name),
            backup_folder.display()
        ));
        return false;
    }
    console.say(&format!(
        "Copied off this server: {}, {}, the backup's size.",
        dest.shown_of(dump_name),
        human_size(src_size)
    ));

    let mut ok = true;
    let mut clickhouse_copied = true;
    if let Some(ch_name) = ch_folder_name {
        if !copy_clickhouse_local(backup_folder, dest_dir, dest, ch_name, console) {
            ok = false;
            clickhouse_copied = false;
        }
    }

    if includes_config(env) {
        if let Some((enc_name, ciphertext)) =
            prepare_encrypted_config(env, install_folder, dump_name, console)
        {
            let tmp_cfg = dest_dir.join(format!("{enc_name}.partial"));
            let final_cfg = dest_dir.join(&enc_name);
            if crate::files::write_bytes_atomically_private(&tmp_cfg, &ciphertext)
                .and_then(|()| fs::rename(&tmp_cfg, &final_cfg))
                .is_ok()
            {
                console.say(&format!(
                    "Copied config.env off this server, encrypted with BACKUP_OFFSITE_PASSPHRASE: {}. To read it: {DECRYPT_COMMAND} -in {enc_name} -out config.env",
                    dest.shown_of(&enc_name)
                ));
            } else {
                let _ = fs::remove_file(&tmp_cfg);
                console.say(&format!(
                    "config.env was not copied off this server: it could not be written to {shown}."
                ));
                ok = false;
            }
        } else {
            ok = false;
        }
    }

    if clickhouse_copied && keep_days > 0 {
        prune_local(dest_dir, dest, dump_name, keep_days, console);
    }

    ok
}

fn copy_clickhouse_local(
    backup_folder: &Path,
    dest_dir: &Path,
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
    let dst_ch = dest_dir.join(ch_name);
    let _ = fs::remove_dir_all(&dst_ch);
    let mut total = 0u64;
    let mut failed_reason: Option<String> = None;
    for (rel, src_file, expected_size) in &files {
        let dst_file = dst_ch.join(rel);
        if let Some(parent) = dst_file.parent() {
            if let Err(err) = crate::files::create_private_dir_all(parent) {
                failed_reason = Some(err.to_string());
                break;
            }
        }
        if let Err(err) = fs::copy(src_file, &dst_file)
            .and_then(|_| crate::files::set_private_file_mode(&dst_file))
        {
            failed_reason = Some(err.to_string());
            break;
        }
        let actual = fs::metadata(&dst_file).map(|m| m.len()).unwrap_or(0);
        if actual != *expected_size {
            failed_reason = Some(format!(
                "{} is {actual} bytes, and the file here {expected_size}",
                dest.shown_of(&format!("{ch_name}/{rel}"))
            ));
            break;
        }
        total = total.saturating_add(*expected_size);
    }
    if let Some(reason) = failed_reason {
        let _ = fs::remove_dir_all(&dst_ch);
        console.say(&format!(
            "Copying ClickHouse's part of the backup off this server failed: {reason}."
        ));
        console.say(&format!(
            "Deleted what was copied of it there, so that it does not pass for a whole one. It is still in {}.",
            src_dir.display()
        ));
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

fn prune_local(
    dest_dir: &Path,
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
    for name in names_in(dest_dir) {
        let path = dest_dir.join(&name);
        if path.is_file() {
            if name == kept_dump || name == kept_cfg {
                continue;
            }
            if let Some(made_at) = file_made_at(&name) {
                if day_of(&made_at) <= cutoff {
                    if fs::remove_file(&path).is_ok() {
                        console.say(&format!(
                            "Deleted {}: from more than BACKUP_KEEP_DAYS ({days}) days before this backup.",
                            dest.shown_of(&name)
                        ));
                    } else {
                        console.say(&format!(
                            "Could not delete {}, from more than BACKUP_KEEP_DAYS ({days}) days before this backup.",
                            dest.shown_of(&name)
                        ));
                    }
                }
            }
        } else if path.is_dir() && name != kept_ch {
            if let Some(made_at) = clickhouse_folder_made_at(&name) {
                if day_of(&made_at) <= cutoff {
                    if fs::remove_dir_all(&path).is_ok() {
                        console.say(&format!(
                            "Deleted {}, a backup's ClickHouse part: from more than BACKUP_KEEP_DAYS ({days}) days before this backup.",
                            dest.shown_of(&name)
                        ));
                    } else {
                        console.say(&format!(
                            "Could not delete {}, a backup's ClickHouse part from more than BACKUP_KEEP_DAYS ({days}) days before this backup.",
                            dest.shown_of(&name)
                        ));
                    }
                }
            }
        }
    }
}
