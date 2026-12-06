# Kubernetes und Helm

Betreiben Sie OneUptime mit dem Helm-Chart auf Ihrem eigenen Kubernetes-Cluster. Ihr OneUptime-Server liefert diese Seite selbst aus: Sie öffnet sich auch ohne Weg ins Internet und beschreibt das Chart der Version, die Sie betreiben. Jeden Wert, den das Chart annimmt, finden Sie in der Dokumentation des Charts auf [Artifact Hub](https://artifacthub.io/packages/helm/oneuptime/oneuptime).

:::cards
- [Das Chart installieren](#das-chart-installieren): Eine Werte-Datei und zwei Befehle.
- [Ihre Daten sichern](#ihre-daten-sichern): PostgreSQL und ClickHouse, in Speicher außerhalb des Clusters.
- [Ihre Schlüssel aufbewahren](#ihre-schlüssel-aufbewahren): Ohne was sich Ihre Backups nicht lesen lassen.
- [OneUptime von außen überwachen](#oneuptime-von-außen-überwachen): Erfahren Sie von anderswo, wenn es ausfällt.
- [Troubleshooting](#troubleshooting): diagnose.sh, the pods' logs, OneUptime Health, and what to check first.
:::

## Das Chart installieren

Legen Sie eine `values.yaml` mit dem Domainnamen oder der IP-Adresse an, die man verwenden wird, ohne `http://`:

```yaml title="values.yaml"
host: oneuptime.example.com
# One team: small.
# Production: medium.
scale: small
```

`scale` sizes every pod and volume. `small` runs one pod of each service, for one team or a trial. `medium` runs two of each, with autoscaling, for production. With `scale: auto`, the chart chooses between the two from your cluster's nodes. [Sizing](/docs/installation/sizing) says how much telemetry each keeps. Without `scale`, each service runs one pod with little CPU and memory, and the install notes say what that leaves out.

Installieren Sie dann das Chart:

```bash
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install my-oneuptime oneuptime/oneuptime -f values.yaml
```

**Es hat funktioniert, wenn** `kubectl get pods` jeden Pod als `Running` zeigt und die Adresse OneUptime öffnet. Die [Anleitung zum Selbsthosten](/docs/installation/self-hosting-guide) macht von dort aus weiter: HTTPS, das Admin-Konto sowie E-Mail, SMS und Anrufe.

Um es aus dem Cluster heraus zu prüfen, führen Sie `helm test my-oneuptime --logs` aus. Der Test fragt OneUptime, was mit ihm nicht stimmt, etwa eine Datenbank, die es nicht erreicht, oder eine fehlgeschlagene Migration, und gibt jedes Problem mit seiner Lösung aus. Die Einrichtungsschritte, die bei einem neuen Server noch offen sind, etwa E-Mail und HTTPS, werden aufgelistet und lassen den Test nicht fehlschlagen.

### Das Admin-Konto anlegen

Das erste Konto auf einem neuen Server wird sein Master-Admin, und nur der Registrierungslink mit dem Einrichtungstoken des Servers kann es anlegen. Das Chart bewahrt das Token im Secret `my-oneuptime-secrets` auf, und `helm install` gibt den Befehl aus, der den Link ausgibt:

```bash
echo "http://oneuptime.example.com/accounts/register?setup=$(kubectl get secret my-oneuptime-secrets -o jsonpath='{.data.setup-token}' | base64 -d)"
```

Damit OneUptime das Konto beim Start anlegt, ganz ohne Browser, legen Sie sein Passwort in einem Secret ab und nennen Sie dieses in der `values.yaml`:

```bash
kubectl create secret generic oneuptime-first-admin --from-literal=password='<15 to 100 characters>'
```

```yaml title="values.yaml"
firstAdmin:
  email: you@example.com
  existingSecret:
    name: oneuptime-first-admin
```

Sobald der Server ein Konto hat, wird keines von beiden mehr verwendet, und Sie können dieses Secret löschen. Damit die Registrierung schon beim ersten Start aus ist und nur Personen, die zu einem Projekt eingeladen wurden, ein Konto anlegen können, setzen Sie außerdem `disableSignup: true`. OneUptime liest den Wert einmal, solange der Server neu ist: Danach entscheidet **Registrierung erlauben** unter **Einstellungen > Authentifizierung** im Admin Dashboard.

### Check your installation

When something does not work, run `diagnose.sh` on a computer whose `kubectl` reaches the cluster. It checks a Helm install as the doctor checks Docker Compose: every pod and why one does not start, an upgrade that is stuck, PostgreSQL, ClickHouse and Valkey, what OneUptime says is wrong with itself, the address people open and its certificate, and the ingress. It only reads, and it ends with what it found, worst first, each with its fix. Every OneUptime serves the script of its own release:

```bash
curl -fsSL http://oneuptime.example.com/install/diagnose -o diagnose.sh
bash diagnose.sh
```

It finds the release and its namespace itself; name them with `--namespace` and `--release` when it cannot. While OneUptime does not answer, download the script from `https://oneuptime.com/install/diagnose`, the latest release's, which checks earlier releases too. It exits with `1` when something needs fixing, and with `2` when it could not run a check.

## Ihre Daten sichern

OneUptime legt seine Daten auf den Persistent Volumes des Clusters ab: PostgreSQL enthält Ihre Projekte, Monitore, Vorfälle, Statusseiten und Benutzer, ClickHouse Ihre Logs, Traces und Metriken. Sichern Sie beide in Speicher außerhalb des Clusters, auf eine dieser Arten:

- **Geplante Backups der Enterprise Edition.** Richten Sie sie im Admin Dashboard unter **Einstellungen > Backups** ein. Siehe [Backups](/docs/installation/backups).
- **Die Backups der Persistent Volumes durch Ihren Cloud-Anbieter**, etwa geplante Snapshots der PostgreSQL- und ClickHouse-Datenträger.
- **Die Volume-Snapshot-Backups von CloudNativePG**, wenn PostgreSQL auf dem CloudNativePG-Operator läuft. Schalten Sie sie in der `values.yaml` ein und wenden Sie die Änderung dann an:

```yaml title="values.yaml"
postgresOperator:
  cnpg:
    enabled: true
    backup:
      enabled: true
      schedule: "0 0 3 * * *"
```

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```

Mit diesem Zeitplan wird PostgreSQL jeden Tag um 03:00 gesichert. CloudNativePG löscht alte Volume-Snapshots nicht: Löschen Sie die, die Sie nicht mehr brauchen, selbst. [Disaster Recovery](/docs/installation/disaster-recovery) says how much each way can lose, and how to rehearse a restore.

### OneUptime über Ihre Backups informieren

OneUptime cannot see your snapshots unless they tell it. Have your backup tool run this command each time a backup finishes, with `failed` in place of `succeeded` for one that failed:

```bash
kubectl exec deploy/my-oneuptime-app -- node scripts/backup-check-in.js succeeded
```

The command runs in the OneUptime app pod, which holds the cluster key, and tells OneUptime that a backup finished just then. Run it wherever `kubectl` reaches your cluster.

The command can also say how big the backup was, with `--size-bytes`, and when it finished, with `--finished-at`, such as `--finished-at 2026-12-04T03:00:00Z`. Without `--finished-at`, OneUptime takes the time the command runs.

Der Punkt Backups auf der Seite **Server-Einrichtung** des Admin Dashboard zeigt dann, wann das letzte Backup fertig wurde. Er sagt es, wenn das letzte fehlgeschlagen ist, und zeigt Ihre Backups als veraltet, wenn 7 Tage lang keines fertig wurde.

Mit eingeschalteten CloudNativePG-Backups informiert das Chart OneUptime für Sie: Jede Stunde meldet ein kleiner CronJob, wie das neueste gelaufen ist. Um das auszuschalten, setzen Sie `postgresOperator.cnpg.backup.reportToOneUptime.enabled: false`.

Mit Velero fügen Sie Ihrem Schedule einen Post-Backup-Hook hinzu. Velero führt ihn im App-Pod von OneUptime aus, der den Cluster-Schlüssel hat, nachdem es diesen Pod gesichert hat. Er sagt OneUptime, dass ein Backup gelaufen ist, aber nicht, ob jeder Teil davon funktioniert hat:

```yaml title="velero-schedule.yaml"
apiVersion: velero.io/v1
kind: Schedule
metadata:
  name: oneuptime
  namespace: velero
spec:
  schedule: "0 3 * * *"
  template:
    includedNamespaces:
      - default # OneUptime's namespace
    hooks:
      resources:
        - name: tell-oneuptime
          labelSelector:
            matchLabels:
              app: my-oneuptime-app
          post:
            - exec:
                container: my-oneuptime-app
                command:
                  - node
                  - /usr/src/app/scripts/backup-check-in.js
                  - succeeded
                onError: Continue
```

With any other tool, end the script that runs your backups with the command, so that a failed backup says so too:

```bash
if <your backup command>; then outcome=succeeded; else outcome=failed; fi
kubectl exec deploy/my-oneuptime-app -- node scripts/backup-check-in.js "$outcome"
```

If your backups cannot run the command, click **This server is backed up** on the Backups item instead, and OneUptime takes your word for it.

## Ihre Schlüssel aufbewahren

Was OneUptime verschlüsselt, lässt sich nur mit dem `encryptionSecret` lesen, mit dem es verschlüsselt wurde. Setzen Sie `oneuptimeSecret` und `encryptionSecret` selbst in der `values.yaml`, damit kein Upgrade sie ersetzt, und bewahren Sie eine Kopie bei Ihren Backups auf, außerhalb des Clusters:

```yaml title="values.yaml"
oneuptimeSecret: <random string>
encryptionSecret: <random string>
```

## OneUptime von außen überwachen

OneUptime sagt seinen Master-Admins Bescheid, wenn seine E-Mail, seine Sonden oder seine Datenbanken ausfallen, aber es sagt es von innen. Wenn der Cluster, PostgreSQL, Valkey oder die Worker-Pods stehen bleiben, kann nichts in ihm jemandem Bescheid sagen. Überwachen Sie es deshalb auch von woanders aus: von OneUptime Cloud, von einem zweiten OneUptime oder von einem beliebigen Uptime-Dienst.

Senden Sie einen Heartbeat: eine Anfrage, die OneUptime jede Minute sendet, solange es gesund ist, also solange PostgreSQL, ClickHouse und Valkey antworten und ein Server seine Hintergrundjobs übernimmt. Legen Sie in OneUptime Cloud oder einem anderen OneUptime [einen Monitor für eingehende Anfragen an](/docs/monitor/incoming-request-monitor#einen-monitor-für-eingehende-anfragen-erstellen), der offline geht, wenn keine Anfrage kommt, wie unter [Alarm, wenn die Pings ausbleiben](/docs/monitor/incoming-request-monitor#als-offline-markieren-wenn-10-minuten-kein-heartbeat-kommt-ein-totmannschalter). Tragen Sie seine Heartbeat-URL in die `values.yaml` ein und wenden Sie die Änderung dann an:

```yaml title="values.yaml"
selfMonitoring:
  heartbeatUrl: https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
```

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```

Jede Anfrage ist ein POST der OneUptime-Version und sonst nichts. Oben auf **OneUptime-Zustand** im Admin Dashboard steht, wann die letzte gesendet wurde und was die URL geantwortet hat.

Richten Sie außerdem einen HTTP-Monitor auf `https://<host>/status/health` ein. Er antwortet `200`, solange auf **OneUptime-Zustand** nichts zu beheben ist, und `503`, solange etwas zu beheben ist oder OneUptime es nicht sagen kann. Er braucht keine Anmeldung und sagt deshalb nicht mehr als `ok`, `degraded` oder `unknown`. `/status/database`, `/status/global-cache` und `/status/analytics-database` antworten `200`, solange PostgreSQL, Valkey und ClickHouse antworten.

## Troubleshooting

Start with [`diagnose.sh`](#check-your-installation), on a computer whose `kubectl` reaches the cluster. It checks the pods, the databases, the volumes, the ingress and the address people open, then prints what OneUptime says is wrong with itself, each with its fix and a link to its guide:

```bash
bash diagnose.sh
```

The Admin Dashboard lists the same findings at the top of **OneUptime Health**, and [OneUptime Health](/docs/self-hosted/oneuptime-health) explains each one, with the commands that confirm and fix it. `helm test my-oneuptime --logs` asks OneUptime for them from inside the cluster, with nothing to download.

To see the errors each of OneUptime's pods logged in the last hour too, each line with its pod and its time, add `--logs`. `--since` reads further back, and `--component` reads one component's pods, such as nginx's:

```bash
bash diagnose.sh --logs
bash diagnose.sh --logs --since 6h --component nginx
```

It reads every replica and every container, init containers too, and for a container that restarted, the run before the restart, whose log says why it stopped. Each component shows its last 10 errors and how many there were. Without the script, `kubectl` reads the same logs, as every pod of OneUptime carries the label `appname=oneuptime`:

```bash
kubectl logs -l appname=oneuptime --all-containers --prefix --timestamps --since=1h --tail=-1 --ignore-errors | grep -iwE 'error|fatal|exception|panic|failed|unhandled'
```

With a label, `kubectl logs` reads only the last 10 lines of each log unless `--tail=-1` says otherwise, and stops at the first pod still starting unless `--ignore-errors` says otherwise.

### What the chart warns about

`helm install` and `helm upgrade` end with the chart's warnings about your values: incoming email that is refused, settings that no longer reach the cache, a second way in around your ingress controller, autoscaling that cannot work, and more. They scroll away in a CI log, and Argo CD and Flux never show them. The chart also renders them into the ConfigMap `<release>-chart-findings`, which the app pods mount: **OneUptime Health** lists each warning with its fix, and `diagnose.sh` prints them before anything else.

```bash
kubectl get configmap my-oneuptime-chart-findings -o yaml
```

Change the value each warning names in your Helm values and run `helm upgrade`, or sync the application in Argo CD: a warning is gone once the chart renders without it. When **OneUptime Health** says it could not read them, run `helm upgrade` or sync again, so the chart writes the ConfigMap again.

### Pods are not ready

```bash
kubectl get pods
kubectl describe pod <pod>
kubectl logs <pod> --previous --tail=200
```

- **Pending:** no node has the CPU or memory the pod asks for, or its volume claim is not bound. `kubectl describe pod` says which.
- **Running, but not ready:** as it starts, each pod of the app, the workers, the telemetry writer and ingest waits until PostgreSQL, Valkey and ClickHouse answer, so Kubernetes does not restart it. Its log says which one it waits for and why, such as a password the database refuses. Fix what the line names in your Helm values, then run `helm upgrade`. After an upgrade, the new pods also wait for the release's migrations: see [The migrate Job failed](#the-migrate-job-failed).
- **CrashLoopBackOff:** the log of the run before the last restart says why it stopped, and `diagnose.sh` names the container, how its last run ended and the first error line of that run's log. `OOMKilled` in `kubectl describe pod` means it needs more memory: raise `resources.limits.memory` in its section of your Helm values, then run `helm upgrade`.
- **ImagePullBackOff:** the cluster cannot pull the image. Check that its nodes reach the registry.

What the app's pods wait for, in their log:

```bash
kubectl logs deployment/my-oneuptime-app | grep "Waiting for"
```

### The migrate Job failed

With the chart's default `migrate.hook: false`, `helm upgrade` returns at once: the migrate Job applies the new release's database migrations in the background, and the new pods wait for them, not ready, while the old pods keep serving. With `migrate.hook: true`, `helm upgrade` waits for the Job, and fails when it fails. `diagnose.sh` says when the Job failed, with the end of its log, or has run for more than 15 minutes. Read its log:

```bash
kubectl get jobs -l app=my-oneuptime-migrate
kubectl logs -l app=my-oneuptime-migrate --prefix --tail=-1
```

Fix what the log names, then run the migrations again, as [Run the migrations again](/docs/installation/upgrading#run-the-migrations-again) shows.

### The address does not open, or its certificate is not trusted

`diagnose.sh` asks the address people open, from inside the cluster and from your computer, and says what it found. Then look at what stands in front of OneUptime:

```bash
kubectl get ingress,service
kubectl describe certificate -A
```

With your own ingress controller (`ingress.enabled`), check that the Ingress has an address and that its host is your `host`. With cert-manager, `kubectl describe certificate` says why a certificate was not issued or renewed. [Turn on HTTPS](/docs/installation/self-hosting-guide#turn-on-https) covers each way.

### A volume is full

```bash
kubectl get pvc
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- df -h /var/lib/postgresql/data
kubectl exec my-oneuptime-clickhouse-shard0-0 -c clickhouse -- df -h /var/lib/clickhouse
```

Raise the volume's size in your Helm values, `postgresql.primary.persistence.size` or `clickhouse.persistence.size`, then run `helm upgrade`: the chart grows the claim in place when its storage class allows it. Automatic pruning, on the **ClickHouse** page of OneUptime Health, keeps ClickHouse's disk from filling.

### Background jobs do not run

The `app` pods run the background jobs, unless `worker.enabled` moves them to `my-oneuptime-worker` pods. While no pod takes a queue's jobs, paging and notifications wait:

```bash
kubectl get pods -l app=my-oneuptime-worker
kubectl logs deploy/my-oneuptime-worker --tail=200
```

[When no server works the queues](/docs/self-hosted/architecture#when-no-server-works-the-queues) says how to have them taken again.

### Live updates do not reach the browser

Pages update on their own through a WebSocket to `/realtime/socket`, or by long-polling where a WebSocket cannot open. The chart's gateway passes both on, and keeps each page's long-polling requests on one app pod. Behind your own ingress controller, check that:

- the Ingress points at the gateway, as it does unless you set `ingress.serviceName`;
- the controller passes the `Upgrade` and `Connection` headers on: ingress-nginx and Traefik do by default;
- the controller keeps a connection open for longer than a minute. With `ingress.className: nginx` the chart sets 300-second timeouts. For another controller, set its read and send timeouts above 60 seconds in `ingress.annotations`, then run `helm upgrade`.

The top of **OneUptime Health** tests live updates from your browser, and says what stopped them.

## Nächste Schritte

:::cards
- [Anleitung zum Selbsthosten](/docs/installation/self-hosting-guide): Von einem leeren Cluster zu einem Server, der Sie alarmiert.
- [Aktualisierung](/docs/installation/upgrading): Vor jedem Upgrade ein Backup erstellen.
- [Backups](/docs/installation/backups): Die geplanten Backups der Enterprise Edition.
- [Move OneUptime](/docs/installation/move): From Docker Compose or another cluster, with your data and your keys.
:::
