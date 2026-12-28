use super::*;

/// An EBS volume, as a step reads it.
pub(super) struct EbsVolume {
    /// `available`, `in-use`, ...
    pub(super) state: String,
    pub(super) volume_type: String,
    /// GiB.
    pub(super) size: i64,
    pub(super) iops: i64,
    /// MiB/s.
    pub(super) throughput: i64,
    pub(super) zone: String,
    pub(super) encrypted: bool,
    pub(super) kms_key_id: String,
    /// Its tags but AWS's own (`aws:...`), which nobody can set.
    pub(super) tags: Vec<(String, String)>,
}

/// A volume, or `None` when it is gone.
pub(super) async fn describe_volume(
    clouds: &Clouds,
    call: &AwsCall,
    id: &str,
) -> Result<Option<EbsVolume>, CloudError> {
    let text = match query(
        clouds,
        call,
        "ec2",
        "volume request",
        true,
        vec![
            ("Action", "DescribeVolumes".to_string()),
            ("VolumeId.1", id.to_string()),
        ],
    )
    .await
    {
        Ok(text) => text,
        Err(error) if error_code(&error.body) == "InvalidVolume.NotFound" => return Ok(None),
        Err(error) => {
            return Err(explain(
                error,
                call,
                "ec2:DescribeVolumes",
                &format!("volume {id}"),
            ))
        }
    };
    let Some(item) = first_item(&text, "volumeSet") else {
        return Ok(None);
    };
    let tag_sets = read_tags(&item, "tagSet");
    let tags = read_tags(tag_sets.first().map(String::as_str).unwrap_or(""), "item")
        .iter()
        .map(|tag| (child(tag, "key"), child(tag, "value")))
        .filter(|(key, _)| !key.is_empty() && !key.starts_with("aws:"))
        .collect();
    Ok(Some(EbsVolume {
        state: child(&item, "status"),
        volume_type: child(&item, "volumeType"),
        size: whole_number(&child(&item, "size")),
        iops: whole_number(&child(&item, "iops")),
        throughput: whole_number(&child(&item, "throughput")),
        zone: child(&item, "availabilityZone"),
        encrypted: child(&item, "encrypted") == "true",
        kms_key_id: child(&item, "kmsKeyId"),
        tags,
    }))
}

/// The IOPS and throughput gp2 gave a volume of `size_gib`, at gp3's floor at least: a
/// volume moved to gp3 is never slower than it was (`getGp3Performance`).
pub fn gp3_performance(size_gib: i64) -> (i64, i64) {
    let gp2_iops = (size_gib.saturating_mul(3)).clamp(100, GP2_MAX_IOPS);
    let iops = gp2_iops.max(GP3_BASE_IOPS);
    let throughput = if size_gib > GP2_HIGH_THROUGHPUT_FROM_GIB {
        250
    } else {
        125
    };
    (iops, throughput)
}

pub(super) async fn modify_volume_type(
    clouds: &Clouds,
    call: &AwsCall,
    id: &str,
    fields: Vec<(&str, String)>,
) -> Result<(), CloudError> {
    let mut all = vec![
        ("Action", "ModifyVolume".to_string()),
        ("VolumeId", id.to_string()),
    ];
    all.extend(fields);
    let Err(error) = query(clouds, call, "ec2", "volume type update", false, all).await else {
        return Ok(());
    };
    let code = error_code(&error.body);
    let message = error_message(&error.body);
    if code.contains("ModificationRate") || message.to_lowercase().contains("6 hours") {
        return Err(CloudError::settings(format!(
            "EBS changes a volume once every six hours, and volume {id} was changed less than six hours ago. Try again later."
        )));
    }
    if code == "IncorrectModificationState" {
        return Err(CloudError::settings(format!(
            "Volume {id} is still being changed by its last modification. Try again once it has finished."
        )));
    }
    Err(explain(
        error,
        call,
        "ec2:ModifyVolume",
        &format!("volume {id}"),
    ))
}

/// A volume's type changed to `to` (gp2 to gp3, and back), as fast as it was.
pub(super) async fn change_volume_type(
    clouds: &Clouds,
    call: &AwsCall,
    run: &Run<'_>,
    to: &str,
) -> Result<StepOutcome, CloudError> {
    let id = run.target.id.as_str();
    let Some(volume) = describe_volume(clouds, call, id).await? else {
        return Err(CloudError::settings(format!(
            "Volume {id} was not found: it may have been deleted."
        )));
    };
    if volume.volume_type == to {
        return Ok(StepOutcome::done(
            run.progress,
            false,
            format!("Volume {id} was already {to}; nothing changed."),
        ));
    }
    let mut fields = vec![("VolumeType", to.to_string())];
    let mut detail = String::new();
    if to == "gp3" {
        let (iops, throughput) = gp3_performance(volume.size);
        fields.push(("Iops", iops.to_string()));
        fields.push(("Throughput", throughput.to_string()));
        detail = format!(
            " with {iops}{NO_BREAK_SPACE}IOPS and {throughput}{NO_BREAK_SPACE}MiB/s, as fast as it was"
        );
    }
    modify_volume_type(clouds, call, id, fields).await?;
    let mut progress = run.progress.clone();
    progress.insert("previous".into(), json!(volume.volume_type));
    Ok(StepOutcome::done(
        &progress,
        true,
        format!(
            "Changed volume {id} from {} to {to}{detail}. It stays in use while EBS changes it.",
            volume.volume_type
        ),
    ))
}

/// A snapshot's state (`pending`, `completed`, `error`), or `None` when it is gone.
pub(super) async fn describe_snapshot_state(
    clouds: &Clouds,
    call: &AwsCall,
    id: &str,
) -> Result<Option<String>, CloudError> {
    let text = match query(
        clouds,
        call,
        "ec2",
        "snapshot request",
        true,
        vec![
            ("Action", "DescribeSnapshots".to_string()),
            ("SnapshotId.1", id.to_string()),
        ],
    )
    .await
    {
        Ok(text) => text,
        Err(error) if error_code(&error.body) == "InvalidSnapshot.NotFound" => return Ok(None),
        Err(error) => {
            return Err(explain(
                error,
                call,
                "ec2:DescribeSnapshots",
                &format!("snapshot {id}"),
            ))
        }
    };
    Ok(first_item(&text, "snapshotSet").map(|item| child(&item, "status")))
}

/// An unattached volume deleted, in its steps: read it (still unattached), its final
/// snapshot made and waited for, then the delete. What it was is kept, to make it again
/// from the snapshot.
pub(super) async fn delete_volume(
    clouds: &Clouds,
    call: &AwsCall,
    run: &Run<'_>,
) -> Result<StepOutcome, CloudError> {
    let id = run.target.id.as_str();
    let mut progress = run.progress.clone();
    loop {
        let step = match kept_text(&progress, "step") {
            "" => "start".to_string(),
            step => step.to_string(),
        };
        let snapshot_id = kept_text(&progress, "snapshotId").to_string();
        match step.as_str() {
            "start" => {
                let Some(volume) = describe_volume(clouds, call, id).await? else {
                    return Ok(StepOutcome::done(
                        &progress,
                        false,
                        format!("Volume {id} was already deleted; nothing changed."),
                    ));
                };
                if volume.state != "available" {
                    return Err(CloudError::settings(format!(
                        "Volume {id} is {} now, so it was not deleted.",
                        if volume.state == "in-use" {
                            "attached to an instance"
                        } else {
                            volume.state.as_str()
                        }
                    )));
                }
                let tags: Vec<String> = volume
                    .tags
                    .iter()
                    .map(|(key, value)| json!([key, value]).to_string())
                    .collect();
                progress.insert(
                    "disk".into(),
                    json!({
                        "zone": volume.zone,
                        "volumeType": volume.volume_type,
                        "size": volume.size,
                        "iops": volume.iops,
                        "throughput": volume.throughput,
                        "encrypted": volume.encrypted,
                        "kmsKeyId": volume.kms_key_id,
                        "tags": tags,
                    }),
                );
                let next = if run.final_snapshot {
                    "snapshot"
                } else {
                    "delete"
                };
                progress.insert("step".into(), json!(next));
            }
            "snapshot" => {
                let mut fields = vec![
                    ("Action".to_string(), "CreateSnapshot".to_string()),
                    ("VolumeId".to_string(), id.to_string()),
                    (
                        "Description".to_string(),
                        format!(
                            "Final snapshot OneUptime took before deleting {id} (savings action {}).",
                            run.action_id
                        ),
                    ),
                ];
                fields.extend(tags_on(
                    "snapshot",
                    &[
                        ("Name".to_string(), final_snapshot_name(id, run.action_id)),
                        (ACTION_TAG_KEY.to_string(), run.action_id.to_string()),
                    ],
                ));
                let text = query(
                    clouds,
                    call,
                    "ec2",
                    "final snapshot",
                    false,
                    fields
                        .iter()
                        .map(|(key, value)| (key.as_str(), value.clone()))
                        .collect(),
                )
                .await
                .map_err(|error| {
                    explain(error, call, "ec2:CreateSnapshot", &format!("volume {id}"))
                })?;
                let snapshot_id = read_tag(&text, "snapshotId");
                if snapshot_id.is_empty() {
                    return Err(CloudError::settings(format!(
                        "AWS did not say which snapshot it made of volume {id}, so the volume was not deleted."
                    )));
                }
                progress.insert("snapshotId".into(), json!(snapshot_id));
                progress.insert("step".into(), json!("wait-snapshot"));
                return Ok(StepOutcome::waiting(
                    &progress,
                    format!("Taking a final snapshot of volume {id} ({snapshot_id}) before deleting it."),
                ));
            }
            "wait-snapshot" => {
                let state = describe_snapshot_state(clouds, call, &snapshot_id).await?;
                let Some(state) = state.filter(|state| state != "error") else {
                    return Err(CloudError::settings(format!(
                        "The final snapshot of volume {id} failed, so the volume was not deleted."
                    )));
                };
                if state != "completed" {
                    return Ok(StepOutcome::waiting(
                        &progress,
                        format!(
                            "Waiting for the final snapshot of volume {id} ({snapshot_id}) to complete."
                        ),
                    ));
                }
                progress.insert("step".into(), json!("delete"));
            }
            _ => {
                let deleted = query(
                    clouds,
                    call,
                    "ec2",
                    "volume delete",
                    false,
                    vec![
                        ("Action", "DeleteVolume".to_string()),
                        ("VolumeId", id.to_string()),
                    ],
                )
                .await;
                if let Err(error) = deleted {
                    return match error_code(&error.body).as_str() {
                        "InvalidVolume.NotFound" => Ok(StepOutcome::done(
                            &progress,
                            false,
                            format!("Volume {id} was already deleted; nothing changed."),
                        )),
                        "VolumeInUse" => Err(CloudError::settings(format!(
                            "Volume {id} was attached to an instance before it could be deleted, so it was kept."
                        ))),
                        _ => Err(explain(error, call, "ec2:DeleteVolume", &format!("volume {id}"))),
                    };
                }
                return Ok(StepOutcome::done(
                    &progress,
                    true,
                    if snapshot_id.is_empty() {
                        format!("Deleted volume {id}. No final snapshot was taken.")
                    } else {
                        format!(
                            "Deleted volume {id}, after a final snapshot ({snapshot_id}) it can be made again from."
                        )
                    },
                ));
            }
        }
    }
}

/// A deleted volume made again from its final snapshot, as it was.
pub(super) async fn restore_volume(
    clouds: &Clouds,
    call: &AwsCall,
    run: &Run<'_>,
) -> Result<StepOutcome, CloudError> {
    let snapshot_id = kept_text(run.applied, "snapshotId");
    let disk = run
        .applied
        .get("disk")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    if snapshot_id.is_empty() {
        return Err(CloudError::settings(
            "No final snapshot was taken before this disk was deleted, so it cannot be made again.",
        ));
    }
    let restored = kept_text(run.progress, "restoredId");
    if !restored.is_empty() {
        return Ok(StepOutcome::done(
            run.progress,
            false,
            format!(
                "Volume {} was already made again, as {restored}.",
                run.target.id
            ),
        ));
    }
    let disk_text = |key: &str| truthy(disk.get(key)).map(js_string).unwrap_or_default();
    let disk_number = |key: &str| js_number(disk.get(key));
    let volume_type = match disk_text("volumeType") {
        text if text.is_empty() => "gp3".to_string(),
        text => text,
    };
    let zone = disk_text("zone");
    let mut fields: Vec<(String, String)> = vec![
        ("Action".into(), "CreateVolume".into()),
        ("AvailabilityZone".into(), zone.clone()),
        ("SnapshotId".into(), snapshot_id.to_string()),
        ("VolumeType".into(), volume_type.clone()),
        // The same restore asked twice makes one volume.
        (
            "ClientToken".into(),
            format!("oneuptime-restore-{}", run.action_id)
                .chars()
                .take(64)
                .collect(),
        ),
    ];
    if matches!(volume_type.as_str(), "io1" | "io2" | "gp3") && disk_number("iops") > 0.0 {
        fields.push((
            "Iops".into(),
            disk.get("iops").map(js_string).unwrap_or_default(),
        ));
    }
    if volume_type == "gp3" && disk_number("throughput") > 0.0 {
        fields.push((
            "Throughput".into(),
            disk.get("throughput").map(js_string).unwrap_or_default(),
        ));
    }
    let mut tags: Vec<(String, String)> = disk
        .get("tags")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(|tag| {
            let pair: Value = serde_json::from_str(tag.as_str()?).ok()?;
            match pair.as_array().map(Vec::as_slice) {
                Some([key, value]) => Some((js_string(key), js_string(value))),
                _ => None,
            }
        })
        .filter(|(key, _)| key != ACTION_TAG_KEY)
        .take(49)
        .collect();
    tags.push((ACTION_TAG_KEY.to_string(), run.action_id.to_string()));
    fields.extend(tags_on("volume", &tags));
    let text = query(
        clouds,
        call,
        "ec2",
        "volume restore",
        true,
        fields
            .iter()
            .map(|(key, value)| (key.as_str(), value.clone()))
            .collect(),
    )
    .await
    .map_err(|error| {
        explain(
            error,
            call,
            "ec2:CreateVolume",
            &format!("snapshot {snapshot_id}"),
        )
    })?;
    let restored_id = read_tag(&text, "volumeId");
    let mut progress = run.progress.clone();
    progress.insert("restoredId".into(), json!(restored_id));
    Ok(StepOutcome::done(
        &progress,
        true,
        format!(
            "Made volume {} again from its final snapshot {snapshot_id}, as {restored_id} in {}. Attach it where it was used.",
            run.target.id,
            if zone.is_empty() { "its zone" } else { zone.as_str() }
        ),
    ))
}

pub(super) async fn delete_snapshot(
    clouds: &Clouds,
    call: &AwsCall,
    run: &Run<'_>,
) -> Result<StepOutcome, CloudError> {
    let id = run.target.id.as_str();
    if describe_snapshot_state(clouds, call, id).await?.is_none() {
        return Ok(StepOutcome::done(
            run.progress,
            false,
            format!("Snapshot {id} was already deleted; nothing changed."),
        ));
    }
    let deleted = query(
        clouds,
        call,
        "ec2",
        "snapshot delete",
        false,
        vec![
            ("Action", "DeleteSnapshot".to_string()),
            ("SnapshotId", id.to_string()),
        ],
    )
    .await;
    if let Err(error) = deleted {
        if error_code(&error.body) == "InvalidSnapshot.InUse" {
            return Err(CloudError::settings(format!(
                "Snapshot {id} is used by an image (AMI), so it was kept. {}",
                error_message(&error.body)
            )));
        }
        return Err(explain(
            error,
            call,
            "ec2:DeleteSnapshot",
            &format!("snapshot {id}"),
        ));
    }
    Ok(StepOutcome::done(
        run.progress,
        true,
        format!("Deleted snapshot {id}."),
    ))
}

pub(super) async fn release_address(
    clouds: &Clouds,
    call: &AwsCall,
    run: &Run<'_>,
) -> Result<StepOutcome, CloudError> {
    let id = run.target.id.as_str();
    let released_already = || {
        Ok(StepOutcome::done(
            run.progress,
            false,
            format!("Address {id} was already released; nothing changed."),
        ))
    };
    let text = match query(
        clouds,
        call,
        "ec2",
        "address request",
        true,
        vec![
            ("Action", "DescribeAddresses".to_string()),
            ("AllocationId.1", id.to_string()),
        ],
    )
    .await
    {
        Ok(text) => text,
        Err(error) if error_code(&error.body) == "InvalidAllocationID.NotFound" => {
            return released_already()
        }
        Err(error) => {
            return Err(explain(
                error,
                call,
                "ec2:DescribeAddresses",
                &format!("address {id}"),
            ))
        }
    };
    let Some(item) = first_item(&text, "addressesSet") else {
        return released_already();
    };
    let public_ip = match child(&item, "publicIp") {
        ip if ip.is_empty() => id.to_string(),
        ip => ip,
    };
    if !child(&item, "associationId").is_empty() {
        let holder = [
            child(&item, "instanceId"),
            child(&item, "networkInterfaceId"),
        ]
        .into_iter()
        .find(|holder| !holder.is_empty())
        .unwrap_or_else(|| "a network interface".to_string());
        return Err(CloudError::settings(format!(
            "Address {public_ip} is associated with {holder} now, so it was not released."
        )));
    }
    query(
        clouds,
        call,
        "ec2",
        "address release",
        false,
        vec![
            ("Action", "ReleaseAddress".to_string()),
            ("AllocationId", id.to_string()),
        ],
    )
    .await
    .map_err(|error| {
        explain(
            error,
            call,
            "ec2:ReleaseAddress",
            &format!("address {public_ip}"),
        )
    })?;
    Ok(StepOutcome::done(
        run.progress,
        true,
        format!(
            "Released address {public_ip} ({id}). It goes back to AWS and cannot be had again."
        ),
    ))
}

pub(super) fn expect_type(run: &Run<'_>, target_type: &str) -> Result<(), CloudError> {
    if run.target.target_type == target_type {
        return Ok(());
    }
    Err(CloudError::settings(format!(
        "OneUptime does not make a change of this kind to {}: {}.",
        run.target.id, run.kind
    )))
}

/// Makes one step of a change in AWS.
pub async fn apply(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    run: &Run<'_>,
) -> Result<StepOutcome, CloudError> {
    let call = sign_in(clouds, settings, &run.target.location, &run.target.account).await?;
    match run.kind {
        STOP_INSTANCE => {
            expect_type(run, TYPE_INSTANCE)?;
            stop_instance(clouds, &call, run).await
        }
        STOP_DATABASE => {
            expect_type(run, TYPE_DATABASE)?;
            stop_database(clouds, &call, run).await
        }
        CHANGE_VOLUME_TYPE => {
            let to = needs(run.to, "which volume type to change to")?;
            expect_type(run, TYPE_VOLUME)?;
            change_volume_type(clouds, &call, run, to).await
        }
        DELETE_VOLUME => {
            expect_type(run, TYPE_VOLUME)?;
            delete_volume(clouds, &call, run).await
        }
        DELETE_SNAPSHOT => {
            expect_type(run, TYPE_SNAPSHOT)?;
            delete_snapshot(clouds, &call, run).await
        }
        RELEASE_ADDRESS => {
            expect_type(run, TYPE_ADDRESS)?;
            release_address(clouds, &call, run).await
        }
        RESIZE_INSTANCE => {
            let to = needs(run.to, "which size to resize to")?;
            expect_type(run, TYPE_INSTANCE)?;
            resize_instance(clouds, &call, run, to).await
        }
        RESIZE_DATABASE => {
            let to = needs(run.to, "which class to resize to")?;
            expect_type(run, TYPE_DATABASE)?;
            resize_database(clouds, &call, run, to).await
        }
        other => Err(not_made(PROVIDER_TITLE, other)),
    }
}

/// Takes one step of a change back in AWS: starts what was stopped, sizes or types back
/// what was resized or retyped, makes a deleted volume again from its final snapshot.
/// What cannot be undone says why. Its steps are its own (`run.progress`); what the change
/// did is `run.applied`.
pub async fn undo(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    run: &Run<'_>,
) -> Result<StepOutcome, CloudError> {
    let call = sign_in(clouds, settings, &run.target.location, &run.target.account).await?;
    let previous = Some(kept_text(run.applied, "previous"));
    match run.kind {
        STOP_INSTANCE => {
            expect_type(run, TYPE_INSTANCE)?;
            start_instance(clouds, &call, run).await
        }
        STOP_DATABASE => {
            expect_type(run, TYPE_DATABASE)?;
            start_database(clouds, &call, run).await
        }
        CHANGE_VOLUME_TYPE => {
            let to = needs(previous, "what the volume's type was")?;
            expect_type(run, TYPE_VOLUME)?;
            change_volume_type(clouds, &call, run, to).await
        }
        DELETE_VOLUME => {
            expect_type(run, TYPE_VOLUME)?;
            restore_volume(clouds, &call, run).await
        }
        RESIZE_INSTANCE => {
            let to = needs(previous, "what the instance's size was")?;
            expect_type(run, TYPE_INSTANCE)?;
            resize_instance(clouds, &call, run, to).await
        }
        RESIZE_DATABASE => {
            let to = needs(previous, "what the database's class was")?;
            expect_type(run, TYPE_DATABASE)?;
            resize_database(clouds, &call, run, to).await
        }
        _ => Err(CloudError::settings(CANNOT_BE_UNDONE)),
    }
}
