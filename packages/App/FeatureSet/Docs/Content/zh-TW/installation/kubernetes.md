# Kubernetes 和 Helm

使用 Helm chart 在你自己的 Kubernetes 叢集上執行 OneUptime。這個頁面由你的 OneUptime 伺服器自己提供，所以不連網際網路也能開啟，而且說明的是你執行的版本的 chart。chart 接受的每個值都在 chart 自己的文件裡，請見 [Artifact Hub](https://artifacthub.io/packages/helm/oneuptime/oneuptime)。

:::cards
- [安裝 chart](#安裝-chart): 一個值檔案和兩個指令。
- [備份你的資料](#備份你的資料): 把 PostgreSQL 和 ClickHouse 備份到叢集之外的儲存空間。
- [保管你的金鑰](#保管你的金鑰): 沒有它們就讀不了你的備份。
- [從外部監測 OneUptime](#從外部監測-oneuptime): 它停止時，從別處得知。
:::

## 安裝 chart

建立一個 `values.yaml`，寫上大家將使用的網域名稱或 IP 位址，不要加上 `http://`：

```yaml title="values.yaml"
host: oneuptime.example.com
```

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

依上面的排程，PostgreSQL 每天 03:00 備份一次。CloudNativePG 不會刪除舊的磁碟區快照，不再需要的請自行刪除。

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

## 後續步驟

:::cards
- [自架部署指南](/docs/installation/self-hosting-guide): 從一個空叢集到一台能呼叫你的伺服器。
- [升級](/docs/installation/upgrading): 每次升級前先備份。
- [備份](/docs/installation/backups): 企業版的排程備份。
:::
