-- OneUptime ClickHouse baseline: the tables and materialized views the Node
-- release's migrate job creates. Written by
-- Scripts/RustCodegen/GenerateDatabaseBaseline.js; do not edit by hand.
-- __OU_DATABASE__ and __OU_CLUSTER__ are CLICKHOUSE_DATABASE and
-- CLICKHOUSE_CLUSTER_NAME; each statement follows its `-- ou:statement` line.

-- ou:statement AuditLogV2Local
CREATE TABLE __OU_DATABASE__.AuditLogV2Local
(
    `projectId` String,
    `resourceType` String CODEC(ZSTD(1)),
    `resourceId` String CODEC(ZSTD(1)),
    `resourceName` Nullable(String) CODEC(ZSTD(1)),
    `rootResourceType` Nullable(String) CODEC(ZSTD(1)),
    `rootResourceId` Nullable(String) CODEC(ZSTD(1)),
    `action` String CODEC(ZSTD(1)),
    `userId` Nullable(String) CODEC(ZSTD(1)),
    `userName` Nullable(String) CODEC(ZSTD(1)),
    `userEmail` Nullable(String) CODEC(ZSTD(1)),
    `userType` Nullable(String),
    `apiKeyId` Nullable(String) CODEC(ZSTD(1)),
    `apiKeyName` Nullable(String) CODEC(ZSTD(1)),
    `mcpOAuthGrantId` Nullable(String) CODEC(ZSTD(1)),
    `mcpClientName` Nullable(String) CODEC(ZSTD(1)),
    `workflowId` Nullable(String) CODEC(ZSTD(1)),
    `workflowName` Nullable(String) CODEC(ZSTD(1)),
    `workflowRunAs` Nullable(String) CODEC(ZSTD(1)),
    `workflowRunAsCustomRoleName` Nullable(String) CODEC(ZSTD(1)),
    `workflowRunAsGiverUserId` Nullable(String) CODEC(ZSTD(1)),
    `workflowRunAsGiverApiKeyId` Nullable(String) CODEC(ZSTD(1)),
    `workflowRunAsGiverName` Nullable(String) CODEC(ZSTD(1)),
    `changes` String CODEC(ZSTD(3)),
    `retentionDate` DateTime CODEC(DoubleDelta, ZSTD(1)),
    `_id` String CODEC(ZSTD(1)),
    `createdAt` DateTime CODEC(DoubleDelta, ZSTD(1)),
    INDEX idx_root_resource_id rootResourceId TYPE bloom_filter(0.01) GRANULARITY 1
)
ENGINE = ReplicatedMergeTree('/clickhouse/tables/{uuid}/{shard}', '{replica}')
PARTITION BY (toYYYYMM(createdAt))
PRIMARY KEY (projectId, createdAt)
ORDER BY (projectId, createdAt, resourceType, resourceId)
TTL toStartOfDay(retentionDate) + toIntervalDay(1)
SETTINGS replicated_deduplication_window = 10000, index_granularity = 8192, ttl_only_drop_parts = 0

-- ou:statement ChangeEventV1Local
CREATE TABLE __OU_DATABASE__.ChangeEventV1Local
(
    `projectId` String,
    `primaryEntityId` Nullable(String),
    `primaryEntityType` LowCardinality(Nullable(String)),
    `time` DateTime64(9),
    `eventType` LowCardinality(String),
    `title` String,
    `description` Nullable(String),
    `attributes` Map(String, String) CODEC(ZSTD(3)),
    `attributeKeys` Array(String) DEFAULT mapKeys(attributes) CODEC(ZSTD(3)),
    `retentionDate` DateTime CODEC(DoubleDelta, ZSTD(1)),
    `_id` String CODEC(ZSTD(1)),
    `createdAt` DateTime CODEC(DoubleDelta, ZSTD(1)),
    INDEX idx_change_event_type eventType TYPE set(16) GRANULARITY 4,
    INDEX idx_attribute_keys attributeKeys TYPE bloom_filter(0.01) GRANULARITY 1
)
ENGINE = ReplicatedMergeTree('/clickhouse/tables/{uuid}/{shard}', '{replica}')
PARTITION BY (toYYYYMMDD(time))
PRIMARY KEY (projectId, time)
ORDER BY (projectId, time)
TTL toStartOfDay(retentionDate + toIntervalSecond(least(greatest(dateDiff('second', createdAt, time), 0), 86400))) + toIntervalDay(1)
SETTINGS replicated_deduplication_window = 10000, index_granularity = 8192, ttl_only_drop_parts = 0

-- ou:statement CloudCostV1Local
CREATE TABLE __OU_DATABASE__.CloudCostV1Local
(
    `projectId` String,
    `cloudAccountId` String,
    `cloudConnectionId` String,
    `provider` LowCardinality(String),
    `accountId` LowCardinality(String),
    `day` DateTime,
    `service` LowCardinality(String),
    `region` LowCardinality(String),
    `resourceId` String,
    `cost` Float64,
    `amortizedCost` Float64 DEFAULT cost,
    `netCost` Float64 DEFAULT cost,
    `currency` LowCardinality(String),
    `costInUsd` Float64 DEFAULT if(upper(currency) = 'USD', cost, 0),
    `amortizedCostInUsd` Float64 DEFAULT if(upper(currency) = 'USD', amortizedCost, 0),
    `netCostInUsd` Float64 DEFAULT if(upper(currency) = 'USD', netCost, 0),
    `readAt` DateTime,
    `tags` Map(String, String) CODEC(ZSTD(3)),
    `_id` String CODEC(ZSTD(1)),
    `createdAt` DateTime CODEC(DoubleDelta, ZSTD(1)),
    INDEX idx_resource_id resourceId TYPE bloom_filter(0.01) GRANULARITY 1
)
ENGINE = ReplicatedMergeTree('/clickhouse/tables/{uuid}/{shard}', '{replica}')
PARTITION BY (toYYYYMM(day))
PRIMARY KEY (projectId, cloudAccountId, day, service)
ORDER BY (projectId, cloudAccountId, day, service)
TTL day + toIntervalDay(400)
SETTINGS ttl_only_drop_parts = 1, replicated_deduplication_window = 10000, index_granularity = 8192

-- ou:statement ExceptionItemV3Local
CREATE TABLE __OU_DATABASE__.ExceptionItemV3Local
(
    `projectId` String,
    `primaryEntityId` String,
    `primaryEntityType` LowCardinality(Nullable(String)) CODEC(ZSTD(1)),
    `time` DateTime64(9) CODEC(DoubleDelta, ZSTD(1)),
    `timeUnixNano` UInt64 CODEC(DoubleDelta, ZSTD(1)),
    `exceptionType` Nullable(String) CODEC(ZSTD(1)),
    `stackTrace` Nullable(String) CODEC(ZSTD(3)),
    `message` Nullable(String) CODEC(ZSTD(3)),
    `spanStatusCode` Nullable(Int32) CODEC(ZSTD(1)),
    `escaped` Nullable(Bool) CODEC(ZSTD(1)),
    `traceId` Nullable(String) CODEC(ZSTD(1)),
    `spanId` Nullable(String) CODEC(ZSTD(1)),
    `sessionId` String CODEC(ZSTD(1)),
    `userId` String CODEC(ZSTD(1)),
    `duplicateOf` String CODEC(ZSTD(1)),
    `fingerprint` String CODEC(ZSTD(1)),
    `spanName` Nullable(String) CODEC(ZSTD(1)),
    `release` Nullable(String) CODEC(ZSTD(1)),
    `environment` Nullable(String),
    `parsedFrames` Nullable(String) CODEC(ZSTD(3)),
    `attributes` Map(String, String) CODEC(ZSTD(3)),
    `attributeKeys` Array(String) DEFAULT mapKeys(attributes) CODEC(ZSTD(3)),
    `entityKeys` Array(String) CODEC(ZSTD(3)),
    `serviceEntityKey` String CODEC(ZSTD(1)),
    `hostEntityKey` String CODEC(ZSTD(1)),
    `k8sPodEntityKey` String CODEC(ZSTD(1)),
    `k8sNodeEntityKey` String CODEC(ZSTD(1)),
    `k8sClusterEntityKey` String CODEC(ZSTD(1)),
    `containerEntityKey` String CODEC(ZSTD(1)),
    `retentionDate` DateTime CODEC(DoubleDelta, ZSTD(1)),
    `_id` String CODEC(ZSTD(1)),
    `createdAt` DateTime CODEC(DoubleDelta, ZSTD(1)),
    INDEX idx_service_type primaryEntityType TYPE set(10) GRANULARITY 4,
    INDEX idx_exception_type exceptionType TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_trace_id traceId TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_span_id spanId TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_session_id sessionId TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_fingerprint fingerprint TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_span_name assumeNotNull(spanName) TYPE tokenbf_v1(10240, 3, 0) GRANULARITY 4,
    INDEX idx_release release TYPE set(100) GRANULARITY 4,
    INDEX idx_environment environment TYPE set(10) GRANULARITY 4,
    INDEX idx_attribute_map_keys mapKeys(attributes) TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_attribute_keys attributeKeys TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_entity_keys entityKeys TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_service_entity_key serviceEntityKey TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_host_entity_key hostEntityKey TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_k8s_pod_entity_key k8sPodEntityKey TYPE bloom_filter(0.01) GRANULARITY 1
)
ENGINE = ReplicatedMergeTree('/clickhouse/tables/{uuid}/{shard}', '{replica}')
PARTITION BY (toYYYYMMDD(time))
PRIMARY KEY (projectId, time, primaryEntityId, fingerprint)
ORDER BY (projectId, time, primaryEntityId, fingerprint)
TTL toStartOfDay(retentionDate + toIntervalSecond(least(greatest(dateDiff('second', createdAt, time), 0), 86400))) + toIntervalDay(1)
SETTINGS replicated_deduplication_window = 10000, index_granularity = 8192, ttl_only_drop_parts = 0

-- ou:statement KubernetesCostAllocationV1Local
CREATE TABLE __OU_DATABASE__.KubernetesCostAllocationV1Local
(
    `projectId` String,
    `kubernetesClusterId` String,
    `clusterName` String,
    `k8sClusterEntityKey` String CODEC(ZSTD(1)),
    `windowStart` DateTime64(9) CODEC(DoubleDelta, ZSTD(1)),
    `windowEnd` DateTime64(9) CODEC(DoubleDelta, ZSTD(1)),
    `namespace` String,
    `controllerKind` LowCardinality(String),
    `controllerName` String,
    `podName` String CODEC(ZSTD(1)),
    `containerName` String,
    `nodeName` String CODEC(ZSTD(1)),
    `providerId` String CODEC(ZSTD(1)),
    `labels` Map(String, String) CODEC(ZSTD(3)),
    `labelKeys` Array(String) DEFAULT mapKeys(labels) CODEC(ZSTD(3)),
    `cpuCoreHours` Float64 CODEC(Gorilla(8), ZSTD(1)),
    `cpuCoreRequestAverage` Float64 CODEC(Gorilla(8), ZSTD(1)),
    `cpuCoreUsageAverage` Float64 CODEC(Gorilla(8), ZSTD(1)),
    `cpuCoreLimitAverage` Float64 CODEC(Gorilla(8), ZSTD(1)),
    `cpuCost` Float64 CODEC(Gorilla(8), ZSTD(1)),
    `gpuHours` Float64 CODEC(Gorilla(8), ZSTD(1)),
    `gpuCost` Float64 CODEC(Gorilla(8), ZSTD(1)),
    `ramByteHours` Float64 CODEC(Gorilla(8), ZSTD(1)),
    `ramBytesRequestAverage` Float64 CODEC(Gorilla(8), ZSTD(1)),
    `ramBytesUsageAverage` Float64 CODEC(Gorilla(8), ZSTD(1)),
    `ramBytesLimitAverage` Float64 CODEC(Gorilla(8), ZSTD(1)),
    `ramBytesUsageMax` Float64 CODEC(Gorilla(8), ZSTD(1)),
    `ramCost` Float64 CODEC(Gorilla(8), ZSTD(1)),
    `pvByteHours` Float64 CODEC(Gorilla(8), ZSTD(1)),
    `pvCost` Float64 CODEC(Gorilla(8), ZSTD(1)),
    `networkCost` Float64 CODEC(Gorilla(8), ZSTD(1)),
    `loadBalancerCost` Float64 CODEC(Gorilla(8), ZSTD(1)),
    `sharedCost` Float64 CODEC(Gorilla(8), ZSTD(1)),
    `externalCost` Float64 CODEC(Gorilla(8), ZSTD(1)),
    `totalCost` Float64 CODEC(Gorilla(8), ZSTD(1)),
    `cpuEfficiency` Float64 CODEC(Gorilla(8), ZSTD(1)),
    `ramEfficiency` Float64 CODEC(Gorilla(8), ZSTD(1)),
    `totalEfficiency` Float64 CODEC(Gorilla(8), ZSTD(1)),
    `efficiencyWeight` Float64 DEFAULT if((namespace IN ('__idle__', '__unallocated__')), 0, greatest(cpuCost, 0) + greatest(ramCost, 0)) CODEC(Gorilla(8), ZSTD(1)),
    `weightedEfficiency` Float64 DEFAULT if((namespace IN ('__idle__', '__unallocated__')), 0, totalEfficiency * (greatest(cpuCost, 0) + greatest(ramCost, 0))) CODEC(Gorilla(8), ZSTD(1)),
    `currency` LowCardinality(String),
    `shipmentId` String,
    `shipmentChunk` Int32,
    `costEngine` LowCardinality(String),
    `costEngineService` LowCardinality(String),
    `bundledEngineUnused` Bool,
    `pricingSource` LowCardinality(String),
    `pricingProvider` LowCardinality(String),
    `memoryPeaksFrom` LowCardinality(String),
    `isCostAdjustment` Bool,
    `retentionDate` DateTime CODEC(DoubleDelta, ZSTD(1)),
    `_id` String CODEC(ZSTD(1)),
    `createdAt` DateTime CODEC(DoubleDelta, ZSTD(1)),
    INDEX idx_cluster_name clusterName TYPE set(100) GRANULARITY 4,
    INDEX idx_k8s_cluster_entity_key k8sClusterEntityKey TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_namespace namespace TYPE set(100) GRANULARITY 4,
    INDEX idx_controller_name controllerName TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_pod_name podName TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_node_name nodeName TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_label_keys labelKeys TYPE bloom_filter(0.01) GRANULARITY 1
)
ENGINE = ReplicatedMergeTree('/clickhouse/tables/{uuid}/{shard}', '{replica}')
PARTITION BY (toYYYYMMDD(windowStart))
PRIMARY KEY (projectId, kubernetesClusterId, windowStart, namespace)
ORDER BY (projectId, kubernetesClusterId, windowStart, namespace)
TTL toStartOfDay(retentionDate) + toIntervalDay(1)
SETTINGS replicated_deduplication_window = 10000, index_granularity = 8192, ttl_only_drop_parts = 0

-- ou:statement LogCountBaselineLocal
CREATE TABLE __OU_DATABASE__.LogCountBaselineLocal
(
    `projectId` String,
    `primaryEntityId` String,
    `severityText` LowCardinality(String),
    `day` DateTime,
    `hourOfWeek` UInt8,
    `minuteOfHour` UInt8,
    `logCountState` AggregateFunction(count)
)
ENGINE = ReplicatedAggregatingMergeTree('/clickhouse/tables/{uuid}/{shard}', '{replica}')
PARTITION BY (toYYYYMM(day))
PRIMARY KEY (projectId, primaryEntityId, hourOfWeek, day, minuteOfHour, severityText)
ORDER BY (projectId, primaryEntityId, hourOfWeek, day, minuteOfHour, severityText)
TTL day + toIntervalDay(90)
SETTINGS ttl_only_drop_parts = 1, replicated_deduplication_window = 10000, index_granularity = 8192

-- ou:statement LogItemV3Local
CREATE TABLE __OU_DATABASE__.LogItemV3Local
(
    `projectId` String,
    `primaryEntityId` String,
    `primaryEntityType` LowCardinality(Nullable(String)),
    `time` DateTime64(9) CODEC(DoubleDelta, ZSTD(1)),
    `timeUnixNano` UInt64 CODEC(DoubleDelta, ZSTD(1)),
    `severityText` LowCardinality(String),
    `severityNumber` Int32,
    `attributes` Map(String, String) CODEC(ZSTD(3)),
    `attributeKeys` Array(String) DEFAULT mapKeys(attributes) CODEC(ZSTD(3)),
    `entityKeys` Array(String) CODEC(ZSTD(3)),
    `serviceEntityKey` String CODEC(ZSTD(1)),
    `hostEntityKey` String CODEC(ZSTD(1)),
    `k8sPodEntityKey` String CODEC(ZSTD(1)),
    `k8sNodeEntityKey` String CODEC(ZSTD(1)),
    `k8sClusterEntityKey` String CODEC(ZSTD(1)),
    `containerEntityKey` String CODEC(ZSTD(1)),
    `traceId` Nullable(String) CODEC(ZSTD(1)),
    `spanId` Nullable(String) CODEC(ZSTD(1)),
    `sessionId` String CODEC(ZSTD(1)),
    `body` Nullable(String) CODEC(ZSTD(3)),
    `observedTimeUnixNano` Nullable(UInt64) CODEC(DoubleDelta, ZSTD(1)),
    `droppedAttributesCount` Nullable(Int32),
    `flags` Nullable(Int32),
    `retentionDate` DateTime CODEC(DoubleDelta, ZSTD(1)),
    `_id` String CODEC(ZSTD(1)),
    `createdAt` DateTime CODEC(DoubleDelta, ZSTD(1)),
    INDEX idx_service_type primaryEntityType TYPE set(10) GRANULARITY 4,
    INDEX idx_severity severityText TYPE set(10) GRANULARITY 4,
    INDEX idx_attribute_values mapValues(attributes) TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_attribute_map_keys mapKeys(attributes) TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_attribute_keys attributeKeys TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_entity_keys entityKeys TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_service_entity_key serviceEntityKey TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_host_entity_key hostEntityKey TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_k8s_pod_entity_key k8sPodEntityKey TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_trace_id traceId TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_span_id spanId TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_session_id sessionId TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_body assumeNotNull(body) TYPE tokenbf_v1(10240, 3, 0) GRANULARITY 4,
    INDEX idx_created_at createdAt TYPE set(4096) GRANULARITY 1,
    PROJECTION proj_severity_histogram_v2
    (
        SELECT
            projectId,
            toStartOfInterval(time, toIntervalMinute(1)) AS minute,
            primaryEntityId,
            severityText,
            count() AS cnt
        GROUP BY
            projectId,
            minute,
            primaryEntityId,
            severityText
    )
)
ENGINE = ReplicatedMergeTree('/clickhouse/tables/{uuid}/{shard}', '{replica}')
PARTITION BY (toYYYYMMDD(time))
PRIMARY KEY (projectId, time, primaryEntityId)
ORDER BY (projectId, time, primaryEntityId)
TTL toStartOfDay(retentionDate + toIntervalSecond(least(greatest(dateDiff('second', createdAt, time), 0), 86400))) + toIntervalDay(1)
SETTINGS replicated_deduplication_window = 10000, index_granularity = 8192, lightweight_mutation_projection_mode = 'rebuild', ttl_only_drop_parts = 0

-- ou:statement MetricBaselineHourlyLocal
CREATE TABLE __OU_DATABASE__.MetricBaselineHourlyLocal
(
    `projectId` String,
    `name` String,
    `primaryEntityId` String,
    `day` DateTime,
    `hourOfWeek` UInt8,
    `sampleCountState` AggregateFunction(count, Float64),
    `meanState` AggregateFunction(avg, Float64),
    `stddevState` AggregateFunction(stddevPop, Float64),
    `medianState` AggregateFunction(quantileBFloat16(0.5), Float64),
    `p95State` AggregateFunction(quantileBFloat16(0.95), Float64),
    `minObsState` AggregateFunction(min, Float64),
    `maxObsState` AggregateFunction(max, Float64)
)
ENGINE = ReplicatedAggregatingMergeTree('/clickhouse/tables/{uuid}/{shard}', '{replica}')
PARTITION BY (toYYYYMM(day))
PRIMARY KEY (projectId, name, primaryEntityId, hourOfWeek, day)
ORDER BY (projectId, name, primaryEntityId, hourOfWeek, day)
TTL day + toIntervalDay(90)
SETTINGS ttl_only_drop_parts = 1, replicated_deduplication_window = 10000, index_granularity = 8192

-- ou:statement MetricItemAggMV1mByContainerLocal
CREATE TABLE __OU_DATABASE__.MetricItemAggMV1mByContainerLocal
(
    `projectId` String,
    `name` String,
    `containerEntityKey` String,
    `bucketTime` DateTime,
    `valueSumState` AggregateFunction(sum, Float64),
    `valueCountState` AggregateFunction(count, Float64),
    `valueMinState` AggregateFunction(min, Float64),
    `valueMaxState` AggregateFunction(max, Float64),
    `retentionDate` SimpleAggregateFunction(max, DateTime)
)
ENGINE = ReplicatedAggregatingMergeTree('/clickhouse/tables/{uuid}/{shard}', '{replica}')
PARTITION BY (toYYYYMM(bucketTime))
PRIMARY KEY (projectId, name, containerEntityKey, bucketTime)
ORDER BY (projectId, name, containerEntityKey, bucketTime)
TTL toStartOfDay(retentionDate) + toIntervalDay(1)
SETTINGS replicated_deduplication_window = 10000, index_granularity = 8192, ttl_only_drop_parts = 0

-- ou:statement MetricItemAggMV1mByHostV2Local
CREATE TABLE __OU_DATABASE__.MetricItemAggMV1mByHostV2Local
(
    `projectId` String,
    `name` String,
    `hostEntityKey` String,
    `bucketTime` DateTime,
    `valueSumState` AggregateFunction(sum, Float64),
    `valueCountState` AggregateFunction(count, Float64),
    `valueMinState` AggregateFunction(min, Float64),
    `valueMaxState` AggregateFunction(max, Float64),
    `retentionDate` SimpleAggregateFunction(max, DateTime)
)
ENGINE = ReplicatedAggregatingMergeTree('/clickhouse/tables/{uuid}/{shard}', '{replica}')
PARTITION BY (toYYYYMM(bucketTime))
PRIMARY KEY (projectId, name, hostEntityKey, bucketTime)
ORDER BY (projectId, name, hostEntityKey, bucketTime)
TTL toStartOfDay(retentionDate) + toIntervalDay(1)
SETTINGS replicated_deduplication_window = 10000, index_granularity = 8192, ttl_only_drop_parts = 0

-- ou:statement MetricItemAggMV1mByK8sClusterLocal
CREATE TABLE __OU_DATABASE__.MetricItemAggMV1mByK8sClusterLocal
(
    `projectId` String,
    `name` String,
    `k8sClusterEntityKey` String,
    `bucketTime` DateTime,
    `valueSumState` AggregateFunction(sum, Float64),
    `valueCountState` AggregateFunction(count, Float64),
    `valueMinState` AggregateFunction(min, Float64),
    `valueMaxState` AggregateFunction(max, Float64),
    `retentionDate` SimpleAggregateFunction(max, DateTime)
)
ENGINE = ReplicatedAggregatingMergeTree('/clickhouse/tables/{uuid}/{shard}', '{replica}')
PARTITION BY (toYYYYMM(bucketTime))
PRIMARY KEY (projectId, name, k8sClusterEntityKey, bucketTime)
ORDER BY (projectId, name, k8sClusterEntityKey, bucketTime)
TTL toStartOfDay(retentionDate) + toIntervalDay(1)
SETTINGS replicated_deduplication_window = 10000, index_granularity = 8192, ttl_only_drop_parts = 0

-- ou:statement MetricItemAggMV1mByServiceLocal
CREATE TABLE __OU_DATABASE__.MetricItemAggMV1mByServiceLocal
(
    `projectId` String,
    `name` String,
    `serviceEntityKey` String,
    `bucketTime` DateTime,
    `valueSumState` AggregateFunction(sum, Float64),
    `valueCountState` AggregateFunction(count, Float64),
    `valueMinState` AggregateFunction(min, Float64),
    `valueMaxState` AggregateFunction(max, Float64),
    `retentionDate` SimpleAggregateFunction(max, DateTime)
)
ENGINE = ReplicatedAggregatingMergeTree('/clickhouse/tables/{uuid}/{shard}', '{replica}')
PARTITION BY (toYYYYMM(bucketTime))
PRIMARY KEY (projectId, name, serviceEntityKey, bucketTime)
ORDER BY (projectId, name, serviceEntityKey, bucketTime)
TTL toStartOfDay(retentionDate) + toIntervalDay(1)
SETTINGS replicated_deduplication_window = 10000, index_granularity = 8192, ttl_only_drop_parts = 0

-- ou:statement MetricItemAggMV1mLocal
CREATE TABLE __OU_DATABASE__.MetricItemAggMV1mLocal
(
    `projectId` String,
    `name` String,
    `primaryEntityId` String,
    `bucketTime` DateTime,
    `valueSumState` AggregateFunction(sum, Float64),
    `valueCountState` AggregateFunction(count, Float64),
    `valueMinState` AggregateFunction(min, Float64),
    `valueMaxState` AggregateFunction(max, Float64),
    `retentionDate` SimpleAggregateFunction(max, DateTime)
)
ENGINE = ReplicatedAggregatingMergeTree('/clickhouse/tables/{uuid}/{shard}', '{replica}')
PARTITION BY (toYYYYMM(bucketTime))
PRIMARY KEY (projectId, name, primaryEntityId, bucketTime)
ORDER BY (projectId, name, primaryEntityId, bucketTime)
TTL toStartOfDay(retentionDate) + toIntervalDay(1)
SETTINGS replicated_deduplication_window = 10000, index_granularity = 8192, ttl_only_drop_parts = 0

-- ou:statement MetricItemV3Local
CREATE TABLE __OU_DATABASE__.MetricItemV3Local
(
    `projectId` String,
    `primaryEntityId` String,
    `primaryEntityType` LowCardinality(Nullable(String)),
    `name` String CODEC(ZSTD(1)),
    `aggregationTemporality` LowCardinality(Nullable(String)),
    `metricPointType` LowCardinality(Nullable(String)),
    `time` DateTime64(9) CODEC(DoubleDelta, ZSTD(1)),
    `startTime` Nullable(DateTime64(9)) CODEC(ZSTD(1)),
    `timeUnixNano` UInt64 CODEC(DoubleDelta, ZSTD(1)),
    `startTimeUnixNano` Nullable(UInt64) CODEC(DoubleDelta, ZSTD(1)),
    `attributes` Map(String, String) CODEC(ZSTD(3)),
    `attributeKeys` Array(String) DEFAULT mapKeys(attributes) CODEC(ZSTD(3)),
    `monitorStepId` String DEFAULT attributes['monitorStepId'] CODEC(ZSTD(1)),
    `entityKeys` Array(String) CODEC(ZSTD(3)),
    `serviceEntityKey` String CODEC(ZSTD(1)),
    `hostEntityKey` String CODEC(ZSTD(1)),
    `k8sPodEntityKey` String CODEC(ZSTD(1)),
    `k8sNodeEntityKey` String CODEC(ZSTD(1)),
    `k8sClusterEntityKey` String CODEC(ZSTD(1)),
    `containerEntityKey` String CODEC(ZSTD(1)),
    `isMonotonic` Nullable(Bool),
    `count` Nullable(Int64) CODEC(ZSTD(1)),
    `sum` Nullable(Float64) CODEC(Gorilla(8), ZSTD(1)),
    `value` Nullable(Float64) CODEC(Gorilla(8), ZSTD(1)),
    `min` Nullable(Float64) CODEC(Gorilla(8), ZSTD(1)),
    `max` Nullable(Float64) CODEC(Gorilla(8), ZSTD(1)),
    `bucketCounts` Array(Int64) CODEC(ZSTD(1)),
    `explicitBounds` Array(Float64) CODEC(ZSTD(1)),
    `scale` Nullable(Int32) CODEC(ZSTD(1)),
    `zeroCount` Nullable(Int64) CODEC(ZSTD(1)),
    `positiveOffset` Nullable(Int32) CODEC(ZSTD(1)),
    `positiveBucketCounts` Array(Int64) CODEC(ZSTD(1)),
    `negativeOffset` Nullable(Int32) CODEC(ZSTD(1)),
    `negativeBucketCounts` Array(Int64) CODEC(ZSTD(1)),
    `summaryQuantiles` Array(Float64) CODEC(ZSTD(1)),
    `summaryValues` Array(Float64) CODEC(ZSTD(1)),
    `traceId` Nullable(String) CODEC(ZSTD(1)),
    `spanId` Nullable(String) CODEC(ZSTD(1)),
    `retentionDate` DateTime CODEC(DoubleDelta, ZSTD(1)),
    `_id` String CODEC(ZSTD(1)),
    `createdAt` DateTime CODEC(DoubleDelta, ZSTD(1)),
    INDEX idx_service_type primaryEntityType TYPE set(5) GRANULARITY 4,
    INDEX idx_name name TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_metric_point_type metricPointType TYPE set(5) GRANULARITY 4,
    INDEX idx_attribute_map_keys mapKeys(attributes) TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_attribute_keys attributeKeys TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_entity_keys entityKeys TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_service_entity_key serviceEntityKey TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_host_entity_key hostEntityKey TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_k8s_pod_entity_key k8sPodEntityKey TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_trace_id traceId TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_span_id spanId TYPE bloom_filter(0.01) GRANULARITY 1
)
ENGINE = ReplicatedMergeTree('/clickhouse/tables/{uuid}/{shard}', '{replica}')
PARTITION BY (toYYYYMMDD(time))
PRIMARY KEY (projectId, name, primaryEntityId, time)
ORDER BY (projectId, name, primaryEntityId, time)
TTL toStartOfDay(retentionDate + toIntervalSecond(least(greatest(dateDiff('second', createdAt, time), 0), 86400))) + toIntervalDay(1)
SETTINGS replicated_deduplication_window = 10000, index_granularity = 8192, ttl_only_drop_parts = 0

-- ou:statement MonitorLogV4Local
CREATE TABLE __OU_DATABASE__.MonitorLogV4Local
(
    `projectId` String,
    `monitorId` String,
    `time` DateTime64(9) CODEC(DoubleDelta, ZSTD(1)),
    `logBody` String CODEC(ZSTD(3)),
    `retentionDate` DateTime CODEC(DoubleDelta, ZSTD(1)),
    `_id` String CODEC(ZSTD(1)),
    `createdAt` DateTime CODEC(DoubleDelta, ZSTD(1))
)
ENGINE = ReplicatedMergeTree('/clickhouse/tables/{uuid}/{shard}', '{replica}')
PARTITION BY (toYYYYMMDD(time))
PRIMARY KEY (projectId, monitorId, time)
ORDER BY (projectId, monitorId, time)
TTL retentionDate
SETTINGS ttl_only_drop_parts = 1, replicated_deduplication_window = 10000, index_granularity = 8192

-- ou:statement MutableMetricItemLocal
CREATE TABLE __OU_DATABASE__.MutableMetricItemLocal
(
    `projectId` String,
    `primaryEntityId` String,
    `primaryEntityType` LowCardinality(String),
    `name` String CODEC(ZSTD(1)),
    `metricPointId` String CODEC(ZSTD(1)),
    `metricPointType` LowCardinality(Nullable(String)),
    `time` DateTime64(9) CODEC(DoubleDelta, ZSTD(1)),
    `timeUnixNano` UInt64 CODEC(DoubleDelta, ZSTD(1)),
    `attributes` Map(String, String) CODEC(ZSTD(3)),
    `attributeKeys` Array(String) DEFAULT mapKeys(attributes) CODEC(ZSTD(3)),
    `value` Nullable(Float64) CODEC(Gorilla(8), ZSTD(1)),
    `version` UInt64 CODEC(DoubleDelta, ZSTD(1)),
    `isDeleted` Bool,
    `retentionDate` DateTime CODEC(DoubleDelta, ZSTD(1)),
    `_id` String CODEC(ZSTD(1)),
    `createdAt` DateTime CODEC(DoubleDelta, ZSTD(1)),
    INDEX idx_mutable_metric_entity_type primaryEntityType TYPE set(10) GRANULARITY 4,
    INDEX idx_mutable_metric_name name TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_mutable_metric_point_type metricPointType TYPE set(5) GRANULARITY 4,
    INDEX idx_mutable_metric_attribute_keys attributeKeys TYPE bloom_filter(0.01) GRANULARITY 1
)
ENGINE = ReplicatedReplacingMergeTree('/clickhouse/tables/{uuid}/{shard}', '{replica}', version)
PARTITION BY (toYYYYMM(retentionDate))
PRIMARY KEY (projectId, name, primaryEntityType, primaryEntityId, metricPointId)
ORDER BY (projectId, name, primaryEntityType, primaryEntityId, metricPointId)
TTL retentionDate
SETTINGS ttl_only_drop_parts = 1, replicated_deduplication_window = 10000, index_granularity = 8192

-- ou:statement NetworkFlowV1Local
CREATE TABLE __OU_DATABASE__.NetworkFlowV1Local
(
    `projectId` String,
    `networkDeviceId` String,
    `exporterIp` LowCardinality(String) CODEC(ZSTD(1)),
    `srcIp` String CODEC(ZSTD(1)),
    `dstIp` String CODEC(ZSTD(1)),
    `srcPort` Int32 CODEC(ZSTD(1)),
    `dstPort` Int32 CODEC(ZSTD(1)),
    `protocol` Int32 CODEC(ZSTD(1)),
    `inputInterfaceIndex` Int32 CODEC(ZSTD(1)),
    `outputInterfaceIndex` Int32 CODEC(ZSTD(1)),
    `octets` UInt64 CODEC(T64, ZSTD(1)),
    `packets` UInt64 CODEC(T64, ZSTD(1)),
    `flowStartAt` DateTime64(9) CODEC(DoubleDelta, ZSTD(1)),
    `flowEndAt` DateTime64(9) CODEC(ZSTD(1)),
    `ingestedAt` DateTime64(9) CODEC(DoubleDelta, ZSTD(1)),
    `flowFormat` LowCardinality(String) CODEC(ZSTD(1)),
    `samplingRate` Int32 CODEC(ZSTD(1)),
    `flowCount` Int32 CODEC(ZSTD(1)),
    `probeId` Nullable(String),
    `srcName` String CODEC(ZSTD(1)),
    `dstName` String CODEC(ZSTD(1)),
    `_id` String CODEC(ZSTD(1)),
    `createdAt` DateTime CODEC(DoubleDelta, ZSTD(1)),
    INDEX idx_src_ip srcIp TYPE bloom_filter(0.01) GRANULARITY 4,
    INDEX idx_dst_ip dstIp TYPE bloom_filter(0.01) GRANULARITY 4,
    INDEX idx_ingested_at ingestedAt TYPE minmax GRANULARITY 1
)
ENGINE = ReplicatedMergeTree('/clickhouse/tables/{uuid}/{shard}', '{replica}')
PARTITION BY (toYYYYMMDD(flowStartAt))
PRIMARY KEY (projectId, networkDeviceId, flowStartAt)
ORDER BY (projectId, networkDeviceId, flowStartAt)
TTL toStartOfDay((toDateTime(ingestedAt) + toIntervalDay(30)) + toIntervalSecond(least(greatest(dateDiff('second', ingestedAt, flowStartAt), 0), 86400))) + toIntervalDay(1)
SETTINGS replicated_deduplication_window = 10000, index_granularity = 8192

-- ou:statement NetworkTrafficUsageV1Local
CREATE TABLE __OU_DATABASE__.NetworkTrafficUsageV1Local
(
    `projectId` String,
    `networkDeviceId` String,
    `connectionId` String,
    `kind` LowCardinality(String),
    `controllerNetworkId` LowCardinality(String),
    `controllerNetworkName` LowCardinality(String),
    `deviceSerial` LowCardinality(String),
    `deviceName` LowCardinality(String),
    `interfaceName` LowCardinality(String),
    `application` LowCardinality(String),
    `destination` String,
    `protocol` LowCardinality(String),
    `port` Int32,
    `clientKey` String,
    `clientName` String,
    `clientIp` String,
    `clientMac` String,
    `clientManufacturer` LowCardinality(String),
    `sentOctets` UInt64,
    `receivedOctets` UInt64,
    `flows` UInt64,
    `clients` Int32,
    `lossPercent` Nullable(Float64),
    `latencyMs` Nullable(Float64),
    `windowStartAt` DateTime64(9),
    `windowEndAt` DateTime64(9),
    `ingestedAt` DateTime64(9),
    `_id` String CODEC(ZSTD(1)),
    `createdAt` DateTime CODEC(DoubleDelta, ZSTD(1))
)
ENGINE = ReplicatedMergeTree('/clickhouse/tables/{uuid}/{shard}', '{replica}')
PARTITION BY (toYYYYMMDD(windowStartAt))
PRIMARY KEY (projectId, kind, windowStartAt)
ORDER BY (projectId, kind, windowStartAt)
TTL toStartOfDay(toDateTime(windowStartAt) + toIntervalDay(31)) + toIntervalDay(1)
SETTINGS index_granularity = 8192

-- ou:statement ProfileItemV3Local
CREATE TABLE __OU_DATABASE__.ProfileItemV3Local
(
    `projectId` String,
    `primaryEntityId` String,
    `primaryEntityType` LowCardinality(Nullable(String)),
    `profileId` String CODEC(ZSTD(1)),
    `traceId` Nullable(String) CODEC(ZSTD(1)),
    `spanId` Nullable(String) CODEC(ZSTD(1)),
    `startTime` DateTime64(9) CODEC(DoubleDelta, ZSTD(1)),
    `endTime` DateTime64(9) CODEC(DoubleDelta, ZSTD(1)),
    `startTimeUnixNano` UInt64 CODEC(DoubleDelta, ZSTD(1)),
    `endTimeUnixNano` UInt64 CODEC(DoubleDelta, ZSTD(1)),
    `durationNano` UInt64 CODEC(ZSTD(1)),
    `profileType` String,
    `unit` String,
    `periodType` Nullable(String),
    `period` Nullable(UInt64) CODEC(ZSTD(1)),
    `attributes` Map(String, String) CODEC(ZSTD(3)),
    `attributeKeys` Array(String) DEFAULT mapKeys(attributes) CODEC(ZSTD(3)),
    `entityKeys` Array(String) CODEC(ZSTD(3)),
    `serviceEntityKey` String CODEC(ZSTD(1)),
    `hostEntityKey` String CODEC(ZSTD(1)),
    `k8sPodEntityKey` String CODEC(ZSTD(1)),
    `k8sNodeEntityKey` String CODEC(ZSTD(1)),
    `k8sClusterEntityKey` String CODEC(ZSTD(1)),
    `containerEntityKey` String CODEC(ZSTD(1)),
    `sampleCount` Int32,
    `originalPayloadFormat` Nullable(String),
    `retentionDate` DateTime CODEC(DoubleDelta, ZSTD(1)),
    `_id` String CODEC(ZSTD(1)),
    `createdAt` DateTime CODEC(DoubleDelta, ZSTD(1)),
    INDEX idx_service_type primaryEntityType TYPE set(10) GRANULARITY 4,
    INDEX idx_profile_id profileId TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_trace_id traceId TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_span_id spanId TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_profile_type profileType TYPE set(20) GRANULARITY 4,
    INDEX idx_attribute_keys attributeKeys TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_entity_keys entityKeys TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_service_entity_key serviceEntityKey TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_host_entity_key hostEntityKey TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_k8s_pod_entity_key k8sPodEntityKey TYPE bloom_filter(0.01) GRANULARITY 1
)
ENGINE = ReplicatedMergeTree('/clickhouse/tables/{uuid}/{shard}', '{replica}')
PARTITION BY (toYYYYMMDD(startTime))
PRIMARY KEY (projectId, startTime, primaryEntityId, profileType)
ORDER BY (projectId, startTime, primaryEntityId, profileType)
TTL toStartOfDay(retentionDate + toIntervalSecond(least(greatest(dateDiff('second', createdAt, startTime), 0), 86400))) + toIntervalDay(1)
SETTINGS replicated_deduplication_window = 10000, index_granularity = 8192, ttl_only_drop_parts = 0

-- ou:statement ProfileSampleItemV3Local
CREATE TABLE __OU_DATABASE__.ProfileSampleItemV3Local
(
    `projectId` String,
    `primaryEntityId` String,
    `primaryEntityType` LowCardinality(Nullable(String)),
    `profileId` String CODEC(ZSTD(1)),
    `traceId` Nullable(String) CODEC(ZSTD(1)),
    `spanId` Nullable(String) CODEC(ZSTD(1)),
    `time` DateTime64(9) CODEC(DoubleDelta, ZSTD(1)),
    `timeUnixNano` UInt64 CODEC(DoubleDelta, ZSTD(1)),
    `stacktrace` Array(String) CODEC(ZSTD(3)),
    `stacktraceHash` String CODEC(ZSTD(1)),
    `frameTypes` Array(String) CODEC(ZSTD(3)),
    `value` UInt64 CODEC(ZSTD(1)),
    `profileType` String,
    `labels` Map(String, String) CODEC(ZSTD(3)),
    `entityKeys` Array(String) CODEC(ZSTD(3)),
    `serviceEntityKey` String CODEC(ZSTD(1)),
    `hostEntityKey` String CODEC(ZSTD(1)),
    `k8sPodEntityKey` String CODEC(ZSTD(1)),
    `k8sNodeEntityKey` String CODEC(ZSTD(1)),
    `k8sClusterEntityKey` String CODEC(ZSTD(1)),
    `containerEntityKey` String CODEC(ZSTD(1)),
    `retentionDate` DateTime CODEC(DoubleDelta, ZSTD(1)),
    `_id` String CODEC(ZSTD(1)),
    `createdAt` DateTime CODEC(DoubleDelta, ZSTD(1)),
    INDEX idx_service_type primaryEntityType TYPE set(10) GRANULARITY 4,
    INDEX idx_profile_id profileId TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_trace_id traceId TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_span_id spanId TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_stacktrace_hash stacktraceHash TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_profile_type profileType TYPE set(20) GRANULARITY 4,
    INDEX idx_entity_keys entityKeys TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_service_entity_key serviceEntityKey TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_host_entity_key hostEntityKey TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_k8s_pod_entity_key k8sPodEntityKey TYPE bloom_filter(0.01) GRANULARITY 1
)
ENGINE = ReplicatedMergeTree('/clickhouse/tables/{uuid}/{shard}', '{replica}')
PARTITION BY (toYYYYMMDD(time))
PRIMARY KEY (projectId, time, primaryEntityId, profileType, stacktraceHash)
ORDER BY (projectId, time, primaryEntityId, profileType, stacktraceHash)
TTL toStartOfDay(retentionDate + toIntervalSecond(least(greatest(dateDiff('second', createdAt, time), 0), 86400))) + toIntervalDay(1)
SETTINGS replicated_deduplication_window = 10000, index_granularity = 8192, ttl_only_drop_parts = 0

-- ou:statement ProfileStackV1Local
CREATE TABLE __OU_DATABASE__.ProfileStackV1Local
(
    `projectId` String,
    `stacktraceHash` String CODEC(ZSTD(1)),
    `stacktrace` Array(String) CODEC(ZSTD(3)),
    `retentionDate` DateTime CODEC(DoubleDelta, ZSTD(1))
)
ENGINE = ReplicatedAggregatingMergeTree('/clickhouse/tables/{uuid}/{shard}', '{replica}')
PARTITION BY (toYYYYMMDD(retentionDate))
PRIMARY KEY (projectId, stacktraceHash)
ORDER BY (projectId, stacktraceHash)
TTL retentionDate
SETTINGS index_granularity = 128, ttl_only_drop_parts = 1

-- ou:statement RumProductAnalyticsEventV1Local
CREATE TABLE __OU_DATABASE__.RumProductAnalyticsEventV1Local
(
    `projectId` String,
    `rumApplicationId` String,
    `kind` LowCardinality(String),
    `name` String CODEC(ZSTD(1)),
    `time` DateTime64(9) CODEC(DoubleDelta, ZSTD(1)),
    `sessionId` String CODEC(ZSTD(1)),
    `visitorId` String CODEC(ZSTD(1)),
    `identifiedUserKey` String CODEC(ZSTD(1)),
    `page` String CODEC(ZSTD(1)),
    `deviceType` LowCardinality(String),
    `browserName` LowCardinality(String),
    `osName` LowCardinality(String),
    `countryCode` LowCardinality(String),
    `appVersion` LowCardinality(String),
    `properties` Map(String, String) CODEC(ZSTD(3)),
    `userProperties` Map(String, String) CODEC(ZSTD(3)),
    INDEX idx_sessionid sessionId TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_visitorid visitorId TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_identifieduserkey identifiedUserKey TYPE bloom_filter(0.01) GRANULARITY 1,
    PROJECTION proj_session_user
    (
        SELECT
            projectId,
            rumApplicationId,
            toStartOfHour(time) AS userHour,
            sessionId,
            max(identifiedUserKey)
        GROUP BY
            projectId,
            rumApplicationId,
            userHour,
            sessionId
    )
)
ENGINE = ReplicatedMergeTree('/clickhouse/tables/{uuid}/{shard}', '{replica}')
PARTITION BY (toYYYYMM(time))
PRIMARY KEY (projectId, rumApplicationId, kind, name, time)
ORDER BY (projectId, rumApplicationId, kind, name, time)
TTL toStartOfMonth(time) + toIntervalMonth(25)
SETTINGS ttl_only_drop_parts = 1, materialize_ttl_recalculate_only = 1, index_granularity = 8192, lightweight_mutation_projection_mode = 'rebuild'

-- ou:statement RumProductAnalyticsSessionV1Local
CREATE TABLE __OU_DATABASE__.RumProductAnalyticsSessionV1Local
(
    `projectId` String,
    `rumApplicationId` String,
    `startTime` DateTime64(9) CODEC(DoubleDelta, ZSTD(1)),
    `sessionId` String CODEC(ZSTD(1)),
    `endTime` SimpleAggregateFunction(max, DateTime64(9)) CODEC(ZSTD(1)),
    `durationMs` SimpleAggregateFunction(max, Int64) CODEC(ZSTD(1)),
    `pageCount` SimpleAggregateFunction(max, Int32) CODEC(ZSTD(1)),
    `errorCount` SimpleAggregateFunction(max, Int32) CODEC(ZSTD(1)),
    `frustrationCount` SimpleAggregateFunction(max, Int32) CODEC(ZSTD(1)),
    `identifiedUserKey` SimpleAggregateFunction(max, String) CODEC(ZSTD(1)),
    `visitorId` SimpleAggregateFunction(max, String) CODEC(ZSTD(1)),
    `deviceType` SimpleAggregateFunction(max, String) CODEC(ZSTD(1)),
    `browserName` SimpleAggregateFunction(max, String) CODEC(ZSTD(1)),
    `osName` SimpleAggregateFunction(max, String) CODEC(ZSTD(1)),
    `countryCode` SimpleAggregateFunction(max, String) CODEC(ZSTD(1)),
    `appVersion` SimpleAggregateFunction(max, String) CODEC(ZSTD(1)),
    `entryPage` SimpleAggregateFunction(max, String) CODEC(ZSTD(1)),
    `pages` SimpleAggregateFunction(groupUniqArrayArray, Array(String)) CODEC(ZSTD(1)),
    `isFinalized` SimpleAggregateFunction(max, Bool) CODEC(ZSTD(1)),
    `replayRetentionDate` SimpleAggregateFunction(max, DateTime) CODEC(ZSTD(1)),
    INDEX idx_session_id sessionId TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_identifieduserkey identifiedUserKey TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_visitorid visitorId TYPE bloom_filter(0.01) GRANULARITY 1
)
ENGINE = ReplicatedAggregatingMergeTree('/clickhouse/tables/{uuid}/{shard}', '{replica}')
PARTITION BY (toYYYYMM(startTime))
PRIMARY KEY (projectId, rumApplicationId, startTime, sessionId)
ORDER BY (projectId, rumApplicationId, startTime, sessionId)
TTL toStartOfMonth(startTime) + toIntervalMonth(25)
SETTINGS ttl_only_drop_parts = 1, materialize_ttl_recalculate_only = 1, replicated_deduplication_window = 10000, index_granularity = 8192

-- ou:statement RumProductAnalyticsUserV1Local
CREATE TABLE __OU_DATABASE__.RumProductAnalyticsUserV1Local
(
    `projectId` String,
    `rumApplicationId` String,
    `personKey` String CODEC(ZSTD(1)),
    `month` DateTime,
    `firstSeen` SimpleAggregateFunction(min, DateTime64(9)),
    `lastSeen` SimpleAggregateFunction(max, DateTime64(9)),
    `sessions` AggregateFunction(uniq, String),
    `deviceType` AggregateFunction(argMax, String, DateTime64(9)),
    `countryCode` AggregateFunction(argMax, String, DateTime64(9))
)
ENGINE = ReplicatedAggregatingMergeTree('/clickhouse/tables/{uuid}/{shard}', '{replica}')
PARTITION BY (toYYYYMM(month))
PRIMARY KEY (projectId, rumApplicationId, personKey, month)
ORDER BY (projectId, rumApplicationId, personKey, month)
TTL month + toIntervalMonth(25)
SETTINGS ttl_only_drop_parts = 1, materialize_ttl_recalculate_only = 1, replicated_deduplication_window = 10000, index_granularity = 8192

-- ou:statement RumSessionChunkV1Local
CREATE TABLE __OU_DATABASE__.RumSessionChunkV1Local
(
    `projectId` String,
    `sessionId` String CODEC(ZSTD(1)),
    `tabId` String CODEC(ZSTD(1)),
    `chunkIndex` Int32 CODEC(T64, ZSTD(1)),
    `version` UInt64 CODEC(T64, ZSTD(1)),
    `rumApplicationId` String,
    `primaryEntityId` String,
    `primaryEntityType` LowCardinality(String),
    `sessionStartTime` DateTime64(9) CODEC(DoubleDelta, ZSTD(1)),
    `chunkStartOffsetMs` Int32 CODEC(T64, ZSTD(1)),
    `chunkEndOffsetMs` Int32 CODEC(T64, ZSTD(1)),
    `chunkStartTime` DateTime64(9) CODEC(ZSTD(1)),
    `chunkEndTime` DateTime64(9) CODEC(ZSTD(1)),
    `eventCount` Int32 CODEC(T64, ZSTD(1)),
    `hasFullSnapshot` Bool,
    `isFinal` Bool,
    `isPinnedCopy` Bool,
    `snapshotPartIndex` UInt8 CODEC(T64, ZSTD(1)),
    `snapshotPartTotal` UInt8 CODEC(T64, ZSTD(1)),
    `recorderKind` LowCardinality(String) CODEC(ZSTD(1)),
    `payloadEncoding` LowCardinality(String) CODEC(ZSTD(1)),
    `schemaVersion` UInt8 CODEC(T64, ZSTD(1)),
    `payload` String CODEC(ZSTD(3)),
    `payloadBytes` UInt64 CODEC(T64, ZSTD(1)),
    `errorCount` Int32 CODEC(T64, ZSTD(1)),
    `rageClickCount` Int32 CODEC(T64, ZSTD(1)),
    `deadClickCount` Int32 CODEC(T64, ZSTD(1)),
    `errorClickCount` Int32 CODEC(T64, ZSTD(1)),
    `refreshRageCount` Int32 CODEC(T64, ZSTD(1)),
    `routeCount` Int32 CODEC(T64, ZSTD(1)),
    `clickCount` Int32 CODEC(T64, ZSTD(1)),
    `customEventCount` Int32 CODEC(T64, ZSTD(1)),
    `customSignalCount` Int32 CODEC(T64, ZSTD(1)),
    `customSignalFrustrationCount` Int32 CODEC(T64, ZSTD(1)),
    `url` String CODEC(ZSTD(1)),
    `routes` Array(String) CODEC(ZSTD(1)),
    `customSignalNames` Array(String) CODEC(ZSTD(1)),
    `retentionDate` DateTime CODEC(DoubleDelta, ZSTD(1)),
    `_id` String CODEC(ZSTD(1)),
    `createdAt` DateTime CODEC(DoubleDelta, ZSTD(1)),
    INDEX idx_chunk_rum_application_id rumApplicationId TYPE set(512) GRANULARITY 4,
    INDEX idx_chunk_primary_entity_id primaryEntityId TYPE set(512) GRANULARITY 4,
    INDEX idx_chunk_primary_entity_type primaryEntityType TYPE set(16) GRANULARITY 4,
    INDEX idx_has_full_snapshot hasFullSnapshot TYPE set(2) GRANULARITY 4
)
ENGINE = ReplicatedReplacingMergeTree('/clickhouse/tables/{uuid}/{shard}', '{replica}', version)
PARTITION BY (toYYYYMMDD(retentionDate))
PRIMARY KEY (projectId, sessionId, tabId, chunkIndex)
ORDER BY (projectId, sessionId, tabId, chunkIndex)
TTL retentionDate
SETTINGS index_granularity = 128, ttl_only_drop_parts = 1, replicated_deduplication_window = 10000

-- ou:statement RumSessionV1Local
CREATE TABLE __OU_DATABASE__.RumSessionV1Local
(
    `projectId` String,
    `rumApplicationId` String,
    `primaryEntityId` String,
    `primaryEntityType` LowCardinality(String),
    `startTime` DateTime64(9) CODEC(DoubleDelta, ZSTD(1)),
    `sessionId` String CODEC(ZSTD(1)),
    `version` UInt64 CODEC(T64, ZSTD(1)),
    `isFinalized` Bool,
    `sealedReason` LowCardinality(String),
    `endTime` DateTime64(9) CODEC(ZSTD(1)),
    `clientReportedStartTime` DateTime64(9) CODEC(ZSTD(1)),
    `durationMs` Int128 CODEC(ZSTD(1)),
    `chunkCount` Int32 CODEC(T64, ZSTD(1)),
    `maxChunkIndex` Int32 CODEC(T64, ZSTD(1)),
    `missingChunkCount` Int32 CODEC(T64, ZSTD(1)),
    `eventCount` Int128 CODEC(ZSTD(1)),
    `payloadBytes` Int128 CODEC(ZSTD(1)),
    `viewportWidth` Int32 CODEC(T64, ZSTD(1)),
    `viewportHeight` Int32 CODEC(T64, ZSTD(1)),
    `clockSkewMs` Int128 CODEC(ZSTD(1)),
    `firstErrorOffsetMs` Int64 CODEC(ZSTD(1)),
    `activeMs` Int64 CODEC(ZSTD(1)),
    `errorCount` Int32 CODEC(T64, ZSTD(1)),
    `rageClickCount` Int32 CODEC(T64, ZSTD(1)),
    `deadClickCount` Int32 CODEC(T64, ZSTD(1)),
    `errorClickCount` Int32 CODEC(T64, ZSTD(1)),
    `refreshRageCount` Int32 CODEC(T64, ZSTD(1)),
    `pageCount` Int32 CODEC(T64, ZSTD(1)),
    `clickCount` Int32 CODEC(T64, ZSTD(1)),
    `customEventCount` Int32 CODEC(T64, ZSTD(1)),
    `customSignalCount` Int32 CODEC(T64, ZSTD(1)),
    `customSignalFrustrationCount` Int32 CODEC(T64, ZSTD(1)),
    `hasError` Bool,
    `triggerReason` LowCardinality(String),
    `samplePercentageAtCapture` Float64,
    `entryUrl` String CODEC(ZSTD(3)),
    `exitUrl` String CODEC(ZSTD(3)),
    `routes` Array(String) CODEC(ZSTD(3)),
    `customSignalNames` Array(String) CODEC(ZSTD(3)),
    `browserName` LowCardinality(String) CODEC(ZSTD(1)),
    `browserVersion` LowCardinality(String) CODEC(ZSTD(1)),
    `osName` LowCardinality(String) CODEC(ZSTD(1)),
    `deviceType` LowCardinality(String) CODEC(ZSTD(1)),
    `maskingMode` LowCardinality(String) CODEC(ZSTD(1)),
    `consentState` LowCardinality(String) CODEC(ZSTD(1)),
    `recorderKind` LowCardinality(String) CODEC(ZSTD(1)),
    `recorderVersion` LowCardinality(String) CODEC(ZSTD(1)),
    `rrwebVersion` LowCardinality(String) CODEC(ZSTD(1)),
    `appVersion` LowCardinality(String) CODEC(ZSTD(1)),
    `countryCode` LowCardinality(String),
    `identifiedUserKey` String CODEC(ZSTD(1)),
    `identifiedUserLabel` String CODEC(ZSTD(1)),
    `identifiedUserTraits` Map(String, String) CODEC(ZSTD(3)),
    `visitorId` String CODEC(ZSTD(1)),
    `tags` Map(String, String) CODEC(ZSTD(3)),
    `traceIds` Array(String) CODEC(ZSTD(3)),
    `exceptionFingerprints` Array(String) CODEC(ZSTD(3)),
    `fidelityNotices` Array(String) CODEC(ZSTD(1)),
    `fullSnapshotChunkIndexes` Array(Int32) CODEC(ZSTD(1)),
    `schemaVersion` UInt8 CODEC(T64, ZSTD(1)),
    `wireVersion` UInt8 CODEC(T64, ZSTD(1)),
    `isLegalHold` Bool,
    `isPinnedCopy` Bool,
    `attributes` Map(String, String) CODEC(ZSTD(3)),
    `attributeKeys` Array(String) DEFAULT mapKeys(attributes) CODEC(ZSTD(3)),
    `entityKeys` Array(String) CODEC(ZSTD(3)),
    `retentionDate` DateTime CODEC(DoubleDelta, ZSTD(1)),
    `_id` String CODEC(ZSTD(1)),
    `createdAt` DateTime CODEC(DoubleDelta, ZSTD(1)),
    INDEX idx_rum_application_id rumApplicationId TYPE set(512) GRANULARITY 4,
    INDEX idx_primary_entity_type primaryEntityType TYPE set(16) GRANULARITY 4,
    INDEX idx_session_id_v2 sessionId TYPE bloom_filter(0.001) GRANULARITY 1,
    INDEX idx_is_finalized isFinalized TYPE set(2) GRANULARITY 4,
    INDEX idx_has_error hasError TYPE set(2) GRANULARITY 4,
    INDEX idx_trigger_reason triggerReason TYPE set(8) GRANULARITY 4,
    INDEX idx_routes routes TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_custom_signal_names customSignalNames TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_browsername browserName TYPE set(64) GRANULARITY 4,
    INDEX idx_osname osName TYPE set(64) GRANULARITY 4,
    INDEX idx_devicetype deviceType TYPE set(8) GRANULARITY 4,
    INDEX idx_country_code countryCode TYPE set(256) GRANULARITY 4,
    INDEX idx_identified_user_key identifiedUserKey TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_visitor_id visitorId TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_traceids traceIds TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_exceptionfingerprints exceptionFingerprints TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_attribute_keys attributeKeys TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_session_entity_keys entityKeys TYPE bloom_filter(0.01) GRANULARITY 1
)
ENGINE = ReplicatedReplacingMergeTree('/clickhouse/tables/{uuid}/{shard}', '{replica}', version)
PARTITION BY (toYYYYMMDD(startTime))
PRIMARY KEY (projectId, rumApplicationId, startTime, sessionId)
ORDER BY (projectId, rumApplicationId, startTime, sessionId)
TTL toStartOfDay(retentionDate) + toIntervalDay(1)
SETTINGS replicated_deduplication_window = 10000, index_granularity = 8192, ttl_only_drop_parts = 0

-- ou:statement ScrubRuleValueCountV1Local
CREATE TABLE __OU_DATABASE__.ScrubRuleValueCountV1Local
(
    `projectId` String,
    `scrubRuleId` String,
    `signal` LowCardinality(String),
    `serviceId` String,
    `serviceVersion` String,
    `hour` DateTime,
    `valueCount` SimpleAggregateFunction(sum, UInt64),
    `lastChangedAt` SimpleAggregateFunction(max, DateTime)
)
ENGINE = ReplicatedAggregatingMergeTree('/clickhouse/tables/{uuid}/{shard}', '{replica}')
PARTITION BY (toYYYYMM(hour))
PRIMARY KEY (projectId, scrubRuleId, hour)
ORDER BY (projectId, scrubRuleId, hour, signal, serviceId, serviceVersion)
TTL hour + toIntervalDay(90)
SETTINGS ttl_only_drop_parts = 1, index_granularity = 8192

-- ou:statement SecurityAddressVaultV1Local
CREATE TABLE __OU_DATABASE__.SecurityAddressVaultV1Local
(
    `projectId` String,
    `token` String CODEC(ZSTD(1)),
    `address` String CODEC(ZSTD(1)),
    `firstSeenAt` SimpleAggregateFunction(min, DateTime),
    `lastSeenAt` SimpleAggregateFunction(max, DateTime)
)
ENGINE = ReplicatedAggregatingMergeTree('/clickhouse/tables/{uuid}/{shard}', '{replica}')
PARTITION BY (toYYYYMMDD(lastSeenAt))
PRIMARY KEY (projectId, token)
ORDER BY (projectId, token, address)
TTL lastSeenAt + toIntervalDay(30)
SETTINGS ttl_only_drop_parts = 1, index_granularity = 8192

-- ou:statement SecurityEventItemV1Local
CREATE TABLE __OU_DATABASE__.SecurityEventItemV1Local
(
    `projectId` String,
    `primaryEntityId` String,
    `primaryEntityType` LowCardinality(Nullable(String)),
    `time` DateTime64(9) CODEC(DoubleDelta, ZSTD(1)),
    `eventUid` String CODEC(ZSTD(1)),
    `categoryUid` Int32,
    `categoryName` LowCardinality(String) CODEC(ZSTD(1)),
    `classUid` Int32,
    `className` LowCardinality(String) CODEC(ZSTD(1)),
    `activityName` LowCardinality(String) CODEC(ZSTD(1)),
    `severityId` Int32,
    `severityName` LowCardinality(String) CODEC(ZSTD(1)),
    `statusName` LowCardinality(String) CODEC(ZSTD(1)),
    `message` String CODEC(ZSTD(3)),
    `vendorName` LowCardinality(String) CODEC(ZSTD(1)),
    `productName` LowCardinality(String) CODEC(ZSTD(1)),
    `ruleId` String CODEC(ZSTD(1)),
    `ruleName` LowCardinality(String) CODEC(ZSTD(1)),
    `mitreTactics` Array(String) CODEC(ZSTD(3)),
    `mitreTechniques` Array(String) CODEC(ZSTD(3)),
    `principalUser` String CODEC(ZSTD(1)),
    `principalHost` String CODEC(ZSTD(1)),
    `principalIp` String CODEC(ZSTD(1)),
    `principalProcess` String CODEC(ZSTD(1)),
    `processName` String CODEC(ZSTD(1)),
    `processPath` String CODEC(ZSTD(1)),
    `processCommandLine` String CODEC(ZSTD(1)),
    `parentProcessName` String CODEC(ZSTD(1)),
    `parentProcessPath` String CODEC(ZSTD(1)),
    `parentProcessCommandLine` String CODEC(ZSTD(1)),
    `targetUser` String CODEC(ZSTD(1)),
    `targetHost` String CODEC(ZSTD(1)),
    `targetIp` String CODEC(ZSTD(1)),
    `targetPort` Int32,
    `targetResource` String CODEC(ZSTD(1)),
    `observables` Array(String) CODEC(ZSTD(3)),
    `traceId` String CODEC(ZSTD(1)),
    `spanId` String CODEC(ZSTD(1)),
    `sessionId` String CODEC(ZSTD(1)),
    `requestOutcome` LowCardinality(String) CODEC(ZSTD(1)),
    `attributes` Map(String, String) CODEC(ZSTD(3)),
    `attributeKeys` Array(String) DEFAULT mapKeys(attributes) CODEC(ZSTD(3)),
    `retentionDate` DateTime CODEC(DoubleDelta, ZSTD(1)),
    `_id` String CODEC(ZSTD(1)),
    `createdAt` DateTime CODEC(DoubleDelta, ZSTD(1)),
    INDEX idx_service_type primaryEntityType TYPE set(10) GRANULARITY 4,
    INDEX idx_event_uid eventUid TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_category_name categoryName TYPE set(10) GRANULARITY 4,
    INDEX idx_class_name className TYPE set(100) GRANULARITY 4,
    INDEX idx_severity_name severityName TYPE set(10) GRANULARITY 4,
    INDEX idx_message message TYPE tokenbf_v1(10240, 3, 0) GRANULARITY 4,
    INDEX idx_rule_id ruleId TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_mitre_tactics mitreTactics TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_mitre_techniques mitreTechniques TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_principal_user principalUser TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_principal_host principalHost TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_principal_ip principalIp TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_target_user targetUser TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_target_host targetHost TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_target_ip targetIp TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_observables observables TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_trace_id traceId TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_session_id sessionId TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_attribute_keys attributeKeys TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_created_at createdAt TYPE set(4096) GRANULARITY 1,
    PROJECTION proj_severity_histogram
    (
        SELECT
            projectId,
            severityName,
            className,
            toStartOfInterval(time, toIntervalMinute(1)) AS minute,
            count() AS cnt
        GROUP BY
            projectId,
            severityName,
            className,
            minute
    )
)
ENGINE = ReplicatedMergeTree('/clickhouse/tables/{uuid}/{shard}', '{replica}')
PARTITION BY (toYYYYMMDD(time))
PRIMARY KEY (projectId, time, primaryEntityId)
ORDER BY (projectId, time, primaryEntityId)
TTL toStartOfDay(retentionDate + toIntervalSecond(least(greatest(dateDiff('second', createdAt, time), 0), 86400))) + toIntervalDay(1)
SETTINGS replicated_deduplication_window = 10000, index_granularity = 8192, lightweight_mutation_projection_mode = 'rebuild', ttl_only_drop_parts = 0

-- ou:statement SecurityEventLateArrivalV1Local
CREATE TABLE __OU_DATABASE__.SecurityEventLateArrivalV1Local
(
    `projectId` String,
    `day` DateTime,
    `primaryEntityId` String,
    `vendorName` LowCardinality(String),
    `productName` LowCardinality(String),
    `eventCountState` AggregateFunction(count),
    `happenedFromState` AggregateFunction(min, DateTime64(9)),
    `happenedToState` AggregateFunction(max, DateTime64(9)),
    `arrivedFromState` AggregateFunction(min, DateTime),
    `arrivedToState` AggregateFunction(max, DateTime)
)
ENGINE = ReplicatedAggregatingMergeTree('/clickhouse/tables/{uuid}/{shard}', '{replica}')
PARTITION BY (toYYYYMM(day))
PRIMARY KEY (projectId, day, primaryEntityId, vendorName, productName)
ORDER BY (projectId, day, primaryEntityId, vendorName, productName)
TTL day + toIntervalDay(30)
SETTINGS ttl_only_drop_parts = 1, index_granularity = 8192

-- ou:statement SecurityUserVaultV1Local
CREATE TABLE __OU_DATABASE__.SecurityUserVaultV1Local
(
    `projectId` String,
    `token` String CODEC(ZSTD(1)),
    `userValue` String CODEC(ZSTD(1)),
    `firstSeenAt` SimpleAggregateFunction(min, DateTime),
    `lastSeenAt` SimpleAggregateFunction(max, DateTime)
)
ENGINE = ReplicatedAggregatingMergeTree('/clickhouse/tables/{uuid}/{shard}', '{replica}')
PARTITION BY (toYYYYMMDD(lastSeenAt))
PRIMARY KEY (projectId, token)
ORDER BY (projectId, token, userValue)
TTL lastSeenAt + toIntervalDay(30)
SETTINGS ttl_only_drop_parts = 1, index_granularity = 8192

-- ou:statement SloHistoryLocal
CREATE TABLE __OU_DATABASE__.SloHistoryLocal
(
    `projectId` String,
    `sloId` String,
    `metricName` LowCardinality(String),
    `bucketStart` DateTime CODEC(DoubleDelta, ZSTD(1)),
    `value` Float64 CODEC(Gorilla(8), ZSTD(1)),
    `version` UInt64 CODEC(DoubleDelta, ZSTD(1)),
    `_id` String CODEC(ZSTD(1)),
    `createdAt` DateTime CODEC(DoubleDelta, ZSTD(1))
)
ENGINE = ReplicatedReplacingMergeTree('/clickhouse/tables/{uuid}/{shard}', '{replica}', version)
PARTITION BY (toYYYYMM(bucketStart))
PRIMARY KEY (projectId, sloId, metricName, bucketStart)
ORDER BY (projectId, sloId, metricName, bucketStart)
TTL bucketStart + toIntervalDay(400)
SETTINGS ttl_only_drop_parts = 1, replicated_deduplication_window = 10000, index_granularity = 8192

-- ou:statement SpanCountBaselineLocal
CREATE TABLE __OU_DATABASE__.SpanCountBaselineLocal
(
    `projectId` String,
    `primaryEntityId` String,
    `statusCode` UInt8,
    `day` DateTime,
    `hourOfWeek` UInt8,
    `minuteOfHour` UInt8,
    `spanCountState` AggregateFunction(count)
)
ENGINE = ReplicatedAggregatingMergeTree('/clickhouse/tables/{uuid}/{shard}', '{replica}')
PARTITION BY (toYYYYMM(day))
PRIMARY KEY (projectId, primaryEntityId, hourOfWeek, day, minuteOfHour, statusCode)
ORDER BY (projectId, primaryEntityId, hourOfWeek, day, minuteOfHour, statusCode)
TTL day + toIntervalDay(90)
SETTINGS ttl_only_drop_parts = 1, replicated_deduplication_window = 10000, index_granularity = 8192

-- ou:statement SpanItemV3Local
CREATE TABLE __OU_DATABASE__.SpanItemV3Local
(
    `projectId` String,
    `primaryEntityId` String,
    `primaryEntityType` LowCardinality(Nullable(String)),
    `startTime` DateTime64(9) CODEC(DoubleDelta, ZSTD(1)),
    `endTime` DateTime64(9) CODEC(ZSTD(1)),
    `startTimeUnixNano` UInt64 CODEC(DoubleDelta, ZSTD(1)),
    `durationUnixNano` Int128 CODEC(ZSTD(1)),
    `endTimeUnixNano` UInt64 CODEC(ZSTD(1)),
    `traceId` String CODEC(ZSTD(1)),
    `spanId` String CODEC(ZSTD(1)),
    `sessionId` String CODEC(ZSTD(1)),
    `parentSpanId` Nullable(String) CODEC(ZSTD(1)),
    `traceState` Nullable(String),
    `attributes` Map(String, String) CODEC(ZSTD(3)),
    `attributeKeys` Array(String) DEFAULT mapKeys(attributes) CODEC(ZSTD(3)),
    `entityKeys` Array(String) CODEC(ZSTD(3)),
    `serviceEntityKey` String CODEC(ZSTD(1)),
    `hostEntityKey` String CODEC(ZSTD(1)),
    `k8sPodEntityKey` String CODEC(ZSTD(1)),
    `k8sNodeEntityKey` String CODEC(ZSTD(1)),
    `k8sClusterEntityKey` String CODEC(ZSTD(1)),
    `containerEntityKey` String CODEC(ZSTD(1)),
    `events` String CODEC(ZSTD(3)),
    `links` String CODEC(ZSTD(3)),
    `statusCode` Nullable(Int32),
    `statusMessage` Nullable(String) CODEC(ZSTD(1)),
    `name` Nullable(String) CODEC(ZSTD(3)),
    `kind` LowCardinality(Nullable(String)),
    `hasException` Bool,
    `isRootSpan` Bool,
    `isEntrySpan` Bool DEFAULT isRootSpan OR (ifNull(kind, '') IN ('SPAN_KIND_SERVER', 'SPAN_KIND_CONSUMER')),
    `isLlmSpan` Bool,
    `llmSystem` LowCardinality(Nullable(String)),
    `llmOperation` LowCardinality(Nullable(String)),
    `llmRequestModel` LowCardinality(Nullable(String)),
    `llmResponseModel` LowCardinality(Nullable(String)),
    `llmAgentName` Nullable(String) CODEC(ZSTD(1)),
    `llmToolName` Nullable(String) CODEC(ZSTD(1)),
    `llmInputTokens` Int32,
    `llmOutputTokens` Int32,
    `llmTotalTokens` Int32,
    `llmCost` Float64,
    `llmConversationId` String CODEC(ZSTD(1)),
    `llmUserId` LowCardinality(Nullable(String)),
    `llmUserEmail` LowCardinality(Nullable(String)),
    `llmTeam` LowCardinality(Nullable(String)),
    `llmCallKind` LowCardinality(String),
    `llmIssues` Array(String) CODEC(ZSTD(1)),
    `llmUserMessagePreview` String CODEC(ZSTD(3)),
    `retentionDate` DateTime CODEC(DoubleDelta, ZSTD(1)),
    `_id` String CODEC(ZSTD(1)),
    `createdAt` DateTime CODEC(DoubleDelta, ZSTD(1)),
    INDEX idx_service_type primaryEntityType TYPE set(10) GRANULARITY 4,
    INDEX idx_trace_id traceId TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_span_id spanId TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_session_id sessionId TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_parent_span_id parentSpanId TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_attribute_values mapValues(attributes) TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_attribute_map_keys mapKeys(attributes) TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_attribute_keys attributeKeys TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_entity_keys entityKeys TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_service_entity_key serviceEntityKey TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_host_entity_key hostEntityKey TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_k8s_pod_entity_key k8sPodEntityKey TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_status_code statusCode TYPE set(5) GRANULARITY 4,
    INDEX idx_name assumeNotNull(name) TYPE tokenbf_v1(10240, 3, 0) GRANULARITY 4,
    INDEX idx_kind kind TYPE set(5) GRANULARITY 4,
    INDEX idx_has_exception hasException TYPE set(2) GRANULARITY 4,
    INDEX idx_is_root_span isRootSpan TYPE set(2) GRANULARITY 4,
    INDEX idx_is_entry_span isEntrySpan TYPE set(2) GRANULARITY 4,
    INDEX idx_is_llm_span isLlmSpan TYPE set(2) GRANULARITY 4,
    INDEX idx_llm_system llmSystem TYPE set(100) GRANULARITY 4,
    INDEX idx_llm_operation llmOperation TYPE set(100) GRANULARITY 4,
    INDEX idx_llm_request_model llmRequestModel TYPE set(1000) GRANULARITY 4,
    INDEX idx_llm_conversation_id llmConversationId TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_llm_user_id llmUserId TYPE set(1000) GRANULARITY 4,
    INDEX idx_llm_user_email llmUserEmail TYPE set(1000) GRANULARITY 4,
    INDEX idx_created_at createdAt TYPE set(4096) GRANULARITY 1,
    PROJECTION proj_agg_by_service
    (
        SELECT
            projectId,
            primaryEntityId,
            toStartOfMinute(startTime) AS minute,
            count() AS cnt,
            avg(durationUnixNano) AS avg_duration,
            quantile(0.99)(durationUnixNano) AS p99_duration
        GROUP BY
            projectId,
            primaryEntityId,
            minute
    ),
    PROJECTION proj_hist_by_minute_v2
    (
        SELECT
            projectId,
            toStartOfMinute(startTime) AS minute,
            primaryEntityId,
            statusCode,
            isRootSpan,
            isEntrySpan,
            hasException,
            count() AS cnt
        GROUP BY
            projectId,
            minute,
            primaryEntityId,
            statusCode,
            isRootSpan,
            isEntrySpan,
            hasException
    )
)
ENGINE = ReplicatedMergeTree('/clickhouse/tables/{uuid}/{shard}', '{replica}')
PARTITION BY (toYYYYMMDD(startTime))
PRIMARY KEY (projectId, startTime, primaryEntityId, traceId)
ORDER BY (projectId, startTime, primaryEntityId, traceId)
TTL toStartOfDay(retentionDate + toIntervalSecond(least(greatest(dateDiff('second', createdAt, startTime), 0), 86400))) + toIntervalDay(1)
SETTINGS replicated_deduplication_window = 10000, index_granularity = 8192, lightweight_mutation_projection_mode = 'rebuild', ttl_only_drop_parts = 0

-- ou:statement ThreatIntelIndicatorItemV1Local
CREATE TABLE __OU_DATABASE__.ThreatIntelIndicatorItemV1Local
(
    `projectId` String,
    `feedId` String,
    `feedName` LowCardinality(String) CODEC(ZSTD(1)),
    `stixId` String CODEC(ZSTD(1)),
    `indicatorType` LowCardinality(String) CODEC(ZSTD(1)),
    `indicatorValue` String CODEC(ZSTD(1)),
    `indicatorName` String CODEC(ZSTD(1)),
    `confidence` Int32,
    `stixLabels` Array(String) CODEC(ZSTD(1)),
    `validFrom` DateTime64(9) CODEC(DoubleDelta, ZSTD(1)),
    `validUntil` DateTime64(9) CODEC(DoubleDelta, ZSTD(1)),
    `revoked` Bool,
    `version` UInt64 CODEC(DoubleDelta, ZSTD(1)),
    `retentionDate` DateTime CODEC(DoubleDelta, ZSTD(1)),
    `_id` String CODEC(ZSTD(1)),
    `createdAt` DateTime CODEC(DoubleDelta, ZSTD(1)),
    INDEX idx_ti_stix_id stixId TYPE bloom_filter(0.01) GRANULARITY 1,
    INDEX idx_ti_indicator_type indicatorType TYPE set(10) GRANULARITY 4,
    INDEX idx_ti_indicator_value indicatorValue TYPE bloom_filter(0.01) GRANULARITY 1
)
ENGINE = ReplicatedReplacingMergeTree('/clickhouse/tables/{uuid}/{shard}', '{replica}', version)
PARTITION BY (toYYYYMM(retentionDate))
PRIMARY KEY (projectId, feedId, indicatorValue, stixId)
ORDER BY (projectId, feedId, indicatorValue, stixId)
TTL retentionDate
SETTINGS ttl_only_drop_parts = 1, replicated_deduplication_window = 10000, index_granularity = 8192

-- ou:statement AuditLogV2
CREATE TABLE __OU_DATABASE__.AuditLogV2
(
    `projectId` String,
    `resourceType` String CODEC(ZSTD(1)),
    `resourceId` String CODEC(ZSTD(1)),
    `resourceName` Nullable(String) CODEC(ZSTD(1)),
    `rootResourceType` Nullable(String) CODEC(ZSTD(1)),
    `rootResourceId` Nullable(String) CODEC(ZSTD(1)),
    `action` String CODEC(ZSTD(1)),
    `userId` Nullable(String) CODEC(ZSTD(1)),
    `userName` Nullable(String) CODEC(ZSTD(1)),
    `userEmail` Nullable(String) CODEC(ZSTD(1)),
    `userType` Nullable(String),
    `apiKeyId` Nullable(String) CODEC(ZSTD(1)),
    `apiKeyName` Nullable(String) CODEC(ZSTD(1)),
    `mcpOAuthGrantId` Nullable(String) CODEC(ZSTD(1)),
    `mcpClientName` Nullable(String) CODEC(ZSTD(1)),
    `workflowId` Nullable(String) CODEC(ZSTD(1)),
    `workflowName` Nullable(String) CODEC(ZSTD(1)),
    `workflowRunAs` Nullable(String) CODEC(ZSTD(1)),
    `workflowRunAsCustomRoleName` Nullable(String) CODEC(ZSTD(1)),
    `workflowRunAsGiverUserId` Nullable(String) CODEC(ZSTD(1)),
    `workflowRunAsGiverApiKeyId` Nullable(String) CODEC(ZSTD(1)),
    `workflowRunAsGiverName` Nullable(String) CODEC(ZSTD(1)),
    `changes` String CODEC(ZSTD(3)),
    `retentionDate` DateTime CODEC(DoubleDelta, ZSTD(1)),
    `_id` String CODEC(ZSTD(1)),
    `createdAt` DateTime CODEC(DoubleDelta, ZSTD(1))
)
ENGINE = Distributed('__OU_CLUSTER__', '__OU_DATABASE__', 'AuditLogV2Local', cityHash64(projectId, resourceId))

-- ou:statement ChangeEventV1
CREATE TABLE __OU_DATABASE__.ChangeEventV1
(
    `projectId` String,
    `primaryEntityId` Nullable(String),
    `primaryEntityType` LowCardinality(Nullable(String)),
    `time` DateTime64(9),
    `eventType` LowCardinality(String),
    `title` String,
    `description` Nullable(String),
    `attributes` Map(String, String) CODEC(ZSTD(3)),
    `attributeKeys` Array(String) DEFAULT mapKeys(attributes) CODEC(ZSTD(3)),
    `retentionDate` DateTime CODEC(DoubleDelta, ZSTD(1)),
    `_id` String CODEC(ZSTD(1)),
    `createdAt` DateTime CODEC(DoubleDelta, ZSTD(1))
)
ENGINE = Distributed('__OU_CLUSTER__', '__OU_DATABASE__', 'ChangeEventV1Local', cityHash64(projectId, time))

-- ou:statement CloudCostV1
CREATE TABLE __OU_DATABASE__.CloudCostV1
(
    `projectId` String,
    `cloudAccountId` String,
    `cloudConnectionId` String,
    `provider` LowCardinality(String),
    `accountId` LowCardinality(String),
    `day` DateTime,
    `service` LowCardinality(String),
    `region` LowCardinality(String),
    `resourceId` String,
    `cost` Float64,
    `amortizedCost` Float64 DEFAULT cost,
    `netCost` Float64 DEFAULT cost,
    `currency` LowCardinality(String),
    `costInUsd` Float64 DEFAULT if(upper(currency) = 'USD', cost, 0),
    `amortizedCostInUsd` Float64 DEFAULT if(upper(currency) = 'USD', amortizedCost, 0),
    `netCostInUsd` Float64 DEFAULT if(upper(currency) = 'USD', netCost, 0),
    `readAt` DateTime,
    `tags` Map(String, String) CODEC(ZSTD(3)),
    `_id` String CODEC(ZSTD(1)),
    `createdAt` DateTime CODEC(DoubleDelta, ZSTD(1))
)
ENGINE = Distributed('__OU_CLUSTER__', '__OU_DATABASE__', 'CloudCostV1Local', cityHash64(projectId, cloudAccountId))

-- ou:statement ExceptionItemV3
CREATE TABLE __OU_DATABASE__.ExceptionItemV3
(
    `projectId` String,
    `primaryEntityId` String,
    `primaryEntityType` LowCardinality(Nullable(String)) CODEC(ZSTD(1)),
    `time` DateTime64(9) CODEC(DoubleDelta, ZSTD(1)),
    `timeUnixNano` UInt64 CODEC(DoubleDelta, ZSTD(1)),
    `exceptionType` Nullable(String) CODEC(ZSTD(1)),
    `stackTrace` Nullable(String) CODEC(ZSTD(3)),
    `message` Nullable(String) CODEC(ZSTD(3)),
    `spanStatusCode` Nullable(Int32) CODEC(ZSTD(1)),
    `escaped` Nullable(Bool) CODEC(ZSTD(1)),
    `traceId` Nullable(String) CODEC(ZSTD(1)),
    `spanId` Nullable(String) CODEC(ZSTD(1)),
    `sessionId` String CODEC(ZSTD(1)),
    `userId` String CODEC(ZSTD(1)),
    `duplicateOf` String CODEC(ZSTD(1)),
    `fingerprint` String CODEC(ZSTD(1)),
    `spanName` Nullable(String) CODEC(ZSTD(1)),
    `release` Nullable(String) CODEC(ZSTD(1)),
    `environment` Nullable(String),
    `parsedFrames` Nullable(String) CODEC(ZSTD(3)),
    `attributes` Map(String, String) CODEC(ZSTD(3)),
    `attributeKeys` Array(String) DEFAULT mapKeys(attributes) CODEC(ZSTD(3)),
    `entityKeys` Array(String) CODEC(ZSTD(3)),
    `serviceEntityKey` String CODEC(ZSTD(1)),
    `hostEntityKey` String CODEC(ZSTD(1)),
    `k8sPodEntityKey` String CODEC(ZSTD(1)),
    `k8sNodeEntityKey` String CODEC(ZSTD(1)),
    `k8sClusterEntityKey` String CODEC(ZSTD(1)),
    `containerEntityKey` String CODEC(ZSTD(1)),
    `retentionDate` DateTime CODEC(DoubleDelta, ZSTD(1)),
    `_id` String CODEC(ZSTD(1)),
    `createdAt` DateTime CODEC(DoubleDelta, ZSTD(1))
)
ENGINE = Distributed('__OU_CLUSTER__', '__OU_DATABASE__', 'ExceptionItemV3Local', cityHash64(projectId, fingerprint))

-- ou:statement KubernetesCostAllocationV1
CREATE TABLE __OU_DATABASE__.KubernetesCostAllocationV1
(
    `projectId` String,
    `kubernetesClusterId` String,
    `clusterName` String,
    `k8sClusterEntityKey` String CODEC(ZSTD(1)),
    `windowStart` DateTime64(9) CODEC(DoubleDelta, ZSTD(1)),
    `windowEnd` DateTime64(9) CODEC(DoubleDelta, ZSTD(1)),
    `namespace` String,
    `controllerKind` LowCardinality(String),
    `controllerName` String,
    `podName` String CODEC(ZSTD(1)),
    `containerName` String,
    `nodeName` String CODEC(ZSTD(1)),
    `providerId` String CODEC(ZSTD(1)),
    `labels` Map(String, String) CODEC(ZSTD(3)),
    `labelKeys` Array(String) DEFAULT mapKeys(labels) CODEC(ZSTD(3)),
    `cpuCoreHours` Float64 CODEC(Gorilla(8), ZSTD(1)),
    `cpuCoreRequestAverage` Float64 CODEC(Gorilla(8), ZSTD(1)),
    `cpuCoreUsageAverage` Float64 CODEC(Gorilla(8), ZSTD(1)),
    `cpuCoreLimitAverage` Float64 CODEC(Gorilla(8), ZSTD(1)),
    `cpuCost` Float64 CODEC(Gorilla(8), ZSTD(1)),
    `gpuHours` Float64 CODEC(Gorilla(8), ZSTD(1)),
    `gpuCost` Float64 CODEC(Gorilla(8), ZSTD(1)),
    `ramByteHours` Float64 CODEC(Gorilla(8), ZSTD(1)),
    `ramBytesRequestAverage` Float64 CODEC(Gorilla(8), ZSTD(1)),
    `ramBytesUsageAverage` Float64 CODEC(Gorilla(8), ZSTD(1)),
    `ramBytesLimitAverage` Float64 CODEC(Gorilla(8), ZSTD(1)),
    `ramBytesUsageMax` Float64 CODEC(Gorilla(8), ZSTD(1)),
    `ramCost` Float64 CODEC(Gorilla(8), ZSTD(1)),
    `pvByteHours` Float64 CODEC(Gorilla(8), ZSTD(1)),
    `pvCost` Float64 CODEC(Gorilla(8), ZSTD(1)),
    `networkCost` Float64 CODEC(Gorilla(8), ZSTD(1)),
    `loadBalancerCost` Float64 CODEC(Gorilla(8), ZSTD(1)),
    `sharedCost` Float64 CODEC(Gorilla(8), ZSTD(1)),
    `externalCost` Float64 CODEC(Gorilla(8), ZSTD(1)),
    `totalCost` Float64 CODEC(Gorilla(8), ZSTD(1)),
    `cpuEfficiency` Float64 CODEC(Gorilla(8), ZSTD(1)),
    `ramEfficiency` Float64 CODEC(Gorilla(8), ZSTD(1)),
    `totalEfficiency` Float64 CODEC(Gorilla(8), ZSTD(1)),
    `efficiencyWeight` Float64 DEFAULT if((namespace IN ('__idle__', '__unallocated__')), 0, (greatest(cpuCost, 0) + greatest(ramCost, 0))) CODEC(Gorilla(8), ZSTD(1)),
    `weightedEfficiency` Float64 DEFAULT if((namespace IN ('__idle__', '__unallocated__')), 0, totalEfficiency * (greatest(cpuCost, 0) + greatest(ramCost, 0))) CODEC(Gorilla(8), ZSTD(1)),
    `currency` LowCardinality(String),
    `shipmentId` String,
    `shipmentChunk` Int32,
    `costEngine` LowCardinality(String),
    `costEngineService` LowCardinality(String),
    `bundledEngineUnused` Bool,
    `pricingSource` LowCardinality(String),
    `pricingProvider` LowCardinality(String),
    `memoryPeaksFrom` LowCardinality(String),
    `isCostAdjustment` Bool,
    `retentionDate` DateTime CODEC(DoubleDelta, ZSTD(1)),
    `_id` String CODEC(ZSTD(1)),
    `createdAt` DateTime CODEC(DoubleDelta, ZSTD(1))
)
ENGINE = Distributed('__OU_CLUSTER__', '__OU_DATABASE__', 'KubernetesCostAllocationV1Local', cityHash64(projectId, kubernetesClusterId))

-- ou:statement LogCountBaseline
CREATE TABLE __OU_DATABASE__.LogCountBaseline
(
    `projectId` String,
    `primaryEntityId` String,
    `severityText` LowCardinality(String),
    `day` DateTime,
    `hourOfWeek` UInt8,
    `minuteOfHour` UInt8,
    `logCountState` AggregateFunction(count)
)
ENGINE = Distributed('__OU_CLUSTER__', '__OU_DATABASE__', 'LogCountBaselineLocal', cityHash64(projectId, primaryEntityId))

-- ou:statement LogItemV3
CREATE TABLE __OU_DATABASE__.LogItemV3
(
    `projectId` String,
    `primaryEntityId` String,
    `primaryEntityType` LowCardinality(Nullable(String)),
    `time` DateTime64(9) CODEC(DoubleDelta, ZSTD(1)),
    `timeUnixNano` UInt64 CODEC(DoubleDelta, ZSTD(1)),
    `severityText` LowCardinality(String),
    `severityNumber` Int32,
    `attributes` Map(String, String) CODEC(ZSTD(3)),
    `attributeKeys` Array(String) DEFAULT mapKeys(attributes) CODEC(ZSTD(3)),
    `entityKeys` Array(String) CODEC(ZSTD(3)),
    `serviceEntityKey` String CODEC(ZSTD(1)),
    `hostEntityKey` String CODEC(ZSTD(1)),
    `k8sPodEntityKey` String CODEC(ZSTD(1)),
    `k8sNodeEntityKey` String CODEC(ZSTD(1)),
    `k8sClusterEntityKey` String CODEC(ZSTD(1)),
    `containerEntityKey` String CODEC(ZSTD(1)),
    `traceId` Nullable(String) CODEC(ZSTD(1)),
    `spanId` Nullable(String) CODEC(ZSTD(1)),
    `sessionId` String CODEC(ZSTD(1)),
    `body` Nullable(String) CODEC(ZSTD(3)),
    `observedTimeUnixNano` Nullable(UInt64) CODEC(DoubleDelta, ZSTD(1)),
    `droppedAttributesCount` Nullable(Int32),
    `flags` Nullable(Int32),
    `retentionDate` DateTime CODEC(DoubleDelta, ZSTD(1)),
    `_id` String CODEC(ZSTD(1)),
    `createdAt` DateTime CODEC(DoubleDelta, ZSTD(1))
)
ENGINE = Distributed('__OU_CLUSTER__', '__OU_DATABASE__', 'LogItemV3Local', cityHash64(projectId, primaryEntityId, time))

-- ou:statement MetricBaselineHourly
CREATE TABLE __OU_DATABASE__.MetricBaselineHourly
(
    `projectId` String,
    `name` String,
    `primaryEntityId` String,
    `day` DateTime,
    `hourOfWeek` UInt8,
    `sampleCountState` AggregateFunction(count, Float64),
    `meanState` AggregateFunction(avg, Float64),
    `stddevState` AggregateFunction(stddevPop, Float64),
    `medianState` AggregateFunction(quantileBFloat16(0.5), Float64),
    `p95State` AggregateFunction(quantileBFloat16(0.95), Float64),
    `minObsState` AggregateFunction(min, Float64),
    `maxObsState` AggregateFunction(max, Float64)
)
ENGINE = Distributed('__OU_CLUSTER__', '__OU_DATABASE__', 'MetricBaselineHourlyLocal', cityHash64(projectId, name, primaryEntityId))

-- ou:statement MetricItemAggMV1m
CREATE TABLE __OU_DATABASE__.MetricItemAggMV1m
(
    `projectId` String,
    `name` String,
    `primaryEntityId` String,
    `bucketTime` DateTime,
    `valueSumState` AggregateFunction(sum, Float64),
    `valueCountState` AggregateFunction(count, Float64),
    `valueMinState` AggregateFunction(min, Float64),
    `valueMaxState` AggregateFunction(max, Float64),
    `retentionDate` SimpleAggregateFunction(max, DateTime)
)
ENGINE = Distributed('__OU_CLUSTER__', '__OU_DATABASE__', 'MetricItemAggMV1mLocal', cityHash64(projectId, name, primaryEntityId))

-- ou:statement MetricItemAggMV1mByContainer
CREATE TABLE __OU_DATABASE__.MetricItemAggMV1mByContainer
(
    `projectId` String,
    `name` String,
    `containerEntityKey` String,
    `bucketTime` DateTime,
    `valueSumState` AggregateFunction(sum, Float64),
    `valueCountState` AggregateFunction(count, Float64),
    `valueMinState` AggregateFunction(min, Float64),
    `valueMaxState` AggregateFunction(max, Float64),
    `retentionDate` SimpleAggregateFunction(max, DateTime)
)
ENGINE = Distributed('__OU_CLUSTER__', '__OU_DATABASE__', 'MetricItemAggMV1mByContainerLocal', cityHash64(projectId, name, containerEntityKey))

-- ou:statement MetricItemAggMV1mByHostV2
CREATE TABLE __OU_DATABASE__.MetricItemAggMV1mByHostV2
(
    `projectId` String,
    `name` String,
    `hostEntityKey` String,
    `bucketTime` DateTime,
    `valueSumState` AggregateFunction(sum, Float64),
    `valueCountState` AggregateFunction(count, Float64),
    `valueMinState` AggregateFunction(min, Float64),
    `valueMaxState` AggregateFunction(max, Float64),
    `retentionDate` SimpleAggregateFunction(max, DateTime)
)
ENGINE = Distributed('__OU_CLUSTER__', '__OU_DATABASE__', 'MetricItemAggMV1mByHostV2Local', cityHash64(projectId, name, hostEntityKey))

-- ou:statement MetricItemAggMV1mByK8sCluster
CREATE TABLE __OU_DATABASE__.MetricItemAggMV1mByK8sCluster
(
    `projectId` String,
    `name` String,
    `k8sClusterEntityKey` String,
    `bucketTime` DateTime,
    `valueSumState` AggregateFunction(sum, Float64),
    `valueCountState` AggregateFunction(count, Float64),
    `valueMinState` AggregateFunction(min, Float64),
    `valueMaxState` AggregateFunction(max, Float64),
    `retentionDate` SimpleAggregateFunction(max, DateTime)
)
ENGINE = Distributed('__OU_CLUSTER__', '__OU_DATABASE__', 'MetricItemAggMV1mByK8sClusterLocal', cityHash64(projectId, name, k8sClusterEntityKey))

-- ou:statement MetricItemAggMV1mByService
CREATE TABLE __OU_DATABASE__.MetricItemAggMV1mByService
(
    `projectId` String,
    `name` String,
    `serviceEntityKey` String,
    `bucketTime` DateTime,
    `valueSumState` AggregateFunction(sum, Float64),
    `valueCountState` AggregateFunction(count, Float64),
    `valueMinState` AggregateFunction(min, Float64),
    `valueMaxState` AggregateFunction(max, Float64),
    `retentionDate` SimpleAggregateFunction(max, DateTime)
)
ENGINE = Distributed('__OU_CLUSTER__', '__OU_DATABASE__', 'MetricItemAggMV1mByServiceLocal', cityHash64(projectId, name, serviceEntityKey))

-- ou:statement MetricItemV3
CREATE TABLE __OU_DATABASE__.MetricItemV3
(
    `projectId` String,
    `primaryEntityId` String,
    `primaryEntityType` LowCardinality(Nullable(String)),
    `name` String CODEC(ZSTD(1)),
    `aggregationTemporality` LowCardinality(Nullable(String)),
    `metricPointType` LowCardinality(Nullable(String)),
    `time` DateTime64(9) CODEC(DoubleDelta, ZSTD(1)),
    `startTime` Nullable(DateTime64(9)) CODEC(ZSTD(1)),
    `timeUnixNano` UInt64 CODEC(DoubleDelta, ZSTD(1)),
    `startTimeUnixNano` Nullable(UInt64) CODEC(DoubleDelta, ZSTD(1)),
    `attributes` Map(String, String) CODEC(ZSTD(3)),
    `attributeKeys` Array(String) DEFAULT mapKeys(attributes) CODEC(ZSTD(3)),
    `monitorStepId` String DEFAULT attributes['monitorStepId'] CODEC(ZSTD(1)),
    `entityKeys` Array(String) CODEC(ZSTD(3)),
    `serviceEntityKey` String CODEC(ZSTD(1)),
    `hostEntityKey` String CODEC(ZSTD(1)),
    `k8sPodEntityKey` String CODEC(ZSTD(1)),
    `k8sNodeEntityKey` String CODEC(ZSTD(1)),
    `k8sClusterEntityKey` String CODEC(ZSTD(1)),
    `containerEntityKey` String CODEC(ZSTD(1)),
    `isMonotonic` Nullable(Bool),
    `count` Nullable(Int64) CODEC(ZSTD(1)),
    `sum` Nullable(Float64) CODEC(Gorilla(8), ZSTD(1)),
    `value` Nullable(Float64) CODEC(Gorilla(8), ZSTD(1)),
    `min` Nullable(Float64) CODEC(Gorilla(8), ZSTD(1)),
    `max` Nullable(Float64) CODEC(Gorilla(8), ZSTD(1)),
    `bucketCounts` Array(Int64) CODEC(ZSTD(1)),
    `explicitBounds` Array(Float64) CODEC(ZSTD(1)),
    `scale` Nullable(Int32) CODEC(ZSTD(1)),
    `zeroCount` Nullable(Int64) CODEC(ZSTD(1)),
    `positiveOffset` Nullable(Int32) CODEC(ZSTD(1)),
    `positiveBucketCounts` Array(Int64) CODEC(ZSTD(1)),
    `negativeOffset` Nullable(Int32) CODEC(ZSTD(1)),
    `negativeBucketCounts` Array(Int64) CODEC(ZSTD(1)),
    `summaryQuantiles` Array(Float64) CODEC(ZSTD(1)),
    `summaryValues` Array(Float64) CODEC(ZSTD(1)),
    `traceId` Nullable(String) CODEC(ZSTD(1)),
    `spanId` Nullable(String) CODEC(ZSTD(1)),
    `retentionDate` DateTime CODEC(DoubleDelta, ZSTD(1)),
    `_id` String CODEC(ZSTD(1)),
    `createdAt` DateTime CODEC(DoubleDelta, ZSTD(1))
)
ENGINE = Distributed('__OU_CLUSTER__', '__OU_DATABASE__', 'MetricItemV3Local', cityHash64(projectId, name, primaryEntityId))

-- ou:statement MonitorLogV4
CREATE TABLE __OU_DATABASE__.MonitorLogV4
(
    `projectId` String,
    `monitorId` String,
    `time` DateTime64(9) CODEC(DoubleDelta, ZSTD(1)),
    `logBody` String CODEC(ZSTD(3)),
    `retentionDate` DateTime CODEC(DoubleDelta, ZSTD(1)),
    `_id` String CODEC(ZSTD(1)),
    `createdAt` DateTime CODEC(DoubleDelta, ZSTD(1))
)
ENGINE = Distributed('__OU_CLUSTER__', '__OU_DATABASE__', 'MonitorLogV4Local', cityHash64(monitorId))

-- ou:statement MutableMetricItem
CREATE TABLE __OU_DATABASE__.MutableMetricItem
(
    `projectId` String,
    `primaryEntityId` String,
    `primaryEntityType` LowCardinality(String),
    `name` String CODEC(ZSTD(1)),
    `metricPointId` String CODEC(ZSTD(1)),
    `metricPointType` LowCardinality(Nullable(String)),
    `time` DateTime64(9) CODEC(DoubleDelta, ZSTD(1)),
    `timeUnixNano` UInt64 CODEC(DoubleDelta, ZSTD(1)),
    `attributes` Map(String, String) CODEC(ZSTD(3)),
    `attributeKeys` Array(String) DEFAULT mapKeys(attributes) CODEC(ZSTD(3)),
    `value` Nullable(Float64) CODEC(Gorilla(8), ZSTD(1)),
    `version` UInt64 CODEC(DoubleDelta, ZSTD(1)),
    `isDeleted` Bool,
    `retentionDate` DateTime CODEC(DoubleDelta, ZSTD(1)),
    `_id` String CODEC(ZSTD(1)),
    `createdAt` DateTime CODEC(DoubleDelta, ZSTD(1))
)
ENGINE = Distributed('__OU_CLUSTER__', '__OU_DATABASE__', 'MutableMetricItemLocal', cityHash64(projectId, name, primaryEntityType, primaryEntityId, metricPointId))

-- ou:statement NetworkFlowV1
CREATE TABLE __OU_DATABASE__.NetworkFlowV1
(
    `projectId` String,
    `networkDeviceId` String,
    `exporterIp` LowCardinality(String) CODEC(ZSTD(1)),
    `srcIp` String CODEC(ZSTD(1)),
    `dstIp` String CODEC(ZSTD(1)),
    `srcPort` Int32 CODEC(ZSTD(1)),
    `dstPort` Int32 CODEC(ZSTD(1)),
    `protocol` Int32 CODEC(ZSTD(1)),
    `inputInterfaceIndex` Int32 CODEC(ZSTD(1)),
    `outputInterfaceIndex` Int32 CODEC(ZSTD(1)),
    `octets` UInt64 CODEC(T64, ZSTD(1)),
    `packets` UInt64 CODEC(T64, ZSTD(1)),
    `flowStartAt` DateTime64(9) CODEC(DoubleDelta, ZSTD(1)),
    `flowEndAt` DateTime64(9) CODEC(ZSTD(1)),
    `ingestedAt` DateTime64(9) CODEC(DoubleDelta, ZSTD(1)),
    `flowFormat` LowCardinality(String) CODEC(ZSTD(1)),
    `samplingRate` Int32 CODEC(ZSTD(1)),
    `flowCount` Int32 CODEC(ZSTD(1)),
    `probeId` Nullable(String),
    `srcName` String CODEC(ZSTD(1)),
    `dstName` String CODEC(ZSTD(1)),
    `_id` String CODEC(ZSTD(1)),
    `createdAt` DateTime CODEC(DoubleDelta, ZSTD(1))
)
ENGINE = Distributed('__OU_CLUSTER__', '__OU_DATABASE__', 'NetworkFlowV1Local', cityHash64(projectId, networkDeviceId, flowStartAt))

-- ou:statement NetworkTrafficUsageV1
CREATE TABLE __OU_DATABASE__.NetworkTrafficUsageV1
(
    `projectId` String,
    `networkDeviceId` String,
    `connectionId` String,
    `kind` LowCardinality(String),
    `controllerNetworkId` LowCardinality(String),
    `controllerNetworkName` LowCardinality(String),
    `deviceSerial` LowCardinality(String),
    `deviceName` LowCardinality(String),
    `interfaceName` LowCardinality(String),
    `application` LowCardinality(String),
    `destination` String,
    `protocol` LowCardinality(String),
    `port` Int32,
    `clientKey` String,
    `clientName` String,
    `clientIp` String,
    `clientMac` String,
    `clientManufacturer` LowCardinality(String),
    `sentOctets` UInt64,
    `receivedOctets` UInt64,
    `flows` UInt64,
    `clients` Int32,
    `lossPercent` Nullable(Float64),
    `latencyMs` Nullable(Float64),
    `windowStartAt` DateTime64(9),
    `windowEndAt` DateTime64(9),
    `ingestedAt` DateTime64(9),
    `_id` String CODEC(ZSTD(1)),
    `createdAt` DateTime CODEC(DoubleDelta, ZSTD(1))
)
ENGINE = Distributed('__OU_CLUSTER__', '__OU_DATABASE__', 'NetworkTrafficUsageV1Local', cityHash64(projectId, connectionId, windowStartAt))

-- ou:statement ProfileItemV3
CREATE TABLE __OU_DATABASE__.ProfileItemV3
(
    `projectId` String,
    `primaryEntityId` String,
    `primaryEntityType` LowCardinality(Nullable(String)),
    `profileId` String CODEC(ZSTD(1)),
    `traceId` Nullable(String) CODEC(ZSTD(1)),
    `spanId` Nullable(String) CODEC(ZSTD(1)),
    `startTime` DateTime64(9) CODEC(DoubleDelta, ZSTD(1)),
    `endTime` DateTime64(9) CODEC(DoubleDelta, ZSTD(1)),
    `startTimeUnixNano` UInt64 CODEC(DoubleDelta, ZSTD(1)),
    `endTimeUnixNano` UInt64 CODEC(DoubleDelta, ZSTD(1)),
    `durationNano` UInt64 CODEC(ZSTD(1)),
    `profileType` String,
    `unit` String,
    `periodType` Nullable(String),
    `period` Nullable(UInt64) CODEC(ZSTD(1)),
    `attributes` Map(String, String) CODEC(ZSTD(3)),
    `attributeKeys` Array(String) DEFAULT mapKeys(attributes) CODEC(ZSTD(3)),
    `entityKeys` Array(String) CODEC(ZSTD(3)),
    `serviceEntityKey` String CODEC(ZSTD(1)),
    `hostEntityKey` String CODEC(ZSTD(1)),
    `k8sPodEntityKey` String CODEC(ZSTD(1)),
    `k8sNodeEntityKey` String CODEC(ZSTD(1)),
    `k8sClusterEntityKey` String CODEC(ZSTD(1)),
    `containerEntityKey` String CODEC(ZSTD(1)),
    `sampleCount` Int32,
    `originalPayloadFormat` Nullable(String),
    `retentionDate` DateTime CODEC(DoubleDelta, ZSTD(1)),
    `_id` String CODEC(ZSTD(1)),
    `createdAt` DateTime CODEC(DoubleDelta, ZSTD(1))
)
ENGINE = Distributed('__OU_CLUSTER__', '__OU_DATABASE__', 'ProfileItemV3Local', cityHash64(projectId, primaryEntityId, startTime))

-- ou:statement ProfileSampleItemV3
CREATE TABLE __OU_DATABASE__.ProfileSampleItemV3
(
    `projectId` String,
    `primaryEntityId` String,
    `primaryEntityType` LowCardinality(Nullable(String)),
    `profileId` String CODEC(ZSTD(1)),
    `traceId` Nullable(String) CODEC(ZSTD(1)),
    `spanId` Nullable(String) CODEC(ZSTD(1)),
    `time` DateTime64(9) CODEC(DoubleDelta, ZSTD(1)),
    `timeUnixNano` UInt64 CODEC(DoubleDelta, ZSTD(1)),
    `stacktrace` Array(String) CODEC(ZSTD(3)),
    `stacktraceHash` String CODEC(ZSTD(1)),
    `frameTypes` Array(String) CODEC(ZSTD(3)),
    `value` UInt64 CODEC(ZSTD(1)),
    `profileType` String,
    `labels` Map(String, String) CODEC(ZSTD(3)),
    `entityKeys` Array(String) CODEC(ZSTD(3)),
    `serviceEntityKey` String CODEC(ZSTD(1)),
    `hostEntityKey` String CODEC(ZSTD(1)),
    `k8sPodEntityKey` String CODEC(ZSTD(1)),
    `k8sNodeEntityKey` String CODEC(ZSTD(1)),
    `k8sClusterEntityKey` String CODEC(ZSTD(1)),
    `containerEntityKey` String CODEC(ZSTD(1)),
    `retentionDate` DateTime CODEC(DoubleDelta, ZSTD(1)),
    `_id` String CODEC(ZSTD(1)),
    `createdAt` DateTime CODEC(DoubleDelta, ZSTD(1))
)
ENGINE = Distributed('__OU_CLUSTER__', '__OU_DATABASE__', 'ProfileSampleItemV3Local', cityHash64(profileId))

-- ou:statement ProfileStackV1
CREATE TABLE __OU_DATABASE__.ProfileStackV1
(
    `projectId` String,
    `stacktraceHash` String CODEC(ZSTD(1)),
    `stacktrace` Array(String) CODEC(ZSTD(3)),
    `retentionDate` DateTime CODEC(DoubleDelta, ZSTD(1))
)
ENGINE = Distributed('__OU_CLUSTER__', '__OU_DATABASE__', 'ProfileStackV1Local', cityHash64(projectId, stacktraceHash))

-- ou:statement RumProductAnalyticsEventV1
CREATE TABLE __OU_DATABASE__.RumProductAnalyticsEventV1
(
    `projectId` String,
    `rumApplicationId` String,
    `kind` LowCardinality(String),
    `name` String CODEC(ZSTD(1)),
    `time` DateTime64(9) CODEC(DoubleDelta, ZSTD(1)),
    `sessionId` String CODEC(ZSTD(1)),
    `visitorId` String CODEC(ZSTD(1)),
    `identifiedUserKey` String CODEC(ZSTD(1)),
    `page` String CODEC(ZSTD(1)),
    `deviceType` LowCardinality(String),
    `browserName` LowCardinality(String),
    `osName` LowCardinality(String),
    `countryCode` LowCardinality(String),
    `appVersion` LowCardinality(String),
    `properties` Map(String, String) CODEC(ZSTD(3)),
    `userProperties` Map(String, String) CODEC(ZSTD(3))
)
ENGINE = Distributed('__OU_CLUSTER__', '__OU_DATABASE__', 'RumProductAnalyticsEventV1Local', cityHash64(projectId, sessionId))

-- ou:statement RumProductAnalyticsSessionV1
CREATE TABLE __OU_DATABASE__.RumProductAnalyticsSessionV1
(
    `projectId` String,
    `rumApplicationId` String,
    `startTime` DateTime64(9) CODEC(DoubleDelta, ZSTD(1)),
    `sessionId` String CODEC(ZSTD(1)),
    `endTime` SimpleAggregateFunction(max, DateTime64(9)) CODEC(ZSTD(1)),
    `durationMs` SimpleAggregateFunction(max, Int64) CODEC(ZSTD(1)),
    `pageCount` SimpleAggregateFunction(max, Int32) CODEC(ZSTD(1)),
    `errorCount` SimpleAggregateFunction(max, Int32) CODEC(ZSTD(1)),
    `frustrationCount` SimpleAggregateFunction(max, Int32) CODEC(ZSTD(1)),
    `identifiedUserKey` SimpleAggregateFunction(max, String) CODEC(ZSTD(1)),
    `visitorId` SimpleAggregateFunction(max, String) CODEC(ZSTD(1)),
    `deviceType` SimpleAggregateFunction(max, String) CODEC(ZSTD(1)),
    `browserName` SimpleAggregateFunction(max, String) CODEC(ZSTD(1)),
    `osName` SimpleAggregateFunction(max, String) CODEC(ZSTD(1)),
    `countryCode` SimpleAggregateFunction(max, String) CODEC(ZSTD(1)),
    `appVersion` SimpleAggregateFunction(max, String) CODEC(ZSTD(1)),
    `entryPage` SimpleAggregateFunction(max, String) CODEC(ZSTD(1)),
    `pages` SimpleAggregateFunction(groupUniqArrayArray, Array(String)) CODEC(ZSTD(1)),
    `isFinalized` SimpleAggregateFunction(max, Bool) CODEC(ZSTD(1)),
    `replayRetentionDate` SimpleAggregateFunction(max, DateTime) CODEC(ZSTD(1))
)
ENGINE = Distributed('__OU_CLUSTER__', '__OU_DATABASE__', 'RumProductAnalyticsSessionV1Local', cityHash64(projectId, sessionId))

-- ou:statement RumProductAnalyticsUserV1
CREATE TABLE __OU_DATABASE__.RumProductAnalyticsUserV1
(
    `projectId` String,
    `rumApplicationId` String,
    `personKey` String CODEC(ZSTD(1)),
    `month` DateTime,
    `firstSeen` SimpleAggregateFunction(min, DateTime64(9)),
    `lastSeen` SimpleAggregateFunction(max, DateTime64(9)),
    `sessions` AggregateFunction(uniq, String),
    `deviceType` AggregateFunction(argMax, String, DateTime64(9)),
    `countryCode` AggregateFunction(argMax, String, DateTime64(9))
)
ENGINE = Distributed('__OU_CLUSTER__', '__OU_DATABASE__', 'RumProductAnalyticsUserV1Local', cityHash64(projectId, personKey))

-- ou:statement RumSessionChunkV1
CREATE TABLE __OU_DATABASE__.RumSessionChunkV1
(
    `projectId` String,
    `sessionId` String CODEC(ZSTD(1)),
    `tabId` String CODEC(ZSTD(1)),
    `chunkIndex` Int32 CODEC(T64, ZSTD(1)),
    `version` UInt64 CODEC(T64, ZSTD(1)),
    `rumApplicationId` String,
    `primaryEntityId` String,
    `primaryEntityType` LowCardinality(String),
    `sessionStartTime` DateTime64(9) CODEC(DoubleDelta, ZSTD(1)),
    `chunkStartOffsetMs` Int32 CODEC(T64, ZSTD(1)),
    `chunkEndOffsetMs` Int32 CODEC(T64, ZSTD(1)),
    `chunkStartTime` DateTime64(9) CODEC(ZSTD(1)),
    `chunkEndTime` DateTime64(9) CODEC(ZSTD(1)),
    `eventCount` Int32 CODEC(T64, ZSTD(1)),
    `hasFullSnapshot` Bool,
    `isFinal` Bool,
    `isPinnedCopy` Bool,
    `snapshotPartIndex` UInt8 CODEC(T64, ZSTD(1)),
    `snapshotPartTotal` UInt8 CODEC(T64, ZSTD(1)),
    `recorderKind` LowCardinality(String) CODEC(ZSTD(1)),
    `payloadEncoding` LowCardinality(String) CODEC(ZSTD(1)),
    `schemaVersion` UInt8 CODEC(T64, ZSTD(1)),
    `payload` String CODEC(ZSTD(3)),
    `payloadBytes` UInt64 CODEC(T64, ZSTD(1)),
    `errorCount` Int32 CODEC(T64, ZSTD(1)),
    `rageClickCount` Int32 CODEC(T64, ZSTD(1)),
    `deadClickCount` Int32 CODEC(T64, ZSTD(1)),
    `errorClickCount` Int32 CODEC(T64, ZSTD(1)),
    `refreshRageCount` Int32 CODEC(T64, ZSTD(1)),
    `routeCount` Int32 CODEC(T64, ZSTD(1)),
    `clickCount` Int32 CODEC(T64, ZSTD(1)),
    `customEventCount` Int32 CODEC(T64, ZSTD(1)),
    `customSignalCount` Int32 CODEC(T64, ZSTD(1)),
    `customSignalFrustrationCount` Int32 CODEC(T64, ZSTD(1)),
    `url` String CODEC(ZSTD(1)),
    `routes` Array(String) CODEC(ZSTD(1)),
    `customSignalNames` Array(String) CODEC(ZSTD(1)),
    `retentionDate` DateTime CODEC(DoubleDelta, ZSTD(1)),
    `_id` String CODEC(ZSTD(1)),
    `createdAt` DateTime CODEC(DoubleDelta, ZSTD(1))
)
ENGINE = Distributed('__OU_CLUSTER__', '__OU_DATABASE__', 'RumSessionChunkV1Local', cityHash64(projectId, sessionId))

-- ou:statement RumSessionV1
CREATE TABLE __OU_DATABASE__.RumSessionV1
(
    `projectId` String,
    `rumApplicationId` String,
    `primaryEntityId` String,
    `primaryEntityType` LowCardinality(String),
    `startTime` DateTime64(9) CODEC(DoubleDelta, ZSTD(1)),
    `sessionId` String CODEC(ZSTD(1)),
    `version` UInt64 CODEC(T64, ZSTD(1)),
    `isFinalized` Bool,
    `sealedReason` LowCardinality(String),
    `endTime` DateTime64(9) CODEC(ZSTD(1)),
    `clientReportedStartTime` DateTime64(9) CODEC(ZSTD(1)),
    `durationMs` Int128 CODEC(ZSTD(1)),
    `chunkCount` Int32 CODEC(T64, ZSTD(1)),
    `maxChunkIndex` Int32 CODEC(T64, ZSTD(1)),
    `missingChunkCount` Int32 CODEC(T64, ZSTD(1)),
    `eventCount` Int128 CODEC(ZSTD(1)),
    `payloadBytes` Int128 CODEC(ZSTD(1)),
    `viewportWidth` Int32 CODEC(T64, ZSTD(1)),
    `viewportHeight` Int32 CODEC(T64, ZSTD(1)),
    `clockSkewMs` Int128 CODEC(ZSTD(1)),
    `firstErrorOffsetMs` Int64 CODEC(ZSTD(1)),
    `activeMs` Int64 CODEC(ZSTD(1)),
    `errorCount` Int32 CODEC(T64, ZSTD(1)),
    `rageClickCount` Int32 CODEC(T64, ZSTD(1)),
    `deadClickCount` Int32 CODEC(T64, ZSTD(1)),
    `errorClickCount` Int32 CODEC(T64, ZSTD(1)),
    `refreshRageCount` Int32 CODEC(T64, ZSTD(1)),
    `pageCount` Int32 CODEC(T64, ZSTD(1)),
    `clickCount` Int32 CODEC(T64, ZSTD(1)),
    `customEventCount` Int32 CODEC(T64, ZSTD(1)),
    `customSignalCount` Int32 CODEC(T64, ZSTD(1)),
    `customSignalFrustrationCount` Int32 CODEC(T64, ZSTD(1)),
    `hasError` Bool,
    `triggerReason` LowCardinality(String),
    `samplePercentageAtCapture` Float64,
    `entryUrl` String CODEC(ZSTD(3)),
    `exitUrl` String CODEC(ZSTD(3)),
    `routes` Array(String) CODEC(ZSTD(3)),
    `customSignalNames` Array(String) CODEC(ZSTD(3)),
    `browserName` LowCardinality(String) CODEC(ZSTD(1)),
    `browserVersion` LowCardinality(String) CODEC(ZSTD(1)),
    `osName` LowCardinality(String) CODEC(ZSTD(1)),
    `deviceType` LowCardinality(String) CODEC(ZSTD(1)),
    `maskingMode` LowCardinality(String) CODEC(ZSTD(1)),
    `consentState` LowCardinality(String) CODEC(ZSTD(1)),
    `recorderKind` LowCardinality(String) CODEC(ZSTD(1)),
    `recorderVersion` LowCardinality(String) CODEC(ZSTD(1)),
    `rrwebVersion` LowCardinality(String) CODEC(ZSTD(1)),
    `appVersion` LowCardinality(String) CODEC(ZSTD(1)),
    `countryCode` LowCardinality(String),
    `identifiedUserKey` String CODEC(ZSTD(1)),
    `identifiedUserLabel` String CODEC(ZSTD(1)),
    `identifiedUserTraits` Map(String, String) CODEC(ZSTD(3)),
    `visitorId` String CODEC(ZSTD(1)),
    `tags` Map(String, String) CODEC(ZSTD(3)),
    `traceIds` Array(String) CODEC(ZSTD(3)),
    `exceptionFingerprints` Array(String) CODEC(ZSTD(3)),
    `fidelityNotices` Array(String) CODEC(ZSTD(1)),
    `fullSnapshotChunkIndexes` Array(Int32) CODEC(ZSTD(1)),
    `schemaVersion` UInt8 CODEC(T64, ZSTD(1)),
    `wireVersion` UInt8 CODEC(T64, ZSTD(1)),
    `isLegalHold` Bool,
    `isPinnedCopy` Bool,
    `attributes` Map(String, String) CODEC(ZSTD(3)),
    `attributeKeys` Array(String) DEFAULT mapKeys(attributes) CODEC(ZSTD(3)),
    `entityKeys` Array(String) CODEC(ZSTD(3)),
    `retentionDate` DateTime CODEC(DoubleDelta, ZSTD(1)),
    `_id` String CODEC(ZSTD(1)),
    `createdAt` DateTime CODEC(DoubleDelta, ZSTD(1))
)
ENGINE = Distributed('__OU_CLUSTER__', '__OU_DATABASE__', 'RumSessionV1Local', cityHash64(projectId, sessionId))

-- ou:statement ScrubRuleValueCountV1
CREATE TABLE __OU_DATABASE__.ScrubRuleValueCountV1
(
    `projectId` String,
    `scrubRuleId` String,
    `signal` LowCardinality(String),
    `serviceId` String,
    `serviceVersion` String,
    `hour` DateTime,
    `valueCount` SimpleAggregateFunction(sum, UInt64),
    `lastChangedAt` SimpleAggregateFunction(max, DateTime)
)
ENGINE = Distributed('__OU_CLUSTER__', '__OU_DATABASE__', 'ScrubRuleValueCountV1Local', cityHash64(projectId))

-- ou:statement SecurityAddressVaultV1
CREATE TABLE __OU_DATABASE__.SecurityAddressVaultV1
(
    `projectId` String,
    `token` String CODEC(ZSTD(1)),
    `address` String CODEC(ZSTD(1)),
    `firstSeenAt` SimpleAggregateFunction(min, DateTime),
    `lastSeenAt` SimpleAggregateFunction(max, DateTime)
)
ENGINE = Distributed('__OU_CLUSTER__', '__OU_DATABASE__', 'SecurityAddressVaultV1Local', cityHash64(projectId))

-- ou:statement SecurityEventItemV1
CREATE TABLE __OU_DATABASE__.SecurityEventItemV1
(
    `projectId` String,
    `primaryEntityId` String,
    `primaryEntityType` LowCardinality(Nullable(String)),
    `time` DateTime64(9) CODEC(DoubleDelta, ZSTD(1)),
    `eventUid` String CODEC(ZSTD(1)),
    `categoryUid` Int32,
    `categoryName` LowCardinality(String) CODEC(ZSTD(1)),
    `classUid` Int32,
    `className` LowCardinality(String) CODEC(ZSTD(1)),
    `activityName` LowCardinality(String) CODEC(ZSTD(1)),
    `severityId` Int32,
    `severityName` LowCardinality(String) CODEC(ZSTD(1)),
    `statusName` LowCardinality(String) CODEC(ZSTD(1)),
    `message` String CODEC(ZSTD(3)),
    `vendorName` LowCardinality(String) CODEC(ZSTD(1)),
    `productName` LowCardinality(String) CODEC(ZSTD(1)),
    `ruleId` String CODEC(ZSTD(1)),
    `ruleName` LowCardinality(String) CODEC(ZSTD(1)),
    `mitreTactics` Array(String) CODEC(ZSTD(3)),
    `mitreTechniques` Array(String) CODEC(ZSTD(3)),
    `principalUser` String CODEC(ZSTD(1)),
    `principalHost` String CODEC(ZSTD(1)),
    `principalIp` String CODEC(ZSTD(1)),
    `principalProcess` String CODEC(ZSTD(1)),
    `processName` String CODEC(ZSTD(1)),
    `processPath` String CODEC(ZSTD(1)),
    `processCommandLine` String CODEC(ZSTD(1)),
    `parentProcessName` String CODEC(ZSTD(1)),
    `parentProcessPath` String CODEC(ZSTD(1)),
    `parentProcessCommandLine` String CODEC(ZSTD(1)),
    `targetUser` String CODEC(ZSTD(1)),
    `targetHost` String CODEC(ZSTD(1)),
    `targetIp` String CODEC(ZSTD(1)),
    `targetPort` Int32,
    `targetResource` String CODEC(ZSTD(1)),
    `observables` Array(String) CODEC(ZSTD(3)),
    `traceId` String CODEC(ZSTD(1)),
    `spanId` String CODEC(ZSTD(1)),
    `sessionId` String CODEC(ZSTD(1)),
    `requestOutcome` LowCardinality(String) CODEC(ZSTD(1)),
    `attributes` Map(String, String) CODEC(ZSTD(3)),
    `attributeKeys` Array(String) DEFAULT mapKeys(attributes) CODEC(ZSTD(3)),
    `retentionDate` DateTime CODEC(DoubleDelta, ZSTD(1)),
    `_id` String CODEC(ZSTD(1)),
    `createdAt` DateTime CODEC(DoubleDelta, ZSTD(1))
)
ENGINE = Distributed('__OU_CLUSTER__', '__OU_DATABASE__', 'SecurityEventItemV1Local', cityHash64(projectId, primaryEntityId, time))

-- ou:statement SecurityEventLateArrivalV1
CREATE TABLE __OU_DATABASE__.SecurityEventLateArrivalV1
(
    `projectId` String,
    `day` DateTime,
    `primaryEntityId` String,
    `vendorName` LowCardinality(String),
    `productName` LowCardinality(String),
    `eventCountState` AggregateFunction(count),
    `happenedFromState` AggregateFunction(min, DateTime64(9)),
    `happenedToState` AggregateFunction(max, DateTime64(9)),
    `arrivedFromState` AggregateFunction(min, DateTime),
    `arrivedToState` AggregateFunction(max, DateTime)
)
ENGINE = Distributed('__OU_CLUSTER__', '__OU_DATABASE__', 'SecurityEventLateArrivalV1Local', cityHash64(projectId))

-- ou:statement SecurityUserVaultV1
CREATE TABLE __OU_DATABASE__.SecurityUserVaultV1
(
    `projectId` String,
    `token` String CODEC(ZSTD(1)),
    `userValue` String CODEC(ZSTD(1)),
    `firstSeenAt` SimpleAggregateFunction(min, DateTime),
    `lastSeenAt` SimpleAggregateFunction(max, DateTime)
)
ENGINE = Distributed('__OU_CLUSTER__', '__OU_DATABASE__', 'SecurityUserVaultV1Local', cityHash64(projectId))

-- ou:statement SloHistory
CREATE TABLE __OU_DATABASE__.SloHistory
(
    `projectId` String,
    `sloId` String,
    `metricName` LowCardinality(String),
    `bucketStart` DateTime CODEC(DoubleDelta, ZSTD(1)),
    `value` Float64 CODEC(Gorilla(8), ZSTD(1)),
    `version` UInt64 CODEC(DoubleDelta, ZSTD(1)),
    `_id` String CODEC(ZSTD(1)),
    `createdAt` DateTime CODEC(DoubleDelta, ZSTD(1))
)
ENGINE = Distributed('__OU_CLUSTER__', '__OU_DATABASE__', 'SloHistoryLocal', cityHash64(projectId, sloId))

-- ou:statement SpanCountBaseline
CREATE TABLE __OU_DATABASE__.SpanCountBaseline
(
    `projectId` String,
    `primaryEntityId` String,
    `statusCode` UInt8,
    `day` DateTime,
    `hourOfWeek` UInt8,
    `minuteOfHour` UInt8,
    `spanCountState` AggregateFunction(count)
)
ENGINE = Distributed('__OU_CLUSTER__', '__OU_DATABASE__', 'SpanCountBaselineLocal', cityHash64(projectId, primaryEntityId))

-- ou:statement SpanItemV3
CREATE TABLE __OU_DATABASE__.SpanItemV3
(
    `projectId` String,
    `primaryEntityId` String,
    `primaryEntityType` LowCardinality(Nullable(String)),
    `startTime` DateTime64(9) CODEC(DoubleDelta, ZSTD(1)),
    `endTime` DateTime64(9) CODEC(ZSTD(1)),
    `startTimeUnixNano` UInt64 CODEC(DoubleDelta, ZSTD(1)),
    `durationUnixNano` Int128 CODEC(ZSTD(1)),
    `endTimeUnixNano` UInt64 CODEC(ZSTD(1)),
    `traceId` String CODEC(ZSTD(1)),
    `spanId` String CODEC(ZSTD(1)),
    `sessionId` String CODEC(ZSTD(1)),
    `parentSpanId` Nullable(String) CODEC(ZSTD(1)),
    `traceState` Nullable(String),
    `attributes` Map(String, String) CODEC(ZSTD(3)),
    `attributeKeys` Array(String) DEFAULT mapKeys(attributes) CODEC(ZSTD(3)),
    `entityKeys` Array(String) CODEC(ZSTD(3)),
    `serviceEntityKey` String CODEC(ZSTD(1)),
    `hostEntityKey` String CODEC(ZSTD(1)),
    `k8sPodEntityKey` String CODEC(ZSTD(1)),
    `k8sNodeEntityKey` String CODEC(ZSTD(1)),
    `k8sClusterEntityKey` String CODEC(ZSTD(1)),
    `containerEntityKey` String CODEC(ZSTD(1)),
    `events` String CODEC(ZSTD(3)),
    `links` String CODEC(ZSTD(3)),
    `statusCode` Nullable(Int32),
    `statusMessage` Nullable(String) CODEC(ZSTD(1)),
    `name` Nullable(String) CODEC(ZSTD(3)),
    `kind` LowCardinality(Nullable(String)),
    `hasException` Bool,
    `isRootSpan` Bool,
    `isEntrySpan` Bool DEFAULT isRootSpan OR (ifNull(kind, '') IN ('SPAN_KIND_SERVER', 'SPAN_KIND_CONSUMER')),
    `isLlmSpan` Bool,
    `llmSystem` LowCardinality(Nullable(String)),
    `llmOperation` LowCardinality(Nullable(String)),
    `llmRequestModel` LowCardinality(Nullable(String)),
    `llmResponseModel` LowCardinality(Nullable(String)),
    `llmAgentName` Nullable(String) CODEC(ZSTD(1)),
    `llmToolName` Nullable(String) CODEC(ZSTD(1)),
    `llmInputTokens` Int32,
    `llmOutputTokens` Int32,
    `llmTotalTokens` Int32,
    `llmCost` Float64,
    `llmConversationId` String CODEC(ZSTD(1)),
    `llmUserId` LowCardinality(Nullable(String)),
    `llmUserEmail` LowCardinality(Nullable(String)),
    `llmTeam` LowCardinality(Nullable(String)),
    `llmCallKind` LowCardinality(String),
    `llmIssues` Array(String) CODEC(ZSTD(1)),
    `llmUserMessagePreview` String CODEC(ZSTD(3)),
    `retentionDate` DateTime CODEC(DoubleDelta, ZSTD(1)),
    `_id` String CODEC(ZSTD(1)),
    `createdAt` DateTime CODEC(DoubleDelta, ZSTD(1))
)
ENGINE = Distributed('__OU_CLUSTER__', '__OU_DATABASE__', 'SpanItemV3Local', cityHash64(traceId))

-- ou:statement ThreatIntelIndicatorItemV1
CREATE TABLE __OU_DATABASE__.ThreatIntelIndicatorItemV1
(
    `projectId` String,
    `feedId` String,
    `feedName` LowCardinality(String) CODEC(ZSTD(1)),
    `stixId` String CODEC(ZSTD(1)),
    `indicatorType` LowCardinality(String) CODEC(ZSTD(1)),
    `indicatorValue` String CODEC(ZSTD(1)),
    `indicatorName` String CODEC(ZSTD(1)),
    `confidence` Int32,
    `stixLabels` Array(String) CODEC(ZSTD(1)),
    `validFrom` DateTime64(9) CODEC(DoubleDelta, ZSTD(1)),
    `validUntil` DateTime64(9) CODEC(DoubleDelta, ZSTD(1)),
    `revoked` Bool,
    `version` UInt64 CODEC(DoubleDelta, ZSTD(1)),
    `retentionDate` DateTime CODEC(DoubleDelta, ZSTD(1)),
    `_id` String CODEC(ZSTD(1)),
    `createdAt` DateTime CODEC(DoubleDelta, ZSTD(1))
)
ENGINE = Distributed('__OU_CLUSTER__', '__OU_DATABASE__', 'ThreatIntelIndicatorItemV1Local', cityHash64(projectId, feedId, indicatorValue))

-- ou:statement LogCountBaseline_mv
CREATE MATERIALIZED VIEW __OU_DATABASE__.LogCountBaseline_mv TO __OU_DATABASE__.LogCountBaselineLocal
(
    `projectId` String,
    `primaryEntityId` String,
    `severityText` LowCardinality(String),
    `day` Date,
    `hourOfWeek` UInt8,
    `minuteOfHour` UInt8,
    `logCountState` AggregateFunction(count)
)
AS SELECT
    projectId,
    primaryEntityId,
    severityText,
    toDate(time) AS day,
    toUInt8(((toDayOfWeek(time, 1) - 1) * 24) + toHour(time)) AS hourOfWeek,
    toUInt8(toMinute(time)) AS minuteOfHour,
    countState() AS logCountState
FROM __OU_DATABASE__.LogItemV3Local
GROUP BY
    projectId,
    primaryEntityId,
    severityText,
    day,
    hourOfWeek,
    minuteOfHour

-- ou:statement MetricBaselineHourly_mv
CREATE MATERIALIZED VIEW __OU_DATABASE__.MetricBaselineHourly_mv TO __OU_DATABASE__.MetricBaselineHourlyLocal
(
    `projectId` String,
    `name` String,
    `primaryEntityId` String,
    `day` Date,
    `hourOfWeek` UInt8,
    `sampleCountState` AggregateFunction(count, Float64),
    `meanState` AggregateFunction(avg, Float64),
    `stddevState` AggregateFunction(stddevPop, Float64),
    `medianState` AggregateFunction(quantileBFloat16(0.5), Float64),
    `p95State` AggregateFunction(quantileBFloat16(0.95), Float64),
    `minObsState` AggregateFunction(min, Float64),
    `maxObsState` AggregateFunction(max, Float64)
)
AS SELECT
    projectId,
    name,
    primaryEntityId,
    toDate(time) AS day,
    toUInt8(((toDayOfWeek(time, 1) - 1) * 24) + toHour(time)) AS hourOfWeek,
    countState(toFloat64(coalesce(value, sum, 0))) AS sampleCountState,
    avgState(toFloat64(coalesce(value, sum, 0))) AS meanState,
    stddevPopState(toFloat64(coalesce(value, sum, 0))) AS stddevState,
    quantileBFloat16State(0.5)(toFloat64(coalesce(value, sum, 0))) AS medianState,
    quantileBFloat16State(0.95)(toFloat64(coalesce(value, sum, 0))) AS p95State,
    minState(toFloat64(coalesce(value, sum, 0))) AS minObsState,
    maxState(toFloat64(coalesce(value, sum, 0))) AS maxObsState
FROM __OU_DATABASE__.MetricItemV3Local
WHERE (isNotNull(value) OR isNotNull(count))
GROUP BY
    projectId,
    name,
    primaryEntityId,
    day,
    hourOfWeek

-- ou:statement MetricItemAggMV1mByContainer_mv
CREATE MATERIALIZED VIEW __OU_DATABASE__.MetricItemAggMV1mByContainer_mv TO __OU_DATABASE__.MetricItemAggMV1mByContainerLocal
(
    `projectId` String,
    `name` String,
    `containerEntityKey` String,
    `bucketTime` DateTime,
    `valueSumState` AggregateFunction(sum, Float64),
    `valueCountState` AggregateFunction(count, Float64),
    `valueMinState` AggregateFunction(min, Float64),
    `valueMaxState` AggregateFunction(max, Float64),
    `retentionDate` SimpleAggregateFunction(max, DateTime)
)
AS SELECT
    projectId,
    name,
    containerEntityKey,
    toStartOfMinute(time) AS bucketTime,
    sumState(toFloat64(coalesce(value, sum, 0))) AS valueSumState,
    countState(toFloat64(coalesce(value, sum, 0))) AS valueCountState,
    minState(toFloat64(coalesce(value, sum, 0))) AS valueMinState,
    maxState(toFloat64(coalesce(value, sum, 0))) AS valueMaxState,
    maxSimpleState(retentionDate) AS retentionDate
FROM __OU_DATABASE__.MetricItemV3Local
WHERE (containerEntityKey != '') AND (isNotNull(value) OR isNotNull(count))
GROUP BY
    projectId,
    name,
    containerEntityKey,
    bucketTime

-- ou:statement MetricItemAggMV1mByHostV2_mv
CREATE MATERIALIZED VIEW __OU_DATABASE__.MetricItemAggMV1mByHostV2_mv TO __OU_DATABASE__.MetricItemAggMV1mByHostV2Local
(
    `projectId` String,
    `name` String,
    `hostEntityKey` String,
    `bucketTime` DateTime,
    `valueSumState` AggregateFunction(sum, Float64),
    `valueCountState` AggregateFunction(count, Float64),
    `valueMinState` AggregateFunction(min, Float64),
    `valueMaxState` AggregateFunction(max, Float64),
    `retentionDate` SimpleAggregateFunction(max, DateTime)
)
AS SELECT
    projectId,
    name,
    hostEntityKey,
    toStartOfMinute(time) AS bucketTime,
    sumState(toFloat64(coalesce(value, sum, 0))) AS valueSumState,
    countState(toFloat64(coalesce(value, sum, 0))) AS valueCountState,
    minState(toFloat64(coalesce(value, sum, 0))) AS valueMinState,
    maxState(toFloat64(coalesce(value, sum, 0))) AS valueMaxState,
    maxSimpleState(retentionDate) AS retentionDate
FROM __OU_DATABASE__.MetricItemV3Local
WHERE (hostEntityKey != '') AND (isNotNull(value) OR isNotNull(count))
GROUP BY
    projectId,
    name,
    hostEntityKey,
    bucketTime

-- ou:statement MetricItemAggMV1mByK8sCluster_mv
CREATE MATERIALIZED VIEW __OU_DATABASE__.MetricItemAggMV1mByK8sCluster_mv TO __OU_DATABASE__.MetricItemAggMV1mByK8sClusterLocal
(
    `projectId` String,
    `name` String,
    `k8sClusterEntityKey` String,
    `bucketTime` DateTime,
    `valueSumState` AggregateFunction(sum, Float64),
    `valueCountState` AggregateFunction(count, Float64),
    `valueMinState` AggregateFunction(min, Float64),
    `valueMaxState` AggregateFunction(max, Float64),
    `retentionDate` SimpleAggregateFunction(max, DateTime)
)
AS SELECT
    projectId,
    name,
    k8sClusterEntityKey,
    toStartOfMinute(time) AS bucketTime,
    sumState(toFloat64(coalesce(value, sum, 0))) AS valueSumState,
    countState(toFloat64(coalesce(value, sum, 0))) AS valueCountState,
    minState(toFloat64(coalesce(value, sum, 0))) AS valueMinState,
    maxState(toFloat64(coalesce(value, sum, 0))) AS valueMaxState,
    maxSimpleState(retentionDate) AS retentionDate
FROM __OU_DATABASE__.MetricItemV3Local
WHERE (k8sClusterEntityKey != '') AND (isNotNull(value) OR isNotNull(count))
GROUP BY
    projectId,
    name,
    k8sClusterEntityKey,
    bucketTime

-- ou:statement MetricItemAggMV1mByService_mv
CREATE MATERIALIZED VIEW __OU_DATABASE__.MetricItemAggMV1mByService_mv TO __OU_DATABASE__.MetricItemAggMV1mByServiceLocal
(
    `projectId` String,
    `name` String,
    `serviceEntityKey` String,
    `bucketTime` DateTime,
    `valueSumState` AggregateFunction(sum, Float64),
    `valueCountState` AggregateFunction(count, Float64),
    `valueMinState` AggregateFunction(min, Float64),
    `valueMaxState` AggregateFunction(max, Float64),
    `retentionDate` SimpleAggregateFunction(max, DateTime)
)
AS SELECT
    projectId,
    name,
    serviceEntityKey,
    toStartOfMinute(time) AS bucketTime,
    sumState(toFloat64(coalesce(value, sum, 0))) AS valueSumState,
    countState(toFloat64(coalesce(value, sum, 0))) AS valueCountState,
    minState(toFloat64(coalesce(value, sum, 0))) AS valueMinState,
    maxState(toFloat64(coalesce(value, sum, 0))) AS valueMaxState,
    maxSimpleState(retentionDate) AS retentionDate
FROM __OU_DATABASE__.MetricItemV3Local
WHERE (serviceEntityKey != '') AND (isNotNull(value) OR isNotNull(count))
GROUP BY
    projectId,
    name,
    serviceEntityKey,
    bucketTime

-- ou:statement MetricItemAggMV1m_mv
CREATE MATERIALIZED VIEW __OU_DATABASE__.MetricItemAggMV1m_mv TO __OU_DATABASE__.MetricItemAggMV1mLocal
(
    `projectId` String,
    `name` String,
    `primaryEntityId` String,
    `bucketTime` DateTime,
    `valueSumState` AggregateFunction(sum, Float64),
    `valueCountState` AggregateFunction(count, Float64),
    `valueMinState` AggregateFunction(min, Float64),
    `valueMaxState` AggregateFunction(max, Float64),
    `retentionDate` SimpleAggregateFunction(max, DateTime)
)
AS SELECT
    projectId,
    name,
    primaryEntityId,
    toStartOfMinute(time) AS bucketTime,
    sumState(toFloat64(coalesce(value, sum, 0))) AS valueSumState,
    countState(toFloat64(coalesce(value, sum, 0))) AS valueCountState,
    minState(toFloat64(coalesce(value, sum, 0))) AS valueMinState,
    maxState(toFloat64(coalesce(value, sum, 0))) AS valueMaxState,
    maxSimpleState(retentionDate) AS retentionDate
FROM __OU_DATABASE__.MetricItemV3Local
WHERE (isNotNull(value) OR isNotNull(count))
GROUP BY
    projectId,
    name,
    primaryEntityId,
    bucketTime

-- ou:statement RumProductAnalyticsSessionV1_mv
CREATE MATERIALIZED VIEW __OU_DATABASE__.RumProductAnalyticsSessionV1_mv TO __OU_DATABASE__.RumProductAnalyticsSessionV1Local
(
    `projectId` String,
    `rumApplicationId` String,
    `startTime` DateTime64(9),
    `sessionId` String,
    `endTime` SimpleAggregateFunction(max, DateTime64(9)),
    `durationMs` SimpleAggregateFunction(max, Int64),
    `pageCount` SimpleAggregateFunction(max, Int32),
    `errorCount` SimpleAggregateFunction(max, Int32),
    `frustrationCount` SimpleAggregateFunction(max, Int32),
    `identifiedUserKey` SimpleAggregateFunction(max, String),
    `visitorId` SimpleAggregateFunction(max, String),
    `deviceType` SimpleAggregateFunction(max, String),
    `browserName` SimpleAggregateFunction(max, String),
    `osName` SimpleAggregateFunction(max, String),
    `countryCode` SimpleAggregateFunction(max, String),
    `appVersion` SimpleAggregateFunction(max, String),
    `entryPage` SimpleAggregateFunction(max, String),
    `pages` SimpleAggregateFunction(groupUniqArrayArray, Array(String)),
    `isFinalized` SimpleAggregateFunction(max, Bool),
    `replayRetentionDate` SimpleAggregateFunction(max, DateTime)
)
AS SELECT
    projectId,
    rumApplicationId,
    startTime,
    sessionId,
    maxSimpleState(endTime) AS endTime,
    maxSimpleState(toInt64(durationMs)) AS durationMs,
    maxSimpleState(pageCount) AS pageCount,
    maxSimpleState(errorCount) AS errorCount,
    maxSimpleState(toInt32((((rageClickCount + deadClickCount) + errorClickCount) + refreshRageCount) + customSignalFrustrationCount)) AS frustrationCount,
    maxSimpleState(identifiedUserKey) AS identifiedUserKey,
    maxSimpleState(visitorId) AS visitorId,
    maxSimpleState(multiIf((deviceType IN ('ios', 'android')), if(least(viewportWidth, viewportHeight) >= 600, 'tablet', 'mobile'), (deviceType IN ('desktop', 'mobile', 'tablet')), toString(deviceType), '')) AS deviceType,
    maxSimpleState(if((recorderKind = 'rn-view-tree') OR (browserName = 'Unknown'), '', toString(browserName))) AS browserName,
    maxSimpleState(multiIf(osName = 'Unknown', '', recorderKind = 'rn-view-tree', splitByChar(' ', toString(osName))[1], toString(osName))) AS osName,
    maxSimpleState(toString(countryCode)) AS countryCode,
    maxSimpleState(multiIf(appVersion != '', toString(appVersion), (recorderKind = 'rn-view-tree') AND (browserVersion != 'unknown'), toString(browserVersion), '')) AS appVersion,
    maxSimpleState(if((splitByChar('?', multiIf(startsWith(fragment(entryUrl), '/'), fragment(entryUrl), startsWith(fragment(entryUrl), '!/'), substring(fragment(entryUrl), 2), ''))[1]) = '', path(entryUrl), concat(if(endsWith(path(entryUrl), '/'), substring(path(entryUrl), 1, length(path(entryUrl)) - 1), path(entryUrl)), splitByChar('?', multiIf(startsWith(fragment(entryUrl), '/'), fragment(entryUrl), startsWith(fragment(entryUrl), '!/'), substring(fragment(entryUrl), 2), ''))[1]))) AS entryPage,
    groupUniqArrayArraySimpleState(routes) AS pages,
    maxSimpleState(isFinalized) AS isFinalized,
    maxSimpleState(retentionDate) AS replayRetentionDate
FROM __OU_DATABASE__.RumSessionV1Local
GROUP BY
    projectId,
    rumApplicationId,
    startTime,
    sessionId

-- ou:statement RumProductAnalyticsUserV1_mv
CREATE MATERIALIZED VIEW __OU_DATABASE__.RumProductAnalyticsUserV1_mv TO __OU_DATABASE__.RumProductAnalyticsUserV1Local
(
    `projectId` String,
    `rumApplicationId` String,
    `personKey` String,
    `month` Date,
    `firstSeen` SimpleAggregateFunction(min, DateTime64(9)),
    `lastSeen` SimpleAggregateFunction(max, DateTime64(9)),
    `sessions` AggregateFunction(uniq, String),
    `deviceType` AggregateFunction(argMax, String, DateTime64(9)),
    `countryCode` AggregateFunction(argMax, String, DateTime64(9))
)
AS SELECT
    projectId,
    rumApplicationId,
    if(identifiedUserKey != '', concat('u:', identifiedUserKey), concat('v:', visitorId)) AS personKey,
    toStartOfMonth(startTime) AS month,
    minSimpleState(startTime) AS firstSeen,
    maxSimpleState(startTime) AS lastSeen,
    uniqState(sessionId) AS sessions,
    argMaxStateIf(multiIf((deviceType IN ('ios', 'android')), if(least(viewportWidth, viewportHeight) >= 600, 'tablet', 'mobile'), (deviceType IN ('desktop', 'mobile', 'tablet')), toString(deviceType), ''), startTime, deviceType != '') AS deviceType,
    argMaxStateIf(toString(countryCode), startTime, countryCode != '') AS countryCode
FROM __OU_DATABASE__.RumSessionV1Local
WHERE (isFinalized = 1) AND (isPinnedCopy = 0) AND ((identifiedUserKey != '') OR (visitorId != ''))
GROUP BY
    projectId,
    rumApplicationId,
    personKey,
    month

-- ou:statement SecurityEventLateArrivalV1_mv
CREATE MATERIALIZED VIEW __OU_DATABASE__.SecurityEventLateArrivalV1_mv TO __OU_DATABASE__.SecurityEventLateArrivalV1Local
(
    `projectId` String,
    `day` Date,
    `primaryEntityId` String,
    `vendorName` LowCardinality(String),
    `productName` LowCardinality(String),
    `eventCountState` AggregateFunction(count),
    `happenedFromState` AggregateFunction(min, DateTime64(9)),
    `happenedToState` AggregateFunction(max, DateTime64(9)),
    `arrivedFromState` AggregateFunction(min, DateTime),
    `arrivedToState` AggregateFunction(max, DateTime)
)
AS SELECT
    projectId,
    toDate(createdAt) AS day,
    primaryEntityId,
    vendorName,
    productName,
    countState() AS eventCountState,
    minState(time) AS happenedFromState,
    maxState(time) AS happenedToState,
    minState(createdAt) AS arrivedFromState,
    maxState(createdAt) AS arrivedToState
FROM __OU_DATABASE__.SecurityEventItemV1Local
WHERE time < (createdAt - toIntervalSecond(86400))
GROUP BY
    projectId,
    day,
    primaryEntityId,
    vendorName,
    productName

-- ou:statement SpanCountBaseline_mv
CREATE MATERIALIZED VIEW __OU_DATABASE__.SpanCountBaseline_mv TO __OU_DATABASE__.SpanCountBaselineLocal
(
    `projectId` String,
    `primaryEntityId` String,
    `statusCode` UInt8,
    `day` Date,
    `hourOfWeek` UInt8,
    `minuteOfHour` UInt8,
    `spanCountState` AggregateFunction(count)
)
AS SELECT
    projectId,
    primaryEntityId,
    toUInt8(coalesce(statusCode, 0)) AS statusCode,
    toDate(startTime) AS day,
    toUInt8(((toDayOfWeek(startTime, 1) - 1) * 24) + toHour(startTime)) AS hourOfWeek,
    toUInt8(toMinute(startTime)) AS minuteOfHour,
    countState() AS spanCountState
FROM __OU_DATABASE__.SpanItemV3Local
GROUP BY
    projectId,
    primaryEntityId,
    statusCode,
    day,
    hourOfWeek,
    minuteOfHour
