use super::*;

// ============================================================================
// Project senders
// ============================================================================

/// One part's sending health (`ProjectSendingHealthUtil.readEntry`).
#[derive(Debug, Clone, Default)]
pub(super) struct SendingEntry {
    pub(super) last_failed_at: Option<DateTime<Utc>>,
    pub(super) failing_since: Option<DateTime<Utc>>,
    pub(super) last_failure: Option<String>,
    pub(super) error_code: Option<String>,
}

pub(super) fn read_sending_entry(value: &Value) -> SendingEntry {
    let Some(entry) = value.as_object() else {
        return SendingEntry::default();
    };
    SendingEntry {
        last_failed_at: read_date(entry.get("lastFailedAt")),
        failing_since: read_date(entry.get("failingSince")),
        last_failure: entry
            .get("lastFailure")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|failure| !failure.is_empty())
            .map(|failure| js_slice(failure, 500)),
        error_code: match entry.get("errorCode") {
            Some(Value::String(code)) => Some(code.trim().to_string()),
            Some(Value::Number(code)) => Some(code.to_string()),
            _ => None,
        }
        .filter(|code| !code.is_empty() && code.encode_utf16().count() <= 32),
    }
}

/// A sender's status over its parts (`ProjectSenderStatus`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct SenderStatus {
    /// Since when it has failed: its earliest failing part's.
    pub(super) failing_since: Option<DateTime<Utc>>,
    /// Its newest failure's words.
    pub(super) last_failure: Option<String>,
    /// Its newest failure's error code.
    pub(super) error_code: Option<String>,
    /// The parts failing.
    pub(super) failing_parts: Vec<&'static str>,
}

/// A sender's status over `parts` (`ProjectSendingHealthUtil.getStatus`): since when it has
/// failed, its newest failure, and the parts failing.
pub(super) fn sender_status(health: Option<&Value>, parts: &[&'static str]) -> SenderStatus {
    let mut failing_since: Option<DateTime<Utc>> = None;
    let mut newest: Option<SendingEntry> = None;
    let mut failing_parts = Vec::new();
    for part in parts {
        let entry = health
            .and_then(Value::as_object)
            .and_then(|health| health.get(*part))
            .filter(|value| value.is_object())
            .map(read_sending_entry)
            .unwrap_or_default();
        let Some(since) = entry.failing_since else {
            continue;
        };
        failing_parts.push(*part);
        if failing_since.is_none_or(|known| since < known) {
            failing_since = Some(since);
        }
        let is_newer = match &newest {
            None => true,
            Some(known) => match (known.last_failed_at, entry.last_failed_at) {
                (_, None) => known.last_failed_at.is_none(),
                (None, Some(_)) => true,
                (Some(a), Some(b)) => b >= a,
            },
        };
        if is_newer {
            newest = Some(entry);
        }
    }
    let (last_failure, error_code) = newest
        .map(|entry| (entry.last_failure, entry.error_code))
        .unwrap_or_default();
    SenderStatus {
        failing_since,
        last_failure,
        error_code,
        failing_parts,
    }
}

/// Which of a Twilio config's messages fail (`getTwilioFailing`).
pub(super) fn twilio_failing(
    failing_parts: &[&str],
    used_for: Option<&str>,
) -> Option<TwilioFailing> {
    if failing_parts.is_empty() {
        return None;
    }
    let sms = failing_parts.contains(&"sms");
    let call = failing_parts.contains(&"call");
    if failing_parts.contains(&"account") {
        return Some(match used_for {
            Some("SMS only") => TwilioFailing::Sms,
            Some("Calls only") => TwilioFailing::Calls,
            _ => TwilioFailing::SmsAndCalls,
        });
    }
    Some(if sms && call {
        TwilioFailing::SmsAndCalls
    } else if sms {
        TwilioFailing::Sms
    } else {
        TwilioFailing::Calls
    })
}

pub(super) async fn read_project_senders(
    pool: &PgPool,
    project: Uuid,
) -> Result<Vec<ProjectSenderFact>, DomainError> {
    let mut senders = Vec::new();
    let twilio = sqlx::query(
        r#"SELECT "_id"::text AS "id", "name", "usedFor", "sendingHealth"
           FROM "ProjectCallSMSConfig" WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC, "_id" ASC LIMIT $2"#,
    )
    .bind(project)
    .bind(LIMIT_PER_PROJECT)
    .fetch_all(pool)
    .await
    .map_err(failed("the project's own Twilio configs"))?;
    for row in &twilio {
        let health = json(row, "sendingHealth");
        let status = sender_status(health.as_ref(), &["account", "sms", "call"]);
        let failing = twilio_failing(&status.failing_parts, text(row, "usedFor").as_deref());
        let (Some(failing), Some(since)) = (failing, status.failing_since) else {
            continue;
        };
        senders.push(ProjectSenderFact {
            id: id(row, "id"),
            name: text(row, "name").unwrap_or_default(),
            kind: RecordKind::ProjectCallSMSConfig,
            failing: failing.as_str().to_string(),
            failing_since: super::super::model::iso(since),
            last_failure: status.last_failure,
            error_code: status.error_code,
        });
    }
    let smtp = sqlx::query(
        r#"SELECT "_id"::text AS "id", "name", "sendingHealth"
           FROM "ProjectSMTPConfig" WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC, "_id" ASC LIMIT $2"#,
    )
    .bind(project)
    .bind(LIMIT_PER_PROJECT)
    .fetch_all(pool)
    .await
    .map_err(failed("the project's own mail servers"))?;
    for row in &smtp {
        let health = json(row, "sendingHealth");
        let status = sender_status(health.as_ref(), &["email"]);
        let Some(since) = status.failing_since else {
            continue;
        };
        senders.push(ProjectSenderFact {
            id: id(row, "id"),
            name: text(row, "name").unwrap_or_default(),
            kind: RecordKind::ProjectSmtpConfig,
            failing: String::new(),
            failing_since: super::super::model::iso(since),
            last_failure: status.last_failure,
            error_code: status.error_code,
        });
    }
    Ok(senders)
}

// ============================================================================
// Status pages and custom domains
// ============================================================================

pub(super) async fn read_status_pages(
    pool: &PgPool,
    project: Uuid,
) -> Result<Vec<StatusPageFact>, DomainError> {
    let pages = sqlx::query(
        r#"SELECT "_id"::text AS "id", "name", "isArchived" FROM "StatusPage"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC, "_id" ASC LIMIT $2"#,
    )
    .bind(project)
    .bind(LIMIT_PER_PROJECT)
    .fetch_all(pool)
    .await
    .map_err(failed("the status pages"))?;
    let live: Vec<&PgRow> = pages
        .iter()
        .filter(|row| !flag(row, "isArchived").unwrap_or(false) && !id(row, "id").is_empty())
        .collect();
    if live.is_empty() {
        return Ok(Vec::new());
    }
    let counts: HashMap<String, i64> = sqlx::query_as::<_, (Option<String>, i64)>(
        r#"SELECT "statusPageId"::text, COUNT(*) FROM "StatusPageResource"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL GROUP BY "statusPageId""#,
    )
    .bind(project)
    .fetch_all(pool)
    .await
    .map_err(failed("the status pages' resources"))?
    .into_iter()
    .filter_map(|(page, count)| page.map(|page| (page, count)))
    .collect();
    Ok(live
        .into_iter()
        .map(|row| {
            let page = id(row, "id");
            StatusPageFact {
                resource_count: counts
                    .get(&page)
                    .and_then(|count| usize::try_from(*count).ok())
                    .unwrap_or(0),
                name: text(row, "name").unwrap_or_default(),
                id: page,
            }
        })
        .collect())
}

/// A status page domain's notice that its free certificate is ending
/// (`certificateNoticeOf` of `CustomDomainCertificateNoticeUtil.parse`).
pub(super) fn certificate_notice(value: Option<&Value>) -> Option<DomainCertificateNoticeFact> {
    let notice = value?.as_object()?;
    let reason = match notice.get("state").and_then(Value::as_str)? {
        "renewal-failing" => CertificateEndingReason::RenewalFailing,
        "cname-removed" => CertificateEndingReason::CnameRemoved,
        "uploaded-expires-soon" | "uploaded-expires-this-week" => return None,
        _ => return None,
    };
    let why = notice.get("reason").and_then(Value::as_str)?;
    let stops_working_at = js_date_of(notice.get("stopsWorkingAt"))?;
    js_date_of(notice.get("foundAt"))?;
    Some(DomainCertificateNoticeFact {
        reason,
        why: why.to_string(),
        stops_working_at: super::super::model::iso(stops_working_at),
    })
}

/// `toDate` of the notice: a moment of a string or a number, none for a falsy one.
pub(super) fn js_date_of(value: Option<&Value>) -> Option<DateTime<Utc>> {
    match value? {
        Value::String(text) if !text.is_empty() => parse_js_date(text),
        Value::Number(number) => number
            .as_f64()
            .filter(|ms| *ms != 0.0 && ms.is_finite())
            .and_then(|ms| DateTime::<Utc>::from_timestamp_millis(ms.trunc() as i64)),
        _ => None,
    }
}

pub(super) async fn read_domains(
    pool: &PgPool,
    project: Uuid,
    parent: DomainParent,
) -> Result<Vec<DomainFact>, DomainError> {
    let (table, parent_table, parent_column, notice) = match parent {
        DomainParent::StatusPage => (
            "StatusPageDomain",
            "StatusPage",
            "statusPageId",
            r#", d."certificateNotice""#,
        ),
        DomainParent::Dashboard => ("DashboardDomain", "Dashboard", "dashboardId", ""),
        DomainParent::Form => ("FormDomain", "Form", "formId", ""),
    };
    let sql = format!(
        r#"SELECT d."_id"::text AS "id", d."fullDomain", d."{parent_column}"::text AS "parentId",
                  p."name" AS "parentName", d."isCnameVerified", d."isCustomCertificate",
                  d."customCertificateExpiresAt", d."createdAt"{notice}
           FROM "{table}" d
           LEFT JOIN "{parent_table}" p ON p."_id" = d."{parent_column}" AND p."deletedAt" IS NULL
           WHERE d."projectId" = $1 AND d."deletedAt" IS NULL
           ORDER BY d."createdAt" DESC, d."_id" ASC LIMIT $2"#
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(project)
        .bind(LIMIT_PER_PROJECT)
        .fetch_all(pool)
        .await
        .map_err(failed("the custom domains"))?;
    Ok(rows
        .iter()
        .filter(|row| !id(row, "id").is_empty() && !id(row, "parentId").is_empty())
        .map(|row| DomainFact {
            parent,
            id: id(row, "id"),
            full_domain: text(row, "fullDomain").unwrap_or_default(),
            parent_id: id(row, "parentId"),
            parent_name: text(row, "parentName").unwrap_or_default(),
            is_cname_verified: flag(row, "isCnameVerified").unwrap_or(false),
            created_at: moment(row, "createdAt"),
            is_custom_certificate: flag(row, "isCustomCertificate").unwrap_or(false),
            uploaded_certificate_expires_at: moment(row, "customCertificateExpiresAt"),
            certificate: None,
            certificate_notice: if parent == DomainParent::StatusPage {
                certificate_notice(json(row, "certificateNotice").as_ref())
            } else {
                None
            },
        })
        .collect())
}

/// Node's `normalizeDomain`: trimmed, lower case, without trailing dots.
pub(super) fn normalize_domain(domain: &str) -> String {
    let mut name = domain.trim().to_ascii_lowercase();
    while name.ends_with('.') {
        name.pop();
    }
    name
}

/// Whether a domain's free certificate is looked up (`needsLookup`).
pub(super) fn needs_lookup(domain: &DomainFact) -> bool {
    domain.is_cname_verified && !domain.is_custom_certificate && !domain.full_domain.is_empty()
}

/// Each name's certificate expiry and whether its last order failed
/// (`CertificateOrder.getCertificateStates`).
pub(super) async fn certificate_states(
    pool: &PgPool,
    cache: Option<&Arc<dyn ou_cache::CacheBackend>>,
    names: &[String],
) -> Result<HashMap<String, (Option<DateTime<Utc>>, bool)>, DomainError> {
    let expiries: HashMap<String, DateTime<Utc>> = sqlx::query_as::<_, (String, DateTime<Utc>)>(
        r#"SELECT LOWER("domain"), "expiresAt" FROM "AcmeCertificate"
           WHERE LOWER("domain") = ANY($1) AND "deletedAt" IS NULL AND "expiresAt" IS NOT NULL"#,
    )
    .bind(names)
    .fetch_all(pool)
    .await
    .map_err(failed("the custom domains' certificates"))?
    .into_iter()
    .map(|(domain, expires)| (normalize_domain(&domain), expires))
    .collect();
    // `CertificateOrderFailures.get`: one failed read reads none.
    let mut failed_orders: HashSet<String> = HashSet::new();
    if let Some(cache) = cache {
        for name in names {
            match cache
                .get(&format!("{ORDER_FAILURE_KEY_PREFIX}{name}"))
                .await
            {
                Ok(Some(value)) => {
                    let failure: Option<Value> = serde_json::from_str(&value).ok();
                    let error = failure
                        .as_ref()
                        .and_then(|failure| failure.get("error"))
                        .and_then(Value::as_str);
                    let failed_at = failure
                        .as_ref()
                        .and_then(|failure| failure.get("failedAt"))
                        .and_then(|at| js_date_of(Some(at)));
                    if error.is_some_and(|error| !error.is_empty()) && failed_at.is_some() {
                        failed_orders.insert(name.clone());
                    }
                }
                Ok(None) => {}
                Err(error) => {
                    tracing::error!("Could not read the failed certificate orders: {error}");
                    failed_orders.clear();
                    break;
                }
            }
        }
    }
    Ok(names
        .iter()
        .map(|name| {
            (
                name.clone(),
                (expiries.get(name).copied(), failed_orders.contains(name)),
            )
        })
        .collect())
}

/// The free certificates of the domains that have one ordered (`attachCustomDomainCertificates`).
pub(super) async fn attach_certificates(
    pool: &PgPool,
    settings: &SetupHealthSettings,
    domains: &mut [&mut Vec<DomainFact>],
) {
    let asked: Vec<String> = domains
        .iter()
        .flat_map(|list| list.iter())
        .filter(|domain| needs_lookup(domain))
        .map(|domain| normalize_domain(&domain.full_domain))
        .filter(|name| !name.is_empty())
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let any_asked = domains
        .iter()
        .flat_map(|list| list.iter())
        .any(needs_lookup);
    if !any_asked || !settings.issues_free_custom_domain_certificates {
        return;
    }
    let Some(states) = attempt(
        "the custom domains' certificates",
        async {
            certificate_states(pool, settings.cache.as_ref(), &asked)
                .await
                .map(Some)
        },
        None,
    )
    .await
    else {
        return;
    };
    for list in domains.iter_mut() {
        for domain in list.iter_mut().filter(|domain| needs_lookup(domain)) {
            let (expires_at, has_order_failed) = states
                .get(&normalize_domain(&domain.full_domain))
                .copied()
                .unwrap_or((None, false));
            domain.certificate = Some(DomainCertificateFact {
                expires_at,
                has_order_failed,
            });
        }
    }
}

// ============================================================================
// Owners, workspaces, telemetry, ingestion keys
// ============================================================================

pub(super) async fn read_owners(
    pool: &PgPool,
    state: &IncidentsDomainState,
    project: Uuid,
) -> Result<OwnersFact, DomainError> {
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: state.encryption_secret.clone(),
            ..PgServiceConfig::without_key()
        },
    );
    let owners = ou_db_pg::project_people::owners(&service, project)
        .await
        .map_err(|error| {
            DomainError::Internal(format!("Setup Health could not read the owners: {error}"))
        })?;
    let members: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(DISTINCT "userId") FROM "TeamMember"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "hasAcceptedInvitation" = true
             AND "userId" IS NOT NULL"#,
    )
    .bind(project)
    .fetch_one(pool)
    .await
    .map_err(failed("the project's members"))?;
    Ok(OwnersFact {
        owner_count: owners.len(),
        member_count: usize::try_from(members).unwrap_or(0),
    })
}

/// A workspace type as people read it (`getWorkspaceTypeDisplayName`).
pub(super) fn workspace_name(workspace_type: &str) -> String {
    match workspace_type {
        "MicrosoftTeams" => "Microsoft Teams".to_string(),
        other => other.to_string(),
    }
}

pub(super) async fn read_workspaces(
    pool: &PgPool,
    project: Uuid,
) -> Result<Vec<WorkspaceFact>, DomainError> {
    let tokens = sqlx::query(
        r#"SELECT "_id"::text AS "id", "workspaceType", "brokenSince", "brokenReason"
           FROM "WorkspaceProjectAuthToken" WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC, "_id" ASC LIMIT $2"#,
    )
    .bind(project)
    .bind(LIMIT_PER_PROJECT)
    .fetch_all(pool)
    .await
    .map_err(failed("the chat workspaces"))?;
    let mut connected: Vec<String> = Vec::new();
    for token in &tokens {
        if let Some(kind) = text(token, "workspaceType").filter(|kind| !kind.is_empty()) {
            if !connected.contains(&kind) {
                connected.push(kind);
            }
        }
    }
    if connected.is_empty() {
        return Ok(Vec::new());
    }
    let rules: Vec<Option<String>> = sqlx::query_scalar(
        r#"SELECT "workspaceType" FROM "WorkspaceNotificationRule"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL LIMIT $2"#,
    )
    .bind(project)
    .bind(LIMIT_PER_PROJECT)
    .fetch_all(pool)
    .await
    .map_err(failed("the notification rules"))?;
    Ok(connected
        .into_iter()
        .map(|workspace_type| {
            let connections: Vec<&PgRow> = tokens
                .iter()
                .filter(|token| text(token, "workspaceType").as_deref() == Some(&workspace_type))
                .collect();
            let broken = connections
                .iter()
                .find(|token| moment(token, "brokenSince").is_some());
            let connection = broken.or(connections.first());
            WorkspaceFact {
                workspace_name: workspace_name(&workspace_type),
                rule_count: rules
                    .iter()
                    .filter(|rule| rule.as_deref() == Some(&workspace_type))
                    .count(),
                connection_id: connection
                    .map(|token| id(token, "id"))
                    .filter(|id| !id.is_empty()),
                broken_since: broken
                    .and_then(|token| moment(token, "brokenSince"))
                    .map(super::super::model::iso),
                broken_reason: broken
                    .and_then(|token| text(token, "brokenReason"))
                    .filter(|reason| !reason.is_empty()),
                workspace_type,
            }
        })
        .collect())
}

pub(super) async fn read_broken_workspace_rules(
    pool: &PgPool,
    project: Uuid,
) -> Result<Vec<WorkspaceRuleFact>, DomainError> {
    let rows = sqlx::query(
        r#"SELECT "_id"::text AS "id", "name", "workspaceType", "brokenSince", "brokenReason"
           FROM "WorkspaceNotificationRule"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "brokenSince" IS NOT NULL
           ORDER BY "createdAt" DESC, "_id" ASC LIMIT $2"#,
    )
    .bind(project)
    .bind(LIMIT_PER_PROJECT)
    .fetch_all(pool)
    .await
    .map_err(failed(
        "the notification rules whose channel refused their posts",
    ))?;
    Ok(rows
        .iter()
        .filter_map(|row| {
            let rule = id(row, "id");
            let since = moment(row, "brokenSince")?;
            let workspace_type = text(row, "workspaceType").filter(|kind| !kind.is_empty())?;
            if rule.is_empty() {
                return None;
            }
            Some(WorkspaceRuleFact {
                id: rule,
                name: text(row, "name").unwrap_or_default(),
                workspace_type,
                broken_since: super::super::model::iso(since),
                broken_reason: text(row, "brokenReason").filter(|reason| !reason.is_empty()),
            })
        })
        .collect())
}

pub(super) async fn read_receives_telemetry(
    pool: &PgPool,
    project: Uuid,
) -> Result<bool, DomainError> {
    let milestones: Vec<&str> = TELEMETRY_MILESTONES.to_vec();
    sqlx::query_scalar(
        r#"SELECT EXISTS (SELECT 1 FROM "ProjectMilestone"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "reachedAt" IS NOT NULL
             AND "milestone" = ANY($2))"#,
    )
    .bind(project)
    .bind(&milestones)
    .fetch_one(pool)
    .await
    .map_err(failed("the activation milestones"))
}

pub(super) async fn read_ingestion_keys(
    pool: &PgPool,
    project: Uuid,
) -> Result<Vec<IngestionKeyFact>, DomainError> {
    let rows = sqlx::query(
        r#"SELECT "_id"::text AS "id", "name", "createdAt", "lastUsedAt", "isEnabled", "expiresAt"
           FROM "TelemetryIngestionKey" WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC, "_id" ASC LIMIT $2"#,
    )
    .bind(project)
    .bind(LIMIT_PER_PROJECT)
    .fetch_all(pool)
    .await
    .map_err(failed("the ingestion keys"))?;
    Ok(rows
        .iter()
        .filter(|row| !id(row, "id").is_empty())
        .map(|row| IngestionKeyFact {
            id: id(row, "id"),
            name: text(row, "name").unwrap_or_default(),
            created_at: moment(row, "createdAt"),
            last_used_at: moment(row, "lastUsedAt"),
            is_disabled: flag(row, "isEnabled") == Some(false),
            expires_at: moment(row, "expiresAt"),
        })
        .collect())
}

// ============================================================================
// The fleet
// ============================================================================

pub(super) async fn read_probes(
    pool: &PgPool,
    project: Uuid,
) -> Result<Vec<ProbeFact>, DomainError> {
    let rows = sqlx::query(
        r#"SELECT "_id"::text AS "id", "name", "connectionStatus", "reportedVersion", "lastAlive"
           FROM "Probe"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "isGlobalProbe" = false
           ORDER BY "createdAt" DESC, "_id" ASC LIMIT $2"#,
    )
    .bind(project)
    .bind(LIMIT_PER_PROJECT)
    .fetch_all(pool)
    .await
    .map_err(failed("the custom probes"))?;
    Ok(rows
        .iter()
        .filter(|row| !id(row, "id").is_empty())
        .map(|row| ProbeFact {
            id: id(row, "id"),
            name: text(row, "name").unwrap_or_default(),
            is_disconnected: text(row, "connectionStatus").as_deref() == Some("disconnected"),
            reported_version: text(row, "reportedVersion").filter(|value| !value.is_empty()),
            last_alive: moment(row, "lastAlive"),
        })
        .collect())
}

pub(super) async fn read_runners(
    pool: &PgPool,
    project: Uuid,
) -> Result<Vec<RunnerFact>, DomainError> {
    let rows = sqlx::query(
        r#"SELECT "_id"::text AS "id", "name", "connectionStatus", "agentVersion"
           FROM "Runner"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "isGlobalRunner" = false
           ORDER BY "createdAt" DESC, "_id" ASC LIMIT $2"#,
    )
    .bind(project)
    .bind(LIMIT_PER_PROJECT)
    .fetch_all(pool)
    .await
    .map_err(failed("the project runners"))?;
    Ok(rows
        .iter()
        .filter(|row| !id(row, "id").is_empty())
        .map(|row| RunnerFact {
            id: id(row, "id"),
            name: text(row, "name").unwrap_or_default(),
            is_disconnected: text(row, "connectionStatus").as_deref() == Some("disconnected"),
            agent_version: text(row, "agentVersion").filter(|value| !value.is_empty()),
        })
        .collect())
}

pub(super) async fn read_collector_resources(
    pool: &PgPool,
    project: Uuid,
    kind: RecordKind,
) -> Result<Vec<CollectorResourceFact>, DomainError> {
    let (table, identifier, what) = match kind {
        RecordKind::KubernetesCluster => (
            "KubernetesCluster",
            "clusterIdentifier",
            "the Kubernetes clusters",
        ),
        RecordKind::DockerHost => ("DockerHost", "hostIdentifier", "the Docker hosts"),
        _ => ("Host", "hostIdentifier", "the hosts"),
    };
    let sql = format!(
        r#"SELECT "_id"::text AS "id", "name", "{identifier}" AS "identifier",
                  "otelCollectorStatus", "agentVersion", "isArchived"
           FROM "{table}" WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC, "_id" ASC LIMIT $2"#
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(project)
        .bind(LIMIT_PER_PROJECT)
        .fetch_all(pool)
        .await
        .map_err(failed(what))?;
    Ok(rows
        .iter()
        .filter(|row| !flag(row, "isArchived").unwrap_or(false) && !id(row, "id").is_empty())
        .map(|row| CollectorResourceFact {
            id: id(row, "id"),
            name: text(row, "name").unwrap_or_default(),
            kind,
            is_disconnected: text(row, "otelCollectorStatus").as_deref() == Some("disconnected"),
            agent_version: text(row, "agentVersion").filter(|value| !value.is_empty()),
            identifier: text(row, "identifier").filter(|value| !value.is_empty()),
        })
        .collect())
}

pub(super) async fn read_connections(
    pool: &PgPool,
    project: Uuid,
    kind: RecordKind,
) -> Result<Vec<ConnectionFact>, DomainError> {
    let (table, error_column, what) = match kind {
        RecordKind::SecurityEventConnection => (
            "SecurityEventConnection",
            "lastError",
            "the security event connections",
        ),
        RecordKind::SecurityEventDestination => (
            "SecurityEventDestination",
            "lastError",
            "the SIEM destinations",
        ),
        RecordKind::DataBiConnection => (
            "DataBiConnection",
            "lastSyncError",
            "the data BI connections",
        ),
        _ => ("CloudConnection", "lastError", "the cloud connections"),
    };
    let sql = format!(
        r#"SELECT "_id"::text AS "id", "name", "isEnabled", "{error_column}" AS "lastError"
           FROM "{table}" WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC, "_id" ASC LIMIT $2"#
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(project)
        .bind(LIMIT_PER_PROJECT)
        .fetch_all(pool)
        .await
        .map_err(failed(what))?;
    Ok(rows
        .iter()
        .filter(|row| !id(row, "id").is_empty())
        .map(|row| ConnectionFact {
            id: id(row, "id"),
            name: text(row, "name").unwrap_or_default(),
            kind,
            is_enabled: flag(row, "isEnabled") != Some(false),
            last_error: text(row, "lastError")
                .map(|error| error.trim().to_string())
                .filter(|error| !error.is_empty()),
        })
        .collect())
}

/// What reports into the project, of the products it uses (`readFleet`).
pub(super) async fn read_fleet(
    pool: &PgPool,
    project: Uuid,
    settings: &SetupHealthSettings,
    active: Option<&HashSet<ProductKey>>,
) -> FleetFacts {
    let mut fleet = FleetFacts {
        server_version: settings
            .app_version
            .clone()
            .filter(|version| !version.is_empty()),
        host_collector_latest_version: Some(HOST_COLLECTOR_PINNED_VERSION.to_string()),
        ..FleetFacts::default()
    };
    let Some(active) = active else {
        return fleet;
    };
    let is = |product: ProductKey| active.contains(&product);
    if is(ProductKey::Monitors) || is(ProductKey::Network) {
        fleet.probes = attempt("the custom probes", read_probes(pool, project), Vec::new()).await;
    }
    if is(ProductKey::Runbooks) || is(ProductKey::Kubernetes) || is(ProductKey::Code) {
        fleet.runners = attempt(
            "the project runners",
            read_runners(pool, project),
            Vec::new(),
        )
        .await;
    }
    if is(ProductKey::Hosts) {
        let hosts = read_collector_resources(pool, project, RecordKind::Host);
        fleet
            .resources
            .extend(attempt("the hosts", hosts, Vec::new()).await);
    }
    if is(ProductKey::Kubernetes) {
        let clusters = read_collector_resources(pool, project, RecordKind::KubernetesCluster);
        fleet
            .resources
            .extend(attempt("the Kubernetes clusters", clusters, Vec::new()).await);
    }
    if is(ProductKey::Docker) {
        let hosts = read_collector_resources(pool, project, RecordKind::DockerHost);
        fleet
            .resources
            .extend(attempt("the Docker hosts", hosts, Vec::new()).await);
    }
    if is(ProductKey::Cloud) {
        let found = read_connections(pool, project, RecordKind::CloudConnection);
        fleet
            .connections
            .extend(attempt("the cloud connections", found, Vec::new()).await);
    }
    if is(ProductKey::SecurityEvents) {
        let found = read_connections(pool, project, RecordKind::SecurityEventConnection);
        fleet
            .connections
            .extend(attempt("the security event connections", found, Vec::new()).await);
        let found = read_connections(pool, project, RecordKind::SecurityEventDestination);
        fleet
            .connections
            .extend(attempt("the SIEM destinations", found, Vec::new()).await);
    }
    if is(ProductKey::DataObservability) {
        let found = read_connections(pool, project, RecordKind::DataBiConnection);
        fleet
            .connections
            .extend(attempt("the data BI connections", found, Vec::new()).await);
    }
    fleet
}

// ============================================================================
// Dismissals
// ============================================================================

/// The findings somebody dismissed in the project (`readDismissals`).
pub(crate) async fn read_dismissals(
    pool: &PgPool,
    project: Uuid,
) -> Result<Vec<Dismissal>, DomainError> {
    let rows = sqlx::query(
        r#"SELECT d."_id"::text AS "id", d."recommendationId", d."resourceType",
                  d."resourceId"::text AS "resourceId", d."dismissalReason", d."createdAt",
                  u."name" AS "byName", u."email" AS "byEmail"
           FROM "RecommendationDismissal" d
           LEFT JOIN "User" u ON u."_id" = d."createdByUserId" AND u."deletedAt" IS NULL
           WHERE d."projectId" = $1 AND d."deletedAt" IS NULL
             AND d."recommendationType" = 'SetupHealth'
           ORDER BY d."createdAt" DESC, d."_id" ASC LIMIT $2"#,
    )
    .bind(project)
    .bind(LIMIT_PER_PROJECT)
    .fetch_all(pool)
    .await
    .map_err(failed("the dismissed findings"))?;
    Ok(rows
        .iter()
        .map(|row| Dismissal {
            id: id(row, "id"),
            recommendation_id: text(row, "recommendationId").unwrap_or_default(),
            resource_type: text(row, "resourceType").unwrap_or_default(),
            resource_id: id(row, "resourceId"),
            reason: text(row, "dismissalReason").unwrap_or_default(),
            dismissed_by_name: text(row, "byName")
                .filter(|name| !name.is_empty())
                .or_else(|| text(row, "byEmail"))
                .unwrap_or_default(),
            dismissed_at: moment(row, "createdAt").map(super::super::model::iso),
        })
        .collect())
}

// ============================================================================
// Every fact
// ============================================================================

/// Every fact of the project (`readFacts`).
pub(crate) async fn read_facts(
    pool: &PgPool,
    state: &IncidentsDomainState,
    settings: &SetupHealthSettings,
    project: Uuid,
) -> Result<Facts, DomainError> {
    let now = state.clock.now();
    let monitors = read_monitors(pool, project).await?;
    let policies = read_policies(pool, project).await?;
    let readiness = attempt(
        "on-call readiness",
        async { read_readiness(state, project, now).await.map(Some) },
        None,
    )
    .await;
    let chains = attempt(
        "the monitors' chains",
        read_chains(pool, state, settings, project, readiness.as_ref()),
        ProjectChains::default(),
    )
    .await;
    let project_row = attempt("the project", read_project(pool, project), None).await;
    let active = read_active_products(pool, state, project, project_row.as_ref()).await;
    let is_active = |product: ProductKey| active.as_ref().is_some_and(|set| set.contains(&product));
    let mut status_page_domains = attempt(
        "the status page domains",
        read_domains(pool, project, DomainParent::StatusPage),
        Vec::new(),
    )
    .await;
    let mut dashboard_domains = if is_active(ProductKey::Dashboards) {
        attempt(
            "the dashboard domains",
            read_domains(pool, project, DomainParent::Dashboard),
            Vec::new(),
        )
        .await
    } else {
        Vec::new()
    };
    let mut form_domains = if is_active(ProductKey::Forms) {
        attempt(
            "the form domains",
            read_domains(pool, project, DomainParent::Form),
            Vec::new(),
        )
        .await
    } else {
        Vec::new()
    };
    attach_certificates(
        pool,
        settings,
        &mut [
            &mut status_page_domains,
            &mut dashboard_domains,
            &mut form_domains,
        ],
    )
    .await;
    let all_policy_ids: HashSet<String> = policies.iter().map(|policy| policy.id.clone()).collect();
    let policy_ids_run_by_rules = attempt(
        "the on-call rules",
        read_policy_ids_run_by_rules(pool, project),
        all_policy_ids,
    )
    .await;
    let schedules = attempt(
        "the on-call schedules",
        read_schedules(pool, state, project, &policies, now),
        Vec::new(),
    )
    .await;
    let balance = balance_fact(settings, project_row.as_ref());
    let server_can_send_email = read_server_can_send_email(
        pool,
        settings.is_billing_enabled,
        &settings.env,
        &state.encryption_secret,
    )
    .await;
    let project_senders = attempt(
        "the project's own Twilio configs and mail servers",
        read_project_senders(pool, project),
        Vec::new(),
    )
    .await;
    let status_pages = attempt(
        "the status pages",
        read_status_pages(pool, project),
        Vec::new(),
    )
    .await;
    let owners = attempt(
        "the owners",
        async { read_owners(pool, state, project).await.map(Some) },
        None,
    )
    .await;
    let workspaces = attempt(
        "the chat workspaces",
        read_workspaces(pool, project),
        Vec::new(),
    )
    .await;
    let broken_workspace_rules = attempt(
        "the notification rules whose channel refused their posts",
        read_broken_workspace_rules(pool, project),
        Vec::new(),
    )
    .await;
    let receives_telemetry = attempt(
        "the activation milestones",
        async { read_receives_telemetry(pool, project).await.map(Some) },
        None,
    )
    .await;
    let ingestion_keys = attempt(
        "the ingestion keys",
        read_ingestion_keys(pool, project),
        Vec::new(),
    )
    .await;
    let fleet = read_fleet(pool, project, settings, active.as_ref()).await;
    Ok(Facts {
        project_id: project.to_string(),
        now,
        policies,
        policy_ids_run_by_rules,
        channels: chains.chains.first().map(|chain| chain.channels.clone()),
        chains: chains.chains,
        responders: readiness
            .as_ref()
            .map(|summary| summary.people.iter().map(responder_fact).collect())
            .unwrap_or_default(),
        schedules,
        balance,
        server_can_send_email,
        project_senders,
        monitors: monitors.into_iter().map(|monitor| monitor.fact).collect(),
        status_pages,
        status_page_domains,
        dashboard_domains,
        form_domains,
        owners,
        workspaces,
        broken_workspace_rules,
        receives_telemetry,
        ingestion_keys,
        fleet: Some(fleet),
    })
}
