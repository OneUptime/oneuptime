# Migrating PostgreSQL: Standalone → CloudNativePG Operator

This guide moves an existing OneUptime install from the built-in
**standalone PostgreSQL `StatefulSet`** to the **operator-managed** PostgreSQL
provided by the bundled [CloudNativePG](https://cloudnative-pg.io) (CNPG)
operator. The chart does it in two upgrades
([below](#the-chart-moves-it-two-upgrades)); the manual options further down
are for special cases.

> **Why migrate?** The standalone deployment is a single replica — no
> replication, no automatic failover, no built-in backups. The operator adds
> streaming replication (primary + hot standbys), automatic failover, rolling
> minor upgrades, a read-only service, and scheduled volume-snapshot backups.
> See [Postgres.md](./Postgres.md) for the operator's day-2 operations.

> **The one fact that drives this whole guide:** turning the operator on by
> itself bootstraps a **fresh, empty** cluster. It does **not** adopt the
> standalone's PersistentVolume in place (different PVC ownership, a `pgdata`
> sub-directory layout, and a different runtime UID). The data has to be copied
> over, and the chart refuses to switch an install whose data is still in the
> `StatefulSet` until it has been (`allowDatabaseLayoutChange` lets one upgrade
> through on purpose).

---

## The chart moves it: two upgrades

Replace `<release>` with your Helm release name (e.g. `oneuptime`) and
`<namespace>` with its namespace. The commands below reuse the values the
release has (`--reset-then-reuse-values`); if you keep your values in a file,
set the same values there and pass the file instead.

**1. Install the operator, and keep OneUptime where it is:**

```bash
helm upgrade <release> oneuptime/oneuptime --namespace <namespace> --reset-then-reuse-values \
  --set postgresOperator.cnpg.enabled=true \
  --set postgresOperator.cnpg.migrateFrom=standalone
```

This installs CloudNativePG (its CRDs come with it) and the superuser Secret of
the new cluster. The standalone `StatefulSet`, its `Service`s and `ConfigMap`s
stay, and OneUptime keeps using them. Nothing is copied yet. Set the new
cluster's other `postgresOperator.cnpg` values now (`instances`, `imageName`,
`persistence.size`, ...): the next step creates the cluster from them.

**2. Copy the data and switch OneUptime over:**

```bash
helm upgrade <release> oneuptime/oneuptime --namespace <namespace> --reset-then-reuse-values \
  --set postgresOperator.cnpg.migrateStep=cutover --timeout 2h
```

Before this upgrade applies anything, a Job (`<release>-postgresql-move`):

1. checks that the database fits the new cluster's volumes (the copy needs about
   one and a half times its size there while it runs), and that it has no
   extension only a superuser can create;
2. makes the database read-only (`default_transaction_read_only`) and closes
   its connections. From here until the upgrade is done, OneUptime shows its
   data but cannot save changes;
3. counts the rows of every table;
4. creates the CloudNativePG cluster `<release>-postgresql-cnpg` with
   `bootstrap.initdb.import`: CloudNativePG copies the database with `pg_dump`
   and `pg_restore`, so the new cluster can run a newer PostgreSQL major
   version (`postgresOperator.cnpg.imageName`, 17 by default) than the
   standalone (`postgresql.image.tag`, 15);
5. waits until the cluster is healthy, counts the rows again on its primary, and
   goes on only when every table has as many rows on both sides.

The upgrade then starts OneUptime on the new cluster. The standalone keeps
running, read-only, and its volume is never touched. Follow the copy with
`kubectl logs --namespace <namespace> job/<release>-postgresql-move -f`.

Give `--timeout` more than the copy takes: about as long as a `pg_dump` and a
`pg_restore` of the database. Its size:

```bash
kubectl exec --namespace <namespace> <release>-postgresql-0 -c postgresql -- \
  psql -U postgres -Atc "SELECT pg_size_pretty(pg_database_size('oneuptimedb'))"
```

If the operator already runs in the cluster when you start (a first step done
earlier, for instance), both values can go into one upgrade. Otherwise the chart
refuses `migrateStep` until step 1 has installed the operator.

**3. Finish.** Once OneUptime works as you expect, remove both values:

```bash
helm upgrade <release> oneuptime/oneuptime --namespace <namespace> --reset-then-reuse-values \
  --set postgresOperator.cnpg.migrateFrom= \
  --set postgresOperator.cnpg.migrateStep=
```

This takes the new cluster into the release and stops the standalone. Helm
takes the cluster over as it runs, without changing it, and records the values
of this upgrade as what it has; so keep `postgresOperator.cnpg` as it was in
step 2 here, and change it (`instances`, ...) in a later upgrade. An upgrade
that changes `instances`, `imageName` or the volume's size here is refused,
naming each value, and changes nothing. The standalone's volume stays until you
delete it, which the chart never does:

```bash
kubectl delete pvc --namespace <namespace> data-<release>-postgresql-0
```

### If the copy fails

The Job deletes the incomplete cluster and makes the standalone writable again;
the upgrade fails, and OneUptime runs on the standalone as before.
`kubectl logs --namespace <namespace> job/<release>-postgresql-move` says why: the
tables whose row counts differ, or the end of CloudNativePG's import log. Fix it,
then run step 2 again.

If `helm upgrade` stops waiting first (its `--timeout`), the copy goes on, and
the standalone stays read-only. Either run step 2 again, with a longer
`--timeout`: it picks the copy up where it is. Or `helm rollback` to the
revision of step 1 (`helm history <release>` lists them): that drops the
unfinished copy and makes the standalone writable again.

### Going back

After step 2, `helm rollback <release> <revision of step 1>` puts OneUptime back
on the standalone, which takes writes again. What OneUptime wrote in the new
cluster meanwhile stays only there: the cluster is marked abandoned, and the
chart neither copies into it nor finishes on it. Delete it once nothing in it is
needed (`kubectl delete cluster <release>-postgresql-cnpg`) before you run step
2 again. An upgrade that removes `migrateStep` alone is refused for the same
reason; with `allowDatabaseLayoutChange: true` it goes back the same way.

### GitOps (Argo CD, Flux)

Argo CD renders the chart with `helm template`. The steps are values, so it
renders them the same: Argo CD runs the copy as a `PreSync` hook in step 2, and
the cluster joins the desired state in step 3. Without a live cluster to look
at, the chart cannot refuse a cutover before the operator runs, so the Job fails
with that message instead. With `gitops: argocd`, the `<release>-storage-sync`
`PreSync` hook runs the move-state checks in the cluster: it refuses step 3
while the copy did not finish or was abandoned, and refuses dropping
`migrateStep` alone once step 2 has finished. Argo CD has no `helm rollback`: to
go back after step 2, set the values of step 1 again together with
`allowDatabaseLayoutChange: true` for that one sync (the post-sync Job then
marks the CloudNativePG cluster abandoned and makes the standalone writable
again, so remove `allowDatabaseLayoutChange` on the next sync; if step 2 did not
finish, step 1 alone needs no override).

Flux installs the chart through Helm, so each step runs as its `helm upgrade`
above does, the chart's checks included: set the step's values in Git, and
give the `HelmRelease` a `timeout` as long as step 2's `--timeout`.

### What does not come along

- Settings made with `ALTER DATABASE ... SET` or `ALTER ROLE ... IN DATABASE ...
  SET` for a role the new cluster does not have, or that the new cluster
  refuses. `pg_dump` copies none of these settings, so the Job sets the others
  on the new cluster after the copy, such as the app role's
  `statement_timeout` ([Postgres.md](./Postgres.md#statement-timeout-behind-the-pooler)),
  and its log names what it copied and what it left out. A setting the new
  cluster refuses does not stop the move.
- Roles other than `postgres`, which is the only one OneUptime uses. In the new
  cluster the copied objects belong to `postgresOperator.cnpg.owner`
  (`oneuptime`); OneUptime connects as `postgres`, a superuser, either way.

---

## What actually changes

Only the connection target and the password secret change — the app keeps using
the `postgres` user and the `oneuptimedb` database, so no application config
changes are required beyond the Helm values above.

|                                   | Standalone (`postgresql.enabled: true`)          | Operator (`postgresOperator.cnpg.enabled: true`)       |
| --------------------------------- | ------------------------------------------------ | ------------------------------------------------------ |
| Workload                          | `StatefulSet/<release>-postgresql` (1 replica)   | `Cluster/<release>-postgresql-cnpg` (N instances)      |
| App connects to (`DATABASE_HOST`) | `<release>-postgresql`                           | `<release>-postgresql-cnpg-rw` (read-write / primary)  |
| Read-only endpoint                | —                                                | `<release>-postgresql-cnpg-ro` (replicas)              |
| Port                              | `5432`                                           | `5432`                                                 |
| User (`DATABASE_USERNAME`)        | `postgres`                                       | `postgres`                                             |
| Database (`DATABASE_NAME`)        | `oneuptimedb`                                    | `oneuptimedb`                                          |
| Password secret                   | `<release>-postgresql` → key `postgres-password` | `<release>-postgresql-cnpg-superuser` → key `password` |

Run every command below in the release's namespace (add `-n <namespace>` if it
isn't `default`).

When `postgresOperator.cnpg.enabled` is `true`, the chart stops rendering the
standalone `StatefulSet`, its `Service`s, and its `ConfigMap`s **regardless of
`postgresql.enabled`** — except while `postgresOperator.cnpg.migrateFrom` is
set, when they stay as the copy's source. The standalone's PVC
(`data-<release>-postgresql-0`) is **retained** (it is not garbage-collected
when the StatefulSet stops rendering), so your old data survives the cutover and
rollback stays possible until you delete it.

---

## Moving it by hand

The chart's two upgrades above are the way to go. The options below give you
each step to run yourself, for when you need something they do not do.

### Before you begin (pre-flight)

1. **Take a backup of the standalone database now**, independent of this
   migration (the `pg_dump` in
   [Back up the built-in PostgreSQL](./Postgres.md#back-up-the-built-in-postgresql),
   or a PV snapshot; `backup.sh` is for Docker Compose). Every option below is
   non-destructive to the source, but back up anyway.

2. **The operator's CRDs.** The CRDs ship as templates in the bundled subchart,
   and the chart applies the cluster once the operator serves them — see
   **"First install with the operator enabled: one pass"** in
   [Postgres.md](./Postgres.md#first-install-with-the-operator-enabled-one-pass).
   Option A below installs the operator with step 1 of the chart's move instead,
   so the standalone keeps running beside it.

3. **Pick a PostgreSQL major version.** `pg_dump`/`pg_restore` (Options A & C) is
   version-flexible — you can move to a newer major at the same time. The
   physical clone (Option B, `pg_basebackup`) requires the **same** major version
   on both ends. Pin it with `postgresOperator.cnpg.imageName`
   (e.g. `ghcr.io/cloudnative-pg/postgresql:17.4`).

4. **Plan for a short write outage.** OneUptime keeps running on the standalone
   during the copy; the cutover itself is a brief window where the app is
   quiesced so no writes are lost. Use a maintenance window for production.

### Quiescing application writes

Several steps below need the app to stop writing to Postgres so the copy is
consistent and the freshly-bootstrapped operator cluster isn't modified mid-restore:

```bash
helm upgrade --install <release> ./HelmChart/Public/oneuptime \
  -f <your-values.yaml> \
  --set deployment.disableDeployments=true
```

`disableDeployments=true` scales the OneUptime app/worker Deployments down **and
removes their KEDA `ScaledObject`s** — a plain `kubectl scale` would be reverted
by KEDA's min-replica floor, so always use this flag. Re-enable by removing it
(or setting it back to `false`) on the final cutover upgrade.

### Option A — operator-native logical import (version-flexible)

CloudNativePG can pull the whole database over the network with
`pg_dump`/`pg_restore` **as it bootstraps**, so the import finishes before the
app ever touches the new cluster. Downtime ≈ dump/restore time. Works across
major versions. This is what step 2 of the chart's move does for you.

**1. Install the operator next to the running standalone.** The bundled operator
comes with `postgresOperator.cnpg.enabled`, which on its own would replace the
standalone; `migrateFrom: standalone` keeps the standalone (and OneUptime on it)
while the operator is installed:

```bash
helm upgrade <release> ./HelmChart/Public/oneuptime -f <your-values.yaml> \
  --set postgresOperator.cnpg.enabled=true \
  --set postgresOperator.cnpg.migrateFrom=standalone
```

This also creates the new cluster's superuser Secret,
`<release>-postgresql-cnpg-superuser`, with a random password.

**2. [Quiesce the app](#quiescing-application-writes)**, keeping the values of
step 1.

**3. Apply a one-off import `Cluster`** named exactly `<release>-postgresql-cnpg`,
with the chart's ownership labels and annotations, so the chart takes it over
later instead of refusing it as an object Helm does not own. It imports from
the standalone over the network:

```yaml
apiVersion: postgresql.cnpg.io/v1
kind: Cluster
metadata:
  name: <release>-postgresql-cnpg
  namespace: <namespace>
  labels:
    app.kubernetes.io/managed-by: Helm
  annotations:
    meta.helm.sh/release-name: <release>
    meta.helm.sh/release-namespace: <namespace>
    # Keep the cluster (and its volumes) on helm uninstall, as the chart does.
    helm.sh/resource-policy: keep
spec:
  instances: 1 # scale up AFTER recovery is healthy
  imageName: ghcr.io/cloudnative-pg/postgresql:17.4 # match or upgrade your major version
  storage:
    size: 25Gi # >= 1.5 x your current data size
  enableSuperuserAccess: true
  superuserSecret:
    name: <release>-postgresql-cnpg-superuser
  bootstrap:
    initdb:
      database: oneuptimedb
      owner: oneuptime
      import:
        type: microservice
        databases: ["oneuptimedb"]
        source:
          externalCluster: old-standalone
  externalClusters:
    - name: old-standalone
      connectionParameters:
        host: <release>-postgresql # the existing standalone service
        user: postgres
        dbname: oneuptimedb
      password:
        name: <release>-postgresql # existing standalone secret
        key: postgres-password
```

**4. Watch the import and wait for the cluster to become healthy:**

```bash
kubectl get cluster <release>-postgresql-cnpg -o wide -w
# with the cnpg kubectl plugin:
kubectl cnpg status <release>-postgresql-cnpg
```

**5. [Verify the copy](#verifying-the-migration)** (row counts) before cutover.

**6. Cut over.** Remove `migrateFrom` and `disableDeployments`. Because the
`Cluster` (and its superuser secret) already exist with the chart's names and
Helm-ownership metadata, Helm **adopts** them. The chart's template specifies a
fresh `bootstrap.initdb`, but CloudNativePG only ever runs `bootstrap` **once at
creation** — the already-imported data is untouched. Helm takes the `Cluster`
over as it is, without changing it, and records the values of this upgrade as
what it has: a value that differs from the import `Cluster` here would never be
applied. So set the values the import `Cluster` has, and scale up in a later
upgrade ([below](#after-cutover--cleanup)):

```yaml
# values.yaml
postgresOperator:
  cnpg:
    enabled: true
    instances: 1 # as the import Cluster; scale up afterwards
    imageName: ghcr.io/cloudnative-pg/postgresql:17.4 # same image as the import
    database: oneuptimedb
    persistence:
      size: 25Gi # same size as the import
```

```bash
helm upgrade --install <release> ./HelmChart/Public/oneuptime -f values.yaml
```

The app reconnects to `<release>-postgresql-cnpg-rw`. Then
[finish up](#after-cutover--cleanup).

### Option B — `pg_basebackup` (physical clone, minimal downtime)

A byte-for-byte physical clone. **Requires the same PostgreSQL major version** on
both ends. Use `bootstrap.pg_basebackup` instead of `initdb.import` in the same
one-off `Cluster` from Option A, pointing at the same `externalClusters` entry:

```yaml
bootstrap:
  pg_basebackup:
    source: old-standalone
```

**Caveat — replication access.** The standalone's `pg_hba.conf` uses
`host all all ...`, which does **not** match _replication_ connections, so
`pg_basebackup` is rejected by default. On the source first, add a replication
rule via `postgresql.primary.hbaConfiguration` and `helm upgrade` the standalone:

```yaml
postgresql:
  primary:
    hbaConfiguration: |
      host replication all 0.0.0.0/0 md5
```

Then install the operator and quiesce the app (Option A steps 1–2), apply the
cluster, wait for it to be healthy, verify, and cut over exactly as in Option A
steps 4–6.

### Option C — manual `pg_dump` / `pg_restore` (most control)

Use this when you want full control over the dump and the restore. The app is
quiesced, the dump is restored into the operator-bootstrapped cluster, then the
app is re-enabled.

**1. Quiesce the app** ([see above](#quiescing-application-writes)) while leaving
the standalone running.

**2. Dump the standalone to a file _inside a pod_** (never stream a binary dump
through `kubectl exec` stdout — see the pitfalls below). The file goes onto the
standalone's own volume, which outlives the standalone:

```bash
kubectl exec -it <release>-postgresql-0 -- \
  pg_dump -U postgres -d oneuptimedb -Fc -f /var/lib/postgresql/data/oneuptime.dump

# Verify the archive end-to-end (exit 0 == complete, not truncated):
kubectl exec -it <release>-postgresql-0 -- \
  pg_restore -f /dev/null /var/lib/postgresql/data/oneuptime.dump && echo "archive OK"
```

**3. Flip to operator mode** while keeping the app quiesced, so the chart
installs the operator and a fresh, empty cluster but the app does **not** start
writing to it yet. The data is still in the standalone, so the chart refuses
this switch unless `allowDatabaseLayoutChange` lets this one upgrade through:

```bash
helm upgrade --install <release> ./HelmChart/Public/oneuptime -f <your-values.yaml> \
  --set postgresql.enabled=false \
  --set postgresOperator.cnpg.enabled=true \
  --set postgresOperator.cnpg.instances=1 \
  --set deployment.disableDeployments=true \
  --set allowDatabaseLayoutChange=true
```

The standalone stops; its volume, with the dump on it, stays.

**4. Restore into the new cluster** from a throwaway pod that mounts the
standalone's volume, so the dump never travels through `kubectl`. Use the major
version of `postgresOperator.cnpg.imageName` for the client:

```yaml
apiVersion: v1
kind: Pod
metadata:
  name: pg-restore
spec:
  restartPolicy: Never
  containers:
    - name: restore
      image: postgres:17
      command: ["sleep", "infinity"]
      volumeMounts:
        - name: source
          mountPath: /source
          readOnly: true
  volumes:
    - name: source
      persistentVolumeClaim:
        claimName: data-<release>-postgresql-0
        readOnly: true
```

Read the operator superuser password and restore against the read-write
service. `--no-owner` avoids role-ownership mismatches (the app connects as
`postgres` either way):

```bash
PW=$(kubectl get secret <release>-postgresql-cnpg-superuser \
  -o jsonpath="{.data.password}" | base64 -d)

kubectl exec pg-restore -- env PGPASSWORD="$PW" \
  pg_restore --no-owner --role=postgres -U postgres \
  -h <release>-postgresql-cnpg-rw -d oneuptimedb /source/oneuptime.dump
kubectl delete pod pg-restore
```

**5. Re-enable the app** (remove `disableDeployments`; the cluster exists now,
so `allowDatabaseLayoutChange` is no longer needed) and scale up:

```bash
helm upgrade --install <release> ./HelmChart/Public/oneuptime -f <your-values.yaml> \
  --set postgresql.enabled=false \
  --set postgresOperator.cnpg.enabled=true \
  --set postgresOperator.cnpg.instances=3
```

The app boots against `<release>-postgresql-cnpg-rw`; its schema migrations see
the objects already present and run idempotently.

#### Two pitfalls that silently corrupt a manual migration

- **Never pipe `pg_dump` through `kubectl exec` stdout** (`kubectl exec ...
pg_dump -Fc > local.dump`). Large binary stdout gets its tail **silently
  truncated** — the archive looks fine to `pg_restore --list` (the TOC is at the
  front) but fails partway through restore with `could not read from input file:
end of file`. Always `pg_dump -Fc -f <file>` to a file inside the pod, reading
  the source over a normal libpq TCP connection, and verify with
  `pg_restore -f /dev/null <file>` before restoring.
- **`pg_restore` needs a seekable file** for a custom-format dump — it can't read
  one from a stdin pipe (same EOF error). Always restore from a file on disk.

---

## Verifying the migration

Before cutting the app over (or re-enabling it), confirm the copy is complete by
comparing the exact row count of every table between source and target — the
check the chart's move runs itself. Run this on the **standalone**
(`kubectl exec -i <release>-postgresql-0 -- psql -U postgres -d oneuptimedb -At`)
and on the **operator** primary
(`kubectl exec -i <primary pod> -c postgres -- psql -U postgres -d oneuptimedb -At`,
the primary being `kubectl get cluster <release>-postgresql-cnpg -o jsonpath='{.status.currentPrimary}'`),
and compare the two outputs. Only proceed once they are the same:

```sql
SET statement_timeout = 0;
SELECT format('%I.%I', n.nspname, c.relname) || ' ' ||
       (xpath('/row/c/text()', query_to_xml(format('SELECT count(*) AS c FROM ONLY %I.%I', n.nspname, c.relname), false, true, '')))[1]::text
FROM pg_class c
JOIN pg_namespace n ON n.oid = c.relnamespace
WHERE c.relkind = 'r' AND c.relpersistence <> 't'
  AND n.nspname NOT IN ('pg_catalog', 'information_schema')
  AND n.nspname NOT LIKE 'pg\_toast%' AND n.nspname NOT LIKE 'pg\_temp%'
  AND NOT EXISTS (SELECT 1 FROM pg_depend d WHERE d.classid = 'pg_class'::regclass AND d.objid = c.oid AND d.deptype = 'e')
ORDER BY format('%I.%I', n.nspname, c.relname) COLLATE "C";
```

(`pg_stat_user_tables.n_live_tup` is only an estimate: two databases with the
same rows can show different numbers there. The `COLLATE "C"` keeps the two
outputs in the same order: CloudNativePG creates its database with the `C`
collation, the standalone's may sort names differently.)

---

## Rollback

With the chart's move, see [Going back](#going-back). After a manual move, and
until you delete the old PVC, the standalone `StatefulSet` and its data are
intact. The data is in the operator's cluster now, so the chart refuses to
switch back unless `allowDatabaseLayoutChange` lets that one upgrade through:

```bash
helm upgrade --install <release> ./HelmChart/Public/oneuptime -f <your-values.yaml> \
  --set postgresOperator.cnpg.enabled=false \
  --set postgresql.enabled=true \
  --set allowDatabaseLayoutChange=true
```

The app reconnects to `<release>-postgresql`. (Writes made to the operator
cluster after cutover won't be on the standalone, so roll back before resuming
production writes if you can.) A standalone the chart's move made read-only
stays so; make it writable again with:

```bash
kubectl exec <release>-postgresql-0 -c postgresql -- \
  psql -U postgres -c 'ALTER DATABASE "oneuptimedb" RESET default_transaction_read_only'
```

---

## After cutover / cleanup

1. **Confirm health and replication:**
   ```bash
   kubectl cnpg status <release>-postgresql-cnpg     # or: kubectl get cluster ... -o wide
   ```
2. **Scale up for HA** if you imported with `instances: 1` — set
   `postgresOperator.cnpg.instances: 3` (and optionally `synchronousReplicas`)
   and `helm upgrade`. Scaling is online.
3. **Enable scheduled backups** (`postgresOperator.cnpg.backup.enabled: true`) —
   see [Postgres.md](./Postgres.md).
4. **Decommission the standalone** once you're confident: delete the retained
   PVC to reclaim storage.
   ```bash
   kubectl delete pvc data-<release>-postgresql-0
   ```
   You can also delete the old `<release>-postgresql` secret if nothing else
   references it.

---

## See also

- [Postgres.md](./Postgres.md) — operator day-2 operations: CRD bootstrap,
  replication/failover, synchronous commits, read scaling, and volume-snapshot
  backups.
- OneUptime Helm chart [README](../Public/oneuptime/README.md) — `postgresOperator`
  configuration reference.
