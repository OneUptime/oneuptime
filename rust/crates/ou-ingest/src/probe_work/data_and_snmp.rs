use super::*;
use ou_domain_core::claim_set_aside::{
    claim_set_aside_statement, run_set_aside_rounds, ClaimRowSource, ClaimSetAside, SetAsideCounts,
    SET_ASIDE_FOR_MINUTES, SET_ASIDE_PER_CLAIM, SET_ASIDE_SPREAD_IN_MINUTES,
};

impl PgProbeWorkStore {
    /// Claims due self-managed `"DataStore"` rows for Data Security scanning
    /// (`POST /probe/data-security/work`), matching Node's `DataSecurity.ts::buildStoreWork`
    /// and `DataSecurityProbeClaim.ts`. Never sends raw connection strings — only
    /// `probeConnectionVariable` alongside project limits, custom data types,
    /// disabled types, allowed values, HMAC fingerprint key, where the last scan stopped,
    /// and proving shadow drafts.
    pub async fn claim_data_security_work(
        &self,
        probe_id: &str,
        now: DateTime<Utc>,
        reads_search_clusters: bool,
    ) -> Result<Vec<Value>, sqlx::Error> {
        let Some(probe_uuid) = parse_uuid(probe_id) else {
            return Ok(Vec::new());
        };
        let claimable_kinds = data_security_claimable_kinds(reads_search_clusters);
        let rows = sqlx::query(
            r#"WITH "due" AS (
                 SELECT ds."_id"
                 FROM "DataStore" ds
                 INNER JOIN "Project" p ON ds."projectId" = p."_id"
                 INNER JOIN "Probe" pr ON ds."scanProbeId" = pr."_id"
                 LEFT JOIN "DataSecuritySetting" s
                   ON s."projectId" = ds."projectId" AND s."deletedAt" IS NULL
                 WHERE ds."scanProbeId" = $1
                   AND ds."isContentScanEnabled" = true
                   AND ds."isArchived" = false
                   AND ds."deletedAt" IS NULL
                   AND ds."kind" = ANY($5::text[])
                   AND ds."probeConnectionVariable" IS NOT NULL
                   AND ds."probeConnectionVariable" <> ''
                   AND COALESCE(s."isContentScanEnabled", true) = true
                   AND pr."isGlobalProbe" = false
                   AND pr."projectId" = ds."projectId"
                   AND pr."deletedAt" IS NULL
                   AND (ds."nextContentScanAt" IS NULL OR ds."nextContentScanAt" <= $2)
                   AND p."deletedAt" IS NULL
                   AND p."isBlocked" = false
                   AND (p."paymentProviderSubscriptionStatus" IS NULL OR p."paymentProviderSubscriptionStatus" = ANY($4::text[]))
                   AND (p."paymentProviderMeteredSubscriptionStatus" IS NULL OR p."paymentProviderMeteredSubscriptionStatus" = ANY($4::text[]))
                 ORDER BY ds."nextContentScanAt" ASC NULLS FIRST
                 LIMIT $3
                 FOR NO KEY UPDATE OF ds SKIP LOCKED
               ),
               "claimed" AS (
                 UPDATE "DataStore" AS ds
                 SET "nextContentScanAt" = $2 + INTERVAL '60 minutes',
                     "contentScanState" = COALESCE(ds."contentScanState", '{}')
                       || jsonb_build_object('claimedAt', $2::timestamptz),
                     "updatedAt" = CURRENT_TIMESTAMP
                 FROM "due"
                 WHERE ds."_id" = "due"."_id"
                 RETURNING ds."_id", ds."projectId", ds."name", ds."kind",
                           ds."probeConnectionVariable", ds."scanExclusions",
                           ds."contentScanState", ds."watchedTables", ds."watchedPaths"
               )
               SELECT * FROM "claimed""#,
        )
        .bind(probe_uuid)
        .bind(now)
        .bind(DATA_STORE_CLAIM_LIMIT)
        .bind(active_statuses())
        .bind(&claimable_kinds)
        .fetch_all(&self.pool)
        .await?;

        self.set_aside_unclaimable_content_scans(probe_uuid, now, &claimable_kinds)
            .await;

        let mut stores = Vec::with_capacity(rows.len());
        let mut settings_cache: HashMap<Uuid, DataSecurityProjectConfig> = HashMap::new();

        for row in rows {
            let id: Uuid = row.try_get("_id")?;
            let project_id: Uuid = row.try_get("projectId")?;
            let kind: Option<String> = row.try_get("kind")?;
            let Some(engine) = data_security_engine_of_kind(kind.as_deref()) else {
                continue;
            };
            let scan_exclusions: Option<Value> = row.try_get("scanExclusions")?;
            let exclusions: Vec<String> = scan_exclusions
                .as_ref()
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(ToString::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let content_scan_state: Option<Value> = row.try_get("contentScanState")?;
            let places = [
                ("resumeAt", read_place(content_scan_state.as_ref())),
                (
                    "modelResumeAt",
                    read_place(content_scan_state.as_ref().and_then(|s| s.get("model"))),
                ),
            ];

            if let Entry::Vacant(entry) = settings_cache.entry(project_id) {
                let loaded = self.load_data_security_project_config(project_id).await?;
                entry.insert(loaded);
            }
            let Some(cfg) = settings_cache.get(&project_id) else {
                continue;
            };
            let shadow_data_types = cfg.shadow_drafts_for_store(id);

            let mut item = json!({
                "dataStoreId": id.to_string(),
                "projectId": project_id.to_string(),
                "name": row.try_get::<Option<String>, _>("name")?,
                "kind": kind.unwrap_or_default(),
                "engine": engine,
                "probeConnectionVariable": row.try_get::<Option<String>, _>("probeConnectionVariable")?,
                "limits": {
                    "maxRowsPerTable": cfg.max_rows_per_table,
                    "maxTables": cfg.max_tables,
                    "maxBytesTotal": cfg.max_bytes_total,
                    "timeLimitInSeconds": DATA_SECURITY_PROBE_SCAN_TIME_LIMIT_SECS,
                },
                "exclusions": exclusions,
                "scanExclusions": scan_exclusions,
                "customDataTypes": cfg.custom_data_types,
                "disabledDataTypeIds": cfg.disabled_data_type_ids,
                "allowedValues": cfg.allowed_values,
                "fingerprintKey": self.secrets.derive_data_security_fingerprint_key(project_id),
                "findNamesAndAddresses": cfg.find_names_and_addresses,
                "shadowDataTypes": shadow_data_types,
                "watchedTables": row.try_get::<Option<Value>, _>("watchedTables")?,
                "watchedPaths": row.try_get::<Option<String>, _>("watchedPaths")?,
            });
            for (key, place) in places {
                if let Some(place) = place {
                    item[key] = Value::String(place);
                }
            }
            // Those in what the probe does not read this time stay the store's.
            let password_fields = content_scan_state
                .as_ref()
                .and_then(|state| state.get("plaintextPasswordFields"));
            if let Some(Value::Array(fields)) = password_fields {
                item["plaintextPasswordFields"] = json!(fields);
            }
            stores.push(item);
        }

        Ok(stores)
    }

    /// Sets aside stepped-over unclaimable due DataStores and schedules unscheduled
    /// (`nextContentScanAt IS NULL`) rows (`DataSecurityProbeClaim`, issue #7919).
    async fn set_aside_unclaimable_content_scans(
        &self,
        probe_id: Uuid,
        now: DateTime<Utc>,
        claimable_kinds: &[String],
    ) {
        let sources = [ClaimRowSource {
            from: r#""DataStore" ds"#,
            where_sql: r#"ds."scanProbeId" = $1"#,
        }];
        let sql = claim_set_aside_statement(&ClaimSetAside {
            table: "DataStore",
            alias: "ds",
            due_column: "nextContentScanAt",
            sources: &sources,
            joins: r#"LEFT JOIN "Project" p ON ds."projectId" = p."_id"
        LEFT JOIN "Probe" pr ON ds."scanProbeId" = pr."_id"
        LEFT JOIN "DataSecuritySetting" s
          ON s."projectId" = ds."projectId" AND s."deletedAt" IS NULL"#,
            is_probes_row: r#"ds."scanProbeId" = $1"#,
            claimable: r#"ds."isContentScanEnabled" = true
          AND ds."isArchived" = false
          AND ds."deletedAt" IS NULL
          AND ds."kind" = ANY($7::text[])
          AND ds."probeConnectionVariable" IS NOT NULL
          AND ds."probeConnectionVariable" <> ''
          AND COALESCE(s."isContentScanEnabled", true) = true
          AND pr."_id" IS NOT NULL
          AND pr."isGlobalProbe" = false
          AND pr."projectId" = ds."projectId"
          AND pr."deletedAt" IS NULL
          AND p."_id" IS NOT NULL
          AND p."deletedAt" IS NULL
          AND p."isBlocked" = false
          AND (p."paymentProviderSubscriptionStatus" IS NULL OR p."paymentProviderSubscriptionStatus" = ANY($6::text[]))
          AND (p."paymentProviderMeteredSubscriptionStatus" IS NULL OR p."paymentProviderMeteredSubscriptionStatus" = ANY($6::text[]))"#,
            make_unscheduled_due_when: Some("TRUE"),
        });
        let statuses = active_statuses();
        let kinds = claimable_kinds.to_vec();
        run_set_aside_rounds("claim_data_security_work", probe_id, || {
            let sql = sql.clone();
            let statuses = statuses.clone();
            let kinds = kinds.clone();
            async move {
                let (set_aside, made_due): (i64, i64) = sqlx::query_as(sqlx::AssertSqlSafe(sql))
                    .bind(probe_id)
                    .bind(now)
                    .bind(SET_ASIDE_PER_CLAIM)
                    .bind(SET_ASIDE_FOR_MINUTES)
                    .bind(SET_ASIDE_SPREAD_IN_MINUTES)
                    .bind(&statuses)
                    .bind(&kinds)
                    .fetch_one(&self.pool)
                    .await?;
                Ok(SetAsideCounts {
                    set_aside,
                    made_due,
                })
            }
        })
        .await;
    }

    /// Returns the soonest `nextContentScanAt > after` for scannable stores on `probe_id`
    /// (`DataSecurityProbeClaim.getNextContentScanDueAt`).
    pub async fn next_data_security_due_at(
        &self,
        probe_id: &str,
        after: DateTime<Utc>,
        reads_search_clusters: bool,
    ) -> Result<Option<DateTime<Utc>>, sqlx::Error> {
        let Some(probe_uuid) = parse_uuid(probe_id) else {
            return Ok(None);
        };
        let claimable_kinds = data_security_claimable_kinds(reads_search_clusters);
        sqlx::query_scalar(
            r#"SELECT MIN(ds."nextContentScanAt")
               FROM "DataStore" ds
               INNER JOIN "Project" p ON ds."projectId" = p."_id"
               INNER JOIN "Probe" pr ON ds."scanProbeId" = pr."_id"
               LEFT JOIN "DataSecuritySetting" s
                 ON s."projectId" = ds."projectId" AND s."deletedAt" IS NULL
               WHERE ds."scanProbeId" = $1
                 AND ds."isContentScanEnabled" = true
                 AND ds."isArchived" = false
                 AND ds."deletedAt" IS NULL
                 AND ds."kind" = ANY($4::text[])
                 AND ds."probeConnectionVariable" IS NOT NULL
                 AND ds."probeConnectionVariable" <> ''
                 AND COALESCE(s."isContentScanEnabled", true) = true
                 AND pr."isGlobalProbe" = false
                 AND pr."projectId" = ds."projectId"
                 AND pr."deletedAt" IS NULL
                 AND ds."nextContentScanAt" > $2
                 AND p."deletedAt" IS NULL
                 AND p."isBlocked" = false
                 AND (p."paymentProviderSubscriptionStatus" IS NULL OR p."paymentProviderSubscriptionStatus" = ANY($3::text[]))
                 AND (p."paymentProviderMeteredSubscriptionStatus" IS NULL OR p."paymentProviderMeteredSubscriptionStatus" = ANY($3::text[]))"#,
        )
        .bind(probe_uuid)
        .bind(after)
        .bind(active_statuses())
        .bind(&claimable_kinds)
        .fetch_one(&self.pool)
        .await
    }

    pub(super) async fn load_data_security_project_config(
        &self,
        project_id: Uuid,
    ) -> Result<DataSecurityProjectConfig, sqlx::Error> {
        let setting = sqlx::query(
            r#"SELECT "maxRowsPerTable", "maxTablesPerScan", "maxBytesPerScan",
                      "disabledDataTypeIds", "allowedValues", "isModelScanEnabled"
               FROM "DataSecuritySetting"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await?;

        let read_positive = |col: &str, fallback: i64| -> Result<i64, sqlx::Error> {
            let v = match &setting {
                Some(row) => row.try_get::<Option<i32>, _>(col)?.map(i64::from),
                None => None,
            };
            Ok(v.filter(|n| *n > 0).unwrap_or(fallback))
        };
        let read_string_list = |col: &str| -> Result<Vec<String>, sqlx::Error> {
            let v = match &setting {
                Some(row) => row.try_get::<Option<Value>, _>(col)?,
                None => None,
            };
            Ok(v.and_then(|val| val.as_array().cloned())
                .map(|arr| {
                    arr.into_iter()
                        .filter_map(|v| v.as_str().map(ToString::to_string))
                        .collect()
                })
                .unwrap_or_default())
        };

        let max_rows_per_table = read_positive("maxRowsPerTable", 1_000)?;
        let max_tables = read_positive("maxTablesPerScan", 200)?;
        let max_bytes_total = read_positive("maxBytesPerScan", 50 * 1024 * 1024)?;
        let disabled_data_type_ids = read_string_list("disabledDataTypeIds")?;
        let allowed_values = read_string_list("allowedValues")?;
        let find_names_and_addresses = match &setting {
            Some(row) => row.try_get::<Option<bool>, _>("isModelScanEnabled")? != Some(false),
            None => true,
        };

        let custom_rows = sqlx::query(
            r#"SELECT "_id", "pattern", "ignoreCase", "keywords",
                      "requiresKeyword", "nameHints", "validator"
               FROM "DataSecurityCustomDataType"
               WHERE "projectId" = $1 AND "isEnabled" = true AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC, "_id" ASC
               LIMIT 200"#,
        )
        .bind(project_id)
        .fetch_all(&self.pool)
        .await?;

        let mut custom_data_types = Vec::with_capacity(custom_rows.len());
        for row in custom_rows {
            let row_id: Uuid = row.try_get("_id")?;
            let pattern: Option<String> = row.try_get("pattern")?;
            let ignore_case = row
                .try_get::<Option<bool>, _>("ignoreCase")?
                .unwrap_or(false);
            let keywords: Vec<String> = row
                .try_get::<Option<Value>, _>("keywords")?
                .and_then(|v| v.as_array().cloned())
                .map(|arr| {
                    arr.into_iter()
                        .filter_map(|v| v.as_str().map(ToString::to_string))
                        .collect()
                })
                .unwrap_or_default();
            let requires_keyword = row
                .try_get::<Option<bool>, _>("requiresKeyword")?
                .unwrap_or(false);
            let name_hints: Vec<String> = row
                .try_get::<Option<Value>, _>("nameHints")?
                .and_then(|v| v.as_array().cloned())
                .map(|arr| {
                    arr.into_iter()
                        .filter_map(|v| v.as_str().map(ToString::to_string))
                        .collect()
                })
                .unwrap_or_default();
            let validator = row
                .try_get::<Option<String>, _>("validator")?
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "None".to_string());
            let mut def = json!({
                "dataTypeId": format!("custom:{row_id}"),
                "ignoreCase": ignore_case,
                "keywords": keywords,
                "requiresKeyword": requires_keyword,
                "nameHints": name_hints,
                "validator": validator,
            });
            if let Some(pat) = pattern.filter(|s| !s.is_empty()) {
                if let Some(obj) = def.as_object_mut() {
                    obj.insert("pattern".to_string(), Value::String(pat));
                }
            }
            custom_data_types.push(def);
        }

        // Proving AI data-type proposals run in shadow on the stores in their group (#10371).
        let proving_rows = sqlx::query(
            r#"SELECT "_id", "plan"
               FROM "DataSecurityAiProposal"
               WHERE "projectId" = $1
                 AND "kind" = 'AddDataType'
                 AND "status" = 'Proving'
                 AND "deletedAt" IS NULL
               LIMIT 20"#,
        )
        .bind(project_id)
        .fetch_all(&self.pool)
        .await?;

        let mut proving_proposals = Vec::with_capacity(proving_rows.len());
        for row in proving_rows {
            let proposal_id: Uuid = row.try_get("_id")?;
            let plan: Option<Value> = row.try_get("plan")?;
            if let Some(plan) = plan {
                proving_proposals.push((proposal_id, plan));
            }
        }

        Ok(DataSecurityProjectConfig {
            max_rows_per_table,
            max_tables,
            max_bytes_total,
            disabled_data_type_ids,
            allowed_values,
            find_names_and_addresses,
            custom_data_types,
            proving_proposals,
        })
    }
}

/// Default scan time limit per store sent to the probe
/// (`DATA_SECURITY_PROBE_SCAN_TIME_LIMIT_IN_SECONDS`).
pub(super) const DATA_SECURITY_PROBE_SCAN_TIME_LIMIT_SECS: i64 = 600;
/// Maximum `resumeAt` length kept in `DataStore.contentScanState` (`MAX_RESUME_NAME_LENGTH`).
pub(super) const DATA_SECURITY_MAX_PLACE_LEN: usize = 512;

pub(super) struct DataSecurityProjectConfig {
    max_rows_per_table: i64,
    max_tables: i64,
    max_bytes_total: i64,
    disabled_data_type_ids: Vec<String>,
    allowed_values: Vec<String>,
    find_names_and_addresses: bool,
    custom_data_types: Vec<Value>,
    proving_proposals: Vec<(Uuid, Value)>,
}

impl DataSecurityProjectConfig {
    pub(super) fn shadow_drafts_for_store(&self, store_id: Uuid) -> Vec<Value> {
        let store_id_lower = store_id.to_string().to_ascii_lowercase();
        let mut drafts = Vec::new();
        for (proposal_id, plan) in &self.proving_proposals {
            let belongs_to_store =
                plan.get("fields")
                    .and_then(Value::as_array)
                    .is_some_and(|fields| {
                        fields.iter().any(|field| {
                            field
                                .get("dataStoreId")
                                .and_then(Value::as_str)
                                .is_some_and(|id| id.eq_ignore_ascii_case(&store_id_lower))
                        })
                    });
            if !belongs_to_store {
                continue;
            }
            // What the probe counts is kept for a draft of this name only.
            for (field, variant) in [("draft", "AsDrafted"), ("narrowed", "Narrowed")] {
                let Some(draft_obj) = plan.get(field).and_then(Value::as_object) else {
                    continue;
                };
                let Some(definition) = shadow_draft_definition(draft_obj) else {
                    continue;
                };
                drafts.push(json!({
                    "key": format!("{proposal_id}:{variant}"),
                    "definition": definition,
                }));
            }
        }
        drafts
    }
}

pub(super) fn shadow_draft_definition(draft: &Map<String, Value>) -> Option<Value> {
    let pattern = draft
        .get("pattern")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())?;
    let ignore_case = draft
        .get("ignoreCase")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let keywords: Vec<String> = draft
        .get("keywords")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default();
    let requires_keyword = draft
        .get("requiresKeyword")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let name_hints: Vec<String> = draft
        .get("nameHints")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default();
    let validator = draft
        .get("validator")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("None");
    Some(json!({
        "pattern": pattern,
        "ignoreCase": ignore_case,
        "keywords": keywords,
        "requiresKeyword": requires_keyword,
        "nameHints": name_hints,
        "validator": validator,
    }))
}

pub(super) fn data_security_claimable_kinds(reads_search_clusters: bool) -> Vec<String> {
    let mut kinds = vec![
        "Postgres".to_string(),
        "PostgreSQL".to_string(),
        "MySQL".to_string(),
        "MariaDB".to_string(),
        "SQLServer".to_string(),
        "SQL Server".to_string(),
        "MSSQL".to_string(),
    ];
    if reads_search_clusters {
        kinds.push("Elasticsearch".to_string());
        kinds.push("OpenSearch".to_string());
    }
    kinds
}

pub(super) fn data_security_engine_of_kind(kind: Option<&str>) -> Option<&'static str> {
    match kind.map(str::trim) {
        Some("Postgres" | "PostgreSQL") => Some("postgresql"),
        Some("MySQL" | "MariaDB") => Some("mysql"),
        Some("SQLServer" | "SQL Server" | "MSSQL") => Some("sqlserver"),
        Some("Elasticsearch" | "OpenSearch") => Some("search"),
        _ => None,
    }
}

/// Where a store's next scan goes on, by a table's name: of its `contentScanState` where the scan
/// does, of the `model` in it where the search for names and addresses does.
pub(super) fn read_place(state: Option<&Value>) -> Option<String> {
    let resume = state?.as_object()?.get("resumeAt")?.as_str()?;
    if resume.is_empty() || resume.len() > DATA_SECURITY_MAX_PLACE_LEN {
        return None;
    }
    Some(resume.to_string())
}

/// Builds Node's structured `OpenStackCredential` object from stored columns
/// (`OpenStackProbeCollectionStore.readCredential`).
pub(super) fn build_openstack_credential(
    credential_kind: Option<&str>,
    application_credential_id: Option<&str>,
    keystone_username: Option<&str>,
    credential_secret: Option<&str>,
    user_domain_name: Option<&str>,
    project_name: Option<&str>,
    project_domain_name: Option<&str>,
) -> Option<Value> {
    let secret = credential_secret.filter(|s| !s.is_empty())?;
    let kind = credential_kind?.trim();
    if kind.eq_ignore_ascii_case("applicationCredential") {
        let id = application_credential_id
            .map(str::trim)
            .filter(|s| !s.is_empty())?;
        return Some(json!({
            "kind": "applicationCredential",
            "id": id,
            "secret": secret,
        }));
    }
    if kind.eq_ignore_ascii_case("password") {
        let username = keystone_username.map(str::trim).filter(|s| !s.is_empty())?;
        let project = project_name.map(str::trim).filter(|s| !s.is_empty())?;
        let user_domain = user_domain_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Default");
        let project_domain = project_domain_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Default");
        return Some(json!({
            "kind": "password",
            "username": username,
            "password": secret,
            "userDomainName": user_domain,
            "projectName": project,
            "projectDomainName": project_domain,
        }));
    }
    None
}

/// Merges `collectionOptions` with `instanceMetricsOptions` (`mode` -> `instanceSeriesMode`,
/// `projectIds` -> `keptProjectIds`) matching `OpenStackProbeCollectionStore.getJobOptions`.
pub(super) fn merge_openstack_job_options(
    collection_options: Option<&Value>,
    instance_metrics_options: Option<&Value>,
) -> Option<Value> {
    let mut map = collection_options
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    if let Some(inst) = instance_metrics_options.and_then(Value::as_object) {
        if let Some(mode) = inst.get("mode").and_then(Value::as_str) {
            if !mode.trim().is_empty() {
                map.insert("instanceSeriesMode".to_string(), json!(mode));
            }
        }
        if let Some(ids) = inst.get("projectIds").and_then(Value::as_array) {
            map.insert("keptProjectIds".to_string(), Value::Array(ids.clone()));
        }
    }
    (!map.is_empty()).then_some(Value::Object(map))
}

/// Twelve hex characters of SHA-256 of the lowercase check ID (`getOpenStackCheckKey`).
pub(super) fn openstack_check_key(check_id: Uuid) -> String {
    let digest = Sha256::digest(check_id.to_string().to_ascii_lowercase().as_bytes());
    let full = hex::encode(digest);
    full.chars().take(12).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_security_helpers_and_openstack_credentials_work() {
        let store_id = Uuid::new_v4();
        let prop_id = Uuid::new_v4();
        let cfg = DataSecurityProjectConfig {
            max_rows_per_table: 100,
            max_tables: 10,
            max_bytes_total: 1024,
            disabled_data_type_ids: vec![],
            allowed_values: vec![],
            find_names_and_addresses: false,
            custom_data_types: vec![],
            proving_proposals: vec![(
                prop_id,
                json!({
                    "fields": [{ "dataStoreId": store_id.to_string() }],
                    "draft": { "pattern": "foo", "ignoreCase": true, "keywords": ["k"], "nameHints": ["h"], "validator": "Luhn" },
                    "narrowed": { "pattern": "" }
                }),
            )],
        };
        let drafts = cfg.shadow_drafts_for_store(store_id);
        assert_eq!(drafts.len(), 1);
        assert!(cfg.shadow_drafts_for_store(Uuid::new_v4()).is_empty());
        assert_eq!(data_security_claimable_kinds(false).len(), 7);
        assert_eq!(data_security_claimable_kinds(true).len(), 9);
        assert_eq!(
            data_security_engine_of_kind(Some("PostgreSQL")),
            Some("postgresql")
        );
        assert_eq!(data_security_engine_of_kind(Some("MariaDB")), Some("mysql"));
        assert_eq!(
            data_security_engine_of_kind(Some("MSSQL")),
            Some("sqlserver")
        );
        assert_eq!(
            data_security_engine_of_kind(Some("OpenSearch")),
            Some("search")
        );
        assert_eq!(data_security_engine_of_kind(Some("Other")), None);
        assert_eq!(
            read_place(Some(&json!({ "resumeAt": "public.orders" }))).as_deref(),
            Some("public.orders")
        );
        for none in [
            json!({ "resumeAt": "" }),
            json!({ "resumeAt": "x".repeat(DATA_SECURITY_MAX_PLACE_LEN + 1) }),
            json!({ "resumeAt": 4 }),
            json!("public.orders"),
        ] {
            assert_eq!(read_place(Some(&none)), None, "{none}");
        }
        assert_eq!(read_place(None), None);

        // OpenStack credentials & job options & check key
        let app_cred = build_openstack_credential(
            Some("applicationCredential"),
            Some("id-1"),
            None,
            Some("sec"),
            None,
            None,
            None,
        );
        assert_eq!(
            app_cred.as_ref().and_then(|v| v["kind"].as_str()),
            Some("applicationCredential")
        );
        let pw_cred = build_openstack_credential(
            Some("password"),
            None,
            Some("admin"),
            Some("pw"),
            None,
            Some("proj"),
            Some("CustomDom"),
        );
        assert_eq!(
            pw_cred.as_ref().and_then(|v| v["userDomainName"].as_str()),
            Some("Default")
        );
        assert_eq!(
            pw_cred
                .as_ref()
                .and_then(|v| v["projectDomainName"].as_str()),
            Some("CustomDom")
        );
        assert!(build_openstack_credential(
            Some("unknown"),
            None,
            None,
            Some("s"),
            None,
            None,
            None
        )
        .is_none());

        let merged = merge_openstack_job_options(
            Some(&json!({ "regions": ["RegionOne"] })),
            Some(&json!({ "mode": "selected", "projectIds": ["p1"] })),
        );
        assert_eq!(
            merged
                .as_ref()
                .and_then(|v| v["instanceSeriesMode"].as_str()),
            Some("selected")
        );
        assert!(merge_openstack_job_options(None, None).is_none());
        assert_eq!(openstack_check_key(store_id).len(), 12);
    }
}
