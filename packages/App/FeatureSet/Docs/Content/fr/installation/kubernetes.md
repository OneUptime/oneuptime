# Kubernetes et Helm

Faites tourner OneUptime sur votre propre cluster Kubernetes avec le chart Helm. Votre serveur OneUptime sert lui-même cette page : elle s'ouvre sans accès à Internet et décrit le chart de la version que vous utilisez. Chaque valeur que le chart accepte se trouve dans la documentation du chart, sur [Artifact Hub](https://artifacthub.io/packages/helm/oneuptime/oneuptime).

:::cards
- [Installer le chart](#installer-le-chart): Un fichier de valeurs et deux commandes.
- [Sauvegarder vos données](#sauvegarder-vos-données): PostgreSQL et ClickHouse, vers un stockage hors du cluster.
- [Garder vos clés](#garder-vos-clés): Ce sans quoi vos sauvegardes sont illisibles.
- [Surveiller OneUptime depuis l'extérieur](#surveiller-oneuptime-depuis-lextérieur): Savoir quand il s'arrête, depuis un autre endroit.
- [Troubleshooting](#troubleshooting): diagnose.sh, the pods' logs, OneUptime Health, and what to check first.
:::

## Installer le chart

Créez un `values.yaml` avec le nom de domaine ou l'adresse IP que l'on utilisera, sans `http://` :

```yaml title="values.yaml"
host: oneuptime.example.com
# One team: small.
# Production: medium.
scale: small
```

`scale` sizes every pod and volume. `small` runs one pod of each service, for one team or a trial. `medium` runs two of each, with autoscaling, for production. With `scale: auto`, the chart chooses between the two from your cluster's nodes. [Sizing](/docs/installation/sizing) says how much telemetry each keeps. Without `scale`, each service runs one pod with little CPU and memory, and the install notes say what that leaves out.

Installez ensuite le chart :

```bash
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install my-oneuptime oneuptime/oneuptime -f values.yaml
```

**Cela a fonctionné quand** `kubectl get pods` montre chaque pod `Running` et que l'adresse ouvre OneUptime. Le [Guide de l'auto-hébergement](/docs/installation/self-hosting-guide) continue à partir de là : HTTPS, le compte d'administration, puis l'e-mail, les SMS et les appels.

Pour le vérifier depuis l'intérieur du cluster, lancez `helm test my-oneuptime --logs`. Il demande à OneUptime ce qui ne va pas chez lui, comme une base de données qu'il ne peut pas joindre ou une migration qui a échoué, et affiche chaque problème avec sa solution. Les étapes de configuration qu'un nouveau serveur n'a pas encore faites, comme l'e-mail et HTTPS, sont listées et ne le font pas échouer.

### Créer le compte d'administration

Le premier compte d'un nouveau serveur en devient l'administrateur principal, et seul le lien d'inscription qui contient le jeton de configuration du serveur peut le créer. Le chart garde le jeton dans le Secret `my-oneuptime-secrets`, et `helm install` affiche la commande qui affiche le lien :

```bash
echo "http://oneuptime.example.com/accounts/register?setup=$(kubectl get secret my-oneuptime-secrets -o jsonpath='{.data.setup-token}' | base64 -d)"
```

Pour que OneUptime crée le compte au démarrage, sans navigateur, mettez son mot de passe dans un Secret et nommez celui-ci dans `values.yaml` :

```bash
kubectl create secret generic oneuptime-first-admin --from-literal=password='<15 to 100 characters>'
```

```yaml title="values.yaml"
firstAdmin:
  email: you@example.com
  existingSecret:
    name: oneuptime-first-admin
```

Une fois que le serveur a un compte, ni l'un ni l'autre ne sert plus, et vous pouvez supprimer ce Secret. Pour que les inscriptions soient fermées dès le premier démarrage, et que seules les personnes invitées dans un projet puissent créer un compte, définissez aussi `disableSignup: true`. OneUptime ne le lit qu'une fois, tant que le serveur est neuf : ensuite, c'est **Autoriser les inscriptions** sous **Paramètres > Authentification** dans l'Admin Dashboard qui décide.

### Check your installation

When something does not work, run `diagnose.sh` on a computer whose `kubectl` reaches the cluster. It checks a Helm install as the doctor checks Docker Compose: every pod and why one does not start, an upgrade that is stuck, PostgreSQL, ClickHouse and Valkey, what OneUptime says is wrong with itself, the address people open and its certificate, and the ingress. It only reads, and it ends with what it found, worst first, each with its fix. Every OneUptime serves the script of its own release:

```bash
curl -fsSL http://oneuptime.example.com/install/diagnose -o diagnose.sh
bash diagnose.sh
```

It finds the release and its namespace itself; name them with `--namespace` and `--release` when it cannot. While OneUptime does not answer, download the script from `https://oneuptime.com/install/diagnose`, the latest release's, which checks earlier releases too. It exits with `1` when something needs fixing, and with `2` when it could not run a check.

## Sauvegarder vos données

OneUptime garde ses données sur les volumes persistants du cluster : PostgreSQL contient vos projets, moniteurs, incidents, pages de statut et utilisateurs, et ClickHouse vos logs, traces et métriques. Sauvegardez les deux vers un stockage hors du cluster, de l'une de ces façons :

- **Les sauvegardes planifiées de l'Enterprise Edition.** Configurez-les dans l'Admin Dashboard sous **Paramètres > Sauvegardes**. Voir [Sauvegardes](/docs/installation/backups).
- **Les sauvegardes des volumes persistants par votre fournisseur cloud**, comme des instantanés planifiés des disques de PostgreSQL et de ClickHouse.
- **Les sauvegardes par instantané de volume de CloudNativePG**, quand PostgreSQL tourne sur l'opérateur CloudNativePG. Activez-les dans `values.yaml`, puis appliquez la modification :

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

Ce planning sauvegarde PostgreSQL chaque jour à 03:00. CloudNativePG ne supprime pas les anciens instantanés de volume : supprimez vous-même ceux dont vous n'avez plus besoin. [Disaster Recovery](/docs/installation/disaster-recovery) says how much each way can lose, and how to rehearse a restore.

### Informer OneUptime de vos sauvegardes

OneUptime cannot see your snapshots unless they tell it. Have your backup tool run this command each time a backup finishes, with `failed` in place of `succeeded` for one that failed:

```bash
kubectl exec deploy/my-oneuptime-app -- node scripts/backup-check-in.js succeeded
```

The command runs in the OneUptime app pod, which holds the cluster key, and tells OneUptime that a backup finished just then. Run it wherever `kubectl` reaches your cluster.

The command can also say how big the backup was, with `--size-bytes`, and when it finished, with `--finished-at`, such as `--finished-at 2026-12-04T03:00:00Z`. Without `--finished-at`, OneUptime takes the time the command runs.

L'élément Sauvegardes de la page **Configuration du serveur** de l'Admin Dashboard montre alors quand la dernière sauvegarde s'est terminée. Il le dit quand la dernière a échoué, et il montre vos sauvegardes comme périmées quand aucune ne s'est terminée depuis 7 jours.

Avec les sauvegardes de CloudNativePG activées, le chart en informe OneUptime pour vous : toutes les heures, un petit CronJob indique comment s'est passée la plus récente. Pour désactiver cela, définissez `postgresOperator.cnpg.backup.reportToOneUptime.enabled: false`.

Avec Velero, ajoutez un hook post-sauvegarde à votre Schedule. Velero l'exécute dans le pod app de OneUptime, qui a la clé du cluster, après avoir sauvegardé ce pod. Il dit à OneUptime qu'une sauvegarde a eu lieu, mais pas si chaque partie a fonctionné :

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

## Garder vos clés

Ce que OneUptime chiffre ne peut être lu qu'avec l'`encryptionSecret` qui a servi à le chiffrer. Définissez vous-même `oneuptimeSecret` et `encryptionSecret` dans `values.yaml`, pour qu'aucune mise à niveau ne les remplace, et gardez-en une copie avec vos sauvegardes, hors du cluster :

```yaml title="values.yaml"
oneuptimeSecret: <random string>
encryptionSecret: <random string>
```

## Surveiller OneUptime depuis l'extérieur

OneUptime prévient ses administrateurs principaux quand son e-mail, ses sondes ou ses bases de données tombent en panne, mais il les prévient depuis l'intérieur. Quand le cluster, PostgreSQL, Valkey ou les pods de worker s'arrêtent, rien à l'intérieur ne peut prévenir qui que ce soit. Surveillez-le donc aussi depuis ailleurs : depuis OneUptime Cloud, depuis un second OneUptime ou depuis n'importe quel service de disponibilité.

Envoyez un heartbeat : une requête que OneUptime envoie chaque minute tant qu'il va bien, c'est-à-dire tant que PostgreSQL, ClickHouse et Valkey répondent et qu'un serveur prend ses tâches de fond. Sur OneUptime Cloud ou un autre OneUptime, [créez un moniteur de requêtes entrantes](/docs/monitor/incoming-request-monitor#créer-un-moniteur-de-requêtes-entrantes) qui passe hors ligne quand aucune requête n'arrive, comme dans [Alerter quand les pings s'arrêtent](/docs/monitor/incoming-request-monitor#marquer-hors-ligne-sil-ny-a-pas-de-heartbeat-en-10-minutes-un-interrupteur-de-lhomme-mort). Mettez son URL de heartbeat dans `values.yaml`, puis appliquez la modification :

```yaml title="values.yaml"
selfMonitoring:
  heartbeatUrl: https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
```

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```

Chaque requête est un POST de la version de OneUptime, et rien d'autre. Le haut de **Santé OneUptime** dans l'Admin Dashboard montre quand la dernière a été envoyée et ce que l'URL a répondu.

Pointez aussi un moniteur HTTP sur `https://<host>/status/health`. Il répond `200` tant que rien sur **Santé OneUptime** n'est à corriger, et `503` tant que quelque chose l'est, ou tant que OneUptime ne peut pas le dire. Il ne demande aucune connexion, donc il n'en dit pas plus que `ok`, `degraded` ou `unknown`. `/status/database`, `/status/global-cache` et `/status/analytics-database` répondent `200` tant que PostgreSQL, Valkey et ClickHouse répondent.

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

## Étapes suivantes

:::cards
- [Guide de l'auto-hébergement](/docs/installation/self-hosting-guide): D'un cluster vide à un serveur qui vous alerte.
- [Mise à niveau](/docs/installation/upgrading): Sauvegarder avant chaque mise à niveau.
- [Sauvegardes](/docs/installation/backups): Les sauvegardes planifiées de l'Enterprise Edition.
- [Move OneUptime](/docs/installation/move): From Docker Compose or another cluster, with your data and your keys.
:::
