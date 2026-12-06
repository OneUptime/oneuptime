# Kubernetes en Helm

Draai OneUptime op uw eigen Kubernetes-cluster met de Helm-chart. Uw OneUptime-server serveert deze pagina zelf, dus hij opent ook zonder verbinding met internet en beschrijft de chart van de versie die u draait. Elke waarde die de chart aanneemt, staat in de documentatie van de chart zelf, op [Artifact Hub](https://artifacthub.io/packages/helm/oneuptime/oneuptime).

:::cards
- [De chart installeren](#de-chart-installeren): Eén waardenbestand en twee opdrachten.
- [Een back-up van uw gegevens maken](#een-back-up-van-uw-gegevens-maken): PostgreSQL en ClickHouse, naar opslag buiten het cluster.
- [Uw sleutels bewaren](#uw-sleutels-bewaren): Waarzonder uw back-ups niet te lezen zijn.
- [OneUptime van buitenaf bewaken](#oneuptime-van-buitenaf-bewaken): Hoor van elders wanneer het stopt.
- [Troubleshooting](#troubleshooting): diagnose.sh, the pods' logs, OneUptime Health, and what to check first.
:::

## De chart installeren

Maak een `values.yaml` met de domeinnaam of het IP-adres dat men gaat gebruiken, zonder `http://`:

```yaml title="values.yaml"
host: oneuptime.example.com
# One team: small.
# Production: medium.
scale: small
```

`scale` sizes every pod and volume. `small` runs one pod of each service, for one team or a trial. `medium` runs two of each, with autoscaling, for production. With `scale: auto`, the chart chooses between the two from your cluster's nodes. [Sizing](/docs/installation/sizing) says how much telemetry each keeps. Without `scale`, each service runs one pod with little CPU and memory, and the install notes say what that leaves out.

Installeer daarna de chart:

```bash
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install my-oneuptime oneuptime/oneuptime -f values.yaml
```

**Het is gelukt als** `kubectl get pods` elke pod als `Running` toont en het adres OneUptime opent. De [Handleiding zelf hosten](/docs/installation/self-hosting-guide) gaat vanaf daar verder: HTTPS, het beheerdersaccount, en e-mail, sms en oproepen.

Om het vanuit het cluster te controleren, voert u `helm test my-oneuptime --logs` uit. Die vraagt OneUptime wat er met zichzelf mis is, zoals een database die het niet bereikt of een migratie die mislukte, en toont elk probleem met de oplossing. De installatiestappen die een nieuwe server nog open heeft, zoals e-mail en HTTPS, worden opgesomd en laten de test niet mislukken.

### Het beheerdersaccount aanmaken

Het eerste account op een nieuwe server wordt de hoofdbeheerder ervan, en alleen de registratielink met het installatietoken van de server kan het aanmaken. De chart bewaart het token in de Secret `my-oneuptime-secrets`, en `helm install` toont de opdracht die de link toont:

```bash
echo "http://oneuptime.example.com/accounts/register?setup=$(kubectl get secret my-oneuptime-secrets -o jsonpath='{.data.setup-token}' | base64 -d)"
```

Wilt u dat OneUptime het account bij het starten aanmaakt, zonder browser, zet het wachtwoord dan in een Secret en noem die in `values.yaml`:

```bash
kubectl create secret generic oneuptime-first-admin --from-literal=password='<15 to 100 characters>'
```

```yaml title="values.yaml"
firstAdmin:
  email: you@example.com
  existingSecret:
    name: oneuptime-first-admin
```

Zodra de server een account heeft, wordt geen van beide nog gebruikt en kunt u die Secret verwijderen. Wilt u registratie vanaf de eerste start uit hebben, zodat alleen mensen die voor een project zijn uitgenodigd een account kunnen aanmaken, zet dan ook `disableSignup: true`. OneUptime leest dit één keer, zolang de server nieuw is: daarna beslist **Registratie toestaan** onder **Instellingen > Authenticatie** in het Admin Dashboard.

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

## Een back-up van uw gegevens maken

OneUptime bewaart zijn gegevens op de persistent volumes van het cluster: PostgreSQL bevat uw projecten, monitors, incidenten, statuspagina's en gebruikers, en ClickHouse uw logs, traces en metrics. Maak van beide een back-up naar opslag buiten het cluster, op een van deze manieren:

- **Geplande back-ups van de Enterprise Edition.** Stel ze in het Admin Dashboard in onder **Instellingen > Back-ups**. Zie [Back-ups](/docs/installation/backups).
- **De back-ups van de persistent volumes door uw cloudprovider**, zoals geplande snapshots van de schijven van PostgreSQL en ClickHouse.
- **De volume-snapshotback-ups van CloudNativePG**, als PostgreSQL op de CloudNativePG-operator draait. Zet ze aan in `values.yaml` en pas de wijziging daarna toe:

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

Met dit schema wordt er elke dag om 03:00 een back-up van PostgreSQL gemaakt. CloudNativePG verwijdert oude volume-snapshots niet, dus verwijder zelf de snapshots die u niet meer nodig hebt. [Disaster Recovery](/docs/installation/disaster-recovery) says how much each way can lose, and how to rehearse a restore.

### OneUptime over uw back-ups vertellen

OneUptime cannot see your snapshots unless they tell it. Have your backup tool run this command each time a backup finishes, with `failed` in place of `succeeded` for one that failed:

```bash
kubectl exec deploy/my-oneuptime-app -- node scripts/backup-check-in.js succeeded
```

The command runs in the OneUptime app pod, which holds the cluster key, and tells OneUptime that a backup finished just then. Run it wherever `kubectl` reaches your cluster.

The command can also say how big the backup was, with `--size-bytes`, and when it finished, with `--finished-at`, such as `--finished-at 2026-12-04T03:00:00Z`. Without `--finished-at`, OneUptime takes the time the command runs.

Het onderdeel Back-ups op de pagina **Serverinstelling** van het Admin Dashboard toont dan wanneer de laatste back-up klaar was. Het zegt het als de laatste mislukte, en toont uw back-ups als verouderd als er 7 dagen lang geen klaar is gekomen.

Met de back-ups van CloudNativePG aan vertelt de chart het OneUptime voor u: elk uur meldt een kleine CronJob hoe de nieuwste ging. Zet `postgresOperator.cnpg.backup.reportToOneUptime.enabled: false` om dat uit te zetten.

Voeg met Velero een post-back-uphook toe aan uw Schedule. Velero voert die uit in de app-pod van OneUptime, die de clustersleutel heeft, nadat het van die pod een back-up heeft gemaakt. De hook vertelt OneUptime dat er een back-up liep, maar niet of elk deel ervan werkte:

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

## Uw sleutels bewaren

Wat OneUptime versleutelt, is alleen te lezen met het `encryptionSecret` waarmee het is versleuteld. Stel `oneuptimeSecret` en `encryptionSecret` zelf in `values.yaml` in, zodat geen upgrade ze vervangt, en bewaar een kopie bij uw back-ups, buiten het cluster:

```yaml title="values.yaml"
oneuptimeSecret: <random string>
encryptionSecret: <random string>
```

## OneUptime van buitenaf bewaken

OneUptime laat zijn hoofdbeheerders weten wanneer zijn e-mail, zijn sondes of zijn databases uitvallen, maar het laat dat van binnenuit weten. Als het cluster, PostgreSQL, Valkey of de worker-pods stoppen, kan niets daarbinnen het iemand laten weten. Bewaak het dus ook van ergens anders: vanuit OneUptime Cloud, vanuit een tweede OneUptime of vanuit een willekeurige uptimedienst.

Stuur een heartbeat: een verzoek dat OneUptime elke minuut stuurt zolang het gezond is, dat wil zeggen zolang PostgreSQL, ClickHouse en Valkey antwoorden en een server zijn achtergrondtaken oppakt. Maak in OneUptime Cloud of een andere OneUptime [een monitor voor inkomende verzoeken](/docs/monitor/incoming-request-monitor#een-monitor-voor-inkomende-verzoeken-maken) die offline gaat als er geen verzoek binnenkomt, zoals in [Waarschuwen als de pings stoppen](/docs/monitor/incoming-request-monitor#als-offline-markeren-als-er-10-minuten-geen-heartbeat-komt-een-dodemansknop). Zet de heartbeat-URL ervan in `values.yaml` en pas de wijziging dan toe:

```yaml title="values.yaml"
selfMonitoring:
  heartbeatUrl: https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
```

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```

Elk verzoek is een POST van de OneUptime-versie, en verder niets. Bovenaan **OneUptime-gezondheid** in het Admin Dashboard staat wanneer het laatste is verstuurd en wat de URL antwoordde.

Richt daarnaast een HTTP-monitor op `https://<host>/status/health`. Die antwoordt `200` zolang niets op **OneUptime-gezondheid** moet worden opgelost, en `503` zolang er wel iets is, of zolang OneUptime het niet kan zeggen. Hij vraagt niet om aanmelden, dus zegt hij niet meer dan `ok`, `degraded` of `unknown`. `/status/database`, `/status/global-cache` en `/status/analytics-database` antwoorden `200` zolang PostgreSQL, Valkey en ClickHouse dat doen.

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

## Volgende stappen

:::cards
- [Handleiding zelf hosten](/docs/installation/self-hosting-guide): Van een leeg cluster naar een server die u oproept.
- [Upgraden](/docs/installation/upgrading): Maak een back-up vóór elke upgrade.
- [Back-ups](/docs/installation/backups): De geplande back-ups van de Enterprise Edition.
- [Move OneUptime](/docs/installation/move): From Docker Compose or another cluster, with your data and your keys.
:::
