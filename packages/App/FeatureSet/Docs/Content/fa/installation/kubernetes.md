# Kubernetes و Helm

OneUptime را با چارت Helm روی خوشهٔ Kubernetes خودتان اجرا کنید. این صفحه را خود سرور OneUptime شما ارائه می‌دهد، پس بدون دسترسی به اینترنت هم باز می‌شود و چارتِ همان نسخه‌ای را توضیح می‌دهد که اجرا می‌کنید. هر مقداری که چارت می‌پذیرد در مستندات خود چارت، در [Artifact Hub](https://artifacthub.io/packages/helm/oneuptime/oneuptime)، آمده است.

:::cards
- [چارت را نصب کنید](#چارت-را-نصب-کنید): یک فایل مقادیر و دو فرمان.
- [از داده‌هایتان پشتیبان بگیرید](#از-دادههایتان-پشتیبان-بگیرید): PostgreSQL و ClickHouse، در فضای ذخیره‌سازی بیرون از خوشه.
- [کلیدهایتان را نگه دارید](#کلیدهایتان-را-نگه-دارید): آنچه نسخه‌های پشتیبان بدون آن خواندنی نیستند.
- [OneUptime را از بیرون زیر نظر بگیرید](#oneuptime-را-از-بیرون-زیر-نظر-بگیرید): از جای دیگری بفهمید کی از کار می‌افتد.
- [Troubleshooting](#troubleshooting): diagnose.sh, the pods' logs, OneUptime Health, and what to check first.
:::

## چارت را نصب کنید

یک `values.yaml` با نام دامنه یا نشانی IP که دیگران به کار خواهند برد بسازید، بدون `http://`:

```yaml title="values.yaml"
host: oneuptime.example.com
# One team: small.
# Production: medium.
scale: small
```

`scale` sizes every pod and volume. `small` runs one pod of each service, for one team or a trial. `medium` runs two of each, with autoscaling, for production. With `scale: auto`, the chart chooses between the two from your cluster's nodes. [Sizing](/docs/installation/sizing) says how much telemetry each keeps. Without `scale`, each service runs one pod with little CPU and memory, and the install notes say what that leaves out.

سپس چارت را نصب کنید:

```bash
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install my-oneuptime oneuptime/oneuptime -f values.yaml
```

**درست کار کرده وقتی** `kubectl get pods` هر پاد را `Running` نشان دهد و آن نشانی OneUptime را باز کند. [راهنمای خودمیزبانی](/docs/installation/self-hosting-guide) از همین جا ادامه می‌دهد: HTTPS، حساب مدیر، و ایمیل، پیامک و تماس.

برای بررسی آن از درون خوشه، `helm test my-oneuptime --logs` را اجرا کنید. این فرمان از OneUptime می‌پرسد چه مشکلی دارد، مثلاً پایگاه داده‌ای که به آن دسترسی ندارد یا مهاجرتی که شکست خورده، و هر مشکل را با راه‌حلش چاپ می‌کند. گام‌های راه‌اندازی که یک سرور تازه هنوز انجام نداده، مثل ایمیل و HTTPS، فهرست می‌شوند و باعث شکست آزمون نمی‌شوند.

### حساب مدیر را بسازید

نخستین حساب روی یک سرور تازه مدیر اصلی آن می‌شود، و فقط پیوند ثبت‌نامی که توکن راه‌اندازی سرور را دارد می‌تواند آن را بسازد. چارت توکن را در Secret به نام `my-oneuptime-secrets` نگه می‌دارد، و `helm install` فرمانی را چاپ می‌کند که پیوند را چاپ می‌کند:

```bash
echo "http://oneuptime.example.com/accounts/register?setup=$(kubectl get secret my-oneuptime-secrets -o jsonpath='{.data.setup-token}' | base64 -d)"
```

برای اینکه OneUptime هنگام شروع، بدون مرورگر، حساب را بسازد، گذرواژهٔ آن را در یک Secret بگذارید و نام آن را در `values.yaml` بیاورید:

```bash
kubectl create secret generic oneuptime-first-admin --from-literal=password='<15 to 100 characters>'
```

```yaml title="values.yaml"
firstAdmin:
  email: you@example.com
  existingSecret:
    name: oneuptime-first-admin
```

وقتی سرور حسابی داشت، هیچ‌کدام دیگر به کار نمی‌روند و می‌توانید آن Secret را پاک کنید. برای اینکه ثبت‌نام از همان شروع اول خاموش باشد، تا فقط کسانی که به یک پروژه دعوت شده‌اند بتوانند حساب بسازند، `disableSignup: true` را هم تنظیم کنید. OneUptime آن را یک بار می‌خواند، تا وقتی سرور تازه است: از آن پس **اجازه ثبت‌نام** در **تنظیمات > احراز هویت** در Admin Dashboard تصمیم می‌گیرد.

### Check your installation

When something does not work, run `diagnose.sh` on a computer whose `kubectl` reaches the cluster. It checks a Helm install as the doctor checks Docker Compose: every pod and why one does not start, an upgrade that is stuck, PostgreSQL, ClickHouse and Valkey, what OneUptime says is wrong with itself, the address people open and its certificate, and the ingress. It only reads, and it ends with what it found, worst first, each with its fix. Every OneUptime serves the script of its own release:

```bash
curl -fsSL http://oneuptime.example.com/install/diagnose -o diagnose.sh
bash diagnose.sh
```

It finds the release and its namespace itself; name them with `--namespace` and `--release` when it cannot. While OneUptime does not answer, download the script from `https://oneuptime.com/install/diagnose`, the latest release's, which checks earlier releases too. It exits with `1` when something needs fixing, and with `2` when it could not run a check.

## از داده‌هایتان پشتیبان بگیرید

OneUptime داده‌هایش را روی حجم‌های پایدار خوشه نگه می‌دارد: PostgreSQL پروژه‌ها، مانیتورها، رخدادها، صفحه‌های وضعیت و کاربران شما را دارد، و ClickHouse لاگ‌ها، ردگیری‌ها و متریک‌های شما را. از هر دو، به یکی از این روش‌ها، در فضای ذخیره‌سازی بیرون از خوشه پشتیبان بگیرید:

- **پشتیبان‌گیری زمان‌بندی‌شدهٔ نسخه سازمانی.** آن را در Admin Dashboard در **تنظیمات** > **نسخه‌های پشتیبان** راه‌اندازی کنید. [پشتیبان‌گیری](/docs/installation/backups) را ببینید.
- **پشتیبان‌گیری ارائه‌دهندهٔ ابری شما از حجم‌های پایدار**، مانند اسنپ‌شات‌های زمان‌بندی‌شده از دیسک‌های PostgreSQL و ClickHouse.
- **پشتیبان‌گیری CloudNativePG با اسنپ‌شات حجم**، وقتی PostgreSQL روی اپراتور CloudNativePG اجرا می‌شود. آن را در `values.yaml` روشن کنید و سپس تغییر را اعمال کنید:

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

با این زمان‌بندی، هر روز ساعت 03:00 از PostgreSQL پشتیبان گرفته می‌شود. CloudNativePG اسنپ‌شات‌های قدیمی حجم را پاک نمی‌کند، پس آن‌هایی را که دیگر لازم ندارید خودتان پاک کنید. [Disaster Recovery](/docs/installation/disaster-recovery) says how much each way can lose, and how to rehearse a restore.

### به OneUptime از نسخه‌های پشتیبانتان خبر دهید

OneUptime cannot see your snapshots unless they tell it. Have your backup tool run this command each time a backup finishes, with `failed` in place of `succeeded` for one that failed:

```bash
kubectl exec deploy/my-oneuptime-app -- node scripts/backup-check-in.js succeeded
```

The command runs in the OneUptime app pod, which holds the cluster key, and tells OneUptime that a backup finished just then. Run it wherever `kubectl` reaches your cluster.

The command can also say how big the backup was, with `--size-bytes`, and when it finished, with `--finished-at`, such as `--finished-at 2026-12-04T03:00:00Z`. Without `--finished-at`, OneUptime takes the time the command runs.

آن‌گاه بخش نسخه‌های پشتیبان در صفحهٔ **راه‌اندازی سرور** در Admin Dashboard نشان می‌دهد آخرین پشتیبان‌گیری کی تمام شد. اگر آخرین آن‌ها ناموفق بوده باشد این را می‌گوید، و اگر 7 روز هیچ‌کدام تمام نشده باشد، نسخه‌های پشتیبانتان را قدیمی نشان می‌دهد.

با روشن بودن پشتیبان‌گیری‌های CloudNativePG، چارت خودش از طرف شما به OneUptime خبر می‌دهد: هر ساعت یک CronJob کوچک گزارش می‌دهد که تازه‌ترین آن‌ها چطور پیش رفت. برای خاموش کردن این کار، `postgresOperator.cnpg.backup.reportToOneUptime.enabled: false` را تنظیم کنید.

با Velero، یک hook پس از پشتیبان‌گیری به Schedule خود اضافه کنید. Velero آن را در پاد app در OneUptime، که کلید خوشه را دارد، پس از پشتیبان‌گیری از همان پاد اجرا می‌کند. این hook به OneUptime می‌گوید که یک پشتیبان‌گیری انجام شد، اما نه اینکه همهٔ بخش‌هایش درست کار کرد:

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

## کلیدهایتان را نگه دارید

آنچه OneUptime رمزنگاری می‌کند فقط با همان `encryptionSecret` خواندنی است که با آن رمزنگاری شده است. `oneuptimeSecret` و `encryptionSecret` را خودتان در `values.yaml` تعیین کنید تا هیچ ارتقایی آن‌ها را عوض نکند، و نسخه‌ای از آن‌ها را کنار نسخه‌های پشتیبانتان، بیرون از خوشه، نگه دارید:

```yaml title="values.yaml"
oneuptimeSecret: <random string>
encryptionSecret: <random string>
```

## OneUptime را از بیرون زیر نظر بگیرید

OneUptime وقتی ایمیل، پراب‌ها یا پایگاه‌های داده‌اش از کار بیفتند به مدیران اصلی‌اش خبر می‌دهد، اما این خبر را از درون می‌دهد. وقتی خوشه، PostgreSQL، Valkey یا پادهای worker از کار بیفتند، هیچ چیز در درون آن نمی‌تواند به کسی خبر دهد. پس آن را از جای دیگری هم زیر نظر بگیرید: از OneUptime Cloud، از یک OneUptime دوم، یا از هر سرویس پایش دسترس‌پذیری.

یک heartbeat بفرستید: درخواستی که OneUptime تا وقتی سالم است هر دقیقه می‌فرستد، یعنی تا وقتی PostgreSQL، ClickHouse و Valkey پاسخ می‌دهند و یک سرور کارهای پس‌زمینهٔ آن را برمی‌دارد. در OneUptime Cloud یا یک OneUptime دیگر، [یک مانیتور درخواست ورودی بسازید](/docs/monitor/incoming-request-monitor#ساخت-مانیتور-درخواست-ورودی) که وقتی هیچ درخواستی نمی‌رسد آفلاین شود، مانند [هشدار وقتی پینگ‌ها قطع می‌شوند](/docs/monitor/incoming-request-monitor#اگر-۱۰-دقیقه-ضربان-قلبی-نرسید-آفلاین-علامت-بزن-یک-کلید-مرد-مرده). نشانی heartbeat آن را در `values.yaml` بگذارید و سپس تغییر را اعمال کنید:

```yaml title="values.yaml"
selfMonitoring:
  heartbeatUrl: https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
```

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```

هر درخواست یک POST از نسخهٔ OneUptime است و چیز دیگری نیست. بالای **سلامت OneUptime** در Admin Dashboard نشان می‌دهد آخرین درخواست کی فرستاده شد و نشانی چه پاسخی داد.

یک مانیتور HTTP را هم به `https://<host>/status/health` نشانه بگیرید. این نشانی تا وقتی چیزی در **سلامت OneUptime** نیاز به رفع ندارد `200` پاسخ می‌دهد، و تا وقتی چیزی نیاز دارد، یا تا وقتی OneUptime نمی‌تواند بگوید، `503`. به ورود نیازی ندارد، پس بیش از `ok`، `degraded` یا `unknown` نمی‌گوید. `/status/database`، `/status/global-cache` و `/status/analytics-database` تا وقتی PostgreSQL، Valkey و ClickHouse پاسخ می‌دهند `200` پاسخ می‌دهند.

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

## گام‌های بعدی

:::cards
- [راهنمای خودمیزبانی](/docs/installation/self-hosting-guide): از یک خوشهٔ خالی تا سروری که شما را فرا می‌خواند.
- [ارتقا](/docs/installation/upgrading): پیش از هر ارتقا پشتیبان بگیرید.
- [پشتیبان‌گیری](/docs/installation/backups): پشتیبان‌گیری زمان‌بندی‌شدهٔ نسخه سازمانی.
- [Move OneUptime](/docs/installation/move): From Docker Compose or another cluster, with your data and your keys.
:::
