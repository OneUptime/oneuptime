# Kubernetes og Helm

Kjør OneUptime på din egen Kubernetes-klynge med Helm-chartet. OneUptime-serveren din leverer selv denne siden, så den åpnes uten forbindelse til internett og beskriver chartet for versjonen du kjører. Hver verdi chartet tar, står i chartets egen dokumentasjon på [Artifact Hub](https://artifacthub.io/packages/helm/oneuptime/oneuptime).

:::cards
- [Installer chartet](#installer-chartet): Én verdifil og to kommandoer.
- [Ta sikkerhetskopi av dataene dine](#ta-sikkerhetskopi-av-dataene-dine): PostgreSQL og ClickHouse, til lagring utenfor klyngen.
- [Ta vare på nøklene dine](#ta-vare-på-nøklene-dine): Det sikkerhetskopiene dine ikke kan leses uten.
- [Overvåk OneUptime utenfra](#overvåk-oneuptime-utenfra): Få vite når det stopper, fra et annet sted.
- [Troubleshooting](#troubleshooting): diagnose.sh, the pods' logs, OneUptime Health, and what to check first.
:::

## Installer chartet

Lag en `values.yaml` med domenenavnet eller IP-adressen folk skal bruke, uten `http://`:

```yaml title="values.yaml"
host: oneuptime.example.com
# One team: small.
# Production: medium.
scale: small
```

`scale` sizes every pod and volume. `small` runs one pod of each service, for one team or a trial. `medium` runs two of each, with autoscaling, for production. With `scale: auto`, the chart chooses between the two from your cluster's nodes. [Sizing](/docs/installation/sizing) says how much telemetry each keeps. Without `scale`, each service runs one pod with little CPU and memory, and the install notes say what that leaves out.

Installer deretter chartet:

```bash
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install my-oneuptime oneuptime/oneuptime -f values.yaml
```

**Det virket når** `kubectl get pods` viser hver pod som `Running` og adressen åpner OneUptime. [Selv-hosting-veiledning](/docs/installation/self-hosting-guide) fortsetter derfra: HTTPS, administratorkontoen, og e-post, SMS og anrop.

For å sjekke det fra innsiden av klyngen kjører du `helm test my-oneuptime --logs`. Den spør OneUptime hva som er galt med det, for eksempel en database det ikke når, eller en migrering som feilet, og skriver ut hvert problem med løsningen. Oppsettstegene en ny server fortsatt har åpne, som e-post og HTTPS, blir listet opp og får ikke testen til å feile.

### Opprett administratorkontoen

Den første kontoen på en ny server blir hovedadministratoren, og bare registreringslenken med serverens oppsettstoken kan opprette den. Chartet lagrer tokenet i Secret-en `my-oneuptime-secrets`, og `helm install` skriver ut kommandoen som skriver ut lenken:

```bash
echo "http://oneuptime.example.com/accounts/register?setup=$(kubectl get secret my-oneuptime-secrets -o jsonpath='{.data.setup-token}' | base64 -d)"
```

For å få OneUptime til å opprette kontoen når det starter, uten nettleser, legger du passordet i en Secret og oppgir den i `values.yaml`:

```bash
kubectl create secret generic oneuptime-first-admin --from-literal=password='<15 to 100 characters>'
```

```yaml title="values.yaml"
firstAdmin:
  email: you@example.com
  existingSecret:
    name: oneuptime-first-admin
```

Når serveren har en konto, brukes ingen av dem, og du kan slette den Secret-en. For å ha registrering slått av fra første start, slik at bare folk som er invitert til et prosjekt kan opprette en konto, setter du også `disableSignup: true`. OneUptime leser det én gang, mens serveren er ny: deretter er det **Tillat registrering** under **Innstillinger > Autentisering** i Admin Dashboard som bestemmer.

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

## Ta sikkerhetskopi av dataene dine

OneUptime lagrer dataene sine på klyngens persistente volumer: PostgreSQL har prosjektene, monitorene, hendelsene, statussidene og brukerne dine, og ClickHouse loggene, sporene og målingene dine. Ta sikkerhetskopi av begge til lagring utenfor klyngen, på en av disse måtene:

- **Planlagte sikkerhetskopier i Enterprise Edition.** Sett dem opp i Admin Dashboard under **Innstillinger > Sikkerhetskopier**. Se [Sikkerhetskopier](/docs/installation/backups).
- **Skyleverandørens sikkerhetskopier av de persistente volumene**, for eksempel planlagte øyeblikksbilder av PostgreSQL- og ClickHouse-diskene.
- **CloudNativePGs sikkerhetskopier med volum-øyeblikksbilder**, når PostgreSQL kjører på CloudNativePG-operatoren. Slå dem på i `values.yaml`, og bruk deretter endringen:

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

Med denne tidsplanen tas det sikkerhetskopi av PostgreSQL hver dag kl. 03:00. CloudNativePG sletter ikke gamle volum-øyeblikksbilder, så slett selv dem du ikke lenger trenger. [Disaster Recovery](/docs/installation/disaster-recovery) says how much each way can lose, and how to rehearse a restore.

### Fortell OneUptime om sikkerhetskopiene dine

OneUptime cannot see your snapshots unless they tell it. Have your backup tool run this command each time a backup finishes, with `failed` in place of `succeeded` for one that failed:

```bash
kubectl exec deploy/my-oneuptime-app -- node scripts/backup-check-in.js succeeded
```

The command runs in the OneUptime app pod, which holds the cluster key, and tells OneUptime that a backup finished just then. Run it wherever `kubectl` reaches your cluster.

The command can also say how big the backup was, with `--size-bytes`, and when it finished, with `--finished-at`, such as `--finished-at 2026-12-04T03:00:00Z`. Without `--finished-at`, OneUptime takes the time the command runs.

Punktet Sikkerhetskopier på siden **Serveroppsett** i Admin Dashboard viser da når den siste sikkerhetskopien ble ferdig. Det sier fra når den siste feilet, og viser sikkerhetskopiene dine som utdaterte når ingen har blitt ferdig på 7 dager.

Med CloudNativePG-sikkerhetskopiene slått på forteller chartet OneUptime om dem for deg: hver time melder en liten CronJob hvordan den nyeste gikk. Sett `postgresOperator.cnpg.backup.reportToOneUptime.enabled: false` for å slå det av.

Med Velero legger du til en post-backup-hook i Schedule-en din. Velero kjører den i OneUptimes app-pod, som har klyngenøkkelen, etter at den har sikkerhetskopiert den poden. Den forteller OneUptime at en sikkerhetskopi kjørte, men ikke om hver del av den virket:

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

## Ta vare på nøklene dine

Det OneUptime krypterer, kan bare leses med den `encryptionSecret` det ble kryptert med. Sett `oneuptimeSecret` og `encryptionSecret` selv i `values.yaml`, så ingen oppgradering erstatter dem, og ta vare på en kopi sammen med sikkerhetskopiene dine, utenfor klyngen:

```yaml title="values.yaml"
oneuptimeSecret: <random string>
encryptionSecret: <random string>
```

## Overvåk OneUptime utenfra

OneUptime sier fra til hovedadministratorene sine når e-posten, sondene eller databasene feiler, men det sier fra innenfra. Når klyngen, PostgreSQL, Valkey eller worker-podene stopper, kan ingenting der inne si fra til noen. Overvåk det derfor også fra et annet sted: fra OneUptime Cloud, fra en annen OneUptime eller fra en hvilken som helst oppetidstjeneste.

Send et heartbeat: en forespørsel OneUptime sender hvert minutt mens det har det bra, altså mens PostgreSQL, ClickHouse og Valkey svarer og en server tar bakgrunnsjobbene. På OneUptime Cloud eller en annen OneUptime [oppretter du en monitor for innkommende forespørsler](/docs/monitor/incoming-request-monitor#opprett-en-monitor-for-innkommende-forespørsler) som går offline når ingen forespørsel kommer inn, som i [Varsle når pingene stopper](/docs/monitor/incoming-request-monitor#marker-som-offline-hvis-det-ikke-kommer-noe-heartbeat-på-10-minutter-en-dødmannsbryter). Legg heartbeat-URL-en dens i `values.yaml`, og bruk deretter endringen:

```yaml title="values.yaml"
selfMonitoring:
  heartbeatUrl: https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
```

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```

Hver forespørsel er en POST av OneUptime-versjonen og ingenting annet. Øverst på **OneUptime-tilstand** i Admin Dashboard står det når den siste ble sendt og hva URL-en svarte.

Rett også en HTTP-monitor mot `https://<host>/status/health`. Den svarer `200` så lenge ingenting på **OneUptime-tilstand** må fikses, og `503` så lenge noe må det, eller så lenge OneUptime ikke kan si det. Den krever ingen innlogging, så den sier ikke mer enn `ok`, `degraded` eller `unknown`. `/status/database`, `/status/global-cache` og `/status/analytics-database` svarer `200` så lenge PostgreSQL, Valkey og ClickHouse gjør det.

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

## Neste trinn

:::cards
- [Selv-hosting-veiledning](/docs/installation/self-hosting-guide): Fra en tom klynge til en server som varsler deg.
- [Oppgradering](/docs/installation/upgrading): Ta sikkerhetskopi før hver oppgradering.
- [Sikkerhetskopier](/docs/installation/backups): De planlagte sikkerhetskopiene i Enterprise Edition.
- [Move OneUptime](/docs/installation/move): From Docker Compose or another cluster, with your data and your keys.
:::
