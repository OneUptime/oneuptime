# Kubernetes 和 Helm

使用 Helm chart 在你自己的 Kubernetes 叢集上執行 OneUptime。這個頁面由你的 OneUptime 伺服器自己提供，所以不連網際網路也能開啟，而且說明的是你執行的版本的 chart。chart 接受的每個值都在 chart 自己的文件裡，請見 [Artifact Hub](https://artifacthub.io/packages/helm/oneuptime/oneuptime)。

:::cards
- [安裝 chart](#安裝-chart): 一個值檔案和兩個指令。
- [備份你的資料](#備份你的資料): 把 PostgreSQL 和 ClickHouse 備份到叢集之外的儲存空間。
- [保管你的金鑰](#保管你的金鑰): 沒有它們就讀不了你的備份。
- [從外部監測 OneUptime](#從外部監測-oneuptime): 它停止時，從別處得知。
- [疑難排解](#疑難排解): diagnose.sh、Pod 的記錄、OneUptime 健康狀態，以及要先檢查什麼。
:::

## 安裝 chart

建立一個 `values.yaml`，寫上大家將使用的網域名稱或 IP 位址（不要加上 `http://`），以及要執行的規模：

```yaml title="values.yaml"
host: oneuptime.example.com
# One team: small.
# Production: medium.
scale: small
```

`scale` 決定每個 Pod 和磁碟區的大小。`small` 為每個服務執行一個 Pod，適合單一團隊或試用。`medium` 為每個服務執行兩個 Pod 並啟用自動調整規模，適合正式環境。使用 `scale: auto` 時，chart 會依據你叢集的節點在兩者之間選擇。[規模與容量規劃](/docs/installation/sizing) 說明每種規模會保留多少遙測資料。沒有 `scale` 時，每個服務以很少的 CPU 和記憶體執行一個 Pod，安裝說明會指出這樣會少了什麼。也可以讓腳本讀取你的叢集並為你產生 `values.yaml`：請參閱[或者讓 configure.sh 來產生](#或者讓-configuresh-來產生)。

然後安裝 chart：

```bash
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install my-oneuptime oneuptime/oneuptime -f values.yaml
```

**已生效的標誌：** `kubectl get pods` 顯示每個 Pod 都是 `Running`，而且該位址能開啟 OneUptime。接下來的步驟請見[自架部署指南](/docs/installation/self-hosting-guide)：HTTPS、管理員帳號，以及電子郵件、簡訊和電話。

要在叢集內部檢查，請執行 `helm test my-oneuptime --logs`。它會詢問 OneUptime 自身出了什麼問題，例如連不上的資料庫或失敗的遷移，並把每個問題連同修正方法一起印出來。新伺服器還沒完成的設定步驟，例如電子郵件和 HTTPS，會被列出，但不會讓測試失敗。

### 或者讓 configure.sh 來產生

`configure.sh` 會讀取你的叢集、詢問與 Docker Compose 安裝程式相同的問題，並為 chart 產生附註解的 `values.yaml`：

```bash
curl -fsSLO https://helm-chart.oneuptime.com/configure.sh
bash configure.sh
```

它會詢問大家開啟的位址、存取 OneUptime 的方式（chart 內建的負載平衡器、你的 ingress 控制器、你的 Gateway，或每個節點上的連接埠）、HTTPS 終止的位置（在具備 Let's Encrypt 憑證的 chart 閘道、你的 ingress 控制器、Gateway 或代理，或不啟用）、規模、是否使用你自己的資料庫，以及是否由 GitOps 工具安裝 chart。每個問題都會提供符合所讀取叢集環境的預設回答。

它透過 `kubectl get` 讀取 `kubectl` 目前上下文對應的叢集，不會更改叢集中的任何內容：

- 節點，用來判斷它們運行在哪個雲端，以及 `scale: auto` 會依節點選擇哪種規模；
- `LoadBalancer` Service 在此叢集中能否取得位址：雲端業者的負載平衡器、MetalLB 或 Cilium；
- ingress 類別、Gateway 與 cert-manager 的 ClusterIssuer；
- StorageClass：當沒有預設值時，它會說明並提供現有選項；
- 命名空間的 Pod Security 等級，以及叢集是否為 OpenShift 或 GKE Autopilot；
- 叢集中是否已在執行 KEDA 或 CloudNativePG；
- 該位址的 DNS 解析結果。

它寫入的值分別以一個字詞 `exposure` 與 `tls` 表示大家如何連到 OneUptime 以及 TLS 在何處終止，並為每個設定加上註解。它會以 `helm template` 對照 chart 檢查這些值，然後輸出用來以此設定安裝 OneUptime 的 `helm upgrade --install` 指令。它不會詢問任何密碼，也不會將密碼寫入檔案。你自己的資料庫，以及以 `helm template` 轉譯 chart 的 GitOps 工具，都需要 Secret；針對這些情況，它會產生 `oneuptime-secrets.sh`，包含首次安裝前執行一次的 `kubectl create secret` 指令。

若要在不提問的情況下執行（例如在 CI 中），將 `ONEUPTIME_HOST` 與其他回答設為環境變數即可；`bash configure.sh --help` 會列出所有變數：

```bash
ONEUPTIME_HOST=oneuptime.example.com ONEUPTIME_EXPOSURE=ingress \
  ONEUPTIME_TLS=external ONEUPTIME_SCALE=medium bash configure.sh
```

它需要 `kubectl` 與 `helm`，以及 bash 3.2 或更新版本，也就是 macOS 內建的 `/bin/bash`。若沒有可連線的叢集，它會僅依據你的回答寫入設定值。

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

### 檢查你的安裝

當有東西無法運作時，請在 `kubectl` 能連到叢集的電腦上執行 `diagnose.sh`。它檢查 Helm 安裝的方式，就像 doctor 檢查 Docker Compose 一樣：每個 Pod 以及某個 Pod 無法啟動的原因、卡住的升級、PostgreSQL、ClickHouse 和 Valkey、OneUptime 認為自身出了什麼問題、大家開啟的位址及其憑證，以及 ingress。它只會讀取，最後會列出它發現的問題，最嚴重的排在最前面，每個問題都附上修正方法。每個 OneUptime 都會提供其自身版本的指令碼：

```bash
curl -fsSL http://oneuptime.example.com/install/diagnose -o diagnose.sh
bash diagnose.sh
```

它會自行找出發行及其命名空間；找不到時，請以 `--namespace` 和 `--release` 指定它們。OneUptime 沒有回應時，請從 `https://oneuptime.com/install/diagnose` 下載最新版本的指令碼，它也能檢查較早的版本。有需要修正的問題時，它會以 `1` 結束；無法執行某項檢查時，則以 `2` 結束。

### 不用 bash 檢查

在沒有 bash 的電腦上（包括 Windows），[OneUptime CLI](/docs/cli/index) 只用 `kubectl` 就能檢查發行：

```bash
oneuptime doctor --kubernetes
```

它會像 `diagnose.sh` 一樣自行找出發行及其命名空間，也和它一樣接受 `--namespace`、`--release`、`--context`、`--logs` 和 `--json`。它會檢查最先出問題的地方，使用與 `diagnose.sh` 的發現相同的 ID 和相同的結束代碼：每個 Pod 以及某個 Pod 無法啟動的原因、節點、升級的 migrate Job、磁碟區、自動調整規模、chart 在你的 values 中發現的內容、OneUptime 認為自身出了什麼問題，以及從你的電腦開啟大家使用的位址。`diagnose.sh` 還會從資料庫的 Pod 內部檢查資料庫，並檢查資源使用量和 ingress，以及寫出支援套件。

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

依上面的排程，PostgreSQL 每天 03:00 備份一次。CloudNativePG 不會刪除舊的磁碟區快照，不再需要的請自行刪除。[災難復原](/docs/installation/disaster-recovery) 說明每種方式可能遺失多少資料，以及如何演練還原。

### 告訴 OneUptime 你的備份狀況

除非你的快照告訴 OneUptime，否則它看不到這些快照。請讓你的備份工具在每次備份完成時執行這個指令，失敗的備份則以 `failed` 取代 `succeeded`：

```bash
kubectl exec deploy/my-oneuptime-app -- oneuptime backup-check-in succeeded
```

這個指令會在持有叢集金鑰的 OneUptime app Pod 中執行，並告訴 OneUptime 剛剛有一個備份完成了。請在 `kubectl` 能連到你叢集的任何地方執行它。

這個指令也可以用 `--size-bytes` 說明備份的大小，並用 `--finished-at` 說明它完成的時間，例如 `--finished-at 2026-12-04T03:00:00Z`。沒有 `--finished-at` 時，OneUptime 會採用指令執行的時間。

隨後，Admin Dashboard 的 **伺服器初始設定** 頁面上的備份一項會顯示最近一次備份完成的時間。最近一次失敗時它會說明；7 天內沒有任何備份完成時，它會把你的備份顯示為已過期。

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
                  - /usr/local/bin/oneuptime
                  - backup-check-in
                  - succeeded
                onError: Continue
```

使用其他任何工具時，請在執行備份的指令碼結尾加上這個指令，讓失敗的備份也會回報：

```bash
if <your backup command>; then outcome=succeeded; else outcome=failed; fi
kubectl exec deploy/my-oneuptime-app -- oneuptime backup-check-in "$outcome"
```

如果你的備份無法執行這個指令，請改為在「備份」項目上按一下 **此伺服器已有備份**，OneUptime 會相信你的說法。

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

如果該監測器的專案[要求每個請求都攜帶密鑰](/docs/monitor/incoming-request-monitor#要求每個請求都攜帶密鑰)，或其他服務要求 Bearer 權杖，請一併設定該密鑰。此後每個請求都會以 `Authorization: Bearer` 攜帶它，而且不會傳送到其他位址：

```yaml title="values.yaml"
selfMonitoring:
  heartbeatUrl: https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
  heartbeatSecret: YOUR_SECRET
```

沒有密鑰或密鑰錯誤時，這樣的專案會回應 `401`，**OneUptime 健康狀態** 會指出這一點。

該 URL 中帶有監測器的金鑰，因此 chart 會像存放上面的密鑰一樣，把它存放在 Secret 中，OneUptime 的 Pod 會從那裡讀取這兩者。若要改用你自己的 Secret，請把 URL 放在其中的 `heartbeatUrl` 鍵下；如果有密鑰，就放在 `heartbeatSecret` 鍵下。然後只需填寫該 Secret 的名稱：

```yaml title="values.yaml"
selfMonitoring:
  existingSecret:
    name: oneuptime-heartbeat
```

另外，再把一個 HTTP 監測器指向 `https://<host>/status/health`。只要 **OneUptime 健康狀態** 上沒有需要修正的問題，它就回傳 `200`；有需要修正的問題，或者 OneUptime 無法判斷時，回傳 `503`。它不需要登入，所以只會說 `ok`、`degraded` 或 `unknown`。只要 PostgreSQL、Valkey 和 ClickHouse 有回應，`/status/database`、`/status/global-cache` 和 `/status/analytics-database` 就回傳 `200`。

## 疑難排解

先在 `kubectl` 能連到叢集的電腦上執行 [`diagnose.sh`](#檢查你的安裝)。它會檢查 Pod、資料庫、磁碟區、ingress 以及大家開啟的位址，然後印出 OneUptime 認為自身出了什麼問題，每個問題都附上修正方法以及其指南的連結：

```bash
bash diagnose.sh
```

Admin Dashboard 會在 **OneUptime 健康狀態** 頂部列出相同的發現，[OneUptime 健康狀態](/docs/self-hosted/oneuptime-health) 則會說明每一項，並附上確認和修正它的指令。`helm test my-oneuptime --logs` 會從叢集內部向 OneUptime 詢問這些發現，不需要下載任何東西。

若也要查看 OneUptime 每個 Pod 在過去一小時內記錄的錯誤（每一行都附上其 Pod 和時間），請加上 `--logs`。`--since` 會往前讀取更久，`--component` 只讀取一個元件的 Pod，例如 nginx 的：

```bash
bash diagnose.sh --logs
bash diagnose.sh --logs --since 6h --component nginx
```

它會讀取每個副本和每個容器（包括 init 容器），對於重新啟動過的容器，則讀取重新啟動前那次執行的記錄，其中會說明它停止的原因。每個元件會顯示其最近 10 個錯誤以及錯誤總數。不使用指令碼時，`kubectl` 也能讀取相同的記錄，因為 OneUptime 的每個 Pod 都帶有標籤 `appname=oneuptime`：

```bash
kubectl logs -l appname=oneuptime --all-containers --prefix --timestamps --since=1h --tail=-1 --ignore-errors | grep -iwE 'error|fatal|exception|panic|failed|unhandled'
```

使用標籤時，除非以 `--tail=-1` 另行指定，否則 `kubectl logs` 只會讀取每個記錄的最後 10 行；除非以 `--ignore-errors` 另行指定，否則它會在第一個仍在啟動的 Pod 停下。

### chart 警告的內容

`helm install` 和 `helm upgrade` 結束時會顯示 chart 對你的 values 的警告：被拒絕的傳入電子郵件、不再傳到快取的設定、繞過你 ingress 控制器的第二個入口、無法運作的自動調整規模等等。這些警告在 CI 記錄中會被捲走，Argo CD 和 Flux 也從不顯示它們。chart 也會將它們轉譯到 ConfigMap `<release>-chart-findings` 中，由 app Pod 掛載：**OneUptime 健康狀態** 會列出每個警告及其修正方法，`diagnose.sh` 也會最先印出它們。

```bash
kubectl get configmap my-oneuptime-chart-findings -o yaml
```

在你的 Helm values 中變更每個警告指出的值，然後執行 `helm upgrade`，或在 Argo CD 中同步應用程式：chart 轉譯時不再產生某個警告後，該警告就會消失。當 **OneUptime 健康狀態** 說它無法讀取這些警告時，請再次執行 `helm upgrade` 或同步，讓 chart 重新寫入 ConfigMap。

### Pod 未就緒

```bash
kubectl get pods
kubectl describe pod <pod>
kubectl logs <pod> --previous --tail=200
```

- **Pending：** 沒有任何節點具有 Pod 要求的 CPU 或記憶體，或其磁碟區宣告尚未繫結。`kubectl describe pod` 會說明是哪一種。
- **Running，但未就緒：** 啟動時，app、worker、遙測寫入器和 ingest 的每個 Pod 都會等到 PostgreSQL 有回應，因此 Kubernetes 不會重新啟動它。它的記錄會說明等待的原因，例如資料庫拒絕的密碼。請在你的 Helm values 中修正該行指出的問題，然後執行 `helm upgrade`。沒有 Pod 會等待 ClickHouse 或 Valkey：當其中一個沒有回應時，Pod 的記錄和 **OneUptime Health** 會說明。升級之後，新的 Pod 也會等待該版本的遷移：請參閱 [migrate Job 失敗](#migrate-job-失敗)。
- **CrashLoopBackOff：** 上次重新啟動之前那次執行的記錄會說明它停止的原因，`diagnose.sh` 會指出該容器、它上次執行的結束方式，以及那次執行記錄中的第一行錯誤。`kubectl describe pod` 中的 `OOMKilled` 表示它需要更多記憶體：請在你的 Helm values 中它的區段調高 `resources.limits.memory`，然後執行 `helm upgrade`。
- **ImagePullBackOff：** 叢集無法拉取映像。請確認其節點能連到登錄庫。

app Pod 在等待什麼，可以在其記錄中查看：

```bash
kubectl logs deployment/my-oneuptime-app | grep "Waiting for"
```

### migrate Job 失敗

使用 chart 的預設值 `migrate.hook: false` 時，`helm upgrade` 會立即返回：migrate Job 會在背景套用新版本的資料庫遷移，新的 Pod 會在未就緒的狀態下等待它們完成，而舊的 Pod 繼續提供服務。使用 `migrate.hook: true` 時，`helm upgrade` 會等待該 Job，並在它失敗時失敗。當 Job 失敗（附上其記錄的結尾）或已執行超過 15 分鐘時，`diagnose.sh` 會說明。請閱讀它的記錄：

```bash
kubectl get jobs -l app=my-oneuptime-migrate
kubectl logs -l app=my-oneuptime-migrate --prefix --tail=-1
```

修正記錄中指出的問題，然後依 [再次執行遷移](/docs/installation/upgrading#再次執行遷移) 的說明再次執行遷移。

### 位址無法開啟，或其憑證不受信任

`diagnose.sh` 會從叢集內部和你的電腦存取大家開啟的位址，並說明它發現了什麼。然後查看位於 OneUptime 前面的東西：

```bash
kubectl get ingress,service
kubectl describe certificate -A
```

使用你自己的 ingress 控制器（`ingress.enabled`）時，請確認 Ingress 有位址，且其主機是你的 `host`。使用 cert-manager 時，`kubectl describe certificate` 會說明憑證為何沒有核發或更新。[開啟 HTTPS](/docs/installation/self-hosting-guide#開啟-https) 涵蓋了每種方式。

### 磁碟區已滿

```bash
kubectl get pvc
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- df -h /var/lib/postgresql/data
kubectl exec my-oneuptime-clickhouse-shard0-0 -c clickhouse -- df -h /var/lib/clickhouse
```

在你的 Helm values 中調高磁碟區的大小（`postgresql.primary.persistence.size` 或 `clickhouse.persistence.size`），然後執行 `helm upgrade`：當儲存類別允許時，chart 會就地擴充宣告。OneUptime 健康狀態的 **ClickHouse** 頁面上的自動清除，可防止 ClickHouse 的磁碟被填滿。

### 背景工作沒有執行

`app` Pod 會執行背景工作，除非 `worker.enabled` 將它們移到 `my-oneuptime-worker` Pod。當沒有任何 Pod 接手某個佇列的工作時，呼叫和通知都會等待：

```bash
kubectl get pods -l app=my-oneuptime-worker
kubectl logs deploy/my-oneuptime-worker --tail=200
```

[沒有伺服器處理佇列時](/docs/self-hosted/architecture#沒有伺服器處理佇列時) 說明如何讓它們再次被接手。

### 即時更新無法到達瀏覽器

頁面會透過連到 `/realtime/socket` 的 WebSocket 自行更新，在無法開啟 WebSocket 的地方則透過長輪詢更新。chart 的閘道會轉送這兩者，並讓每個頁面的長輪詢請求都留在同一個 app Pod 上。在你自己的 ingress 控制器之後，請確認：

- Ingress 指向閘道，除非你設定了 `ingress.serviceName`，否則就是如此；
- 控制器會轉送 `Upgrade` 和 `Connection` 標頭：ingress-nginx 和 Traefik 預設會這麼做；
- 控制器讓連線保持開啟超過一分鐘。使用 `ingress.className: nginx` 時，chart 會設定 300 秒的逾時。若是其他控制器，請在 `ingress.annotations` 中將其讀取和傳送逾時設為超過 60 秒，然後執行 `helm upgrade`。

**OneUptime 健康狀態** 的頂部會從你的瀏覽器測試即時更新，並說明是什麼阻止了它們。

## 後續步驟

:::cards
- [自架部署指南](/docs/installation/self-hosting-guide): 從一個空叢集到一台能呼叫你的伺服器。
- [升級](/docs/installation/upgrading): 每次升級前先備份。
- [備份](/docs/installation/backups): 企業版的排程備份。
- [搬移 OneUptime](/docs/installation/move): 從 Docker Compose 或另一個叢集搬移，連同你的資料和金鑰。
:::
