### Postgres Ops

To access postgres use port forwarding in kubernetes

```
kubectl port-forward --address 0.0.0.0 service/oneuptime-postgresql 5432:5432
```

then you should be able to access from the localhost and port 5432

You also need to read postgres password which is stored in kubenretes secrets. You can decode the password by using this command:

```
# Username for Postgres user is `postgres`
echo $(kubectl get secret --namespace "default" oneuptime-postgresql -o jsonpath="{.data.postgres-password}" | base64 -d)
```

Important: Please ignore % in the end of the password output.

```
# Username for Postgres user is `oneuptime`
echo $(kubectl get secret --namespace "default" oneuptime-postgresql -o jsonpath="{.data.password}" | base64 -d)
```

Important: Please ignore % in the end of the password output.

This will make the database accessible from the localhost:5432.

### Back up the built-in PostgreSQL

`backup.sh` and `restore.sh`, at the root of this repository, are for Docker
Compose: they read `config.env` and run `docker compose`, so do not run them
against Kubernetes. On the chart's built-in PostgreSQL (the `StatefulSet`
`<release>-postgresql`), take a `pg_dump` in its pod and copy it off the
cluster, as below. With CloudNativePG (`postgresOperator.cnpg.enabled`), use its
volume snapshots instead: see
[Backups (CloudNativePG volume snapshots)](#backups-cloudnativepg-volume-snapshots).

The commands name the database `oneuptimedb`, the chart's default
(`postgresql.auth.database`): put yours in its place if you changed it. Set
these first:

```bash
RELEASE=oneuptime        # your release
NAMESPACE=oneuptime      # and its namespace
POD=$RELEASE-postgresql-0
DUMP=oneuptime-$(date -u +%Y%m%d-%H%M%S).dump
```

1. Check that the database's volume has room for the dump. A dump is
   compressed, so it is usually much smaller than the database:

   ```bash
   kubectl exec -n $NAMESPACE $POD -c postgresql -- df -h /var/lib/postgresql/data
   kubectl exec -n $NAMESPACE $POD -c postgresql -- \
     psql -U postgres -Atc "SELECT pg_size_pretty(pg_database_size('oneuptimedb'))"
   ```

2. Dump the database to a file in the pod, and check that the file reads to
   its end. `pg_dump` reads one consistent snapshot of the database, so
   OneUptime keeps running. Never send a dump through `kubectl exec`'s output
   (`kubectl exec ... pg_dump > file`): large output can be cut short with no
   error.

   ```bash
   kubectl exec -n $NAMESPACE $POD -c postgresql -- \
     pg_dump -U postgres -d oneuptimedb -Fc -f /var/lib/postgresql/data/$DUMP
   kubectl exec -n $NAMESPACE $POD -c postgresql -- \
     pg_restore -f /dev/null /var/lib/postgresql/data/$DUMP && echo "The dump reads to its end."
   ```

3. Copy it off the cluster, and check that the copy matches: `kubectl cp`
   goes through the same connection, so compare the two checksums.

   ```bash
   kubectl cp --retries=5 -c postgresql $NAMESPACE/$POD:/var/lib/postgresql/data/$DUMP ./$DUMP
   kubectl exec -n $NAMESPACE $POD -c postgresql -- sha256sum /var/lib/postgresql/data/$DUMP
   sha256sum ./$DUMP
   ```

   Once they are the same, delete the dump from the pod:

   ```bash
   kubectl exec -n $NAMESPACE $POD -c postgresql -- rm /var/lib/postgresql/data/$DUMP
   ```

Keep the dump off the cluster, with a copy of your `encryptionSecret`: what
OneUptime encrypts in the database cannot be read without it (see
[Keep your keys](https://oneuptime.com/docs/installation/kubernetes#keep-your-keys)).
The dump holds PostgreSQL only. Your logs, traces and metrics are in
ClickHouse: back its volume up with your storage's snapshots, or use the
Enterprise Edition's backups, which take both.

### Restore the built-in PostgreSQL from a dump

The restore goes into a new, empty database, which then takes the live one's
place, as `restore.sh` does on Docker Compose: OneUptime's database stays as
it was until the restored one is complete, and stays afterwards under another
name until you drop it. Restore into the OneUptime version that made the dump,
or a newer one: starting OneUptime runs its migrations, which bring an older
dump up to date. Set the variables above, `DUMP` to the dump's file name, and
the chart version you run (the CHART column of `helm list -n $NAMESPACE` shows
it, as `oneuptime-<version>`), so that no `helm upgrade` below upgrades
OneUptime as well:

```bash
VERSION=<chart version>
```

1. Stop OneUptime, so that nothing writes to the database while it is
   replaced. `deployment.disableDeployments` stops OneUptime's pods and keeps
   its databases running:

   ```bash
   helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION \
     --reset-then-reuse-values --set deployment.disableDeployments=true
   ```

2. Copy the dump into the pod, check that the copy matches, and that it reads
   to its end:

   ```bash
   kubectl cp --retries=5 -c postgresql ./$DUMP $NAMESPACE/$POD:/var/lib/postgresql/data/$DUMP
   sha256sum ./$DUMP
   kubectl exec -n $NAMESPACE $POD -c postgresql -- sha256sum /var/lib/postgresql/data/$DUMP
   kubectl exec -n $NAMESPACE $POD -c postgresql -- \
     pg_restore -f /dev/null /var/lib/postgresql/data/$DUMP && echo "The dump reads to its end."
   ```

3. Restore it into a new database, `oneuptimedb_restore`. The flags are the
   ones `restore.sh` uses: what is restored belongs to the user OneUptime
   connects as (`postgres`), and the restore stops at the first error.

   ```bash
   kubectl exec -n $NAMESPACE $POD -c postgresql -- \
     psql -U postgres -v ON_ERROR_STOP=1 -c 'CREATE DATABASE "oneuptimedb_restore" TEMPLATE template0'
   kubectl exec -n $NAMESPACE $POD -c postgresql -- \
     pg_restore -U postgres -d oneuptimedb_restore --no-owner --no-acl --no-comments \
       --no-publications --no-subscriptions --no-security-labels --exit-on-error \
       /var/lib/postgresql/data/$DUMP
   ```

   If it fails, drop `oneuptimedb_restore`, and start OneUptime again
   (step 6): its database is as it was.

   ```bash
   kubectl exec -n $NAMESPACE $POD -c postgresql -- \
     psql -U postgres -c 'DROP DATABASE "oneuptimedb_restore"'
   ```

   To rehearse a restore, run steps 2 and 3 alone, while OneUptime runs, and
   stop here: check that the restored database holds your data (count the rows
   of its tables with the query in
   [Verifying the migration](MigratePostgresStandaloneToOperator.md#verifying-the-migration),
   run with `-d oneuptimedb_restore`), then drop `oneuptimedb_restore`.

4. Put the restored database in the live one's place. The live one is kept as
   `oneuptimedb_old`. The connections still open to either are ended first;
   both renames happen together, or not at all:

   ```bash
   kubectl exec -i -n $NAMESPACE $POD -c postgresql -- \
     psql -U postgres -d postgres -v ON_ERROR_STOP=1 <<'SQL'
   ALTER DATABASE "oneuptimedb" WITH ALLOW_CONNECTIONS false;
   DO $$
   DECLARE deadline timestamptz := clock_timestamp() + interval '30 seconds';
   BEGIN
     LOOP
       PERFORM pg_terminate_backend(pid) FROM pg_stat_activity
         WHERE datname IN ('oneuptimedb', 'oneuptimedb_restore') AND pid <> pg_backend_pid();
       PERFORM pg_stat_clear_snapshot();
       EXIT WHEN NOT EXISTS (SELECT 1 FROM pg_stat_activity
         WHERE datname IN ('oneuptimedb', 'oneuptimedb_restore') AND pid <> pg_backend_pid());
       IF clock_timestamp() > deadline THEN
         RAISE EXCEPTION 'Connections to oneuptimedb did not close within 30 seconds.';
       END IF;
       PERFORM pg_sleep(0.25);
     END LOOP;
   END $$;
   BEGIN;
   ALTER DATABASE "oneuptimedb" RENAME TO "oneuptimedb_old";
   ALTER DATABASE "oneuptimedb_restore" RENAME TO "oneuptimedb";
   COMMIT;
   ALTER DATABASE "oneuptimedb_old" WITH ALLOW_CONNECTIONS true;
   SQL
   ```

   If it stops with an error before `COMMIT`, nothing was renamed. Let
   OneUptime's database take connections again, and run the step again:

   ```bash
   kubectl exec -n $NAMESPACE $POD -c postgresql -- \
     psql -U postgres -c 'ALTER DATABASE "oneuptimedb" WITH ALLOW_CONNECTIONS true'
   ```

5. Clear the permissions OneUptime caches in Valkey: built from the data
   before the restore, they would keep someone the restored data no longer
   lets in, and lock out someone it puts back, for up to a day. From a
   checkout of this repository, run `Scripts/Install/ClearPermissionCaches.sh`,
   which `restore.sh` runs for the same, in the Valkey pod. It prints how many
   keys it deleted:

   ```bash
   kubectl exec -i -n $NAMESPACE $RELEASE-valkey-0 -c valkey -- sh -s < Scripts/Install/ClearPermissionCaches.sh
   ```

   With a Valkey of your own (`externalValkey`), delete those keys there: each
   key that starts with `project-permissions-`, and each `user-<user id>` key.

6. Start OneUptime again. The upgrade runs OneUptime's migrations first:

   ```bash
   helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION \
     --reset-then-reuse-values --set deployment.disableDeployments=false
   ```

   Sign in and check your projects and monitors, and **OneUptime Health** in
   the Admin Dashboard.

7. Once OneUptime runs as you expect, drop the old database, and delete the
   dump from the pod:

   ```bash
   kubectl exec -n $NAMESPACE $POD -c postgresql -- psql -U postgres -c 'DROP DATABASE "oneuptimedb_old"'
   kubectl exec -n $NAMESPACE $POD -c postgresql -- rm /var/lib/postgresql/data/$DUMP
   ```

### Create Read Only User in Postgres (This can be used for reporting purpose like Metabase)

```
CREATE ROLE readonlyuser WITH LOGIN PASSWORD '<password>'
GRANT pg_read_all_data TO readonlyuser;
```

### Increasing max_connections for postgres.

To see the current number of max_connections. You need to run the following command in psql.

```
SHOW max_connections;
```

To increase the max_connections, you need to run this sql command in psql.

```
ALTER SYSTEM SET max_connections = 1000;
```

Then you need to restart the postgres pod.

### Check used and free space in Postgres

```sql
SELECT
    datname AS database_name,
    pg_size_pretty(pg_database_size(datname)) AS used_space
FROM pg_database
ORDER BY pg_database_size(datname) DESC;
```

### Rotating the Postgres password

The app, worker, telemetry-writer, ingest and nginx pods get the Postgres
password from its Secret twice: as the environment variable `DATABASE_PASSWORD`, and as
a file mounted at `/etc/oneuptime/postgres/password`
(`DATABASE_PASSWORD_FILE`). An environment variable keeps the value the
container started with. The kubelet updates the file when the Secret changes,
usually within a minute or two, and OneUptime reads the file every second and
uses what it holds for each new connection. So a rotation needs no restart:

1. Change the password on the database.
2. Update the Secret: `externalPostgres.existingSecret` (by hand, or through
   External Secrets or Vault), or the chart's own Secret with `helm upgrade`.
   CloudNativePG updates its superuser Secret itself.

Connections that are already open keep working, because Postgres does not end
a session when its role's password changes. Each pod replaces them with the
new password within 10 minutes (see
[Connection lifetime](#connection-lifetime)). The Enterprise Edition's backups
and restores read the file the same way: each connection they open, and each
`pg_dump` or `pg_restore` they start, uses the password the file holds then.
Between the two steps, new connections are refused. A rotation that keeps the old password valid until
the Secret holds the new one (for example AWS Secrets Manager's
alternating-users strategy) leaves no such gap.

nginx's readiness does not depend on Postgres. The ingress keeps serving the
TLS certificates it already has on disk while Postgres is down or refuses its
password. A new nginx pod becomes ready once it has copied the certificates
from Postgres, or after five minutes if it cannot.

The chart's PgBouncer (`pgbouncer.enabled`) reads the password once, when it
starts, and keeps checking clients against that one. Restart it after you
update the Secret:

```bash
kubectl rollout restart deployment/<release>-pgbouncer
```

### Operator-managed Postgres with CloudNativePG (optional)

By default OneUptime runs Postgres as a single-replica `StatefulSet` (no
replication, failover, or built-in backups). You can instead run Postgres under
the [CloudNativePG](https://cloudnative-pg.io) operator, which adds HA
(primary + hot standbys), automated failover, rolling minor upgrades, and
scheduled volume-snapshot backups that the chart can restore.

Enabling it is a single switch. The CloudNativePG operator is **bundled** as a
chart dependency and installed together with the release. The config lives in a
self-contained, top-level `postgresOperator` object (**not** nested under
`postgresql`); `cnpg` is nested so other operators can be added later:

```yaml
# values.yaml
postgresOperator:
  cnpg:
    enabled: true # turns on the operator + an operator-managed Cluster
    instances: 3 # 1 primary + 2 hot standbys (use 1 for single node)
    imageName: "ghcr.io/cloudnative-pg/postgresql:17.4" # pin a minor version
    database: oneuptimedb
```

On a new install, `highAvailability: true` does the same with `instances: 3`,
and runs ClickHouse on its operator too
([High availability](../Public/oneuptime/docs/databases.md#high-availability)).

When `postgresOperator.cnpg.enabled` is `true`:

- The built-in `StatefulSet`, its `Service`s and `ConfigMap`s are **not**
  rendered (regardless of `postgresql.enabled`; the operator path takes
  precedence), except while `postgresOperator.cnpg.migrateFrom` moves their
  data ([below](#migrating-existing-statefulset-data-into-cloudnativepg)).
- A CloudNativePG `Cluster` named `<release>-postgresql-cnpg` is created.
- The app connects as the `postgres` superuser to the read-write service
  `<release>-postgresql-cnpg-rw` on port `5432`, using the password in the
  `<release>-postgresql-cnpg-superuser` secret (auto-generated, or set
  `postgresOperator.cnpg.postgresPassword`). The password is preserved across
  upgrades.
- The object is self-contained — `database`, `persistence`, `resources`,
  `nodeSelector`, `tolerations` and CloudNativePG `parameters` all live under
  `postgresOperator.cnpg.*`. It does not read any `postgresql.*` values.

Read the superuser password:

```
echo $(kubectl get secret --namespace "default" oneuptime-postgresql-cnpg-superuser -o jsonpath="{.data.password}" | base64 -d)
```

> **Bundled-operator caveats.** The operator is cluster-scoped and owns the
> CloudNativePG CRDs. Do **not** enable the bundled operator in more than one
> OneUptime release in the same cluster (they would fight over the CRDs/RBAC).
> Because the CRDs are installed by the chart, `helm uninstall` can remove them
> and cascade-delete every CloudNativePG `Cluster` in the cluster — back up
> first. If you already run CloudNativePG cluster-wide, do not use the bundled
> mode.

#### First install with the operator enabled: one pass

Turn the operator on and install once:

```bash
helm upgrade --install oneuptime oneuptime/oneuptime -f values.yaml \
  --set postgresql.enabled=false \
  --set postgresOperator.cnpg.enabled=true
```

How, since it used to take a step by hand first: the CloudNativePG CRDs ship as
**templates** in the bundled subchart, not in a `crds/` directory, and Helm maps
every object of a release against the API server **before** it applies any. So
on a cluster without CloudNativePG, the chart's own `Cluster` cannot be mapped in
the install that brings its CRD, and that install used to abort with
`no matches for kind "Cluster" in version "postgresql.cnpg.io/v1"`. Now, in
exactly that install, the chart renders the `Cluster` (and its `ScheduledBackup`)
into a **post-install hook** instead of the release: a Job that applies them as
soon as the operator serves them and its admission webhook answers, which Helm
waits for and then deletes (`templates/postgresql-cnpg-cluster.yaml`). They carry
Helm's ownership label and annotations, so the next `helm upgrade` takes them
into the release like any other object.

What decides it, all three at once:

- `postgresOperator.cnpg.enabled: true`, which installs the bundled operator;
- the API server does not serve `postgresql.cnpg.io/v1` yet;
- Helm renders against the cluster (it can read `kube-system`), as it does
  for Flux, which installs through Helm. Under `helm template` (Argo CD, a
  pipe into kubectl) nothing changes: the `Cluster` stays in the manifest, and
  those tools apply CRDs first themselves.

Helm waits for the Job for as long as `--timeout` allows, five minutes by
default. On a new cluster the Job waits for the operator's pod and for its own
image, which kubelet pulls after every other image of the install, so on a slow
network give the first install more time (`--timeout 15m`), above all with
`--atomic`. Without `--atomic`, a first install that timed out is finished by
running the same command again: the CRDs are served by then, so the `Cluster`
goes straight into the release. With `migrate.hook: true` the migrate Job is a
post-install hook as well, run after the one that applies the `Cluster`, and on
that second run it runs after the upgrade (`post-upgrade`), since the database
it waits for comes with the upgrade.

The previous way still works: apply the CRDs yourself first, and the install
renders the `Cluster` in the release.

```bash
helm template oneuptime oneuptime/oneuptime --set postgresOperator.cnpg.enabled=true \
| python3 -c 'import sys,re; d=sys.stdin.read().split("\n---\n"); print("\n---\n".join(x for x in d if re.search(r"^kind: CustomResourceDefinition$",x,re.M) and "cnpg.io" in x))' \
| kubectl apply --server-side -f -

# Hand the CRDs to Helm so the install can adopt them (crds.create stays true).
for c in $(kubectl get crd -o name | grep '\.postgresql\.cnpg\.io' | sed 's#.*/##'); do
  kubectl label  crd "$c" app.kubernetes.io/managed-by=Helm --overwrite
  kubectl annotate crd "$c" \
    meta.helm.sh/release-name=oneuptime \
    meta.helm.sh/release-namespace=default --overwrite
done
```

The labelling step is only needed if you keep the default
`cloudnative-pg.crds.create: true` (Helm then manages CRD upgrades for you).
With `cloudnative-pg.crds.create: false`, Helm never templates or owns the
CRDs, and you apply CRD upgrades out of band yourself.

### Replication, failover, and scaling (CloudNativePG)

When `postgresOperator.cnpg.enabled` is set, replication and failover are managed
by the operator:

- **Replication** — `postgresOperator.cnpg.instances` is the total number of
  PostgreSQL pods. `instances: 3` = 1 primary + 2 streaming hot-standby replicas.
  Scaling is online: change `instances` and `helm upgrade`.
- **Automatic failover** — if the primary becomes unhealthy the operator promotes
  a replica and re-points the `-rw` service. No application change is needed:
  OneUptime gives up a connection the old primary no longer answers on after 40
  seconds at most (`DATABASE_QUERY_TIMEOUT_MS` and 5 seconds), and goes on with
  the new one.
- **Synchronous replication** — set `postgresOperator.cnpg.synchronousReplicas: N`
  for quorum-based synchronous commits (zero data loss). Keep
  `instances >= synchronousReplicas + 2` so a single standby outage does not block
  writes. The chart refuses `N` at or above `instances` (after the scale
  profile), and `helm upgrade` warns at `instances = N + 1`. Set
  `postgresOperator.cnpg.dataDurability: preferred` to keep taking writes while
  standbys are missing, on fewer copies, instead of waiting for them.
- **Read scaling** — send read-only/reporting traffic to the
  `<release>-postgresql-cnpg-ro` service (replicas only). The OneUptime app
  writes to the `-rw` (primary) service. With more than one instance, the chart
  also points it at `-ro` (`DATABASE_READ_REPLICA_HOST`; set
  `postgresOperator.cnpg.readReplica.enabled: false` to keep every read on the
  primary): the API's counts, and the pages of timelines, feeds and logs, are
  read there while the replica is at most a second behind and no write of the
  last 5 seconds could be missed.

Inspect cluster and replication status:

```
kubectl cnpg status <release>-postgresql-cnpg
# or, without the cnpg kubectl plugin:
kubectl get cluster <release>-postgresql-cnpg -o wide
```

**Sharding is not supported** by CloudNativePG or this chart. Scale via vertical
sizing, read replicas, connection pooling, and PostgreSQL table partitioning for
very large tables. Distributed sharding requires the Citus extension (or an
operator that wraps it) — a separate architecture, out of scope here.

### Backups (CloudNativePG volume snapshots)

Enable scheduled, online volume-snapshot backups — native to CloudNativePG, with
no object store or extra components:

```yaml
postgresOperator:
  cnpg:
    enabled: true
    backup:
      enabled: true
      schedule: "0 0 3 * * *" # 6-field cron WITH seconds — 03:00 daily
      immediate: true
      volumeSnapshotClassName: "" # your CSI VolumeSnapshotClass (empty = default)
      online: true # hot snapshot, no downtime
```

This sets `spec.backup.volumeSnapshot` on the cluster and creates a
`ScheduledBackup` named `<release>-postgresql-cnpg-backup`. Requirements: a CSI
driver that supports `VolumeSnapshot`, and a `VolumeSnapshotClass` (set
`volumeSnapshotClassName`, or rely on the driver default). Volume snapshots do
**not** require WAL archiving / an object store.

Take a backup now, with the `cnpg` kubectl plugin:

```
kubectl cnpg backup <release>-postgresql-cnpg --method volumeSnapshot
```

Without `--method volumeSnapshot` the plugin asks for a backup to an object
store, which the chart does not set up, and the backup fails. Without the
plugin, create a `Backup`:

```bash
kubectl apply -n <namespace> -f - <<EOF
apiVersion: postgresql.cnpg.io/v1
kind: Backup
metadata:
  name: <release>-postgresql-cnpg-manual-$(date -u +%Y%m%d%H%M%S)
spec:
  cluster:
    name: <release>-postgresql-cnpg
  method: volumeSnapshot
EOF
```

`kubectl get backups -n <namespace>` lists the backups; one you can restore
is `completed`. Each has a `VolumeSnapshot` of the cluster's data volume
(`kubectl get volumesnapshots -n <namespace> -l cnpg.io/backupName=<backup>`).

**What a snapshot brings back.** Each snapshot is the data as it was when it
was taken. Restoring one (below) brings that moment back, and loses what was
written since: with the daily schedule above, up to a day. There is no
point-in-time recovery between snapshots: that needs continuous WAL archiving
to an object store (the
[Barman Cloud plugin](https://cloudnative-pg.io/plugin-barman-cloud/)), which
this chart does not set up.

**What deleting does.** The `Backup` objects the `ScheduledBackup` takes belong
to nothing, and neither do their `VolumeSnapshot`s: they stay when the
`ScheduledBackup` goes (`backup.enabled: false`, `helm uninstall`) and when the
cluster is deleted, until you delete them. Backups taken by earlier versions of
the chart belong to the `ScheduledBackup`: deleting it deletes those `Backup`
objects, but not their `VolumeSnapshot`s, which you can still restore with
`postgresOperator.cnpg.recovery.volumeSnapshotName`.

**Retention caveat.** CloudNativePG does **not** auto-prune volume snapshots —
`spec.backup.retentionPolicy` applies only to object-store (Barman) backups and is
deprecated. Old `Backup` and `VolumeSnapshot` objects accumulate until you
delete them, or your CSI driver's or cloud provider's snapshot lifecycle does.
To delete a backup and its snapshot:

```bash
kubectl delete volumesnapshot -n <namespace> -l cnpg.io/backupName=<backup>
kubectl delete backup -n <namespace> <backup>
```

Deleting a `VolumeSnapshot` deletes the snapshot in your storage when its
`VolumeSnapshotClass` has `deletionPolicy: Delete`.

### Restore the CloudNativePG cluster from a volume snapshot

CloudNativePG restores a snapshot only into a cluster it creates
(`bootstrap.recovery`), never into one that runs. So a restore first checks the
snapshot in a cluster of its own, next to OneUptime's, then deletes OneUptime's
cluster and creates it again from the snapshot, with
`postgresOperator.cnpg.recovery`. Everything written after the snapshot was
taken is lost, so step 4 takes a backup of the cluster as it is, to go back to.

The commands name the database `oneuptimedb` and its owner `oneuptime`, the
chart's defaults (`postgresOperator.cnpg.database` and `owner`): put yours in
their place if you changed them. Set these first, with the chart version you
run (the CHART column of `helm list -n <namespace>` shows it, as
`oneuptime-<version>`), so that no `helm upgrade` below upgrades OneUptime as
well:

```bash
RELEASE=oneuptime        # your release
NAMESPACE=oneuptime      # and its namespace
VERSION=<chart version>
CLUSTER=$RELEASE-postgresql-cnpg
```

With Argo CD or Flux, turn off automated sync for OneUptime first, and make
each `helm upgrade` below a change to your values in Git instead. Argo CD
renders the chart with `helm template`, which cannot look at the cluster, so
there the chart does not check step 6 for you; Flux installs through Helm,
which does.

1. **Pick the snapshot.** List the backups, oldest first (with Velero in the
   cluster too, write `backups.postgresql.cnpg.io` for `backups`):

   ```bash
   kubectl get backups -n $NAMESPACE --sort-by=.status.stoppedAt \
     -o custom-columns=NAME:.metadata.name,CLUSTER:.spec.cluster.name,PHASE:.status.phase,TAKEN:.status.stoppedAt
   ```

   Pick the last `completed` backup of `$CLUSTER` taken before what you are
   undoing, and check that its snapshot is ready to use (`READYTOUSE` is
   `true`):

   ```bash
   BACKUP=<backup>
   kubectl get volumesnapshots -n $NAMESPACE -l cnpg.io/backupName=$BACKUP
   ```

   A snapshot whose `Backup` is gone (`kubectl get volumesnapshots -n
   $NAMESPACE` lists them all) is restored by its own name: in step 2, put
   this in place of `backup:` and its `name:`, and in steps 7 and 9, write
   `postgresOperator.cnpg.recovery.volumeSnapshotName` for
   `postgresOperator.cnpg.recovery.backupName`:

   ```yaml
   volumeSnapshots:
     storage:
       name: <volume snapshot>
       kind: VolumeSnapshot
       apiGroup: snapshot.storage.k8s.io
   ```

2. **Check the snapshot in a cluster of its own.** Restore it into a second
   cluster, next to OneUptime's, which keeps running. Give it the same image
   (`postgresOperator.cnpg.imageName`), a size no smaller
   (`postgresOperator.cnpg.persistence.size`), and the same storage class if
   you set one (`storageClass:` under `storage:`):

   ```bash
   kubectl apply -n $NAMESPACE -f - <<EOF
   apiVersion: postgresql.cnpg.io/v1
   kind: Cluster
   metadata:
     name: $RELEASE-postgresql-check
   spec:
     instances: 1
     imageName: ghcr.io/cloudnative-pg/postgresql:17
     storage:
       size: 25Gi
     bootstrap:
       recovery:
         backup:
           name: $BACKUP
         database: oneuptimedb
         owner: oneuptime
   EOF
   kubectl wait --for=condition=Ready cluster/$RELEASE-postgresql-check -n $NAMESPACE --timeout=30m
   ```

   Then look at its data, and at OneUptime's, to see how much the snapshot
   misses:

   ```bash
   CHECK_QUERY='SELECT (SELECT count(*) FROM "User") AS users, (SELECT count(*) FROM "Project") AS projects, (SELECT count(*) FROM "Monitor") AS monitors, (SELECT max("updatedAt") FROM "Monitor") AS last_monitor_change'
   for cluster in $RELEASE-postgresql-check $CLUSTER; do
     primary=$(kubectl get cluster $cluster -n $NAMESPACE -o jsonpath='{.status.currentPrimary}')
     kubectl exec -n $NAMESPACE $primary -c postgres -- psql -d oneuptimedb -c "$CHECK_QUERY"
   done
   ```

   If it is not the data you want, delete the check cluster
   (`kubectl delete cluster $RELEASE-postgresql-check -n $NAMESPACE`) and try
   another snapshot. Otherwise keep it until step 10: until then, it is a second
   copy of the snapshot's data.

3. **Stop OneUptime.** `deployment.disableDeployments` stops OneUptime's pods
   and keeps its databases running:

   ```bash
   helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION \
     --reset-then-reuse-values --set deployment.disableDeployments=true
   ```

4. **Back up the cluster as it is**, to go back to if the restore is not what
   you need:

   ```bash
   kubectl apply -n $NAMESPACE -f - <<EOF
   apiVersion: postgresql.cnpg.io/v1
   kind: Backup
   metadata:
     name: $CLUSTER-before-restore
   spec:
     cluster:
       name: $CLUSTER
     method: volumeSnapshot
   EOF
   kubectl wait --for=jsonpath='{.status.phase}'=completed backup/$CLUSTER-before-restore -n $NAMESPACE --timeout=30m
   ```

5. **Keep the cluster's volumes when it is deleted.** Deleting the cluster
   deletes its volumes, and on some storage a snapshot is kept inside the volume
   it was taken from, and goes with it. Set the volumes to be kept:

   ```bash
   for pv in $(kubectl get pvc -n $NAMESPACE -l cnpg.io/cluster=$CLUSTER -o jsonpath='{.items[*].spec.volumeName}'); do
     kubectl patch pv $pv -p '{"spec":{"persistentVolumeReclaimPolicy":"Retain"}}'
   done
   ```

6. **Delete OneUptime's cluster**, and wait until its pods and volume claims
   are gone:

   ```bash
   kubectl delete cluster $CLUSTER -n $NAMESPACE
   kubectl get pods,pvc -n $NAMESPACE -l cnpg.io/cluster=$CLUSTER
   ```

   Run the last command again until it prints `No resources found`.

7. **Create the cluster again from the snapshot:**

   ```bash
   helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION \
     --reset-then-reuse-values --set postgresOperator.cnpg.recovery.backupName=$BACKUP
   kubectl wait --for=condition=Ready cluster/$CLUSTER -n $NAMESPACE --timeout=30m
   ```

   The chart refuses `recovery` while the cluster, or its volume claims, are
   still there (CloudNativePG would restore nothing), and when the backup is
   not `completed` or its snapshot is not there. With more than one instance,
   the standbys are copied from the restored primary before the cluster is
   ready. The `postgres` password is set from the chart's Secret again, so
   OneUptime connects as before.

8. **Check the data, and clear the permissions OneUptime cached.** Run the
   query from step 2 on the restored cluster: it should show what the check
   cluster shows. Then clear the permissions OneUptime caches in Valkey: built
   from the data before the restore, they would keep someone the restored data
   no longer lets in, and lock out someone it puts back, for up to a day. From
   a checkout of this repository:

   ```bash
   kubectl exec -i -n $NAMESPACE $RELEASE-valkey-0 -c valkey -- sh -s < Scripts/Install/ClearPermissionCaches.sh
   ```

   With a Valkey of your own (`externalValkey`), delete those keys there: each
   key that starts with `project-permissions-`, and each `user-<user id>` key.

9. **Start OneUptime again, and remove `recovery`:** it changes nothing in a
   running cluster, but a cluster created again later would start from that
   snapshot too. The upgrade runs OneUptime's migrations first, which bring a
   snapshot of an older version up to date:

   ```bash
   helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION \
     --reset-then-reuse-values --set deployment.disableDeployments=false \
     --set postgresOperator.cnpg.recovery.backupName=
   ```

   Sign in and check your projects and monitors, and **OneUptime Health** in
   the Admin Dashboard.

10. **Clean up**, once OneUptime runs as you expect. Delete the check cluster,
    and the volumes step 5 kept: `Released`, with the claim
    `$NAMESPACE/$CLUSTER-<n>` (the restored cluster's are `Bound`: keep those).
    Setting a kept volume back to `Delete` deletes it and its storage:

    ```bash
    kubectl delete cluster $RELEASE-postgresql-check -n $NAMESPACE
    kubectl get pv | grep Released | grep "$NAMESPACE/$CLUSTER-"
    kubectl patch pv <pv> -p '{"spec":{"persistentVolumeReclaimPolicy":"Delete"}}'
    ```

    Keep `$CLUSTER-before-restore` until you are sure you will not go back:
    to go back, restore it the same way, from step 3.

### Migrating existing StatefulSet data into CloudNativePG

Turning on `postgresOperator.cnpg.enabled` bootstraps a **fresh, empty**
cluster — it does **not** copy data from the existing standalone `StatefulSet`
(different PVC ownership, a `pgdata` sub-directory layout, and a different runtime
UID mean there's no supported in-place PV hand-off). On an install whose data is
there, set `postgresOperator.cnpg.migrateFrom: standalone` with it: the first
upgrade installs the operator and keeps OneUptime on the `StatefulSet`, and the
second (`migrateStep: cutover`) copies the data into the new cluster with
`pg_dump`/`pg_restore`, checks the row counts, and switches OneUptime over. The
guide to that, and to moving the data by hand (operator-native logical import,
`pg_basebackup`, and manual `pg_dump`/`pg_restore`, plus quiescing,
verification, rollback, and cleanup), lives in its own doc:

➡️ **[Migrating PostgreSQL: Standalone → CloudNativePG Operator](./MigratePostgresStandaloneToOperator.md)**

### Connection pooling with PgBouncer (optional)

Every OneUptime process that talks to Postgres (the `app`, the `worker`, and the
`nginx`/ingress gateway) keeps its own PostgreSQL pool — up to
`DATABASE_MAX_OPEN_CONNECTIONS` (default **50**) server connections per pod. With
HPA/KEDA autoscaling, the fleet can open far more connections than Postgres's
`max_connections` (the chart default is **500**). On a **managed/external**
Postgres (RDS, Cloud SQL, Aurora, Neon, Azure) you usually cannot raise
`max_connections` without paying for a bigger instance — so a pooler is the
cleaner fix.

The chart ships an **opt-in PgBouncer** that is _orthogonal_ to the Postgres
backend: enable it and it fronts whichever backend is active — the built-in
`postgresql` StatefulSet, the `postgresOperator` CNPG cluster, **or**
`externalPostgres`. The `app`/`worker`/`nginx` pods then connect to the pooler
instead of directly to the database.

```yaml
pgbouncer:
  enabled: true
  poolMode: transaction # default; multiplexes idle clients → fewer backend connections
  defaultPoolSize: 400 # max in-flight transactions to the backend (< max_connections)
  maxDbConnections: 450 # hard ceiling on total backend connections
```

For a **managed Postgres**, point the chart's `externalPostgres.host`/`.port` at
the database as usual and turn the pooler on. If your provider already offers a
managed pooled endpoint (RDS Proxy, Neon `-pooler`, Supabase Supavisor), you can
instead just point `externalPostgres.host` at that endpoint and leave
`pgbouncer.enabled: false`.

**Prepared statements.** OneUptime prepares its statements under names, so a
pooler in transaction mode has to keep them. The chart's PgBouncer does. One of
your own does from 1.21 on, with `max_prepared_statements` above 0: its default
is 200 from 1.24 on, and 0 before. Ask your provider the same of a managed
pooled endpoint. Behind a pooler that keeps none, a pod does not become ready,
and its log says `the connection pooler in front of it does not keep prepared
statements`, with what to set: the pods of the release before serve meanwhile.
The Node.js releases, before 18.8.0, ran behind such a pooler.

**The connections that stay one session.** Each pod that runs background jobs
hears of new jobs on one connection of its own (`LISTEN`), and the migrations
hold their locks on one. Transaction mode gives a client no session to keep, so
the chart's PgBouncer hands these out under a second name of the database,
`oneuptime_session`, whatever `poolMode` says. In front of a pooler of your own,
or a managed pooled endpoint, in transaction mode, give the database's own
address too:

```yaml
externalPostgres:
  host: pooled.example.com # what the app's statements go through
  direct:
    host: postgres.example.com # PostgreSQL itself
    port: 5432 # the default
```

The user, password, database and TLS settings are those of
`externalPostgres`, and it takes one connection for each pod that runs
background jobs. A pooler that has whole sessions on another port of the same
host, as Supavisor does, needs `direct.port` alone. Without any of this each job
starts up to 10 seconds late, and the worker's log says `Queue workers do not
hear of new jobs`, with what to set.

**TLS.** When fronting an `externalPostgres` with `ssl.enabled: true`, the
app→pooler hop is in-cluster plaintext and PgBouncer originates TLS to the
backend. `server_tls_sslmode` defaults to `verify-full` when
`externalPostgres.ssl.verify` is on, checking the certificate against
`externalPostgres.ssl.ca` (or its `existingSecret`) when provided, and to
`require`, which encrypts without checking it, when it is off. Override with
`pgbouncer.serverTls.sslmode`. The migrate Job connects to the backend
directly, with the app's TLS settings. See
[TLS to a database of yours](../Public/oneuptime/docs/databases.md#tls-to-a-database-of-yours).

**Sizing.** In the default **transaction** mode, idle client connections hold no
backend connection, so the pooler reduces the connection count on its own — just
keep `defaultPoolSize` at/below your backend headroom; you do **not** need to
shrink the per-pod pools. In **session** mode, each client connection pins a
backend connection for its whole session, so to actually _reduce_ backend
connections you must also lower the per-pod pool. Set it globally with
`deployment.databaseMaxOpenConnections`, or per service with
`app.databaseMaxOpenConnections` / `worker.databaseMaxOpenConnections` /
`nginx.databaseMaxOpenConnections` (a service value overrides the global;
unset = the app's built-in default of 50). The `worker` is usually the one to
lower, since it fans out widest under KEDA.

```yaml
deployment:
  databaseMaxOpenConnections: 20 # global default for app/worker/nginx pods
worker:
  databaseMaxOpenConnections: 10 # worker fans out widest — keep its pool small
```

### How a pod shares its connections

A pod's pool is first come, first served, and an `app` pod running the queue
workers (the default, `worker.enabled: false`) used to let up to
`TELEMETRY_CONCURRENCY` + `WORKER_CONCURRENCY` jobs (200) and every probe
worker's scheduling requests fill it: when the database slowed down, a sign-in
queued behind them until `DATABASE_CONNECTION_TIMEOUT_MS` ran out. Background
work now gets bounded shares of the pool, and requests always have the rest:

| Work | Bound in each pod | Default (pool of 50) | Setting |
| --- | --- | --- | --- |
| Probe scheduling: every request a probe makes for work (`/monitor/list`, `/probe/network-device/list`, discovery scans, device diagnostics, packet captures, VMware and OpenStack collections and checks, Data Security and Data Observability), and the pending counts | Requests running at once (about one connection each), shared fairly among the probes asking: a probe alone may use them all | 10 (a fifth of the pool) | `PROBE_SCHEDULING_MAX_CONCURRENT_REQUESTS` (`app.probeSchedulingMaxConcurrentRequests`) |
| Test Monitor runs handed to probes (`/monitor-test/list`), in a lane of their own, so they never wait behind the monitors | Requests running at once | 2 (1 on a pool of fewer than 30) | `PROBE_SCHEDULING_MAX_CONCURRENT_MONITOR_TEST_REQUESTS` (`app.probeSchedulingMaxConcurrentMonitorTestRequests`) |
| Queue jobs, in a pod that also serves requests | Connections held at once | 28 (the pool less a fifth kept for requests and less probe scheduling's two lanes) | `DATABASE_MAX_QUEUE_JOB_CONNECTIONS` (`app.databaseMaxQueueJobConnections`) |
| Requests | Always at least what the others leave | 10, plus whatever the others are not using | - |

Probe scheduling past its bound waits up to 5 seconds without a connection,
in its lane's queue, then is answered busy: a probe that reads a 429 from
that request (it declares
`retryWhenBusy` for the monitor, monitor test and network device lists, and
`retryAllWorkWhenBusy` for the rest) gets one, with `Retry-After: 10`; an
older probe gets an empty batch. Both ask again later, and lose nothing:
nothing was claimed, so it stays due. A packet capture list is answered with
the captures to stop, and the probe's running captures still count as heard
from. What probes report back - results, collections, captures - is never
held to the bound. A pending count the server cannot make in time is
the last count made for that probe in the last 15 minutes, never 0, so KEDA
does not scale probes down for a busy server. A pod takes no more queue jobs
than its share has connections for, less the two the queue itself uses: a job
past that stays in its queue, where another pod may take it. A job that needs
a second connection asks the pool for it as a request does, and fails after
`DATABASE_CONNECTION_TIMEOUT_MS`. The Node.js releases let a job wait longer
(`DATABASE_QUEUE_JOB_CONNECTION_TIMEOUT_MS`, which nothing reads since
18.8.0), as a pod ran far more jobs at once than it had connections for. Raise
`DATABASE_CONNECTION_TIMEOUT_MS` through `extraEnv` when jobs fail for want
of a connection.

How full the probe scheduling lanes are, on every `app` pod together - the
requests waiting for a slot, how long they waited, how many were answered
busy, how late monitors were handed out and how long Test Monitor runs
waited - is at `/metrics/probe-scheduling` on the app's port: see "Running
many monitors" in
[the production checklist](../Public/oneuptime/docs/production-checklist.md#running-many-monitors).

Worker pods (`worker.enabled: true`) set `RECEIVES_INGRESS_TRAFFIC=false`:
they serve no requests and no probes, so their jobs keep the whole pool. That
split is the answer for a large install; the shares are what keep a single
`app` deployment usable when its database is slow.

**Troubleshooting — "unsupported startup parameter".** If the app's log says
PostgreSQL refused it with `unsupported startup parameter: options` and
PgBouncer logs `closing because: unsupported startup parameter`, the app is
sending a libpq startup parameter PgBouncer isn't told to accept. The app sends
its session settings in `options`: `statement_timeout`
(`DATABASE_STATEMENT_TIMEOUT_MS`, 30 seconds by default), `lock_timeout`
(`DATABASE_LOCK_TIMEOUT_MS`, 3 seconds), `idle_in_transaction_session_timeout`
(`DATABASE_IDLE_IN_TRANSACTION_TIMEOUT_MS`, a minute), `idle_session_timeout`
(`DATABASE_IDLE_SESSION_TIMEOUT_MS`, 5 minutes, PostgreSQL 14 or later; the
connection that hears of new jobs and the one that holds a migration's lock
stay open),
`tcp_keepalives_idle` (`DATABASE_KEEPALIVE_INITIAL_DELAY_MS`, 10 seconds) and
`jit=off` (`DATABASE_DISABLE_JIT`), each unless set to `0` or `false`, as the
Node release did (#14725). `options` must be in
`pgbouncer.ignoreStartupParameters` (it is by default). PgBouncer accepts and
_ignores_ it (does not forward it to the backend), so the backend applies no
`statement_timeout` to the app's statements unless one is set there (see
[Statement timeout behind the pooler](#statement-timeout-behind-the-pooler)).

**Pool mode and migrations.** Runtime traffic uses no session-level Postgres
features but prepared statements and the connection that hears of new jobs, so
either pool mode is safe for it (both above). The migrations do use one. With
`migrate.enabled: true` (the default) that does not matter: the migrate Job
connects to Postgres directly, and the runtime pods apply no migrations. With
`migrate.enabled: false` every replica applies them when it starts, through
the pooler, and replicas that start together take turns: the schema
migrations, the startup migrations and the data migrations each hold a
**session-level** Postgres advisory lock. Transaction pooling runs a client's
statements on different backends, where such a lock does not hold, so the
chart refuses `migrate.enabled: false` unless `pgbouncer.poolMode: session`.
Data migrations are still written to be safe to run twice: one that fails
partway runs again from the start.

#### Statement timeout behind the pooler

When the app stops waiting for a statement (`DATABASE_QUERY_TIMEOUT_MS`, 35 seconds by default; `DATABASE_STATEMENT_TIMEOUT_MS + 5000` when unset, `0` disables it) it cancels it on the database from a second connection, waits up to 5 seconds for PostgreSQL's answer (or returns `Query read timeout`), and closes its connection instead of returning it to the pool. A transaction the statement was part of is rolled back with that connection, so a write the app reported as failed is never committed later by the next request to borrow the connection.

A cancel cannot reach the database once the connection to it is gone - a network partition, a pooler restarting. Only the backend's `statement_timeout` (`DATABASE_STATEMENT_TIMEOUT_MS`, 30 seconds by default) ends such a statement. Behind PgBouncer - the chart's, or a managed pooled endpoint that drops startup parameters too - the per-connection `statement_timeout` request never reaches PostgreSQL, so set it on the role the app connects as:

```sql
-- The role and database the app connects with: postgres and oneuptimedb for
-- the chart's own Postgres, your own for an externalPostgres.
ALTER ROLE "postgres" IN DATABASE "oneuptimedb" SET statement_timeout = '30s';
```

New backend connections pick it up; PgBouncer opens them as it needs them, or
restart PgBouncer to start over. A connection that sends its own
`statement_timeout` keeps it. The migration Job connects directly and sends
none, so the role's setting holds its statements too, as the app's own timeout
held them before 18.8.0. A `psql` session for long manual work under that role
can lift it with `SET statement_timeout = 0`.
Moving the chart's PostgreSQL onto CloudNativePG keeps the setting: the move
copies the database's and its roles' settings
([MigratePostgresStandaloneToOperator.md](./MigratePostgresStandaloneToOperator.md#what-does-not-come-along)).

#### Statements queued in the pooler

PgBouncer cannot cancel a statement still waiting in its own queue for a free
server connection: it drops a cancel for it, and the statement runs once a
connection comes free - however long after whoever sent it stopped waiting for
it. So the chart's PgBouncer gives up on a queued statement first:
`pgbouncer.queryWaitTimeoutSeconds` (PgBouncer's `query_wait_timeout`, 30
seconds by default, below the app's 35) answers it with `query_wait_timeout`, and it never runs.
PgBouncer's own default is 120 seconds; `0` lets a statement wait for ever.
With your own PgBouncer, or a managed pooled endpoint, set its
`query_wait_timeout` the same way.

```yaml
pgbouncer:
  enabled: true
  queryWaitTimeoutSeconds: 30
```

#### Connection lifetime

Every pod replaces each of its Postgres connections once it is 10 minutes old
(`DATABASE_CONNECTION_MAX_LIFETIME_MS`, `600000` by default, as the Node release's; `0` keeps them):
right away when the connection is idle, otherwise as soon as the statement or
transaction using it is done - never in the middle of one. Without it, the
connections a busy pod opens at boot stay open for as long as the pod runs. A
PgBouncer or Postgres replica added later then only ever gets the connections
opened after it came up, and the Kubernetes agent's eBPF instrumentation - which
ties a query to the request that ran it through the connection, and learns a
connection only when it sees it opened - cannot place the queries of a pod that
started before the agent attached to it, or that was running when the agent
restarted. Replacing a connection costs one new connection, once per
connection every 10 minutes. A connection idle for 30 seconds is closed
(`DATABASE_IDLE_TIMEOUT_MS`, `30000` by default; `0` keeps it), so a pod
holds the connections it uses, not the most it ever opened. Releases 18.8.0
up to this one kept an idle connection 10 minutes and replaced one at 30.

#### JIT compiling behind the pooler

Postgres compiles a statement to machine code once its estimated cost passes
`jit_above_cost`, and the reads behind incident and alert rules pass it even on
empty tables: on Postgres 15 each spent 170-270 ms compiling, against 4 ms to
plan and run it, and seven run for every incident or alert created. Creating
incidents and alerts kept 3.7 to 4.8 cores of Postgres busy with JIT on, and
0.7 to 0.8 with it off. The app turns JIT off on its own connections, with
`jit=off` in the `options` startup parameter, unless `DATABASE_DISABLE_JIT=false`
(as the Node release did; releases 18.8.0 up to this one sent it only when set
to `true`). PgBouncer drops that parameter, so the chart's
own Postgres has `jit = off` in its configuration
(`postgresql.primary.configuration`, `postgresOperator.cnpg.parameters`). For
an `externalPostgres`, set it on the database:

```sql
ALTER DATABASE "oneuptimedb" SET jit = off;
```

### Transaction mode (real connection reduction)

Session mode caps and reuses connections but does **not** multiplex idle ones —
each open client connection still pins a backend connection. **Transaction mode**
returns a backend connection to the pool after every transaction, so thousands of
mostly-idle client connections share a small set of backend connections. That's
the mode to use when you actually want to _reduce_ the connection count Postgres
holds.

Transaction mode is safe here **once migrations no longer run on the pooled
runtime pods** — which is already the default, because `migrate.enabled` is
`true`. So enabling transaction mode is just one change:

```yaml
pgbouncer:
  enabled: true
  poolMode: transaction
# migrate.enabled is true by default — schema + data migrations run in a
# dedicated one-shot Job, not on the pooled runtime pods.
```

With `migrate.enabled: true` (the default), the app/worker/nginx pods are gated
off (`RUN_DATABASE_MIGRATIONS_ON_BOOT=false`) and a Job (`packages/App/Migrate.ts`) runs
migrations once, connecting **directly** to the backend (bypassing PgBouncer).
Migrations therefore run exactly once per release, on an unpooled connection.

Notes on the migration Job:

- **Deploys do not block by default** (`migrate.hook: false`): the migration Job
  runs as a regular async Job for both install and upgrade, so `helm` returns
  immediately and pods roll while migrations run in the background.
- **New pods wait for the schema migrations their code needs.** A runtime pod
  does not start on a schema older than its code: `PostgresDatabase.connect()`
  reads which of the code's migrations the database has not recorded, and
  waits until the Job has applied them before the rest of its boot (see
  [New pods and pending schema migrations](#new-pods-and-pending-schema-migrations)).
  The pod is not ready meanwhile, so the old pods keep serving, and it carries
  on within five seconds of the last one committing. (In 14.0.13 the new worker
  pods started on the old schema: every monitor query selected
  `Monitor."isArchived"` before `AddArchiveToMoreResources` had added it, and no
  monitor was processed until it had.) Keep migrations _backward-compatible_ all
  the same (the expand/contract pattern): the **old** pods serve on the **new**
  schema until they are replaced.
- **Fresh installs with `migrate.hook: false`:** the pods likewise wait for the
  Job to create the schema, instead of crash-looping on an empty database.
  While the database itself is still starting, each app, worker,
  telemetry-writer and ingest pod waits for it, and for Valkey and ClickHouse
  (an ingest pod, for Valkey only), in its own process, for as long as they
  take, instead of restarting. It is
  live meanwhile and not ready, and its log says each round which one it waits
  for, why, and what to check. The nginx pod's certificate sidecar connects
  until the database answers, and nginx serves meanwhile. Set
  `DATASTORE_BOOT_WAIT_TIMEOUT_MS` in `extraEnv` to make a pod exit after that
  many milliseconds instead. A pod whose image is older than 18.5.0 (Iron
  Bank's, until it publishes 18.5.0) exits instead, so it waits for the
  database in an init container (`wait-for-postgres`) first, for up to five
  minutes. The Job's own init container waits for the
  database first, for as long as it takes, so a slow first-time cluster
  bootstrap may need a longer `helm upgrade --install --timeout`.
- Finished async Jobs auto-clean after `migrate.ttlSecondsAfterFinished` (default
  1 day).
- Alternatively, run migrations as a **separate step** before the deploy (e.g.
  `helm template` the Job and `kubectl apply` it, or a CI stage) and keep the
  app deploy itself migration-free.
- Set `migrate.enabled: false` to restore the legacy "every pod migrates on
  boot" model, the same path docker-compose uses. Replicas that boot together
  take turns: the schema step, the startup migrations and the data migrations
  each hold a Postgres advisory lock (`Postgres/SchemaMigrationRunnerLock.ts`,
  `Workers/Utils/StartupMigration.ts`, `Workers/Utils/DataMigration.ts`). A
  replica that finds the schema step's lock held logs "Waiting for another
  OneUptime process to finish the schema migrations" every 30 seconds, for at
  most 15 minutes, then applies whatever is still pending, usually nothing.
  The lock is a session's, so behind PgBouncer this needs
  `pgbouncer.poolMode: session`: the chart refuses transaction mode with it.
  What the Job adds is one runner per release, with its DDL off the pooled
  runtime connections.
- Through the pooler the server-side `statement_timeout` GUC is dropped (as in
  session mode); the app still cancels a statement on its side after
  `DATABASE_QUERY_TIMEOUT_MS`, and setting `statement_timeout` on the app's
  database role backs that up when a cancel cannot reach the database (see
  [Statement timeout behind the pooler](#statement-timeout-behind-the-pooler)).

### New pods and pending schema migrations

With the migrate Job owning migrations, a runtime pod (app, worker,
telemetry-writer, nginx) waits at boot for the schema migrations its code
needs; see the notes above for why. Its log says so once a minute, whatever
`logLevel` is, with the migrations it waits for.

#### How long a new pod waits

`migrate.runtimeWaitTimeoutSeconds` (default `900`, rendered as
`DATABASE_MIGRATION_WAIT_TIMEOUT_MS`). When it runs out, the pod exits with an
error naming the migrations still missing, is restarted, and waits again: it
never serves on the older schema. Look at the migrate Job then
(`kubectl logs job/<release>-migrate-<revision>`), which has failed or is still
retrying a migration that cannot get its locks. The chart's diagnostic
script, `./diagnose.sh`, says which: a migrate Job that failed, or has run for
more than 15 minutes, with its log's last lines, and each Deployment whose new
pods wait, with the images of its new and old ReplicaSets.

Once the schema is there, the pod also waits, within what is left of that
time, for the ClickHouse schema of its release, which the migrate Job syncs
right after the schema migrations: while the Job's run of its release (on the
Admin Dashboard's **OneUptime Health > Migrations** page) has not got past
that step, and its heartbeat is less than two minutes old. When the time runs
out, it starts anyway and says so: until the sync is through, what the release
adds to ClickHouse, such as a table or a column, fails, and the Migrations
page lists what the sync could not do.

A waiting pod has not started, so its startup probe fails until the wait ends,
and Kubernetes runs no liveness or readiness probe before the startup probe
passes. The startup probe kills the pod after about `startupProbe.periodSeconds
x (startupProbe.failureThreshold - 1)`, 17 minutes by default. Keep the wait
below that, with room for the rest of the boot, so a pod gives up by itself
with that error instead of being killed and backed off; the install notes warn
when it is not. With `startupProbe.enabled: false` the liveness probe kills a
waiting pod after about two minutes. `0` turns the wait off: pods start on the
schema as found, as they did before.

#### What the wait costs during an upgrade

- **Capacity.** A rolling update replaces old pods as new ones become ready,
  but removes up to `maxUnavailable` of them (25% of the replicas, rounded
  down) straight away. While the migrations run, that share of capacity is
  gone. Set `deployment.updateStrategy.rollingUpdate.maxUnavailable: 0` to keep
  every old pod until its replacement is ready.
- **Progress deadline.** A rollout whose pods wait longer than
  `progressDeadlineSeconds` (10 minutes) is marked `ProgressDeadlineExceeded`:
  `kubectl rollout status` fails and Argo CD shows the application Degraded,
  though the rollout carries on once the migrations are in.
- **`helm upgrade --wait` / `--atomic`** wait for the new pods to be ready, so
  they now last until the schema migrations are applied: size `--timeout` for
  them. `--wait` does not wait for the Job itself (data migrations included)
  unless you add `--wait-for-jobs`. An `--atomic` deploy that runs out of time
  rolls back, and deletes the migrate Job mid-run.

#### Why `migrate.hook` stays `false` by default

`migrate.hook: true` runs the Job as a Helm hook (`post-install` on install,
`pre-upgrade` on upgrade): `helm upgrade` applies every migration before it
touches a Deployment. On an upgrade that brings the database the Job connects
to (the second run of a one-pass CloudNativePG install, or a switch to the
Altinity operator's ClickHouse) it is `post-upgrade` instead: Helm runs every
`pre-upgrade` hook before it applies the release, so the Job would wait for
that database until Helm's timeout. It complements the wait, but it is not the
default:

- It blocks the whole deploy on the whole Job, data migrations included (they
  can be long backfills), within Helm's `--timeout` of 5 minutes by default.
  One schema migration alone may retry its locks for 10 minutes, as in
  14.0.13. A Job that outlasts the timeout fails the release, so turning it on
  for every existing install would turn routine upgrades into failed ones.
- It does not cover what the wait covers. A `post-install` hook runs after the
  release's pods exist, so a fresh install is not protected. Argo CD renders the
  chart with `helm template`, where every sync is an install, so the Job is
  always a `post-install` hook there, which Argo CD runs as a PostSync hook,
  after the new pods are Healthy. `helm upgrade --no-hooks`, or a rollout
  started by anything other than Helm, skips it.
- With the wait, the async Job gives the same guarantee (no pod serves on an
  older schema) and the new pods are scheduled, pull their image and boot while
  it migrates, so the rollout finishes sooner.

What the hook buys: no old pod is replaced until the migrations have succeeded,
so there is no capacity dip and no progress deadline to watch, and a failed
migration fails the deploy before any pod rolls. Choose it, with a `--timeout`
sized for your migrations, if that matters more to you than a non-blocking
deploy.

Because a `post-install` hook runs only after the release's pods exist (and,
under `helm install --wait` or Argo CD, only once they are ready), pods that
waited for it would wait for each other. So with `migrate.hook: true` the pods
of an install do not wait (`DATABASE_MIGRATION_WAIT_TIMEOUT_MS=0`), nor do
those of an upgrade whose Job runs `post-upgrade`; the pods of any other Helm
upgrade keep the wait, which finds the `pre-upgrade` hook's work done.

### Run the migrations again

The migrate Job runs the migrations once for each `helm upgrade`, and the
runtime pods skip them (`RUN_DATABASE_MIGRATIONS_ON_BOOT=false`), so
restarting a pod does not run a failed or unfinished migration again. A data
migration that fails does not stop the new pods, which wait for the schema
migrations only: they serve, and the **OneUptime Health** page of the Admin
Dashboard (and `./diagnose.sh`) names the migration, its error and these
commands, with your release and namespace. Read the Job's log, fix what it
names, then delete the Job and upgrade the release again with the values and
the chart version it runs:

```bash
kubectl logs -n <namespace> -l app=<release>-migrate --prefix --tail=-1
kubectl delete job -n <namespace> -l app=<release>-migrate
helm upgrade <release> oneuptime/oneuptime -n <namespace> --version <chart version> --reset-then-reuse-values
```

`helm list -n <namespace>` shows the release and its chart, such as
`oneuptime-18.4.0` for version `18.4.0`. Deleting the Job first is what makes
this work with `migrate.gitopsSafeNaming`, whose Job keeps its name until the
image or the chart version changes: Helm creates the missing Job again. Under
Argo CD, delete the Job and sync. With `migrate.enabled: false` the pods run
the migrations as they start: restart them instead
(`kubectl rollout restart deployment -n <namespace> <release>-app`).

### Schema migrations and busy tables

A schema migration needs strong table locks (`ALTER TABLE` takes `ACCESS
EXCLUSIVE`), and Postgres grants locks in queue order: a DDL statement waiting
for one long transaction blocks every query that arrives on that table after
it, plain `SELECT`s included. 14.0.13's `ALTER TABLE "Monitor"` did exactly
that, and monitors stopped being processed while it waited.

The migration Job (and any process with `RUN_DATABASE_MIGRATIONS_ON_BOOT`
left on) therefore runs schema migrations on a connection of their own where
a statement of a migration that runs in a transaction waits at most
`DATABASE_MIGRATION_LOCK_TIMEOUT_MS` (2 seconds by default) for a lock. A
migration that runs out is rolled back - releasing everything it held - and
retried, backing off from one second to thirty, until it gets through or
`DATABASE_MIGRATION_LOCK_RETRY_TIMEOUT_MS` passes for that migration; then the
Job fails, and its log names the oldest open transactions in the database and
the tables they hold, which is usually the culprit (a report, a backup, a
session left idle in a transaction). A migration that runs outside a
transaction (`CREATE INDEX CONCURRENTLY`) waits as long as it takes: one cut
short would leave an invalid index behind. Meanwhile its log says, whatever
`logLevel` is, each migration as it starts and is done, and every 30 seconds
while one runs longer, whether it is waiting for a lock: with
`DATABASE_MIGRATION_LOCK_TIMEOUT_MS` at `0`, which session holds it.

| Variable | Default | |
| --- | --- | --- |
| `DATABASE_MIGRATION_LOCK_TIMEOUT_MS` | `2000` | Longest lock wait of one migration statement, as the Node release's; `0` waits without limit. Keep it below `DATABASE_LOCK_TIMEOUT_MS` (3 seconds by default), so app queries queued behind a migration are delayed, not failed. |
| `DATABASE_MIGRATION_LOCK_RETRY_TIMEOUT_MS` | `600000` | With a lock wait set, how long one migration keeps being retried. `0` never retries. |

Set them for the Job alone with `migrate.extraEnv`. Data migrations still run
on the app's own pool, as before.

Bounding the wait does not bound how long a migration *holds* a lock once it
has it. Index builds and foreign keys on tables that already hold data are
therefore written with `OnlineDdl` (`CREATE INDEX CONCURRENTLY`, and `NOT
VALID` followed by `VALIDATE CONSTRAINT`), which do not block reads or writes;
see `packages/Common/Server/Infrastructure/Postgres/OnlineDdl.ts`.
