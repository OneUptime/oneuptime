# Kubernetes и Helm

Запускайте OneUptime в собственном кластере Kubernetes с помощью Helm-чарта. Ваш сервер OneUptime сам отдаёт эту страницу, поэтому она открывается без выхода в интернет и описывает чарт той версии, которую вы запускаете. Все значения, которые принимает чарт, описаны в документации самого чарта на [Artifact Hub](https://artifacthub.io/packages/helm/oneuptime/oneuptime).

:::cards
- [Установите чарт](#установите-чарт): Один файл значений и две команды.
- [Сделайте резервную копию данных](#сделайте-резервную-копию-данных): PostgreSQL и ClickHouse, в хранилище за пределами кластера.
- [Сохраните ключи](#сохраните-ключи): То, без чего резервные копии не прочитать.
- [Следите за OneUptime снаружи](#следите-за-oneuptime-снаружи): Узнайте из другого места, что он остановился.
- [Troubleshooting](#troubleshooting): diagnose.sh, the pods' logs, OneUptime Health, and what to check first.
:::

## Установите чарт

Создайте `values.yaml` с доменным именем или IP-адресом, по которому будут открывать OneUptime, без `http://`:

```yaml title="values.yaml"
host: oneuptime.example.com
# One team: small.
# Production: medium.
scale: small
```

`scale` sizes every pod and volume. `small` runs one pod of each service, for one team or a trial. `medium` runs two of each, with autoscaling, for production. With `scale: auto`, the chart chooses between the two from your cluster's nodes. [Sizing](/docs/installation/sizing) says how much telemetry each keeps. Without `scale`, each service runs one pod with little CPU and memory, and the install notes say what that leaves out.

Затем установите чарт:

```bash
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install my-oneuptime oneuptime/oneuptime -f values.yaml
```

**Сработало, если** `kubectl get pods` показывает каждый под в состоянии `Running`, а адрес открывает OneUptime. [Руководство по самостоятельному хостингу](/docs/installation/self-hosting-guide) продолжает с этого места: HTTPS, учётная запись администратора, а также почта, SMS и звонки.

Чтобы проверить его изнутри кластера, выполните `helm test my-oneuptime --logs`. Тест спрашивает OneUptime, что с ним не так, например база данных, до которой он не может достучаться, или миграция, которая не прошла, и выводит каждую проблему с её решением. Шаги настройки, которые новый сервер ещё не прошёл, например почта и HTTPS, перечисляются и не делают тест проваленным.

### Создайте учётную запись администратора

Первая учётная запись на новом сервере становится его главным администратором, и создать её может только ссылка для регистрации с токеном настройки сервера. Чарт хранит токен в Secret `my-oneuptime-secrets`, а `helm install` выводит команду, которая выводит ссылку:

```bash
echo "http://oneuptime.example.com/accounts/register?setup=$(kubectl get secret my-oneuptime-secrets -o jsonpath='{.data.setup-token}' | base64 -d)"
```

Чтобы OneUptime создал учётную запись при запуске, без браузера, положите её пароль в Secret и укажите этот Secret в `values.yaml`:

```bash
kubectl create secret generic oneuptime-first-admin --from-literal=password='<15 to 100 characters>'
```

```yaml title="values.yaml"
firstAdmin:
  email: you@example.com
  existingSecret:
    name: oneuptime-first-admin
```

Когда на сервере есть учётная запись, ни то ни другое больше не используется, и этот Secret можно удалить. Чтобы регистрация была выключена с первого запуска и учётную запись могли создать только люди, приглашённые в проект, задайте также `disableSignup: true`. OneUptime читает это значение один раз, пока сервер новый: дальше решает **Разрешить регистрацию** в разделе **Настройки > Аутентификация** в Admin Dashboard.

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

## Сделайте резервную копию данных

OneUptime хранит данные на постоянных томах кластера: в PostgreSQL — ваши проекты, мониторы, инциденты, страницы статуса и пользователи, в ClickHouse — ваши логи, трейсы и метрики. Делайте резервные копии обеих баз в хранилище за пределами кластера одним из этих способов:

- **Плановые резервные копии Enterprise Edition.** Настройте их в Admin Dashboard в разделе **Настройки > Резервные копии**. См. [Резервные копии](/docs/installation/backups).
- **Резервные копии постоянных томов у вашего облачного провайдера**, например плановые снимки дисков PostgreSQL и ClickHouse.
- **Резервные копии CloudNativePG на основе снимков томов**, если PostgreSQL работает под оператором CloudNativePG. Включите их в `values.yaml`, затем примените изменение:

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

По этому расписанию резервная копия PostgreSQL делается каждый день в 03:00. CloudNativePG не удаляет старые снимки томов, поэтому удаляйте ненужные сами. [Disaster Recovery](/docs/installation/disaster-recovery) says how much each way can lose, and how to rehearse a restore.

### Сообщайте OneUptime о резервных копиях

OneUptime cannot see your snapshots unless they tell it. Have your backup tool run this command each time a backup finishes, with `failed` in place of `succeeded` for one that failed:

```bash
kubectl exec deploy/my-oneuptime-app -- node scripts/backup-check-in.js succeeded
```

The command runs in the OneUptime app pod, which holds the cluster key, and tells OneUptime that a backup finished just then. Run it wherever `kubectl` reaches your cluster.

The command can also say how big the backup was, with `--size-bytes`, and when it finished, with `--finished-at`, such as `--finished-at 2026-12-04T03:00:00Z`. Without `--finished-at`, OneUptime takes the time the command runs.

Тогда пункт «Резервные копии» на странице **Настройка сервера** в Admin Dashboard показывает, когда завершилась последняя резервная копия. Он сообщает, если последняя не удалась, и показывает ваши резервные копии устаревшими, если за 7 дней не завершилась ни одна.

Если резервные копии CloudNativePG включены, чарт сам сообщает о них OneUptime: каждый час небольшой CronJob сообщает, как прошла самая новая. Чтобы это выключить, задайте `postgresOperator.cnpg.backup.reportToOneUptime.enabled: false`.

С Velero добавьте в свой Schedule хук, который выполняется после резервного копирования. Velero запускает его в поде app OneUptime, у которого есть ключ кластера, после того как сделает резервную копию этого пода. Хук сообщает OneUptime, что резервное копирование прошло, но не то, что сработала каждая его часть:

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

## Сохраните ключи

То, что шифрует OneUptime, можно прочитать только с тем `encryptionSecret`, которым оно было зашифровано. Задайте `oneuptimeSecret` и `encryptionSecret` сами в `values.yaml`, чтобы ни одно обновление их не заменило, и храните копию вместе с резервными копиями, за пределами кластера:

```yaml title="values.yaml"
oneuptimeSecret: <random string>
encryptionSecret: <random string>
```

## Следите за OneUptime снаружи

OneUptime сообщает своим главным администраторам, когда отказывают его почта, его зонды или его базы данных, но сообщает изнутри. Когда останавливаются кластер, PostgreSQL, Valkey или поды worker, ничто внутри не может никому об этом сказать. Поэтому следите за ним и из другого места: из OneUptime Cloud, из второго OneUptime или из любого сервиса мониторинга доступности.

Отправляйте heartbeat: запрос, который OneUptime отправляет каждую минуту, пока он здоров, то есть пока PostgreSQL, ClickHouse и Valkey отвечают и какой-нибудь сервер берёт его фоновые задачи. В OneUptime Cloud или другом OneUptime [создайте монитор входящих запросов](/docs/monitor/incoming-request-monitor#создание-монитора-входящих-запросов), который переходит в офлайн, когда запросы не приходят, как в разделе [Оповещение, когда пинги прекращаются](/docs/monitor/incoming-request-monitor#пометить-как-офлайн-если-heartbeat-не-приходил-10-минут-выключатель-мертвеца). Укажите его URL для heartbeat в `values.yaml`, затем примените изменение:

```yaml title="values.yaml"
selfMonitoring:
  heartbeatUrl: https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
```

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```

Каждый запрос — это POST с версией OneUptime, и ничего больше. Вверху страницы **Состояние OneUptime** в Admin Dashboard видно, когда был отправлен последний и что ответил URL.

Также направьте HTTP-монитор на `https://<host>/status/health`. Он отвечает `200`, пока на странице **Состояние OneUptime** нечего исправлять, и `503`, пока есть что, или пока OneUptime не может этого сказать. Он не требует входа, поэтому сообщает не больше чем `ok`, `degraded` или `unknown`. `/status/database`, `/status/global-cache` и `/status/analytics-database` отвечают `200`, пока отвечают PostgreSQL, Valkey и ClickHouse.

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

## Дальнейшие шаги

:::cards
- [Руководство по самостоятельному хостингу](/docs/installation/self-hosting-guide): От пустого кластера до сервера, который вызывает вас.
- [Обновление](/docs/installation/upgrading): Делайте резервную копию перед каждым обновлением.
- [Резервные копии](/docs/installation/backups): Плановые резервные копии Enterprise Edition.
- [Move OneUptime](/docs/installation/move): From Docker Compose or another cluster, with your data and your keys.
:::
