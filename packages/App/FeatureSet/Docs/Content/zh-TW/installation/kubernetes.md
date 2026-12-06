# Kubernetes 和 Helm

使用 Helm chart 在你自己的 Kubernetes 叢集上執行 OneUptime。這個頁面由你的 OneUptime 伺服器自己提供，所以不連網際網路也能開啟，而且說明的是你執行的版本的 chart。chart 接受的每個值都在 chart 自己的文件裡，請見 [Artifact Hub](https://artifacthub.io/packages/helm/oneuptime/oneuptime)。

:::cards
- [安裝 chart](#安裝-chart): 一個值檔案和兩個指令。
- [備份你的資料](#備份你的資料): 把 PostgreSQL 和 ClickHouse 備份到叢集之外的儲存空間。
- [保管你的金鑰](#保管你的金鑰): 沒有它們就讀不了你的備份。
- [從外部監測 OneUptime](#從外部監測-oneuptime): 它停止時，從別處得知。
- [Troubleshooting](#troubleshooting): diagnose.sh, the pods' logs, OneUptime Health, and what to check first.
:::

## 安裝 chart

建立一個 `values.yaml`，寫上大家將使用的網域名稱或 IP 位址，不要加上 `http://`：

```yaml title="values.yaml"
host: oneuptime.example.com
# One team: small.
# Production: medium.
scale: small
```

`scale` sizes every pod and volume. `small` runs one pod of each service, for one team or a trial. `medium` runs two of each, with autoscaling, for production. With `scale: auto`, the chart chooses between the two from your cluster's nodes. [Sizing](/docs/installation/sizing) says how much telemetry each keeps. Without `scale`, each service runs one pod with little CPU and memory, and the install notes say what that leaves out.

然後安裝 chart：

```bash
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install my-oneuptime oneuptime/oneuptime -f values.yaml
```

**已生效的標誌：** `kubectl get pods` 顯示每個 Pod 都是 `Running`，而且該位址能開啟 OneUptime。接下來的步驟請見[自架部署指南](/docs/installation/self-hosting-guide)：HTTPS、管理員帳號，以及電子郵件、簡訊和電話。

要在叢集內部檢查，請執行 `helm test my-oneuptime --logs`。它會詢問 OneUptime 自身出了什麼問題，例如連不上的資料庫或失敗的遷移，並把每個問題連同修正方法一起印出來。新伺服器還沒完成的設定步驟，例如電子郵件和 HTTPS，會被列出，但不會讓測試失敗。

### 建立管理員帳號

新伺服器上的第一個帳號會成為它的主要管理員，而且只有帶著伺服器設定權杖的註冊連結才能建立它。chart 把權杖保存在 `my-oneuptime-secrets` Secret 中，`helm install` 會印出用來印出該連結的指令：

```bash
echo "http://oneuptime.example.com/accounts/register?setup=$(kubectl get secret my-oneuptime-secrets -o jsonpath='{.data.setup-token}' | base64 -d)"
```

要讓 OneUptime 在啟動時建立帳號，不用瀏覽器，請把它的密碼放進一個 Secret，並在 `values.yaml` 中寫上這個 Secret 的名稱：

```bash
kubectl create secret generic oneuptime-first-admin --from-literal=password='<15 to 100 characters>'
```

```yaml title="values.yaml"
firstAdmin:
  email: you@example.com
  existingSecret:
    name: oneuptime-first-admin
```

伺服器有了帳號之後，兩者都不再使用，你可以刪除那個 Secret。要從第一次啟動起就關閉註冊，讓只有受邀加入專案的人才能建立帳號，請同時設定 `disableSignup: true`。OneUptime 只在伺服器還是新的時候讀取一次：之後由 Admin Dashboard 中 **設定 > 驗證** 下的 **允許註冊** 決定。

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

## 備份你的資料

OneUptime 把資料存放在叢集的持久磁碟區上：PostgreSQL 存放你的專案、監測器、事件、狀態頁面和使用者，ClickHouse 存放你的日誌、追蹤和指標。請用下列任一方式，把兩者都備份到叢集之外的儲存空間：

- **企業版的排程備份。** 在 Admin Dashboard 的 **設定 > 備份** 中設定。請參閱[備份](/docs/installation/backups)。
- **雲端供應商對持久磁碟區的備份**，例如定期為 PostgreSQL 和 ClickHouse 的磁碟建立快照。
- **CloudNativePG 的磁碟區快照備份**，適用於 PostgreSQL 在 CloudNativePG operator 上執行的情況。在 `values.yaml` 中開啟，然後套用變更：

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

依上面的排程，PostgreSQL 每天 03:00 備份一次。CloudNativePG 不會刪除舊的磁碟區快照，不再需要的請自行刪除。 [Disaster Recovery](/docs/installation/disaster-recovery) says how much each way can lose, and how to rehearse a restore.

### 告訴 OneUptime 你的備份狀況

OneUptime cannot see your snapshots unless they tell it. Have your backup tool run this command each time a backup finishes, with `failed` in place of `succeeded` for one that failed:

```bash
kubectl exec deploy/my-oneuptime-app -- node scripts/backup-check-in.js succeeded
```

The command runs in the OneUptime app pod, which holds the cluster key, and tells OneUptime that a backup finished just then. Run it wherever `kubectl` reaches your cluster.

The command can also say how big the backup was, with `--size-bytes`, and when it finished, with `--finished-at`, such as `--finished-at 2026-12-04T03:00:00Z`. Without `--finished-at`, OneUptime takes the time the command runs.

隨後，Admin Dashboard 的 **伺服器設定** 頁面上的備份一項會顯示最近一次備份完成的時間。最近一次失敗時它會說明；7 天內沒有任何備份完成時，它會把你的備份顯示為已過期。

開啟 CloudNativePG 的備份後，chart 會替你告訴 OneUptime：每小時，一個小型 CronJob 會回報最新一次備份的結果。要關閉它，請設定 `postgresOperator.cnpg.backup.reportToOneUptime.enabled: false`。

使用 Velero 時，在你的 Schedule 中加入一個備份後 hook。Velero 會在備份完 OneUptime 的 app Pod 之後，在這個 Pod（它有叢集金鑰）中執行該 hook。它告訴 OneUptime 有一次備份執行了，但不說明備份的每一部分是否都成功：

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

## 保管你的金鑰

OneUptime 加密的內容，只能用加密時所用的 `encryptionSecret` 讀取。請在 `values.yaml` 中自行設定 `oneuptimeSecret` 和 `encryptionSecret`，這樣升級就不會取代它們，並把一份副本和備份一起保存在叢集之外：

```yaml title="values.yaml"
oneuptimeSecret: <random string>
encryptionSecret: <random string>
```

## 從外部監測 OneUptime

OneUptime 會在它的電子郵件、探測器或資料庫故障時通知主要管理員，但它是從內部發出通知的。當叢集、PostgreSQL、Valkey 或 worker Pod 停止時，內部的任何東西都無法通知任何人。所以也要從別處監測它：從 OneUptime Cloud、從另一個 OneUptime，或者從任何可用性監測服務。

傳送心跳：OneUptime 在運作良好時每分鐘傳送的一個請求，也就是在 PostgreSQL、ClickHouse 和 Valkey 都有回應、而且有伺服器在接手它的背景工作的時候。在 OneUptime Cloud 或另一個 OneUptime 上，[建立一個傳入請求監測器](/docs/monitor/incoming-request-monitor#建立傳入請求監測器)，讓它在沒有請求進來時變為離線，做法請見 [ping 停止時發出警示](/docs/monitor/incoming-request-monitor#10-分鐘內沒有心跳就標示為離線失效開關)。把它的心跳 URL 放進 `values.yaml`，然後套用這次變更：

```yaml title="values.yaml"
selfMonitoring:
  heartbeatUrl: https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
```

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```

每個請求都是一個帶著 OneUptime 版本的 POST，除此之外什麼都沒有。Admin Dashboard 中 **OneUptime 健康狀態** 的頂部會顯示最近一次傳送的時間，以及該 URL 的回應。

另外，再把一個 HTTP 監測器指向 `https://<host>/status/health`。只要 **OneUptime 健康狀態** 上沒有需要修正的問題，它就回傳 `200`；有需要修正的問題，或者 OneUptime 無法判斷時，回傳 `503`。它不需要登入，所以只會說 `ok`、`degraded` 或 `unknown`。只要 PostgreSQL、Valkey 和 ClickHouse 有回應，`/status/database`、`/status/global-cache` 和 `/status/analytics-database` 就回傳 `200`。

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

## 後續步驟

:::cards
- [自架部署指南](/docs/installation/self-hosting-guide): 從一個空叢集到一台能呼叫你的伺服器。
- [升級](/docs/installation/upgrading): 每次升級前先備份。
- [備份](/docs/installation/backups): 企業版的排程備份。
- [Move OneUptime](/docs/installation/move): From Docker Compose or another cluster, with your data and your keys.
:::
