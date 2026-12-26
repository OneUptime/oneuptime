-- What the insights of before are about (#18911), where their row tells it: by the service, by the
-- exception, or by the id in the fingerprint or in the evidence. A scan that finds an insight again
-- writes the same. The rest stays empty, for those who read the whole project.
WITH named AS (
    SELECT insight."_id", insight."projectId",
        CASE
            WHEN insight."telemetryServiceId" IS NOT NULL THEN insight."telemetryServiceId"::text
            WHEN insight."telemetryExceptionId" IS NOT NULL THEN (
                SELECT exception."primaryEntityId"::text
                FROM public."TelemetryException" AS exception
                WHERE exception."_id" = insight."telemetryExceptionId"
                  AND exception."projectId" = insight."projectId"
            )
            WHEN insight."fingerprint" = 'error-log-spike:project' THEN insight."projectId"::text
            WHEN insight."insightType" IN ('ErrorLogSpike', 'TraceLatencyRegression',
                'RumFrustrationSpike', 'RumWebVitalsRegression', 'ProductFunnelDrop')
                THEN split_part(insight."fingerprint", ':', 2)
            WHEN insight."insightType" = 'MetricDrift'
                THEN insight."evidence" #>> '{metricDrift,primaryEntityId}'
            -- A table, or a check of one.
            WHEN insight."insightType" = 'DataDrift' THEN split_part(insight."fingerprint", ':', 3)
        END AS id
    FROM public."AIInsight" AS insight
    WHERE insight."resourceType" IS NULL
),
asked AS (
    SELECT "_id", "projectId",
        CASE WHEN id ~* '^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$' THEN id::uuid END AS id
    FROM named
)
UPDATE public."AIInsight" AS stored
SET "resourceType" = about.kind,
    "resourceId" = about.id,
    "dataStoreId" = about.store
FROM asked
    CROSS JOIN LATERAL (
        SELECT 'Project' AS kind, asked."projectId" AS id, NULL::uuid AS store
            WHERE asked.id = asked."projectId"
        UNION ALL
        SELECT 'Service', r."_id", NULL::uuid FROM public."Service" AS r
            WHERE r."_id" = asked.id AND r."projectId" = asked."projectId"
        UNION ALL
        SELECT 'Monitor', r."_id", NULL::uuid FROM public."Monitor" AS r
            WHERE r."_id" = asked.id AND r."projectId" = asked."projectId"
        UNION ALL
        SELECT 'NetworkDevice', r."_id", NULL::uuid FROM public."NetworkDevice" AS r
            WHERE r."_id" = asked.id AND r."projectId" = asked."projectId"
        UNION ALL
        SELECT 'ServiceLevelObjective', r."_id", NULL::uuid FROM public."ServiceLevelObjective" AS r
            WHERE r."_id" = asked.id AND r."projectId" = asked."projectId"
        UNION ALL
        SELECT 'Host', r."_id", NULL::uuid FROM public."Host" AS r
            WHERE r."_id" = asked.id AND r."projectId" = asked."projectId"
        UNION ALL
        SELECT 'DockerHost', r."_id", NULL::uuid FROM public."DockerHost" AS r
            WHERE r."_id" = asked.id AND r."projectId" = asked."projectId"
        UNION ALL
        SELECT 'PodmanHost', r."_id", NULL::uuid FROM public."PodmanHost" AS r
            WHERE r."_id" = asked.id AND r."projectId" = asked."projectId"
        UNION ALL
        SELECT 'KubernetesCluster', r."_id", NULL::uuid FROM public."KubernetesCluster" AS r
            WHERE r."_id" = asked.id AND r."projectId" = asked."projectId"
        UNION ALL
        SELECT 'ProxmoxCluster', r."_id", NULL::uuid FROM public."ProxmoxCluster" AS r
            WHERE r."_id" = asked.id AND r."projectId" = asked."projectId"
        UNION ALL
        SELECT 'OpenStackCloud', r."_id", NULL::uuid FROM public."OpenStackCloud" AS r
            WHERE r."_id" = asked.id AND r."projectId" = asked."projectId"
        UNION ALL
        SELECT 'CephCluster', r."_id", NULL::uuid FROM public."CephCluster" AS r
            WHERE r."_id" = asked.id AND r."projectId" = asked."projectId"
        UNION ALL
        SELECT 'StorageArray', r."_id", NULL::uuid FROM public."StorageArray" AS r
            WHERE r."_id" = asked.id AND r."projectId" = asked."projectId"
        UNION ALL
        SELECT 'DockerSwarmCluster', r."_id", NULL::uuid FROM public."DockerSwarmCluster" AS r
            WHERE r."_id" = asked.id AND r."projectId" = asked."projectId"
        UNION ALL
        SELECT 'VMwareVCenter', r."_id", NULL::uuid FROM public."VMwareVCenter" AS r
            WHERE r."_id" = asked.id AND r."projectId" = asked."projectId"
        UNION ALL
        SELECT 'XcpNgPool', r."_id", NULL::uuid FROM public."XcpNgPool" AS r
            WHERE r."_id" = asked.id AND r."projectId" = asked."projectId"
        UNION ALL
        SELECT 'IoTFleet', r."_id", NULL::uuid FROM public."IoTFleet" AS r
            WHERE r."_id" = asked.id AND r."projectId" = asked."projectId"
        UNION ALL
        SELECT 'ServerlessFunction', r."_id", NULL::uuid FROM public."ServerlessFunction" AS r
            WHERE r."_id" = asked.id AND r."projectId" = asked."projectId"
        UNION ALL
        SELECT 'CloudResource', r."_id", NULL::uuid FROM public."CloudResource" AS r
            WHERE r."_id" = asked.id AND r."projectId" = asked."projectId"
        UNION ALL
        SELECT 'RumApplication', r."_id", NULL::uuid FROM public."RumApplication" AS r
            WHERE r."_id" = asked.id AND r."projectId" = asked."projectId"
        UNION ALL
        SELECT 'DatabaseServer', r."_id", NULL::uuid FROM public."DatabaseServer" AS r
            WHERE r."_id" = asked.id AND r."projectId" = asked."projectId"
        UNION ALL
        SELECT 'DataStore', r."_id", NULL::uuid FROM public."DataStore" AS r
            WHERE r."_id" = asked.id AND r."projectId" = asked."projectId"
        UNION ALL
        SELECT 'DataPipeline', r."_id", NULL::uuid FROM public."DataPipeline" AS r
            WHERE r."_id" = asked.id AND r."projectId" = asked."projectId"
        UNION ALL
        SELECT 'CloudAccount', r."_id", NULL::uuid FROM public."CloudAccount" AS r
            WHERE r."_id" = asked.id AND r."projectId" = asked."projectId"
        UNION ALL
        SELECT 'DataAsset', r."_id", r."dataStoreId" FROM public."DataAsset" AS r
            WHERE r."_id" = asked.id AND r."projectId" = asked."projectId"
        UNION ALL
        SELECT 'DataAsset', r."_id", r."dataStoreId" FROM public."DataCheck" AS checked
            JOIN public."DataAsset" AS r ON r."_id" = checked."dataAssetId"
            WHERE checked."_id" = asked.id AND checked."projectId" = asked."projectId"
        UNION ALL
        -- A resource that is deleted has left its kind. Of a table, nobody knows the data store.
        SELECT r."kind", r."resource_id", NULL::uuid FROM public."ou_deleted_resources" AS r
            WHERE r."resource_id" = asked.id AND r."project_id" = asked."projectId"
              AND r."kind" <> 'DataAsset'
        LIMIT 1
    ) AS about
WHERE stored."_id" = asked."_id"
  AND stored."resourceType" IS NULL;
