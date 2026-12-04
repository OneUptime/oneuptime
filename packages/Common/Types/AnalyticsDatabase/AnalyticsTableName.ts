enum AnalyticsTableName {
  Log = "LogItemV3",
  /*
   * SIEM signals normalized to OCSF at ingest (Google SecOps UDM, native
   * OCSF, generic security JSON). Peer of LogItemV3 in layout: same sort
   * key shape, per-row retentionDate TTL, and Map(String,String)
   * attributes with a keys sidecar for arbitrary-field filtering.
   */
  SecurityEvent = "SecurityEventItemV1",
  /*
   * Security events that arrived more than a day after they happened, which
   * no detection rule's run judges (#10491): counted per project, source and
   * day they arrived by a materialized view on SecurityEventItemV1, so
   * Detection Rules can say so without reading the events.
   */
  SecurityEventLateArrival = "SecurityEventLateArrivalV1",
  /*
   * Normalized IOC rows from STIX/TAXII threat-intel feeds. Keyed by
   * (projectId, feedId, indicatorValue, stixId) on ReplacingMergeTree so
   * a re-polled indicator upserts by its `version` (STIX modified
   * timestamp) instead of duplicating; per-row retentionDate TTL expires
   * indicators at valid_until.
   */
  ThreatIntelIndicator = "ThreatIntelIndicatorItemV1",
  /*
   * Security Events' address vault (#10395): the IP address behind each
   * token an IP Address Hash scrub rule leaves in the logs and traces
   * Security Events reads, kept 30 days after it was last seen, so a scan
   * can name the address an attack came from. Read by Security Events'
   * scans and nothing else: see Models/AnalyticsModels/SecurityAddressVault.
   */
  SecurityAddressVault = "SecurityAddressVaultV1",
  /*
   * Security Events' user vault (#10632): the user behind each token a Hash
   * scrub rule leaves where Security Events reads a user - a span's
   * enduser.id or user.id, an AI call's user, a log line's user such as a
   * cloud audit log's principal - kept 30 days after it was last seen, so a
   * scan can name the user a case is about. Read by Security Events' scans
   * and nothing else: see Models/AnalyticsModels/SecurityUserVault.
   */
  SecurityUserVault = "SecurityUserVaultV1",
  /*
   * How many values each log or trace scrub rule changed, by service and
   * service.version, an hour a row (#10366): what shows a rule that never
   * fires, and what proves a leak stopped at its source (#10368). See
   * Models/AnalyticsModels/ScrubRuleValueCount.
   */
  ScrubRuleValueCount = "ScrubRuleValueCountV1",
  /*
   * Deploy/config-change markers posted by CI/CD, rendered as dashed
   * vertical lines on metric charts. Peer of LogItemV3 in layout (tenant
   * projectId, per-row retentionDate TTL, attributes Map + keys sidecar)
   * but tiny in volume.
   */
  ChangeEvent = "ChangeEventV1",
  Metric = "MetricItemV3",
  ExceptionInstance = "ExceptionItemV3",
  Span = "SpanItemV3",
  /*
   * Sorted by (projectId, monitorId, time), the way it is read: one
   * monitor's logs, newest first (#12229). Its rows were in
   * FORMER_MONITOR_LOG_TABLE_NAME before.
   */
  MonitorLog = "MonitorLogV4",
  NetworkFlow = "NetworkFlowV1",
  /*
   * Traffic a network's controller reported (the Meraki dashboard API):
   * totals over the windows a NetworkControllerConnection read - uplinks,
   * applications and destinations, clients - beside the flow records.
   */
  NetworkTrafficUsage = "NetworkTrafficUsageV1",
  Profile = "ProfileItemV3",
  ProfileSample = "ProfileSampleItemV3",
  /*
   * Each profile stack's frames, stored once a project (#12234): a sample
   * row carries its stack's hash, and its frames only until ingest knows
   * the stack is stored here. See Models/AnalyticsModels/ProfileStack.
   */
  ProfileStack = "ProfileStackV1",
  AuditLog = "AuditLogV2",
  KubernetesCostAllocation = "KubernetesCostAllocationV1",
  /*
   * What each connected cloud account cost, per day, service, Region and
   * resource, as its cloud's billing reports it (AWS Cost Explorer, Azure
   * Cost Management, a Google Cloud billing export). MergeTree: the costs
   * lane writes only the difference between the cloud's figure and what is
   * stored, so a plain sum is always the latest figure. Monthly
   * partitions and a 400-day TTL of its own, apart from the telemetry.
   */
  CloudCost = "CloudCostV1",
  /*
   * Materialized-view target tables. These hold AggregateFunction
   * states populated by attached MVs on the source `Metric` table.
   * The `_mv` triggers themselves live in DataMigrations and are not
   * named here (they aren't queried directly).
   */
  MetricItemAggMV1m = "MetricItemAggMV1m",
  /*
   * Successor of MetricItemAggMV1mByHost (dropped by the
   * RekeyMetricHostRollupToEntityKey migration), keyed by the stable
   * hostEntityKey instead of the raw host.name spelling.
   */
  MetricItemAggMV1mByHostV2 = "MetricItemAggMV1mByHostV2",
  /*
   * Entity-keyed siblings of MetricItemAggMV1mByHostV2 — same layout,
   * keyed by the other ingest-stamped scalar entity-key columns
   * (serviceEntityKey / k8sClusterEntityKey / containerEntityKey) so
   * entity-scoped chart queries can be served from a pre-aggregated
   * rollup instead of scanning MetricItemV3.
   */
  MetricItemAggMV1mByService = "MetricItemAggMV1mByService",
  MetricItemAggMV1mByK8sCluster = "MetricItemAggMV1mByK8sCluster",
  MetricItemAggMV1mByContainer = "MetricItemAggMV1mByContainer",
  MetricBaselineHourly = "MetricBaselineHourly",
  /*
   * Hour-of-week volume baselines for Traces and Logs monitors —
   * span/log counts per (project, service, status/severity, day,
   * hour-of-week, minute-of-hour) cell, populated by MVs on
   * SpanItemV3/LogItemV3 inserts. Peers of MetricBaselineHourly for the
   * AnomalouslyHigh/Low criteria on CheckOn.SpanCount / CheckOn.LogCount.
   */
  SpanCountBaseline = "SpanCountBaseline",
  LogCountBaseline = "LogCountBaseline",
  MutableMetric = "MutableMetricItem",
  /*
   * SLO / Error Budget history rollup. ReplacingMergeTree keyed by
   * (projectId, sloId, metricName, bucketStart) with a `version` column
   * so at-least-once evaluator writes and trailing re-writes dedupe to
   * the latest value. Deliberately NOT MetricItemV3: its own monthly
   * partitions + 400-day TTL keep long-lived SLO rows out of the daily
   * raw-telemetry partitions.
   */
  SloHistory = "SloHistory",
  /*
   * Session replay. Two tables, deliberately split:
   *
   *  - RumSessionV1 is the narrow per-session header: identity, device,
   *    frustration counters, correlation keys. Every list, filter and
   *    metering query reads only this table, so it stays cheap.
   *  - RumSessionChunkV1 holds the opaque recorded payload, one row per
   *    ~15s frame. It is the fattest table in the system and is only ever
   *    read by (projectId, sessionId, tabId, chunkIndex).
   *
   * Both are ReplacingMergeTree so an at-least-once redelivery collapses
   * at merge instead of double-inserting; both therefore require a column
   * literally named `version` (see ClusterConfig.getStorageEngine).
   */
  RumSession = "RumSessionV1",
  RumSessionChunk = "RumSessionChunkV1",
  /*
   * Product analytics (issue #6444), filled by materialized views on
   * RumSessionV1 inserts and kept for a year and a month, apart from the
   * recordings' own retention:
   *
   *  - RumProductAnalyticsSessionV1 is one row per session: its person,
   *    device, browser, operating system, country, pages and length, never
   *    its recording.
   *  - RumProductAnalyticsUserV1 is one row per person per month: first
   *    and last visit, sessions, device and country - never a name.
   *
   * Both are AggregatingMergeTree, so the provisional, finished and pinned
   * writes of one session fold into one row (Types/Rum/ProductAnalytics.ts).
   */
  RumProductAnalyticsSession = "RumProductAnalyticsSessionV1",
  RumProductAnalyticsUser = "RumProductAnalyticsUserV1",
  /*
   * Product analytics events (issue #6444, part two): one row per event the
   * RUM recorders send from every session, recorded or not - a session
   * starting, a page viewed, a track() call - kept for the same year and a
   * month. A plain MergeTree written by the product analytics ingest worker.
   */
  RumProductAnalyticsEvent = "RumProductAnalyticsEventV1",
}

/*
 * Where monitor logs were kept until #12229 moved them to MonitorLogV4:
 * sorted by (projectId, time, monitorId), so a read of one monitor's logs
 * went through the project's. Nothing makes it on a new install, and
 * nothing writes it once MonitorLogV4 is there. Its rows leave as they
 * always did, when the monitor log retention ends; until then reads take
 * them as well (MonitorLogService).
 */
export const FORMER_MONITOR_LOG_TABLE_NAME: string = "MonitorLogV3";

/*
 * ClickHouse tables intentionally excluded from ClickHouse backups (#10506):
 * Security Events' address vault and user vault retain re-identification
 * mappings for 30 days only (and obey erasure requests), so backups never
 * retain vault rows past 30 days or revive erased rows on restore. Both the
 * local storage tables and their Distributed wrappers are excluded; restore
 * and boot recreate them empty from their models
 * (AnalyticsTableManagement.createTables).
 *
 * Docker Compose's `npm run backup` leaves out the same tables (#12909):
 * Scripts/Install/BackupClickhouse.sh lists them again, as the shell cannot
 * read this file, and Tests/Ops/BackupRestoreScripts.test.js fails when the
 * two lists differ. Change both together.
 */
export const CLICKHOUSE_TABLES_EXCLUDED_FROM_BACKUP: ReadonlyArray<string> = [
  "SecurityAddressVaultV1Local",
  "SecurityAddressVaultV1",
  "SecurityUserVaultV1Local",
  "SecurityUserVaultV1",
];

export default AnalyticsTableName;
