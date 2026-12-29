use super::*;
use crate::cloud_savings::cloud::MAX_WAITS;
use crate::cloud_savings::resize::{
    begin_rollback, is_aws_no_capacity, is_retryable_after_stop, left_stopped_error,
    restarted_error, rollback_waiting, rollback_waits_of, waits_of, MAX_ROLLBACK_WAITS,
};
use crate::cloud_savings::starts::is_gone;
use serde_json::Map;

/// An EC2 instance, as a step reads it.
pub(super) struct Ec2Instance {
    /// `running`, `stopped`, ...
    pub(super) state: String,
    /// `m5.large`, ...
    pub(super) instance_type: String,
}

/// An instance, or `None` when it is gone.
pub(super) async fn describe_instance(
    clouds: &Clouds,
    call: &AwsCall,
    id: &str,
) -> Result<Option<Ec2Instance>, CloudError> {
    let text = match query(
        clouds,
        call,
        "ec2",
        "instance request",
        true,
        vec![
            ("Action", "DescribeInstances".to_string()),
            ("InstanceId.1", id.to_string()),
        ],
    )
    .await
    {
        Ok(text) => text,
        Err(error) if error_code(&error.body) == "InvalidInstanceID.NotFound" => return Ok(None),
        Err(error) => {
            return Err(explain(
                error,
                call,
                "ec2:DescribeInstances",
                &format!("instance {id}"),
            ))
        }
    };
    let Some(item) = first_item(&text, "instancesSet") else {
        return Ok(None);
    };
    let state = read_tags(&item, "instanceState");
    Ok(Some(Ec2Instance {
        state: read_tag(state.first().map(String::as_str).unwrap_or(""), "name"),
        instance_type: child(&item, "instanceType"),
    }))
}

pub(super) async fn change_instance_state(
    clouds: &Clouds,
    call: &AwsCall,
    id: &str,
    stop: bool,
) -> Result<(), CloudError> {
    let verb = if stop {
        "StopInstances"
    } else {
        "StartInstances"
    };
    match query(
        clouds,
        call,
        "ec2",
        if stop {
            "instance stop"
        } else {
            "instance start"
        },
        true,
        vec![
            ("Action", verb.to_string()),
            ("InstanceId.1", id.to_string()),
        ],
    )
    .await
    {
        Ok(_) => Ok(()),
        Err(error) if error_code(&error.body) == "UnsupportedOperation" => {
            Err(CloudError::not_now(format!(
                "AWS cannot {} instance {id} now. {}",
                if stop { "stop" } else { "start" },
                error_message(&error.body)
            )))
        }
        Err(error) => Err(explain(
            error,
            call,
            if stop {
                "ec2:StopInstances"
            } else {
                "ec2:StartInstances"
            },
            &format!("instance {id}"),
        )),
    }
}

pub(super) fn instance_gone(id: &str) -> CloudError {
    CloudError::gone(format!(
        "Instance {id} was not found: it may have been terminated."
    ))
}

/// An instance that is there: not gone, terminated or being terminated.
pub(super) fn live(instance: Option<Ec2Instance>) -> Option<Ec2Instance> {
    instance.filter(|i| i.state != "terminated" && i.state != "shutting-down")
}

pub(super) async fn stop_instance(
    clouds: &Clouds,
    call: &AwsCall,
    run: &Run<'_>,
) -> Result<StepOutcome, CloudError> {
    let id = run.target.id.as_str();
    let Some(instance) = live(describe_instance(clouds, call, id).await?) else {
        return Err(instance_gone(id));
    };
    if instance.state == "stopped" || instance.state == "stopping" {
        return Ok(StepOutcome::done(
            run.progress,
            false,
            format!("Instance {id} was already stopped; nothing changed."),
        ));
    }
    change_instance_state(clouds, call, id, true).await?;
    Ok(StepOutcome::done(
        run.progress,
        true,
        format!("Stopped instance {id}. Its disks are kept, and it can be started again."),
    ))
}

pub(super) async fn start_instance(
    clouds: &Clouds,
    call: &AwsCall,
    run: &Run<'_>,
) -> Result<StepOutcome, CloudError> {
    let id = run.target.id.as_str();
    let Some(instance) = live(describe_instance(clouds, call, id).await?) else {
        return Err(instance_gone(id));
    };
    if instance.state == "running" || instance.state == "pending" {
        return Ok(StepOutcome::done(
            run.progress,
            false,
            format!("Instance {id} was already running; nothing changed."),
        ));
    }
    if instance.state == "stopping" {
        return Ok(StepOutcome::waiting(
            run.progress,
            format!("Waiting for instance {id} to stop."),
        ));
    }
    change_instance_state(clouds, call, id, false).await?;
    Ok(StepOutcome::done(
        run.progress,
        true,
        format!("Started instance {id} again."),
    ))
}

/// An instance resized to `to`, in its steps: stopped first when it runs, its type
/// changed, and started again when it ran. A resize that fails never leaves a running
/// instance stopped.
pub(super) async fn resize_instance(
    clouds: &Clouds,
    call: &AwsCall,
    run: &Run<'_>,
    to: &str,
) -> Result<StepOutcome, CloudError> {
    let id = run.target.id.as_str();
    let mut progress = run.progress.clone();
    loop {
        let step = match kept_text(&progress, "step") {
            "" => "start".to_string(),
            step => step.to_string(),
        };
        let previous = kept_text(&progress, "previous").to_string();
        let was_running = progress.get("wasRunning") == Some(&Value::Bool(true));
        match step.as_str() {
            "start" => {
                let Some(instance) = live(describe_instance(clouds, call, id).await?) else {
                    return Err(instance_gone(id));
                };
                if instance.instance_type == to {
                    return Ok(StepOutcome::done(
                        &progress,
                        false,
                        format!("Instance {id} was already {to}; nothing changed."),
                    ));
                }
                let runs = instance.state == "running" || instance.state == "pending";
                if previous.is_empty() {
                    progress.insert("previous".into(), json!(instance.instance_type));
                }
                progress.insert("wasRunning".into(), json!(runs));
                if runs {
                    change_instance_state(clouds, call, id, true).await?;
                    progress.insert("step".into(), json!("wait-stopped"));
                    return Ok(StepOutcome::waiting(
                        &progress,
                        format!("Stopping instance {id} to resize it to {to}."),
                    ));
                }
                let next = if instance.state == "stopping" {
                    "wait-stopped"
                } else {
                    "modify"
                };
                progress.insert("step".into(), json!(next));
            }
            "wait-stopped" => {
                let instance = match describe_instance(clouds, call, id).await {
                    Ok(Some(instance)) => instance,
                    Ok(None) => return Err(instance_gone(id)),
                    Err(error) if was_running && is_retryable_after_stop(&error) => {
                        if waits_of(&progress) < MAX_WAITS {
                            progress.insert("lastError".into(), json!(error.message));
                            return Ok(StepOutcome::waiting(
                                &progress,
                                format!(
                                    "Waiting to check whether instance {id} has stopped ({}). Trying again in a minute.",
                                    error.message
                                ),
                            ));
                        }
                        begin_rollback(&mut progress, &error.message);
                        continue;
                    }
                    Err(error) if was_running && !is_gone(&error) => {
                        return Err(left_stopped_error(error, &format!("Instance {id}")));
                    }
                    Err(error) => return Err(error),
                };
                if instance.state != "stopped" {
                    if was_running && waits_of(&progress) >= MAX_WAITS {
                        begin_rollback(
                            &mut progress,
                            &format!("Instance {id} did not stop within an hour."),
                        );
                        continue;
                    }
                    return Ok(StepOutcome::waiting(
                        &progress,
                        format!("Waiting for instance {id} to stop."),
                    ));
                }
                progress.insert("step".into(), json!("modify"));
            }
            "modify" => {
                let modified = query(
                    clouds,
                    call,
                    "ec2",
                    "instance type update",
                    // Sets the type to one value: sent again, it sets the same.
                    true,
                    vec![
                        ("Action", "ModifyInstanceAttribute".to_string()),
                        ("InstanceId", id.to_string()),
                        ("InstanceType.Value", to.to_string()),
                    ],
                )
                .await;
                if let Err(error) = modified {
                    if was_running && is_retryable_after_stop(&error) {
                        if waits_of(&progress) < MAX_WAITS {
                            progress.insert("lastError".into(), json!(error.message));
                            return Ok(StepOutcome::waiting(
                                &progress,
                                format!(
                                    "Waiting to resize instance {id} to {to} ({}). Trying again in a minute.",
                                    error.message
                                ),
                            ));
                        }
                        begin_rollback(&mut progress, &error.message);
                        continue;
                    }
                    let failure = if error_code(&error.body) == "InvalidParameterValue" {
                        CloudError::settings(format!(
                            "AWS would not make instance {id} a {to}, so it was left {}{}. {}",
                            if previous.is_empty() {
                                "the size it was".to_string()
                            } else {
                                format!("a {previous}")
                            },
                            if was_running {
                                " and started again"
                            } else {
                                ""
                            },
                            error_message(&error.body)
                        ))
                    } else {
                        explain(
                            error,
                            call,
                            "ec2:ModifyInstanceAttribute",
                            &format!("instance {id}"),
                        )
                    };
                    // Never leave a running instance stopped because its resize failed.
                    if was_running {
                        match change_instance_state(clouds, call, id, false).await {
                            Ok(()) => {
                                if failure.message.contains("and started again") {
                                    return Err(failure);
                                }
                                let kept = if previous.is_empty() {
                                    "the size it was".to_string()
                                } else {
                                    format!("a {previous}")
                                };
                                return Err(CloudError {
                                    message: format!(
                                        "{} Instance {id} was left {kept} and started again.",
                                        failure.message
                                    ),
                                    ..failure
                                });
                            }
                            Err(start_err)
                                if is_retryable_after_stop(&start_err)
                                    || is_aws_no_capacity(&start_err) =>
                            {
                                begin_rollback(&mut progress, &failure.message);
                                return Ok(rollback_waiting(
                                    &progress,
                                    format!(
                                        "Could not resize instance {id} to {to}; trying again in a minute to start it again ({}).",
                                        start_err.message
                                    ),
                                ));
                            }
                            Err(start_err) => {
                                return Err(left_stopped_error(
                                    CloudError {
                                        message: format!(
                                            "{} Could not start instance {id} again: {}",
                                            failure.message, start_err.message
                                        ),
                                        ..start_err
                                    },
                                    &format!("Instance {id}"),
                                ));
                            }
                        }
                    }
                    return Err(failure);
                }
                if !was_running {
                    return Ok(StepOutcome::done(
                        &progress,
                        true,
                        format!(
                            "Resized instance {id} from {previous} to {to}. It was stopped, and is left stopped."
                        ),
                    ));
                }
                progress.insert("step".into(), json!("start-again"));
            }
            "start-again" => {
                match change_instance_state(clouds, call, id, false).await {
                    Ok(()) => {
                        return Ok(StepOutcome::done(
                            &progress,
                            true,
                            format!(
                                "Resized instance {id} from {previous} to {to}, and started it again."
                            ),
                        ));
                    }
                    Err(error)
                        if (is_retryable_after_stop(&error) || is_aws_no_capacity(&error))
                            && waits_of(&progress) < MAX_WAITS =>
                    {
                        progress.insert("lastError".into(), json!(error.message));
                        return Ok(StepOutcome::waiting(
                            &progress,
                            format!(
                                "Waiting to start instance {id} as {to} ({}). Trying again in a minute.",
                                error.message
                            ),
                        ));
                    }
                    Err(error) => {
                        // Capacity exhausted or new type cannot start: restore the old type and start it.
                        begin_rollback(&mut progress, &error.message);
                    }
                }
            }
            "rollback" => {
                return rollback_aws_instance(clouds, call, id, to, &previous, &progress).await;
            }
            _ => {
                return Ok(StepOutcome::done(
                    &progress,
                    true,
                    format!("Resized instance {id} to {to}."),
                ))
            }
        }
    }
}

/// Restores a stopped EC2 instance to its previous type and starts it again when a resize
/// cannot complete (`#21769`). Retries transient errors up to [`MAX_ROLLBACK_WAITS`].
async fn rollback_aws_instance(
    clouds: &Clouds,
    call: &AwsCall,
    id: &str,
    to: &str,
    previous: &str,
    progress: &Map<String, Value>,
) -> Result<StepOutcome, CloudError> {
    let reason = match kept_text(progress, "rollbackReason") {
        "" => "The resize could not finish.".to_string(),
        text => text.to_string(),
    };
    let rb_waits = rollback_waits_of(progress);
    let what = format!("Instance {id}");
    let instance = match describe_instance(clouds, call, id).await {
        Ok(Some(instance)) => instance,
        Ok(None) => return Err(instance_gone(id)),
        Err(err) if is_retryable_after_stop(&err) && rb_waits < MAX_ROLLBACK_WAITS => {
            return Ok(rollback_waiting(
                progress,
                format!(
                    "Waiting to check instance {id} to start it again ({}).",
                    err.message
                ),
            ));
        }
        Err(err) => {
            return Err(left_stopped_error(
                CloudError {
                    message: format!(
                        "{reason} Could not check instance {id} to start it again: {}",
                        err.message
                    ),
                    ..err
                },
                &what,
            ));
        }
    };
    if instance.state == "terminated" || instance.state == "shutting-down" {
        return Err(instance_gone(id));
    }
    if instance.state == "running" || instance.state == "pending" {
        if instance.instance_type == to {
            return Ok(StepOutcome::done(
                progress,
                true,
                format!("Resized instance {id} from {previous} to {to}, and started it again."),
            ));
        }
        return Err(restarted_error(
            "AWS",
            &format!("instance {id}"),
            to,
            previous,
            &reason,
        ));
    }
    if instance.state == "stopping" {
        if rb_waits < MAX_ROLLBACK_WAITS {
            return Ok(rollback_waiting(
                progress,
                format!("Waiting for instance {id} to stop before starting it again."),
            ));
        }
        return Err(left_stopped_error(CloudError::settings(reason), &what));
    }
    if !previous.is_empty() && instance.instance_type != previous {
        let restored = query(
            clouds,
            call,
            "ec2",
            "instance type restore",
            true,
            vec![
                ("Action", "ModifyInstanceAttribute".to_string()),
                ("InstanceId", id.to_string()),
                ("InstanceType.Value", previous.to_string()),
            ],
        )
        .await;
        if let Err(err) = restored {
            if is_retryable_after_stop(&err) && rb_waits < MAX_ROLLBACK_WAITS {
                return Ok(rollback_waiting(
                    progress,
                    format!(
                        "Waiting to restore instance {id} to {previous} ({}).",
                        err.message
                    ),
                ));
            }
            let explained = explain(
                err,
                call,
                "ec2:ModifyInstanceAttribute",
                &format!("instance {id}"),
            );
            return Err(left_stopped_error(
                CloudError {
                    message: format!(
                        "{reason} Could not restore instance {id} to {previous}: {}",
                        explained.message
                    ),
                    ..explained
                },
                &what,
            ));
        }
    }
    match change_instance_state(clouds, call, id, false).await {
        Ok(()) => Err(restarted_error(
            "AWS",
            &format!("instance {id}"),
            to,
            previous,
            &reason,
        )),
        Err(err)
            if (is_retryable_after_stop(&err) || is_aws_no_capacity(&err))
                && rb_waits < MAX_ROLLBACK_WAITS =>
        {
            Ok(rollback_waiting(
                progress,
                format!(
                    "Waiting to start instance {id} again as {} ({}).",
                    if previous.is_empty() {
                        "its previous size"
                    } else {
                        previous
                    },
                    err.message
                ),
            ))
        }
        Err(err) => Err(left_stopped_error(
            CloudError {
                message: format!(
                    "{reason} Could not start instance {id} again: {}",
                    err.message
                ),
                ..err
            },
            &what,
        )),
    }
}

/// An RDS DB instance, as a step reads it.
pub(super) struct RdsInstance {
    /// `available`, `stopped`, ...
    pub(super) status: String,
    /// `db.m5.large`, ...
    pub(super) instance_class: String,
}

/// A database, or `None` when it is gone.
pub(super) async fn describe_database(
    clouds: &Clouds,
    call: &AwsCall,
    id: &str,
) -> Result<Option<RdsInstance>, CloudError> {
    let text = match query(
        clouds,
        call,
        "rds",
        "database request",
        true,
        vec![
            ("Action", "DescribeDBInstances".to_string()),
            ("DBInstanceIdentifier", id.to_string()),
        ],
    )
    .await
    {
        Ok(text) => text,
        Err(error) if error_code(&error.body) == "DBInstanceNotFound" => return Ok(None),
        Err(error) => {
            return Err(explain(
                error,
                call,
                "rds:DescribeDBInstances",
                &format!("database {id}"),
            ))
        }
    };
    let instances = read_tags(&text, "DBInstance");
    let Some(instance) = instances.first() else {
        return Ok(None);
    };
    Ok(Some(RdsInstance {
        status: child(instance, "DBInstanceStatus"),
        instance_class: child(instance, "DBInstanceClass"),
    }))
}

pub(super) async fn change_database_state(
    clouds: &Clouds,
    call: &AwsCall,
    id: &str,
    stop: bool,
) -> Result<(), CloudError> {
    let verb = if stop {
        "StopDBInstance"
    } else {
        "StartDBInstance"
    };
    match query(
        clouds,
        call,
        "rds",
        if stop {
            "database stop"
        } else {
            "database start"
        },
        false,
        vec![
            ("Action", verb.to_string()),
            ("DBInstanceIdentifier", id.to_string()),
        ],
    )
    .await
    {
        Ok(_) => Ok(()),
        Err(error)
            if matches!(
                error_code(&error.body).as_str(),
                "InvalidDBInstanceState"
                    | "InvalidDBInstanceStateFault"
                    | "InvalidParameterCombination"
                    | "InvalidDBClusterStateFault"
            ) =>
        {
            Err(CloudError::not_now(format!(
                "AWS cannot {} database {id} now. {}",
                if stop { "stop" } else { "start" },
                error_message(&error.body)
            )))
        }
        Err(error) => Err(explain(
            error,
            call,
            if stop {
                "rds:StopDBInstance"
            } else {
                "rds:StartDBInstance"
            },
            &format!("database {id}"),
        )),
    }
}

pub(super) fn database_gone(id: &str) -> CloudError {
    CloudError::gone(format!(
        "Database {id} was not found: it may have been deleted."
    ))
}

pub(super) async fn stop_database(
    clouds: &Clouds,
    call: &AwsCall,
    run: &Run<'_>,
) -> Result<StepOutcome, CloudError> {
    let id = run.target.id.as_str();
    let Some(database) = describe_database(clouds, call, id).await? else {
        return Err(database_gone(id));
    };
    let status = database.status;
    if status == "stopped" || status == "stopping" {
        return Ok(StepOutcome::done(
            run.progress,
            false,
            format!("Database {id} was already stopped; nothing changed."),
        ));
    }
    if status != "available" {
        return Err(CloudError::settings(format!(
            "Database {id} is {status}, so it cannot be stopped now. Try again once it is available."
        )));
    }
    change_database_state(clouds, call, id, true).await?;
    Ok(StepOutcome::done(
        run.progress,
        true,
        format!("Stopped database {id}. Its data is kept; AWS starts it again after seven days."),
    ))
}

pub(super) async fn start_database(
    clouds: &Clouds,
    call: &AwsCall,
    run: &Run<'_>,
) -> Result<StepOutcome, CloudError> {
    let id = run.target.id.as_str();
    let Some(database) = describe_database(clouds, call, id).await? else {
        return Err(database_gone(id));
    };
    let status = database.status;
    if status == "available" || status == "starting" {
        return Ok(StepOutcome::done(
            run.progress,
            false,
            format!("Database {id} was already running; nothing changed."),
        ));
    }
    if status == "stopping" {
        return Ok(StepOutcome::waiting(
            run.progress,
            format!("Waiting for database {id} to stop."),
        ));
    }
    change_database_state(clouds, call, id, false).await?;
    Ok(StepOutcome::done(
        run.progress,
        true,
        format!("Started database {id} again."),
    ))
}

/// A database's class changed to `to`, at once: RDS restarts it within minutes.
pub(super) async fn resize_database(
    clouds: &Clouds,
    call: &AwsCall,
    run: &Run<'_>,
    to: &str,
) -> Result<StepOutcome, CloudError> {
    let id = run.target.id.as_str();
    let Some(database) = describe_database(clouds, call, id).await? else {
        return Err(database_gone(id));
    };
    if database.instance_class == to {
        return Ok(StepOutcome::done(
            run.progress,
            false,
            format!("Database {id} was already {to}; nothing changed."),
        ));
    }
    if database.status != "available" {
        return Err(CloudError::settings(format!(
            "Database {id} is {}, so it cannot be resized now. Try again once it is available.",
            database.status
        )));
    }
    let modified = query(
        clouds,
        call,
        "rds",
        "database class update",
        true,
        vec![
            ("Action", "ModifyDBInstance".to_string()),
            ("DBInstanceIdentifier", id.to_string()),
            ("DBInstanceClass", to.to_string()),
            ("ApplyImmediately", "true".to_string()),
        ],
    )
    .await;
    if let Err(error) = modified {
        if matches!(
            error_code(&error.body).as_str(),
            "InvalidParameterCombination" | "InvalidParameterValue"
        ) {
            return Err(CloudError::settings(format!(
                "AWS would not make database {id} a {to}. {}",
                error_message(&error.body)
            )));
        }
        return Err(explain(
            error,
            call,
            "rds:ModifyDBInstance",
            &format!("database {id}"),
        ));
    }
    let mut progress = run.progress.clone();
    progress.insert("previous".into(), json!(database.instance_class));
    Ok(StepOutcome::done(
        &progress,
        true,
        format!(
            "Resizing database {id} from {} to {to}: it restarts in the next few minutes.",
            database.instance_class
        ),
    ))
}
