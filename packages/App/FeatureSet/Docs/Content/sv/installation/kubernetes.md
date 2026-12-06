# Kubernetes och Helm

Kör OneUptime på ditt eget Kubernetes-kluster med Helm-diagrammet. Din OneUptime-server levererar själv den här sidan, så den öppnas utan anslutning till internet och beskriver diagrammet för den version du kör. Varje värde som diagrammet tar finns i diagrammets egen dokumentation på [Artifact Hub](https://artifacthub.io/packages/helm/oneuptime/oneuptime).

:::cards
- [Installera diagrammet](#installera-diagrammet): En värdefil och två kommandon.
- [Säkerhetskopiera dina data](#säkerhetskopiera-dina-data): PostgreSQL och ClickHouse, till lagring utanför klustret.
- [Spara dina nycklar](#spara-dina-nycklar): Det som dina säkerhetskopior inte kan läsas utan.
- [Övervaka OneUptime utifrån](#övervaka-oneuptime-utifrån): Få veta när det stannar, från något annat ställe.
- [Troubleshooting](#troubleshooting): diagnose.sh, the pods' logs, OneUptime Health, and what to check first.
:::

## Installera diagrammet

Skapa en `values.yaml` med domännamnet eller IP-adressen som man kommer att använda, utan `http://`:

```yaml title="values.yaml"
host: oneuptime.example.com
# One team: small.
# Production: medium.
scale: small
```

`scale` sizes every pod and volume. `small` runs one pod of each service, for one team or a trial. `medium` runs two of each, with autoscaling, for production. With `scale: auto`, the chart chooses between the two from your cluster's nodes. [Sizing](/docs/installation/sizing) says how much telemetry each keeps. Without `scale`, each service runs one pod with little CPU and memory, and the install notes say what that leaves out.

Installera sedan diagrammet:

```bash
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install my-oneuptime oneuptime/oneuptime -f values.yaml
```

**Det fungerade när** `kubectl get pods` visar varje pod som `Running` och adressen öppnar OneUptime. [Guide för självhosting](/docs/installation/self-hosting-guide) fortsätter därifrån: HTTPS, administratörskontot, och e-post, sms och samtal.

För att kontrollera det inifrån klustret kör du `helm test my-oneuptime --logs`. Det frågar OneUptime vad som är fel med det, till exempel en databas som det inte når eller en migrering som misslyckades, och skriver ut varje problem med dess lösning. De installationssteg som en ny server fortfarande har kvar, som e-post och HTTPS, listas och får inte testet att misslyckas.

### Skapa administratörskontot

Det första kontot på en ny server blir dess huvudadministratör, och bara registreringslänken med serverns installationstoken kan skapa det. Diagrammet sparar token i Secret-objektet `my-oneuptime-secrets`, och `helm install` skriver ut kommandot som skriver ut länken:

```bash
echo "http://oneuptime.example.com/accounts/register?setup=$(kubectl get secret my-oneuptime-secrets -o jsonpath='{.data.setup-token}' | base64 -d)"
```

För att låta OneUptime skapa kontot när det startar, helt utan webbläsare, lägger du lösenordet i en Secret och anger den i `values.yaml`:

```bash
kubectl create secret generic oneuptime-first-admin --from-literal=password='<15 to 100 characters>'
```

```yaml title="values.yaml"
firstAdmin:
  email: you@example.com
  existingSecret:
    name: oneuptime-first-admin
```

När servern har ett konto används ingen av dem, och du kan ta bort den Secret. För att ha registrering avstängd från första start, så att bara personer som bjudits in till ett projekt kan skapa ett konto, sätter du också `disableSignup: true`. OneUptime läser det en gång, medan servern är ny: därefter är det **Tillåt registrering** under **Inställningar > Autentisering** i Admin Dashboard som bestämmer.

### Check your installation

When something does not work, run `diagnose.sh` on a computer whose `kubectl` reaches the cluster. It checks a Helm install as the doctor checks Docker Compose: every pod and why one does not start, an upgrade that is stuck, PostgreSQL, ClickHouse and Valkey, what OneUptime says is wrong with itself, the address people open and its certificate, and the ingress. It only reads, and it ends with what it found, worst first, each with its fix. Every OneUptime serves the script of its own release:

```bash
curl -fsSL http://oneuptime.example.com/install/diagnose -o diagnose.sh
bash diagnose.sh
```

It finds the release and its namespace itself; name them with `--namespace` and `--release` when it cannot. While OneUptime does not answer, download the script from `https://oneuptime.com/install/diagnose`, the latest release's, which checks earlier releases too. It exits with `1` when something needs fixing, and with `2` when it could not run a check.

### Check it without bash

On a computer without bash, Windows included, the [OneUptime CLI](/docs/cli/index) checks the release with `kubectl` alone:

```bash
oneuptime doctor --kubernetes
```

It finds the release and its namespace as `diagnose.sh` does, and takes `--namespace`, `--release`, `--context`, `--logs` and `--json` as it does. It checks what goes wrong first, with the ids `diagnose.sh` gives its findings and the same exit codes: each pod and why one does not start, the nodes, the migrate Job of an upgrade, the volumes, autoscaling, what the chart found in your values, what OneUptime says is wrong with itself, and the address people open, from your computer. `diagnose.sh` also checks the databases from inside their pods, resource use and the ingress, and writes the support bundle.

## Säkerhetskopiera dina data

OneUptime sparar sina data på klustrets beständiga volymer: PostgreSQL innehåller dina projekt, monitorer, incidenter, statussidor och användare, och ClickHouse dina loggar, spårningar och mätvärden. Säkerhetskopiera båda till lagring utanför klustret, på något av dessa sätt:

- **Schemalagda säkerhetskopior i Enterprise Edition.** Ställ in dem i Admin Dashboard under **Inställningar > Säkerhetskopior**. Se [Säkerhetskopior](/docs/installation/backups).
- **Din molnleverantörs säkerhetskopior av de beständiga volymerna**, till exempel schemalagda ögonblicksbilder av PostgreSQL- och ClickHouse-diskarna.
- **CloudNativePG:s säkerhetskopior med volymögonblicksbilder**, när PostgreSQL körs på CloudNativePG-operatorn. Slå på dem i `values.yaml` och tillämpa sedan ändringen:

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

Med det här schemat säkerhetskopieras PostgreSQL varje dag kl. 03:00. CloudNativePG tar inte bort gamla volymögonblicksbilder, så ta själv bort dem du inte längre behöver. [Disaster Recovery](/docs/installation/disaster-recovery) says how much each way can lose, and how to rehearse a restore.

### Berätta för OneUptime om dina säkerhetskopior

OneUptime cannot see your snapshots unless they tell it. Have your backup tool run this command each time a backup finishes, with `failed` in place of `succeeded` for one that failed:

```bash
kubectl exec deploy/my-oneuptime-app -- node scripts/backup-check-in.js succeeded
```

The command runs in the OneUptime app pod, which holds the cluster key, and tells OneUptime that a backup finished just then. Run it wherever `kubectl` reaches your cluster.

The command can also say how big the backup was, with `--size-bytes`, and when it finished, with `--finished-at`, such as `--finished-at 2026-12-04T03:00:00Z`. Without `--finished-at`, OneUptime takes the time the command runs.

Punkten Säkerhetskopior på sidan **Serverkonfiguration** i Admin Dashboard visar då när den senaste säkerhetskopian blev klar. Den säger till när den senaste misslyckades, och visar dina säkerhetskopior som inaktuella när ingen har blivit klar på 7 dagar.

Med CloudNativePG:s säkerhetskopior påslagna berättar diagrammet om dem för OneUptime åt dig: varje timme rapporterar ett litet CronJob hur den senaste gick. Sätt `postgresOperator.cnpg.backup.reportToOneUptime.enabled: false` för att stänga av det.

Med Velero lägger du till en post-backup-hook i ditt Schedule. Velero kör den i OneUptimes app-pod, som har klusternyckeln, efter att ha säkerhetskopierat den podden. Den berättar för OneUptime att en säkerhetskopiering kördes, men inte om varje del av den fungerade:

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

## Spara dina nycklar

Det som OneUptime krypterar kan bara läsas med den `encryptionSecret` det krypterades med. Ställ själv in `oneuptimeSecret` och `encryptionSecret` i `values.yaml`, så att ingen uppgradering ersätter dem, och spara en kopia med dina säkerhetskopior, utanför klustret:

```yaml title="values.yaml"
oneuptimeSecret: <random string>
encryptionSecret: <random string>
```

## Övervaka OneUptime utifrån

OneUptime meddelar sina huvudadministratörer när dess e-post, dess sonder eller dess databaser slutar fungera, men det meddelar dem inifrån. När klustret, PostgreSQL, Valkey eller worker-poddarna stannar kan inget därinne säga till någon. Övervaka det därför också från något annat ställe: från OneUptime Cloud, från en andra OneUptime eller från valfri drifttidstjänst.

Skicka ett heartbeat: en begäran som OneUptime skickar varje minut medan det mår bra, det vill säga medan PostgreSQL, ClickHouse och Valkey svarar och en server tar dess bakgrundsjobb. I OneUptime Cloud eller en annan OneUptime [skapar du en monitor för inkommande förfrågningar](/docs/monitor/incoming-request-monitor#skapa-en-monitor-för-inkommande-förfrågningar) som går offline när ingen begäran kommer in, som i [Larma när pingarna slutar](/docs/monitor/incoming-request-monitor#markera-som-offline-om-inget-heartbeat-kommit-på-10-minuter-ett-dödmansgrepp). Lägg dess heartbeat-URL i `values.yaml` och tillämpa sedan ändringen:

```yaml title="values.yaml"
selfMonitoring:
  heartbeatUrl: https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
```

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```

Varje begäran är en POST av OneUptime-versionen och inget annat. Överst på **OneUptime-hälsa** i Admin Dashboard står när den senaste skickades och vad URL:en svarade.

Rikta också en HTTP-monitor mot `https://<host>/status/health`. Den svarar `200` så länge inget på **OneUptime-hälsa** behöver åtgärdas, och `503` så länge något behöver det, eller så länge OneUptime inte kan avgöra det. Den kräver ingen inloggning, så den säger inte mer än `ok`, `degraded` eller `unknown`. `/status/database`, `/status/global-cache` och `/status/analytics-database` svarar `200` så länge PostgreSQL, Valkey och ClickHouse gör det.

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

## Nästa steg

:::cards
- [Guide för självhosting](/docs/installation/self-hosting-guide): Från ett tomt kluster till en server som larmar dig.
- [Uppgradering](/docs/installation/upgrading): Säkerhetskopiera före varje uppgradering.
- [Säkerhetskopior](/docs/installation/backups): Enterprise Editions schemalagda säkerhetskopior.
- [Move OneUptime](/docs/installation/move): From Docker Compose or another cluster, with your data and your keys.
:::
