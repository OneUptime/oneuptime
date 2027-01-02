use super::*;

/// A connection as its read began.
#[derive(Clone, Copy)]
pub(super) struct CloudReadConnection<'a> {
    pub(super) row: &'a sqlx::postgres::PgRow,
    pub(super) connection_id: Uuid,
    pub(super) project_id: Uuid,
    pub(super) provider: &'a str,
    pub(super) config: Option<&'a Value>,
    pub(super) previous: Option<&'a Value>,
    pub(super) interval_min: i64,
    pub(super) encryption_secret: &'a str,
    /// The job it is read in.
    pub(super) job: &'a JobDeadline,
}

/// What a project whose plan has no telemetry, or a server that ingests none, is told
/// (`CloudConnectionPullRunner.run`).
pub const READ_NOT_IN_PLAN_MESSAGE: &str =
    "Cloud connections are not part of this project's plan, or telemetry ingestion is turned off.";

/// What a connection says while OneUptime cannot tell whether the project's plan has telemetry.
pub const OWN_DATABASE_NOT_READ_MESSAGE: &str =
    "OneUptime could not read its own database, so it read nothing from the cloud this time. The next read goes on where the last one stopped.";

/// What a read says when it found more resources than one read adds.
pub const MORE_RESOURCES_WARNING: &str =
    "More resources were found than one read adds: the next read adds the rest.";

/// A read with resources left to add carries on this soon (`CONTINUE_AFTER_MS`).
pub(super) const CONTINUE_AFTER_MINUTES: i64 = 1;
/// A plan or installation without telemetry is asked again this much later.
pub(super) const RETRY_AFTER_PLAN_HOURS: i64 = 24;

/// When a connection that just read is read next (`CloudConnectionPullRunner.nextPullAt`): a
/// read that stopped part way carries on within a minute; one that failed waits at least 15
/// minutes, an hour after a refused credential.
pub(super) fn next_pull_at(
    now: DateTime<Utc>,
    interval_min: i64,
    status: &str,
    failure_kind: Option<&str>,
) -> DateTime<Utc> {
    let minutes = match status {
        "partial" => CONTINUE_AFTER_MINUTES,
        "success" => interval_min.max(1),
        _ => match failure_kind {
            Some("authentication") | Some("permission") => 60,
            _ => interval_min.max(15),
        },
    };
    now + ChronoDuration::minutes(minutes)
}

/// A failure of the read's own stores, as a read's failure says it.
pub(super) fn store_failure(what: &str, error: impl std::fmt::Display) -> CloudError {
    let mut failure = CloudError::settings(format!("{what}: {error}"));
    failure.kind = FailureKind::Other;
    failure
}

/// What the read found and the connection holds after it.
pub(super) struct AwsRead {
    pub(super) read: CloudReadResult,
    pub(super) synced: SyncResult,
}

/// What a read keeps reading of a deprecated metric for what still reads it
/// (`CloudConnectionPullRunner.findRetiredReads`): none for a provider that reads neither; a
/// lookup that fails reads none this time, and is logged - the read itself goes on.
pub(super) async fn find_retired_reads(
    pool: &PgPool,
    project_id: Uuid,
    provider: Option<&str>,
    now: DateTime<Utc>,
) -> Vec<CloudAddedMetric> {
    match crate::retired_cloud_metrics::project_reads::shared()
        .find(pool, project_id, provider, now)
        .await
    {
        Ok(reads) => reads,
        Err(error) => {
            tracing::error!(
                "CloudConnectionPullRunner: could not tell which deprecated metrics project {project_id} still reads: {error}"
            );
            Vec::new()
        }
    }
}

/// The queues and topics a collector delivered lately, of the Service Bus and Event Hubs
/// metrics a read split per queue (`CloudConnectionPullRunner.findCollectorQueues`): none when it
/// split none, and nothing is looked up. A lookup that fails leaves nothing out, and says so - a
/// queue counted twice for one read, never one missing.
pub(super) async fn find_read_collector_queues(
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    names: Vec<String>,
    now: DateTime<Utc>,
) -> (CollectorQueues, Option<String>) {
    if names.is_empty() {
        return (CollectorQueues::default(), None);
    }
    let since = now - ChronoDuration::milliseconds(COLLECTOR_QUEUE_LOOKBACK_MS);
    let found = match clickhouse {
        Some(clickhouse) => find_collector_queues(clickhouse, project_id, &names, since, now)
            .await
            .map_err(|error| error.to_string()),
        None => Err("this server has no telemetry store".to_string()),
    };
    match found {
        Ok(queues) => (queues, None),
        Err(error) => {
            tracing::error!(
                "Cloud connection read: the queues a collector reads could not be looked up: {error}"
            );
            (
                CollectorQueues::default(),
                Some(COLLECTOR_QUEUES_UNKNOWN_WARNING.to_string()),
            )
        }
    }
}

/// The read itself: the connection's service, its resources, the account's metrics, the
/// resources kept, and the metrics handed to the ingest. A refused credential, or metrics the
/// ingest would not take, fail it - the read state is then kept as it was, so the next read
/// reads the same window again.
#[allow(clippy::too_many_arguments)]
pub(super) async fn run_aws_read(
    pool: &PgPool,
    clouds: &Clouds,
    clickhouse: Option<&ClickHouseClient>,
    cache: &dyn CacheBackend,
    importer: &dyn ou_workers::TelemetryImporter,
    connection: CloudReadConnection<'_>,
    settings: &ConnectionSettings,
    now: DateTime<Utc>,
) -> Result<AwsRead, CloudError> {
    let connection_key = connection.connection_id.to_string();
    let service_name = ensure_cloud_connection_service(pool, &connection_key)
        .await
        .map_err(|error| {
            store_failure(
                "The connection's telemetry service could not be kept",
                error,
            )
        })?
        .unwrap_or_default();
    let state = pull_state_of(connection.row);
    let provider = normalize_cloud_provider(connection.provider);
    // The accounts other connections found and left to this one, before their resources are listed.
    if let Some(provider) = provider.filter(|_| is_inventory_due(&state, now)) {
        let CloudReadConnection {
            project_id,
            connection_id,
            ..
        } = connection;
        if let Err(error) = holders::take_over(pool, project_id, connection_id, provider, now).await
        {
            tracing::error!(
                "Cloud connection {connection_id}: the accounts other connections do not read any more could not be taken over: {error}"
            );
        }
    }
    let linked = load_held(pool, connection.project_id, connection.connection_id)
        .await
        .map_err(|error| store_failure("The connection's resources could not be read", error))?;
    let budget =
        ReadBudget::new(CLOUD_READ_MAX_REQUESTS, CLOUD_READ_MAX_DURATION).within(connection.job);
    // What this connection's streams delivered lately (only while the connection streams).
    let streams = connection
        .row
        .try_get::<Option<DateTime<Utc>>, _>("streamKeyCreatedAt")
        .ok()
        .flatten()
        .is_some();
    let stream_summary = if streams {
        connection
            .row
            .try_get::<Option<Value>, _>("streamSummary")
            .ok()
            .flatten()
    } else {
        None
    };
    let aws_coverage: AwsStreamCoverage = if provider == Some("aws") && streams {
        aws_stream_coverage(stream_summary.as_ref(), now)
    } else {
        AwsStreamCoverage::new()
    };
    // For a streaming AWS account, load its settled five-minute readings and fresh sources
    // (`CloudStreamReadings.load`) so health metrics are judged from the stream when fresh and
    // fall back to CloudWatch (with a warning) when not.
    let aws_streamed: Option<LoadedStreamedReadings> =
        if provider == Some("aws") && !aws_coverage.is_empty() {
            Some(load_streamed_readings(cache, &connection_key, now).await)
        } else {
            None
        };
    // What people added to the reads, beyond the key metrics - and a deprecated metric a monitor
    // or a chart of the project still reads, of the resources it reads, as an addition of its
    // own until it is moved (`CloudRetiredMetricReads`, #9739's gap).
    let mut added_metrics = read_cloud_added_metrics(
        connection
            .row
            .try_get::<Option<Value>, _>("addedMetrics")
            .ok()
            .flatten()
            .as_ref(),
    );
    added_metrics.extend(find_retired_reads(pool, connection.project_id, provider, now).await);
    let mut read = if provider == Some("gcp") {
        read_projects(GcpReadAsk {
            clouds,
            settings,
            state: &state,
            service_name: &service_name,
            connection_id: &connection_key,
            now,
            budget: &budget,
            added_metrics: &added_metrics,
        })
        .await?
    } else if provider == Some("azure") {
        let known = load_known(pool, connection.project_id, connection.connection_id)
            .await
            .map_err(|error| {
                store_failure("The connection's resources could not be read", error)
            })?;
        read_subscriptions(AzureReadAsk {
            clouds,
            settings,
            state: &state,
            known: &known,
            service_name: &service_name,
            connection_id: &connection_key,
            now,
            budget: &budget,
            added_metrics: &added_metrics,
        })
        .await?
    } else {
        read_aws(AwsReadAsk {
            held_regions: &held_regions(&linked),
            clouds,
            settings,
            state: &state,
            service_name: &service_name,
            connection_id: &connection_key,
            now,
            budget: &budget,
            added_metrics: &added_metrics,
            aws_stream_coverage: (!aws_coverage.is_empty()).then_some(&aws_coverage),
            aws_streamed_reading_sources: aws_streamed.as_ref().map(|loaded| &loaded.fresh_sources),
        })
        .await?
    };
    // The resources first, so their metrics land on rows with the cloud's names. An Azure read
    // lists the types it reads metrics of: what the inventory alone keeps is the inventory's.
    let lists_type = |resource_type: &str| provider != Some("azure") || is_read_type(resource_type);
    let synced = resource_sync::sync(
        pool,
        connection.project_id,
        connection.connection_id,
        &linked,
        &read.resources,
        &read.reported,
        &read.completely_listed_accounts,
        &lists_type,
    )
    .await
    .map_err(|error| store_failure("The connection's resources could not be kept", error))?;
    // What a stream delivered lately is the stream's to write (`CloudStreamedMetrics`): the
    // read leaves out the datapoints an AWS metric stream or Azure connection's event hubs write
    // in its place, and keeps them for the resources' readings below.
    let streamed = if streams {
        StreamedMetrics::of(stream_summary.as_ref(), now)
    } else {
        StreamedMetrics::default()
    };
    let mut points_left_to_streams: usize = 0;
    // A queue or topic a collector delivered lately is the collector's (`CloudCollectorQueues`):
    // the read leaves its series out of what it writes, per queue and per metric, and keeps them
    // for the resources' readings below.
    let messaging = split_messaging_metric_names(read.payloads.iter().map(MetricsPayload::to_json));
    let collector =
        find_read_collector_queues(clickhouse, connection.project_id, messaging, now).await;
    if let Some(warning) = &collector.1 {
        read.warnings.push(warning.clone());
    }
    let mut points_left_to_collectors: usize = 0;
    for payload in &read.payloads {
        let payload = payload.to_json();
        let (to_write, left_out) = without_streamed_metrics(&payload, &streamed, &aws_coverage);
        points_left_to_streams += left_out;
        let Some(to_write) = to_write else {
            continue;
        };
        let own = without_collector_queues(&to_write, &collector.0);
        points_left_to_collectors += own.left_out;
        let Some(to_write) = own.payload else {
            continue;
        };
        importer
            .import_metrics(connection.project_id, &connection_key, &to_write)
            .await
            .map_err(|error| store_failure("The metrics could not be written", error))?;
    }
    // What each resource's newest metrics say of it - its readings and the severity of what its
    // rules find - merging the read's payloads with any settled AWS streamed readings. Never
    // fails the read.
    readings::write_collected_with_streamed(
        pool,
        connection.project_id,
        connection.connection_id,
        readings::collect(read.payloads.iter().map(MetricsPayload::to_json)),
        aws_streamed
            .map(|loaded| loaded.readings)
            .unwrap_or_default(),
        now,
    )
    .await;
    read.points_written = read
        .points_written
        .saturating_sub(points_left_to_streams + points_left_to_collectors);
    Ok(AwsRead { read, synced })
}

/// Reads one AWS, Azure or Google Cloud connection (Node's `CloudConnectionPullRunner.run`): an
/// AWS account's resources and key metrics from CloudWatch, an Azure connection's from
/// Resource Manager and Azure Monitor, or a Google Cloud connection's from Cloud Monitoring,
/// kept and handed to the metrics ingest; then its costs; and records the outcome - when it
/// read, what it found, the error, where it got to and when it reads next. A read of the metrics
/// that the server's stop ended records only where it got to: the next one goes on a minute later.
pub(super) async fn read_resources_connection(
    pool: &PgPool,
    reading: &CloudReading,
    clouds: &Clouds,
    importer: &dyn ou_workers::TelemetryImporter,
    audit: Option<&dyn CloudAuditSink>,
    connection: CloudReadConnection<'_>,
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    let started = Instant::now();
    let end = ReadEnd::of_read(started, connection.job);
    let allowed = is_telemetry_allowed(pool, &reading.deps.env, connection.project_id).await;
    let is_allowed = match allowed {
        Ok(is_allowed) => is_allowed,
        // No answer, so not the plan's: the cloud was asked nothing and is asked an interval on.
        Err(error) => {
            tracing::error!(
                "Cloud connection {}: whether its project's plan has telemetry could not be read: {error}",
                connection.connection_id
            );
            let next = now + ChronoDuration::minutes(connection.interval_min.max(1));
            let failure = (
                OWN_DATABASE_NOT_READ_MESSAGE,
                failure_kind_word(FailureKind::Other),
            );
            record_failed_read_until(pool, connection, failure, next, started, now).await?;
            return Ok(());
        }
    };
    if !is_allowed {
        sqlx::query(
            r#"UPDATE "CloudConnection"
               SET "lastPulledAt" = $2, "lastError" = $3, "nextPullAt" = $4, "updatedAt" = $2
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(connection.connection_id)
        .bind(now)
        .bind(READ_NOT_IN_PLAN_MESSAGE)
        .bind(now + ChronoDuration::hours(RETRY_AFTER_PLAN_HOURS))
        .execute(pool)
        .await?;
        return Ok(());
    }
    let secrets_text: Option<String> = connection.row.try_get("secretsText").unwrap_or(None);
    let previous_secret = reading.deps.env.previous_encryption_secret();
    let settings = ConnectionSettings::from_row(
        connection.project_id,
        connection.connection_id,
        connection.provider,
        connection.config,
        secrets_text.as_deref().unwrap_or(""),
        connection.encryption_secret,
        previous_secret.as_deref(),
    );
    let outcome = match &settings {
        Ok(settings) => {
            run_aws_read(
                pool,
                clouds,
                reading.deps.clickhouse.as_ref(),
                reading.deps.cache.as_ref(),
                importer,
                connection,
                settings,
                now,
            )
            .await
        }
        Err(error) => Err(error.clone()),
    };
    let (AwsRead { read, synced }, settings) = match (outcome, settings) {
        (Ok(read), Ok(settings)) => (read, settings),
        (Err(_), _) if end.has_stopped() => return put_off(pool, connection, None, now).await,
        (Err(error), _) | (Ok(_), Err(error)) => {
            let kind = failure_kind_word(error.kind);
            record_failed_read(pool, connection, &error.message, kind, started, now).await?;
            return Ok(());
        }
    };
    if end.has_stopped() && !read.complete {
        let state = (!read.accounts.is_empty()).then_some(read.next_state);
        return put_off(pool, connection, state, now).await;
    }

    let mut warnings = read.warnings.clone();
    if synced.has_more {
        warnings.push(MORE_RESOURCES_WARNING.to_string());
    }

    // The inventory, on its own beat: every resource of the accounts, with its tags,
    // properties, relationships and endpoints. A refused credential fails the read.
    let mut state = read.next_state.clone();
    let lane = LaneAsk {
        pool,
        clouds,
        settings: &settings,
        provider: normalize_cloud_provider(connection.provider).unwrap_or_default(),
        project_id: connection.project_id,
        connection_id: connection.connection_id,
        now,
        end: &end,
    };
    let inventory = match run_inventory(&lane, &mut state).await {
        Ok(inventory) => inventory,
        Err(error) => {
            let kind = failure_kind_word(error.kind);
            record_failed_read(pool, connection, &error.message, kind, started, now).await?;
            return Ok(());
        }
    };
    warnings.extend(inventory.warnings.iter().cloned());
    // The project's budget refused new resources: said once, and not a reason to read again
    // within a minute.
    if synced.budget_reached
        || inventory
            .synced
            .as_ref()
            .is_some_and(|listed| listed.budget_reached)
    {
        warnings.push(resource_budget_warning());
    }

    // What changed, after the inventory: a just-listed resource is matched.
    let sink = ChangeSink {
        pool,
        claims: reading.deps.claims.as_deref(),
        cache: Some(reading.deps.cache.as_ref()),
        clickhouse: reading.deps.clickhouse.as_ref(),
    };
    let changes = match run_changes_with_audit(&lane, &sink, audit, &mut state).await {
        Ok(changes) => changes,
        Err(error) => {
            let kind = failure_kind_word(error.kind);
            record_failed_read(pool, connection, &error.message, kind, started, now).await?;
            return Ok(());
        }
    };
    warnings.extend(changes.warnings.iter().cloned());

    keep_read_accounts(pool, reading, connection, &read, &synced, &inventory, now).await;
    // Once what it saw of them is written: what this read can tell of each account.
    let provider = lane.provider;
    if let Err(error) = account_reads::keep(&mut state, provider, &settings, &read, &inventory, now)
    {
        tracing::error!(
            "Cloud connection {}: what its read can tell of its accounts could not be kept: {error}",
            connection.connection_id
        );
    }

    // What the accounts cost, on its own slower beat, once the accounts are known.
    let costs = read_costs(
        reading,
        connection.row,
        state,
        connection.connection_id,
        connection.project_id,
        connection.provider,
        connection.config,
        connection.encryption_secret,
        &read.accounts,
        connection.interval_min,
        now,
        &end,
    )
    .await;
    let state = match costs {
        CostsOutcome::Read {
            warnings: lane_warnings,
            state,
        } => {
            warnings.extend(lane_warnings);
            state
        }
        CostsOutcome::Refused(error) => {
            let kind = failure_kind_word(error.kind);
            record_failed_read(pool, connection, &error.message, kind, started, now).await?;
            return Ok(());
        }
    };

    // The project's apps tied to the cloud resources they run as again (#10407): an App Service
    // site or slot or a Container App an Azure read listed, an App Runner or ECS service an AWS
    // one did, is matched, and one it archived - gone from its account, or moved - lets its app
    // go. Never fails the read: the hourly sweep links again.
    link_platform_resources_safely(pool, connection.project_id, None).await;

    // What the connection holds after the last sync of this read; one with resources left to
    // add carries on within a minute.
    let listed = inventory.synced.as_ref();
    let held = listed.unwrap_or(&synced);
    let status =
        if read.complete && !synced.has_more && !listed.is_some_and(|listed| listed.has_more) {
            "success"
        } else {
            "partial"
        };
    warnings.truncate(SUMMARY_WARNINGS);
    let summary = json!({
        "status": status,
        "accounts": read.accounts,
        "resourceCount": held.resource_count,
        "resourceTypes": held.resource_types_json(),
        "regions": held.regions_json(),
        "newResources": synced.new_resources + listed.map_or(0, |listed| listed.new_resources),
        "archivedResources": synced.archived_resources
            + listed.map_or(0, |listed| listed.archived_resources),
        "pointsWritten": read.points_written,
        "changesRecorded": changes.recorded,
        "requestCount": read.request_count,
        "warnings": warnings,
        "durationMs": u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        "finishedAt": iso(Utc::now()),
    });
    sqlx::query(
        r#"UPDATE "CloudConnection"
           SET "lastPulledAt" = $2,
               "lastSuccessfulPullAt" = $2,
               "lastError" = NULL,
               "lastPullResult" = $3,
               "nextPullAt" = $4,
               "pullState" = $5,
               "updatedAt" = $2
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(connection.connection_id)
    .bind(now)
    .bind(summary)
    .bind(next_pull_at(now, connection.interval_min, status, None))
    .bind(Value::Object(state))
    .execute(pool)
    .await?;
    Ok(())
}

/// The connection's accounts, kept on every read (`CloudConnectionLanes.keepAccounts`): one row
/// for each account the read or the inventory reached, named after what its cloud calls it when
/// the inventory said, marked listed in full when the inventory listed it to its last page, and
/// each one's resources counted again when the inventory ran or the read added or archived any.
/// Never fails the read: what cannot be kept is logged.
pub(super) async fn keep_read_accounts(
    pool: &PgPool,
    reading: &CloudReading,
    connection: CloudReadConnection<'_>,
    read: &CloudReadResult,
    synced: &SyncResult,
    inventory: &InventoryLaneOutcome,
    now: DateTime<Utc>,
) {
    let name: String = connection
        .row
        .try_get::<Option<String>, _>("name")
        .ok()
        .flatten()
        .unwrap_or_default();
    let provider = normalize_cloud_provider(connection.provider).unwrap_or("aws");
    let finder = Finder {
        project_id: connection.project_id,
        connection_id: connection.connection_id,
        connection_name: &name,
        provider,
        base_url: &reading.base_url,
    };
    let names: BTreeMap<String, String> = inventory
        .accounts
        .iter()
        .filter_map(|account| {
            let name = account.name.as_deref()?;
            Some((account.account_id.to_lowercase(), name.to_string()))
        })
        .collect();
    let account_ids: Vec<String> = read
        .accounts
        .iter()
        .cloned()
        .chain(
            inventory
                .accounts
                .iter()
                .map(|account| account.account_id.clone()),
        )
        .collect();
    let listed_in_full: Vec<String> = inventory
        .listed_in_full
        .iter()
        .map(|account_id| account_id.trim().to_lowercase())
        .collect();
    let kept =
        keep_accounts_listed(pool, &finder, &account_ids, &names, &listed_in_full, now).await;
    if !inventory.ran && synced.new_resources == 0 && synced.archived_resources == 0 {
        return;
    }
    let rows = match load_account_rows(pool, connection.project_id, provider).await {
        Ok(rows) => rows,
        Err(error) => {
            tracing::error!(
                "Cloud connection {}: its accounts could not be read: {error}",
                connection.connection_id
            );
            return;
        }
    };
    for account_id in &kept {
        let Some(row) = rows.get(&account_id.to_lowercase()) else {
            continue;
        };
        if let Err(error) = refresh_account_summary(
            pool,
            connection.project_id,
            provider,
            row.id,
            &row.account_id,
        )
        .await
        {
            tracing::error!(
                "Cloud connection {}: account {account_id}'s resources could not be counted: {error}",
                connection.connection_id
            );
        }
    }
}

/// A read that failed, and is tried again when a failure of its kind is.
pub(super) async fn record_failed_read(
    pool: &PgPool,
    connection: CloudReadConnection<'_>,
    message: &str,
    failure_kind: &str,
    started: Instant,
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    let next = next_pull_at(now, connection.interval_min, "failed", Some(failure_kind));
    let failure = (message, failure_kind);
    record_failed_read_until(pool, connection, failure, next, started, now).await
}

/// A read that the server's stop ended goes on a minute later, from `state` where it got that far.
/// The connection goes on saying what it said before.
async fn put_off(
    pool: &PgPool,
    connection: CloudReadConnection<'_>,
    state: Option<Map<String, Value>>,
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"UPDATE "CloudConnection"
           SET "nextPullAt" = $2, "pullState" = COALESCE($3::jsonb, "pullState"), "updatedAt" = $4
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(connection.connection_id)
    .bind(next_pull_at(now, connection.interval_min, "partial", None))
    .bind(state.map(Value::Object))
    .bind(now)
    .execute(pool)
    .await?;
    Ok(())
}

/// A read that failed, by its message and kind, and is tried again at `next`: what the connection
/// held before stays on its list, the status says it failed, and its read state is left as it was.
async fn record_failed_read_until(
    pool: &PgPool,
    connection: CloudReadConnection<'_>,
    (message, failure_kind): (&str, &str),
    next: DateTime<Utc>,
    started: Instant,
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    let held = |key: &str| {
        connection
            .previous
            .and_then(|summary| summary.get(key))
            .cloned()
    };
    let summary = json!({
        "status": "failed",
        "accounts": held("accounts").filter(Value::is_array).unwrap_or_else(|| json!([])),
        "resourceCount": held("resourceCount").filter(Value::is_u64).unwrap_or_else(|| json!(0)),
        "resourceTypes": held("resourceTypes").filter(Value::is_array).unwrap_or_else(|| json!([])),
        "regions": held("regions").filter(Value::is_array).unwrap_or_else(|| json!([])),
        "newResources": 0,
        "archivedResources": 0,
        "pointsWritten": 0,
        "changesRecorded": 0,
        "requestCount": 0,
        "warnings": [],
        "failureKind": failure_kind,
        "durationMs": u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        "finishedAt": iso(Utc::now()),
    });
    sqlx::query(
        r#"UPDATE "CloudConnection"
           SET "lastPulledAt" = $2,
               "lastError" = $3,
               "lastPullResult" = $4,
               "nextPullAt" = $5,
               "updatedAt" = $2
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(connection.connection_id)
    .bind(now)
    .bind(message)
    .bind(summary)
    .bind(next)
    .execute(pool)
    .await?;
    Ok(())
}

/// Claims the device management connections whose read is due and queues their jobs, and
/// records for each how long since it was last read (`DeviceManagementScheduler`'s
/// `enqueueDueConnections`): so the alert of a connection nothing can read any more still
/// rises. One that was never scheduled has nothing due of it yet.
pub async fn enqueue_due_fleet_reads(
    pool: &PgPool,
    queue: &dyn WorkerQueueBackend,
    clickhouse: Option<&ClickHouseClient>,
    env: &EnvSource,
    deadline: &JobDeadline,
    now: DateTime<Utc>,
) -> Result<u64, sqlx::Error> {
    let due = sqlx::query(
        r#"SELECT "_id", "projectId", "name", "provider", "config", "createdAt",
             "lastSuccessfulPullAt", "lastError"
           FROM "DeviceManagementConnection"
           WHERE "deletedAt" IS NULL AND "isEnabled" = TRUE
             AND "nextPullAt" IS NOT NULL AND "nextPullAt" <= $1"#,
    )
    .bind(now)
    .fetch_all(pool)
    .await?;
    let queued = enqueue_due_connection_reads(pool, queue, &FLEET_DUE_READS, deadline, now)
        .await?
        .queued;
    let mut allowed: HashMap<Uuid, bool> = HashMap::new();
    let mut reads = Vec::new();
    for row in &due {
        let project_id: Uuid = row.try_get("projectId")?;
        let is_allowed = match allowed.get(&project_id) {
            Some(is_allowed) => *is_allowed,
            None => {
                let is_allowed = is_telemetry_allowed(pool, env, project_id).await?;
                allowed.insert(project_id, is_allowed);
                is_allowed
            }
        };
        if !is_allowed {
            continue;
        }
        let config: Option<Value> = row.try_get("config")?;
        let provider: String = row.try_get("provider")?;
        let connection = ReadConnection {
            owner: Owner {
                project_id,
                connection_id: row.try_get("_id")?,
            },
            name: row.try_get("name")?,
            provider: Provider::read(&provider),
            interval_minutes: settings::read_interval(config.as_ref()),
            created_at: row.try_get("createdAt")?,
            last_successful_read_at: row.try_get("lastSuccessfulPullAt")?,
        };
        reads.push((connection, ReadWent::Due(row.try_get("lastError")?)));
    }
    let recorded = match clickhouse {
        Some(clickhouse) => record_connection_reads(pool, clickhouse, &reads, now).await,
        None => Err("this server has no telemetry store.".to_string()),
    };
    if let Err(error) = recorded {
        tracing::error!(
            "Device management connections due for a read: how long since each last read could not be recorded for their alerts: {error}"
        );
    }
    Ok(queued)
}

/// Sweeps enabled Azure streaming connections (`LOWER("provider") = 'azure'`,
/// fixing the `'Azure'` casing bug in `domain_jobs.rs:537`!) and queues
/// `CloudStream:ReadEventHubs` onto `"Worker"` for each whose last read is over: one that still
/// waits or runs is the only one (`CloudStreamReader.jobOf`). Returns how many it queued.
pub async fn enqueue_due_azure_event_hubs(pool: &PgPool) -> Result<u64, sqlx::Error> {
    let queue = PgJobQueue::new(pool.clone());
    let mut cursor = Uuid::nil();
    let mut queued = 0u64;

    loop {
        let rows: Vec<(Uuid, Uuid)> = sqlx::query_as(
            r#"SELECT "_id", "projectId"
               FROM "CloudConnection"
               WHERE "deletedAt" IS NULL
                 AND "isEnabled" = TRUE
                 AND LOWER("provider") = 'azure'
                 AND "streamKeyCreatedAt" IS NOT NULL
                 AND "_id" > $1
               ORDER BY "_id" ASC
               LIMIT $2"#,
        )
        .bind(cursor)
        .bind(PAGE_SIZE)
        .fetch_all(pool)
        .await?;

        if rows.is_empty() {
            break;
        }
        let len = rows.len() as i64;
        for (id, project_id) in rows {
            cursor = id;
            let mut job = EnqueueJob::new(
                WORKER_QUEUE_NAME,
                json!({
                    "jobName": EVENT_HUBS_READ_ONE_JOB,
                    "data": {
                        "connectionId": id.to_string(),
                        "cloudConnectionId": id.to_string(),
                        "projectId": project_id.to_string(),
                    },
                }),
            );
            job.idempotency_key = Some(format!("cloud-stream-read-{id}"));
            if matches!(queue.enqueue(&job).await, Ok(Some(_))) {
                queued += 1;
            }
        }
        if len < PAGE_SIZE {
            break;
        }
    }
    Ok(queued)
}

/// What a read of an Azure connection's event hubs holds a project to (`isAdmitted`): a plan
/// with telemetry, then the ingest's own admission - not blocked, and taken by pay-as-you-go
/// billing.
pub(super) struct EventHubsAdmission<'a> {
    pub(super) pool: &'a PgPool,
    pub(super) deps: &'a ExecutorDeps,
    pub(super) importer: &'a dyn ou_workers::TelemetryImporter,
}

#[async_trait]
impl StreamAdmission for EventHubsAdmission<'_> {
    async fn is_admitted(&self, project_id: Uuid) -> Result<bool, String> {
        let is_allowed = is_telemetry_allowed(self.pool, &self.deps.env, project_id)
            .await
            .map_err(|error| {
                format!("Whether the project's plan has telemetry could not be read: {error}")
            })?;
        if !is_allowed {
            return Ok(false);
        }
        self.importer.admit(project_id).await
    }
}

/// What a read of connection `cid`'s event hubs did. While they hold more, the job goes back on
/// its queue and reads on: until it is done no other read of the connection is queued.
fn event_hubs_were_read(
    cid: Uuid,
    outcome: &CloudStreamReadOutcome,
) -> Result<JobExecutionResult, HandlerError> {
    // What it read is on the connection; the summary names no cloud data.
    let summary = format!(
        "{EVENT_HUBS_READ_ONE_JOB} {cid}: {}, {} events",
        outcome.status.as_str(),
        outcome.events
    );
    match outcome.read_on_after {
        Some(wait) => Err(HandlerError::NotItsTurn {
            wait,
            reason: format!("{summary}, and there are more"),
        }),
        None => Ok(JobExecutionResult {
            records_processed: u64::try_from(outcome.events).unwrap_or(u64::MAX),
            summary,
        }),
    }
}

pub(super) fn payload_connection_id(payload: &Value, alt_key: &str) -> Option<Uuid> {
    let data = payload.get("data").unwrap_or(payload);
    data.get("connectionId")
        .or_else(|| data.get(alt_key))
        .or_else(|| payload.get("connectionId"))
        .or_else(|| payload.get(alt_key))
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s.trim()).ok())
}

#[derive(Debug)]
pub(super) struct ConnectionReadsExecutor {
    pub(super) deps: ExecutorDeps,
    /// What a cloud connection's read reads with.
    pub(super) costs: CloudReading,
    /// Optional Cloud Audit Logs sink (`CloudAuditSecurityEvents`, wired by `ou-domain-platform`).
    pub(super) audit: Option<Arc<dyn CloudAuditSink>>,
}

#[async_trait]
impl DomainJobExecutor for ConnectionReadsExecutor {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let now = Utc::now();
        let enc_secret = self.deps.service.encryption_secret();

        match spec.name {
            CLOUD_READ_DUE_JOB => {
                let tick = enqueue_due_connection_reads(
                    &self.deps.pool,
                    &PgQueueBackend::new(self.deps.pool.clone()),
                    &CLOUD_DUE_READS,
                    &ctx.deadline,
                    now,
                )
                .await
                .map_err(failed)?;
                Ok(JobExecutionResult {
                    records_processed: tick.queued,
                    summary: format!("Queued {} due cloud connection read(s).", tick.queued),
                })
            }
            CLOUD_READ_ONE_JOB => {
                let Some(cid) = payload_connection_id(&ctx.payload, "cloudConnectionId") else {
                    return Ok(JobExecutionResult {
                        records_processed: 0,
                        summary: "Skipped CloudConnection:Read without valid connectionId."
                            .to_string(),
                    });
                };
                let ran = read_single_cloud_connection_with_audit(
                    &self.deps.pool,
                    cid,
                    enc_secret,
                    Some(&self.costs),
                    self.audit.as_deref(),
                    now,
                    &ctx.deadline_or_shutdown(),
                )
                .await
                .map_err(failed)?;
                Ok(JobExecutionResult {
                    records_processed: u64::from(ran),
                    summary: format!("Processed CloudConnection:Read for {cid}."),
                })
            }
            CONTROLLER_READ_DUE_JOB => {
                let tick = enqueue_due_connection_reads(
                    &self.deps.pool,
                    &PgQueueBackend::new(self.deps.pool.clone()),
                    &CONTROLLER_DUE_READS,
                    &ctx.deadline,
                    now,
                )
                .await
                .map_err(failed)?;
                Ok(JobExecutionResult {
                    records_processed: tick.queued,
                    summary: format!(
                        "Queued {} due network controller connection read(s).",
                        tick.queued
                    ),
                })
            }
            CONTROLLER_READ_ONE_JOB => {
                let Some(cid) =
                    payload_connection_id(&ctx.payload, "networkControllerConnectionId")
                else {
                    return Ok(JobExecutionResult {
                        records_processed: 0,
                        summary: "Skipped NetworkControllerConnection:Read without connectionId."
                            .to_string(),
                    });
                };
                let reader = ControllerReader {
                    pool: &self.deps.pool,
                    clickhouse: self.deps.clickhouse.as_ref(),
                    env: &self.deps.env,
                    meraki: None,
                };
                let deadline = ctx.deadline_or_shutdown();
                let outcome = reader.run(cid, now, &deadline).await.map_err(failed)?;
                Ok(match outcome {
                    ReadOutcome::Skipped => JobExecutionResult {
                        records_processed: 0,
                        summary: format!("Skipped NetworkControllerConnection:Read for {cid}."),
                    },
                    ReadOutcome::Stopped => JobExecutionResult {
                        records_processed: 0,
                        summary: format!(
                            "Stopped NetworkControllerConnection:Read for {cid} before it read anything: it is read in a minute."
                        ),
                    },
                    ReadOutcome::Ran(summary) => JobExecutionResult {
                        records_processed: summary.rows_written,
                        summary: format!(
                            "Read network controller connection {cid}: {}, {} row(s) of traffic stored.",
                            summary.status.as_str(),
                            summary.rows_written
                        ),
                    },
                })
            }
            MDM_READ_DUE_JOB => {
                let n = enqueue_due_fleet_reads(
                    &self.deps.pool,
                    &PgQueueBackend::new(self.deps.pool.clone()),
                    self.deps.clickhouse.as_ref(),
                    &self.deps.env,
                    &ctx.deadline,
                    now,
                )
                .await
                .map_err(failed)?;
                Ok(JobExecutionResult {
                    records_processed: n,
                    summary: format!("Queued {n} due device management connection read(s)."),
                })
            }
            MDM_READ_ONE_JOB => {
                let Some(cid) = payload_connection_id(&ctx.payload, "deviceManagementConnectionId")
                else {
                    return Ok(JobExecutionResult {
                        records_processed: 0,
                        summary: "Skipped DeviceManagementConnection:Read without connectionId."
                            .to_string(),
                    });
                };
                // `shouldBlockPrivateAddresses`: always on OneUptime Cloud.
                let blocks_private_addresses = self.deps.billing_enabled
                    || self.deps.env.parse_switch(
                        "DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES",
                        false,
                        false,
                        &mut Vec::new(),
                    );
                let reader = FleetReader {
                    pool: &self.deps.pool,
                    clickhouse: self.deps.clickhouse.as_ref(),
                    env: &self.deps.env,
                    transport: Arc::new(Guarded::new(blocks_private_addresses)),
                    longest_pause: None,
                };
                let deadline = ctx.deadline_or_shutdown();
                Ok(match reader.run(cid, now, &deadline).await.map_err(failed)? {
                    FleetOutcome::Skipped => JobExecutionResult {
                        records_processed: 0,
                        summary: format!("Skipped DeviceManagementConnection:Read for {cid}."),
                    },
                    FleetOutcome::Stopped => JobExecutionResult {
                        records_processed: 0,
                        summary: format!(
                            "Stopped DeviceManagementConnection:Read for {cid} before it had every device: it is read in a minute."
                        ),
                    },
                    FleetOutcome::Ran(summary) => JobExecutionResult {
                        records_processed: summary.device_count,
                        summary: format!(
                            "Read device management connection {cid}: {}, {} device(s).",
                            summary.status.as_str(),
                            summary.device_count
                        ),
                    },
                })
            }
            EVENT_HUBS_READ_DUE_JOB => {
                let n = enqueue_due_azure_event_hubs(&self.deps.pool)
                    .await
                    .map_err(failed)?;
                Ok(JobExecutionResult {
                    records_processed: n,
                    summary: format!("Queued {n} Azure Event Hubs streaming read(s)."),
                })
            }
            EVENT_HUBS_READ_ONE_JOB => {
                let Some(cid) = payload_connection_id(&ctx.payload, "cloudConnectionId") else {
                    return Ok(JobExecutionResult {
                        records_processed: 0,
                        summary: "Skipped CloudStream:ReadEventHubs without connectionId."
                            .to_string(),
                    });
                };
                let Some(importer) = self.deps.telemetry_importer.as_deref() else {
                    return Err(HandlerError::Failed(format!(
                        "{EVENT_HUBS_READ_ONE_JOB} hands what it reads to the telemetry ingest, which this process did not give the workers."
                    )));
                };
                let clouds = self
                    .costs
                    .clouds
                    .as_ref()
                    .map_err(|error| HandlerError::Failed(error.clone()))?;
                // `shouldBlockPrivateAddresses`: always on OneUptime Cloud.
                let connector = TlsKafkaConnector {
                    block_private: self.deps.billing_enabled
                        || self.deps.env.parse_switch(
                            "DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES",
                            false,
                            false,
                            &mut Vec::new(),
                        ),
                };
                let admission = EventHubsAdmission {
                    pool: &self.deps.pool,
                    deps: &self.deps,
                    importer,
                };
                let previous_secret = self.deps.env.previous_encryption_secret();
                let mail = self.deps.effective_mail_service();
                let reading = StreamReadDeps {
                    pool: &self.deps.pool,
                    clouds,
                    connector: &connector,
                    importer,
                    admission: &admission,
                    cache: self.deps.cache.as_ref(),
                    mail: Some(mail.as_ref()),
                    encryption_secret: enc_secret,
                    previous_encryption_secret: previous_secret.as_deref(),
                };
                event_hubs_were_read(cid, &read_azure(&reading, cid, now).await)
            }
            other => Ok(JobExecutionResult {
                records_processed: 0,
                summary: format!("Unhandled connection read job: {other}"),
            }),
        }
    }
}

/// Registers all Cloud, Meraki, MDM, and Azure Event Hubs job executors onto `registry`.
pub fn register_executors(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    let exec: Arc<dyn DomainJobExecutor> = Arc::new(ConnectionReadsExecutor {
        deps: deps.clone(),
        costs: CloudReading::of(deps),
        audit: None,
    });
    for job_name in [
        CLOUD_READ_DUE_JOB,
        CLOUD_READ_ONE_JOB,
        CONTROLLER_READ_DUE_JOB,
        CONTROLLER_READ_ONE_JOB,
        MDM_READ_DUE_JOB,
        MDM_READ_ONE_JOB,
        EVENT_HUBS_READ_DUE_JOB,
        EVENT_HUBS_READ_ONE_JOB,
    ] {
        registry.register_job(job_name, Arc::clone(&exec));
    }
}

/// Overrides [`CLOUD_READ_ONE_JOB`] on `registry` so every `CloudConnection:Read` hands its
/// accounts' audit records to `audit` while the project's Cloud audit logs are on.
pub fn register_cloud_read_executor_with_audit(
    registry: &mut DomainExecutorRegistry,
    deps: &ExecutorDeps,
    audit: Arc<dyn CloudAuditSink>,
) {
    let exec: Arc<dyn DomainJobExecutor> = Arc::new(ConnectionReadsExecutor {
        deps: deps.clone(),
        costs: CloudReading::of(deps),
        audit: Some(audit),
    });
    registry.register_job(CLOUD_READ_ONE_JOB, exec);
}

#[cfg(test)]
mod coverage_push_tests {
    use super::*;
    use crate::cloud_streams::reader::StreamReadStatus;
    use ou_workers::execution::JobDeadline;
    use ou_workers::queues::QueueName;
    use std::time::Duration;

    #[test]
    fn a_read_of_event_hubs_that_hold_more_goes_on_at_once() {
        let mut outcome = CloudStreamReadOutcome {
            status: StreamReadStatus::Read,
            events: 40,
            reason: None,
            read_on_after: Some(Duration::ZERO),
        };
        let more = event_hubs_were_read(Uuid::nil(), &outcome);
        assert!(
            matches!(&more, Err(HandlerError::NotItsTurn { wait, .. }) if wait.is_zero()),
            "{more:?}"
        );
        outcome.read_on_after = None;
        let done = event_hubs_were_read(Uuid::nil(), &outcome).map(|done| done.records_processed);
        assert_eq!(done.ok(), Some(40));
    }

    #[tokio::test]
    async fn connection_reads_runners_helpers_enqueues_and_executors_coverage_push(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Pure helpers: next_pull_at, store_failure, payload_connection_id, find_read_collector_queues
        let now = DateTime::parse_from_rfc3339("2026-12-18T10:00:00Z")?.with_timezone(&Utc);
        assert_eq!(
            next_pull_at(now, 10, "partial", None),
            now + ChronoDuration::minutes(CONTINUE_AFTER_MINUTES)
        );
        assert_eq!(
            next_pull_at(now, 0, "success", None),
            now + ChronoDuration::minutes(1)
        );
        assert_eq!(
            next_pull_at(now, 5, "failed", Some("authentication")),
            now + ChronoDuration::minutes(60)
        );
        assert_eq!(
            next_pull_at(now, 5, "failed", Some("other")),
            now + ChronoDuration::minutes(15)
        );
        let sf = store_failure("read", "io err");
        assert_eq!(sf.kind, FailureKind::Other);
        assert!(sf.message.contains("io err"));

        let sample_id = Uuid::new_v4();
        assert_eq!(
            payload_connection_id(
                &json!({"connectionId": sample_id.to_string()}),
                "cloudConnectionId"
            ),
            Some(sample_id)
        );
        assert_eq!(
            payload_connection_id(
                &json!({"cloudConnectionId": sample_id.to_string()}),
                "cloudConnectionId"
            ),
            Some(sample_id)
        );
        assert_eq!(payload_connection_id(&json!({}), "cloudConnectionId"), None);

        // find_read_collector_queues: empty payloads -> no warning; messaging metric without CH -> warning
        let (_, w_empty) = find_read_collector_queues(None, sample_id, Vec::new(), now).await;
        assert!(w_empty.is_none());
        let sb_payload = json!({
            "resourceMetrics": [{
                "scopeMetrics": [{
                    "metrics": [{
                        "name": "azure.servicebus.messages.active",
                        "gauge": {
                            "dataPoints": [{
                                "attributes": [
                                    {"key": "type", "value": {"stringValue": "Microsoft.ServiceBus/namespaces"}},
                                    {"key": "name", "value": {"stringValue": "ns-orders"}},
                                    {"key": "metadata_entityname", "value": {"stringValue": "orders"}}
                                ]
                            }]
                        }
                    }]
                }]
            }]
        });
        let (_, w_no_ch) = find_read_collector_queues(
            None,
            sample_id,
            split_messaging_metric_names([sb_payload]),
            now,
        )
        .await;
        assert_eq!(w_no_ch.as_deref(), Some(COLLECTOR_QUEUES_UNKNOWN_WARNING));

        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        ou_jobs::PgJobQueue::new(pool.clone())
            .ensure_schema()
            .await?;
        let service = Arc::new(ou_db_pg::PgService::new(
            Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
            ou_db_pg::PgServiceConfig::default(),
        ));
        let local_cache: Arc<dyn ou_cache::CacheBackend> =
            Arc::new(ou_cache::LocalCacheBackend::new(1000));

        // Telemetry ingestion turned off: no plan has telemetry.
        let mut deps_disabled =
            ExecutorDeps::new(pool.clone(), Arc::clone(&service), Arc::clone(&local_cache));
        deps_disabled.env = Arc::new(ou_config::EnvSource::from_pairs([(
            "DISABLE_TELEMETRY_INGESTION",
            "true",
        )]));
        assert!(!is_telemetry_allowed(&pool, &deps_disabled.env, sample_id).await?);

        let mut deps =
            ExecutorDeps::new(pool.clone(), Arc::clone(&service), Arc::clone(&local_cache));
        deps.env = Arc::new(ou_config::EnvSource::from_pairs([(
            "ENCRYPTION_SECRET",
            "",
        )]));
        let pid = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, 'ConnRun Proj', $2, NOW(), NOW(), 1)"#,
        )
        .bind(pid)
        .bind(format!("cr-{}", pid.simple()))
        .execute(&pool)
        .await?;
        assert!(is_telemetry_allowed(&pool, &deps.env, pid).await?);
        assert!(!is_telemetry_allowed(&pool, &deps.env, Uuid::new_v4()).await?);

        // Seed due CloudConnection (invalid provider config -> records failure cleanly), NetworkControllerConnection, DeviceManagementConnection
        let cloud_cid = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "CloudConnection" (
                   "_id", "projectId", "name", "provider", "secrets", "isEnabled",
                   "streamKeyCreatedAt", "nextPullAt", "createdAt", "updatedAt", "version"
               ) VALUES ($1, $2, 'AWS Bad', 'aws', '{}'::jsonb, TRUE, NOW(), NOW() - INTERVAL '10 minutes', NOW(), NOW(), 1)"#,
        )
        .bind(cloud_cid)
        .bind(pid)
        .execute(&pool)
        .await?;

        let mut reg = DomainExecutorRegistry::ported_only();
        register_executors(&mut reg, &deps);

        #[derive(Debug)]
        struct NoopAudit;
        #[async_trait::async_trait]
        impl CloudAuditSink for NoopAudit {
            async fn find_enabled_source(&self, _project_id: Uuid) -> Result<Option<Uuid>, String> {
                Ok(None)
            }
            async fn store(
                &self,
                _request: crate::cloud_reads::lanes::StoreAuditRecords,
            ) -> Result<crate::cloud_reads::lanes::CloudAuditStoreOutcome, String> {
                Ok(crate::cloud_reads::lanes::CloudAuditStoreOutcome::default())
            }
        }
        register_cloud_read_executor_with_audit(&mut reg, &deps, Arc::new(NoopAudit));

        let ctx_of = |job: &str, payload: Value| {
            WorkerJobContext::new(
                job,
                QueueName::Worker,
                payload,
                JobDeadline::with_timeout(Duration::from_secs(30)),
            )
        };
        let exec = ConnectionReadsExecutor {
            deps: deps.clone(),
            costs: CloudReading::of(&deps),
            audit: None,
        };
        let spec_of = |job: &str| {
            ou_workers::catalog::find_job_spec(job, false)
                .or_else(|| ou_workers::catalog::find_job_spec(job, true))
                .ok_or_else(|| format!("missing job spec: {job}"))
        };

        // Exercise all due-job branches & missing-id / missing-importer branches
        let r_cloud_due = exec
            .execute(
                spec_of(CLOUD_READ_DUE_JOB)?,
                &ctx_of(CLOUD_READ_DUE_JOB, json!({})),
            )
            .await?;
        assert!(r_cloud_due.records_processed >= 1);
        let _ = exec
            .execute(
                spec_of(CONTROLLER_READ_DUE_JOB)?,
                &ctx_of(CONTROLLER_READ_DUE_JOB, json!({})),
            )
            .await?;
        let _ = exec
            .execute(
                spec_of(MDM_READ_DUE_JOB)?,
                &ctx_of(MDM_READ_DUE_JOB, json!({})),
            )
            .await?;
        let _ = exec
            .execute(
                spec_of(EVENT_HUBS_READ_DUE_JOB)?,
                &ctx_of(EVENT_HUBS_READ_DUE_JOB, json!({})),
            )
            .await?;

        // Missing connectionId skips cleanly for all 4 single-connection jobs + unhandled arm
        for job in [
            CLOUD_READ_ONE_JOB,
            CONTROLLER_READ_ONE_JOB,
            MDM_READ_ONE_JOB,
            EVENT_HUBS_READ_ONE_JOB,
            "NetworkSite:RecomputeStaleRollups",
        ] {
            let r = exec.execute(spec_of(job)?, &ctx_of(job, json!({}))).await?;
            assert_eq!(r.records_processed, 0);
        }

        // CLOUD_READ_ONE_JOB without telemetry_importer falls back to connection probe; EVENT_HUBS_READ_ONE_JOB requires importer
        let r_fallback = exec
            .execute(
                spec_of(CLOUD_READ_ONE_JOB)?,
                &ctx_of(CLOUD_READ_ONE_JOB, json!({"connectionId": cloud_cid})),
            )
            .await?;
        assert_eq!(r_fallback.records_processed, 1);
        assert!(exec
            .execute(
                spec_of(EVENT_HUBS_READ_ONE_JOB)?,
                &ctx_of(
                    EVENT_HUBS_READ_ONE_JOB,
                    json!({"cloudConnectionId": cloud_cid})
                )
            )
            .await
            .is_err());
        // Controller & MDM single-connection jobs with nonexistent connectionId skip cleanly
        let _ = exec
            .execute(
                spec_of(CONTROLLER_READ_ONE_JOB)?,
                &ctx_of(
                    CONTROLLER_READ_ONE_JOB,
                    json!({"connectionId": Uuid::new_v4()}),
                ),
            )
            .await?;
        let _ = exec
            .execute(
                spec_of(MDM_READ_ONE_JOB)?,
                &ctx_of(MDM_READ_ONE_JOB, json!({"connectionId": Uuid::new_v4()})),
            )
            .await?;

        // With a NoopTelemetryImporter, CLOUD_READ_ONE_JOB runs read_resources_connection (and records failed read on unconfigured AWS creds)
        #[derive(Debug)]
        struct NoopImporter;
        #[async_trait::async_trait]
        impl ou_workers::TelemetryImporter for NoopImporter {
            async fn admit(&self, _project_id: Uuid) -> Result<bool, String> {
                Ok(true)
            }
            async fn import_metrics(
                &self,
                _project_id: Uuid,
                _source: &str,
                _payload: &Value,
            ) -> Result<usize, String> {
                Ok(0)
            }
            async fn import_logs(
                &self,
                _project_id: Uuid,
                _source: &str,
                _payload: &Value,
            ) -> Result<usize, String> {
                Ok(0)
            }
        }
        let mut deps_imp = deps.clone();
        deps_imp.telemetry_importer = Some(Arc::new(NoopImporter));
        let exec_imp = ConnectionReadsExecutor {
            deps: deps_imp.clone(),
            costs: CloudReading::of(&deps_imp),
            audit: None,
        };
        let r_one = exec_imp
            .execute(
                spec_of(CLOUD_READ_ONE_JOB)?,
                &ctx_of(CLOUD_READ_ONE_JOB, json!({"connectionId": cloud_cid})),
            )
            .await?;
        assert_eq!(r_one.records_processed, 1);
        let r_eh = exec_imp
            .execute(
                spec_of(EVENT_HUBS_READ_ONE_JOB)?,
                &ctx_of(
                    EVENT_HUBS_READ_ONE_JOB,
                    json!({"cloudConnectionId": cloud_cid}),
                ),
            )
            .await?;
        assert_eq!(r_eh.records_processed, 0);

        // And with telemetry disabled, read_resources_connection marks READ_NOT_IN_PLAN_MESSAGE
        let mut deps_imp_off = deps_disabled;
        deps_imp_off.telemetry_importer = Some(Arc::new(NoopImporter));
        let exec_off = ConnectionReadsExecutor {
            deps: deps_imp_off.clone(),
            costs: CloudReading::of(&deps_imp_off),
            audit: None,
        };
        let _ = exec_off
            .execute(
                spec_of(CLOUD_READ_ONE_JOB)?,
                &ctx_of(CLOUD_READ_ONE_JOB, json!({"connectionId": cloud_cid})),
            )
            .await?;
        let last_err: Option<String> =
            sqlx::query_scalar(r#"SELECT "lastError" FROM "CloudConnection" WHERE "_id" = $1"#)
                .bind(cloud_cid)
                .fetch_one(&pool)
                .await?;
        assert_eq!(last_err.as_deref(), Some(READ_NOT_IN_PLAN_MESSAGE));

        // EventHubsAdmission::is_admitted: delegates when telemetry is enabled, refuses when disabled
        let importer = NoopImporter;
        let adm_on = EventHubsAdmission {
            pool: &pool,
            deps: &deps_imp,
            importer: &importer,
        };
        assert!(adm_on.is_admitted(pid).await?);
        let adm_off = EventHubsAdmission {
            pool: &pool,
            deps: &deps_imp_off,
            importer: &importer,
        };
        assert!(!adm_off.is_admitted(pid).await?);
        Ok(())
    }
}
