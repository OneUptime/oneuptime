use super::*;

impl PgProbeWorkStore {
    // ------------------------------------------------------------------------
    // 6. Agentless Collection & Connection Test Work Claims
    //
    // A collection is claimed when it is due. One with no due time is claimed only while it was
    // never tried (it has no status): the rest are halted - the login was refused, and trying it
    // again could lock the account - or not a probe's any more, until an edit makes them due.
    //
    // A connection test is handed out once, and the secrets it carried for its probe are wiped
    // from its row by the same statement, so none waits in the table for a report.
    // ------------------------------------------------------------------------

    /// Claims due `"Host"` collections + pending `"HostConnectionTest"` rows (`POST /probe/host/work`).
    pub async fn claim_host_work(
        &self,
        probe_id: &str,
        running_ids: &[Uuid],
        now: DateTime<Utc>,
    ) -> Result<(Vec<Value>, Vec<Value>), sqlx::Error> {
        let Some(probe_uuid) = parse_uuid(probe_id) else {
            return Ok((Vec::new(), Vec::new()));
        };
        let col_limit =
            (HOST_COLLECTION_CLAIM_CAP - i64::try_from(running_ids.len()).unwrap_or(0)).max(0);
        let mut collections = Vec::new();
        if col_limit > 0 {
            let rows = sqlx::query(
                r#"WITH "due" AS (
                     SELECT h."_id",
                            GREATEST(1, COALESCE(h."collectionIntervalInMinutes", 5)) AS "intervalMins"
                     FROM "Host" h
                     INNER JOIN "Project" p ON h."projectId" = p."_id"
                     WHERE h."collectionProbeId" = $1
                       AND h."collectionMethod" = 'Probe'
                       AND (h."collectionStatus" IS NULL OR h."collectionStatus" <> ALL(ARRAY['AuthFailed', 'UntrustedIdentity', 'Paused']))
                       AND h."isArchived" = false
                       AND h."deletedAt" IS NULL
                       AND (h."nextCollectionAt" <= $2 OR (h."nextCollectionAt" IS NULL AND h."collectionStatus" IS NULL))
                       AND NOT (h."_id" = ANY($4::uuid[]))
                       AND p."deletedAt" IS NULL
                       AND p."isBlocked" = false
                       AND (p."paymentProviderSubscriptionStatus" IS NULL OR p."paymentProviderSubscriptionStatus" = ANY($5::text[]))
                       AND (p."paymentProviderMeteredSubscriptionStatus" IS NULL OR p."paymentProviderMeteredSubscriptionStatus" = ANY($5::text[]))
                     ORDER BY h."nextCollectionAt" ASC NULLS FIRST
                     LIMIT $3
                     FOR NO KEY UPDATE OF h SKIP LOCKED
                   ),
                   "claimed" AS (
                     UPDATE "Host" AS h
                     SET "lastCollectionAt" = $2,
                         "collectionClaimedAt" = $2,
                         "collectionClaimedByProbeId" = $1,
                         "nextCollectionAt" = $2 + make_interval(mins => "due"."intervalMins"::int),
                         "updatedAt" = CURRENT_TIMESTAMP
                     FROM "due"
                     WHERE h."_id" = "due"."_id"
                     RETURNING h."_id", h."projectId", h."name", h."hostIdentifier", h."collectionAddress",
                               h."collectionPort", h."collectionProtocol", h."collectionUseTls",
                               h."collectionOptions", h."collectionSettingsVersion",
                               h."hostCredentialProfileId", h."trustedIdentityFingerprint",
                               "due"."intervalMins" AS "collectionIntervalInMinutes"
                   )
                   SELECT c.*,
                          cp."authMethod" AS "cpAuthMethod",
                          cp."username" AS "cpUsername",
                          cp."password" AS "cpPassword",
                          cp."sshPrivateKey" AS "cpSshPrivateKey",
                          cp."sshPassphrase" AS "cpSshPassphrase",
                          cp."winRmDomain" AS "cpWinRmDomain",
                          cp."snmpCommunity" AS "cpSnmpCommunity",
                          cp."snmpV3SecurityLevel" AS "cpSnmpV3SecurityLevel",
                          cp."snmpV3AuthProtocol" AS "cpSnmpV3AuthProtocol",
                          cp."snmpV3AuthKey" AS "cpSnmpV3AuthKey",
                          cp."snmpV3PrivProtocol" AS "cpSnmpV3PrivProtocol",
                          cp."snmpV3PrivKey" AS "cpSnmpV3PrivKey"
                   FROM "claimed" c
                   LEFT JOIN "HostCredentialProfile" cp
                     ON cp."_id" = c."hostCredentialProfileId"
                    AND cp."projectId" = c."projectId"
                    AND cp."deletedAt" IS NULL"#,
            )
            .bind(probe_uuid)
            .bind(now)
            .bind(col_limit)
            .bind(running_ids)
            .bind(active_statuses())
            .fetch_all(&self.pool)
            .await?;

            for row in rows {
                let id: Uuid = row.try_get("_id")?;
                let project_id: Uuid = row.try_get("projectId")?;
                let name: Option<String> = row.try_get("name")?;
                let host_identifier: Option<String> = row.try_get("hostIdentifier")?;
                let protocol: Option<String> = row.try_get("collectionProtocol")?;
                let interval_mins: i32 = row.try_get("collectionIntervalInMinutes")?;
                let auth_method: Option<String> = row.try_get("cpAuthMethod")?;
                let username: Option<String> = row.try_get("cpUsername")?;
                let password = self.reveal_opt(row.try_get("cpPassword")?);
                let ssh_private_key = self.reveal_opt(row.try_get("cpSshPrivateKey")?);
                let ssh_passphrase = self.reveal_opt(row.try_get("cpSshPassphrase")?);
                let win_rm_domain: Option<String> = row.try_get("cpWinRmDomain")?;
                let snmp_community = self.reveal_opt(row.try_get("cpSnmpCommunity")?);
                let snmp_v3_security_level: Option<String> =
                    row.try_get("cpSnmpV3SecurityLevel")?;
                let snmp_v3_auth_protocol: Option<String> = row.try_get("cpSnmpV3AuthProtocol")?;
                let snmp_v3_auth_key = self.reveal_opt(row.try_get("cpSnmpV3AuthKey")?);
                let snmp_v3_priv_protocol: Option<String> = row.try_get("cpSnmpV3PrivProtocol")?;
                let snmp_v3_priv_key = self.reveal_opt(row.try_get("cpSnmpV3PrivKey")?);

                let credentials = json!({
                    "protocol": protocol,
                    "authMethod": auth_method,
                    "username": username,
                    "password": password,
                    "sshPrivateKey": ssh_private_key,
                    "sshPassphrase": ssh_passphrase,
                    "winRmDomain": win_rm_domain,
                    "snmpCommunity": snmp_community,
                    "snmpV3SecurityLevel": snmp_v3_security_level,
                    "snmpV3AuthProtocol": snmp_v3_auth_protocol,
                    "snmpV3AuthKey": snmp_v3_auth_key,
                    "snmpV3PrivProtocol": snmp_v3_priv_protocol,
                    "snmpV3PrivKey": snmp_v3_priv_key,
                });

                collections.push(json!({
                    "id": id.to_string(),
                    "hostId": id.to_string(),
                    "projectId": project_id.to_string(),
                    "name": name,
                    "hostName": name.unwrap_or_default(),
                    "hostIdentifier": host_identifier,
                    "address": row.try_get::<Option<String>, _>("collectionAddress")?,
                    "port": row.try_get::<Option<i32>, _>("collectionPort")?,
                    "protocol": protocol,
                    "useTls": row.try_get::<Option<bool>, _>("collectionUseTls")?.unwrap_or(false),
                    "collectionIntervalInMinutes": interval_mins,
                    "options": row.try_get::<Option<Value>, _>("collectionOptions")?,
                    "settingsVersion": row.try_get::<Option<i32>, _>("collectionSettingsVersion")?,
                    "trustedIdentityFingerprint": row.try_get::<Option<String>, _>("trustedIdentityFingerprint")?,
                    "credentials": credentials,
                    "authMethod": auth_method,
                    "username": username,
                    "password": password,
                    "sshPrivateKey": ssh_private_key,
                    "sshPassphrase": ssh_passphrase,
                    "winRmDomain": win_rm_domain,
                    "snmpCommunity": snmp_community,
                    "snmpV3SecurityLevel": snmp_v3_security_level,
                    "snmpV3AuthProtocol": snmp_v3_auth_protocol,
                    "snmpV3AuthKey": snmp_v3_auth_key,
                    "snmpV3PrivProtocol": snmp_v3_priv_protocol,
                    "snmpV3PrivKey": snmp_v3_priv_key,
                }));
            }
        }

        let test_rows = sqlx::query(
            r#"WITH "pending" AS (
                 SELECT t."_id", t."createdAt", t."password", t."sshPrivateKey",
                        t."sshPassphrase", t."snmpCommunity", t."snmpV3AuthKey", t."snmpV3PrivKey",
                        t."hostCredentialProfileId" IS NOT NULL
                          AND CONCAT(t."password", t."sshPrivateKey", t."snmpCommunity",
                                     t."snmpV3AuthKey", t."snmpV3PrivKey") = '' AS "usesProfile"
                 FROM "HostConnectionTest" t
                 WHERE t."probeId" = $1
                   AND t."status" = 'Pending'
                   AND t."deletedAt" IS NULL
                 ORDER BY t."createdAt" ASC
                 LIMIT $2
                 FOR NO KEY UPDATE OF t SKIP LOCKED
               ),
               "claimed" AS (
                 UPDATE "HostConnectionTest" AS t
                 SET "status" = 'Running',
                     "startedAt" = now(),
                     "password" = NULL,
                     "sshPrivateKey" = NULL,
                     "sshPassphrase" = NULL,
                     "snmpCommunity" = NULL,
                     "snmpV3AuthKey" = NULL,
                     "snmpV3PrivKey" = NULL,
                     "updatedAt" = now()
                 FROM "pending"
                 WHERE t."_id" = "pending"."_id"
                 RETURNING t."_id", t."projectId", t."hostId", t."address", t."port",
                           t."protocol", t."useTls", t."authMethod", t."username",
                           t."winRmDomain", t."snmpV3SecurityLevel", t."snmpV3AuthProtocol",
                           t."snmpV3PrivProtocol", t."trustedIdentityFingerprint",
                           t."hostCredentialProfileId"
               )
               SELECT c."_id", c."projectId", c."hostId", c."address", c."port", c."protocol",
                      c."useTls", c."trustedIdentityFingerprint",
                      p."usesProfile" AND cp."_id" IS NULL AS "isProfileGone",
                      CASE WHEN p."usesProfile" THEN cp."authMethod" ELSE c."authMethod" END AS "authMethod",
                      CASE WHEN p."usesProfile" THEN cp."username" ELSE c."username" END AS "username",
                      CASE WHEN p."usesProfile" THEN cp."winRmDomain" ELSE c."winRmDomain" END AS "winRmDomain",
                      CASE WHEN p."usesProfile" THEN cp."snmpV3SecurityLevel" ELSE c."snmpV3SecurityLevel" END AS "snmpV3SecurityLevel",
                      CASE WHEN p."usesProfile" THEN cp."snmpV3AuthProtocol" ELSE c."snmpV3AuthProtocol" END AS "snmpV3AuthProtocol",
                      CASE WHEN p."usesProfile" THEN cp."snmpV3PrivProtocol" ELSE c."snmpV3PrivProtocol" END AS "snmpV3PrivProtocol",
                      CASE WHEN p."usesProfile" THEN cp."password" ELSE p."password" END AS "password",
                      CASE WHEN p."usesProfile" THEN cp."sshPrivateKey" ELSE p."sshPrivateKey" END AS "sshPrivateKey",
                      CASE WHEN p."usesProfile" THEN cp."sshPassphrase" ELSE p."sshPassphrase" END AS "sshPassphrase",
                      CASE WHEN p."usesProfile" THEN cp."snmpCommunity" ELSE p."snmpCommunity" END AS "snmpCommunity",
                      CASE WHEN p."usesProfile" THEN cp."snmpV3AuthKey" ELSE p."snmpV3AuthKey" END AS "snmpV3AuthKey",
                      CASE WHEN p."usesProfile" THEN cp."snmpV3PrivKey" ELSE p."snmpV3PrivKey" END AS "snmpV3PrivKey"
               FROM "claimed" c
               INNER JOIN "pending" p ON p."_id" = c."_id"
               LEFT JOIN "HostCredentialProfile" cp
                 ON cp."_id" = c."hostCredentialProfileId"
                AND cp."projectId" = c."projectId"
                AND cp."deletedAt" IS NULL
               ORDER BY p."createdAt" ASC"#,
        )
        .bind(probe_uuid)
        .bind(HOST_TEST_BATCH_SIZE)
        .fetch_all(&self.pool)
        .await?;

        let mut tests = Vec::with_capacity(test_rows.len());
        for row in test_rows {
            let id: Uuid = row.try_get("_id")?;
            let project_id: Uuid = row.try_get("projectId")?;
            let host_id: Option<Uuid> = row.try_get("hostId")?;
            if row.try_get::<Option<bool>, _>("isProfileGone")? == Some(true) {
                self.fail_host_test_without_credentials(id).await?;
                continue;
            }
            let protocol: Option<String> = row.try_get("protocol")?;
            let auth_method: Option<String> = row.try_get("authMethod")?;
            let username: Option<String> = row.try_get("username")?;
            let password = self.reveal_opt(row.try_get("password")?);
            let ssh_private_key = self.reveal_opt(row.try_get("sshPrivateKey")?);
            let ssh_passphrase = self.reveal_opt(row.try_get("sshPassphrase")?);
            let win_rm_domain: Option<String> = row.try_get("winRmDomain")?;
            let snmp_community = self.reveal_opt(row.try_get("snmpCommunity")?);
            let snmp_v3_security_level: Option<String> = row.try_get("snmpV3SecurityLevel")?;
            let snmp_v3_auth_protocol: Option<String> = row.try_get("snmpV3AuthProtocol")?;
            let snmp_v3_auth_key = self.reveal_opt(row.try_get("snmpV3AuthKey")?);
            let snmp_v3_priv_protocol: Option<String> = row.try_get("snmpV3PrivProtocol")?;
            let snmp_v3_priv_key = self.reveal_opt(row.try_get("snmpV3PrivKey")?);

            let credentials = json!({
                "protocol": protocol,
                "authMethod": auth_method,
                "username": username,
                "password": password,
                "sshPrivateKey": ssh_private_key,
                "sshPassphrase": ssh_passphrase,
                "winRmDomain": win_rm_domain,
                "snmpCommunity": snmp_community,
                "snmpV3SecurityLevel": snmp_v3_security_level,
                "snmpV3AuthProtocol": snmp_v3_auth_protocol,
                "snmpV3AuthKey": snmp_v3_auth_key,
                "snmpV3PrivProtocol": snmp_v3_priv_protocol,
                "snmpV3PrivKey": snmp_v3_priv_key,
            });

            tests.push(json!({
                "id": id.to_string(),
                "hostConnectionTestId": id.to_string(),
                "projectId": project_id.to_string(),
                "hostId": host_id.map(|u| u.to_string()),
                "address": row.try_get::<Option<String>, _>("address")?,
                "port": row.try_get::<Option<i32>, _>("port")?,
                "protocol": protocol,
                "useTls": row.try_get::<Option<bool>, _>("useTls")?.unwrap_or(false),
                "credentials": credentials,
                "authMethod": auth_method,
                "username": username,
                "password": password,
                "sshPrivateKey": ssh_private_key,
                "sshPassphrase": ssh_passphrase,
                "winRmDomain": win_rm_domain,
                "snmpCommunity": snmp_community,
                "snmpV3SecurityLevel": snmp_v3_security_level,
                "snmpV3AuthProtocol": snmp_v3_auth_protocol,
                "snmpV3AuthKey": snmp_v3_auth_key,
                "snmpV3PrivProtocol": snmp_v3_priv_protocol,
                "snmpV3PrivKey": snmp_v3_priv_key,
                "trustedIdentityFingerprint": row.try_get::<Option<String>, _>("trustedIdentityFingerprint")?,
            }));
        }

        Ok((collections, tests))
    }

    /// Fails a host connection test whose credential profile was deleted since it was asked for:
    /// its probe would have nothing to log in with.
    async fn fail_host_test_without_credentials(&self, test: Uuid) -> Result<(), sqlx::Error> {
        sqlx::query(
            r#"UPDATE "HostConnectionTest"
               SET "status" = 'Failed',
                   "errorCode" = 'AuthenticationFailed',
                   "errorMessage" = 'Credentials for this test are missing or the credential profile was deleted.',
                   "completedAt" = now(),
                   "updatedAt" = now()
               WHERE "_id" = $1"#,
        )
        .bind(test)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Claims due `"VMwareVCenter"` collections + pending `"VMwareVCenterConnectionTest"` rows.
    pub async fn claim_vmware_work(
        &self,
        probe_id: &str,
        running_ids: &[Uuid],
        now: DateTime<Utc>,
    ) -> Result<(Vec<Value>, Vec<Value>), sqlx::Error> {
        let Some(probe_uuid) = parse_uuid(probe_id) else {
            return Ok((Vec::new(), Vec::new()));
        };
        let col_limit =
            (AGENTLESS_COLLECTION_CLAIM_CAP - i64::try_from(running_ids.len()).unwrap_or(0)).max(0);
        let mut collections = Vec::new();
        if col_limit > 0 {
            let rows = sqlx::query(
                r#"WITH "due" AS (
                     SELECT v."_id",
                            GREATEST(1, COALESCE(v."collectionIntervalInMinutes", 5)) AS "intervalMins"
                     FROM "VMwareVCenter" v
                     INNER JOIN "Project" p ON v."projectId" = p."_id"
                     WHERE v."collectionProbeId" = $1
                       AND v."collectionMethod" = 'Probe'
                       AND v."isArchived" = false
                       AND v."deletedAt" IS NULL
                       AND (v."nextCollectionAt" <= $2 OR (v."nextCollectionAt" IS NULL AND v."collectionStatus" IS NULL))
                       AND NOT (v."_id" = ANY($4::uuid[]))
                       AND p."deletedAt" IS NULL
                       AND p."isBlocked" = false
                       AND (p."paymentProviderSubscriptionStatus" IS NULL OR p."paymentProviderSubscriptionStatus" = ANY($5::text[]))
                       AND (p."paymentProviderMeteredSubscriptionStatus" IS NULL OR p."paymentProviderMeteredSubscriptionStatus" = ANY($5::text[]))
                     ORDER BY v."nextCollectionAt" ASC NULLS FIRST
                     LIMIT $3
                     FOR NO KEY UPDATE OF v SKIP LOCKED
                   ),
                   "claimed" AS (
                     UPDATE "VMwareVCenter" AS v
                     SET "lastCollectionAt" = $2,
                         "nextCollectionAt" = $2 + make_interval(mins => "due"."intervalMins"::int),
                         "updatedAt" = CURRENT_TIMESTAMP
                     FROM "due"
                     WHERE v."_id" = "due"."_id"
                     RETURNING v."_id", v."projectId", v."name", v."vcenterUrl",
                               v."vcenterUsername", v."vcenterPassword",
                               v."trustedCertificateFingerprint", v."collectionSettingsVersion",
                               "due"."intervalMins" AS "collectionIntervalInMinutes"
                   )
                   SELECT * FROM "claimed""#,
            )
            .bind(probe_uuid)
            .bind(now)
            .bind(col_limit)
            .bind(running_ids)
            .bind(active_statuses())
            .fetch_all(&self.pool)
            .await?;

            for row in rows {
                let id: Uuid = row.try_get("_id")?;
                let project_id: Uuid = row.try_get("projectId")?;
                let name: Option<String> = row.try_get("name")?;
                let username: Option<String> = row.try_get("vcenterUsername")?;
                let password: Option<String> = self.reveal_opt(row.try_get("vcenterPassword")?);
                let interval_mins: i32 = row.try_get("collectionIntervalInMinutes")?;
                collections.push(json!({
                    "id": id.to_string(),
                    "vmwareVCenterId": id.to_string(),
                    "projectId": project_id.to_string(),
                    "name": name,
                    "vcenterName": name,
                    "vcenterUrl": row.try_get::<Option<String>, _>("vcenterUrl")?,
                    "username": username,
                    "vcenterUsername": username,
                    "password": password,
                    "vcenterPassword": password,
                    "trustedCertificateFingerprint": row.try_get::<Option<String>, _>("trustedCertificateFingerprint")?,
                    "collectionIntervalInMinutes": interval_mins,
                    "settingsVersion": row.try_get::<Option<i32>, _>("collectionSettingsVersion")?,
                }));
            }
        }

        let test_rows = sqlx::query(
            r#"WITH "pending" AS (
                 SELECT t."_id", t."createdAt", t."vcenterPassword"
                 FROM "VMwareVCenterConnectionTest" t
                 WHERE t."probeId" = $1
                   AND t."status" = 'Pending'
                   AND t."deletedAt" IS NULL
                 ORDER BY t."createdAt" ASC
                 LIMIT $2
                 FOR NO KEY UPDATE OF t SKIP LOCKED
               ),
               "claimed" AS (
                 UPDATE "VMwareVCenterConnectionTest" AS t
                 SET "status" = 'Running',
                     "claimedAt" = now(),
                     "vcenterPassword" = NULL,
                     "updatedAt" = now()
                 FROM "pending"
                 WHERE t."_id" = "pending"."_id"
                 RETURNING t."_id", t."projectId", t."vmwareVCenterId", t."vcenterUrl",
                           t."vcenterUsername",
                           t."trustedCertificateFingerprint"
               )
               SELECT "claimed".*, "pending"."vcenterPassword"
               FROM "claimed"
               INNER JOIN "pending" ON "pending"."_id" = "claimed"."_id"
               ORDER BY "pending"."createdAt" ASC"#,
        )
        .bind(probe_uuid)
        .bind(AGENTLESS_TEST_BATCH_SIZE)
        .fetch_all(&self.pool)
        .await?;

        let mut tests = Vec::with_capacity(test_rows.len());
        for row in test_rows {
            let id: Uuid = row.try_get("_id")?;
            let project_id: Uuid = row.try_get("projectId")?;
            let vc_id: Option<Uuid> = row.try_get("vmwareVCenterId")?;
            let username: Option<String> = row.try_get("vcenterUsername")?;
            let password: Option<String> = self.reveal_opt(row.try_get("vcenterPassword")?);
            tests.push(json!({
                "id": id.to_string(),
                "vmwareVCenterConnectionTestId": id.to_string(),
                "vmwareConnectionTestId": id.to_string(),
                "projectId": project_id.to_string(),
                "vmwareVCenterId": vc_id.map(|u| u.to_string()),
                "vcenterUrl": row.try_get::<Option<String>, _>("vcenterUrl")?,
                "username": username,
                "vcenterUsername": username,
                "password": password,
                "vcenterPassword": password,
                "trustedCertificateFingerprint": row.try_get::<Option<String>, _>("trustedCertificateFingerprint")?,
            }));
        }

        Ok((collections, tests))
    }

    /// Claims due `"XcpNgConnection"` collections + pending `"XcpNgConnectionTest"` rows,
    /// attaching per-pool events cursor state (`events`) for Xen Orchestra connections with an
    /// API token and for XAPI connections (`XcpNgProbeEvents.attachEventsJobs`).
    pub async fn claim_xcp_ng_work(
        &self,
        probe_id: &str,
        running_ids: &[Uuid],
        now: DateTime<Utc>,
    ) -> Result<(Vec<Value>, Vec<Value>), sqlx::Error> {
        self.claim_xcp_ng_work_inner(probe_id, running_ids, now, true)
            .await
    }

    /// Claims only pending `"XcpNgConnectionTest"` rows (used when telemetry ingestion is
    /// disabled so collections are skipped while connection tests still run).
    pub async fn claim_xcp_ng_tests_only(
        &self,
        probe_id: &str,
        now: DateTime<Utc>,
    ) -> Result<Vec<Value>, sqlx::Error> {
        let (_, tests) = self
            .claim_xcp_ng_work_inner(probe_id, &[], now, false)
            .await?;
        Ok(tests)
    }

    async fn claim_xcp_ng_work_inner(
        &self,
        probe_id: &str,
        running_ids: &[Uuid],
        now: DateTime<Utc>,
        include_collections: bool,
    ) -> Result<(Vec<Value>, Vec<Value>), sqlx::Error> {
        let Some(probe_uuid) = parse_uuid(probe_id) else {
            return Ok((Vec::new(), Vec::new()));
        };
        let col_limit = if include_collections {
            (AGENTLESS_COLLECTION_CLAIM_CAP - i64::try_from(running_ids.len()).unwrap_or(0)).max(0)
        } else {
            0
        };
        let mut collections = Vec::new();
        let mut project_id_by_connection_id: HashMap<String, Uuid> = HashMap::new();
        if col_limit > 0 {
            let rows = sqlx::query(
                r#"WITH "due" AS (
                     SELECT c."_id",
                            GREATEST(1, COALESCE(c."collectionIntervalInMinutes", 5)) AS "intervalMins"
                     FROM "XcpNgConnection" c
                     INNER JOIN "Project" p ON c."projectId" = p."_id"
                     WHERE c."collectionProbeId" = $1
                       AND c."deletedAt" IS NULL
                       AND (c."nextCollectionAt" <= $2 OR (c."nextCollectionAt" IS NULL AND c."collectionStatus" IS NULL))
                       AND NOT (c."_id" = ANY($4::uuid[]))
                       AND p."deletedAt" IS NULL
                       AND p."isBlocked" = false
                       AND (p."paymentProviderSubscriptionStatus" IS NULL OR p."paymentProviderSubscriptionStatus" = ANY($5::text[]))
                       AND (p."paymentProviderMeteredSubscriptionStatus" IS NULL OR p."paymentProviderMeteredSubscriptionStatus" = ANY($5::text[]))
                     ORDER BY c."nextCollectionAt" ASC NULLS FIRST
                     LIMIT $3
                     FOR NO KEY UPDATE OF c SKIP LOCKED
                   ),
                   "claimed" AS (
                     UPDATE "XcpNgConnection" AS c
                     SET "lastCollectionAt" = $2,
                         "nextCollectionAt" = $2 + make_interval(mins => "due"."intervalMins"::int),
                         "updatedAt" = CURRENT_TIMESTAMP
                     FROM "due"
                     WHERE c."_id" = "due"."_id"
                     RETURNING c."_id", c."projectId", c."name", c."address", c."connectionType",
                               c."username", c."password", c."apiToken", c."openMetricsSecret",
                               c."trustedCertificateFingerprint", c."collectionSettingsVersion",
                               c."xapiPoolId", c."xapiMasterAddress", c."xapiPoolHosts",
                               c."messageWatermark", "due"."intervalMins" AS "collectionIntervalInMinutes"
                   )
                   SELECT * FROM "claimed""#,
            )
            .bind(probe_uuid)
            .bind(now)
            .bind(col_limit)
            .bind(running_ids)
            .bind(active_statuses())
            .fetch_all(&self.pool)
            .await?;

            for row in rows {
                let id: Uuid = row.try_get("_id")?;
                let project_id: Uuid = row.try_get("projectId")?;
                let name: Option<String> = row.try_get("name")?;
                let address: Option<String> = row.try_get("address")?;
                let interval_mins: i32 = row.try_get("collectionIntervalInMinutes")?;
                project_id_by_connection_id.insert(id.to_string(), project_id);
                collections.push(json!({
                    "id": id.to_string(),
                    "xcpNgConnectionId": id.to_string(),
                    "projectId": project_id.to_string(),
                    "name": name,
                    "connectionName": name.unwrap_or_default(),
                    "address": address,
                    "endpointUrl": address,
                    "connectionType": row.try_get::<Option<String>, _>("connectionType")?,
                    "collectionIntervalInMinutes": interval_mins,
                    "username": row.try_get::<Option<String>, _>("username")?,
                    "password": self.reveal_opt(row.try_get("password")?),
                    "apiToken": self.reveal_opt(row.try_get("apiToken")?),
                    "openMetricsSecret": self.reveal_opt(row.try_get("openMetricsSecret")?),
                    "trustedCertificateFingerprint": row.try_get::<Option<String>, _>("trustedCertificateFingerprint")?,
                    "settingsVersion": row.try_get::<Option<i32>, _>("collectionSettingsVersion")?,
                    "xapiPoolId": row.try_get::<Option<String>, _>("xapiPoolId")?,
                    "xapiMasterAddress": row.try_get::<Option<String>, _>("xapiMasterAddress")?,
                    "xapiPoolHosts": row.try_get::<Option<Value>, _>("xapiPoolHosts")?,
                    "messageWatermark": row.try_get::<Option<Value>, _>("messageWatermark")?,
                }));
            }

            if !collections.is_empty() {
                xcp_ng_events::attach_events_jobs_pg(
                    &self.pool,
                    &mut collections,
                    &project_id_by_connection_id,
                    now,
                )
                .await;
            }
        }

        let test_rows = sqlx::query(
            r#"WITH "pending" AS (
                 SELECT t."_id", t."createdAt", t."password", t."apiToken", t."openMetricsSecret"
                 FROM "XcpNgConnectionTest" t
                 WHERE t."probeId" = $1
                   AND t."status" = 'Pending'
                   AND t."deletedAt" IS NULL
                 ORDER BY t."createdAt" ASC
                 LIMIT $2
                 FOR NO KEY UPDATE OF t SKIP LOCKED
               ),
               "claimed" AS (
                 UPDATE "XcpNgConnectionTest" AS t
                 SET "status" = 'Running',
                     "claimedAt" = now(),
                     "password" = NULL,
                     "apiToken" = NULL,
                     "openMetricsSecret" = NULL,
                     "updatedAt" = now()
                 FROM "pending"
                 WHERE t."_id" = "pending"."_id"
                 RETURNING t."_id", t."projectId", t."xcpNgConnectionId", t."address",
                           t."connectionType", t."username", t."trustedCertificateFingerprint"
               )
               SELECT "claimed".*, "pending"."password", "pending"."apiToken", "pending"."openMetricsSecret"
               FROM "claimed"
               INNER JOIN "pending" ON "pending"."_id" = "claimed"."_id"
               ORDER BY "pending"."createdAt" ASC"#,
        )
        .bind(probe_uuid)
        .bind(AGENTLESS_TEST_BATCH_SIZE)
        .fetch_all(&self.pool)
        .await?;

        let mut tests = Vec::with_capacity(test_rows.len());
        for row in test_rows {
            let id: Uuid = row.try_get("_id")?;
            let project_id: Uuid = row.try_get("projectId")?;
            let conn_id: Option<Uuid> = row.try_get("xcpNgConnectionId")?;
            let address: Option<String> = row.try_get("address")?;
            tests.push(json!({
                "id": id.to_string(),
                "xcpNgConnectionTestId": id.to_string(),
                "projectId": project_id.to_string(),
                "xcpNgConnectionId": conn_id.map(|u| u.to_string()),
                "address": address,
                "endpointUrl": address,
                "connectionType": row.try_get::<Option<String>, _>("connectionType")?,
                "username": row.try_get::<Option<String>, _>("username")?,
                "password": self.reveal_opt(row.try_get("password")?),
                "apiToken": self.reveal_opt(row.try_get("apiToken")?),
                "openMetricsSecret": self.reveal_opt(row.try_get("openMetricsSecret")?),
                "trustedCertificateFingerprint": row.try_get::<Option<String>, _>("trustedCertificateFingerprint")?,
            }));
        }

        Ok((collections, tests))
    }

    /// Claims due `"StorageArrayConnection"` collections + pending `"StorageArrayConnectionTest"` rows.
    pub async fn claim_storage_array_work(
        &self,
        probe_id: &str,
        running_ids: &[Uuid],
        now: DateTime<Utc>,
    ) -> Result<(Vec<Value>, Vec<Value>), sqlx::Error> {
        let Some(probe_uuid) = parse_uuid(probe_id) else {
            return Ok((Vec::new(), Vec::new()));
        };
        let col_limit = (STORAGE_ARRAY_COLLECTION_CLAIM_CAP
            - i64::try_from(running_ids.len()).unwrap_or(0))
        .max(0);
        let mut collections = Vec::new();
        if col_limit > 0 {
            let rows = sqlx::query(
                r#"WITH "due" AS (
                     SELECT s."_id",
                            GREATEST(1, COALESCE(s."collectionIntervalInMinutes", 5)) AS "intervalMins"
                     FROM "StorageArrayConnection" s
                     INNER JOIN "Project" p ON s."projectId" = p."_id"
                     WHERE s."collectionProbeId" = $1
                       AND s."deletedAt" IS NULL
                       AND (s."nextCollectionAt" <= $2 OR (s."nextCollectionAt" IS NULL AND s."collectionStatus" IS NULL))
                       AND NOT (s."_id" = ANY($4::uuid[]))
                       AND p."deletedAt" IS NULL
                       AND p."isBlocked" = false
                       AND (p."paymentProviderSubscriptionStatus" IS NULL OR p."paymentProviderSubscriptionStatus" = ANY($5::text[]))
                       AND (p."paymentProviderMeteredSubscriptionStatus" IS NULL OR p."paymentProviderMeteredSubscriptionStatus" = ANY($5::text[]))
                     ORDER BY s."nextCollectionAt" ASC NULLS FIRST
                     LIMIT $3
                     FOR NO KEY UPDATE OF s SKIP LOCKED
                   ),
                   "claimed" AS (
                     UPDATE "StorageArrayConnection" AS s
                     SET "lastCollectionAt" = $2,
                         "nextCollectionAt" = $2 + make_interval(mins => "due"."intervalMins"::int),
                         "updatedAt" = CURRENT_TIMESTAMP
                     FROM "due"
                     WHERE s."_id" = "due"."_id"
                     RETURNING s."_id", s."projectId", s."name", s."address", s."storageSystem",
                               s."username", s."password", s."trustedCertificateFingerprint",
                               s."collectionIntervalInMinutes", s."collectionSettingsVersion"
                   )
                   SELECT * FROM "claimed""#,
            )
            .bind(probe_uuid)
            .bind(now)
            .bind(col_limit)
            .bind(running_ids)
            .bind(active_statuses())
            .fetch_all(&self.pool)
            .await?;

            for row in rows {
                let id: Uuid = row.try_get("_id")?;
                let project_id: Uuid = row.try_get("projectId")?;
                let address: Option<String> = row.try_get("address")?;
                let name: Option<String> = row.try_get("name")?;
                let interval_mins: i32 = row
                    .try_get::<Option<i32>, _>("collectionIntervalInMinutes")?
                    .filter(|&v| v > 0)
                    .unwrap_or(5);
                collections.push(json!({
                    "id": id.to_string(),
                    "storageArrayConnectionId": id.to_string(),
                    "projectId": project_id.to_string(),
                    "name": name,
                    "connectionName": name.as_deref().unwrap_or(""),
                    "address": address,
                    "managementUrl": address,
                    "storageSystem": row.try_get::<Option<String>, _>("storageSystem")?,
                    "username": row.try_get::<Option<String>, _>("username")?,
                    "password": self.reveal_opt(row.try_get("password")?),
                    "trustedCertificateFingerprint": row.try_get::<Option<String>, _>("trustedCertificateFingerprint")?,
                    "collectionIntervalInMinutes": interval_mins,
                    "settingsVersion": row.try_get::<Option<i32>, _>("collectionSettingsVersion")?.unwrap_or(0),
                }));
            }
        }

        let test_rows = sqlx::query(
            r#"WITH "pending" AS (
                 SELECT t."_id", t."createdAt", t."password"
                 FROM "StorageArrayConnectionTest" t
                 WHERE t."probeId" = $1
                   AND t."status" = 'Pending'
                   AND t."deletedAt" IS NULL
                 ORDER BY t."createdAt" ASC
                 LIMIT $2
                 FOR NO KEY UPDATE OF t SKIP LOCKED
               ),
               "claimed" AS (
                 UPDATE "StorageArrayConnectionTest" AS t
                 SET "status" = 'Running',
                     "claimedAt" = now(),
                     "password" = NULL,
                     "updatedAt" = now()
                 FROM "pending"
                 WHERE t."_id" = "pending"."_id"
                 RETURNING t."_id", t."projectId", t."storageArrayConnectionId", t."address",
                           t."storageSystem", t."username",
                           t."trustedCertificateFingerprint"
               )
               SELECT "claimed".*, "pending"."password"
               FROM "claimed"
               INNER JOIN "pending" ON "pending"."_id" = "claimed"."_id"
               ORDER BY "pending"."createdAt" ASC"#,
        )
        .bind(probe_uuid)
        .bind(AGENTLESS_TEST_BATCH_SIZE)
        .fetch_all(&self.pool)
        .await?;

        let mut tests = Vec::with_capacity(test_rows.len());
        for row in test_rows {
            let id: Uuid = row.try_get("_id")?;
            let project_id: Uuid = row.try_get("projectId")?;
            let conn_id: Option<Uuid> = row.try_get("storageArrayConnectionId")?;
            let address: Option<String> = row.try_get("address")?;
            tests.push(json!({
                "id": id.to_string(),
                "storageArrayConnectionTestId": id.to_string(),
                "projectId": project_id.to_string(),
                "storageArrayConnectionId": conn_id.map(|u| u.to_string()),
                "address": address,
                "managementUrl": address,
                "storageSystem": row.try_get::<Option<String>, _>("storageSystem")?,
                "username": row.try_get::<Option<String>, _>("username")?,
                "password": self.reveal_opt(row.try_get("password")?),
                "trustedCertificateFingerprint": row.try_get::<Option<String>, _>("trustedCertificateFingerprint")?,
            }));
        }

        Ok((collections, tests))
    }

    /// Claims due `"OpenStackCloud"` collections + pending `"OpenStackCloudConnectionTest"` rows.
    pub async fn claim_openstack_work(
        &self,
        probe_id: &str,
        running_ids: &[Uuid],
        now: DateTime<Utc>,
    ) -> Result<(Vec<Value>, Vec<Value>), sqlx::Error> {
        let Some(probe_uuid) = parse_uuid(probe_id) else {
            return Ok((Vec::new(), Vec::new()));
        };
        let col_limit =
            (AGENTLESS_COLLECTION_CLAIM_CAP - i64::try_from(running_ids.len()).unwrap_or(0)).max(0);
        let mut collections = Vec::new();
        if col_limit > 0 {
            let rows = sqlx::query(
                r#"WITH "due" AS (
                     SELECT o."_id",
                            GREATEST(1, COALESCE(o."collectionIntervalInMinutes", 5)) AS "intervalMins"
                     FROM "OpenStackCloud" o
                     INNER JOIN "Project" p ON o."projectId" = p."_id"
                     WHERE o."collectionProbeId" = $1
                       AND o."collectionMethod" = 'Probe'
                       AND o."isArchived" = false
                       AND o."deletedAt" IS NULL
                       AND (o."nextCollectionAt" <= $2 OR (o."nextCollectionAt" IS NULL AND o."collectionStatus" IS NULL))
                       AND NOT (o."_id" = ANY($4::uuid[]))
                       AND p."deletedAt" IS NULL
                       AND p."isBlocked" = false
                       AND (p."paymentProviderSubscriptionStatus" IS NULL OR p."paymentProviderSubscriptionStatus" = ANY($5::text[]))
                       AND (p."paymentProviderMeteredSubscriptionStatus" IS NULL OR p."paymentProviderMeteredSubscriptionStatus" = ANY($5::text[]))
                     ORDER BY o."nextCollectionAt" ASC NULLS FIRST
                     LIMIT $3
                     FOR NO KEY UPDATE OF o SKIP LOCKED
                   ),
                   "claimed" AS (
                     UPDATE "OpenStackCloud" AS o
                     SET "lastCollectionAt" = $2,
                         "nextCollectionAt" = $2 + make_interval(mins => "due"."intervalMins"::int),
                         "updatedAt" = CURRENT_TIMESTAMP
                     FROM "due"
                     WHERE o."_id" = "due"."_id"
                     RETURNING o."_id", o."projectId", o."name", o."authUrl",
                               o."credentialKind", o."applicationCredentialId",
                               o."keystoneUsername", o."credentialSecret",
                               o."userDomainName", o."projectName", o."projectDomainName",
                               o."endpointInterface", o."collectionRegions",
                               o."collectionOptions", o."instanceMetricsOptions",
                               o."trustedCertificateFingerprints",
                               o."collectionIntervalInMinutes", o."collectionSettingsVersion"
                   )
                   SELECT * FROM "claimed""#,
            )
            .bind(probe_uuid)
            .bind(now)
            .bind(col_limit)
            .bind(running_ids)
            .bind(active_statuses())
            .fetch_all(&self.pool)
            .await?;

            for row in rows {
                let id: Uuid = row.try_get("_id")?;
                let project_id: Uuid = row.try_get("projectId")?;
                let name: Option<String> = row.try_get("name")?;
                let credential_kind: Option<String> = row.try_get("credentialKind")?;
                let app_cred_id: Option<String> = row.try_get("applicationCredentialId")?;
                let keystone_username: Option<String> = row.try_get("keystoneUsername")?;
                let credential_secret = self.reveal_opt(row.try_get("credentialSecret")?);
                let user_domain_name: Option<String> = row.try_get("userDomainName")?;
                let project_name: Option<String> = row.try_get("projectName")?;
                let project_domain_name: Option<String> = row.try_get("projectDomainName")?;
                let credential = build_openstack_credential(
                    credential_kind.as_deref(),
                    app_cred_id.as_deref(),
                    keystone_username.as_deref(),
                    credential_secret.as_deref(),
                    user_domain_name.as_deref(),
                    project_name.as_deref(),
                    project_domain_name.as_deref(),
                );
                let endpoint_interface = row
                    .try_get::<Option<String>, _>("endpointInterface")?
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| "public".to_string());
                let collection_regions: Option<Value> = row.try_get("collectionRegions")?;
                let regions = collection_regions
                    .clone()
                    .filter(Value::is_array)
                    .unwrap_or_else(|| json!([]));
                let collection_options: Option<Value> = row.try_get("collectionOptions")?;
                let instance_metrics_options: Option<Value> =
                    row.try_get("instanceMetricsOptions")?;
                let options = merge_openstack_job_options(
                    collection_options.as_ref(),
                    instance_metrics_options.as_ref(),
                );
                let fingerprints = row
                    .try_get::<Option<Value>, _>("trustedCertificateFingerprints")?
                    .filter(Value::is_array)
                    .unwrap_or_else(|| json!([]));
                let interval_mins = row
                    .try_get::<Option<i32>, _>("collectionIntervalInMinutes")?
                    .filter(|v| *v >= 1)
                    .unwrap_or(5);
                let settings_version = row
                    .try_get::<Option<i32>, _>("collectionSettingsVersion")?
                    .unwrap_or(0);
                let mut item = json!({
                    "id": id.to_string(),
                    "openStackCloudId": id.to_string(),
                    "projectId": project_id.to_string(),
                    "name": name,
                    "cloudName": name.as_deref().unwrap_or(""),
                    "authUrl": row.try_get::<Option<String>, _>("authUrl")?,
                    "credentialKind": credential_kind,
                    "applicationCredentialId": app_cred_id,
                    "keystoneUsername": keystone_username,
                    "credentialSecret": credential_secret,
                    "userDomainName": user_domain_name,
                    "projectName": project_name,
                    "projectDomainName": project_domain_name,
                    "endpointInterface": endpoint_interface,
                    "collectionRegions": collection_regions,
                    "regions": regions,
                    "collectionOptions": collection_options,
                    "trustedCertificateFingerprints": fingerprints,
                    "collectionIntervalInMinutes": interval_mins,
                    "settingsVersion": settings_version,
                });
                if let Some(cred) = credential {
                    item["credential"] = cred;
                }
                if let Some(opts) = options {
                    item["options"] = opts;
                }
                collections.push(item);
            }
        }

        let test_rows = sqlx::query(
            r#"WITH "pending" AS (
                 SELECT t."_id", t."createdAt", t."credentialSecret"
                 FROM "OpenStackCloudConnectionTest" t
                 WHERE t."probeId" = $1
                   AND t."status" = 'Pending'
                   AND t."deletedAt" IS NULL
                 ORDER BY t."createdAt" ASC
                 LIMIT $2
                 FOR NO KEY UPDATE OF t SKIP LOCKED
               ),
               "claimed" AS (
                 UPDATE "OpenStackCloudConnectionTest" AS t
                 SET "status" = 'Running',
                     "claimedAt" = now(),
                     "credentialSecret" = NULL,
                     "updatedAt" = now()
                 FROM "pending"
                 WHERE t."_id" = "pending"."_id"
                 RETURNING t."_id", t."projectId", t."openStackCloudId", t."authUrl",
                           t."credentialKind", t."applicationCredentialId",
                           t."keystoneUsername",
                           t."userDomainName", t."projectName", t."projectDomainName",
                           t."endpointInterface", t."collectionRegions",
                           t."trustedCertificateFingerprints"
               )
               SELECT "claimed".*, "pending"."credentialSecret"
               FROM "claimed"
               INNER JOIN "pending" ON "pending"."_id" = "claimed"."_id"
               ORDER BY "pending"."createdAt" ASC"#,
        )
        .bind(probe_uuid)
        .bind(OPENSTACK_TEST_BATCH_SIZE)
        .fetch_all(&self.pool)
        .await?;

        let mut tests = Vec::with_capacity(test_rows.len());
        for row in test_rows {
            let id: Uuid = row.try_get("_id")?;
            let project_id: Uuid = row.try_get("projectId")?;
            let cloud_id: Option<Uuid> = row.try_get("openStackCloudId")?;
            let credential_kind: Option<String> = row.try_get("credentialKind")?;
            let app_cred_id: Option<String> = row.try_get("applicationCredentialId")?;
            let keystone_username: Option<String> = row.try_get("keystoneUsername")?;
            let credential_secret = self.reveal_opt(row.try_get("credentialSecret")?);
            let user_domain_name: Option<String> = row.try_get("userDomainName")?;
            let project_name: Option<String> = row.try_get("projectName")?;
            let project_domain_name: Option<String> = row.try_get("projectDomainName")?;
            let credential = build_openstack_credential(
                credential_kind.as_deref(),
                app_cred_id.as_deref(),
                keystone_username.as_deref(),
                credential_secret.as_deref(),
                user_domain_name.as_deref(),
                project_name.as_deref(),
                project_domain_name.as_deref(),
            );
            let endpoint_interface = row
                .try_get::<Option<String>, _>("endpointInterface")?
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "public".to_string());
            let collection_regions: Option<Value> = row.try_get("collectionRegions")?;
            let regions = collection_regions
                .clone()
                .filter(Value::is_array)
                .unwrap_or_else(|| json!([]));
            let fingerprints = row
                .try_get::<Option<Value>, _>("trustedCertificateFingerprints")?
                .filter(Value::is_array)
                .unwrap_or_else(|| json!([]));
            let mut item = json!({
                "id": id.to_string(),
                "openStackCloudConnectionTestId": id.to_string(),
                "openStackConnectionTestId": id.to_string(),
                "projectId": project_id.to_string(),
                "openStackCloudId": cloud_id.map(|u| u.to_string()),
                "authUrl": row.try_get::<Option<String>, _>("authUrl")?,
                "credentialKind": credential_kind,
                "applicationCredentialId": app_cred_id,
                "keystoneUsername": keystone_username,
                "credentialSecret": credential_secret,
                "userDomainName": user_domain_name,
                "projectName": project_name,
                "projectDomainName": project_domain_name,
                "endpointInterface": endpoint_interface,
                "collectionRegions": collection_regions,
                "regions": regions,
                "trustedCertificateFingerprints": fingerprints,
            });
            if let Some(cred) = credential {
                item["credential"] = cred;
            }
            tests.push(item);
        }

        Ok((collections, tests))
    }

    /// Claims due OpenStack API checks and lifecycle checks (`POST /probe/openstack/checks/work`).
    pub async fn claim_openstack_checks_work(
        &self,
        probe_id: &str,
        running_api_ids: &[Uuid],
        running_lifecycle_ids: &[Uuid],
        now: DateTime<Utc>,
    ) -> Result<(Vec<Value>, Vec<Value>), sqlx::Error> {
        let Some(probe_uuid) = parse_uuid(probe_id) else {
            return Ok((Vec::new(), Vec::new()));
        };

        let api_checks = self
            .claim_openstack_api_checks(probe_uuid, running_api_ids, now)
            .await?;
        let lifecycle_checks = self
            .claim_openstack_lifecycle_checks(probe_uuid, running_lifecycle_ids, now)
            .await?;

        Ok((api_checks, lifecycle_checks))
    }

    async fn claim_openstack_api_checks(
        &self,
        probe_uuid: Uuid,
        running_api_ids: &[Uuid],
        now: DateTime<Utc>,
    ) -> Result<Vec<Value>, sqlx::Error> {
        let api_limit = (OPENSTACK_API_CHECK_CLAIM_CAP
            - i64::try_from(running_api_ids.len()).unwrap_or(0))
        .max(0);
        if api_limit <= 0 {
            return Ok(Vec::new());
        }

        let rows = sqlx::query(
            r#"WITH "due" AS (
                 SELECT c."_id",
                        GREATEST(1, COALESCE(c."apiCheckIntervalInMinutes", 5)) AS "intervalMins",
                        cloud."name" AS "cloudName",
                        COALESCE(NULLIF(c."authUrl", ''), cloud."authUrl") AS "effectiveAuthUrl",
                        COALESCE(NULLIF(c."endpointInterface", ''), cloud."endpointInterface") AS "effectiveEndpointInterface",
                        COALESCE(c."regions", cloud."collectionRegions") AS "effectiveRegions",
                        COALESCE(c."trustedCertificateFingerprints", cloud."trustedCertificateFingerprints") AS "effectiveFingerprints",
                        cloud."credentialKind" AS "cloudCredentialKind",
                        cloud."applicationCredentialId" AS "cloudApplicationCredentialId",
                        cloud."keystoneUsername" AS "cloudKeystoneUsername",
                        cloud."credentialSecret" AS "cloudCredentialSecret",
                        cloud."userDomainName" AS "cloudUserDomainName",
                        cloud."projectName" AS "cloudProjectName",
                        cloud."projectDomainName" AS "cloudProjectDomainName",
                        (c."probeId" IS NULL OR c."probeId" = cloud."collectionProbeId") AS "sameProbeAsCloud"
                 FROM "OpenStackCloudCheck" c
                 INNER JOIN "OpenStackCloud" cloud ON c."openStackCloudId" = cloud."_id"
                 INNER JOIN "Project" p ON c."projectId" = p."_id"
                 WHERE (c."probeId" = $1 OR (c."probeId" IS NULL AND cloud."collectionProbeId" = $1))
                   AND c."isApiCheckEnabled" = true
                   AND c."deletedAt" IS NULL
                   AND cloud."deletedAt" IS NULL
                   AND (c."nextApiCheckAt" IS NULL OR c."nextApiCheckAt" <= $2)
                   AND NOT (c."_id" = ANY($4::uuid[]))
                   AND p."deletedAt" IS NULL
                   AND p."isBlocked" = false
                   AND (p."paymentProviderSubscriptionStatus" IS NULL OR p."paymentProviderSubscriptionStatus" = ANY($5::text[]))
                   AND (p."paymentProviderMeteredSubscriptionStatus" IS NULL OR p."paymentProviderMeteredSubscriptionStatus" = ANY($5::text[]))
                 ORDER BY c."nextApiCheckAt" ASC NULLS FIRST
                 LIMIT $3
                 FOR NO KEY UPDATE OF c SKIP LOCKED
               ),
               "claimed" AS (
                 UPDATE "OpenStackCloudCheck" AS c
                 SET "lastApiCheckAt" = $2,
                     "nextApiCheckAt" = $2 + make_interval(mins => "due"."intervalMins"::int),
                     "updatedAt" = CURRENT_TIMESTAMP
                 FROM "due"
                 WHERE c."_id" = "due"."_id"
                 RETURNING c."_id", c."projectId", c."openStackCloudId",
                           c."credentialKind", c."applicationCredentialId",
                           c."keystoneUsername", c."credentialSecret",
                           c."userDomainName", c."credentialProjectName",
                           c."credentialProjectDomainName", c."settingsVersion"
               )
               SELECT "claimed".*,
                      "due"."intervalMins",
                      "due"."cloudName",
                      "due"."effectiveAuthUrl",
                      "due"."effectiveEndpointInterface",
                      "due"."effectiveRegions",
                      "due"."effectiveFingerprints",
                      "due"."cloudCredentialKind",
                      "due"."cloudApplicationCredentialId",
                      "due"."cloudKeystoneUsername",
                      "due"."cloudCredentialSecret",
                      "due"."cloudUserDomainName",
                      "due"."cloudProjectName",
                      "due"."cloudProjectDomainName",
                      "due"."sameProbeAsCloud"
               FROM "claimed"
               INNER JOIN "due" ON "due"."_id" = "claimed"."_id""#,
        )
        .bind(probe_uuid)
        .bind(now)
        .bind(api_limit)
        .bind(running_api_ids)
        .bind(active_statuses())
        .fetch_all(&self.pool)
        .await?;

        let mut api_checks = Vec::with_capacity(rows.len());
        for row in rows {
            let id: Uuid = row.try_get("_id")?;
            let cloud_id: Uuid = row.try_get("openStackCloudId")?;
            let project_id: Uuid = row.try_get("projectId")?;
            let own_secret = self.reveal_opt(row.try_get("credentialSecret")?);
            let same_probe: bool = row.try_get("sameProbeAsCloud")?;
            let use_own = own_secret.is_some();
            let (
                credential_kind,
                app_cred_id,
                keystone_username,
                credential_secret,
                user_domain_name,
                project_name,
                project_domain_name,
            ) = if use_own || !same_probe {
                (
                    row.try_get::<Option<String>, _>("credentialKind")?,
                    row.try_get::<Option<String>, _>("applicationCredentialId")?,
                    row.try_get::<Option<String>, _>("keystoneUsername")?,
                    own_secret,
                    row.try_get::<Option<String>, _>("userDomainName")?,
                    row.try_get::<Option<String>, _>("credentialProjectName")?,
                    row.try_get::<Option<String>, _>("credentialProjectDomainName")?,
                )
            } else {
                (
                    row.try_get::<Option<String>, _>("cloudCredentialKind")?,
                    row.try_get::<Option<String>, _>("cloudApplicationCredentialId")?,
                    row.try_get::<Option<String>, _>("cloudKeystoneUsername")?,
                    self.reveal_opt(row.try_get("cloudCredentialSecret")?),
                    row.try_get::<Option<String>, _>("cloudUserDomainName")?,
                    row.try_get::<Option<String>, _>("cloudProjectName")?,
                    row.try_get::<Option<String>, _>("cloudProjectDomainName")?,
                )
            };
            let credential = build_openstack_credential(
                credential_kind.as_deref(),
                app_cred_id.as_deref(),
                keystone_username.as_deref(),
                credential_secret.as_deref(),
                user_domain_name.as_deref(),
                project_name.as_deref(),
                project_domain_name.as_deref(),
            );
            let endpoint_interface = row
                .try_get::<Option<String>, _>("effectiveEndpointInterface")?
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "public".to_string());
            let regions = row
                .try_get::<Option<Value>, _>("effectiveRegions")?
                .filter(Value::is_array)
                .unwrap_or_else(|| json!([]));
            let fingerprints = row
                .try_get::<Option<Value>, _>("effectiveFingerprints")?
                .filter(Value::is_array)
                .unwrap_or_else(|| json!([]));
            let interval_mins: i32 = row.try_get("intervalMins")?;
            let cloud_name: Option<String> = row.try_get("cloudName")?;
            let settings_version = row
                .try_get::<Option<i32>, _>("settingsVersion")?
                .unwrap_or(0);
            let mut item = json!({
                "id": id.to_string(),
                "openStackCloudCheckId": id.to_string(),
                "openStackCloudId": cloud_id.to_string(),
                "projectId": project_id.to_string(),
                "cloudName": cloud_name.as_deref().unwrap_or(""),
                "authUrl": row.try_get::<Option<String>, _>("effectiveAuthUrl")?,
                "credentialKind": credential_kind,
                "applicationCredentialId": app_cred_id,
                "keystoneUsername": keystone_username,
                "credentialSecret": credential_secret,
                "userDomainName": user_domain_name,
                "projectName": project_name,
                "projectDomainName": project_domain_name,
                "endpointInterface": endpoint_interface,
                "regions": regions,
                "trustedCertificateFingerprints": fingerprints,
                "settingsVersion": settings_version,
                "intervalInMinutes": interval_mins,
            });
            if let Some(cred) = credential {
                item["credential"] = cred;
            }
            api_checks.push(item);
        }

        Ok(api_checks)
    }

    async fn claim_openstack_lifecycle_checks(
        &self,
        probe_uuid: Uuid,
        running_lifecycle_ids: &[Uuid],
        now: DateTime<Utc>,
    ) -> Result<Vec<Value>, sqlx::Error> {
        let lc_limit = (OPENSTACK_LIFECYCLE_CHECK_CLAIM_CAP
            - i64::try_from(running_lifecycle_ids.len()).unwrap_or(0))
        .max(0);
        if lc_limit <= 0 {
            return Ok(Vec::new());
        }

        let rows = sqlx::query(
            r#"WITH "due" AS (
                 SELECT c."_id",
                        GREATEST(5, COALESCE(c."lifecycleCheckIntervalInMinutes", 60)) AS "intervalMins",
                        cloud."name" AS "cloudName",
                        COALESCE(NULLIF(c."authUrl", ''), cloud."authUrl") AS "effectiveAuthUrl",
                        COALESCE(NULLIF(c."endpointInterface", ''), cloud."endpointInterface") AS "effectiveEndpointInterface",
                        COALESCE(c."regions", cloud."collectionRegions") AS "effectiveRegions",
                        COALESCE(c."trustedCertificateFingerprints", cloud."trustedCertificateFingerprints") AS "effectiveFingerprints"
                 FROM "OpenStackCloudCheck" c
                 INNER JOIN "OpenStackCloud" cloud ON c."openStackCloudId" = cloud."_id"
                 INNER JOIN "Project" p ON c."projectId" = p."_id"
                 WHERE (c."probeId" = $1 OR (c."probeId" IS NULL AND cloud."collectionProbeId" = $1))
                   AND (c."isLifecycleCheckEnabled" = true OR c."isSweepPending" = true)
                   AND c."deletedAt" IS NULL
                   AND cloud."deletedAt" IS NULL
                   AND (
                     c."nextLifecycleCheckAt" IS NULL
                     OR c."nextLifecycleCheckAt" <= $2
                     OR c."lifecycleRunRequestedAt" IS NOT NULL
                   )
                   AND NOT (c."_id" = ANY($4::uuid[]))
                   AND p."deletedAt" IS NULL
                   AND p."isBlocked" = false
                   AND (p."paymentProviderSubscriptionStatus" IS NULL OR p."paymentProviderSubscriptionStatus" = ANY($5::text[]))
                   AND (p."paymentProviderMeteredSubscriptionStatus" IS NULL OR p."paymentProviderMeteredSubscriptionStatus" = ANY($5::text[]))
                 ORDER BY c."lifecycleRunRequestedAt" ASC NULLS LAST, c."nextLifecycleCheckAt" ASC NULLS FIRST
                 LIMIT $3
                 FOR NO KEY UPDATE OF c SKIP LOCKED
               ),
               "claimed" AS (
                 UPDATE "OpenStackCloudCheck" AS c
                 SET "lastLifecycleCheckAt" = $2,
                     "nextLifecycleCheckAt" = $2 + make_interval(mins => "due"."intervalMins"::int),
                     "lifecycleRunRequestedAt" = NULL,
                     "updatedAt" = CURRENT_TIMESTAMP
                 FROM "due"
                 WHERE c."_id" = "due"."_id"
                 RETURNING c."_id", c."projectId", c."openStackCloudId",
                           c."credentialKind", c."applicationCredentialId",
                           c."keystoneUsername", c."credentialSecret",
                           c."userDomainName", c."credentialProjectName",
                           c."credentialProjectDomainName", c."lifecycleProjectName",
                           c."pinnedLifecycleProjectId", c."lifecycleCheckOptions",
                           c."osProfilerKey", c."isLifecycleCheckEnabled",
                           c."settingsVersion"
               )
               SELECT "claimed".*,
                      "due"."intervalMins",
                      "due"."cloudName",
                      "due"."effectiveAuthUrl",
                      "due"."effectiveEndpointInterface",
                      "due"."effectiveRegions",
                      "due"."effectiveFingerprints"
               FROM "claimed"
               INNER JOIN "due" ON "due"."_id" = "claimed"."_id""#,
        )
        .bind(probe_uuid)
        .bind(now)
        .bind(lc_limit)
        .bind(running_lifecycle_ids)
        .bind(active_statuses())
        .fetch_all(&self.pool)
        .await?;

        let mut lifecycle_checks = Vec::with_capacity(rows.len());
        for row in rows {
            let id: Uuid = row.try_get("_id")?;
            let cloud_id: Uuid = row.try_get("openStackCloudId")?;
            let project_id: Uuid = row.try_get("projectId")?;
            let credential_kind: Option<String> = row.try_get("credentialKind")?;
            let app_cred_id: Option<String> = row.try_get("applicationCredentialId")?;
            let keystone_username: Option<String> = row.try_get("keystoneUsername")?;
            let credential_secret = self.reveal_opt(row.try_get("credentialSecret")?);
            let user_domain_name: Option<String> = row.try_get("userDomainName")?;
            let cred_project_name: Option<String> = row.try_get("credentialProjectName")?;
            let cred_project_domain: Option<String> = row.try_get("credentialProjectDomainName")?;
            let lifecycle_project_name: Option<String> = row.try_get("lifecycleProjectName")?;
            let credential = build_openstack_credential(
                credential_kind.as_deref(),
                app_cred_id.as_deref(),
                keystone_username.as_deref(),
                credential_secret.as_deref(),
                user_domain_name.as_deref(),
                cred_project_name
                    .as_deref()
                    .or(lifecycle_project_name.as_deref()),
                cred_project_domain.as_deref(),
            );
            let endpoint_interface = row
                .try_get::<Option<String>, _>("effectiveEndpointInterface")?
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "public".to_string());
            let regions = row
                .try_get::<Option<Value>, _>("effectiveRegions")?
                .filter(Value::is_array)
                .unwrap_or_else(|| json!([]));
            let fingerprints = row
                .try_get::<Option<Value>, _>("effectiveFingerprints")?
                .filter(Value::is_array)
                .unwrap_or_else(|| json!([]));
            let interval_mins: i32 = row.try_get("intervalMins")?;
            let cloud_name: Option<String> = row.try_get("cloudName")?;
            let pinned_project_id: Option<String> = row.try_get("pinnedLifecycleProjectId")?;
            let lifecycle_check_options: Option<Value> = row.try_get("lifecycleCheckOptions")?;
            let options = lifecycle_check_options
                .clone()
                .filter(Value::is_object)
                .unwrap_or_else(|| json!({}));
            let os_profiler_key = self.reveal_opt(row.try_get("osProfilerKey")?);
            let is_lifecycle_enabled: bool = row.try_get("isLifecycleCheckEnabled")?;
            let settings_version = row
                .try_get::<Option<i32>, _>("settingsVersion")?
                .unwrap_or(0);
            let mut item = json!({
                "id": id.to_string(),
                "openStackCloudCheckId": id.to_string(),
                "openStackCloudId": cloud_id.to_string(),
                "projectId": project_id.to_string(),
                "cloudName": cloud_name.as_deref().unwrap_or(""),
                "authUrl": row.try_get::<Option<String>, _>("effectiveAuthUrl")?,
                "credentialKind": credential_kind,
                "applicationCredentialId": app_cred_id,
                "keystoneUsername": keystone_username,
                "credentialSecret": credential_secret,
                "userDomainName": user_domain_name,
                "lifecycleProjectName": lifecycle_project_name,
                "expectedProjectName": lifecycle_project_name.as_deref().unwrap_or(""),
                "pinnedLifecycleProjectId": pinned_project_id,
                "lifecycleCheckOptions": lifecycle_check_options,
                "options": options,
                "osProfilerKey": os_profiler_key,
                "endpointInterface": endpoint_interface,
                "regions": regions,
                "trustedCertificateFingerprints": fingerprints,
                "settingsVersion": settings_version,
                "intervalInMinutes": interval_mins,
                "checkKey": openstack_check_key(id),
            });
            if let Some(cred) = credential {
                item["credential"] = cred;
            }
            if let Some(ref pinned) = pinned_project_id {
                if !pinned.trim().is_empty() {
                    item["pinnedProjectId"] = json!(pinned);
                }
            }
            if !is_lifecycle_enabled {
                item["isSweepOnly"] = json!(true);
            }
            lifecycle_checks.push(item);
        }

        Ok(lifecycle_checks)
    }
}
