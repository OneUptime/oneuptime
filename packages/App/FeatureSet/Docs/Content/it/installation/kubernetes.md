# Kubernetes e Helm

Esegui OneUptime sul tuo cluster Kubernetes con il chart Helm. Il tuo server OneUptime serve questa pagina da sé, quindi si apre anche senza accesso a internet e descrive il chart della versione che esegui. Ogni valore che il chart accetta è nella documentazione del chart, su [Artifact Hub](https://artifacthub.io/packages/helm/oneuptime/oneuptime).

:::cards
- [Installare il chart](#installare-il-chart): Un file di valori e due comandi.
- [Fare il backup dei tuoi dati](#fare-il-backup-dei-tuoi-dati): PostgreSQL e ClickHouse, su uno storage fuori dal cluster.
- [Conservare le chiavi](#conservare-le-chiavi): Ciò senza cui i tuoi backup non si possono leggere.
- [Sorvegliare OneUptime dall'esterno](#sorvegliare-oneuptime-dallesterno): Sapere quando si ferma, da un altro posto.
- [Troubleshooting](#troubleshooting): diagnose.sh, the pods' logs, OneUptime Health, and what to check first.
:::

## Installare il chart

Crea un `values.yaml` con il nome di dominio o l'indirizzo IP che verrà usato, senza `http://`:

```yaml title="values.yaml"
host: oneuptime.example.com
# One team: small.
# Production: medium.
scale: small
```

`scale` sizes every pod and volume. `small` runs one pod of each service, for one team or a trial. `medium` runs two of each, with autoscaling, for production. With `scale: auto`, the chart chooses between the two from your cluster's nodes. [Sizing](/docs/installation/sizing) says how much telemetry each keeps. Without `scale`, each service runs one pod with little CPU and memory, and the install notes say what that leaves out.

Poi installa il chart:

```bash
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install my-oneuptime oneuptime/oneuptime -f values.yaml
```

**Ha funzionato quando** `kubectl get pods` mostra ogni pod `Running` e l'indirizzo apre OneUptime. La [Guida al self-hosting](/docs/installation/self-hosting-guide) prosegue da lì: HTTPS, l'account di amministrazione, poi email, SMS e chiamate.

Per verificarlo dall'interno del cluster, esegui `helm test my-oneuptime --logs`. Chiede a OneUptime che cosa non va in lui, come un database che non riesce a raggiungere o una migrazione fallita, e stampa ogni problema con la sua soluzione. I passi di configurazione che un server nuovo ha ancora aperti, come l'email e HTTPS, vengono elencati e non lo fanno fallire.

### Creare l'account di amministrazione

Il primo account di un server nuovo ne diventa l'amministratore principale, e solo il link di registrazione che contiene il token di configurazione del server può crearlo. Il chart tiene il token nel Secret `my-oneuptime-secrets`, e `helm install` stampa il comando che stampa il link:

```bash
echo "http://oneuptime.example.com/accounts/register?setup=$(kubectl get secret my-oneuptime-secrets -o jsonpath='{.data.setup-token}' | base64 -d)"
```

Perché OneUptime crei l'account all'avvio, senza browser, metti la sua password in un Secret e indicalo in `values.yaml`:

```bash
kubectl create secret generic oneuptime-first-admin --from-literal=password='<15 to 100 characters>'
```

```yaml title="values.yaml"
firstAdmin:
  email: you@example.com
  existingSecret:
    name: oneuptime-first-admin
```

Quando il server ha un account, nessuno dei due viene più usato e puoi eliminare quel Secret. Per avere la registrazione disattivata fin dal primo avvio, così che solo le persone invitate in un progetto possano creare un account, imposta anche `disableSignup: true`. OneUptime lo legge una volta sola, finché il server è nuovo: da lì in poi decide **Consenti la registrazione** in **Impostazioni > Autenticazione** dell'Admin Dashboard.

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

## Fare il backup dei tuoi dati

OneUptime tiene i suoi dati sui volumi persistenti del cluster: PostgreSQL contiene i tuoi progetti, monitor, incidenti, pagine di stato e utenti, e ClickHouse i tuoi log, trace e metriche. Fai il backup di entrambi su uno storage fuori dal cluster, in uno di questi modi:

- **I backup pianificati dell'Enterprise Edition.** Configurali nell'Admin Dashboard, in **Impostazioni > Backup**. Vedi [Backup](/docs/installation/backups).
- **I backup dei volumi persistenti del tuo provider cloud**, come gli snapshot pianificati dei dischi di PostgreSQL e di ClickHouse.
- **I backup con snapshot dei volumi di CloudNativePG**, quando PostgreSQL gira sull'operatore CloudNativePG. Attivali in `values.yaml`, poi applica la modifica:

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

Con questa pianificazione il backup di PostgreSQL si fa ogni giorno alle 03:00. CloudNativePG non elimina i vecchi snapshot dei volumi: elimina tu quelli che non ti servono più. [Disaster Recovery](/docs/installation/disaster-recovery) says how much each way can lose, and how to rehearse a restore.

### Informare OneUptime dei tuoi backup

OneUptime cannot see your snapshots unless they tell it. Have your backup tool run this command each time a backup finishes, with `failed` in place of `succeeded` for one that failed:

```bash
kubectl exec deploy/my-oneuptime-app -- node scripts/backup-check-in.js succeeded
```

The command runs in the OneUptime app pod, which holds the cluster key, and tells OneUptime that a backup finished just then. Run it wherever `kubectl` reaches your cluster.

The command can also say how big the backup was, with `--size-bytes`, and when it finished, with `--finished-at`, such as `--finished-at 2026-12-04T03:00:00Z`. Without `--finished-at`, OneUptime takes the time the command runs.

La voce Backup della pagina **Configurazione del server** dell'Admin Dashboard mostra allora quando è finito l'ultimo backup. Lo dice quando l'ultimo è fallito, e mostra i tuoi backup come non aggiornati quando nessuno è finito da 7 giorni.

Con i backup di CloudNativePG attivi, il chart lo dice a OneUptime al posto tuo: ogni ora, un piccolo CronJob riferisce com'è andato il più recente. Per disattivarlo, imposta `postgresOperator.cnpg.backup.reportToOneUptime.enabled: false`.

Con Velero, aggiungi un hook post-backup al tuo Schedule. Velero lo esegue nel pod app di OneUptime, che ha la chiave del cluster, dopo aver fatto il backup di quel pod. Dice a OneUptime che un backup c'è stato, ma non se ogni sua parte ha funzionato:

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

## Conservare le chiavi

Ciò che OneUptime cifra si può leggere solo con l'`encryptionSecret` con cui è stato cifrato. Imposta tu `oneuptimeSecret` ed `encryptionSecret` in `values.yaml`, così che nessun aggiornamento li sostituisca, e tienine una copia con i tuoi backup, fuori dal cluster:

```yaml title="values.yaml"
oneuptimeSecret: <random string>
encryptionSecret: <random string>
```

## Sorvegliare OneUptime dall'esterno

OneUptime avvisa i suoi amministratori principali quando la sua email, le sue sonde o i suoi database si guastano, ma li avvisa dall'interno. Quando il cluster, PostgreSQL, Valkey o i pod dei worker si fermano, niente al suo interno può avvisare qualcuno. Perciò sorveglialo anche da un altro posto: da OneUptime Cloud, da un secondo OneUptime o da qualsiasi servizio di uptime.

Invia un heartbeat: una richiesta che OneUptime invia ogni minuto finché sta bene, cioè finché PostgreSQL, ClickHouse e Valkey rispondono e un server prende i suoi job in background. Su OneUptime Cloud o su un altro OneUptime, [crea un monitor di richieste in arrivo](/docs/monitor/incoming-request-monitor#creare-un-monitor-di-richieste-in-arrivo) che va offline quando non arriva nessuna richiesta, come in [Avvisare quando i ping si fermano](/docs/monitor/incoming-request-monitor#segnare-offline-se-non-arriva-un-heartbeat-in-10-minuti-un-interruttore-a-uomo-morto). Metti il suo URL di heartbeat in `values.yaml`, poi applica la modifica:

```yaml title="values.yaml"
selfMonitoring:
  heartbeatUrl: https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
```

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```

Ogni richiesta è un POST della versione di OneUptime, e nient'altro. La parte alta di **Integrità di OneUptime** nell'Admin Dashboard mostra quando è stata inviata l'ultima e che cosa ha risposto l'URL.

Punta anche un monitor HTTP su `https://<host>/status/health`. Risponde `200` finché niente in **Integrità di OneUptime** va sistemato, e `503` finché qualcosa va sistemato, o finché OneUptime non può dirlo. Non richiede l'accesso, quindi non dice più di `ok`, `degraded` o `unknown`. `/status/database`, `/status/global-cache` e `/status/analytics-database` rispondono `200` finché PostgreSQL, Valkey e ClickHouse rispondono.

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

## Passi successivi

:::cards
- [Guida al self-hosting](/docs/installation/self-hosting-guide): Da un cluster vuoto a un server che ti avvisa.
- [Aggiornamento](/docs/installation/upgrading): Fai un backup prima di ogni aggiornamento.
- [Backup](/docs/installation/backups): I backup pianificati dell'Enterprise Edition.
- [Move OneUptime](/docs/installation/move): From Docker Compose or another cluster, with your data and your keys.
:::
