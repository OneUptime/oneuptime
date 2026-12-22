//! Offsite backup copy, verification, and pruning for SFTP destinations via rclone.

use super::*;

// ============================================================================
// SFTP / rclone backend
// ============================================================================

pub(super) fn rclone_command(
    dest: &OffsiteDestination,
    extra_docker_args: &[String],
    rclone_args: &[String],
) -> Option<Command> {
    let OffsiteDestination::Sftp {
        user,
        host,
        port,
        ssh_key,
        known_hosts,
        image_registry,
        ..
    } = dest
    else {
        return None;
    };
    let image = if image_registry.is_empty() {
        RCLONE_IMAGE.to_string()
    } else {
        format!("{}/{RCLONE_IMAGE}", image_registry.trim_end_matches('/'))
    };
    let rclone_env = [
        ("RCLONE_CONFIG_OFFSITE_TYPE", "sftp".to_string()),
        ("RCLONE_CONFIG_OFFSITE_HOST", host.clone()),
        ("RCLONE_CONFIG_OFFSITE_USER", user.clone()),
        ("RCLONE_CONFIG_OFFSITE_PORT", port.clone()),
        (
            "RCLONE_CONFIG_OFFSITE_KEY_FILE",
            "/run/offsite/key".to_string(),
        ),
        (
            "RCLONE_CONFIG_OFFSITE_KNOWN_HOSTS_FILE",
            "/run/offsite/known_hosts".to_string(),
        ),
        ("RCLONE_CONFIG_OFFSITE_SHELL_TYPE", "none".to_string()),
        (
            "RCLONE_CONFIG_OFFSITE_DISABLE_HASHCHECK",
            "true".to_string(),
        ),
    ];
    let mut args = vec![
        "run".to_string(),
        "--rm".to_string(),
        "--net=host".to_string(),
    ];
    for (name, _) in &rclone_env {
        args.push("-e".to_string());
        args.push((*name).to_string());
    }
    args.push(format!(
        "--volume={}:/run/offsite/key:ro",
        ssh_key.display()
    ));
    args.push(format!(
        "--volume={}:/run/offsite/known_hosts:ro",
        known_hosts.display()
    ));
    args.extend(extra_docker_args.iter().cloned());
    args.push(image);
    args.push("--config=/dev/null".to_string());
    args.extend(rclone_args.iter().cloned());
    let mut cmd = Command::new("docker", args);
    for (name, value) in rclone_env {
        cmd = cmd.env(name, &value);
    }
    Some(cmd)
}

pub(super) fn sftp_target_of(target: &str, name: &str) -> String {
    if target.ends_with(':') {
        format!("{target}{name}")
    } else {
        format!("{target}/{name}")
    }
}

fn lsf_size_of(listing: &str, name: &str) -> Option<u64> {
    for line in listing.lines() {
        if let Some((path, size)) = line.rsplit_once(';') {
            if path == name {
                return size.trim().parse().ok();
            }
        }
    }
    None
}

pub(super) fn copy_to_sftp(
    job: &OffsiteCopyJob<'_>,
    runner: &dyn Runner,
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
    let Some(target) = dest.rclone_sftp_target() else {
        return false;
    };
    let shown = dest.shown();
    console.say(&format!(
        "Copying {dump_name} off this server, to {shown}...."
    ));
    let Some(copy_cmd) = rclone_command(
        dest,
        &[format!("--volume={}:/backups:ro", backup_folder.display())],
        &[
            "copyto".to_string(),
            format!("/backups/{dump_name}"),
            sftp_target_of(&target, dump_name),
        ],
    ) else {
        return false;
    };
    let copied = runner.run(&copy_cmd);
    if !copied.stderr.trim().is_empty() {
        console.warn(&redact_secrets(copied.stderr.trim(), env));
    }
    if !copied.succeeded() {
        console.say(&format!(
            "Copying the backup off this server failed: rclone could not write it to {shown} (what it said is above). The backup is still in {}.",
            backup_folder.display()
        ));
        return false;
    }
    let expected_size = fs::metadata(backup_folder.join(dump_name))
        .map(|m| m.len())
        .unwrap_or(0);
    let Some(lsf_cmd) = rclone_command(
        dest,
        &[],
        &[
            "lsf".to_string(),
            "--files-only".to_string(),
            "--format=ps".to_string(),
            "--separator=;".to_string(),
            target.clone(),
        ],
    ) else {
        return false;
    };
    let listed = runner.run(&lsf_cmd);
    if !listed.stderr.trim().is_empty() {
        console.warn(&redact_secrets(listed.stderr.trim(), env));
    }
    if !listed.succeeded() {
        console.say(&format!(
            "Copying the backup off this server failed: rclone could not list {shown} to check the copy (what it said is above). The backup is still in {}.",
            backup_folder.display()
        ));
        return false;
    }
    match lsf_size_of(&listed.stdout, dump_name) {
        Some(actual) if actual == expected_size => {}
        Some(actual) => {
            console.say(&format!(
                "Copying the backup off this server failed: {} is {actual} bytes, and the backup {expected_size}. The backup is still in {}.",
                dest.shown_of(dump_name),
                backup_folder.display()
            ));
            return false;
        }
        None => {
            console.say(&format!(
                "Copying the backup off this server failed: rclone wrote it, but {} is not there. The backup is still in {}.",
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
    let mut ch_copied = true;
    if let Some(ch_name) = ch_folder_name {
        if !copy_clickhouse_sftp(env, runner, backup_folder, dest, &target, ch_name, console) {
            ok = false;
            ch_copied = false;
        }
    }

    if includes_config(env) {
        if let Some((enc_name, ciphertext)) =
            prepare_encrypted_config(env, install_folder, dump_name, console)
        {
            if let Some(cmd) = rclone_command(
                dest,
                &["-i".to_string()],
                &["rcat".to_string(), sftp_target_of(&target, &enc_name)],
            ) {
                let res = runner.run(&cmd.stdin(Input::Bytes(ciphertext)));
                if !res.succeeded() {
                    console.warn(&redact_secrets(res.stderr.trim(), env));
                    ok = false;
                } else {
                    console.say(&format!(
                        "Copied config.env off this server, encrypted with BACKUP_OFFSITE_PASSPHRASE: {}. To read it: {DECRYPT_COMMAND} -in {enc_name} -out config.env",
                        dest.shown_of(&enc_name)
                    ));
                }
            }
        } else {
            ok = false;
        }
    }

    if ch_copied && keep_days > 0 {
        if let Some(kept_stamp) = file_made_at(dump_name) {
            let cutoff = day_of(&kept_stamp) - keep_days;
            let kept_cfg = encrypted_config_name(dump_name);
            for line in listed.stdout.lines() {
                if let Some((name, _)) = line.rsplit_once(';') {
                    if name == dump_name || name == kept_cfg {
                        continue;
                    }
                    if let Some(made_at) = file_made_at(name) {
                        if day_of(&made_at) <= cutoff {
                            if let Some(del_cmd) = rclone_command(
                                dest,
                                &[],
                                &["deletefile".to_string(), sftp_target_of(&target, name)],
                            ) {
                                let res = runner.run(&del_cmd);
                                if res.succeeded() {
                                    console.say(&format!(
                                        "Deleted {}: from more than BACKUP_KEEP_DAYS ({keep_days}) days before this backup.",
                                        dest.shown_of(name)
                                    ));
                                } else {
                                    console.say(&format!(
                                        "Could not delete {}, from more than BACKUP_KEEP_DAYS ({keep_days}) days before this backup.",
                                        dest.shown_of(name)
                                    ));
                                }
                            }
                        }
                    }
                }
            }
            prune_clickhouse_sftp(env, runner, dest, &target, dump_name, keep_days, console);
        }
    }

    ok
}

fn forget_clickhouse_sftp(
    env: &Environment,
    runner: &dyn Runner,
    dest: &OffsiteDestination,
    target: &str,
    ch_name: &str,
    src_dir: &Path,
    console: &mut Console<'_>,
) {
    let ch_target = sftp_target_of(target, ch_name);
    let Some(list_cmd) = rclone_command(
        dest,
        &[],
        &[
            "lsf".to_string(),
            "-R".to_string(),
            "--files-only".to_string(),
            ch_target.clone(),
        ],
    ) else {
        return;
    };
    let listed = runner.run(&list_cmd);
    if !listed.succeeded() || listed.stdout.trim().is_empty() {
        return;
    }
    if let Some(purge_cmd) = rclone_command(dest, &[], &["purge".to_string(), ch_target]) {
        let purged = runner.run(&purge_cmd);
        if !purged.stderr.trim().is_empty() {
            console.warn(&redact_secrets(purged.stderr.trim(), env));
        }
        if purged.succeeded() {
            console.say(&format!(
                "Deleted what was copied of it there, so that it does not pass for a whole one. It is still in {}.",
                src_dir.display()
            ));
        } else {
            console.say(&format!(
                "What was copied of it is not whole: delete {} there (what rclone said is above). It is still in {}.",
                dest.shown_of(ch_name),
                src_dir.display()
            ));
        }
    }
}

fn copy_clickhouse_sftp(
    env: &Environment,
    runner: &dyn Runner,
    backup_folder: &Path,
    dest: &OffsiteDestination,
    target: &str,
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
    let shown = dest.shown();
    console.say(&format!(
        "Copying {ch_name}, ClickHouse's part of the backup, off this server, to {shown}...."
    ));
    let ch_target = sftp_target_of(target, ch_name);
    let mut failure: Option<String> = None;
    let mut total = 0u64;

    if let Some(copy_cmd) = rclone_command(
        dest,
        &[format!("--volume={}:/backups:ro", backup_folder.display())],
        &[
            "copy".to_string(),
            format!("/backups/{ch_name}"),
            ch_target.clone(),
        ],
    ) {
        let res = runner.run(&copy_cmd);
        if !res.stderr.trim().is_empty() {
            console.warn(&redact_secrets(res.stderr.trim(), env));
        }
        if !res.succeeded() {
            failure = Some(format!(
                "rclone could not write it to {shown} (what it said is above)"
            ));
        }
    } else {
        failure = Some(format!("rclone could not build command for {shown}"));
    }

    if failure.is_none() {
        if let Some(lsf_cmd) = rclone_command(
            dest,
            &[],
            &[
                "lsf".to_string(),
                "-R".to_string(),
                "--files-only".to_string(),
                "--format=ps".to_string(),
                "--separator=;".to_string(),
                ch_target,
            ],
        ) {
            let listed = runner.run(&lsf_cmd);
            if !listed.stderr.trim().is_empty() {
                console.warn(&redact_secrets(listed.stderr.trim(), env));
            }
            if !listed.succeeded() {
                failure = Some(format!(
                    "rclone could not list {} to check the copy (what it said is above)",
                    dest.shown_of(ch_name)
                ));
            } else {
                for (rel, _, expected_size) in &files {
                    match lsf_size_of(&listed.stdout, rel) {
                        Some(actual) if actual == *expected_size => {
                            total = total.saturating_add(*expected_size);
                        }
                        Some(actual) => {
                            failure = Some(format!(
                                "{} is {actual} bytes, and the file here {expected_size}",
                                dest.shown_of(&format!("{ch_name}/{rel}"))
                            ));
                            break;
                        }
                        None => {
                            failure = Some(format!(
                                "rclone wrote it, but {} is not there",
                                dest.shown_of(&format!("{ch_name}/{rel}"))
                            ));
                            break;
                        }
                    }
                }
            }
        }
    }

    if let Some(reason) = failure {
        console.say(&format!(
            "Copying ClickHouse's part of the backup off this server failed: {reason}."
        ));
        forget_clickhouse_sftp(env, runner, dest, target, ch_name, &src_dir, console);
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

fn prune_clickhouse_sftp(
    env: &Environment,
    runner: &dyn Runner,
    dest: &OffsiteDestination,
    target: &str,
    kept_dump: &str,
    days: i64,
    console: &mut Console<'_>,
) {
    let Some(kept_stamp) = file_made_at(kept_dump) else {
        return;
    };
    let Some(list_cmd) = rclone_command(
        dest,
        &[],
        &[
            "lsf".to_string(),
            "--dirs-only".to_string(),
            target.to_string(),
        ],
    ) else {
        return;
    };
    let listed = runner.run(&list_cmd);
    if !listed.stderr.trim().is_empty() {
        console.warn(&redact_secrets(listed.stderr.trim(), env));
    }
    if !listed.succeeded() {
        console.say(&format!(
            "Could not list the folders at {}, so no ClickHouse part of a backup from more than BACKUP_KEEP_DAYS ({days}) days before this one was deleted there (what rclone said is above).",
            dest.shown()
        ));
        return;
    }
    let kept_folder = clickhouse_folder(kept_dump);
    let cutoff = day_of(&kept_stamp) - days;
    for raw in listed.stdout.lines() {
        let name = raw.trim().trim_end_matches('/');
        if name.is_empty() || name == kept_folder {
            continue;
        }
        let Some(made_at) = clickhouse_folder_made_at(name) else {
            continue;
        };
        if day_of(&made_at) > cutoff {
            continue;
        }
        if let Some(purge_cmd) = rclone_command(
            dest,
            &[],
            &["purge".to_string(), sftp_target_of(target, name)],
        ) {
            let purged = runner.run(&purge_cmd);
            if !purged.stderr.trim().is_empty() {
                console.warn(&redact_secrets(purged.stderr.trim(), env));
            }
            if purged.succeeded() {
                console.say(&format!(
                    "Deleted {}, a backup's ClickHouse part: from more than BACKUP_KEEP_DAYS ({days}) days before this backup.",
                    dest.shown_of(name)
                ));
            } else {
                console.say(&format!(
                    "Could not delete {}, a backup's ClickHouse part from more than BACKUP_KEEP_DAYS ({days}) days before this backup.",
                    dest.shown_of(name)
                ));
            }
        }
    }
}
