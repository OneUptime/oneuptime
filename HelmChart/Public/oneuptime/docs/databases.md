# Databases

OneUptime uses three databases:

- **PostgreSQL** — application data, users, and configuration.
- **Valkey** — caching, queues and session management. The BSD-licensed fork of Redis 7.2; any Redis-protocol server can stand in for it.
- **ClickHouse** — analytics, logs, and time-series data.

Each one ships **built-in** (a single, standalone instance — great for getting
started) and can instead point at an **external** database you manage. For
production high availability, PostgreSQL and ClickHouse can run under a
**bundled operator**, which `highAvailability: true` turns on for a new install
([High availability](#high-availability)).

> **Migrating an existing install** from a standalone database to its operator?
> The chart moves it in two upgrades, with `migrateFrom: standalone`:
> [PostgreSQL: Standalone → CloudNativePG](../../../Docs/MigratePostgresStandaloneToOperator.md) ·
> [ClickHouse: Standalone → Altinity](../../../Docs/MigrateClickhouseStandaloneToOperator.md).

---

## High availability

One setting runs PostgreSQL and ClickHouse highly available on a new install:

```yaml
highAvailability: true
```

It installs both bundled operators and runs:

- **PostgreSQL** on CloudNativePG: a primary and two hot standbys, with
  automatic failover
  ([Operator-managed PostgreSQL](#operator-managed-high-availability));
- **ClickHouse** on the Altinity operator: two replicas per shard and a
  three-node ClickHouse Keeper
  ([Operator-managed ClickHouse](#operator-managed-high-availability-1));
- **the queue Valkey**, so a restart of the cache Valkey drops no queued job
  ([A separate queue Valkey](#a-separate-queue-valkey)).

PostgreSQL, ClickHouse and the Keeper each get a PodDisruptionBudget, so a
node drain takes down one copy at a time. Instances and replicas you set
yourself win
(`postgresOperator.cnpg.instances`,
`clickhouseOperator.altinity.cluster.replicasCount`), and so does a larger
number from a `scale` profile. Pair it with a profile from `medium` up, which
runs the stateless services with two or more replicas too
([Sizing](sizing.md)).

**What stays a single pod.** The cache Valkey: the chart does not replicate
it, and OneUptime waits for it while it restarts. For a cache that fails over,
point OneUptime at a replicated Valkey of your own with Sentinel
(`valkey.enabled: false` and `externalValkey.sentinel`, see
[External](#external-1)).

**It moves no data.** On an install whose data is in the built-in PostgreSQL
and ClickHouse, `highAvailability: true` switches nothing: the databases stay
where they are, and the install notes print the upgrade that starts moving
each one (`migrateFrom: standalone`, linked above). Its queues stay in the
cache Valkey until you set `valkey.queue.enabled: true`, which is safe on a
running install. A new install whose name finds the volume of an earlier one
keeps that database on its built-in StatefulSet too.

**Under `helm template`** (Argo CD, a pipe into kubectl), the chart cannot look
at the cluster to tell a new install from one with data, so it asks for the
operator values beside `highAvailability`:

```yaml
highAvailability: true
postgresOperator:
  cnpg:
    enabled: true   # false for an install with data in the built-in PostgreSQL
clickhouseOperator:
  altinity:
    enabled: true   # false for an install with data in the built-in ClickHouse
```

Either value, once set, decides for its database, and `highAvailability` then
only sizes it. The queue Valkey comes on there as for a new install, which is
safe on a running one; `valkey.queue.enabled: false` keeps the queues in the
cache Valkey. Flux installs through Helm, which looks at the cluster, so with
Flux the chart decides as it does for `helm upgrade`.

Turning `highAvailability` off later moves nothing back: while the data is on
the operators, the chart refuses the upgrade unless those two values are set
`true`, and the queue Valkey stays only with `valkey.queue.enabled: true`
(turned off, it strands what is queued in it).

---

## PostgreSQL

### Built-in (default)

A standalone PostgreSQL instance with authentication enabled:

```yaml
postgresql:
  enabled: true
  image:
    repository: postgres
    tag: "15"
    pullPolicy: IfNotPresent
  auth:
    database: oneuptimedb
    # Auto-generated if not provided
    postgresPassword:
    # Or read the password from an existing Secret (recommended for GitOps)
    existingSecret:
      name:
      passwordKey:
  primary:
    service:
      type: ClusterIP
      ports:
        postgresql: "5432"
    terminationGracePeriodSeconds: 60
    persistence:
      enabled: true
      size: 25Gi
      storageClass: ""
    nodeSelector: {}
    tolerations: []
    affinity: {}
    resources: {}
    # Optional PostgreSQL configuration (shared_buffers = 25% RAM and
    # effective_cache_size = 60% RAM are auto-derived once resources.limits.memory is set)
    # configuration: |-
    #   max_connections = 500
    #   shared_buffers = 256MB
    #   effective_cache_size = 3GB
```

PostgreSQL does not start on data another major version made, so the pod
checks the data's version first: an install that began on `postgres:latest`
(8.0.5124 until 18.1.0) holds the data of 17 or 18, not the 15 the chart pins.
Its init container `check-data-version` then stops the pod in `Init:Error`,
names the `postgresql.image.tag` to set in
`kubectl logs <pod> -c check-data-version`, and leaves the data as it was. See
[PostgreSQL on Helm before 18.1.0](https://oneuptime.com/docs/installation/upgrading#postgresql-on-helm-before-1810).

### External

To use a PostgreSQL database you manage, disable the built-in one and point
OneUptime at yours:

```yaml
postgresql:
  # Don't install PostgreSQL in the cluster
  enabled: false

externalPostgres:
  host:
  port:
  username:
  password:
  # Use an existing secret instead of an inline password
  existingSecret:
    name:
    passwordKey:   # key in the secret holding the password (default: password)
  database:
  ssl:
    enabled: false
    ca:       # the CA that signed its certificate, unless a public CA did
    cert:     # optional: a client certificate
    key:      # optional: its key
    verify:   # true: check its certificate (see TLS below)
  # Optional: the size of its disk (500Gi), for OneUptime Health
  volumeSize:
```

Set `volumeSize` to the size of the disk your PostgreSQL keeps its data on:
**OneUptime Health** then says how full it is, and **Health > Capacity** emails
the master admins before it fills. The chart cannot see an external database's
disk, so without it nothing is said of it. Set it again when you grow the disk.

The chart refuses to install with `postgresql.enabled: false` and no
`externalPostgres.host`, unless `postgresOperator.cnpg` runs PostgreSQL, rather
than leave OneUptime looking for a host named `postgres`. Set `password` or
`existingSecret`, not both; `existingSecret.passwordKey` is `password` when
empty. With PgBouncer in front (`pgbouncer.enabled`, or a `scale` profile that
turns it on), one of them is required: PgBouncer signs the app in with that
password, and the chart refuses to install without it.

For TLS, the CA your provider needs, and checking PostgreSQL's certificate,
see [TLS to a database of yours](#tls-to-a-database-of-yours).

### Operator-managed (high availability)

The built-in instance is standalone — no replication or automatic failover. For
production HA, run PostgreSQL under the [CloudNativePG](https://cloudnative-pg.io)
operator, which is **bundled** with this chart and installed automatically when
enabled. You get streaming replication, automatic failover, rolling minor
upgrades, and a dedicated read-only service.

`postgresOperator` is self-contained — it does **not** read any `postgresql.*`
values. Enabling it replaces the built-in StatefulSet:

```yaml
postgresOperator:
  cnpg:
    enabled: true               # installs the operator + an operator-managed cluster
    instances: 3                # 1 primary + 2 hot-standby replicas
    imageName: "ghcr.io/cloudnative-pg/postgresql:17.4"   # pin a minor version
    database: oneuptimedb
    persistence:
      size: 50Gi
```

When `postgresOperator.cnpg.enabled` is `true`, the built-in `postgresql`
StatefulSet/Service/ConfigMaps are not rendered, and OneUptime connects (as the
`postgres` superuser) to the cluster's read-write service
`<release>-postgresql-cnpg-rw`.

`helm upgrade` refuses an `imageName` of an older PostgreSQL major version than
the cluster runs, which could not start on its data, and names the image to
keep: a cluster that began on `:latest`, before 18.1.0, runs 17 or 18. A newer
major version goes through, and CloudNativePG 1.26 or later, as the chart
installs, upgrades the data to it.

**Replication** is controlled by `instances`:

- `instances: 1` — a single primary, no replicas.
- `instances: 3` — one primary plus two hot-standby replicas kept current by
  streaming replication. If the primary fails, the operator promotes a healthy
  replica and re-points the `-rw` service. Replication is **asynchronous** by
  default. Scaling is online — change `instances` and `helm upgrade`.

For **synchronous** replication (zero data loss on failover — a commit is not
acknowledged until standbys confirm it), set `synchronousReplicas`:

```yaml
postgresOperator:
  cnpg:
    enabled: true
    instances: 3
    synchronousReplicas: 1      # quorum: every commit waits for >=1 standby
```

Keep `instances >= synchronousReplicas + 2` so writes don't block when a single
standby is briefly unavailable. The chart refuses `synchronousReplicas` at or
above the cluster's `instances` (counted after the scale profile), since no
commit could finish, and `helm upgrade` warns when there is exactly one
instance more: every standby restart (a node drain, a minor upgrade) then stops
all writes until the standby is back. `dataDurability: preferred` keeps taking
writes while standbys are missing, on fewer copies; the default (CloudNativePG's
`required`) waits for them.

**Read scaling.** The operator also creates `<release>-postgresql-cnpg-ro`
(load-balanced across replicas) and `<release>-postgresql-cnpg-r` (any instance).
When `postgresOperator.cnpg.instances > 1`, this chart automatically wires
`DATABASE_READ_REPLICA_HOST` and `DATABASE_READ_REPLICA_PORT` to `-ro` for
runtime pods (control explicitly with `postgresOperator.cnpg.readReplica.enabled`,
or configure `externalPostgres.readReplica` for external PostgreSQL).

**Backups.** Enable scheduled, online volume-snapshot backups — native, with no
object store or extra components:

```yaml
postgresOperator:
  cnpg:
    enabled: true
    backup:
      enabled: true
      schedule: "0 0 3 * * *"      # 6-field cron (incl. seconds) — 3am daily
      volumeSnapshotClassName: ""  # your CSI VolumeSnapshotClass (empty = default)
```

This configures CSI snapshot backups and creates a `ScheduledBackup` (requires a
CSI driver with `VolumeSnapshot` support). Each snapshot is the data as it was
when it was taken: a restore brings that moment back, and loses what was written
since. There is no point-in-time recovery between snapshots, which would need
continuous WAL archiving to an object store (the Barman Cloud plugin) that this
chart does not set up. To restore one, the cluster is created again from it with
`postgresOperator.cnpg.recovery` — see
[Restore the CloudNativePG cluster from a volume snapshot](../../../Docs/Postgres.md#restore-the-cloudnativepg-cluster-from-a-volume-snapshot).
Note: CloudNativePG does **not** auto-prune volume snapshots, so delete old
backups and their snapshots yourself.

**Sharding is not supported.** Neither CloudNativePG nor this chart shards
PostgreSQL horizontally, and OneUptime does not need it at typical scale. Scale
with a larger node (vertical), read replicas (above), connection pooling, and
table partitioning for very large tables.

> **Bundled-operator notes.** The CloudNativePG operator is cluster-scoped and
> owns the CloudNativePG CRDs. Do not enable it in more than one OneUptime
> release per cluster. The chart marks its `Cluster`
> `helm.sh/resource-policy: keep`, so `helm uninstall`, or an upgrade that
> turns the operator off, leaves the database in place: delete it yourself
> (`kubectl delete cluster <release>-postgresql-cnpg`) once nothing needs it.
> Deleting a CRD still deletes every object of it, so back up before you
> remove the operator itself. Tune the operator under the top-level
> `cloudnative-pg:` values.

Enabling the operator bootstraps a **fresh, empty** cluster — it does not migrate
data from an existing StatefulSet. So on an install whose data is in the
built-in Postgres, the chart refuses to turn the operator on (and, the other
way round, to turn it off while the data is in its cluster) rather than point
OneUptime at an empty database. To move your data, set
`postgresOperator.cnpg.migrateFrom: standalone` with the operator: the chart
copies the data and switches OneUptime over in two upgrades
([migration guide](../../../Docs/MigratePostgresStandaloneToOperator.md)).
`allowDatabaseLayoutChange: true` lets one upgrade through on purpose. See [Docs/Postgres.md](../../../Docs/Postgres.md) for day-2
operations (including [PgBouncer connection pooling](../../../Docs/Postgres.md)).

---

## Valkey (cache and queues)

The bundled cache/queue container is [Valkey](https://valkey.io), the
BSD-licensed fork of Redis 7.2 that most of the original Redis contributors
moved to after Redis 7.4 left the BSD licence. It speaks the Redis wire
protocol, so any Redis-protocol server can stand in for it — see **External**
below.

These values were called `redis:` and `externalRedis:` until 13.0.0, and both
still work: whatever you set under them is layered on top of the defaults here,
and `helm upgrade` prints a notice listing the deprecated keys it found. Where
the same setting is written under both names, the legacy one wins.

### Built-in (default)

A standalone Valkey instance with authentication enabled:

```yaml
valkey:
  enabled: true
  auth:
    # Auto-generated if not provided
    password: "your-cache-password"
  image:
    repository: valkey/valkey
    tag: 9.1-alpine
    pullPolicy: IfNotPresent
  master:
    service:
      type: ClusterIP
      ports:
        valkey: "6379"
    persistence:
      enabled: false
      size: 8Gi
      storageClass: ""
    nodeSelector: {}
    tolerations: []
    affinity: {}
    resources:
      requests:
        cpu: 250m
        memory: 512Mi
      limits:
        memory: 4Gi # no CPU limit: it throttles Valkey's one thread
  # Empty: 75% of resources.limits.memory (60% with persistence on).
  maxmemory: ""
  maxmemoryPercentOfMemoryLimit:
  # Extra valkey.conf lines, written after the chart's own, so they win.
  commonConfiguration: ""
  # Also publish the Service under its pre-13.0.0 name,
  # <release>-redis-master. Keeps pods that have not yet rolled onto the new
  # spec resolving during the upgrade. Set to false once everything has rolled.
  legacyServiceAlias: true
```

The generated password lives in the `<release>-valkey` Secret under the key
`valkey-password`.

**Memory.** Valkey holds OneUptime's caches and every background queue,
including each batch of telemetry waiting to be written to ClickHouse. It runs
with a memory cap, `maxmemory`, of 75% of its container's memory limit (3 GiB
of the 4Gi default) and `maxmemory-policy noeviction`: at the cap it refuses
writes with an OOM error, which OneUptime answers with a retryable error, and
keeps serving reads and the workers that drain the queues. The remaining
quarter of the limit is headroom for what `maxmemory` does not count, so the
kernel never kills the server first. Raise `resources.limits.memory` to give it
more, or set `maxmemory` itself (`"6gb"`, or a Kubernetes quantity such as
`"6Gi"`). Setting `resources.limits.memory: null` with no `maxmemory` leaves
Valkey without a cap, growing until its node runs out of memory.

**Persistence.** Off by default: nothing is written to disk (`appendonly no`,
`save ""`), so a restarted Valkey starts empty and the jobs it was holding are
lost. Every queued telemetry batch passes through Valkey, so an append-only file
is written as fast as telemetry arrives, and on a slow disk the fsync stalls
Valkey's single thread. Turn `persistence.enabled` on, on a fast disk, for queued
work that must survive a restart: Valkey then writes an append-only file
(`appendfsync everysec`, at most a second of writes lost) to a
PersistentVolumeClaim at `/data`, and its cap is derived at 60% of the limit to
leave room for the fork that rewrites that file. Switching persistence on or off
on an installed release changes the StatefulSet's volume claims, which
Kubernetes does not allow: run
`kubectl delete statefulset <release>-valkey --cascade=orphan` first (with
`gitops: argocd`, the sync does it for you, see
[Argo CD and `helm template`](configuration.md#argo-cd-and-helm-template)).
Growing an existing volume needs no such step: see
[Growing a data volume](#growing-a-data-volume).

**Health checks.** The liveness probe is a TCP connect to the Valkey port, so a
server that is busy (draining a deep queue, loading its append-only file) is
never restarted; only one that stopped listening is. Readiness runs
`valkey-cli ping`.

### External

Any Redis-protocol server works here: Valkey, real Redis, or a managed service.

```yaml
valkey:
  # Don't install a cache in the cluster
  enabled: false

externalValkey:
  host:
  port:
  password:
  # Use an existing secret instead of an inline password
  existingSecret:
    name:
    passwordKey:   # key in the secret holding the password (default: password)
  database:
  # Optional Redis/Valkey Sentinel HA configuration:
  sentinel:
    enabled: false
    nodes: []         # e.g. ["sentinel-0:26379", "sentinel-1:26379", "sentinel-2:26379"]
    masterName: ""    # e.g. "mymaster"
    password: ""
    existingSecret:
      name: ""
      passwordKey: sentinel-password
  tls:
    enabled: false
    sentinelMode: false
    ca:       # the CA that signed its certificate, unless a public CA did
    cert:     # optional: a client certificate
    key:      # optional: its key
```

The chart refuses to install with `valkey.enabled: false` and neither
`externalValkey.host` nor `externalValkey.sentinel`, rather than leave OneUptime
looking for a host named `redis`. Set `password` or `existingSecret`, not
both, here and in `externalValkey.queue`; `existingSecret.passwordKey` is
`password` when empty. For TLS, see
[TLS to a database of yours](#tls-to-a-database-of-yours).


### A separate queue Valkey

The queues (BullMQ) and the payloads queued jobs read - telemetry batches
already acknowledged to their sender, session replay chunks, incoming requests
waiting to be evaluated - live in the cache Valkey by default. That Valkey
holds caches, sessions and rate limits that can be rebuilt, and runs without
persistence unless you turn it on, so a restart of it also drops every queued
job. Give the queues a Valkey of their own:

```yaml
valkey:
  queue:
    enabled: true   # <release>-valkey-queue, on an 8Gi volume
```

It is rendered by the same templates as the cache Valkey, takes its settings
(image, probes, security contexts, resources) unless `valkey.queue` sets them,
writes an append-only file (`appendfsync everysec`, at most a second of writes
lost), never evicts, and caps its memory at 60% of its limit to leave room for
the fork that rewrites the file. Its password is kept in the Secret
`<release>-valkey-queue`. To use a Valkey or Redis of your own instead, with
persistence and `maxmemory-policy noeviction`, set `externalValkey.queue`
(`host`, `port`, `password` or `existingSecret`, `database`, or `sentinel`).

Turning either on for a running install is safe: the worker pods move the jobs
still waiting in the cache Valkey, and their payloads, over to the queue
Valkey, and keep doing so until every pod runs with the new settings. Turning
it off again strands what is queued in it, so let the queues drain first
(Admin Dashboard > Health > Queues).

---

## ClickHouse

### Built-in (default)

A standalone ClickHouse instance with authentication enabled:

```yaml
clickhouse:
  enabled: true
  auth:
    username: oneuptime
    # Auto-generated if not provided
    password:
  image:
    repository: clickhouse/clickhouse-server
    # Keep this aligned with docker-compose.base.yml and the operator image.
    # A patch, not the 26.7 line: the server carries its own time zone data.
    tag: "26.7.38.18"
    pullPolicy: IfNotPresent
  service:
    type: ClusterIP
    ports:
      http: "8123"
      tcp: "9000"
      mysql: "9004"
      postgresql: "9005"
      interserver: "9009"
  persistence:
    enabled: true
    size: 25Gi
    storageClass: ""
  nodeSelector: {}
  tolerations: []
  affinity: {}
  resources: {}
```

### S3 / GCS / Azure Cold Tiering

Both the built-in ClickHouse (`clickhouse.tieredStorage`) and the Altinity
operator (`clickhouseOperator.altinity.storage`) support hot/cold tiered storage
to S3 (or S3-compatible stores like MinIO/R2), Google Cloud Storage, or Azure
Blob Storage. Recent data stays on fast local SSDs (`hot`), while older parts
move automatically to object storage (`cold`) once free local disk falls below
`moveFactor` (default `0.2`), backed by an optional local read cache:

```yaml
clickhouse: # or clickhouseOperator.altinity (using key `storage:`)
  tieredStorage:
    enabled: true
    type: s3 # s3 | gcs | azure
    policyName: hot_to_cold
    moveFactor: "0.2"
    setAsDefaultPolicy: true
    cache:
      enabled: true
      maxSize: 10Gi
    s3:
      endpoint: "https://my-bucket.s3.us-east-1.amazonaws.com/clickhouse/"
      useEnvironmentCredentials: true # IAM role / IRSA, or set false + existingSecret.name
```

Credentials are injected via environment variables (`from_env`), never stored in
plaintext ConfigMaps or ClickHouseInstallation specs. A secret set in the values
(`s3.secretAccessKey`, `gcs.secretAccessKey`, `azure.connectionString` or
`azure.accountKey`) is kept in `<release>-secrets`, which the ClickHouse pods
read it from, so no pod spec holds it either, and the pods restart when it
changes; `existingSecret.name` keeps it out of your values as well.

If your S3-compatible endpoint (such as internal Ceph RGW or MinIO) uses an
HTTPS certificate signed by a private PKI certificate authority, set
`ssl.trustedCaBundle` (`pem`, `existingConfigMap`, or `existingSecret`). Both
standalone ClickHouse and the Altinity `ClickHouseInstallation` mount that
bundle and render an OpenSSL client drop-in (`config.d/trusted-ca.xml`) so
cold tiering and `BACKUP ... TO S3(...)` verify the certificate automatically
without disabling TLS verification.

### Operator-managed (high availability)

The built-in instance is standalone — no replication or declarative lifecycle
management. For production HA, run ClickHouse under the
[Altinity ClickHouse operator](https://github.com/Altinity/clickhouse-operator),
which is **bundled** with this chart and installed automatically when enabled.
You get declarative management, rolling upgrades, sharding, and replication
backed by a bundled [ClickHouse Keeper](https://clickhouse.com/docs/en/guides/sre/keeper/clickhouse-keeper)
ensemble.

`clickhouseOperator` is self-contained — it does **not** read any `clickhouse.*`
values. Enabling it replaces the built-in StatefulSet:

```yaml
clickhouseOperator:
  altinity:
    enabled: true
    image:
      tag: "26.7.38.18"  # keep aligned with the built-in ClickHouse image
    cluster:
      shardsCount: 1
      replicasCount: 2   # 2 = HA (uses the bundled Keeper, enabled by default)
    keeper:
      enabled: true
      replicas: 3        # Keeper quorum (1 for dev, 3/5 for production)
```

When `clickhouseOperator.altinity.enabled` is `true`, the built-in `clickhouse`
StatefulSet/Service/ConfigMap are not rendered, and OneUptime connects (as the
`oneuptime` user) to the operator-managed `ClickHouseInstallation`'s root service
`<release>-clickhouse-altinity` on port `8123`. A ClickHouse Keeper ensemble
(`<release>-clickhouse-keeper`) is created to coordinate replication; bring your
own ZooKeeper/Keeper instead with `clickhouseOperator.altinity.zookeeper.nodes`.
To switch an existing install, set `clickhouseOperator.altinity.migrateFrom: standalone`
with the operator: the chart switches OneUptime over in two upgrades, and keeps
the built-in ClickHouse running in between for you to copy its telemetry
([migration guide](../../../Docs/MigrateClickhouseStandaloneToOperator.md)).
See [Docs/Clickhouse.md](../../../Docs/Clickhouse.md) for scaling and backups
(via [clickhouse-backup](https://github.com/Altinity/clickhouse-backup)).

> **Bundled-operator notes.** The Altinity operator is cluster-scoped and owns
> the ClickHouse CRDs. Do not enable it in more than one OneUptime release per
> cluster. Tune the operator itself under the top-level
> `altinity-clickhouse-operator:` values. The operator's own ClickHouse user,
> `clickhouse_operator`, gets a random password on a new install, kept on
> upgrade; an installation that already has one keeps it. See
> [The operator's own password](../../../Docs/Clickhouse.md#the-operators-own-password)
> to change it.

### External

```yaml
clickhouse:
  # Don't install ClickHouse in the cluster
  enabled: false

externalClickhouse:
  host:
  isHostHttps:    # set to true if your host is https
  port:
  username:
  password:
  # Use an existing secret instead of an inline password
  existingSecret:
    name:
    passwordKey:   # key in the secret holding the password (default: password)
  database:
  # Optional dedicated read-replica endpoint (CLICKHOUSE_READ_HOST / CLICKHOUSE_READ_PORT)
  readReplica:
    host: ""
    port: ""
  tls:
    enabled: false
    ca:       # the CA that signed its certificate, unless a public CA did
    cert:     # optional: a client certificate, sent with a CA
    key:      # optional: its key
```

The chart refuses to install with `clickhouse.enabled: false` and no
`externalClickhouse.host`, unless `clickhouseOperator.altinity` runs ClickHouse,
rather than leave OneUptime looking for a host named `clickhouse`. Set
`password` or `existingSecret`, not both; `existingSecret.passwordKey` is
`password` when empty. For TLS, see
[TLS to a database of yours](#tls-to-a-database-of-yours).

## TLS to a database of yours

With `externalPostgres.ssl.enabled`, `externalClickhouse.tls.enabled` or
`externalValkey.tls.enabled` set to `true`, OneUptime connects to that
database over TLS, and never in plaintext. Given a CA (`ca`), it checks the
server's certificate against it; given none, against the public CAs, which
sign the certificates of many managed databases. TLS to
ClickHouse is HTTPS, whatever `externalClickhouse.isHostHttps` says, so set
`externalClickhouse.port` to its HTTPS port (8443 by default).

The CA each managed database needs:

| Provider | Database | `ca` |
|---|---|---|
| Amazon RDS and Aurora | PostgreSQL | Amazon RDS's bundle, [`global-bundle.pem`](https://truststore.pki.rds.amazonaws.com/global/global-bundle.pem) |
| Google Cloud SQL | PostgreSQL | The instance's server CA certificate (`server-ca.pem`), from its Connections page |
| Azure Database for PostgreSQL | PostgreSQL | None: a public CA signs its certificate |
| Amazon ElastiCache, with encryption in transit | Valkey | None: a public CA signs its certificate |
| Azure Cache for Redis | Valkey | None: a public CA signs its certificate (port 6380) |
| Google Memorystore for Redis, with in-transit encryption | Valkey | The instance's server CA certificate (`serverCaCerts` in `gcloud redis instances describe`) |
| ClickHouse Cloud | ClickHouse | None: a public CA signs its certificate (port 8443) |

OneUptime also checks that the certificate names the host it connects to
(`host`): connect by a name the certificate holds, not by an address it does
not.

ClickHouse's and Valkey's certificates are always checked: no setting accepts
one that does not pass. When one does not, give the CA that signed it, unless a
public CA did; set `host` to a name the certificate holds (`openssl s_client
-connect <host>:<port> -servername <host> </dev/null | openssl x509 -noout -ext
subjectAltName` prints them); or give the server a certificate for the name
OneUptime connects by, which cert-manager can issue from a CA of your own.

### Check PostgreSQL's certificate

ClickHouse's and Valkey's certificates are always checked. PostgreSQL's is
checked when `externalPostgres.ssl.verify` is `true`, and PgBouncer in front of
it then connects with `server_tls_sslmode` `verify-full`:

```yaml
externalPostgres:
  ssl:
    enabled: true
    ca: |
      -----BEGIN CERTIFICATE-----
      ...
      -----END CERTIFICATE-----
    verify: true
```

Left empty, `verify` is `true` when you give no CA, client certificate or key.
When you give one, `helm install` checks the certificate as well, and an
install that runs already keeps what it does, so that no upgrade cuts off one
whose certificate does not pass: one that checks goes on checking (the
ConfigMap `<release>-external-postgres-tls` keeps that for the next upgrade),
and one from before checking became the default goes on connecting without
checking. `helm template` (Argo CD) cannot tell a new install from one of
those, and checks with a CA only when `verify` says so. Unchecked, the
connection is encrypted, but whoever can get between OneUptime and PostgreSQL
can pose as the database: `helm install`, the chart's findings and **OneUptime
Health** say so until you set `verify: true`.
`externalPostgres.ssl.rejectUnauthorized` is its other name, after
`DATABASE_SSL_REJECT_UNAUTHORIZED`, which it sets: set one of them.

When the certificate does not pass, OneUptime does not connect, and the app,
the workers and the migrate Job log `TLS verification of PostgreSQL's
certificate failed`, with what TLS verification found, such as `certificate
signed by unknown issuer (UnknownIssuer)` or `certificate not valid for name
... (NotValidForName)`.

### The CA and client certificate from a Secret

To keep the CA, and a client certificate and its key, out of your values, put
them in a Secret of yours, such as one cert-manager makes, and name its keys:

```yaml
externalPostgres:
  ssl:
    enabled: true
    existingSecret:
      name: postgres-tls
      caKey: ca.crt      # the default; empty: no CA from the Secret
      certKey: tls.crt   # a client certificate, with keyKey
      keyKey: tls.key
```

`externalClickhouse.tls.existingSecret` and `externalValkey.tls.existingSecret`
read the same keys. Set the Secret, or `ca`, `cert` and `key`, not both: the
chart refuses both.

With PgBouncer in front of PostgreSQL (`pgbouncer.enabled`, or a `scale`
profile that turns it on), OneUptime's pods reach PostgreSQL through it.
PgBouncer checks the certificate as OneUptime does, with the same CA, and
presents the same client certificate and key to a server that asks for one,
such as Cloud SQL with trusted client certificates required, or
`clientcert=verify-full` in `pg_hba.conf`. The migrate Job connects directly,
with the same.

---

## Growing a data volume

Raise the size and run `helm upgrade`:

| Volume | Setting |
| --- | --- |
| Built-in Postgres | `postgresql.primary.persistence.size` |
| Built-in ClickHouse | `clickhouse.persistence.size` |
| Built-in Valkey (with persistence on) | `valkey.master.persistence.size` |
| CloudNativePG | `postgresOperator.cnpg.persistence.size` (the operator resizes its own volumes) |
| Altinity ClickHouse | `clickhouseOperator.altinity.persistence.size` (likewise) |
| ClickHouse Keeper (with the Altinity operator) | `clickhouseOperator.altinity.keeper.persistence.size` (each replica's) |
| vLLM's model cache (with persistence on) | `vllm.persistence.size` (each replica's) |

Kubernetes does not let a StatefulSet's volume template change once it exists,
so for the built-in databases, ClickHouse Keeper and vLLM the chart keeps the
template as it was, with the size and storage class its volumes were created
with, and grows the existing claims in place, from a hook that runs before the
upgrade applies anything (`templates/storage-grow.yaml`). The storage driver
then grows the disk, online with most drivers. `kubectl get pvc` shows the new
capacity once it is done. A change to `global.storageClass`, or to a volume's
own storage class, leaves the claims that exist on the class they have.

With Argo CD (`gitops: argocd`), raise the size in the application's values
and sync. A hook that runs before the sync applies anything grows the claims
the same way, then has the sync make the StatefulSet again with the new size
in its template (`templates/storage-sync-job.yaml`, see
[Argo CD and `helm template`](configuration.md#argo-cd-and-helm-template)).

- A claim grows only when its storage class allows it
  (`kubectl get storageclass -o custom-columns=NAME:.metadata.name,EXPANSION:.allowVolumeExpansion`).
  When it does not, the hook fails, the upgrade stops before changing anything,
  and its log says what to do instead.
- A volume cannot shrink. A size below the current one is ignored, and the
  install notes say so.
- A `scale:` profile's sizes apply to new volumes only. A bigger disk costs
  more and cannot be shrunk again, so turning on a profile does not grow an
  existing one: the install notes name the setting that does.

The CloudNativePG `Cluster` and the Altinity `ClickHouseInstallation` are kept
when you `helm uninstall` or turn their operator off
(`helm.sh/resource-policy: keep`), and the ClickHouse volumes are
`reclaimPolicy: Retain`: delete them yourself once nothing needs them.

## More database docs

- [Postgres.md](../../../Docs/Postgres.md) — day-2 operations, backups, connection pooling with PgBouncer.
- [Clickhouse.md](../../../Docs/Clickhouse.md) — scaling and backups.
- [Redis.md](../../../Docs/Redis.md) — cache (Valkey) notes.
