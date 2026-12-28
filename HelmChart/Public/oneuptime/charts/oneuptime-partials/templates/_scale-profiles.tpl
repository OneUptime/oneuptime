{{/*
=============================================================================
The scale profiles: what `scale: small`, `medium`, `large` and `petabyte`
size, one define each. This is the one place a profile is defined. The chart
reads it through oneuptime.scale.config (templates/_helpers.tpl), and scripts
that size an install read this file itself, with
Scripts/Install/HelmScaleProfiles.js, rather than keep numbers of their own.

So each define holds YAML and nothing else: no template action, and each
comment on a line of its own. Tests/Ops/HelmScaleProfiles.test.js holds the
file to that, and the chart's render to what the script reads.

Each profile's keys:
  workerEnabled, criticalWorkerEnabled, telemetryWriterEnabled, ingestEnabled,
  pgbouncerEnabled   the tiers it runs in pods of their own, when their own
                     enabled value is not set
  pdbEnabled         PodDisruptionBudgets, when podDisruptionBudget.enabled
                     is not set
  autoscalingEnabled, autoscaling
                     HorizontalPodAutoscalers and their least and most pods,
                     when the autoscaling values are the chart's own
  replicas, resources
                     each service's pods and what each requests and is
                     limited to, when its own values are the chart's own
  persistence        the size of a new volume of each built-in database
  operators          the operator-managed databases' instances, replicas and
                     shards
  databaseMaxOpenConnections, postgresMaxConnections, pgbouncer,
  clickhouse, valkeyIoThreads
                     the pools, connection limits, mark caches and I/O
                     threads they take
Anything set in the values wins over the profile's.
=============================================================================
*/}}

{{- define "oneuptime.scale.profile.small" -}}
workerEnabled: true
# The critical workers (#12914) take paging and the probes' results off the
# workers, so a telemetry flood cannot slow them: two more pods. Here the one
# worker does not autoscale, and they would cost more than they save; medium
# and up run them. criticalWorker.enabled: true turns them on here too.
criticalWorkerEnabled: false
# The telemetry writer keeps ClickHouse's inserts at a fixed count however
# far the workers scale. Here one worker, which does not autoscale, already
# makes at most telemetryFanInMaxConcurrentInserts (4) at once, so the tier
# would bound nothing: it would cost a pod (512Mi requested, up to 1536Mi)
# and a JSON, gzip and HTTP round trip for every batch. medium and up, where
# the workers autoscale, turn it on. telemetryWriter.enabled: true turns it
# on here too, at the replicas and resources below (#12141).
telemetryWriterEnabled: false
ingestEnabled: false
pgbouncerEnabled: false
pdbEnabled: false
autoscalingEnabled: false
databaseMaxOpenConnections: 25
postgresMaxConnections: 500
valkeyIoThreads: 0
# Sizes for the operator-managed databases, used when they are on and their
# own setting is left at its stock 1 (oneuptime.cnpg.instances,
# oneuptime.altinity.replicas, oneuptime.altinity.shards); shards only for a
# new ClickHouseInstallation.
operators:
  cnpgInstances: 1
  altinityReplicas: 1
  altinityShards: 1
autoscaling:
  minReplicas: 1
  maxReplicas: 10
pgbouncer:
  defaultPoolSize: 200
  maxDbConnections: 225
clickhouse:
  markCacheSize: "536870912"
  indexMarkCacheSize: "268435456"
replicas:
  nginx: 1
  app: 1
  worker: 1
  criticalWorker: 1
  telemetryWriter: 1
  ingest: 1
  home: 1
  probe: 1
  globalRunner: 1
  pgbouncer: 1
persistence:
  postgresql: 25Gi
  clickhouse: 50Gi
  valkey: 8Gi
resources:
  nginx:
    requests:
      cpu: 100m
      memory: 128Mi
    limits:
      cpu: 500m
      memory: 512Mi
  app:
    requests:
      cpu: 500m
      memory: 1Gi
    limits:
      cpu: "2"
      memory: 2Gi
  worker:
    requests:
      cpu: 250m
      memory: 512Mi
    limits:
      cpu: "1"
      memory: 1536Mi
  # One Node.js process uses at most one CPU, and these take no bulk
  # telemetry: less than the workers' from large up.
  criticalWorker:
    requests:
      cpu: 250m
      memory: 512Mi
    limits:
      cpu: "1"
      memory: 1536Mi
  telemetryWriter:
    requests:
      cpu: 250m
      memory: 512Mi
    limits:
      cpu: "1"
      memory: 1536Mi
  ingest:
    requests:
      cpu: 250m
      memory: 512Mi
    limits:
      cpu: "1"
      memory: 1Gi
  home:
    requests:
      cpu: 100m
      memory: 128Mi
    limits:
      cpu: 500m
      memory: 512Mi
  probe:
    requests:
      cpu: 100m
      memory: 256Mi
    limits:
      cpu: 500m
      memory: 2Gi
  # The browsers of a probe's synthetic checks, in a container beside it. It
  # fits the checks that run at once to its memory limit (#12132): in 2Gi,
  # one at a time of up to 1.5 GiB. A browser usually takes 600 to 900 MiB,
  # so 1Gi could not hold one. A CPU for each check at once.
  browserRunner:
    requests:
      cpu: 100m
      memory: 256Mi
    limits:
      cpu: "1"
      memory: 2Gi
  globalRunner:
    requests:
      cpu: 100m
      memory: 256Mi
    limits:
      cpu: 500m
      memory: 512Mi
  migrate:
    requests:
      cpu: 250m
      memory: 512Mi
    limits:
      cpu: "1"
      memory: 1536Mi
  pgbouncer:
    requests:
      cpu: 100m
      memory: 128Mi
    limits:
      cpu: 500m
      memory: 256Mi
  postgresql:
    requests:
      cpu: 250m
      memory: 512Mi
    limits:
      cpu: "1"
      memory: 2Gi
  clickhouse:
    requests:
      cpu: 500m
      memory: 1Gi
    limits:
      cpu: "2"
      memory: 4Gi
  valkey:
    requests:
      cpu: 100m
      memory: 256Mi
    limits:
      memory: 1Gi
{{- end -}}

{{- define "oneuptime.scale.profile.medium" -}}
workerEnabled: true
criticalWorkerEnabled: true
telemetryWriterEnabled: true
ingestEnabled: false
pgbouncerEnabled: true
pdbEnabled: true
autoscalingEnabled: true
databaseMaxOpenConnections: 25
postgresMaxConnections: 500
valkeyIoThreads: 2
# Sizes for the operator-managed databases, used when they are on and their
# own setting is left at its stock 1 (oneuptime.cnpg.instances,
# oneuptime.altinity.replicas, oneuptime.altinity.shards); shards only for a
# new ClickHouseInstallation.
operators:
  cnpgInstances: 3
  altinityReplicas: 2
  altinityShards: 1
autoscaling:
  minReplicas: 2
  maxReplicas: 20
pgbouncer:
  defaultPoolSize: 180
  maxDbConnections: 200
clickhouse:
  markCacheSize: "2147483648"
  indexMarkCacheSize: "536870912"
replicas:
  nginx: 2
  app: 2
  worker: 2
  criticalWorker: 2
  telemetryWriter: 2
  ingest: 2
  home: 2
  probe: 2
  globalRunner: 2
  pgbouncer: 2
persistence:
  postgresql: 100Gi
  clickhouse: 200Gi
  valkey: 20Gi
resources:
  nginx:
    requests:
      cpu: 250m
      memory: 256Mi
    limits:
      cpu: "1"
      memory: 1Gi
  app:
    requests:
      cpu: "1"
      memory: 2Gi
    limits:
      cpu: "4"
      memory: 4Gi
  worker:
    requests:
      cpu: 500m
      memory: 1Gi
    limits:
      cpu: "2"
      memory: 3Gi
  # One Node.js process uses at most one CPU, and these take no bulk
  # telemetry: less than the workers' from large up.
  criticalWorker:
    requests:
      cpu: 500m
      memory: 1Gi
    limits:
      cpu: "2"
      memory: 3Gi
  telemetryWriter:
    requests:
      cpu: 500m
      memory: 1Gi
    limits:
      cpu: "2"
      memory: 3Gi
  ingest:
    requests:
      cpu: 500m
      memory: 1Gi
    limits:
      cpu: "2"
      memory: 2Gi
  home:
    requests:
      cpu: 100m
      memory: 256Mi
    limits:
      cpu: 500m
      memory: 512Mi
  probe:
    requests:
      cpu: 100m
      memory: 256Mi
    limits:
      cpu: "1"
      memory: 4Gi
  # Two synthetic checks at a time of up to 1.5 GiB each, which it fits to
  # its memory limit (#12132); 2Gi held one.
  browserRunner:
    requests:
      cpu: 150m
      memory: 256Mi
    limits:
      cpu: "2"
      memory: 4Gi
  globalRunner:
    requests:
      cpu: 250m
      memory: 512Mi
    limits:
      cpu: "1"
      memory: 1Gi
  migrate:
    requests:
      cpu: 500m
      memory: 1Gi
    limits:
      cpu: "2"
      memory: 2Gi
  pgbouncer:
    requests:
      cpu: 100m
      memory: 128Mi
    limits:
      cpu: 500m
      memory: 256Mi
  postgresql:
    requests:
      cpu: "1"
      memory: 2Gi
    limits:
      cpu: "4"
      memory: 8Gi
  clickhouse:
    requests:
      cpu: "2"
      memory: 4Gi
    limits:
      cpu: "4"
      memory: 16Gi
  valkey:
    requests:
      cpu: 250m
      memory: 1Gi
    limits:
      memory: 4Gi
{{- end -}}

{{- define "oneuptime.scale.profile.large" -}}
workerEnabled: true
criticalWorkerEnabled: true
telemetryWriterEnabled: true
ingestEnabled: true
pgbouncerEnabled: true
pdbEnabled: true
autoscalingEnabled: true
databaseMaxOpenConnections: 20
postgresMaxConnections: 1000
valkeyIoThreads: 4
# Sizes for the operator-managed databases, used when they are on and their
# own setting is left at its stock 1 (oneuptime.cnpg.instances,
# oneuptime.altinity.replicas, oneuptime.altinity.shards); shards only for a
# new ClickHouseInstallation.
operators:
  cnpgInstances: 3
  altinityReplicas: 2
  altinityShards: 2
autoscaling:
  minReplicas: 3
  maxReplicas: 50
pgbouncer:
  defaultPoolSize: 250
  maxDbConnections: 280
clickhouse:
  markCacheSize: "5368709120"
  indexMarkCacheSize: "1073741824"
replicas:
  nginx: 3
  app: 3
  worker: 4
  criticalWorker: 3
  telemetryWriter: 4
  ingest: 3
  home: 2
  probe: 3
  globalRunner: 2
  pgbouncer: 3
persistence:
  postgresql: 500Gi
  clickhouse: 1Ti
  valkey: 50Gi
resources:
  nginx:
    requests:
      cpu: 500m
      memory: 512Mi
    limits:
      cpu: "2"
      memory: 2Gi
  app:
    requests:
      cpu: "2"
      memory: 6Gi
    limits:
      cpu: "6"
      memory: 8Gi
  worker:
    requests:
      cpu: "2"
      memory: 6Gi
    limits:
      cpu: "4"
      memory: 8Gi
  # One Node.js process uses at most one CPU, and these take no bulk
  # telemetry: less than the workers' from large up.
  criticalWorker:
    requests:
      cpu: "1"
      memory: 2Gi
    limits:
      cpu: "2"
      memory: 4Gi
  telemetryWriter:
    requests:
      cpu: "2"
      memory: 6Gi
    limits:
      cpu: "4"
      memory: 8Gi
  ingest:
    requests:
      cpu: "2"
      memory: 3Gi
    limits:
      cpu: "4"
      memory: 4Gi
  home:
    requests:
      cpu: 250m
      memory: 512Mi
    limits:
      cpu: "1"
      memory: 1Gi
  probe:
    requests:
      cpu: 250m
      memory: 512Mi
    limits:
      cpu: "4"
      memory: 4Gi
  # Four synthetic checks at a time of up to 1.5 GiB each, the most it runs
  # (#12132).
  browserRunner:
    requests:
      cpu: 750m
      memory: 3584Mi
    limits:
      cpu: "4"
      memory: 8Gi
  globalRunner:
    requests:
      cpu: 500m
      memory: 1Gi
    limits:
      cpu: "2"
      memory: 2Gi
  migrate:
    requests:
      cpu: "1"
      memory: 2Gi
    limits:
      cpu: "4"
      memory: 4Gi
  pgbouncer:
    requests:
      cpu: 250m
      memory: 256Mi
    limits:
      cpu: "1"
      memory: 512Mi
  postgresql:
    requests:
      cpu: "4"
      memory: 8Gi
    limits:
      cpu: "8"
      memory: 32Gi
  clickhouse:
    requests:
      cpu: "4"
      memory: 16Gi
    limits:
      cpu: "8"
      memory: 32Gi
  valkey:
    requests:
      cpu: "1"
      memory: 16Gi
    limits:
      memory: 16Gi
{{- end -}}

{{- define "oneuptime.scale.profile.petabyte" -}}
workerEnabled: true
criticalWorkerEnabled: true
telemetryWriterEnabled: true
ingestEnabled: true
pgbouncerEnabled: true
pdbEnabled: true
autoscalingEnabled: true
databaseMaxOpenConnections: 15
postgresMaxConnections: 1500
valkeyIoThreads: 4
# Sizes for the operator-managed databases, used when they are on and their
# own setting is left at its stock 1 (oneuptime.cnpg.instances,
# oneuptime.altinity.replicas, oneuptime.altinity.shards); shards only for a
# new ClickHouseInstallation.
operators:
  cnpgInstances: 3
  altinityReplicas: 2
  altinityShards: 4
autoscaling:
  minReplicas: 4
  maxReplicas: 100
pgbouncer:
  defaultPoolSize: 280
  maxDbConnections: 320
clickhouse:
  markCacheSize: "10737418240"
  indexMarkCacheSize: "2147483648"
replicas:
  nginx: 4
  app: 4
  worker: 8
  criticalWorker: 4
  telemetryWriter: 8
  ingest: 6
  home: 3
  probe: 4
  globalRunner: 3
  pgbouncer: 4
persistence:
  postgresql: 2Ti
  clickhouse: 4Ti
  valkey: 100Gi
resources:
  nginx:
    requests:
      cpu: "1"
      memory: 1Gi
    limits:
      cpu: "4"
      memory: 4Gi
  app:
    requests:
      cpu: "4"
      memory: 12Gi
    limits:
      cpu: "8"
      memory: 16Gi
  worker:
    requests:
      cpu: "4"
      memory: 12Gi
    limits:
      cpu: "8"
      memory: 16Gi
  # One Node.js process uses at most one CPU, and these take no bulk
  # telemetry: less than the workers' from large up.
  criticalWorker:
    requests:
      cpu: "1"
      memory: 4Gi
    limits:
      cpu: "2"
      memory: 8Gi
  telemetryWriter:
    requests:
      cpu: "4"
      memory: 12Gi
    limits:
      cpu: "8"
      memory: 16Gi
  ingest:
    requests:
      cpu: "4"
      memory: 6Gi
    limits:
      cpu: "8"
      memory: 8Gi
  home:
    requests:
      cpu: 500m
      memory: 512Mi
    limits:
      cpu: "2"
      memory: 2Gi
  probe:
    requests:
      cpu: 500m
      memory: 1Gi
    limits:
      cpu: "4"
      memory: 4Gi
  # Four synthetic checks at a time of up to 1.5 GiB each, the most it runs
  # (#12132).
  browserRunner:
    requests:
      cpu: 1500m
      memory: 5Gi
    limits:
      cpu: "4"
      memory: 8Gi
  globalRunner:
    requests:
      cpu: "1"
      memory: 2Gi
    limits:
      cpu: "4"
      memory: 4Gi
  migrate:
    requests:
      cpu: "2"
      memory: 4Gi
    limits:
      cpu: "4"
      memory: 8Gi
  pgbouncer:
    requests:
      cpu: 500m
      memory: 512Mi
    limits:
      cpu: "2"
      memory: 1Gi
  postgresql:
    requests:
      cpu: "8"
      memory: 16Gi
    limits:
      cpu: "16"
      memory: 64Gi
  clickhouse:
    requests:
      cpu: "8"
      memory: 32Gi
    limits:
      cpu: "16"
      memory: 64Gi
  valkey:
    requests:
      cpu: "2"
      memory: 32Gi
    limits:
      memory: 32Gi
{{- end -}}

{{- define "oneuptime.scale.autoThresholds" -}}
# What scale: auto needs of the cluster to choose each profile above small:
# the CPU and memory that the nodes OneUptime can run on have to allocate,
# added up (templates/_scale.tpl). Below every one, small. Nodes of 16 vCPUs
# and 32 GiB between them have about this to allocate, after what Kubernetes
# keeps for itself. medium's pods request about 10 CPUs and 20 GiB at their
# fewest, which leaves its autoscalers room to add pods.
medium:
  cpu: "15"
  memory: 28Gi
{{- end -}}

{{- define "oneuptime.scale.telemetryStorage" -}}
# How much ClickHouse disk a day of telemetry takes. The install notes and
# both sizing pages (docs/sizing.md, and installation/sizing in the product's
# docs) work a volume out as
#   GB a day before compression / compression x (days kept + 1) x headroom
# Logs compress about 5:1 and metrics about 2:1; 3 is a mix of the two.
compression: 3
# The days a project keeps telemetry unless told otherwise
# (HARDCODED_DEFAULT_TELEMETRY_RETENTION_IN_DAYS). A day more than that is on
# disk before each midnight's deletion: the + 1 above.
retentionDays: 15
# Room for merges, ClickHouse's own tables, and growth.
headroom: 1.3
{{- end -}}
