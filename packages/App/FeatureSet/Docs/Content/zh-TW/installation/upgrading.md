# 升級

將自行託管的 OneUptime 安裝（使用 Docker Compose，或使用 Kubernetes 和 Helm）升級到較新的版本。請依照下面的步驟操作，並閱讀從您正在執行的版本到目標版本之間每個主要版本的說明。

:::cards
- [如何升級](#如何升級): 適用於 Docker Compose 和 Kubernetes 的步驟。
- [各版本的說明](#查找您的版本的說明): 每個主要版本需要您做什麼，一目了然。
- [Community Edition 與 Enterprise Edition 映像檔](#community-edition-與-enterprise-edition-映像檔): 從 14 起應執行哪個映像檔。
- [從 OneUptime 18 → 19 升級](#從-oneuptime-18-19-升級): 最新的主要版本。
:::

## 如何升級

遵守三條規則，升級就是安全的：

- **一次只升級一個主要版本**（例如 6 → 7 → 8）。不要跳過任何主要版本。
- **次要版本和修補版本可以隨意跳過**（例如 8.1 → 8.4），只要遵循它們的版本資訊即可。
- **每次升級前都要備份**，並[確認您能夠還原它](/docs/installation/disaster-recovery#演練還原)。

```mermaid title="一次一個主要版本"
flowchart TB
    Find["查看您的版本"] --> Backup["備份資料"]
    Backup --> Read["閱讀下一個版本的<br/>說明"]
    Read --> Upgrade["升級到<br/>該版本"]
    Upgrade --> Check["檢查新版本"]
    Check --> Target{"已到達<br/>目標版本？"}
    Target -->|否| Backup
    Target -->|是| Done["完成"]
```

:::steps
### 查看目前的版本

以主管理員身分開啟管理員儀表板頁首中的版本標籤：**此安裝** 會顯示您正在執行的版本。執行個體也會在 `/version` 上回報它：

```bash
curl http://localhost/version
```

將 `http://localhost` 替換為您的執行個體位址。回應是 JSON，例如 `{"version":"14.0.22","commit":"..."}`。

### 備份資料

備份 PostgreSQL；如果您需要 ClickHouse 中的遙測資料，也請備份 ClickHouse。使用 Docker Compose 時，請參閱 [備份與還原](/docs/installation/docker-compose#備份與還原)。在 Kubernetes 上，請使用您的磁碟區快照或 chart 的 CloudNativePG 備份。

### 閱讀下一個主要版本的說明

說明在 [下表](#查找您的版本的說明) 中。升級前請先完成說明中要求的事項：有些步驟（例如重新命名 Helm 值）必須先做。

次要版本也可能包含不相容的變更：[版本之間的不相容變更](#版本之間的不相容變更) 說明了 OneUptime 在哪裡列出您正在執行的版本與您要升級到的版本之間的不相容變更。

### 執行升級

:::tabs
@tab Docker Compose
```bash
git checkout release
npm run update
```
`npm run update` 會把新設定加入您的 `config.env`，而不變更您已有的設定，每個新設定都位於 `config.example.env` 中說明它的註解之下，並印出它們的名稱。它會拉取新的映像檔並啟動新版本。在新版本就緒之前，正在執行的版本會繼續提供服務。在確認目前執行的版本之後，它也會更新此資料夾中的檔案：當更新會跳過某個主要版本時，它會在變更任何內容之前停止，並依序印出每個主要版本的指令。拉取失敗時，它會在 Docker 的錯誤下方說明這一點：原本執行的版本仍在執行，而此資料夾中的檔案和 `config.env` 已經是新版本的了。等 Docker 能夠拉取映像檔後，再次執行 `npm run update`。在 18.1.0 之前的版本中，`npm run update` 不會檢查是否跳過了主要版本（在 14.0.89 之前，它還會執行 `git pull` 並啟動最新版本，而不合併 `config.env`），因此請先執行 `git pull`，以使用新版本的檢查，並且一次只升級一個主要版本。
@tab Kubernetes
```bash
helm repo update
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```
請使用您自己的發行名稱和 values 檔案。chart 會在新的 Pod 處理流量之前，在一個獨立的 Job 中執行資料庫遷移。`helm upgrade` 會拒絕跳過主要版本的升級，遷移 Job 也會拒絕：請用 `--version` 依序升級到每個主要版本的最新 chart。如果仍要跳過，請先準備一份您已確認能夠還原的備份，並只為那一次升級設定 `migrate.allowMajorSkip: true`。
:::

### 檢查新版本

使用 Docker Compose 時，`npm run update` 會以 **OneUptime is up!** 結束。在 Kubernetes 上，請等待每個 Pod 都處於 `Running` 並且就緒：

```bash
kubectl get pods -n <namespace>
```

然後像第一步那樣再次檢查您的版本。如果還沒有到達目標版本，請回到 [備份資料](#備份資料)，繼續下一個主要版本。

如果之後又執行了較舊的版本（回復，或 `config.env` 中留下了舊的 `APP_TAG`），**管理員儀表板 → OneUptime 健康狀態** 會顯示資料庫已被較新的版本遷移：較舊版本不認得多少個遷移，以及在較新版本有記錄時，哪個版本從何時起執行過。如果版本說明表示該回復是安全的，就不需要做任何事。否則，請再次執行較新的版本，或還原您在升級前做的備份。
:::

### 再次執行遷移

新版本會透過遷移將您的資料庫更新到最新狀態。當其中一個遷移失敗，或遷移沒有完成時，**管理員儀表板 → OneUptime 健康狀態** 會說明這一點，並附上錯誤。請修正錯誤所指出的問題，然後再次執行遷移：

:::tabs
@tab Docker Compose
`npm start` 會在新版本啟動之前執行遷移。如果有遷移失敗，它會顯示錯誤並停止，先前執行的版本會繼續提供服務：請修正錯誤指出的問題，然後再次執行 `npm start`。如果先前沒有任何版本在回應，應用程式會在啟動時執行遷移。請閱讀它的記錄，然後重新啟動 OneUptime：
```bash
npm run logs -- app
npm stop
npm start
```
@tab Kubernetes
chart 的一個 Job 會執行遷移，每次 `helm upgrade` 執行一次，因此重新啟動 Pod 不會再次執行它們。請閱讀該 Job 的記錄、刪除該 Job，再以該發行目前執行的 values 和 chart 版本再次升級它：
```bash
kubectl logs -n <namespace> -l app=<release>-migrate --prefix --tail=-1
kubectl delete job -n <namespace> -l app=<release>-migrate
helm upgrade <release> oneuptime/oneuptime -n <namespace> --version <chart version> --reset-then-reuse-values
```
`helm list -n <namespace>` 會顯示該發行及其 chart，例如版本 `18.4.0` 的 `oneuptime-18.4.0`。在 Argo CD 下，請刪除該 Job 並同步。若設定了 `migrate.enabled: false`，Pod 會在啟動時執行遷移：請改為重新啟動它們。
:::

### 用一個指令升級

在 Docker Compose 上，`npm run upgrade` 會一步一步執行整個升級，並在第一個失敗的步驟停止，說明它保留原樣的內容：

1. **它在變更任何內容之前先檢查**：正在執行的版本和要升級到的版本、是否跳過了主要版本、磁碟上是否有空間容納新映像檔、兩個版本之間的不相容變更（在終端機上，它會詢問是否繼續），以及 `npm run doctor`。`npm run doctor` 指出需要修正的每個問題都會讓升級停止，並指出是哪一個。若要在有這些發現的情況下仍然升級，請執行 `ONEUPTIME_UPGRADE_ACCEPT_FINDINGS=true npm run upgrade`。它也會說明新版本要套用多少個資料庫遷移。
2. **它備份 PostgreSQL**：設定了 Enterprise Edition 的備份時，由正在執行的應用程式建立備份，如 [升級前建立的備份](#升級前建立的備份) 所述；否則會執行 `npm run backup`。`ONEUPTIME_SKIP_BACKUP=true` 會略過備份。
3. **它把這個資料夾移到新版本**，與 `npm run update` 的做法相同，並拉取新映像檔，或從 `ONEUPTIME_UPDATE_BUNDLE` 指定的發行套件載入它們。
4. **它套用新版本的遷移**，在它們自己的容器中執行，同時正在執行的版本仍持續提供服務，包括狀態頁面。
5. **它會在正在執行的版本旁邊啟動新版本。** 新版本就緒後會接手服務，舊版本隨後停止，接著 `npm start` 會檢查啟動了哪些服務。其間 Docker 替換 ingress 時，OneUptime 約有兩秒鐘不回應。如果新版本未能就緒，舊版本會繼續提供服務，升級會停止並說明原因。
6. **它再次執行 `npm run doctor`**，說明升級後出現了哪些問題、哪些問題已消失，以及當新版本帶來需要修正的問題時，如何回到原來的版本（`npm run rollback`）。

```bash
npm run upgrade
```

`npm run update`，以及先執行 `docker compose pull` 再執行 `npm start`，仍然可以使用，並以同樣的方式啟動新版本。第二個應用程式需要 512 MB 可用記憶體，持續約一分鐘。如果可用記憶體不足，`npm start` 會說明這一點，舊版本會先停止，在新版本就緒之前 OneUptime 不會回應。

### 升級報告

無論以哪種方式執行，每次升級都會在新版本啟動 15 分鐘後，於 **管理員儀表板 → OneUptime 健康狀態 → 健康狀態記錄** 中留下一份報告。報告會列出升級前後的版本以及花了多久：從升級前建立的備份或其遷移開始，到新版本啟動為止。它會列出新版本套用的資料庫遷移，以及升級後 OneUptime 健康狀態出現或消失的發現。主要管理員也會以電子郵件收到這份報告。回到較舊的版本同樣會留下一份報告。

### 查找您的版本的說明

| 升級 | 您需要做什麼 |
| --- | --- |
| [18 → 19](#從-oneuptime-18-19-升級) | 在檢查合成監測器的自有探測器旁啟動一個 browser runner，確認您的 connection pooler 會保留 prepared statement，變更 Kubernetes 備份用來回報的指令，並依新名稱放行您的探測器。讓探測器的使用者能讀取您給它的檔案。將每日擷取預算與「遙測使用量」進行比較。 |
| [17 → 18](#從-oneuptime-17-18-升級) | 讓為您網路內的應用程式執行合成監測器的探測器能夠存取私有位址。修改表示地址未經驗證的 OpenID Connect 提供者。為寫入運行手冊、程式碼儲存庫、Runner 或專案機密的 API 金鑰、Terraform 設定和工作流程授予這些寫入現在所需的權限。 |
| [16 → 17](#從-oneuptime-16-17-升級) | 在 API 指令碼中，用移動請求來移動一列，而不是寫入它的 `order`；要在清單中間新增一列，先建立它，再移動它。Terraform 和 OpenTofu 無需任何變更。 |
| [15 → 16](#從-oneuptime-15-16-升級) | 將 Terraform 提供者與伺服器一起升級，並從 API 讀取中移除 16 不再提供的 SCIM Bearer 權杖、Webhook 地址和 SNMP 憑證。更新您的 Runner。盡快替換每台 15 的伺服器，並且只在一天之內回復版本。 |
| [14 → 15](#從-oneuptime-14-15-升級) | 如果您在管理員儀表板上查看主 API 金鑰，請先複製它。將 Terraform 提供者與伺服器一起升級，並從 API 讀取中移除 15 不再提供的憑證。位於代理伺服器之後時，讓代理伺服器能夠連線到您的身分提供者、行事曆、MCP 伺服器和備份儲存空間。檢查接收純文字的傳入請求監測器。盡快替換每台 14 的伺服器。 |
| [13 → 14](#從-oneuptime-13-14-升級) | 選擇一個版本。設定了 `IS_ENTERPRISE_EDITION=true` 的 Docker Compose 安裝改用 `APP_TAG=enterprise-release`。在 Enterprise Edition 上啟用授權。重新儲存 IPv6 的 Ping、Port 和 SSL 監測器。AI 程式碼修正改由全域 Runner 執行：保持它開啟，在 Helm 上把 `runner.keda` 移到 `globalRunner.keda`。 |
| [12 → 13](#從-oneuptime-12-13-升級) | 通常不需要做什麼：Redis 換成 Valkey，舊的設定名稱仍然有效。手動執行 Docker Compose？請加上 `--remove-orphans`。使用自己的快取？請閱讀 [如果您執行自己的快取](#如果您執行自己的快取)。 |
| [11 → 12](#從-oneuptime-11-12-升級) | 將 Runbook Agent 重新部署為 Runner。使用 Docker Compose 時設定 `ONEUPTIME_RUNNER_KEY`。使用 Helm 時將 `aiAgent:` 重新命名為 `runner:`。重新授予 API 金鑰曾直接擁有的 Runner 權限。 |
| [10 → 11](#從-oneuptime-10-11-升級) | SCIM 和團隊合規設定需要 Enterprise Edition。若要保留遙測歷史，請在升級前重新命名舊的 ClickHouse 資料表。 |
| [9 → 10](#從-oneuptime-9-10-升級) | 無。 |
| [8 → 9](#從-oneuptime-8-9-升級) | 使用 Helm 時，從您的 values 中移除 `oneuptimeIngress` 覆寫。 |
| [7 → 8](#從-oneuptime-7-8-升級) | 使用 Helm 時，改用 Postgres、Redis 和 ClickHouse 的新 values 結構。請先備份。 |

### 版本之間的不相容變更

不只是主要版本，次要版本也可能包含不相容的變更。每個版本的版本資訊都會在「Breaking changes」下列出它們，每個標題都會說明該怎麼做。升級之前，請閱讀您正在執行的版本與您要升級到的版本之間的不相容變更。OneUptime 會列出它們，最新的版本在前：

| 位置 | 時機 | 讀取來源 |
| --- | --- | --- |
| `npm run update` | 在它備份任何內容、拉取映像檔或移動此資料夾的檔案之前。在終端機上，它會詢問是否繼續，輸入 `n` 即可停止，且不會變更任何內容。終端機前沒有人時，它會繼續。 | 它要更新到的版本所附的清單 |
| 管理員儀表板中的版本標籤和 OneUptime 健康狀態 | 有較新的版本發布期間 | GitHub 上每個版本的版本資訊，由每日的 [更新檢查](/docs/self-hosted/update-checks) 讀取 |

`npm run update` 不需要能連到 GitHub。使用 Helm 升級，或從不會印出此清單的版本更新時，請在 [GitHub](https://github.com/OneUptime/oneuptime/releases) 上閱讀其間每個版本的版本資訊。

### 預設值已變更的設定

您的 `config.env` 最初是 `config.example.env` 的副本，因此保存的是您所安裝版本的預設值。當之後的版本刻意變更某個預設值時，`npm run update` 會保留您設定的值，並對仍為舊預設值的設定執行此表所述的動作：設定新的預設值；或者在新的預設值會改變 OneUptime 的行為時，說明這一點並保留該設定。無論哪種情況，它都會印出該設定、其新舊值以及原因。在它變更的設定上方，它會寫入一則說明此事的註解，而且每個設定只會變更一次。它絕不會變更任何版本都未曾提供過的值。`npm run doctor` 會列出每個仍為舊預設值的設定。

| 設定 | 舊預設值 | 新預設值 | 原因 | `npm run update` 的動作 |
| --- | --- | --- | --- | --- |
| `TELEMETRY_WAIT_FOR_ASYNC_INSERT` | `false`，至 18.0.0 為止 | `true` | ClickHouse 在儲存遙測資料、稽核日誌項目和指標之後才會確認它們，因此它拒絕的寫入會重試，而不會遺失。 | 設定新的預設值 |
| `LOG_LEVEL` | `ERROR`，至 18.4.0 為止 | `INFO` | OneUptime 的警告也會寫入其記錄，例如它無法儲存的遙測資料。 | 設定新的預設值 |
| `VAPID_SUBJECT` | `mailto:support@oneuptime.com`，至 18.4.0 為止 | 空白 | 留空時，傳遞瀏覽器通知的推播服務會取得您伺服器自己的位址（`https://` 加上 `HOST`），用來聯絡您。 | 設定新的預設值 |
| `DATABASE_BACKUP_PASSWORD`、`DATABASE_RESTORE_PASSWORD` | `${DATABASE_PASSWORD}`，至 18.0.0 為止 | 空白 | 留空時，`backup.sh` 和 `restore.sh` 會使用 `DATABASE_PASSWORD`。 | 設定新的預設值 |
| `SESSION_REPLAY_ENABLED_BY_DEFAULT` | `true`，至 18.0.0 為止 | `false` | 在您開啟之前，每個專案的工作階段重播都是關閉的，因此錄製內容無法搶先填滿 ClickHouse 的磁碟。 | 說明這一點，並保留該設定 |
| `DATABASE_BACKUP_DIRECTORY`、`DATABASE_RESTORE_DIRECTORY` | `/Backups`，至 18.0.0 為止 | `./Backups` | `./Backups` 是 `config.env` 旁邊的 `Backups` 資料夾；除非伺服器的根目錄下存在 `/Backups` 資料夾，否則 `/Backups` 指的也是它。 | 說明這一點，並保留這些設定 |
| `DATABASE_RESTORE_FILENAME` | `db-31.backup`，至 18.4.0 為止 | 空白 | 留空時，`npm run restore` 會還原最新的備份，並在詢問之前顯示該備份的建立時間。 | 設定新的預設值 |
| `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY`、`GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES` | `4` 和 `1610612736`，至 18.4.0 為止 | 空白 | `probe-1` 會依其記憶體限制調整合成檢查；當兩者都留空時，`npm start` 會在記憶體少於 16 GB 的伺服器上為它設定此限制。 | 說明這一點，並保留這些設定 |
| `GLOBAL_PROBE_2_SYNTHETIC_MONITOR_MAX_CONCURRENCY` | `4`，至 18.4.0 為止 | 空白 | `probe-2` 會依您為它設定的記憶體限制調整合成檢查；沒有限制時則與以前一樣執行。 | 設定新的預設值 |
| `DATABASE_SSL_REJECT_UNAUTHORIZED` | `false`，至 18.4.0 為止 | `true` | 透過 TLS 連線時，OneUptime 只接受由 `DATABASE_SSL_CA` 中的 CA 或公開 CA 為 `DATABASE_HOST` 簽發的憑證。 | 設定新的預設值；但若 `config.env` 開啟了連往 PostgreSQL 的 TLS，則說明這一點，並保留該設定 |
| `VALKEY_HOST`，或其舊名稱 `REDIS_HOST` | `valkey`，至 18.7.6 為止，或 `redis`，至 12.0.34 為止 | 空 | 留空時，快取和 pub/sub 會在單一節點的處理程序內執行，不需要 Valkey 容器；若要以多個複本達成高可用性，請設定 `COMPOSE_PROFILES=ha` 和 `VALKEY_HOST=valkey`。 | 設定新的預設值；但若 `config.env` 執行會啟動 Valkey 的高可用性或擴充 Compose 設定檔，或指明了另一台伺服器上共用它的層（`ONEUPTIME_TIERS_ON_OTHER_HOSTS`），則說明這一點，並保留該設定。當 19.0.0 之前的版本正在執行時，在該次更新中說明這一點，並保留該設定，因為該版本排入佇列的工作就在那個 Valkey 中 |

獨立快速開始沒有 `npm run update`：[它的更新](/docs/installation/docker-compose#更新快速開始)會重新下載它的檔案，對於其 `.env` 中沒有寫出的每個設定，都會帶來新的預設值，而且事先不做任何提示。因此，如果某個快速開始的 `.env` 讓它透過 TLS 連線到您自己的 PostgreSQL，那麼一旦它執行 18.4.0 之後的版本，OneUptime 就會檢查資料庫的憑證，憑證未通過檢查時就不會連線。更新之前，請把簽發該憑證的 CA 寫入 `.env` 中的 `DATABASE_SSL_CA`（由公開 CA 簽發的除外），或在那裡設定 `DATABASE_SSL_REJECT_UNAUTHORIZED=false`，像以前一樣不檢查憑證就連線。

若要保留舊的預設值，請在 `config.env` 的 `ONEUPTIME_KEEP_OLD_DEFAULTS` 中寫出其設定名稱，多個名稱之間以逗號分隔，例如 `ONEUPTIME_KEEP_OLD_DEFAULTS=SESSION_REPLAY_ENABLED_BY_DEFAULT,LOG_LEVEL`；或將它設為 `true` 以保留全部。之後 `npm run update` 就會保留這些設定，`npm run doctor` 也不再列出它們。若只想在單次更新中保留全部，請執行 `ONEUPTIME_KEEP_OLD_DEFAULTS=true npm run update`。

只要 OneUptime 在 `TELEMETRY_WAIT_FOR_ASYNC_INSERT` 設為 `false` 的情況下執行，無論是否為刻意保留，OneUptime 健康狀態都會發出警告。在 Kubernetes 上，chart 的預設值會套用到您的 values 檔案未設定的項目，但在 18.1.0 之前從 chart 複製的 values 檔案含有 `telemetryWaitForAsyncInsert: false`：請將它設為 `true` 或移除它，然後執行 `helm upgrade`。

### 資料存放區版本

除非您將 OneUptime 指向您自己的 PostgreSQL、ClickHouse 和 Valkey，否則它會執行自己的這三者。當某個版本將其中之一移到另一個版本時，該版本的版本資訊開頭會說明這一點，並列出舊版本和新版本。映像檔是 `postgres`（使用 CloudNativePG 時為 `ghcr.io/cloudnative-pg/postgresql`）、`clickhouse/clickhouse-server`，以及在 13.0.0 中取代 `redis` 的 `valkey/valkey`。以下版本移動過其中之一：

| 版本 | 資料存放區 | 安裝方式 | 從 | 到 |
| --- | --- | --- | --- | --- |
| 19.1.0 | ClickHouse | Docker Compose 和 Helm | `26.7.38.18` | `26.8.80.15` |
| 18.1.0 | PostgreSQL | Helm | `latest` | `15` |
| 18.1.0 | PostgreSQL | Helm 搭配 CloudNativePG | `latest` | `17` |
| 17.1.0 | ClickHouse | Docker Compose 和 Helm | `26.7` | `26.7.38.18` |
| 13.0.0 | Valkey | Docker Compose | `redis:7.0.12` | `valkey/valkey:9.1-alpine` |
| 13.0.0 | Valkey | Helm | `redis:alpine` | `valkey/valkey:9.1-alpine` |
| 11.6.1 | ClickHouse | Docker Compose | `25.7` | `26.7` |
| 11.6.1 | ClickHouse | Helm | `latest` | `26.7` |
| 11.0.2 | Redis | Helm | `redis:latest` | `redis:alpine` |
| 8.0.5438 | ClickHouse | Docker Compose | `23.7` | `25.7` |
| 8.0.5124 | PostgreSQL、ClickHouse 和 Redis | Helm | Bitnami 的 chart | `latest` |
| 7.0.738 | PostgreSQL | Docker Compose | `latest` | `15` |
| 7.0.452 | ClickHouse | Docker Compose | `23.2` | `23.7` |
| 7.0.452 | Redis | Docker Compose | `redis:7.0.3` | `redis:7.0.12` |

在 Helm 上，Altinity operator 的 ClickHouse 會跟著 chart 自己的 ClickHouse 移動：從引入它的 10.5.36 到 11.6.1 為止，它執行的是 `latest`。CloudNativePG 也是在 10.5.36 引入的，版本為 `latest`。

版本移動對升級以及回到舊版本的意義：

- PostgreSQL 無法在另一個主要版本（無論較舊或較新）建立的資料上啟動。移動其主要版本需要傾印和還原，而沒有任何版本會替您做這件事，因此跨越這類移動回到舊版本時，需要使用移動之前的備份。Docker Compose 從 7.0.738 起一直執行 15。
- ClickHouse 能讀取較舊的 ClickHouse 寫入的內容，但較舊的 ClickHouse 不一定能讀取較新的 ClickHouse 寫入的內容。跨越移到較新版本的移動回到舊版本（例如從 11.6.1 回到它之前的版本）時，可能需要使用升級前的 ClickHouse 備份。從 `26.7.38.18` 回到 `26.7` 則仍在同一個版本之內；從 `26.8.80.15` 回到 `26.7.38.18` 也可行：較舊的版本能讀取較新的版本寫入的所有內容。
- Valkey 保存的是快取值，在 19.0.0 之前的版本中還有工作佇列，而不是記錄，並且會在其引擎變更時以空白狀態啟動，如 [從 OneUptime 12 → 13 升級](#從-oneuptime-12-13-升級) 所述。回到較舊的引擎只會失去它保存的工作，除此之外沒有任何損失。

`npm run rollback` 和 `helm rollback` 會連同其他部分一起把資料存放區的映像檔帶回舊版本，因此跨越表中的某一列回到舊版本時，會在較新映像檔留下的資料上啟動較舊的映像檔。

#### 18.1.0 之前 Helm 上的 PostgreSQL

在 18.1.0 之前，chart 執行的是 `postgres:latest`（使用 CloudNativePG 時為 `ghcr.io/cloudnative-pg/postgresql:latest`），因此安裝的資料採用的是安裝開始時最新的 PostgreSQL 的格式：從 8.0.5124 或更新版本開始的安裝為 17 或更新版本。18.1.0 指定 15（使用 CloudNativePG 時為 17），而 PostgreSQL 無法在較新的主要版本建立的資料上啟動。將執行 `latest` 的安裝升級到 18.1.0 或更新版本之前，請先讀取其資料的主要版本：

```bash
kubectl exec -n <namespace> my-oneuptime-postgresql-0 -c postgresql -- cat /var/lib/postgresql/data/data/PG_VERSION
```

如果不是 `15`，請在您的 values 檔案中保留該版本，例如：

```yaml
postgresql:
  image:
    tag: "17"
```

如果您已先升級，PostgreSQL Pod 會在 PostgreSQL 啟動前停在 `Init:Error`，而 `kubectl logs -n <namespace> my-oneuptime-postgresql-0 -c check-data-version` 會指出要設定的標籤：請設定它，然後再次執行 `helm upgrade`。資料不會有任何變更。

使用 CloudNativePG 時，在叢集主要執行個體上的 `psql` 中執行 `SHOW server_version;` 即可得知版本，並以 `postgresOperator.cnpg.imageName` 保留它，例如 `ghcr.io/cloudnative-pg/postgresql:18`：`helm upgrade` 會拒絕較舊的版本，指出應保留的映像檔，且不做任何變更。

#### 您自己的資料存放區

外部的 PostgreSQL、ClickHouse 或 Valkey，也就是 OneUptime 連線使用、而非它自己的資料存放區（在 Helm 上為 `externalPostgres`、`externalClickhouse` 和 `externalValkey`），不會隨 OneUptime 一起移動版本。請執行表中最新幾列所指定的版本：PostgreSQL 15 或更新版本、ClickHouse `26.8.80.15` 或更新的 26.8，以及 Valkey 9.1，或者如 [如果您執行自己的快取](#如果您執行自己的快取) 所述的 Redis 或受控快取。當升級移動了內建的資料存放區時，請在升級之前先移動您自己的。

#### 支援的版本

OneUptime 健康狀態會將每個資料存放區回報的執行版本，與 OneUptime 可在其上執行的版本相比較，OneUptime 自己的資料存放區和您自己的都一樣：

| 資料存放區 | OneUptime 可執行的最舊版本 | 經過測試的最新版本 | 新安裝執行的版本 |
| --- | --- | --- | --- |
| PostgreSQL | 15 | 17 | 17 |
| ClickHouse | 26.7 | 26.8 | 26.8 |
| Valkey | 7.2 | 9.1 | 9.1 |

- 比最舊版本還舊的版本是需要修正的問題：OneUptime 健康狀態會指出它，以及 OneUptime 可執行的最舊版本。
- 從某個版本生命週期結束（其專案停止修正它的那一天）的六個月前起，OneUptime 健康狀態就會發出警告，附上那一天以及應改用的版本，並在那一天之後繼續警告。依據 [PostgreSQL 的版本政策](https://www.postgresql.org/support/versioning/)，PostgreSQL 15 的生命週期於 2027 年 11 月 11 日結束，16 於 2028 年 11 月 9 日結束，17 於 2029 年 11 月 8 日結束。ClickHouse 已於 2026 年 10 月 24 日停止修正 26.7：[它的安全性政策](https://github.com/ClickHouse/ClickHouse/blob/master/SECURITY.md)列出了它仍在修正的版本。
- 比經過測試的最新版本還新的版本值得留意，但不需要修正：就目前所知，OneUptime 能在其上運作。

取代 Valkey 的 Redis 或受控快取不會回報 Valkey 版本，OneUptime 健康狀態也不會對它做任何說明。

若要將 PostgreSQL 移到較新的主要版本（這需要傾印和還原）：

- 在 Docker Compose 上，`npm run upgrade-postgres` 會將 OneUptime 自己的 PostgreSQL 從 15 移到 17，並保留舊資料，如 [將 PostgreSQL 移到較新的主要版本](/docs/installation/docker-compose#將-postgresql-移到較新的主要版本) 所述。新安裝從一開始就執行 17：`npm start` 會在 PostgreSQL 首次啟動之前，於 `config.env` 中設定 `POSTGRES_VERSION=17`。
- 在 Kubernetes 上，對於已有資料的安裝，chart 自己的 PostgreSQL 會保持在 15，因為 PostgreSQL 17 無法在該資料上啟動。以 `postgresOperator.cnpg.migrateFrom: standalone` 將它移到執行 17 的 CloudNativePG 時，會透過傾印和還原來複製資料，因此也能跨越主要版本，如 [chart 的指南](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/MigratePostgresStandaloneToOperator.md) 所述。新安裝可以在首次啟動之前設定 `postgresql.image.tag: "17"`。
- 您自己的 PostgreSQL 請依其提供者的說明移動。請先備份。

若要將您自己的 ClickHouse 從 26.7 移到 26.8，請先備份，然後在 26.7 留下的資料上啟動 26.8，複本逐一移動。這不需要傾印和還原；如果必須回到舊版本，26.7 可以在這些資料上再次啟動。

### 發行通道

OneUptime 經常發布新版本，而次要版本也可能包含不相容的變更。請選擇您的安裝要跟隨的通道：

| 通道 | 執行的內容 | Docker Compose | Kubernetes |
| --- | --- | --- | --- |
| `release` | 每個版本，一發布就執行。這是預設值。 | `APP_TAG=release`，或 `enterprise-release` | 最新的 chart |
| `stable` | 已發布一週且沒有修正版本的最新版本。更新較少，每次更新都經過驗證。 | `APP_TAG=stable`，或 `enterprise-stable` | 最新穩定版本的 chart，並設定 `updateCheck.channel: stable` |

穩定通道每天一次移到已發布 7 天、且其主要和次要版本沒有任何修正版本的最新版本。它絕不會跳過主要版本，而且只有在本頁上該主要版本的說明指出您需要為它做什麼之後，才會移到新的主要版本。接著，該版本在 [GitHub](https://github.com/OneUptime/oneuptime/releases) 上的版本資訊會以「Stable channel」開頭，`stable` 分支以及映像檔的 `stable` 和 `enterprise-stable` 標籤都會指向它。`release` 仍是最新的版本，而固定的版本（例如 `APP_TAG=18.3.0`）則會保持不變。

- 在 Docker Compose 上，請在 `config.env` 中設定 `APP_TAG=stable`，然後執行 `npm run update`。它會把此資料夾移到 `stable` 分支，並從此跟隨該分支，就像 `APP_TAG=release` 時跟隨 `release` 一樣。當正在執行的版本比最新的穩定版本還新時，它會在變更任何內容之前停止：請將 `APP_TAG` 設為正在執行的版本，直到穩定通道超過它為止。
- 在 Kubernetes 上，請以 `helm upgrade my-oneuptime oneuptime/oneuptime --version <stable release> -f values.yaml` 升級到最新穩定版本的 chart（其版本號碼與該版本相同），並在您的 values 檔案中設定 `updateCheck.channel: stable`。

在穩定通道上，[更新檢查](/docs/self-hosted/update-checks) 只會提供穩定版本，版本標籤和頁尾的標記也會說明此安裝跟隨穩定通道。

### 復原

回到升級前執行的版本，會把 OneUptime 的程式碼帶回舊版本，而不會帶回其資料。沒有任何資料庫遷移會反向執行：較舊的版本會在較新版本留下的資料庫上執行，其中包含較新的結構描述，以及升級後寫入的所有內容。結構描述遷移的寫法，讓前一個主要版本的各個版本能在它們建立的結構描述上繼續運作，而 `npm run rollback` 在變更任何內容之前，會先讀取自它要回到的版本以來的遷移。如果較舊的版本無法在較新的資料庫上執行，請改為還原您在升級前做的備份：該備份之後寫入的內容會遺失。有些主要版本的說明會指出跨越它們回到舊版本還需要什麼，如 [跨主要版本復原](#跨主要版本復原) 所列。回到舊版本也會把 PostgreSQL、ClickHouse 和 Valkey 帶回較舊版本的映像檔：[資料存放區版本](#資料存放區版本) 說明了其中哪些移動可以在相同的資料上回到舊版本。19.0.0 之前的版本不會繼續所有進行中的工作：[回到 19.0.0 之前的版本](#回到-1900-之前的版本) 說明了哪些會被留下。

| 安裝方式 | 要執行的內容 | 保留的內容 | 何時改為還原 |
| --- | --- | --- | --- |
| Docker Compose | `npm run rollback` | 資料庫，包含較新的結構描述以及升級後寫入的內容。含有您的值的 `config.env`，以及 ClickHouse 中的遙測資料。 | 當 `npm run rollback` 停止並指出較舊版本建立的備份，或某個主要版本的說明如此表示時：`ONEUPTIME_ROLLBACK_RESTORE=<backup> npm run rollback` |
| Kubernetes 搭配 Helm | `helm rollback my-oneuptime` | 資料庫（保持較新版本的遷移 Job 留下的狀態），以及每個永久性磁碟區。 | 當某個主要版本的說明如此表示時：還原您在升級前建立的磁碟區快照或 PostgreSQL 備份。 |
| Kubernetes 搭配 Helm 和 CloudNativePG | `helm rollback my-oneuptime` | CloudNativePG 叢集及其資料：chart 絕不會刪除其 `Cluster`。 | 當某個主要版本的說明如此表示時：CloudNativePG 會將磁碟區快照還原為從該快照啟動的新叢集（`bootstrap.recovery`）。 |

還不認識以下內容的版本會以不同的方式處理它們。請在回到舊版本之前先處理好：

- **只針對一個待命排班的覆寫**，在 19.1.0 之前的版本中會適用於所有策略和所有待命排班：代班的人會收到不在崗者的全部呼叫，而被略過且無人代班的人在覆寫結束前完全不會被呼叫。請在每個待命排班的 **覆寫** 中刪除尚未結束的覆寫，仍然需要的請改為新增到策略上。
- **等待摘要的簡訊和電話** ：在透過 **待命 → 設定 → 簡訊和電話上限** 限制它們的專案中，19.1.0 之前的版本不會傳送它們，因為那樣的版本不認識摘要。請在回到舊版本前半小時關閉該限制，這樣就不會有內容仍在等待。
- **驗證器應用程式的代碼** ：19.1.0 執行一天之後，19.1.0 之前的版本就不再接受它們，因為從那時起，它們的密鑰會加密儲存。請在一天之內回到舊版本。過了一天，使用這類代碼登入的人要改用備用代碼或安全金鑰，或者由主管理員關閉其雙重驗證，直到您再次升級。

#### 在 Docker Compose 上復原

```bash
npm run rollback
```

`npm run rollback` 會回到在目前版本之前執行的版本，這由 `npm start` 和 `npm run update` 記錄。如果某次更新的版本未能啟動，它會回到在此之前一直執行的版本。若要回到其他版本，請指定它，例如 `ONEUPTIME_ROLLBACK_TO=17.3.0 npm run rollback`。它會簽出該版本的標籤，並將 `config.env` 中的 `APP_TAG` 設為該版本（在 Enterprise Edition 上加上 `enterprise-` 前置詞），然後拉取該版本的映像檔，並以該版本自己的 compose 檔案啟動它們。在變更任何內容之前，它會讀取自該版本以來的結構描述遷移：當其中某個遷移刪除或變更了該版本所使用的內容時，它不會做任何變更，並會指出該版本建立的最新備份。與 `npm run update` 一樣，它在變更任何內容之前會檢查拉取映像檔所需的條件，`ONEUPTIME_SKIP_PREFLIGHT=true npm run rollback` 會跳過這些檢查。無法拉取較舊版本的映像檔時，它會在 Docker 的錯誤下方說明這一點：原本執行的版本仍在執行，而此資料夾中的檔案和 `config.env` 已經是較舊版本的了。等 Docker 能夠拉取映像檔後，再次執行 `npm run rollback`；若較舊版本沒有 `npm run rollback`，則執行 `npm start`。

若要回到較舊版本建立的備份，請指定該備份：

```bash
ONEUPTIME_ROLLBACK_RESTORE=db-2026-12-01T0215Z-v17.3.0.backup npm run rollback
```

備份的名稱以建立它的版本結尾，`npm run restore` 在還原之前也會顯示該版本。`npm run rollback` 會以 `restore.sh --rollback` 用備份取代資料庫：它會先保存被取代的資料庫，並保持備份的結構描述原樣，然後在其上啟動建立該備份的版本。備份之後寫入的內容會遺失。若那時無法拉取該版本的映像檔，OneUptime 會如 `npm run rollback` 所說，停在該備份上：等 Docker 能夠拉取映像檔後，`npm start` 會在其上啟動該版本。

`npm run rollback` 最遠可回到 14.0.94。若要回到更舊的版本，請簽出其標籤、將 `APP_TAG` 設為該版本，然後執行 `npm run pull` 和 `npm start`。

`APP_TAG` 會停留在您回到的版本，因此 `npm run update` 會讓 OneUptime 停留在那裡，而 `ONEUPTIME_UPDATE_TO=<version> npm run update` 會將它移到另一個版本。若要再次跟隨最新版本，請將 `APP_TAG` 設回 `release`（在 Enterprise Edition 上為 `enterprise-release`），然後更新：

```bash
git checkout release
node ./Scripts/Install/ReplaceValueInConfig.js APP_TAG release
npm run update
```

#### 在 Kubernetes 上復原

```bash
helm rollback my-oneuptime
```

`helm rollback` 會把 chart、您的 values 和映像檔帶回前一個修訂版本。`helm history my-oneuptime` 會列出各個修訂版本，`helm rollback my-oneuptime <revision>` 則會回到其中之一。只要 `image.tag` 指定的是版本號碼（如已發布的 chart 所設定），映像檔就會跟著回到舊版本：`release` 會跟隨每個版本，因此 Pod 會再次拉取最新的版本。資料庫會保持較新版本的遷移 Job 留下的狀態，較舊版本的 Pod 會在其上執行。

使用 CloudNativePG 時，`helm.sh/resource-policy: keep` 會讓 chart 的 `Cluster` 及其磁碟區在 `helm rollback` 和 `helm uninstall` 之後仍保留在原處。CloudNativePG 會將磁碟區快照還原為從該快照啟動的新叢集（`bootstrap.recovery`），如 chart 的 [PostgreSQL 說明](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#backups-cloudnativepg-volume-snapshots) 所述。

#### 回到 19.0.0 之前的版本

19.0.0 之前的版本在 Node.js 上執行，不會去查看之後的版本存放稍後才到期的工作的地方。依排程執行的工作流程、Runbook 排程、維護時段、公告和提醒會繼續。以下項目不會：

- **等待中的工作流程執行**，無論是停在 **暫停** 區塊上，還是在等待核准，都不會再被喚醒。每個都會停留在 **等待中**，並在到期 10 分鐘後以 **錯誤** 結束，剩餘的步驟不會執行。`npm run rollback` 會在回到舊版本之前列出它們，**工作流程 → 執行記錄** 會顯示各個專案自己的執行。請手動重新執行這些工作流程。
- **切換前最後一分鐘內的事件**，可能在宣告後最多 6 分鐘才呼叫待命人員。
- **依排程執行的工作流程可能執行兩次**：在 Kubernetes 上，兩個版本的 Pod 同時執行的那一分鐘裡會發生這種情況。
- **升級以來建立或變更的工作流程排程**，如果較舊的版本把佇列放在獨立的 Valkey 中（`VALKEY_QUEUE_HOST`），最多可能晚一小時開始。要讓它準時開始，請在回到舊版本之前刪除該 Valkey 中的鍵 `queue:schedules-reconciled:*`。
- **正在進行的運行手冊執行**不會有任何程序接手，每一個都會在其步驟的時間用完後以失敗結束。請在回復之前讓它們結束，或手動重新執行這些運行手冊。**運行手冊 → 執行次數** 會列出它們。
- **ClickHouse 尚未接收的遙測資料**在 Docker Compose 中會留在 `telemetry-wal` 磁碟區裡，而舊版本不讀取這個磁碟區。請在 ClickHouse 有回應時回復：這樣應用程式會在幾秒內寫入它所保存的內容。仍留在磁碟區中的內容會在您再次升級後寫入。
- **AI 代理程式為事件註冊的 Webhook**，以及你在 **已獲得的自主程度** 中所做的選擇，較舊的版本並不知道。如有需要，請在那裡重新註冊並重新選擇。再次更新後，它們會恢復。
- **升級以來收到的效能剖析資料**在 18.4.0 之前的版本中只顯示少數函式：該版本不知道 OneUptime 對一個呼叫堆疊只儲存一次，而不是隨每份剖析資料儲存。在那裡，效能剖析監控得到的 **函式佔比（%）** 會偏小，直到它的視窗裡只剩較新的資料。其餘的資料在再次更新後會恢復完整。

#### 升級前建立的備份

設定了 Enterprise Edition 的 [備份](/docs/installation/backups) 並開啟排程備份時，有資料庫遷移要執行的升級會先備份 PostgreSQL，並在該備份成功之前不執行任何遷移。備份由正在執行的版本建立，因此 OneUptime 在這段期間會繼續提供服務。**設定 → 備份** 會把它列為 **升級前**。當較舊的版本無法在較新的資料庫上執行時，就要還原這份備份：像還原其他備份一樣還原它，而之後寫入的內容將會遺失。無論它有多舊都會保留，直到下一次升級的備份成功為止。

沒有遷移要執行的升級不會建立備份。當備份失敗、被取消，或未在 `DATABASE_MIGRATION_BACKUP_TIMEOUT_MINUTES`（60）分鐘內完成時，不會執行任何遷移，升級會停止並顯示備份的錯誤。若您已用其他方式備份資料，想在某一次升級時不建立此備份，請為那次升級設定 `SKIP_PRE_UPGRADE_BACKUP=true`。

:::tabs
@tab Docker Compose
`npm run update` 會在變更任何內容之前先讓備份建立，此時正在執行的應用程式仍持續提供服務，並每 30 秒說明一次進度。新版本啟動時會找到這份備份，並立即進行遷移。使用 `docker compose pull` 和 `npm start` 時，新版本的遷移會等待由正在執行的版本建立的備份。如果沒有正在執行的版本，它們會等待三分鐘，然後在沒有備份的情況下繼續，並說明這一點。
@tab Kubernetes
遷移 Job 會等待備份，而備份由正在執行的版本的 Pod 建立。使用 `migrate.hook: true` 時，Job 是 pre-upgrade hook，因此 `helm upgrade` 也會等待備份：請給它足夠的 `--timeout`。若您設定了 Job 的 `activeDeadlineSeconds`，它會再延長 `migrate.preUpgradeBackup.timeoutMinutes`（60）分鐘。`migrate.preUpgradeBackup.skip: true` 會讓某一次升級不建立備份。
:::

#### 跨主要版本復原

以下主要版本的說明指出，除了上述內容之外，跨越它們回到舊版本還需要什麼：

| 回到舊版本 | 需要的事項 |
| --- | --- |
| 從 16 回到 15 | 在升級後一天內回到舊版本：超過一天後，15 就無法讀取 16 加密的金鑰和憑證。請參閱 [您需要為 16 做什麼](#您需要為-16-做什麼)。 |
| 從 14 回到 13 | 請參閱 [復原到 13](#復原到-13)。Kubernetes 代理程式 chart 會以 `helm rollback` 回到舊版本，在升級後一週內，其叢集內的 Runner 也會隨之恢復：請參閱 [Kubernetes 代理程式 chart：Kubernetes AI 代理程式](#kubernetes-代理程式-chartkubernetes-ai-代理程式)。 |
| 從 13 回到 12 | 保留舊的快取 Secret 和 `REDIS_*` 設定，直到您確定會留在 13 為止。請參閱 [復原到 12](#復原到-12)。 |
| 從 12 回到 11 | 還原您在升級前做的備份。請參閱 [從 OneUptime 11 → 12 升級](#從-oneuptime-11-12-升級)。 |
| 從 11 回到 10 | 如果您重新命名過舊的 ClickHouse 資料表，請先把它們的名稱改回來。請參閱 [升級前，重新命名舊資料表](#升級前重新命名舊資料表)。 |

## Community Edition 與 Enterprise Edition 映像檔

OneUptime 現在以兩個映像檔提供應用程式。**Community Edition** 是採用 Apache 2.0 授權的開源版本，包含 SAML 和 OIDC 單一登入、全域 SSO 以及「Require SSO to sign in」。**Enterprise Edition** 加入了存放庫 `ee/` 目錄中的企業模組：SCIM、團隊合規、稽核日誌，以及管理員儀表板的企業版 Health 儀表板。在這項變更之前，兩個版本執行相同的程式碼，由 `IS_ENTERPRISE_EDITION` 決定啟用哪些功能。現在由映像檔決定，Community 映像檔中不包含 `ee/` 目錄。

完整的功能比較、授權詳細資訊以及切換版本時會發生什麼，請參閱 [企業版](/docs/self-hosted/enterprise) 頁面。

### 升級前要做什麼

- **不使用 SCIM 的 Community Edition:** 無需任何操作。照常升級。
- **使用了自訂角色、IP 允許清單、狀態頁面存取控制或隱藏了 Powered by OneUptime 的 Community Edition:** 自訂角色、IP 允許清單與狀態頁面存取控制已移到 Enterprise Edition。已經設定的會繼續生效，可以移除，但不能建立或變更。狀態頁面會重新顯示 Powered by OneUptime。若要繼續管理它們，請切換到 Enterprise 映像檔。
- **使用 `image.type: enterprise-edition` 的 Helm:** 無需任何操作。chart 已經會拉取 `enterprise-` 映像檔，這些映像檔現在包含企業模組。
- **使用 `IS_ENTERPRISE_EDITION=true` 的 Docker Compose:** 升級時在 `config.env` 中設定 `APP_TAG=enterprise-release`（或 `enterprise-<version>`），切換到 Enterprise 映像檔。`APP_TAG=release` 是 Community 映像檔，而 `IS_ENTERPRISE_EDITION=true` 不再開啟任何功能。只要 `IS_ENTERPRISE_EDITION=true`，`npm run update` 就會替您完成這項變更（`release` 變成 `enterprise-release`，固定的 `13.0.7` 變成 `enterprise-13.0.7`），並輸出它所做的變更。現在，當在 Community 映像檔上設定了 `IS_ENTERPRISE_EDITION=true` 時，應用程式會 **拒絕啟動**，而不是悄悄停止 SCIM 佈建和稽核日誌記錄。錯誤訊息會說明要設定什麼：若要保留 Enterprise Edition，請設定 `APP_TAG=enterprise-<version>`；若要執行 Community Edition，請設定 `IS_ENTERPRISE_EDITION=false`。
- **已設定 SCIM 的 Community 映像檔:** 這次升級後 SCIM 佈建會停止，包括取消佈建。若要繼續使用，請切換到 Enterprise 映像檔。否則，請在升級前閱讀 [從 Enterprise 切換到 Community](/docs/self-hosted/enterprise#從-enterprise-切換到-community)。它說明了哪些功能會停止，以及應先移除哪些人。若要執行 Community Edition，還要設定 `IS_ENTERPRISE_EDITION=false`。單一登入不受影響：Community 映像檔同樣提供它。

您的設定永遠不會被刪除，無論朝哪個方向切換版本都不需要遷移。

### 升級後的授權

Enterprise Edition 現在會檢查自己的授權：

- **有授權金鑰的安裝** 會繼續運作。它在啟動時以及每天一次向 OneUptime 檢查授權。如果授權到期，在 30 天的寬限期內一切照常運作，之後會發生與沒有授權的安裝相同的情況。
- **沒有授權的安裝**（例如只透過 `IS_ENTERPRISE_EDITION=true` 執行 Enterprise Edition 的安裝）從首次啟動此版本起獲得 14 天的試用期。**如果您使用 SCIM 或稽核日誌記錄，請在試用期結束前啟用授權。** 試用期結束後，SCIM 佈建會停止，稽核日誌記錄也會停止記錄。企業設定也會變為唯讀，企業版 Health 儀表板會被鎖定。單一登入不受影響。只要您啟用授權，一切都會立即恢復，無需重新啟動。試用期用於評估：在正式環境中使用 Enterprise Edition 需要 OneUptime Enterprise 訂閱。請參閱 [授權到期或缺少時](/docs/self-hosted/enterprise#授權到期或缺少時)。
- **與網路隔離的安裝** 可以使用簽署的授權權杖而不是金鑰來啟用。請參閱 [離線啟用](/docs/self-hosted/enterprise#離線啟用與網路隔離的安裝)。

### OneUptime Cloud 客戶

對您來說沒有任何變化。OneUptime Cloud 執行 Enterprise Edition，您能使用哪些功能仍由您的方案決定：SSO、OIDC、SCIM 和團隊合規從 Scale 方案起提供，稽核日誌在 Enterprise 方案中提供。Scale 方案的專案現在可以看到以前顯示升級提示的 SSO、OIDC、SCIM 和團隊合規設定。

### API 和端點的變更

- `GET /api/global-config/license` 只向主管理員傳回授權金鑰、授權權杖、執行個體清單、執行個體 ID 和版本詳細資訊。其他呼叫者只會取得版本和授權狀態。
- 自行託管的安裝不再提供 `/api/enterprise-license/` 下的授權伺服器端點。只有 oneuptime.com 使用它們。
- SCIM 端點在 Enterprise Edition 上保持完全相同的路徑，因此身分提供者的設定無需變更。在 Community Edition 上它們會傳回 `404`。在 Enterprise Edition 上，授權到期期間（試用期或寬限期之後）它們會拒絕請求，一旦啟用授權就會再次回應。
- SSO 和 OIDC 端點（SAML 登入和 ACS URL、OIDC 重新導向 URI，以及全域 SSO 端點）保持完全相同的路徑，並且無論授權處於什麼狀態，兩個版本都會提供它們。

## 從 OneUptime 18 → 19 升級

OneUptime 19 以 Rust 而非 Node.js 執行伺服器、探測器、Runner、CLI 和代理程式，把背景工作保存在 PostgreSQL 中，並在專屬的 `browser-runner` 容器中執行合成監測器的瀏覽器。請從 18 升級；如果您仍在使用 17，請先完成 17 → 18。

### 您需要為 19 做什麼

1. **如果您自己執行的探測器會檢查合成監測器，請在它旁邊啟動一個 `browser-runner`。** 從 19.0.0 起，探測器的映像檔中沒有瀏覽器：瀏覽器在第二個容器 `oneuptime/browser-runner` 中執行。Docker Compose 會在 `probe-1` 旁邊啟動一個，Helm chart 會在每個探測器的 Pod 中啟動一個，因此這些情況無需任何動作。對於用 `docker run`、安裝指令碼，或您自己的 Compose 檔案或 Deployment 啟動的探測器，請依照[執行合成監測器](/docs/probe/custom-probe#執行合成監測器)操作。對於獨立快速開始，請依 [Docker Compose](/docs/installation/docker-compose) 所述重新下載 `compose.quickstart.yml` 和 `compose.quickstart.seccomp.json`。沒有任何探測器能夠檢查的合成監測器會在其頁面上說明這一點，並通知其擁有者一次。
2. **如果 PostgreSQL 前面有您自己的連線集區，請確認它會保留 prepared statement。** 從 19.0.0 起，OneUptime 不會在不保留它們的交易模式連線集區後面啟動。PgBouncer 從 1.21 起，在 `max_prepared_statements` 大於 0 時會保留它們：其預設值從 1.24 起為 200，之前為 0。對於具有連線集區的端點，請向您的供應商確認同樣的問題，或讓 `DATABASE_HOST`（在 Helm 上為 `externalPostgres.host`）直接指向 PostgreSQL 本身。`npm start` 會在取代正在執行的版本之前詢問連線集區；在 Kubernetes 上，在新的 Pod 連線成功之前，由舊的 Pod 提供服務。OneUptime 隨附的 PgBouncer 會保留它們。如果您自己的連線集區處於交易模式，也請把 `DATABASE_DIRECT_HOST` 和 `DATABASE_DIRECT_PORT`（在 Helm 上為 `externalPostgres.direct`）設定為 PostgreSQL 本身的位址：OneUptime 從那裡得知新的背景工作，不設定的話，每個工作最多會晚 10 秒開始。
3. **如果 PostgreSQL、Valkey 或 ClickHouse 的憑證使升級停止，請變更訊息所指明的內容。** 與以前一樣，OneUptime 會檢查它透過 TLS 存取之資料存放區的憑證。只要它拒絕 PostgreSQL 的憑證，它就不會啟動；如果它拒絕的是 Valkey 或 ClickHouse 的憑證，它會在沒有它們的情況下繼續執行。因此，`npm start` 和 `npm run update` 會在取代正在執行的版本之前詢問每個資料存放區；在 Kubernetes 上，遷移 Job 會停止，由舊的 Pod 提供服務。訊息會說明哪裡有問題，以及要變更哪個設定。憑證在以下情況下會被接受：它是伺服器憑證，並且指明了 OneUptime 所連線的主機；它和簽署它的 CA 都沒有過期；CA 的設定中包含該 CA（帶有表明它是 CA 的 `CA:TRUE` 標記）或憑證本身。對於公開 CA，請將該設定留空。對於獨立快速開始，請在啟動新版本之前詢問：

   ```bash
   docker compose -f compose.quickstart.yml pull app
   docker compose -f compose.quickstart.yml run --rm --no-deps -T app migrate --check-connection
   ```

   下面的指令為 `db.example.com` 產生一個會被接受的憑證。把 `server.crt` 和 `server.key` 交給資料存放區，並把 `server.crt` 放入 `DATABASE_SSL_CA`、`VALKEY_TLS_CA` 或 `CLICKHOUSE_TLS_CA`（在 Helm 上，放入該資料存放區的 `ca` 值）：

   ```bash
   openssl req -x509 -newkey rsa:2048 -nodes -days 365 -subj "/CN=db.example.com" -addext "subjectAltName=DNS:db.example.com" -keyout server.key -out server.crt
   ```

   有三種情況不再被接受。這些設定不會讀取 `BEGIN TRUSTED CERTIFICATE` 區塊中的 CA：請用 `openssl x509 -in old.pem -out new.pem` 重新寫出它。如果 `DATABASE_HOST` 以 IP 位址指明 PostgreSQL，則用於 `localhost` 的憑證無效：請產生一個指明該位址的憑證，以 `IP:10.0.0.5` 取代上面的 `DNS:db.example.com`。只能為特定名稱簽署的 CA（`nameConstraints`）會受這些名稱的約束，無論憑證以何種方式指明資料存放區：請產生一個可以為它簽署的 CA。
4. **如果您的 Kubernetes 備份會把結果告訴 OneUptime，請在升級後立即變更它們所用的指令。** 從 19.0.0 起，映像檔中沒有 Node.js。在您的備份工作中，把 `node scripts/backup-check-in.js` 改為 `oneuptime backup-check-in`，後面的內容保持不變。在 Velero 的 hook 中，把 `node` 和 `/usr/src/app/scripts/backup-check-in.js` 改為 `/usr/local/bin/oneuptime` 和 `backup-check-in`。在變更之前，即使備份已經完成，備份工作也會失敗，記錄中會出現 `exec: "node": executable file not found in $PATH`。Velero 不會提示任何內容，7 天後 **伺服器初始設定** 會把您的備份顯示為過期。Chart 對 CloudNativePG 備份的回報無需變更。請參閱 [告訴 OneUptime 你的備份狀況](/docs/installation/kubernetes#告訴-oneuptime-你的備份狀況)。
5. **如果防火牆或機器人過濾器依名稱放行您的探測器，請在升級前放行新名稱。** 從 19.0.0 起，網站監測器和 API 監測器的檢查攜帶的 `User-Agent` 是 `OneUptime-Probe/<version>`，例如 `OneUptime-Probe/19.0.0`。在 18.7 及之前，它是 `axios/<version>`。只認得舊名稱的規則會在探測器更新後立即拒絕這些檢查，即使網站正常運作，監測器也會變為離線。設定了自己的 `User-Agent` 標頭的 API 監測器會繼續傳送該標頭。
6. **如果您用自己的資訊清單或 `docker run` 指令執行 OneUptime，並且快取名為 `redis`，請在升級前設定 `VALKEY_HOST=redis`。** 在 18.7 及之前，如果 `VALKEY_HOST` 和 `REDIS_HOST` 都未設定，OneUptime 會到 `redis` 尋找它的快取。從 19.0.0 起，這種情況下它會在沒有這類快取的情況下執行，每個副本只在自己內部保存計數器、鎖定和即時更新。使用 Docker Compose 和 Helm chart 時無需做任何事。
7. **如果您給探測器提供自己的檔案，例如 Kerberos 票證或憑證，請讓使用者 `65532` 可以讀取它們。** 從 19.0.0 起，探測器以該使用者執行。在 18.7 及之前，它以 root 執行，因此只有 root 能讀取的檔案現在對它是關閉的。請在升級探測器之前變更：在主機上，用 `sudo chown 65532 <file>` 即可。在 Kubernetes 中，Pod 的 `securityContext` 裡的 `fsGroup: 65532` 會對 Secret 或 ConfigMap 的檔案完成這件事，Helm chart 會設定它。

   如果某個監測器使用 Windows 整合式驗證登入 SQL Server，則在探測器擁有它可以讀取的 keytab 或票證之前，其檢查會失敗，監測器會變為離線。請給探測器一個 keytab，並在 `KRB5_CLIENT_KTNAME` 中指明它，如 [SQL 查詢監控](/docs/monitor/sql-monitor) 的 **Windows 整合式驗證** 所述：之後探測器會自行取得並更新票證。如果您自己更新票證，請以該使用者執行，並在 `KRB5CCNAME` 中指明票證：探測器不再查看 root 的票證所在的 `/tmp/krb5cc_0`。現在只有探測器自己的映像檔 `oneuptime/probe` 可以這樣登入。Windows 上的探測器，或在該映像檔之外執行的探測器，已無法這樣做。這不需要 ODBC 驅動程式，因此請從其設定中移除 `SQL_SERVER_ODBC_DRIVER`。

   如果您像 18.7 及之前的 Compose 檔案那樣用 `no-new-privileges` 啟動探測器，請移除它，或把 Docker 更新到 26 或更新版本：在 26 之前，帶有該選項時 Docker 不會給 root 以外的使用者執行 Ping 的權限。此時 Ping 監測器和 IP 監測器會改為嘗試連線到連接埠 80，而許多主機不會回應，網路探索掃描也找不到任何內容。[自訂探測器](/docs/probe/custom-probe) 的 **探測器執行 Ping 需要什麼** 說明了還有什麼可以給探測器這項權限。
8. **如果您設定了每日擷取預算，請在升級前將其與遙測使用量比較。** 從 19.0.0 起，預算計算的是儲存遙測資料的列，與 **遙測使用量** 和計費相同。在 18.7 及之前，它計算的是送達的資料。在一個請求中，服務或主機的屬性對其所有記錄只出現一次；儲存之後，每一列都會重複這些屬性。因此，同樣的遙測資料可能會被計為以前的許多倍，原本夠用一天的預算可能到中午就用完。接著該訊號會被拒絕，直到預算重設，而被拒絕的資料會遺失。Admin Dashboard 中的[遙測使用量](/docs/telemetry/usage)一直計算的就是儲存的資料：請從中找出每個訊號資料量最大的一天，並在 **設定 → 伺服器 → 擷取預算** 或專案自己的 **擷取預算** 頁面上提高比它小的預算。擷取金鑰、團隊和標籤的預算也以同樣的方式計算。速率限制仍然計算送達的資料。
9. **如果您自己的儀表板或警示讀取只有 Node.js 才有的指標，請變更它。** OneUptime 不再於 Node.js 上執行，因此從 19.0.0 起不再記錄 `process.runtime.nodejs.memory.heap.used`、`process.runtime.nodejs.memory.heap.total`、`process.runtime.nodejs.memory.heap.limit`、`process.runtime.nodejs.memory.heap.utilization`、`process.runtime.nodejs.memory.external`、`process.runtime.nodejs.memory.array_buffers`、`process.runtime.nodejs.gc.duration`、`process.runtime.nodejs.active_resources`、`oneuptime.process.uncaught_exception.count` 和 `oneuptime.process.unhandled_rejection.count`。針對其中任何一個指標的警示都不會再觸發。請改為對照容器的記憶體上限關注 `process.runtime.nodejs.memory.rss`。其他指標保留原名：請參閱[監測 OneUptime](/docs/self-hosted/monitor-oneuptime)。
10. **如果人們撥打 Twilio 號碼來聯絡待命人員，請在升級後變更該號碼。** 從 19.0.0 起，Twilio 會告訴 OneUptime 通話何時結束，因此在朗讀訊息期間掛斷的來電者會立即被記為未接來電。此後您新增到來電原則中的號碼會為此完成設定。此前新增的每個號碼都需要手動設定：在 Twilio Console 中開啟它，將 **Call status changes** 設定為 `https://<your host>/notification/incoming-call/ended`，方法為 HTTP POST。在此之前，原則的擁有者要在 26 小時之後才會得知這樣的來電。請參閱[來電原則](/docs/on-call/incoming-call-policy)。
11. **如果您執行 SIP 語音閘道，請在升級到 19.1.0 之前檢查它的兩項設定。** 沒有 `SIP_VOICE_GATEWAY_SECRET`，它不再撥出電話；沒有 `SIP_INBOUND_ALLOWED_IPS`，它不再接聽電話：在此之前，任何能連線到它的人都可以讓它撥打電話，或打電話進來。請將第一項設定為 OneUptime 為請求簽章所用的密鑰，將第二項設定為您的電話系統的位址，位址之間以半形逗號分隔。在 Helm chart 中，它們是 `sipVoiceGateway.gatewaySecret` 和 `sipVoiceGateway.inbound.allowedIps`。閘道啟動時，日誌會說明這兩項中缺少哪一項。
12. **如果 GKE 上的探測器用合成監測器檢查自己叢集中的服務，請在升級到 19.2.0 之前允許它存取私有網路。** GKE 指派給這些服務的位址看起來像公用位址。從 19.2.0 起，未獲准檢查私有網路的探測器在執行合成監測器時也會拒絕這些位址，就像對網站監測器和 API 監測器一樣，於是這些合成監測器會變為離線。請在 Helm chart 中設定 `probes.<key>.allowPrivateNetworkMonitors: true`，在其他環境中設定 `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true`。
13. **如果您的伺服器無法寄送電子郵件，請告知使用者：首次使用伺服器的 SSO、Google 或 Microsoft 登入時，他們已有的密碼會被移除，僅此一次。** 這樣的伺服器從未驗證過任何人的電子郵件地址，因此可能有人用別人的地址建立了帳戶。升級到 19.2.0 後，使用者首次以其中一種方式登入時，OneUptime 會移除其帳戶原有的密碼、通行密鑰、雙重驗證和已連線的 MCP 用戶端，讓該帳戶在其他所有地方登出，並顯示一個頁面說明這一點。透過專案自己的提供者登入時，不會移除任何內容。密碼被移除之後，使用者仍可以用同樣的方式登入，也可以在 **使用者設定檔 → 安全性 → 密碼管理** 中設定新密碼。如果某人所屬的每個專案都開啟了 **透過 SSO 管理登入**，此人就無法設定密碼，也不需要密碼。升級時已經是主管理員的人，帳戶中的內容全部保留。之後才被設為主管理員的人則不然，應立即設定新密碼：登入所用的提供者發生故障時，仍可用該密碼登入。在整個伺服器要求使用 SSO 期間，其他使用者已儲存的內容會保留，只有未使用 SSO 的工作階段和 MCP 用戶端連線會終止。
14. **如果外部人員曾經可以在您的伺服器上註冊，請檢查伺服器上的帳戶。** 在 17.0.0 及之前，自行託管的伺服器把每個註冊者的電子郵件地址都視為已驗證，因此可能有人用別人的地址建立了帳戶。請在管理員儀表板中開啟 **使用者**，找出您不認識的帳戶，並刪除不該存在的帳戶。如果您知道某個帳戶屬於誰，但不知道密碼是誰設定的，請開啟該帳戶的 **驗證** 頁面，點選 **清除登入設定**：這會移除它的密碼、通行密鑰和雙重驗證。帳戶擁有者可以透過 **忘記密碼？**、SSO、Google 或 Microsoft 重新登入。MCP 用戶端會保持連線：請在儀表板中，到每個專案的 **專案設定 → 人工智慧 → MCP 伺服器** 下檢查它們。
15. **如果行動應用程式連線到您的伺服器時使用的位址不是 `HOST`，請在應用程式中變更位址。** 從 19.2.0 起，透過 SSO、Google 或 Microsoft 登入後，應用程式會檢查為使用者完成登入的伺服器是不是它所連線的那一台。如果應用程式中填寫的是同一台伺服器的另一個位址，例如內部名稱，應用程式會說明伺服器的位址是什麼：請在應用程式中填寫該位址。
16. **如果有 AI 用戶端以唯讀方式連線到 OneUptime，或者曾經這樣連線過，請更換它之前能夠讀取的密鑰。** 在 19.2.0 之前，只要連接用戶端的人有權變更某筆記錄，這樣的用戶端依名稱請求該記錄的密鑰就能取得它：包括工作流程的 Webhook URL 或電子郵件地址中的密鑰，以及向監測器傳送資料所用的密鑰。現在它無法取得任何此類密鑰，但它已經讀取的密鑰在您更換之前仍然有效。**專案設定 → 人工智慧 → MCP 伺服器** 列出了目前已連線的用戶端，並在 **存取** 下顯示每個用戶端可以做什麼。已中斷連線的用戶端不再列出，但它讀取過的密鑰同樣繼續有效。對於工作流程，請在它的 Webhook 觸發器中點選 **重設 URL**，或在它的電子郵件觸發器中點選 **重設地址**。對於監測器，請在它的 **設定** 頁面上點選 **重設傳入請求密鑰**、**重設伺服器監測器密鑰** 或 **Reset Address**。然後在所有使用舊 URL、舊地址或舊密鑰的地方換上新的。需要此類密鑰的用戶端必須以 **讀取和寫入** 方式重新連線。
17. **如果某個角色、團隊或 API 金鑰限定到標籤或所擁有的資源，請檢查它是否仍能觸及所需的內容。** 從 19.2.0 起，這些限制在更多地方生效：
    - 屬於某筆記錄、本身沒有標籤的內容，以該記錄的標籤為準：安全案例的備註、任務和證據以其事件的標籤為準，資料表的擁有者、回報的問題和血緣以其資料儲存區的標籤為準，網路站點的鏈路和歷程記錄以其探測器的標籤為準，Runner 的工作以運行手冊的標籤為準。
    - 有單獨權限的欄位，只在該權限涵蓋的記錄上顯示，也只能在這些記錄上變更。這類欄位包括 Runner 的工作輸出的內容、探索掃描的 SNMP 憑證、狀態頁面訂閱者的 Webhook 位址，以及 Runner 的金鑰。如果一次變更在其他記錄上涉及這類欄位，整個變更都會被拒絕，訊息會指明該欄位。
    - 整個專案共用的內容，需要作用於整個專案的角色才能變更：包括變更假日行事曆，以及把 Code 連接到 GitHub 或其他程式碼託管平台。對於跟隨待命排班的 Slack 使用者群組或 Microsoft Teams 標籤，能觸及其中任一排班的角色就可以變更。
    - 限定到標籤的權限或封鎖，會在最後一個標籤被刪除時一併移除。在 14.0.95 之前，它會保留下來，並涵蓋整個專案：升級會移除當時遺留下來的、能夠辨識的部分。對於已經沒有任何標籤的團隊權限或 API 金鑰權限，升級無法辨識。因此，請檢查那些涵蓋整個專案的權限：如果其中某個權限原本只針對某些標籤，請重新選擇它的標籤，或將其刪除。開啟團隊的這類權限時，**僅限帶有特定標籤的資源** 處於選取狀態，但沒有選擇任何標籤。

    如果升級後有人看不到某些內容，或者您的指令碼被拒絕，請為看不到或被拒絕的內容所屬的記錄（例如事件、資料儲存區、探測器、運行手冊、Runner 或狀態頁面）加上該角色的某個標籤，或者讓該角色作用於整個專案。
18. **如果您用指令碼或 Terraform 指定監測器、工作流程、表單或遙測的密鑰，請為每筆記錄使用不同的密鑰。** 從 19.2.0 起，其他記錄正在使用的密鑰，或其他專案以前用過的密鑰，都會被拒絕；在 Terraform 中對固定的密鑰使用 `create_before_destroy` 也會被拒絕。如果已經有多筆記錄共用一個密鑰，用它傳送的內容只有其中一筆記錄能收到。升級後，每個相關專案的擁有者都會收到一封電子郵件，其中列出這些記錄，並說明收到內容的是哪一筆：請重設其他記錄的密鑰，並在向它們傳送資料的地方換上新密鑰。如果您的伺服器不寄送電子郵件，請在它的日誌中搜尋 `These records have the same key`。
19. **如果專案中同一個服務、叢集或應用程式因為寫法不同而出現了兩次，請保留接收遙測資料的那一個。** 從 19.2.0 起，遙測資料會歸入名稱與傳送時的寫法完全一致的那一個，而不再歸入先出現的那一個。請找出這樣成對的名稱，例如 `Prod` 和 `prod`：把您需要的監測器、擁有者和標籤轉移到接收遙測資料的那一個，然後刪除另一個。

### 19 中的其他變更

這些變更會改變升級後 OneUptime 的行為。如果您從佇列中仍有工作的 Node.js 版本更新、使用 Helm chart 安裝、以探測器的映像檔為基礎建置自己的映像檔、傳送 RFC 3164 syslog、使用 MySQL 或 SQL Server 連線、在指令碼中使用 API、CLI 或 MCP 伺服器、讓使用者使用單一登入、為使用者設定自訂角色或封鎖，或者執行 Kubernetes 代理程式或基礎架構代理程式，請閱讀它們。

:::details 閱讀 19 中的其他變更
- **從在 Node.js 上執行的版本（18.7 及之前）更新時，請先讓它完成佇列中的工作。** 那些版本把背景工作存放在 Valkey（BullMQ）中；OneUptime 現在把它們存放在 PostgreSQL 中。在 Docker Compose 上，`npm run update` 和 `npm run upgrade` 最多等待兩分鐘讓舊版本清空佇列，說明還剩下什麼，並且在終端機中會先詢問再繼續。對於前一天的事件、警示、片段和維護，尚未完成的工作（例如呼叫待命人員）由新版本自行完成。它還會繼續處理仍在舊 Valkey 中排隊的遙測資料和工作流程執行：即 `VALKEY_HOST` 所指明的那個，或在 Docker Compose 上由舊版本保持執行的那個。留在其他任何佇列中的工作不會執行。當那個 Valkey 中沒有剩餘內容時，`npm start` 會移除其容器。對於獨立快速開始，需要您自己移除它：請參閱[更新快速開始](/docs/installation/docker-compose#更新快速開始)。在 Kubernetes 上，[該 chart 的升級說明](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/upgrade-notes.md#upgrade-notes)中有顯示佇列是否為空的指令。佇列清空後，執行 `helm upgrade`。在逐一取代 Pod 的過程中，新伺服器會把排程工作留給舊伺服器，直到舊伺服器停止，因此不會有工作執行兩次。只有當佇列在 chart 之外有自己的 Valkey（`externalValkey.queue.host`）時，才需要為該次升級加上 `deployment.updateStrategy.type: Recreate`：在那種情況下，新伺服器看不到舊伺服器。
- **從 19.0.0 起，應用程式會把接收到的遙測資料保留在磁碟上，直到 ClickHouse 將其儲存。** Docker Compose 為此提供一個磁碟區；在 Helm 上，`telemetryWal.volume` 決定每個 Pod 把資料保留在哪裡：預設為 `disk`（節點磁碟上的 `emptyDir`，容器重新啟動後仍會保留），也可以是 `memory`、`claim` 或 `""`（Pod 的 `/tmp`）。如果您自行在唯讀根檔案系統上執行應用程式容器，請在 `TELEMETRY_WAL_DIR` 指定的目錄掛載一個磁碟區。沒有磁碟區時，應用程式最多在記憶體中保留 24 MiB，並在記錄中說明這一點；容器停止時，ClickHouse 尚未儲存的資料會遺失。
- **從 19.1.0 起，Helm chart 會拿走其容器不需要的權限。** 容器以自己的使用者而不是 root 執行，不會取得更多權限，只保留所使用的能力，在 `RuntimeDefault` seccomp 設定檔下、在唯讀根檔案系統上執行，而且不持有 Kubernetes API 的權杖。PostgreSQL 和 ClickHouse 仍以 root 啟動，以便把您既有的資料交給它們自己的使用者：升級會將資料庫重新啟動一次，不會移動任何資料。您自己設定的內容保持不變。只有在您向這些 Pod 新增過內容時才需要處理：為使用 Kubernetes API 的容器設定 `automountServiceAccountToken: true`，為寫入 OneUptime 映像檔的內容設定 `<service>.containerSecurityContext.readOnlyRootFilesystem: false`。設定 `platform.preset: none` 可恢復到先前版本的 Pod。[每個容器能做什麼](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#what-each-container-may-do)列出了所有容器。
- **從 19.1.0 起，探測器的映像檔只包含探測器會啟動的程式。** 它不再有 shell、套件管理員、`dig`、`nslookup`、`kinit` 或 `klist`，因此您的漏洞掃描器不再列出它們帶來的內容。所有檢查都像以前一樣運作，包括對使用 Windows 整合式驗證的 SQL Server 的檢查。只有當您在探測器的容器中執行命令，或以它的映像檔為基礎建置自己的映像檔時，才需要處理。[從探測器內部測試](/docs/probe/custom-probe#從探測器內部測試)列出了在那裡可用的命令：`oneuptime lookup` 取代了 `nslookup`。您自己映像檔的 Dockerfile 仍然可以複製檔案，但不能再執行命令：請把您的憑證授權單位的憑證複製到 `/etc/ssl/certs/`。
- **從 19.1.0 起，ingress 不再把位址中包含的金鑰寫入自己的日誌。** 心跳、工作流程 Webhook 或密碼重設連結的位址，只要拿到就能使用，而 ingress 曾把它完整寫入存取日誌，並在應用程式沒有回應時寫入錯誤日誌。現在存取日誌會以 `[REDACTED]` 代替金鑰，錯誤日誌則不記錄這些位址。升級之前的日誌仍然包含這些金鑰：如果不應擁有它們的人能夠讀取那些日誌，請更換金鑰。從 19.2.0 起，ingress 也不再把表單透過電子郵件寄送的請求私人連結，以及新伺服器第一個帳號的註冊連結寫入自己的日誌。19.1.0 及更早版本的日誌中可能仍有這些連結。有了帳號之後，註冊連結就沒有用處了，但指向請求的連結會一直有效：如果不應擁有它的人能夠讀取那些日誌，請為該表單關閉**追蹤**。如此一來，表單已寄送的連結都會失效，直到您重新開啟追蹤。您自己放在 OneUptime 前方的代理伺服器、WAF 或 CDN 仍會記錄完整的位址，除非您將其設定為不記錄。
- **從 19.1.0 起，OneUptime 自己的 ClickHouse 執行 26.8，這是一個長期支援版本。** ClickHouse 對 26.8 的修正持續一年，對 26.7 的修正已在 10 月停止。您無需做任何事：升級會在既有資料上將 ClickHouse 重新啟動一次，也可以回到先前的版本。此外，ClickHouse 現在會在停止之前讓執行中的查詢完成，在 Docker Compose 上最多 45 秒，在 Kubernetes 上最多 90 秒，因此重新啟動不會中斷正在儲存的資料。如果您讀取 ClickHouse 自身的指標（在 `system.asynchronous_metrics` 中或透過它的 Prometheus 端點），每個 CPU 核心、磁碟和網路介面的指標有了新名稱：在它的設定中將 `asynchronous_metrics_key_values_mode` 設為 `legacy_names`，即可保留舊名稱。您自己的 ClickHouse 在您移動它之前保持不變：請參閱[您自己的資料存放區](#您自己的資料存放區)。
- **從 19.0.0 起，如果 syslog 訊息的時間沒有指明時區，並且與到達時間相差超過 5 分鐘，則以到達時間儲存。** 這指的是傳送到 `/syslog/v1/logs` 的 RFC 3164 訊息（`Feb  5 17:32:18`）。在 18.7 及之前，其時間以 UTC 讀取，因此設定為本地時間的裝置，其日誌儲存的時間會偏差數小時。裝置的時間保留在 `syslog.deviceTime` 中。如果您自己的轉送器在訊息寫出 5 分鐘之後才傳送，請讓它傳送 RFC 5424，其時間會指明時區並被保留。
- **如果您執行過 2026 年 12 月的 `enterprise-test` 映像檔並開啟了稽核日誌匯出，請更換工作流程中的金鑰和權杖。** 從 2026 年 12 月 14 日起，該映像檔會把工作流程的步驟依輸入的原樣寫入稽核日誌，包括標頭、本文、位址和指令碼，還會寫入 Runbook 步驟輸出的內容。匯出會把這些全部傳送出去。沒有任何正式版本這樣做過。稽核日誌現在只說明哪些步驟發生了變化，絕不說明其中輸入了什麼，該映像檔寫入的項目在傳送時也不包含這些內容。請更換輸入到步驟中的每個金鑰、權杖和密碼，把新的保存在機密的[工作流程變數](/docs/workflows/variables)中，並刪除您的目的地中那段時間的資料。
- **2026 年 12 月的 `enterprise-test` 映像檔為稽核日誌匯出寫入的檔案使用其他名稱。** 該映像檔將它們命名為 `audit-<first entry id>-<16 characters>.ndjson`，不進行壓縮，並依日期存放，沒有依小時的資料夾。沒有任何正式版本這樣做過。檔案依照[稽核日誌匯出](/docs/configuration/audit-log-export)所述命名和壓縮，匯出會從它傳送的最後一個項目之後繼續。如果某個工作依名稱載入檔案，請讓它依那段時間檔案自己的名稱再載入一次。
- **OneUptime 現在會依照 MySQL 連線字串中的 `ssl-mode` 執行。** 對於資料可觀測性和資料安全，18.7 及之前的版本會忽略該設定，並在沒有 TLS 的情況下連線。在該設定要求 TLS 時，不提供 TLS 的資料庫，或憑證不受信任的資料庫，現在會被拒絕，錯誤會指明要變更的設定。[到 PostgreSQL、Redshift 和 MySQL 的 TLS](/docs/data-observability/connect#到-postgresqlredshift-和-mysql-的-tls)列出了每個值的作用。
- **從 19.0.0 起，資料可觀測性和資料安全不再使用 Windows 帳戶登入 SQL Server。** 連線字串中寫有 Windows 帳戶（`User Id=DOMAIN\user` 或 `Authentication=NTLM`）的資料庫不再被讀取，其頁面會說明這一點。請為它設定[唯讀的 SQL Server 登入](/docs/data-observability/connect#每種引擎的唯讀登入)。
- **從 19.0.0 起，`oneuptime` CLI 在 JSON 和 YAML 中把日期輸出為物件，與 API 傳送的一致。** 在 18.7 及之前，它是文字。記錄的 `"createdAt": "2026-10-14T09:12:44.000Z"` 現在是 `"createdAt": {"_type": "DateTime", "value": "2026-10-14T09:12:44.000Z"}`，因此請讓您的指令碼讀取 `.createdAt.value`：`oneuptime incident list -o json | jq -r '.[].createdAt.value'`。使用 `jq -r '.[] | .createdAt.value? // .createdAt'`，指令碼可以讀取兩種 CLI 的日期。
- **從 19.0.0 起，`oneuptime` CLI 的 `list` 和 `get` 會省略機密欄位。** 在 18.7 及之前，它們會輸出這些欄位：擷取金鑰的 `secretKey`、LLM 提供者的 `apiKey`、單一登入的 `clientSecret`。讀取此類欄位的指令碼需要指明其名稱：`oneuptime llm-provider list --fields name,apiKey -o json`。
- **代理程式和 `oneuptime` 指令會說明它們所拒絕的憑證有什麼問題。** 當它們信任簽署憑證的單位或憑證本身時，會接受今天有效並且指明了所連線位址的憑證。它們信任所在機器或容器所信任的內容，以及 `NODE_EXTRA_CA_CERTS` 所指明的 PEM 檔案中的內容。在您設定了 `ONEUPTIME_AI_DATABASE_CA_FILE` 的地方，資料庫的 AI 代理程式只信任該檔案。僅出現在 Common Name 中的名稱也有效，X.509 版本 1 的憑證也有效。只有 XCP-ng 的憑證必須在其 subjectAltName 中列出位址。代理程式會把需要變更的內容寫入記錄，並告訴 OneUptime AI。上面步驟中的 `openssl` 指令會產生一個會被接受的憑證。
- **從 19.0.0 起，Kubernetes 代理程式從 `oneuptime/agent` 映像檔執行其日誌讀取器、成本代理程式和 AI 代理程式。** `kubernetes-log-tailer`、`kubernetes-cost-agent` 和 `kubernetes-ai-agent` 映像檔不再建置：18.7.0 是它們的最後一個版本。如果您的節點透過鏡像站或映像檔允許清單提取，請在升級 chart 之前把 `oneuptime/agent` 加入其中。如果某次升級仍會執行其中一個舊映像檔，例如 `helm upgrade --reuse-values` 使用已安裝 chart 的值時，它會在變更任何內容之前停止，並給出指明相應設定的訊息：`logs.api.image.repository`、`cost.agent.image.repository` 或 `aiAgent.image.repository`。請改用 `--reset-then-reuse-values` 進行升級；如果您曾把其中一個設定為舊映像檔的鏡像站，請把它設定為 `oneuptime/agent` 的鏡像站。
- **從 19.0.0 起，基礎設施代理程式不再針對 Arch Linux、Termux 發布，也不再以預先建置的 OpenBSD 套件發布。** 它針對 Linux（`.tar.gz`、`.deb`、`.rpm` 和 Alpine `.apk`）、FreeBSD（x86-64 `.tar.gz`）、macOS 和 Windows 發布，安裝方式見[伺服器 / 虛擬機器監控](/docs/monitor/server-monitor)頁面，並會自動選擇 systemd、OpenRC（Alpine/Gentoo/Artix）、SysV init、FreeBSD `rc.d` 或 OpenBSD `rc.d`/`rcctl`（從原始碼建置時）。在 Arch Linux 上，執行代理程式的 `stop` 和 `uninstall`，用 `sudo pacman -R oneuptime-infrastructure-agent` 移除其套件，然後用安裝指令碼安裝它，並再次執行 `configure` 和 `start`。在 Termux 上，請保留 18.7.0 的代理程式，它會繼續回報，但不會再得到修正。
- **從 19.0.0 起，帳戶的電子郵件地址不能再儲存為空白或錯誤的地址。請為先前失去地址的帳戶重新填寫地址。** 在 18.7.1 至 18.7.6 中，透過 API 儲存空白的電子郵件地址會讓帳戶失去地址，此後再也沒有人能登入該帳戶。若要找出這類帳戶，請將 **管理員儀表板 → 使用者** 下的清單依 **電子郵件** 排序：它們排在最前面，沒有地址。逐一開啟，選擇 **編輯使用者**，然後重新輸入其地址。
- **從 19.0.0 起，MCP 伺服器的 `get_` 和 `list_` 工具會省略機密欄位。** 在 18.7 及之前，它們會在回答中包含這些欄位：工作流程的 `webhookSecretKey`、監測器的 `incomingRequestSecretKey`、狀態頁面的 `embeddedOverallStatusToken`。需要此類欄位的代理程式在 `select` 中指明其名稱。
- **從 19.1.0 起，每個監測器都在其間隔內自己的分鐘檢查。** 以前，所有每 15 分鐘檢查一次的監測器都在 :00、:15、:30 和 :45 到期，因此探測器每小時要四次同時檢查它們全部。現在檢查會分散在整個間隔內：檢查之間的間隔完全不變，執行時間比以前晚不到一小時。必須在精確時間檢查的監測器，可以用寫明這些時間的 cron 運算式保留它們：請參閱 [探測器何時檢查](/docs/monitor/criteria-and-statuses#探測器何時檢查)。
- **從 19.1.0 起，儀表板上的 PromQL 依指標頁面給出的名稱尋找你的專案的指標。** 以前，小工具不知道指標的單位：名稱帶上任何單位都能找到指標，而 `{__name__=~"system_memory_.+"}` 這樣的名稱模式比對的是不帶單位的名稱。現在兩者都以指標自己的單位為準，例如 `system_memory_usage_bytes`，不帶單位的名稱仍然能找到它。如果小工具的查詢寫的是別的單位，升級後它就沒有資料，並且會說明這一點：請參閱 [查詢什麼也沒找到時](/docs/telemetry/promql#查詢什麼也沒找到時)。
- **從 19.1.0 起，有幾處需要重新登入。** 有密碼的狀態頁面或儀表板的訪客，在升級後要再輸入一次密碼。變更電子郵件地址的人會在所有地方登出。經銷商的權杖有效期為一小時，而不是一年，之前的權杖不再有效。
- **從 19.1.0 起，在行動應用程式中使用單一登入需要較新版本的應用程式。** 較舊的應用程式會收到更新提示。
- **從 19.1.0 起，變更位址時需要重新輸入憑證。** 當您變更已儲存憑證的傳送目標時，例如網路裝置的主機名稱、OpenID Connect 提供商的簽發者或 LLM 提供商的基底 URL，請同時輸入憑證，否則變更會被拒絕。
- **從 19.1.0 起，只有專案擁有者和專案管理員能透過 API 取得探測器或 AI 代理的金鑰**，也只有他們可以自行指定金鑰。其他有權建立的人需要向他們索取金鑰。建立請求的回應不包含呼叫者無權讀取的內容。
- **從 19.1.0 起，主管理員的某些操作會再次確認您的身分**：重試或捨棄佇列中的工作、查詢主控台，以及還原或刪除備份。使用 API 金鑰的指令碼不能再執行這些操作。
- **從 19.1.0 起，觸及資料庫之外的 SQL 會被拒絕**，適用於 SQL 監測器、資料檢查和已儲存的查詢：包括讀取伺服器檔案或向其他伺服器查詢的函式，以及解除限制的 ClickHouse 設定。使用這類查詢的 SQL 監測器會變為離線，並說明原因。
- **從 19.1.0 起，事件或警示上的 AI 會先詢問再執行動作。** 它的討論串以 **執行前詢問** 模式開始，而不是 **自動執行** 。已經選擇過模式的人保留原來的模式。
- **從 19.1.0 起，Kubernetes 代理會檢查 etcd 的憑證。** 如果您用 `https://` 位址設定了 `controlPlane.etcd`，請向它提供簽發該憑證的 CA。
- **從 19.1.0 起，TypeScript SDK 會拒絕空的或相對的 OneUptime 位址**，也會拒絕不以 `/` 開頭的路徑。
- **從 19.1.0 起，儀表板上的 `$__rate_interval` 取決於指標的傳送頻率。** 以前，在較短的時間範圍內，它對所有指標都是一分鐘，因此對於每分鐘傳送一次的指標，`rate()` 只能找到一個資料點，或者一個也找不到。現在，它是指標資料點間隔的四倍，並且至少為一分鐘。原本有空缺或沒有資料的圖表，升級後會有線條。對於每 30 秒傳送一次的指標，這個時間窗是兩分鐘：`rate()` 的線條更平滑，而 `increase()` 統計的時間是原來的兩倍，因此數值也大約是原來的兩倍。每 15 秒或更頻繁地傳送的指標沒有任何變化。如果要保留原來的時間窗，請把它寫進查詢：`rate(http_requests_total[1m])`。
- **從 19.2.0 起，OneUptime 不再保留傳送到心跳或 Webhook 位址的請求中的 Cookie。** 如果有人在自己使用 OneUptime 的瀏覽器中開啟過這樣的位址，其工作階段也隨請求一起傳送了出去，而有權讀取該監測器或工作流程執行的人都能在那裡讀到它。升級會從監測器保留的請求中移除 Cookie。寫入其他地方的內容會保留：文字中引用了請求標頭的事件、警示和備註，以及監測器和工作流程的日誌。如果有人可能在瀏覽器中開啟過這樣的位址，請讓他們登出一次，相應的工作階段會立即結束。否則，該工作階段最晚會在 30 天後自行結束。
- **從 19.2.0 起，驗證電子郵件地址的連結可能會要求輸入密碼。** 在註冊時所用的瀏覽器中，點選一次郵件中的連結即可，與以前一樣。在其他瀏覽器或其他裝置上，頁面會要求輸入註冊時設定的密碼。也可以不輸入密碼直接繼續：這時密碼會被移除，使用者需要設定新密碼，或透過電子郵件連結登入。變更電子郵件地址的人，需要在已登入其帳戶的瀏覽器中開啟連結。
- **從 19.2.0 起，成為主管理員的人需要重新登入。** 成為主管理員時，此人的工作階段會結束。透過專案自己的 SSO 提供者登入的主管理員會在升級後 15 分鐘內登出，然後需要用其他方式重新登入，例如用密碼或伺服器自己的提供者。
- **從 19.2.0 起，對於由專案自己的提供者建立、或最初透過該提供者登入的帳戶，擁有者驗證電子郵件地址後，之前新增到帳戶中的內容會被移除。** 這涉及自行託管的伺服器。首次使用伺服器的 SSO、Google、Microsoft 或電子郵件中的連結登入時，這類帳戶的密碼、通行密鑰、雙重驗證和 MCP 用戶端會被移除，帳戶也會在其他所有地方登出。頁面或電子郵件會說明這一點。
- **從 19.2.0 起，大到不可能真實存在的 SAML 回應會被拒絕。** 元素和屬性合計超過 50,000 個，或者經簽署的文字超過 8 MB 的回應會被拒絕。即使有 10,000 個群組，也不會超出這兩項上限。被拒絕的人會看到需要在身分提供者處變更什麼：讓它只傳送 OneUptime 需要的群組。
- **從 19.2.0 起，任何人都不能透過被封鎖專案的提供者登入**，變更了名稱的網域也必須重新驗證。
- **從 19.2.0 起，OneUptime Cloud 會要求使用者逐一確認專案的登入提供者。** 在升級之前確認過專案單一登入的人，可以繼續透過專案當時已有的提供者登入。之後新增的提供者會再次透過電子郵件請求確認，憑證、簽發者、位址、用戶端 ID 或電子郵件宣告有變更的提供者也是如此：請在憑證續約之前告知您的使用者。對於使用雙重驗證的人，每個提供者都會要求輸入一次驗證碼。自行託管的伺服器沒有這些要求。
- **從 19.2.0 起，受封鎖約束的人不能把被封鎖的權限給予別人。** 如果某人所在的一個團隊封鎖了某項權限，此人就不能再把包含該權限任何部分的權限授予團隊、自訂角色或 API 金鑰，不能邀請別人加入擁有這種權限的團隊，也不能設定工作流程以這種權限執行。拒絕訊息會指明是哪個封鎖。受封鎖約束的專案擁有者仍可以把所有權限授予團隊。帶有封鎖的 API 金鑰同樣受其約束：如果指令碼用某個金鑰新增人員、團隊或權限，請移除該金鑰上的封鎖。
- **從 19.2.0 起，任何人都不能靠離開專案來擺脫團隊的封鎖。** 在由單一登入或 SCIM 把人員加入專案團隊的情況下，如果某人僅剩的最後一個團隊封鎖了某項權限，此人就不能再自行離開專案：需要由專案擁有者將其移出團隊。拒絕某個專案的一個邀請，就會拒絕該專案的所有邀請，正如接受一個就會接受全部。
- **從 19.2.0 起，一次變更多筆記錄還需要讀取這些記錄的權限。** 這是指對現有記錄執行標籤規則、擁有者規則和命名規則，重新連線視訊通話連線，以及套用監測器範本的變更。內建角色同時擁有這兩項權限。如果自訂角色或 API 金鑰被拒絕，請授予它訊息所指明的權限。對編輯監測器的封鎖現在也適用於範本的變更，對在網路地圖上隱藏裝置的封鎖也適用於已探索裝置的清單。
- **從 19.2.0 起，監測器群組只向擁有 Read Monitor Status Timeline 權限的人顯示其正常運作時間。** 每個能讀取監測器群組的內建角色都有這項權限。如果某個自訂角色或 API 金鑰缺少這項權限，請授予它。
- **從 19.2.0 起，被隱私規則設為私人的事件在變為公開後，仍然不會顯示在狀態頁面上**，直到有人將其設為顯示。
- **從 19.2.0 起，OneUptime 為私人事件或警示記錄的變更包含的內容更少**：只說明執行過修正或運行手冊，以及執行的位置、時間和結果。凡是能讀取專案遙測資料的人，都能讀取這些變更。在此之前記錄的變更仍會顯示指令或運行手冊的標題，直到它們在記錄一年後被刪除。
- **從 19.2.0 起，能在 Runner 的工作中看到 OneUptime AI 呼叫的人更少。** 當 AI 透過 Runner 使用 MCP 伺服器時，只有能讀取相應調查、對話或修正的人才能讀取為其發出的呼叫。升級之前的呼叫不再顯示。
- **從 19.2.0 起，為 OneUptime AI 記錄拉取請求需要有編輯其儲存庫的權限。** 這只涉及透過 `/api/ai-agent-task-pull-request` 建立拉取請求記錄的指令碼或 API 金鑰，以及您自己撰寫的 AI 代理程式或 Runner。後者只能在任務結束後的一天之內記錄，並且位址必須以 `http://` 或 `https://` 開頭。
- **從 19.2.0 起，瀏覽器只能從表單自己的頁面提交表單。** 如果您的某個網站用指令碼提交 OneUptime 表單，它會收到錯誤（403）：請改為連結到該表單，或從您的伺服器傳送請求。狀態頁面上的表單只回應該頁面。
- **從 19.2.0 起，只有空白行的 IP 允許清單不放行任何人**，與 18.7 及之前的版本相同。19.0.0 和 19.1.0 會放行所有人。這樣的清單只能透過 API、Terraform 或工作流程儲存。請填寫位址，或清空清單以放行所有人：對於狀態頁面，在 **存取 → 更多設定 → IP 允許清單** 下；對於儀表板，在 **分享設定 → 更多設定 → IP 允許清單** 下。在自行託管的伺服器上，下面的查詢會找出這樣的狀態頁面；把 `"StatusPage"` 換成 `"Dashboard"`，則會找出這樣的儀表板：

  ```sql
  SELECT "_id", "projectId", "name" FROM "StatusPage" WHERE "deletedAt" IS NULL AND "ipWhitelist" <> '' AND "ipWhitelist" !~ '\S';
  ```

- **從 19.2.0 起，已刪除狀態頁面的公告會保留該頁面的標籤。** 在此之前刪除的頁面，其標籤已無從得知：原先因標籤而不能讀取這類公告的人，現在可以讀取它們。因此，如果公告不適合所有有權讀取專案公告的人檢視，請將其刪除。
- **從 19.2.0 起，`/status-page-api/master-page/<id>` 的回應中不再包含 `statusPage.slug`。** 如果您的指令碼讀取它，請改用頁面的 ID。
- **從 19.2.0 起，升級遇到無法讀取的記錄時會繼續進行**，例如設定達數百層巢狀的監測器。它會讓該記錄保持原樣，並在日誌中寫明 `A row cannot be read from the database` 和該記錄的 ID：請重新建立該記錄，並刪除舊的。
- **從 19.2.0 起，最近 400 天內的遙測資料依其原有的時間儲存。** 更早的日誌、span 和效能剖析資料，以及時間超前一天以上的遙測資料，依到達時間儲存：圖表和監測器會把它們計為當天的資料，日誌、span 或效能剖析資料原有的時間則保留在屬性 `oneuptime.original_time` 中。更早的指標則不會儲存。若要把更早的歷史資料匯入您自己的伺服器，請先把 `TELEMETRY_MAX_AGE_DAYS` 設為歷史資料所追溯的天數（最多 3,650），匯入完成後再改回原來的設定。請依時間順序傳送歷史資料：如果一次傳送過去非常多天的遙測資料，它們會在一段時間內被拒絕（429）。
- **從 19.2.0 起，任何一個專案都不能占滿伺服器用於遙測監測器檢查的全部名額。** 其中四分之一留給這類檢查較少的專案，因此只有一個專案的伺服器會同時執行 19 個這類檢查，而不是 25 個。如果升級後檢查出現延遲，請調高 `TELEMETRY_MONITOR_EVALUATION_CONCURRENCY`。
- **從 19.2.0 起，OneUptime 會告訴 ClickHouse 依什麼順序處理篩選器中的條件。** 如果您使用自己的 ClickHouse，24.10 或更新版本支援為此傳送的全部三項設定：`allow_reorder_prewhere_conditions`、`enable_multiple_prewhere_read_steps` 和 `allow_hyperscan`。對於更舊的版本，OneUptime 讀取時會省略該版本不支援的設定，並在自己的日誌中說明這一點：這時請升級 ClickHouse。如果 ClickHouse 的某個設定檔（settings profile）把這三項設定之一設為不可變更，就必須允許 OneUptime 連線時所用的使用者變更它，否則 ClickHouse 會拒絕所有讀取。
- **從 19.2.0 起，更多地方設有上限。** 正常使用不會接近其中任何一項，但指令碼可能會超出上限。除非表中另有說明，超出時會被拒絕，訊息會指明該上限：

  | 對象 | 上限 |
  | --- | --- |
  | 每類遙測資料的保留時間 | 3,650 天 |
  | 專案中開啟的清理規則（日誌和追蹤分別計算） | 10,000 條和 8 MB。超出時，專案的日誌或追蹤會被拒絕（503），直到關閉其中一些規則。 |
  | 一個監測器步驟 | 500 個條件、1,000 個篩選器、每個值 10,000 個字元 |
  | 一個遙測監測器 | 50 個查詢和 50 個公式，每個查詢 50 個屬性篩選器，所搜尋的每段文字 2,000 個字元，每次檢查讀取 384 MB（`TELEMETRY_MONITOR_EVALUATION_MAX_MEGABYTES_PER_CHECK`）。超出上限的監測器在您修改它之前不會被判斷：它的日誌會說明這一點，持續一小時後會通知其擁有者。 |
  | DNS、DNSSEC、網域、外部狀態頁面、SNMP 或網路裝置監測器的 **逾時** 和 **重試** | 15 分鐘和 20 次重試。更大的值依此上限處理。 |
  | 一個請求所搜尋的文字 | 合計 8,192 個字元。一段文字每在一個欄位中搜尋，就計算一次。 |
  | 針對日誌、追蹤或指標的一個篩選器中帶有萬用字元的模式 | 合計 20,000 個字元 |
  | API 中的一個篩選器 | 32 個群組，每個群組 16 個欄位，256 KiB |
  | 一個原始碼對應 | 1,000,000 個 JSON 值。已儲存的更大的原始碼對應不再用於解析堆疊追蹤。 |
  | 遙測中的一個名稱或 ID | 512 個字元；其餘部分會被截斷 |
:::

## 從 OneUptime 17 → 18 升級

OneUptime 18 可以監控 XCP-ng：在 Xen Orchestra 旁執行的代理程式會新增每個資源池的主機、虛擬機器和儲存空間，以及它們的頁面、一個監測器和警示範本。請參閱 [XCP-ng](/docs/telemetry/xcp-ng)。它也會把專案成員所做的更多事情限制在其角色允許的範圍內：合成監測器的瀏覽器載入的位址、使用身分提供者未驗證的電子郵件地址登入，以及工作流程、API 金鑰或 Terraform 可以寫入運行手冊、程式碼儲存庫、Runner 和專案機密的內容。請從 17 升級——如果您仍在 16，請先完成 16 → 17。

### 您需要為 18 做什麼

1. **如果合成監測器檢查您網路內的應用程式，請讓它的探測器能夠存取私有位址。** 在執行該監測器的探測器上設定 `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true`，或者在 Helm chart 中把 `probes.<key>.allowPrivateNetworkMonitors` 設為 `true`，然後重新啟動探測器。位於回送位址、連結本機位址或雲端中繼資料端點上的頁面在每個探測器上都會被拒絕：請把這樣的監測器指向其探測器能夠存取的應用程式位址。
2. **如果您的 OpenID Connect 提供者表示某個地址未經驗證，請在升級前修改它。** OneUptime 18 不會讓任何人使用 `email_verified` 為 `false` 的地址登入。請依照 [身分提供者未驗證的電子郵件地址](/docs/identity/sso#身分提供者未驗證的電子郵件地址) 的說明修改該提供者。
3. **為寫入運行手冊、程式碼儲存庫、Runner 或專案機密的 API 金鑰、Terraform 設定和工作流程授予這些寫入現在所需的權限。** 下面的其他變更說明了需要哪些權限。

### 18 中的其他變更

這些變更會改變升級後 OneUptime 的行為。如果您的自行託管伺服器需要將通知日誌或執行日誌保留超過 30 天或 90 天、將事件和警示背後的完整檢查保留超過 90 天、有合成監測器檢查私有位址、有人使用 OpenID Connect 登入或在記錄中貼上圖片、API 金鑰、Terraform 或工作流程會寫入運行手冊、程式碼儲存庫、Runner 或專案機密，或者主管理員關閉了 ClickHouse 的磁碟通知，請閱讀它們。

:::details 閱讀 18 中的其他變更
- **從 18.4.0 之後的版本起，ClickHouse 的磁碟會在快滿時通知主管理員，每台自行託管的伺服器都是如此，既有的伺服器也一樣。** 它的通知（OneUptime 健康狀態中 ClickHouse 頁面上的 **容量過高時通知**）原本是關閉的，除非主管理員開啟了它。現在它預設為開啟，而且 **升級會在它關閉的地方開啟它**：OneUptime 無法區分管理員關閉了它的伺服器，與管理員從未開啟過該頁面的伺服器。當 ClickHouse 磁碟達到該頁面的門檻（除非變更，否則為 80%）時，主管理員會收到一封電子郵件，達到 90% 時會再收到一封，並在 90% 時透過推播和簡訊收到故障通知，這些都經由 **管理員儀表板 → 設定 → 通知 → 電子郵件** 下選擇的管道傳送。ClickHouse 的磁碟會與其他限制一起列在 **管理員儀表板 → OneUptime 健康狀態 → 容量** 下，附有其最近 30 天的情況以及何時會滿。當預測磁碟會在 14 天內填滿時，無論它目前有多滿，他們也會收到這封電子郵件，預測在 3 天內填滿時則會收到第二封。若不想收到通知，請在升級後再次關閉 **容量過高時通知**：這會關閉電子郵件和故障通知，而磁碟仍會顯示在容量頁面上。除非您開啟自動修剪，否則它會保持關閉。新的伺服器可以在啟動時就設定好這些：請參閱 [ClickHouse 磁碟](/docs/self-hosted/clickhouse-disk)。
- **自行託管的伺服器會在 30 天後刪除通知日誌、在 90 天後刪除執行日誌，除非其管理員將它們保留更久。** 在 18 之前，自行託管的伺服器會永久保留其專案傳送和執行的每一項內容的日誌，PostgreSQL 也隨之不斷增長。通知日誌是電子郵件、簡訊、電話、推播通知、Webhook，以及 WhatsApp、Telegram 與工作區訊息；執行日誌是工作流程執行、待命策略執行及其發出的呼叫、資料管線執行與 AI 日誌。現在，每日清理會刪除超過 30 天的通知日誌和超過 90 天的執行日誌，大量積壓會在隨後幾天內刪完；仍在進行中的工作流程執行或待命策略執行，無論多舊都會保留。若要保留更久或永久保留，請在升級後立即在 **管理員儀表板 > 設定 > 資料保留** 中選擇更長的時長或「永久」。OneUptime Cloud 仍與以前一樣保留自己的時長。請參閱 [資料保留](/docs/telemetry/data-retention)。
- **事件、警示和監測器狀態變更會將其背後的完整檢查保留 90 天，之後保留其摘要，除非自行託管伺服器的管理員將其保留更久。** 在 18 之前，它們各自會在記錄保留期間一直保留完整檢查，包括回應內文，網站監測器的每次檢查都會佔用 PostgreSQL 數十 KB。現在，每小時執行的作業會將超過 90 天的檢查縮減為其摘要：狀態碼、回應時間和它符合的條件。本來就很小的檢查（例如大多數 API 檢查）會保持原樣，大量積壓會在最初幾天內處理完。之後，**檢視日誌** 會顯示摘要，並附有說明原因的提示；**檢視原因** 與以前一樣。若要更久或永久地保留完整檢查，請在升級後立即在 **管理員儀表板 > 設定 > 資料保留** 中選擇更長的時長或「永久」。PostgreSQL 會重複使用縮減後的檢查釋放的空間，但不會將其歸還給磁碟：如需歸還，請執行 pg_repack，或執行會在執行期間鎖定每張資料表的 `VACUUM FULL`，作用於 `MonitorStatusTimeline`、`IncidentStateTimeline`、`AlertStateTimeline`、`Incident` 和 `Alert`。OneUptime Cloud 會將完整檢查保留 90 天。請參閱 [資料保留](/docs/telemetry/data-retention)。
- **合成監測器的瀏覽器只在允許它的探測器上才能存取私有位址，而且永遠不能存取回送、連結本機或雲端中繼資料位址。** 在 18 之前，合成監測器的瀏覽器會載入其探測器能夠存取的任何位址，其中包括會發放雲端虛擬機器憑證的雲端中繼資料端點。現在，瀏覽器載入的所有內容和其指令碼的每個 HTTP 請求都會經過探測器，探測器會對它們套用與 API 和 Website 監測器相同的私有網路政策：只有在 `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS` 為 `true` 的地方才允許私有位址，而回送、連結本機和雲端中繼資料位址始終不允許。被探測器拒絕的導覽會失敗，並以其原因作為指令碼的錯誤，執行日誌也會記下這次拒絕。請參閱 [私有網路存取](/docs/self-hosted/private-network-access)。
- **建立帶有會執行內容之步驟的運行手冊，需要變更運行手冊步驟的權限。** 運行手冊的 JavaScript、Bash、SSH 和 kubectl 步驟在專案的 Runner 上執行，HTTP request 步驟會連同它引用的機密 Runbook 變數一起傳送，AI 步驟會向專案的 LLM 提供商發出請求。儲存這樣的步驟本來就需要 `ProjectOwner`、`ProjectAdmin`、`RunbookAdmin` 或 `EditRunbook`，現在建立帶有這些步驟的運行手冊也需要其中之一：其他任何人的建立都會被拒絕，而且不會寫入任何內容。只有 Manual 步驟或沒有步驟的運行手冊仍像以前一樣建立。建立帶有這類步驟之運行手冊的 API 金鑰或 Terraform 設定現在需要其中一項權限。
- **OpenID Connect 登入會拒絕身分提供者表示未驗證的電子郵件地址。** 把 `email_verified` 傳送為 `false`，或既不是 true 也不是 false 的值的全域或專案 OpenID Connect 提供者，無論在網頁上還是在行動應用程式中，都不會讓任何人用該地址登入：有人可能已在提供者處自己的帳戶上填入了別人的地址，包括主管理員的地址。傳送 `true` 或根本不傳送 `email_verified` 的提供者，例如 Microsoft Entra ID，會像以前一樣讓人登入。authentik 2025.10 及更新版本使用預設的 `email` 範圍對應時會為所有人傳送 `false`，Keycloak 也會對地址未經驗證的人這樣傳送：請依照 [身分提供者未驗證的電子郵件地址](/docs/identity/sso#身分提供者未驗證的電子郵件地址) 的說明修改它們。有密碼的主管理員在此期間仍可以用密碼登入。
- **以預設權限執行的工作流程不再變更 Runbook 變數、監測器密鑰、BI 工具連線或威脅情報來源。** 專案成員可以建構工作流程，而工作流程的步驟以專案管理員身分執行，所以這樣的步驟曾讓他們能夠變更 Runbook 在您的機器上執行的內容，或把自己無法讀取的憑證傳送到自己選擇的伺服器。現在這樣的步驟會被拒絕：它會走其錯誤輸出，執行日誌會寫明這項變更需要的權限。輪替其中任何一項的工作流程需要超出預設的權限：請在它的設定中，讓它以專案擁有者身分執行，或以擁有該權限的自訂角色執行。請參閱[工作流程步驟可以做什麼](/docs/workflows/configuration#工作流程步驟可以做什麼)。
- **只有能撰寫會執行內容的運行手冊步驟的人，才能設定程式碼儲存庫的命令或選擇它的 Runner；只有能讀取 Runner 金鑰的人，才能為其選擇金鑰。** 儲存庫的設定、建置與測試命令以 Runner 的存取權限在你自己的 Runner 上執行。現在，設定、變更或移除這些命令，或選擇儲存庫的 Runner，除了儲存庫本身的權限外，還需要 `ProjectOwner` 、 `ProjectAdmin` 、 `RunbookAdmin` 或 `EditRunbook` ：其他任何人的寫入都會被拒絕，無論是透過 API、Terraform 還是以預設權限執行的工作流程，而且儲存庫設定中的 Runner 卡片對他們是鎖定的。使用自己選擇的金鑰建立 Runner，或變更 Runner 的金鑰，需要 `ProjectOwner` 、 `ProjectAdmin` 或 `RunbookAdmin` ，而且建立 Runner 時只有他們會在回應中收到其金鑰。Runner 為專案執行的命令（Bash 與 kubectl 步驟，以及儲存庫的命令）不再能看到 Runner 自己的 `ONEUPTIME_RUNNER_` 設定。設定這些內容的 API 金鑰或 Terraform 設定現在需要其中一項權限。請參閱 [Code](/docs/ai/ai-agent)。
- **貼到記錄中的私人圖片只對新增它的人，以及能讀取顯示它的記錄的人開啟。** 貼到事件、備註、範本、自訂欄位或監測器的事件設定中的圖片，其位址曾對專案的每個成員開啟該圖片。從 18.1.0 起，它只對新增該圖片的人，以及能讀取專案中顯示該圖片的記錄的成員開啟，並以他們的角色和標籤允許他們讀取該記錄的方式為準：角色只能讀取監測器的成員，不再能透過位址開啟事件的截圖，其他任何人得到的回應都與不存在的圖片相同。不再有任何記錄顯示的圖片（從內文中刪掉，或其記錄已被刪除）只對新增它的人開啟。您的狀態頁顯示的圖片仍像以前一樣對所有人顯示。請參閱 [備註上的附件](/docs/incidents/notes-owners-and-feed#備註上的附件)。
- **從 18.1.0 之後的版本起，在升級推出期間貼上的圖片會在一天後對能讀取其記錄的人開啟。** 在升級推出期間仍在執行的上一個版本的伺服器（在 Kubernetes 上，舊的 Pod 會一直回應，直到每一個都被替換）不會記錄哪些記錄顯示了它儲存的圖片。因此，它儲存的含有新貼上圖片的記錄只會把該圖片顯示給貼上它的人；在 18.1.0 上，直到有人再次儲存該記錄。從 18.1.0 之後的版本起，Workers 會在首次啟動一天後重新讀取自 18.1.0 前不久以來儲存的每筆記錄，每種記錄讀取一次，並記錄每筆記錄顯示的圖片。從那時起，這些圖片會對能讀取該記錄的人開啟，包括上一個版本的伺服器在之前升級到 18.1.0 的推出期間儲存的內容。無需做任何事，但請在那一天之內替換上一個版本的每台伺服器：在 Workers 讀取過某種記錄之後，其中一台伺服器儲存的該種記錄只會把新貼上的圖片顯示給貼上它的人，直到它再次被儲存。
:::

## 從 OneUptime 16 → 17 升級

OneUptime 17 讓 Terraform 和 OpenTofu 只需一次 apply 就能為清單編號。有五個清單按 `order` 編號：狀態頁面的群組和資源、待命策略的上報規則、待命排班的層，以及層中的人員。以前，寫入某一列的 `order` 會移動該列，它經過的列會讓到一旁。Terraform 和 OpenTofu 為清單編號時每列寫入一次，且沒有固定順序，因此 apply 永遠無法收斂：下一次計畫總會顯示新的差異，其中包括使用同一個編號的兩列。現在，寫入 `order` 只放置它自己這一列，而移動一列是一個單獨的請求。請從 16 升級——如果您仍在 15，請先完成 15 → 16。

Terraform 和 OpenTofu 無需任何變更：提供者只傳送有變化的屬性，因此已經發布的提供者版本在伺服器升級後也會收斂。下一次 apply 會把每一列放到設定的編號上，之後的計畫為空。在儀表板中移動列的效果與以前相同。

### 您需要為 17 做什麼

1. **如果 API 指令碼透過寫入某一列的 `order` 來移動它，請改為讓它傳送移動請求。** 對某一列的 `order` 執行 `PUT` 現在只放置該列：它經過的列不再讓到一旁。要移動一列，請傳送帶有 `{ "placeOfId": "<id>" }` 的 `POST /api/<resource>/<id>/move`。該列會佔據所指定列的位置，兩者之間的列會朝被移動列原來所在的方向各移動一位，清單會依新的順序重新編號為 1..n。
2. **如果 API 指令碼在清單中間新增一列，請讓它先建立該列，再移動它。** 以另一列已有的編號建立的列，現在會與那一列共用該編號，而不會把從那裡開始的列往下推。建立該列時不要指定 `order`，這樣它會排在最後一列之後，然後把它移動到它應排在其前面的那一列的位置。

### 17 中的其他變更

這些變更會改變升級後 OneUptime 的行為。如果您透過 API、Terraform 或 OpenTofu 為這些清單編號，或用週期性範本排定維護，請閱讀它們。

:::details 閱讀 17 中的其他變更
- **編號相同的列依其 ID 的順序讀取，編號中的空缺不會改變任何東西。** 清單中的兩列可以在 apply 進行期間共用一個編號，如果設定給了它們同一個編號，則會一直共用；刪除的列現在會留下空缺，而不是讓後面的列往上移。編號相同的群組和資源依其 ID 的順序顯示，層也依這種方式排序，層中的人員也依這種方式輪流待命。待命策略會依 ID 的順序依次呼叫編號相同的兩個級別：在 17 之前，第二個級別從不會被呼叫。策略的下一個級別是目前級別之後的第一個級別，而絕不是編號大一的那個級別。
- **週期性維護範本在時鐘調整時保持其事件的時刻，每月範本保持其在月中的日期。** 範本的下一個事件曾是上一個事件加上固定的毫秒數：一天是 24 小時，一個月是 30.4375 天。因此，在會調整時鐘的時區裡，每天 02:00 的維護時段整個冬季都在 01:00 執行，而每月 1 日的維護時段則移到了 1 月 31 日，然後是 3 月 2 日。現在範本有了時區（**週期性** 步驟中的 **時區**），每個事件都是它的第一個事件在該時區的日曆上按整日、整週、整月或整年推移的結果。新範本預設使用建立者的時區。所有既有範本都會設為 **UTC** ，也就是先前計算其事件所用的時區，因此它們即將到來的每小時、每天或每週的事件都不會移動；每月或每年的範本從下一個事件起，回到第一個事件在月中的日期和時刻。已建立的事件保持原來的時間。請開啟每個時間原本是按會因日光節約時間而調整的時鐘設定的週期性範本，選擇那個時區，並檢查它的下一個事件：此後它的事件會在那裡保持第一個事件的時刻。API 和 Terraform（`timezone`）接受 IANA 時區名稱；建立時未指定時區的範本會採用其建立者個人資料中的時區，由 API 金鑰建立時則採用 UTC，不是時區的名稱會被拒絕。請參閱 [週期性事件](/docs/scheduled-maintenance/templates#週期性事件)。
- **網路站點有了擁有者，`Owned` 範圍也會收窄它們。** 站點的人員和團隊擁有該站點不健康時發出的警示；範圍為 `Owned` 的權限（例如 `ProjectMember`）以前可以變更每個站點，現在只會變更和刪除其人員或其團隊擁有的站點。站點仍會被完整讀取，因此任何站點都可以被選給裝置。請把照顧站點的人設為站點的擁有者：在站點的**擁有者**頁面，或在**站點**清單的**批次動作**中使用**新增擁有者**。請參閱[網路站點](/docs/monitor/network-sites)。
:::

## 從 OneUptime 15 → 16 升級

OneUptime 16 讓它儲存的更多機密對讀取資料庫傾印或備份的人毫無用處，並讓 OneUptime AI 關於私人事件或警示的程式碼工作只對可以讀取該記錄的人可見。探測器、代理程式、收集器、裝置、Webhook 和身分提供者向 OneUptime 出示的金鑰和權杖會被加密，SCIM Bearer 權杖以雜湊值儲存，並且只在建立時顯示。Webhook 地址和 SNMP 憑證也會被加密，Webhook 日誌只保留地址的主機。請從 15 升級——如果您仍在 14，請先完成 14 → 15。

升級會讓您現有的金鑰保持原樣，因此在升級推出期間仍在執行的 15 的伺服器會繼續驗證它們，一天後 Workers 會就地加密或雜湊它們。升級到 16.0.0 會在執行時加密您現有的 Webhook 地址和 SNMP 憑證；從 16.0.0 之後的版本起，升級也會讓它們保持寫入時的原樣，一天後由 Workers 加密。使用它們的探測器、代理程式、裝置、指令碼、Webhook 和身分提供者會繼續運作，無需重新設定任何東西。

### 您需要為 16 做什麼

1. **如果您用 Terraform 或 OpenTofu 管理 OneUptime，請將提供者與伺服器一起升級**（`terraform init -upgrade`：提供者的版本跟隨 OneUptime 的版本）。15 的提供者會向 16 要求 SCIM 連線的 Bearer 權杖，而 16 不再提供它，因此 `terraform plan` 會在每個 `oneuptime_status_page_scim` 上失敗。
2. **從您的 API 指令碼的讀取中移除 16 不再提供的憑證。** 如果讀取的 `select` 指定了 SCIM 連線的 `bearerToken`，該讀取會被拒絕：SCIM Bearer 權杖只會在建立其連線的請求中顯示。通知規則對其 Webhook 的 `webhookUrl` 的讀取（透過 `userWebhook`）也會被拒絕，只具有檢視者或設定檢視者角色的金鑰對網路裝置舊版 `snmpV3Auth` 的讀取也是如此。
3. **請將您的 Runner 與伺服器一起更新。** 早於 16 的 Runner 不會收到關於私人事件或警示的修正拉取請求。
4. **盡快替換每台 15 的伺服器，並且只在一天之內回復版本。** 升級期間仍在執行的 15 的伺服器會拒絕在 16 上建立或重設的金鑰，並把加密的 Webhook 地址或 SNMP 憑證讀成錯誤的值，因此在它被替換之前，使用它們的傳送和輪詢都會失敗。升級一天後，Workers 會加密或雜湊之前儲存的金鑰：若在那之後回復版本，15 將無法讀取它們，因此請逐一重設金鑰，並把新金鑰交給使用舊金鑰的地方。升級到 16.0.0 會在執行時加密所有 Webhook 地址和 SNMP 憑證：無論何時從它回復版本，15 都無法讀取它們，因此請重新輸入它們，或者還原升級前做的備份。從 16.0.0 之後的版本起，升級會讓它們保持寫入時的原樣，並像金鑰一樣在一天後由 Workers 加密。請參閱 [16 中的其他變更](#16-中的其他變更)。

### 16 中的其他變更

這些變更會改變升級後 OneUptime 的行為。如果您使用 SCIM、Webhook、SNMP，或者使用 OneUptime AI 關於私人事件和警示的程式碼工作，請閱讀它們。

:::details 閱讀 16 中的其他變更
- **向 OneUptime 出示的金鑰會被加密，SCIM Bearer 權杖以雜湊值儲存，並且只在建立時顯示。** 探測器、Runner 和 AI 代理程式的金鑰、遙測擷取金鑰、IoT 裝置的機密、監測器的機密金鑰、工作流程和 Runbook 的 Webhook 金鑰、工作流程的郵件金鑰、狀態頁面的嵌入權杖、資料產品的徽章權杖以及訂閱者的取消訂閱權杖以前按原樣儲存，因此資料庫傾印或備份中包含所有這些金鑰。現在每一個都加密儲存，顯示它的頁面仍像以前一樣顯示它。SCIM Bearer 權杖以其雜湊值儲存：新增連線或使用 **重設 Bearer Token** 時只顯示一次，請在那時複製；API 只在建立的回應中傳回它，並拒絕 `select` 指定了 `bearerToken` 的讀取。使用金鑰的任何東西都無需重新設定：探測器、代理程式、收集器、裝置、指令碼、Webhook、徽章和身分提供者都會繼續使用它們現有的金鑰運作。升級會保留每個金鑰的原樣，並新增用於查找它的雜湊值，因此升級期間仍在執行的較早版本的伺服器會繼續檢查金鑰；一天後，Workers 會就地加密或雜湊之前儲存的金鑰。在那一天內建立或重設的金鑰會立即以受保護的形式儲存，較早版本的伺服器會拒絕它，直到該伺服器被取代。在那一天之後回復到較早的版本，較早的版本無法讀取受保護的金鑰：請逐一重設它們，並把新金鑰交給使用舊金鑰的地方。
- **OneUptime AI 關於私人事件或警示的程式碼工作也遵循其擁有者。** 從私人事件或警示的調查或其某個修正啟動的 Code 任務、這些任務的回覆及其拉取請求，以前會列給所有能讀取該儲存庫任務的人。現在只有可以讀取該記錄的人才能讀取，在 Code 的清單、篩選、搜尋和計數中也是如此；記錄被刪除後，只有專案擁有者和專案管理員可以讀取。從私人記錄開啟拉取請求（透過 **開啟修正拉取請求** 或 **向程式碼開啟提取要求**，或為事後分析的行動項目開啟）現在需要與核准它的修正相同的權限，且須透過擁有它的團隊取得，在記錄的頁面上這些按鈕會被鎖定並說明原因。關於私人記錄的修正拉取請求不再引用記錄的標題或調查的分析，因為有權存取該儲存庫的每個人都能讀取它；早於此版本的 Runner 不會收到這樣的修正：請更新你的 Runner。請參閱[私人事件、警示和片段](/docs/permissions/index#私人事件警示和片段)。
- **帶有私人事件或警示的程式碼工作也遵循其擁有者的規則。** 以私人事件或警示為上下文請求的 Code 任務、在回覆中加入了它的任務、事後分析中某個行動項目的任務，以及 OneUptime AI 從私人記錄的 AI 對話或從詢問 AI 中就它提問時開啟的拉取請求，以前所有能讀取該儲存庫的任務和拉取請求的人都能讀取。現在只有能讀取它們所帶的每筆記錄的人才能讀取。升級會根據它們儲存的內容關聯現有的任務和拉取請求，但從詢問 AI 開啟的拉取請求除外，它仍像以前一樣被讀取。私人事件的行動項目發出的請求現在只用編號稱呼該事件。請參閱[私人事件、警示和片段](/docs/permissions/index#私人事件警示和片段)。
- **正式環境審查、聊天開啟的拉取請求和修復顯示也遵循私人記錄的規則。** 在其中某個事件變為私人之前儲存的正式環境審查，現在只向能讀取該事件的人顯示它。OneUptime AI 從聊天中開啟的拉取請求，也帶有聊天逐一開啟或從清單中引用的私人事件和警示。例外的修復、調查的修復拉取請求、追蹤的效能修復、修復對程式碼的拉取請求，以及 AI 洞察或效能剖析中某個函式正在進行的修復，現在會在任務帶有你無法開啟的私人記錄時說明該任務已隱藏，而不是顯示其進展。請參閱[私人事件、警示和片段](/docs/permissions/index#私人事件警示和片段)。
- **Webhook 地址和 SNMP 憑證以加密形式儲存，日誌只按主機保留 Webhook 的地址。** Slack、Microsoft Teams 或 Discord 的 Webhook 在地址中帶有密鑰，SNMP 社群字串或 v3 金鑰可以開啟其所屬的裝置，因此資料庫傾印或備份中保存的都是可以直接使用的值。現在，狀態頁訂閱者的 Slack、Microsoft Teams 和 Webhook 訂閱地址、Webhook 通知方式、OpenStack 專案通知和自訂通知管道的地址、管道的簽署密鑰，以及網路裝置和探索掃描的 SNMP 憑證，都以加密形式儲存。升級到 16.0.0 會在執行時加密你已有的這些值，其後的版本則如下一則所說，在升級一天後加密；每一次通知、輪詢、掃描和匯入都會繼續按原樣使用它們。專案的 Webhook 日誌只保留地址的協定和主機（`https://hooks.slack.com/•••`），升級之前的日誌也是如此；待命日誌用 Webhook 的名稱而不是地址來指明通知發往何處。升級到 16.0.0 時，升級期間仍在執行的舊版伺服器會把加密的地址或憑證讀成錯誤的值，因此在它被替換之前，它的傳送和輪詢都會失敗；它在此期間儲存的值會按原樣儲存，直到下次儲存，或直到 16.0.0 之後的版本將其加密。
- **從 16.0.0 之後的版本起，Webhook 地址和 SNMP 憑證會在升級一天後加密，因此在升級推出期間，15 的伺服器會繼續使用它們。** 從 15 升級到這樣的版本時，升級會讓您現有的值保持寫入時的原樣：在升級推出期間仍在執行的 15 的伺服器（在 Kubernetes 上，遷移執行期間舊的 Pod 仍在回應）會繼續用它們傳送通知和 Webhook，並繼續輪詢裝置。一天後，Workers 會就地加密每一個值，包括那台伺服器在此期間儲存的值，並且對它記入日誌的 Webhook 地址只保留主機。在那一天裡儲存的地址或憑證會立即以加密形式儲存，15 的伺服器在被替換之前無法使用它。在那一天之內回復版本，15 能讀取升級前儲存的每一個地址和憑證；在那之後回復版本，它無法讀取它們：請還原升級前做的備份，或者重新輸入每一個值。在已升級到 16.0.0 的安裝上，16.0.0 在執行時已加密了它們，其後的版本會讓每個已加密的值保持原樣，並由 Workers 加密在 16.0.0 推出期間 15 的伺服器按寫入時的原樣儲存的值。Workers 還會加密在升級到 15 推出期間，14 的伺服器按寫入時的原樣儲存的憑證和自訂網域憑證的私密金鑰。SNMP v3 憑證只在舊的 `snmpV3Auth` 物件中的網路裝置會重新透過 SNMP 走訪，而不再只被 ping：升級到 16.0.0 之後的版本時，會把它們移到裝置的 v3 欄位中，裝置的設定會顯示它們。專案的 Twilio 驗證權杖又可以最多有 500 個字元了：超過大約 350 個字元的權杖曾被拒絕。
- **透過 API 或 Terraform 建立的新待命策略通知規則從「僅重要更新」開始。** 待命策略的 Slack、Microsoft Teams 或 Mattermost 規則只有在其規則頁面上建立時，才從目前待命人員以及何時無人待命開始；透過 API 或 Terraform 建立且未包含 `updatesToPost` 的規則會發布所有更新。現在這類規則同樣從 `["OnCallNow", "NobodyOnCall"]` 開始，未包含 `updatesToPost` 的編輯會保留規則發布的更新，因此從不設定它的 Terraform 設定不會在下次變更時讓規則改為發布所有更新。既有的規則不會改變。若要讓新規則發布所有更新，請傳送 `"updatesToPost": null`。請參閱[待命訊息](/docs/workspace-connections/slack#待命訊息)。
- **傳入請求監測器的背景檢查現在只讀取依原樣送達的請求。** 從 14.0.106 起，傳入請求監測器會把最新請求保留兩份：一份是依原樣送達的請求，由每 30 秒執行一次的檢查重新評估；另一份是概覽、API 與其他所有讀者取得的副本，其中的機密與個人資料已遮蔽。先前檢查會讀取這兩份，這樣在升級期間，早於 14.0.106 的伺服器依原樣只保留了一份的請求，它仍能評估並遮蔽。現在它只讀取依原樣送達的請求，從讀取兩份變為讀取一份，並像以往一樣評估。從 15 升級不需任何操作：自 14.0.106 起的每個版本都會以這兩種方式保留每個請求。
:::

## 從 OneUptime 14 → 15 升級

OneUptime 15 讓它儲存的機密對讀取資料庫傾印或備份的人毫無用處，並讓私人事件、警示和片段只屬於擁有它們的人。主 API 金鑰和專案的 API 金鑰以雜湊值儲存，只在建立時顯示；專案為郵件、聊天應用程式、Webhook 和自訂網域儲存的憑證會被加密，並且無法再讀回。關於私人記錄的呼叫、Runbook 和修正從其擁有者那裡取得權限，工作流程也不再對私人記錄執行操作。請從 14 升級——如果您仍在 13，請先完成 13 → 14。

升級會對您現有的金鑰進行雜湊，並加密您現有的憑證，因此使用它們的指令碼、整合和聊天應用程式無需任何變更即可繼續運作。

### 您需要為 15 做什麼

1. **如果您在管理員儀表板上查看主 API 金鑰，請在升級前複製它。** 從 15 起，該頁面不再顯示金鑰，而建立新金鑰會使舊金鑰失效。保存在密鑰管理工具中的金鑰無需任何操作。
2. **如果您用 Terraform 或 OpenTofu 管理 OneUptime，請將提供者與伺服器一起升級**（`terraform init -upgrade`：提供者的版本跟隨 OneUptime 的版本）。14 的提供者會要求 15 不再提供的憑證，因此 `terraform plan` 會在每個 `oneuptime_smtp_config` 以及狀態頁面、儀表板和表單的網域上失敗，而且提供者會在下一次 refresh 時遺失它所建立的 API 金鑰的 `api_key`。
3. **從您的 API 指令碼的讀取中移除 15 不再提供的憑證。** 如果讀取的 `select` 指定了專案 SMTP 設定的 `password`、`clientSecret`、`amazonSesSecretAccessKey`、`sendgridApiKey`、`mailgunApiKey`、`postmarkServerToken` 或 `resendApiKey`，或者自訂網域的 `customCertificateKey`，該讀取會被拒絕。API 金鑰只會在建立或重設它的請求中顯示。
4. **如果伺服器透過代理伺服器連線到網際網路，請讓代理伺服器能夠連線到您的身分提供者、行事曆、MCP 伺服器和備份儲存空間。** OIDC 單一登入、外部行事曆、MCP 伺服器和備份現在會像伺服器透過 HTTP 進行的其他連線一樣，使用 `HTTPS_PROXY`、`HTTP_PROXY` 或 `ALL_PROXY` 中設定的代理伺服器。請把代理伺服器無法連線的主機，例如您自己網路上的 Keycloak、Exchange 伺服器或 MinIO，列在 `NO_PROXY` 中。請參閱 [其他對外連線](/docs/self-hosted/private-network-access#其他對外連線)。
5. **檢查傳送端傳送純文字的傳入請求監測器的條件。** 15 會把不是 JSON 的 `text/plain` 請求內文讀作文字本身，而 14 把它讀作 `{}`，因此在預設條件下，只要文字包含 `error`，這樣的監測器就會變為離線並開啟一個事件：不只是 `backup failed: error 42`，`0 errors` 也會如此。工作流程的請求內文現在也是該文字。請參閱 [傳送請求內文](/docs/monitor/incoming-request-monitor#傳送請求內文)。
6. **為擁有私人事件、警示和片段的團隊授予其成員呼叫和執行 Runbook 所用的權限，並把工作流程對私人記錄所做的事移到別處。** 關於私人記錄的呼叫、在其上執行 Runbook，以及處理 OneUptime AI 為它提出的修正，現在從擁有它的團隊和被指定為其擁有者的人員那裡取得權限，工作流程步驟也不再查看或變更私人記錄。請參閱 [15 中的其他變更](#15-中的其他變更)。
7. **盡快替換每台 14 的伺服器。** 升級到 15 會就地加密專案為郵件、聊天應用程式和 Webhook 儲存的憑證，以及自訂網域憑證的私密金鑰（從 14.1 之前的 14 版本升級時，還包括伺服器自己的郵件、簡訊和電話憑證；從 14.0.56 之前的版本升級時，還包括專案的 Twilio 驗證權杖）。在此期間仍在執行的 14 的伺服器會把它們讀成錯誤的值，因此在它被替換之前，它傳送的郵件、簡訊、電話、聊天訊息和 Webhook 都會失敗，它提供服務的自訂網域的 HTTPS 也可能失敗：在 Kubernetes 上，舊的 Pod 會一直回應到新的 Pod 就緒，使用 `migrate.hook: true` 時在所有遷移期間也會回應。回復到 14 後，伺服器無法讀取它們：請還原升級前做的備份，或者重新輸入它們。

### 15 中的其他變更

這些變更會改變升級後 OneUptime 的行為。如果您使用主 API 金鑰、專案 API 金鑰或 Terraform，或者使用私人事件、警示和片段，請閱讀它們。

:::details 閱讀 15 中的其他變更
- **主 API 金鑰以雜湊值儲存，並且只在建立時顯示。** 此金鑰擁有所有專案的 root 存取權限，以前按原樣儲存，因此資料庫傾印或備份中包含一個可用的金鑰。現在只儲存它的雜湊值，升級會對你現有的金鑰進行雜湊：使用它的指令碼和整合無需任何變更即可繼續運作。 **管理員儀表板 > 設定 > API 金鑰** 不再顯示金鑰：它只說明是否已設定金鑰， **建立金鑰** 或 **重設金鑰** 會顯示一次新金鑰，請在那時複製。如果你是在該頁面上查看金鑰，而不是將其保存在密鑰管理工具中，請在升級前複製它：升級後， **重設金鑰** 會建立一個新金鑰，舊金鑰隨即失效。新金鑰立即生效， **已啟用** 可將其關閉。API 不再傳回 `masterApiKey`，並拒絕透過它寫入的金鑰。回復到較早的版本後，頁面會顯示金鑰的雜湊值，而它不是金鑰：請在那裡產生一個新金鑰。
- **專案的 API 金鑰以雜湊值儲存，並且每個金鑰只在建立時顯示。** 金鑰以前按原樣儲存，因此資料庫傾印或備份中包含每個專案的可用金鑰。現在只儲存它的雜湊值，升級會對你現有的金鑰進行雜湊：使用這些金鑰登入的指令碼、整合和 Terraform 設定無需任何變更即可繼續運作。 **專案設定 → 進階 → API 金鑰** 會在新金鑰建立或重設時顯示一次，請在那時複製，並在原處顯示每個金鑰的結尾字元。API 不再讀回金鑰：建立的回應會傳回一次金鑰， `POST /api-key/:id/reset-key` 會建立一個新金鑰。如果你用 Terraform 或 OpenTofu 管理 API 金鑰，請將提供者與伺服器一起升級：它會把建立回應中的 `api_key` 保存在 state 中，而較早的提供者會在下一次 refresh 時將其清空；匯入的金鑰和 `oneuptime_api_key` 資料來源一樣，沒有金鑰值。升級期間仍在執行的較早版本的伺服器會在金鑰被雜湊後拒絕它們，直到它被取代。回復到較早的版本後，每個金鑰都會被取代為一個新金鑰，並顯示在它的頁面上：請把它交給使用舊金鑰的地方。
- **針對私人記錄所做的操作也遵循其擁有者，工作流程不會對私人記錄執行操作。** 就私人事件、警示或片段呼叫人員（**執行待命策略**、**立即呼叫**，以及從 Slack、Microsoft Teams、Mattermost 或 OneUptime AI 呼叫）、啟動與之連結的 Runbook 或推進該執行，以及核准、試執行或駁回 OneUptime AI 為它提出的修正，現在與變更該記錄一樣，從擁有它的團隊、被指定為其擁有者的人員，或專案擁有者和專案管理員那裡取得權限。其他任何人都會被拒絕並告知原因，在記錄頁面上這些按鈕會被鎖定並說明原因。它的待命策略執行、Runbook 執行和修正，以及關於它的電子郵件、簡訊、電話、推播通知、WhatsApp、Telegram、Slack 和 Microsoft Teams 訊息、Webhook 和 AI 請求的記錄，現在只有可以讀取它的人才能讀取。工作流程步驟不再查看或變更私人記錄或其所屬內容，工作流程也不再因這樣的記錄而啟動。請為擁有私人記錄的團隊授予其成員應使用的呼叫和 Runbook 權限，並把工作流程對私人記錄所做的事交給某個人，或交給該記錄本身的待命規則和通知規則。請參閱[私人事件、警示和片段](/docs/permissions/index#私人事件警示和片段)。
- **Runbook 執行和修正會隨其事件或警示一起刪除，其他記錄只向可以讀取私人記錄的人顯示它。** 現在刪除事件或警示時，無論以何種方式刪除，除了原本就會刪除的備註、待命策略執行和記錄之外，它的 Runbook 執行和 OneUptime AI 為它提出的修正也會被刪除。升級會刪除先前已經比其事件或警示保留得更久的 Runbook 執行和修正：既不指向事件也不指向警示的每個修正、這些修正啟動的執行，以及由 Runbook 規則或自動修復啟動、且不指向任何事件、警示或維護事件的執行。提及私人事件、警示或片段但不屬於它的記錄，例如 Data Security 問題、安全案件、表單提交或工作階段重播，現在只向可以讀取該記錄的人顯示它的標題和其他欄位。 Runner 為關於私人記錄的 Runbook 執行或修正所執行的命令及其輸出，現在只有可以讀取該記錄的人才能讀取，已刪除修正的命令只有專案擁有者和專案管理員可以讀取。 OneUptime AI 為聊天執行的命令，現在只有提問的人才能讀取；關於私人記錄的調查的命令，只有可以讀取該記錄的人才能讀取。 請參閱[私人事件、警示和片段](/docs/permissions/index#私人事件警示和片段)。
:::

## 從 OneUptime 13 → 14 升級

OneUptime 14 將應用程式分為兩個版本，您拉取的映像檔決定您執行哪一個。**Community Edition**（Apache-2.0，標籤 `release` 和 `<version>`）包含 SAML SSO、OpenID Connect、全域 SSO 和「Require SSO to sign in」。它不包含存放庫的 `ee/` 目錄，因此 SCIM 佈建、團隊合規設定、稽核日誌、管理員儀表板的 **健康狀態** 儀表板以及管理員儀表板的 **查詢主控台** 根本不在該映像檔中。**Enterprise Edition**（標籤 `enterprise-release` 和 `enterprise-<version>`）包含它們，並在執行時檢查 Enterprise 授權，這是 OneUptime 13 從未做過的。單一登入不依賴該授權。

上面的 [Community Edition 與 Enterprise Edition 映像檔](#community-edition-與-enterprise-edition-映像檔) 是這項變更的參考：每個版本包含什麼、每種部署方式要設定什麼，以及授權有什麼作用。本節是升級本身。請從 13 升級——如果您仍在 12，請先完成 12 → 13。

無論哪個版本，都不會刪除任何內容。單一登入在兩個版本中的運作方式相同：您的 SSO 和 OIDC 設定以及「Require SSO to sign in」設定都會原樣保留。您的 SCIM 設定和到目前為止記錄的稽核日誌都保留在資料庫中。Community Edition 只是不提供它們，而無論朝哪個方向切換版本都不需要遷移。

### 您需要做什麼

1. **決定此安裝執行哪個版本。** 如果您使用 SCIM 佈建、團隊合規設定或稽核日誌，或者需要管理員儀表板的 **健康狀態** 儀表板，那就是 Enterprise Edition。否則無需決定：Community Edition 就是您現在使用的版本，它包含 SAML SSO 和 OpenID Connect。
2. **使用 Helm 時，在 values 檔案中設定版本:** `image.type: enterprise-edition`（預設值為 `community-edition`）。不要變更 `image.tag`——chart 會自行加上 `enterprise-` 前綴，因此 `image.tag: release` 會拉取 `oneuptime/app:enterprise-release`。這個值不是新的。如果您已經在使用 `enterprise-edition`，則無需變更：您已經拉取的標籤現在包含 `ee/`。
3. **使用 Docker Compose 時，在 `config.env` 中設定 `APP_TAG=enterprise-release`**（或用 `enterprise-<version>` 固定版本）。`APP_TAG=release` 是 Community 映像檔。這是唯一會讓 13 上的安裝停下來的一項：在 13 上，使用 Compose 的 Enterprise 安裝是 `APP_TAG=release` 加上 `IS_ENTERPRISE_EDITION=true`，而現在這種組合會 **拒絕啟動**，而不是以 SCIM 佈建和稽核日誌記錄被悄悄停止的 Community Edition 身分啟動。只要 `IS_ENTERPRISE_EDITION=true`，`npm run update` 就會替您改寫 `APP_TAG`（`release` 變成 `enterprise-release`，固定的 `13.0.8` 變成 `enterprise-13.0.8`），並輸出它所做的變更。如果您改為手動拉取映像檔，請先自行設定 `APP_TAG`。
4. **在 Enterprise Edition 上啟用授權。** 沒有授權的安裝從其首次啟動 Enterprise Edition 起獲得 14 天的試用期——對升級來說，這一天是您升級的那天，而不是您第一次安裝 OneUptime 的那天。主管理員可以在管理員儀表板的 設定 > 授權 中啟用它；與網路隔離的安裝則使用簽署的權杖啟用。請參閱 [授權](/docs/self-hosted/enterprise#授權)。
5. **如果此安裝將執行 Community Edition，而您的身分提供者透過 SCIM 取消佈建使用者，請在升級前檢查誰擁有存取權。** SCIM 取消佈建會停止，因此您在身分提供者中移除的人會保留他們的 OneUptime 帳戶；除非「Require SSO to sign in」適用於他們，否則任何仍能存取這些帳戶信箱的人都可以透過「忘記密碼」設定密碼並登入。請先移除這些使用者：[從 Enterprise 切換到 Community](/docs/self-hosted/enterprise#從-enterprise-切換到-community)。
6. **如果您使用 Ping、Port 或 SSL 監測器監測 IPv6 位址，請在升級後重新儲存這些監測器。** 在 14 之前儲存的目標可能被截斷儲存——請參閱 [IPv6 的 Ping、Port 和 SSL 監測器](#ipv6-的-pingport-和-ssl-監測器)。
7. **如果 OneUptime AI 會修正您儲存庫中的程式碼，請保持全域 Runner 開啟。** 它現在負責原本由共用 Runner 執行的 AI 程式碼修正，Docker Compose 的 `runner` 服務與 chart 的 `runner` 部署都已不復存在。如果您設定了 `GLOBAL_RUNNER_REPLICAS=0` 或 `globalRunner.enabled: false`，請重新開啟它，或在 Code 中為這些儲存庫[選擇您自己的 Runner](/docs/ai/ai-agent#選擇儲存庫的-runner)。在 Helm 上，請從您的 values 中刪除 `runner:`，並把 `runner.keda` 移到 `globalRunner.keda`。

### 版本：哪些變了，哪些沒變

| | 直到 13 | 從 14 起 |
| --- | --- | --- |
| 企業程式碼 | 在每個映像檔中；由 `IS_ENTERPRISE_EDITION=true` 開啟 | 在 `ee/` 中，且只在 `enterprise-` 映像檔中 |
| Helm 中的選擇器 | `image.type` | `image.type`——未變，但映像檔現在不同了 |
| Compose 中的選擇器 | `IS_ENTERPRISE_EDITION=true` | `APP_TAG=enterprise-release` |
| Enterprise 授權 | 執行時從不檢查 | 啟動時和每天一次檢查 |
| SSO 和 OIDC 端點 | 兩個版本中路徑相同 | 兩個版本中路徑相同，與授權狀態無關 |
| SCIM 端點 | 兩個版本中路徑相同 | Enterprise 上路徑相同；Community 上為 `404` |
| 您的企業設定 | 儲存並套用 | 兩種情況下都儲存，在 Enterprise 上套用 |

會執行一個遷移：在只有一列的 `GlobalConfig` 資料表上新增一個可為 null 的欄位 `enterpriseEditionFirstSeenAt`，因此是即時完成的。沒有 ClickHouse 遷移，不會刪除任何內容，無論朝哪個方向切換版本都不需要遷移。

### Enterprise Edition 上的授權時間軸

- **沒有授權的安裝** 執行 14 天的試用期，從首次啟動 Enterprise Edition 起計算。試用期內所有企業功能都能使用，版本標籤會在試用期結束前發出提醒。試用期用於評估：在正式環境中使用 Enterprise Edition 需要依據 OneUptime Enterprise License 的訂閱。
- **到期的授權** 自到期日起有 30 天的寬限期，期間所有企業功能都能使用，版本標籤會發出提醒。
- **試用期結束後，或寬限期結束後**，直到啟用授權為止：來自您的身分提供者的 SCIM 請求會被拒絕，稽核日誌記錄會停止記錄。企業設定變為唯讀——您仍然可以檢視和刪除它，並重設 SCIM 持有人權杖，這正是處理事件時需要的——管理員儀表板的 Health 儀表板和 Query Console 會被鎖定。
- **不會刪除任何內容，核心監控也從不受影響。** 監測器、警示、事件、待命、狀態頁面和遙測都不受授權限制，登入也一樣：透過 SSO 和 OIDC 登入、「Require SSO to sign in」，以及包括主管理員在內的所有使用者的密碼登入，在任何授權狀態下都一樣運作。啟用授權會使用您已有的設定恢復 SCIM 佈建和稽核日誌記錄，無需重新啟動。
- **您已有的授權金鑰會被接受**，作為「unverified」授權：它的到期日和席次上限來自授權伺服器已經告知此安裝的資訊，並在該到期日之後同樣獲得 30 天的寬限期。今後簽發的授權都經過簽署，由應用程式自行驗證。這次升級不需要新的金鑰。
- **此安裝從未記錄過到期日的金鑰** 在試用期內會繼續運作，而不會停止。授權伺服器分別寫入金鑰和到期日，因此一個安裝可能擁有從未被告知到期日的金鑰。這樣的安裝與沒有授權的安裝完全一樣對待：在從首次啟動 Enterprise Edition 起計算的 14 天試用期內，所有企業功能都能使用；試用期結束後，停止的功能與上面相同。授權處於此狀態時不強制執行席次上限，因為該安裝持有的授權記錄本來就不完整。主管理員在 設定 > 授權 中重新啟用授權，或每日授權同步從 oneuptime.com 取回到期日，都會在無需重新啟動的情況下將其恢復。

完整的狀態表請參閱 [授權到期或缺少時](/docs/self-hosted/enterprise#授權到期或缺少時)。

### Docker Compose：選擇映像檔標籤

```bash
git checkout release # Please make sure you're on release branch.
git pull
npm run update
```

- **只要 `IS_ENTERPRISE_EDITION=true`，`npm run update` 就會移動 `APP_TAG`**，將其改為同一版本的 Enterprise 映像檔，並輸出它所做的變更。它會保留您的註解和引號，不會變更已經是 `enterprise-` 標籤的 `APP_TAG`，第二次執行時不做任何變更。
- **手動拉取映像檔會跳過這一步**，此時應用程式會在啟動時結束，並給出準確說明要設定什麼的錯誤：若要保留 Enterprise Edition，請設定 `APP_TAG=enterprise-<version>`；若要執行 Community Edition，請設定 `IS_ENTERPRISE_EDITION=false`。
- **若要刻意切換到 Community Edition**，請設定 `APP_TAG=release` 和 `IS_ENTERPRISE_EDITION=false`。如果您的身分提供者透過 SCIM 取消佈建使用者，請先閱讀上面的第 5 點。
- 對於這個版本，`config.env` 中無需變更其他任何內容。

### Helm：選擇映像檔類型

```bash
helm repo update
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```

- **已經使用 `image.type: enterprise-edition` 的安裝無需變更任何值。** chart 早已為標籤加上前綴；新的變化是 `enterprise-` 映像檔包含 `ee/`。從這個版本起，會依照上面的時間軸對它套用授權。
- **`image.tag: release` 是預設值**，因此停留在浮動標籤上的 chart 會在下一次升級時轉到 14，無需變更任何值。如果該安裝在 `community-edition` 上設定了 SCIM，請在同一次升級中設定 `image.type: enterprise-edition`。
- **chart 仍然會輸出 `IS_ENTERPRISE_EDITION`**，它由 `image.type` 推導而來，因此兩者永遠不會不一致。它不控制任何東西。在 Community 映像檔上透過 `extraEnv` 將其強制設為 `true`，只會讓應用程式拒絕啟動。永遠不要透過 chart 設定 `ONEUPTIME_EDITION`。
- **chart 的探測器重新遵循 `probes.<key>.allowPrivateNetworkMonitors`**（[#3879](https://github.com/OneUptime/oneuptime/issues/3879)）。除非您設定它，否則什麼都不會改變——預設值仍為 `false`——並且它適用於執行個體上所有專案的監測器，因為 chart 的探測器是全域探測器。無論您設定什麼，回送位址、連結本機位址和 `169.254.169.254` 都保持被封鎖。

### 14 中的其他變更

這些變更會改變升級後 OneUptime 的行為，大多數不需要您做任何事。如果您使用由個別權限組成的自訂角色或 API 金鑰、事件、警示或維護的自訂狀態、Terraform 或 API、SSO，或者 Slack 和 Microsoft Teams 應用程式，或者您的伺服器沒有可用的郵件伺服器，請閱讀它們。

:::details 閱讀 14 中的其他變更
- **OTLP 擷取只在佇列接受批次之後才確認該批次。** 13 先回應 `200`，之後才排入佇列，因此被佇列拒絕的批次會悄悄遺失。14 改為回應 `503` 並附帶 `Telemetry queue unavailable. Please retry.`，gRPC 端點傳回 `UNAVAILABLE`；兩者都可以重試，匯出器也會重試。這適用於日誌、指標、追蹤和效能剖析資料。您無需做任何事，但以前資料會消失的地方，現在能看到匯出器的重試和佇列的背壓——如果您在規劃擷取容量，這一點值得了解。
- **管理員儀表板的 Health 儀表板和 Query Console 需要 Enterprise Edition**，PostgreSQL 和 Valkey 的健康狀態警示也一樣。在 13 中，僅憑 `IS_ENTERPRISE_EDITION=true` 就能使用它們，因此對於曾使用它們的 Community 安裝來說，這是看得見的功能損失。ClickHouse 容量監控及其清理、遷移狀態、全域探測器和支援套件在兩個版本中都有。
- **透過探測器的代理伺服器連線到 IP 位址的 HTTPS 監測器重新可以運作了。** 探測器過去把 IP 當作 TLS 伺服器名稱傳送，而這不是有效的伺服器名稱，Node 會直接拒絕，因此在設定了 `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS` 的全域探測器上，監測 `https://<private IP>` 的監測器會在交握時失敗。現在探測器對 IP 目標省略伺服器名稱，並根據 IP 本身驗證憑證。主機名稱目標不變。
- **`oneuptime` CLI 會回報其真實版本**，`--version` 傳回真實版本而不是預留位置。
- **新的警示或片段從其建立時指定的狀態開始。** API、Terraform（`current_alert_state_id`、`current_incident_state_id`）和工作流程可以像儀表板的 **初始狀態** 欄位那樣，指定警示、警示片段或事件片段開始時的狀態。以前該狀態會被專案的建立狀態取代；設定了它的 Terraform 設定會得到與計畫不同的值。未指定狀態的建立仍從建立狀態開始，其他專案的狀態會被拒絕。請參閱 [新記錄開始時的狀態](/docs/api-reference/api-reference#新記錄的初始狀態)。
- **建立時就已確認或已解決的記錄不會呼叫任何人。** 透過 **初始狀態**、範本的起始狀態、API、Terraform 或工作流程以較後狀態建立的事件、警示或片段，不再執行其待命策略；它的動態會改為說明這一點。以已解決狀態建立的記錄也不再被分組到片段中、被補救、被 OneUptime AI 調查，或獲得 Slack 或 Microsoft Teams 頻道；以已解決狀態建立的事件不會變動其監測器的狀態和監控，也不會啟動 SLA。以已確認狀態建立的記錄會以已回應的狀態啟動其 SLA。在建立狀態下建立的記錄（例如監測器開啟的所有記錄）不變。請參閱 [宣告時已確認或已解決](/docs/incidents/declaring-incidents#宣告時即已確認或已解決)。
- **位於已解決狀態之後的狀態在任何地方都算作已解決。** 處於您放在已解決狀態之後的狀態（例如 **已解決** 下方的 **Closed** 狀態）中的事件、警示或片段，過去在某些地方算作已解決，在另一些地方算作未解決。現在它們都遵循同一條規則：專案的已解決狀態及其之後的每個狀態都是已解決。處於這種狀態的記錄會從 **進行中事件** 和 **進行中警示** 清單及其側邊選單計數、儀表板的事件和警示清單、進行中的片段以及行動應用程式的未解決記錄清單中移除；Slack 和 Microsoft Teams 摘要會將它們算作已解決，狀態頁面時間軸會將這樣的列顯示為已解決。其事件或警示處於這種狀態的監測器或 SLO 消耗速率規則，下次觸發時會開啟一個新的，而過去它會認為舊的仍未解決。將事件直接移到這種狀態會像 **已解決** 一樣解決它，而將其移過 **已解決** 不再重新開啟片段，也不再為該事件啟動新的 SLA。自訂狀態都位於已解決狀態之上的專案不會看到任何變化。請參閱 [進行中事件清單](/docs/incidents/states-and-severities#進行中事件清單)。
- **位於已確認狀態之後的狀態在任何地方都算作已確認。** 處於您放在已確認和已解決狀態之間的狀態（例如 **已確認** 下方的 **Investigating** 狀態）中的事件、警示或片段，已經會停止待命呼叫，但行動應用程式和 Microsoft Teams 仍為其提供 **Acknowledge**，而在該狀態下確認警示或片段（從 Teams、Slack 或待命頁面）會把它移回 **已確認**。現在它們都遵循同一條規則：專案的已確認狀態、其之後的每個狀態以及已解決狀態都算作已確認。這類記錄在任何地方都不再提供 **Acknowledge**，確認它會被拒絕（"... is already acknowledged."）而不是將其移回；為它確認自己呼叫的回應者只是完成該呼叫。將記錄直接移到這種狀態現在會把事件的 SLA 標記為已回應——過去它會保持未回應直到事件解決，可能違反回應目標——並在概覽的確認用時、**Time to Acknowledge** 指標、測量以及 Slack 和 Microsoft Teams 摘要的 MTTA 中算作對它的確認。未經確認就被解決的記錄現在在解決時算作已確認，正如概覽早已顯示的那樣。**已確認** 清單篩選器也會顯示處於這些狀態的記錄，**Time in State** 指標的 `isAcknowledgedState` 屬性對它們為 `true`。自訂狀態都位於已確認狀態之上的專案不會看到任何變化。請參閱 [確認會做什麼](/docs/incidents/states-and-severities#確認會做什麼)。
- **片段依照事件和警示所遵循的規則在狀態間移動。** 事件片段或警示片段過去可以從儀表板的狀態時間軸、Slack、Microsoft Teams、API 或 Terraform 被移回其狀態清單的上方——例如把已解決的片段移回 **已確認**——並且這一移動會傳遞到它的事件或警示。現在，移到依順序位於片段目前狀態之前的狀態會被拒絕，錯誤與事件得到的相同（"Episode cannot transition to Acknowledged state from Resolved state because Acknowledged is before Resolved in the order of incident states."），並且什麼都不會改變。分組規則的 **重新開啟最近解決的片段** 選項仍會重新開啟片段，作為 OneUptime 自己的移動。若要更正誤設的狀態，請像對事件那樣從片段的狀態時間軸中刪除該列；片段會回到其最後剩餘列的狀態，刪除使其解決的那一列會清除其解決時間。片段只會把它的每個事件或警示移到它們自己的狀態會去的地方：已經處於該狀態或更後狀態的，保持不動。
- **寫入記錄的目前狀態也遵循同一規則。** 透過 API 或 Terraform（`currentIncidentStateId`、`currentAlertStateId`、`currentScheduledMaintenanceStateId`）更新事件、警示、片段或維護事件的目前狀態時，如果這會把記錄移回其清單的上方，就會在儲存任何內容之前以同樣的錯誤被拒絕。過去寫入會先到達記錄，然後狀態時間軸才拒絕它，使記錄停留在其時間軸從未有過的狀態。現在寫入事件片段的狀態會將其記錄到片段的狀態時間軸並移動其事件，就像寫入警示片段的狀態早已做到的那樣。設定較早狀態的 Terraform 計畫會在 apply 時失敗；請依順序設定狀態，或用狀態時間軸的一列來變更狀態。
- **Slack 和 Microsoft Teams 中的 Change State 只提供記錄接下來可以進入的狀態。** 處於它能到達的最後一個狀態的記錄會收到回覆"There is no later state to move this incident to."，而不是一個每個選項都會被拒絕的表單。儀表板頁首中的 **將狀態變更為** 選單遵循同一規則。
- **被移回清單上方的維護事件的錯誤現在與其他錯誤的寫法一致:** "Scheduled Maintenance cannot transition to Scheduled state from Ongoing state because Scheduled is before Ongoing in the order of scheduled maintenance states."（過去寫的是 `ScheduledMaintenance` 和 `scheduledMaintenance states`）。比對舊文字的指令碼需要改用新文字。請參閱 [順序是真正的約束](/docs/incidents/states-and-severities#順序是真正的限制而不是顯示偏好)。
- **解決事件只會交還它所持有的監測器。** OneUptime 現在會記錄事件是否持有其監測器的狀態。已經解決過一次又被重新開啟的事件，再次解決時不再把其監測器恢復為正常運作，因此監測器在此期間獲得的狀態——來自其探測器、維護或手動設定——會保留；在事件開啟期間變更其監測器或它為監測器設定的狀態，會讓它再次持有這些監測器。升級前的事件會像以往一樣，在下次解決時交還其監測器。請參閱 [解決會做什麼](/docs/incidents/states-and-severities#解決會做什麼)。
- **事件或警示所屬的片段只能透過片段的成員來設定。** `incidentEpisodeId` 和 `alertEpisodeId`（以及關聯 `incidentEpisode` 和 `alertEpisode`）是唯讀的。API、Terraform（`incident_episode_id`、`alert_episode_id`）、MCP 工具和工作流程過去可以在不把記錄加入片段的情況下寫入它們：片段概覽會因此列出其 **成員** 頁面中沒有的事件或警示，而設定了片段建立的記錄從不會被分組。現在傳送其中之一的建立或更新會被拒絕，並附帶一則指向片段成員的訊息：使用 `POST /api/incident-episode-member`（或 `/api/alert-episode-member`）新增記錄，刪除該成員即可將其移出，片段參照會隨之變化。讀取不變。設定了 `incident_episode_id` 或 `alert_episode_id` 的 Terraform 設定，在您升級提供者後就必須將其移除，因為提供者現在只讀取它們；成員關係由資源 `oneuptime_incident_episode_member` 和 `oneuptime_alert_episode_member` 管理。請參閱 [事件或警示所在的片段](/docs/api-reference/api-reference#事件或警示所在的片段)。
- **新的來電上報規則響鈴 20 秒，而不是 30 秒。** 許多電話會在 30 秒內把未接來電轉到語音信箱，而語音信箱一旦接聽，通話就在那裡結束，不會轉給下一條規則。儀表板的 **響鈴時長（秒）** 欄位、API（`escalateAfterSeconds`）和 Terraform 提供者（`escalate_after_seconds`）現在以 20 開始新規則。已有的規則保留其響鈴時長：升級只變更該欄的預設值。省略 `escalate_after_seconds` 的 Terraform 設定在您升級提供者後，會為它管理的規則計畫 `30 -> 20`；若要保持 30，請設定 `escalate_after_seconds = 30`。請參閱 [來電策略](/docs/on-call/incoming-call-policy)。
- **Slack 和 Microsoft Teams 摘要在時鐘調整時保持其一天中的時間。** 摘要現在有一個時區，其排程依該時鐘讀取。到目前為止它是依 UTC 讀取的，因此在柏林設定為 09:00 的摘要，在恢復冬令時間後會在當地 08:00 送達。升級會為每個現有摘要設定其建立者個人資料中的時區，也就是儀表板為它顯示的時鐘；如果它沒有帶時區的建立者（由 API 金鑰建立），則設定為 UTC，也就是它迄今為止的讀取方式。升級期間下一次傳送不會偏移；從下一次傳送起，偏移了一小時的摘要會回到其第一次摘要的時間，而在 29 日到 31 日傳送的每月摘要不再滑到 28 日。API 和 Terraform（`timezone`）接受 IANA 時區名稱；建立時未指定時區的摘要會採用其建立者個人資料中的時區，由 API 金鑰建立時則採用 UTC，不是時區的名稱會被拒絕。請參閱 [摘要](/docs/workspace-connections/slack#摘要)。
- **事件或警示動態中的「已更新」項目只記錄發生了變化的內容。** 只變更標題後儲存 **事件詳細資訊** 卡片，或者 API 用戶端、工作流程或指令碼把事件或警示原樣寫回，過去都會新增一個項目，重複它所帶的標題、描述、根本原因、補救說明和標籤——同時還會發布到該事件或警示的 Slack 和 Microsoft Teams 頻道——而每次帶有標籤或 **傳送提醒** 開關的寫入，即使什麼都沒變，也會重新開始提醒間隔，因此經常被編輯的事件會不斷延後其提醒。現在每個發生變化的值寫一行，沒有改變任何內容的儲存則什麼都不寫；只有在嚴重性或標籤變化，或切換 **傳送提醒** 時，才會重新套用提醒規則並重新開始間隔。讀起來相同的文字視為相同（不計換行和首尾空白），標籤視為順序無關的同一集合。警示現在也會記錄在其頁面上變更的根本原因——過去除非標題一起變更，否則會遺失——以及被清空的描述、根本原因或補救說明。移除所有標籤會記錄為"All labels removed."。請參閱 [動態記錄什麼](/docs/incidents/notes-owners-and-feed#動態記錄什麼)。
- **維護事件或監測器動態中的「已更新」項目同樣只記錄發生了變化的內容。** 未做任何變更就儲存事件的 **維護詳細資料** 或 **受影響的資源** 卡片或監測器的詳細資訊，或者 API 用戶端、工作流程、Terraform 或指令碼把事件或監測器原樣寫回，過去都會新增一個項目，重複它所帶的標題（監測器的名稱）、時間範圍、描述、提醒、狀態頁面、受影響的資源和標籤——同時還會發布到其 Slack 和 Microsoft Teams 頻道——而每次帶有事件標籤或其 **傳送提醒** 開關的寫入都會重新開始其提醒間隔。現在每個發生變化的值寫一行，沒有改變任何內容的儲存則什麼都不寫；只有在事件的標籤變化或切換 **傳送提醒** 時，才會重新套用其提醒規則。時間只要表示同一時刻就視為相同，無論如何書寫；提醒、狀態頁面、受影響的資源和標籤視為順序無關的同一集合。清空事件的描述、提醒、狀態頁面或標籤，或者監測器的描述或標籤，現在都會被記錄，監測器的名稱、描述和標籤名稱會依輸入原樣顯示，而不是被當作 Markdown 讀取。從 **已排定** 直接移到放在 **進行中** 和 **已結束** 之間的自訂狀態的事件，現在會像 **進行中** 那樣開始：其監測器會轉到它的 **將監測器狀態變更為**，而到目前為止它們會保持原樣。請參閱 [維護事件](/docs/status-pages/subscribers#維護事件)。
- **處於「進行中」之前的自訂狀態的維護事件會準時開始，並作為即將進行的事件列出。** 從 **已排定** 移到放在 **進行中** 之上的自訂狀態（例如"Confirmed"步驟）的維護事件，過去在其 **開始** 時間到達時從未啟動：在有人手動移動它之前，它的監測器不會進入維護狀態，它的擁有者和訂閱者也不會收到通知。它還會從其狀態頁面及其 RSS 和 Atom 訂閱源的即將進行的事件中、從 Microsoft Teams 應用程式的排定維護中消失，事件前發給其訂閱者的提醒也會被捨棄。現在它會像留在 **已排定** 中的事件一樣準時開始，在此之前作為即將進行的事件被列出並傳送提醒。處於這種狀態且開始時間已過的事件會在升級後一分鐘內啟動——如果其 **結束** 時間也已過，則在一分鐘後結束——並像每次開始和結束一樣通知其擁有者和訂閱者；因此在升級前，請推進或刪除每個被遺留的此類事件。放在 **已排定** 之前的自訂狀態——草稿或核准步驟——仍由人來處理，和以前一樣。隨之而來的還有四項較小的變更。事件的每次狀態變化都會立即計算它所涵蓋的網路站台的狀態，即使事件因其目前狀態的項目被從 **狀態時間軸** 中刪除而退回也是如此，而到目前為止退回要等待每五分鐘一次的掃描。事件在 **已完成** 以及放在其後的每個自訂狀態（"Archived"）中都視為已完成：變更提醒規則後不再為它重新安排其擁有者的提醒，Microsoft Teams 在尋找要變成備註的回應時把它視為已關閉，它的動態和狀態頁面時間軸把它標記為已結束。事件的 **測量** 卡片會像其頁首一樣，把處於 **已結束** 之後的自訂狀態的事件視為已結束，而「進入已結束狀態」和「進入已完成狀態」指的是轉入事件已結束或已完成的狀態，因此直接從 **進行中** 完成的事件會在那裡記錄其結束。另外，帶有四個內建旗標中多個旗標的狀態，現在在事件頁首和伺服器上的解讀是一致的。沒有自訂狀態的專案只會看到網路站台和測量方面的變化。請參閱 [維護事件](/docs/status-pages/subscribers#維護事件)。
- **處於「進行中」之後的自訂狀態的維護事件在任何地方都算作進行中。** 從 **進行中** 移到放在 **已結束** 之上的自訂狀態（例如"Verifying"步驟）的維護事件，過去會讓其監測器保持維護狀態，但其他任何地方都不認為它在進行中：其狀態頁面的概覽完全省略它，它涵蓋的網路站台和遙測序列不再被靜音，其監測器上的 SLO 消耗速率警示會觸發，**排定維護** 和 **首頁** 下的 **進行中** 清單、它們的選單徽章以及 **進行中的維護** 圖塊都省略它，Microsoft Teams 應用程式不列出它，並且在其 **結束** 時間到達時沒有任何東西會結束它：在有人移動它之前，它會帶著處於維護狀態的監測器停留在該狀態。現在它們都遵循同一條規則：事件在進行中狀態以及放在 **進行中** 和 **已結束** 之間的每個自訂狀態中都處於進行中。這樣的事件會像進行中的事件一樣在其 **結束** 時間結束，如果 **事件結束時** 已開啟，還會通知其訂閱者，因此在結束時間之後仍停留在"Verifying"的事件會在升級後一分鐘內結束。放在 **已結束** 之後的自訂狀態（"Reviewing"）是已結束的：現在從 **進行中** 或"Verifying"把事件移到那裡，會像 **已結束** 一樣結束它，而到目前為止它的監測器會永遠停留在維護狀態；事件頁首也不再為它提供 **標記為「已結束」** 。放在 **進行中** 之前的狀態仍會等待開始。手動把事件移到會啟動或結束它的自訂狀態，會像 **標記為「進行中」** 或 **標記為「已結束」** 那樣觸發 **通知狀態頁面訂閱者** 。狀態頁面的排定事件頁面及其 RSS 和 Atom 訂閱源也會列出在該頁面的歷史時間範圍之前就已開始的進行中事件。自訂狀態都位於 **進行中** 之前的專案不會看到任何變化。隨之而來的還有三項較小的修正：當事件的提醒規則等待開始時，移動事件的 **開始** 時間會連同其第一個提醒一起移動；移除除監測器之外的最後一個受影響的資源時，會在其動態中記錄為"No other affected resources."；未帶時區寫入的 **開始** 或 **結束** 時間會依 UTC 比較，與其儲存方式一致，因此不以 UTC 執行的伺服器不再記錄並未發生的移動。請參閱 [維護事件](/docs/status-pages/subscribers#維護事件)。
- **原樣再次儲存機密不會改變任何內容。** 監測器機密、工作流程變數、運行手冊機密或憑證、LLM 提供商的 API 金鑰、OIDC 用戶端密碼，以及 OneUptime 加密儲存的其他值，每次儲存都會重新加密，因此原樣回傳其中之一的儲存看起來像是一次變更：它會執行記錄的 **On Update** 工作流程，把記錄推送到開啟的儀表板，並在稽核日誌中新增一個項目。原樣寫回的值現在視為未變更；新值仍會做這三件事，並且仍以加密方式儲存。
- **在 OneUptime Cloud 上，API 金鑰在低於其方案時停止運作，SCIM 只會移除人員。** 專案的 API 金鑰需要 **Growth**，其 SCIM 連線（專案及其狀態頁面的連線）需要 **Scale**。到目前為止，試用期結束或專案轉到較低方案後它們仍會繼續運作。現在，使用專案的某個 API 金鑰發出的每個請求——REST API、Terraform、CLI、使用 API 金鑰連線的 MCP 用戶端——都會以 `402` 和一則說明所需方案的訊息被拒絕，而每個會新增或變更人員或群組的 SCIM 請求都會以 SCIM 錯誤格式的 `402` 被拒絕。SCIM 在每個方案上仍會停用、刪除和移除人員，因此離開的人仍會失去存取權。不會刪除任何內容：一旦專案回到該方案，它們會在一分鐘內依原樣完全恢復運作。方案變更使它們停止時，專案的擁有者會收到一封電子郵件，而已經低於這些方案的專案的擁有者會在這次升級後收到一封電子郵件，說明哪些功能停止了以及如何重新啟用。**專案設定** > **帳單與發票** > **帳單** 會說明較低方案會停止或限制多少個。登入的人員、透過登入連線的 MCP 用戶端、遙測擷取金鑰、探測器金鑰和代理程式金鑰不受影響，自行託管的安裝（沒有方案）不會看到任何變化。請參閱 [低於其方案的 API 金鑰和 SCIM](/docs/api-reference/api-reference#低於其方案時的-api-金鑰和-scim)。
- **以文字形式寫入的開關就是被儲存的開關，不改變任何內容的儲存不會觸發任何東西。** API、Terraform 和工作流程可以用文字或數字傳送開/關欄位：`"true"`、`"yes"`、`"on"`、`"1"` 或 `1` 表示開，`"false"`、`"no"`、`"off"`、`"0"` 或 `0` 表示關。資料庫一直把它們儲存為開或關，但 OneUptime 本身讀取的是文字：以 `"isVisibleOnStatusPage": "true"` 傳送的維護事件會出現在其狀態頁面上，但其圖片仍為私人，因此在那裡無法載入；以 `"isArchived": "false"` 傳送的監測器保持未封存，卻被標記了是誰在何時封存了它。現在，在 OneUptime 讀取它們的每個地方，這些值都是資料庫所儲存的開或關。資料庫無法儲存的值，例如 `"maybe"`、`""` 或 `2`，會以 `400` 和一則指明欄位的訊息（`isEnabled must be true or false.`）被拒絕，而不是伺服器錯誤；這也包括 SLO 消耗速率規則的警示和事件選項的 `""`，過去它會被當作預設值讀取。用記錄已有的值寫回記錄——以關閉傳送的關閉開關、以 0 傳送的 0 計數、順序不同的相同標籤——不再執行其 **On Update** 工作流程，不再傳送即時更新，也不再在稽核日誌中新增項目；真實變更的項目只列出變更了的欄位。工作流程的 **Fields to watch** 現在只感知更新所變更的欄位，並感知這些欄位的每次變更：監聽某個開關的工作流程在該開關被關閉時也會執行，而過去它會錯過這一點。請參閱 [開關](/docs/api-reference/api-reference#開關)。
- **Runner 已從專案設定移到運行手冊。** Runner 現在位於 **運行手冊 → Runner**（`…/runbooks/runners`），Runner 憑證位於 **運行手冊 → Runner → 憑證**（`…/runbooks/runner-credentials`），就在它們為之執行步驟的運行手冊旁邊。舊的 URL `…/settings/runners` 和 `…/settings/runner-credentials` 會重新導向，因此書籤仍然有效。其他一切不變：Runner 保留其 ID、金鑰、能力和權限，並且仍然執行 AI 程式碼修正和 AI 補救指令。早於此版本的 Runner 映像檔仍會在其日誌訊息中寫"Project Settings > Runners"；請將其理解為運行手冊 → Runner。
- **即時更新隨開啟它們的登入一起結束，並要求與每個請求相同的條件。** 開啟的頁面的即時更新——頁首中的計數、即時日誌、AI 聊天——現在會在其登入結束時停止：登出、變更密碼、被封鎖，或 15 分鐘的存取權杖到期時。在權杖到期前一分鐘，頁面會更新其登入並自行重新連線，因此其即時更新會繼續；無法更新的登入會把使用者帶到登入頁面，和以前一樣。要求 SSO 的專案或執行個體只向透過 SSO 登入的頁面提供即時更新，並讓沒有 SSO 登入的頁面去用 SSO 登入，正如其請求早已做到的那樣——包括啟用該要求時已經開啟的頁面。某人的權限變更、被封鎖或失去主管理員角色，會立即到達其開啟的頁面，而且是在每個應用程式伺服器上，而不只是做出變更的那個伺服器：每個應用程式伺服器都會額外保持一個到 Valkey 的連線，訂閱頻道 `oneuptime:realtime:access-changes`。當該頻道無法連線時，伺服器會在 30 秒內跟上權限變化，在一分鐘內跟上封鎖，在存取權杖的 15 分鐘內跟上工作階段或新要求的 SSO 登入。請參閱 [使用者、團隊與權限](/docs/permissions/index)。
- **關閉或刪除專案的 SSO 提供者，會結束它所授予的登入。** 在要求 SSO 的地方，透過被關閉或刪除的 SAML 或 OIDC 提供者登入的人員，必須在下一個請求時重新用 SSO 登入，他們開啟的頁面不再接收即時更新，他們用該登入連線的 MCP 用戶端需要重新連線。重新開啟該提供者不會恢復這些登入，而在升級時已經關閉的提供者視為在升級時關閉。新的憑證或用戶端密碼會讓所有人保持登入。只要專案要求 SSO，在關閉「Require SSO to Sign In」之前，其最後一個提供者以及它所要求的提供者都無法關閉或刪除；當整個伺服器都要求 SSO 時，在另一個提供者開啟之前，專案的最後一個提供者無法關閉或刪除。請參閱 [SSO](/docs/identity/sso#關閉或刪除提供者)。
- **全域 SSO 提供者和狀態頁面 SSO 提供者以同樣的方式結束其登入，而開啟「Require SSO to Sign In」需要一個提供者。** 關閉或刪除全域 SAML 或 OIDC 提供者，會像專案的提供者那樣結束它所授予的登入，重新開啟也不會恢復這些登入；在升級時已經關閉的全域提供者視為在升級時關閉。對全域提供者或其關聯專案的變更，如果會讓要求 SSO 的專案（自己要求，或因為整個伺服器要求）沒有可用於登入的提供者，就會被拒絕，並指出這些專案。為專案或整個伺服器開啟「Require SSO to Sign In」，只要沒有任何提供者能讓人員在那裡登入，就會被拒絕；訊息會說明需要先設定什麼。關閉或刪除狀態頁面的 SSO 或 OIDC 提供者，會讓它登入的私人使用者登出，要求 SSO 的狀態頁面也不再保持以密碼開始的工作階段。只透過 SSO 登入過的私人使用者在升級後需要再登入一次。請參閱 [全域 SSO](/docs/identity/global-sso#關閉或刪除提供者) 和 [狀態頁面](/docs/status-pages/index#sso-與-oidc)。
- **建立專案也遵循 SSO 規則，允許人員登入的變更會立即到達每個應用程式伺服器。** 只要整個伺服器要求透過 SSO 登入，建立專案就需要一個已啟用、能讓人員登入每個專案的全域 SSO 提供者，因為新專案還沒有自己的提供者；沒有它，建立專案會被拒絕，訊息會請伺服器管理員啟用一個。主管理員仍然可以建立專案。在已開啟「Require SSO to Sign In」的情況下建立的專案也有同樣的要求。啟用提供者或全域提供者的關聯、取消全域提供者對其關聯專案的限制，以及為專案或整個伺服器關閉「Require SSO to Sign In」，現在都會立即到達每個應用程式伺服器，就像結束登入的變更早已做到的那樣，而不是等到另一個伺服器的快取回應在一分鐘後過期。只有當同一設定的兩項變更在完全相同的時刻儲存時，應用程式伺服器仍可能需要最多一分鐘才能跟上。請參閱 [SSO](/docs/identity/sso#為專案要求使用-sso) 和 [全域 SSO](/docs/identity/global-sso#強制使用-sso)。
- **再次以開啟狀態儲存「Require SSO to Sign In」會像開啟它時一樣受到檢查。** 傳送開啟狀態的「Require SSO to Sign In」（無論針對專案還是整個伺服器）或指定專案所需提供者的儲存，現在即使該設定已經是這個值也會受到檢查，API、Terraform 以及每次儲存都會傳送全部設定的其他工具就是這樣。只要沒有任何提供者能讓人員在那裡登入，或者專案所需的提供者已關閉，這樣的儲存無論還變更了什麼，都會以開啟它時給出的訊息被拒絕：請先啟用一個提供者，或關閉該設定。關閉它以及清空所需的提供者永遠不會被拒絕。請參閱 [SSO](/docs/identity/sso#為專案要求使用-sso)。
- **即使沒有可用的郵件伺服器，登入頁面也會提供電子郵件登入連結。** 升級後，自行託管伺服器的登入頁面會顯示 **透過電子郵件傳送登入連結**，讓人員可以用電子郵件連結代替密碼登入。沒有可用的郵件伺服器時，伺服器仍會提供此選項，而郵件永遠不會送達。若要將其從頁面上移除，請在 **管理員儀表板 > 設定 > 驗證** 中關閉 **允許使用電子郵件連結登入**。請參閱 [使用電子郵件連結登入](/docs/introduction/your-account#使用電子郵件連結登入)。
- **您無權讀取的記錄不再能被變更或刪除，而依 ID 進行但未命中任何記錄的變更會明確告知。** 來自儀表板、API、Terraform、MCP 工具或工作流程的變更或刪除，現在只會命中呼叫者可以讀取的記錄；透過另一筆記錄讀取的記錄，只能透過呼叫者可以讀取的記錄來命中。OneUptime 提供的角色照常運作：每個可以變更或刪除某類記錄的角色都可以讀取它，警示角色仍能看到其警示關聯到哪些事件，遙測角色仍能讀取指標管線的規則和來源對應，每個人仍能讀取發給自己的通知的日誌。變化的是由個別權限組成的自訂角色和 API 金鑰：
  - 變更或刪除某類記錄的權限需要一個讀取它的權限：沒有讀取事件權限的 `EditProjectIncident` 不會變更任何事件。讀取被限制到某些標籤或某些擁有者的角色，無論其變更或刪除權限有多寬，都只會變更和刪除這些記錄，對讀取的封鎖也會一併取消變更和刪除。
  - 透過另一筆記錄讀取的記錄——事件或警示的備註、狀態頁面的公告和網域、待命策略的上報規則等——需要讀取那筆記錄的權限：沒有讀取事件權限的 `ReadIncidentInternalNote` 現在不會命中任何備註，而過去它會命中每個事件的備註。對讀取事件的帶標籤封鎖，會排除帶有這些標籤的事件的備註。
  - 依 ID 變更或刪除記錄（`PUT` 或 `DELETE /api/<resource>/<id>`，以及路由 `update-item` 和 `delete-item`）在記錄不存在或呼叫者無法讀取時傳回 `404`，在呼叫者可以讀取但不能變更時傳回 `422`。過去刪除會傳回 `200` 卻什麼都不刪，更新在兩種情況下都傳回 `422`。Terraform 在 destroy 期間把 `404` 視為已刪除。

  請為自訂角色或 API 金鑰在每個變更或刪除權限旁邊授予讀取權限，並在備註或公告的權限旁邊授予上層記錄的讀取權限。擁有專案管理員的 API 金鑰現在也能讀取它原本就能變更的專案 SSO 和 OIDC 提供者。請參閱 [變更或刪除您無權讀取的記錄](/docs/api-reference/api-reference#變更或刪除你無權讀取的記錄) 和 [使用者、團隊與權限](/docs/permissions/index)。
- **透過另一筆記錄讀取的記錄，只能在其建立者可以讀取的記錄下建立。** 事件、警示、片段或維護事件的備註、狀態時間軸和動態，狀態頁面的公告、網域、群組和擁有者，待命策略的上報規則，以及其他透過另一筆記錄讀取的記錄，無論從儀表板、API、Terraform 還是 MCP 工具建立，都只能在呼叫者可以讀取的記錄下建立，判斷規則與其讀取遵循的規則相同：呼叫者的讀取權限所及的標籤或擁有者，減去對其讀取的帶標籤封鎖所排除的部分。呼叫者無法讀取的記錄會像不存在一樣被拒絕，傳回指明欄位和 ID 的 `400`，並且不會寫入任何內容。私人的事件、警示或片段只接受其擁有者（直接或透過團隊）以及專案擁有者和專案管理員的這類記錄。公告只會在呼叫者可以讀取的狀態頁面上建立，而且每一個都必須如此；讀取狀態頁面的權限只涵蓋部分狀態頁面的呼叫者，至少要指定一個。OneUptime 提供的角色照常運作，在整個專案中讀取其所建立記錄的上層記錄的自訂角色或 API 金鑰也是如此。變化的是由個別權限組成的那些：沒有讀取事件權限的 `CreateIncidentInternalNote` 現在不會建立任何備註，而過去它可以向任何事件新增備註；`ReadProjectIncident` 被限制到某些標籤或 **擁有** 範圍時，它只會向這些事件新增備註。監測器的狀態歷史遵循同一規則：某人宣告或編輯的事件，會變更該人可以讀取的監測器的狀態，其餘的保持不變。請為自訂角色或 API 金鑰在這些建立權限旁邊授予其所建立記錄的上層記錄的讀取權限。請參閱 [請求所指定的記錄](/docs/api-reference/api-reference#請求所指定的記錄) 和 [使用者、團隊與權限](/docs/permissions/index)。
- **把記錄移到另一筆記錄之下或在清單中新增記錄時，只能使用修改者能讀取的記錄；限定到標籤或「擁有」範圍的建立權限也約束它所建立的記錄。** 移動透過另一筆記錄讀取的記錄的變更——把公告放到更多狀態頁面上、把規則移到另一個服務——遵循建立所遵循的規則：它新增為上層的每筆記錄都必須是呼叫者可以讀取的，否則變更會以指明欄位和 ID 的 `400` 被拒絕，並且不會寫入任何內容。建立或變更所列出的記錄——事件的監測器、警示的服務、維護事件的狀態頁面——在呼叫者擁有讀取該類記錄的權限時遵循該權限，並且無論如何都遵循對其讀取的帶標籤封鎖。變更保留在原處的內容（無論是上層還是清單中的內容）不會再次檢查。限定到標籤的建立權限只會建立帶有其某個標籤的記錄——對於沒有自己標籤的記錄，則是在帶有這種標籤的記錄之下的記錄——除非另一個建立該類記錄的權限涵蓋整個專案；對建立權限的帶標籤封鎖會拒絕帶有其某個標籤的記錄；兩者都會以指明標籤的 `422` 被拒絕。**擁有** 範圍的建立權限只會為某個人建立監測器、狀態頁面或其他有自己擁有者的記錄，此人成為其擁有者；備註也只會建立在該人或其某個團隊擁有的事件上。權限涵蓋整個專案的角色和 API 金鑰照常運作；對於限定到標籤的角色，請在它建立的每筆記錄上帶上其中一個標籤。建立監測器、事件、警示、維護事件、狀態頁面或範本時選擇的擁有者，以及建立待命策略時選擇的第一條上報規則，即使建立者的讀取不涵蓋新記錄，也會為其建立者新增。其新增權限無法涵蓋的選擇——例如限定到新記錄不帶有的標籤——會使建立被拒絕，並且不會儲存任何內容。請參閱 [請求所指定的記錄](/docs/api-reference/api-reference#請求所指定的記錄) 和 [使用者、團隊與權限](/docs/permissions/index)。
- **寫入所指定的單筆記錄，以及對記錄標籤的變更，也遵循呼叫者的權限。** 建立或變更在其自身欄位中指定的單筆記錄——警示的監測器、狀態頁面資源所顯示的監測器、成本預算的服務、運行手冊執行所關聯的事件——無論用哪一個名稱指定，都遵循寫入所列出的記錄所遵循的規則：超出呼叫者讀取該類記錄權限的記錄，或帶有對其讀取的封鎖所排除的標籤的記錄，會以指明欄位和 ID 的 `400` 被拒絕，並且不會寫入任何內容。變更只有在指定另一筆記錄時才檢查這一點。OneUptime 的全域探測器和 AI 代理程式仍對每個專案開放。服務替呼叫者填入的記錄——事件範本新增到從該範本宣告的事件中的監測器、狀態頁面和待命策略——也會以同樣方式檢查，而且在儲存任何內容之前、在事件獲得編號之前進行。對記錄所帶標籤的變更會被限制在呼叫者變更該記錄的權限範圍內：如果該權限限定到標籤，記錄會保留其中一個標籤，而對變更它的帶標籤封鎖會拒絕給它新增封鎖中的某個標籤；兩種情況都會以指明標籤的 `422` 被拒絕。建立權限只涵蓋自己所擁有內容的建立者，會在儲存之後、記錄發生任何其他事情之前立即成為擁有者；如果這一步失敗，記錄會再次被移除，建立會以 `500` 被拒絕。監測器、事件、警示、維護事件及其範本的擁有者，現在像狀態頁面和服務的擁有者一樣，透過它們所擁有的記錄來讀取。權限涵蓋整個專案的角色和 API 金鑰照常運作；對於限定到標籤的自訂角色或 API 金鑰，請授予它讀取其所指定記錄的權限。請參閱 [請求所指定的記錄](/docs/api-reference/api-reference#請求所指定的記錄) 和 [使用者、團隊與權限](/docs/permissions/index)。
- **訂閱、規則的 Run Now、LLM 提供商清單以及 AI 指令計畫的核准所能觸及的範圍，都保持在允許的範圍之內。**
  - 狀態頁面訂閱只指定其自身狀態頁面的資源。在狀態頁面上進行的註冊或變更只指定該頁面所顯示的資源，因此不會指定其監測器已封存的資源；而由團隊、API 金鑰或工作流程進行的建立或變更只指定訂閱者所在頁面的資源；任何其他資源都會像不存在的資源一樣，以指明欄位和 ID 的 `400` 被拒絕。變更只詢問它所新增的資源，因此訂閱會保留它已經指定的內容。在此之前儲存的、指定了其他頁面資源的訂閱保持原樣：它只透過自己頁面的資源得知事件，和以往一樣。
  - 網路的站台指派、裝置標籤和自動匯入規則的 **立即執行** 需要涵蓋整個專案的權限，就像其他所有規則的 **立即執行** 一樣：編輯該規則，以及 `EditNetworkDevice`——對於自動匯入規則則是 `CreateNetworkDevice`，規則帶有監測器範本時還需要 `CreateProjectMonitor`。限定到標籤或所擁有資源的權限會以 `422` 被拒絕；對於每個規則的 **立即執行**，團隊對執行所變更資源的帶標籤封鎖也同樣如此：執行也會變更帶有這些標籤的資源。請為執行規則的角色或 API 金鑰授予這些權限，範圍為專案中的所有資源。
  - LLM 提供商只能由可以讀取專案設定的專案成員讀取（`ProjectOwner`、`ProjectAdmin`、`ProjectMember`、`Viewer`、`SettingsAdmin`、`SettingsMember`、`SettingsViewer` 和 `ReadProjectLlm`）；未登入的請求會得到 `401`。**專案設定 → 人工智慧 → LLM 提供商** 中的全域 LLM 提供商清單會向任何已登入的人顯示其名稱、描述和價格。
  - 核准帶有 SSH 指令的 AI 指令計畫需要讀取運行手冊憑證的權限（`ReadRunbookCredential`，或 `ProjectOwner` 或 `ProjectAdmin`），就像在運行手冊步驟中指定憑證一樣；沒有該權限，核准會以 `422` 被拒絕，並且不會執行任何東西。儲存讓 OneUptime AI 無需詢問就執行其指令的自動補救規則——OneUptime AI 撰寫指令、**無需詢問直接修正** 以及指令允許清單——在儲存會開啟這一點（包括開啟這樣的規則）或新增允許清單模式或 Runner 時，需要同樣的權限。已經以這種方式執行的規則會繼續執行，收窄它們或關閉這一點不需要更多權限。為持有 SSH 憑證的 Runner 開啟 **執行 AI 修復指令** 需要同樣的權限；已經在執行它們的 Runner 會繼續執行。將 `ReadRunbookCredential` 新增到其團隊後，`ProjectMember` 和運行手冊角色就可以核准這樣的計畫。
  請參閱 [讓訂閱者選擇資源和事件類型](/docs/status-pages/subscribers#讓訂閱者自己挑資源與事件類型)、[對現有資源執行規則](/docs/configuration/run-rules-now#開始之前) 和 [使用者、團隊與權限](/docs/permissions/index)。
- **資源的擁有者，以及保存憑證的設定，只有能讀取它們的人才能指定。** 每種資源（待命策略和排班、監測器群組、儀表板、來電策略、工作流程、運行手冊、探測器、主機和叢集、SLO 等）的擁有者，現在都像監測器、狀態頁面和服務的擁有者一樣，透過它們所擁有的資源來列出、讀取、新增和移除：限定到標籤的角色或 API 金鑰能觸及帶有其標籤的資源的擁有者，對讀取資源的帶標籤封鎖會排除其擁有者，而只針對擁有者的權限則觸及不到任何擁有者。來電策略的擁有者現在遵循策略自身的角色（`SettingsAdmin`、`SettingsMember`、`SettingsViewer`），而不是待命角色。指定 SMTP 伺服器、通話和簡訊提供者、運行手冊憑證、SNMP 憑證、視訊通話連線或 API 金鑰的建立或變更——狀態頁面的 SMTP 伺服器或通話和簡訊提供者、來電策略的提供者、Kubernetes 叢集提供給 OneUptime AI 的憑證、網路裝置或站台的 SNMP 憑證、視訊通話的連線、API 金鑰權限的金鑰、運行手冊 SSH 和 Kubernetes 步驟的憑證——需要讀取該類設定的權限，否則會以指明欄位和 ID 的 `400` 被拒絕；保留記錄已指定設定的變更不會被檢查。可以編輯狀態頁面但不能讀取專案的 SMTP 伺服器或通話和簡訊提供者的角色（例如 `StatusPageAdmin`）不再能為狀態頁面選擇它們；運行手冊作者需要 `ReadRunbookCredential` 才能在步驟中指定憑證。搜尋要購買的號碼，以及列出通話和簡訊提供者擁有的號碼，需要對所指定的提供者具有同樣的讀取權限。專案是在哪裡購買的——其經銷商、經銷商方案和授權——只由 OneUptime 設定：傳送 `resellerId`、`resellerPlanId`、`resellerLicenseId` 或其關聯的專案建立，會以指明欄位的 `400` 被拒絕，就像對它們的變更早已如此。請參閱 [請求所指定的記錄](/docs/api-reference/api-reference#請求所指定的記錄) 和 [使用者、團隊與權限](/docs/permissions/index)。
- **新增和移除擁有者遵循 `Owned` 範圍。** 新增和移除資源擁有者的權限（例如 `MonitorAdmin`、`MonitorMember` 或 `ProjectMember`，直接或透過自訂角色授予團隊）若限定為 `Owned` 範圍，現在只會在其成員或其團隊擁有的資源上新增和移除擁有者，無論他們還能讀取多少其他資源。以前它會觸及他們能讀取的所有資源的擁有者。擁有者仍透過資源來讀取，涵蓋整個專案的權限、API 金鑰和工作流程步驟可以新增和移除任何擁有者。對於需要管理並非自己擁有之資源的擁有者的人，請將該權限授予整個專案，或限定於標籤。請參閱 [使用者、團隊與權限](/docs/permissions/index)。
- **每個有擁有者的資源都受 `Owned` 範圍收窄。** 監測器群組、待命排班、警示和事件的片段、來電策略、事件和維護範本、探測器、Runner 和 AI 代理也有擁有者，限定為 `Owned` 範圍的權限（例如 `MonitorAdmin`、`OnCallMember` 或 `ProjectMember`）現在只會變更和刪除其成員或其團隊擁有的那些，也只在這些上面新增和移除擁有者。屬於其中某一項的內容隨之而行：待命排班的層、層中的人員及其共用行事曆連結，來電策略的上報規則，片段的備註、狀態變更和角色成員，以及監測器群組中的監測器。事件和警示無論逐一還是一次多個加入片段，都只能加入此人或其團隊擁有的那些。監測器群組、片段和來電策略此外也只在您擁有時才能讀取；探測器、Runner、AI 代理、待命排班和範本仍會被完整讀取，以便可以選用，只有 Runner 的金鑰僅在您擁有時才顯示。用限定為 `Owned` 範圍的權限建立其中某一項的人會成為它的擁有者；沒有擁有者的那些只能由涵蓋整個專案的權限變更，所以請把您的團隊設為他們負責的那些的擁有者；分組規則開啟的片段會採用該規則的片段擁有者。請參閱 [使用者、團隊與權限](/docs/permissions/index)。
- **每項權限授予和範圍都會收窄其所觸及的內容，而依 ID 讀取您無權讀取的記錄會傳回 `404`。** 同一規則現在也適用於此前尚未涵蓋的地方：
  - 依 ID 讀取一筆記錄（`POST /api/<resource>/<id>/get-item`）時，如果記錄不存在、位於另一個專案中，或是呼叫者無權讀取的記錄，則傳回 `404`——每種情況都給出相同的回答，就像依 ID 變更或刪除早已如此。過去它會傳回 `200` 和空的本文。儀表板會和以前一樣把這樣的記錄顯示為找不到。MCP 工具會以指向清單工具的找不到錯誤進行回應，CLI 以代碼 `3` 結束。Terraform 提供者在重新整理時會把它無法再讀取的資源從其狀態中移除，下一個計畫會再次建立它：請為 Terraform 使用的 API 金鑰授予讀取其所管理的每個資源所需的權限和標籤（請參閱 [疑難排解](/docs/terraform/troubleshooting#資源離開-state下一次-apply-又建立了它)）。
  - 限定到標籤的 **All Operational Resources** 權限（`ReadAllOperationalResources`、`EditAllOperationalResources`、`DeleteAllOperationalResources`）過去無論標籤如何，都會觸及專案的每個監測器、事件、狀態頁面和其他營運資源。現在它觸及帶有其某個標籤的資源，就像每種資源自身限定到相同標籤的權限一樣，而對它的帶標籤封鎖會把帶有這些標籤的資源從它所授予的範圍中去掉。需要所有資源的團隊或 API 金鑰，應以 **全部** 範圍持有該權限。
  - 當角色只能以 **擁有** 範圍讀取事件時，透過事件讀取的記錄——其備註、狀態時間軸、動態等——無論讀取、變更還是刪除，都是由其人員或其團隊所擁有的事件的記錄，而不論這些記錄本身的權限範圍如何。警示、片段、排定維護、監測器、待命策略、狀態頁面以及其他所有被用來讀取其他記錄的記錄也是如此：片段的備註或狀態頁面的公告，過去會觸及每個片段或狀態頁面的備註或公告。
  - 刪除遙測資料——日誌、追蹤、指標、例外、效能剖析和工作階段重播——限於呼叫者既能讀取又能刪除其遙測資料的資源，再減去帶標籤封鎖所排除的資源，並且一次只在一個專案中進行：跨呼叫者所有專案的請求會被拒絕。依 ID 刪除一列但未命中任何內容時傳回 `404`；呼叫者能讀取該列但不能刪除時傳回 `422`。
  - 狀態頁面的 SAML 和 OIDC 登入提供者由 `ProjectOwner`、`ProjectAdmin`、`ProjectMember`、`Viewer` 以及 **Read Status Page SSO** 和 **Read Status Page OIDC** 權限讀取，不再由每個能讀取該狀態頁面的成員讀取。狀態頁面自己的登入頁面不受影響。

  請參閱 [依 ID 讀取一筆記錄](/docs/api-reference/api-reference#依-id-讀取單筆記錄) 和 [使用者、團隊與權限](/docs/permissions/index)。
- **Runbook Member 執行運行手冊，但不建置運行手冊。** `RunbookMember` 過去可以建立和刪除運行手冊、Runner 及其擁有者，儘管不能編輯它們。現在它會開啟運行手冊及其執行並執行它們——啟動執行、完成或跳過其步驟、取消執行——但不建立、變更或刪除其中任何一項：請把 `RunbookAdmin` 授予建置運行手冊的人。角色也只執行其標籤和所擁有範圍所涵蓋的運行手冊，並以該角色自身的授予讀取：過去，限定到某些標籤的 `RunbookMember` 可以從運行手冊頁面、其 API 或透過核准補救建議，執行專案中的每個運行手冊。對於無法執行運行手冊的人，**立即執行** 會被鎖定，並在其工具提示中說明原因。`WorkflowMember` 不再新增或移除工作流程的擁有者。請參閱 [權限](/docs/runbooks/configuration#權限)。
- **帳單角色名副其實。** `BillingViewer` 讀取專案的帳單頁面和記錄——方案和訂閱、發票、用量、餘額、AI 點數、付款方式以及帳單聯絡資訊——並且不變更任何內容。`BillingMember` 還會下載發票並變更帳單聯絡資訊，`BillingAdmin` 做 `BillingMember` 所做的事，並開關簡訊、電話、WhatsApp 和 Telegram。過去，只有 `BillingViewer` 或 `BillingMember` 的團隊或 API 金鑰什麼都讀不到，帳單頁面對擁有者之外的所有人都會失敗。**Manage Billing** 現在也能讀取和支付發票。變更方案、付款方式或餘額以及支付發票，仍然需要 `ProjectOwner` 或 **Manage Billing**：這些按鈕對其他所有人都是鎖定的，並說明誰可以操作。
- **發給擁有者的電子郵件遵循團隊封鎖。** 專案擁有者收到的電子郵件——方案變更、方案導致的停用、AI 限額和點數、餘額不足——會傳送給持有 `ProjectOwner` 的成員，不再傳送給被團隊封鎖該角色的人。待處理的邀請不算成員身分。
- **每個角色的描述都說明該角色做什麼。** 角色選擇器中的描述已與每個角色的權限逐一核對。承諾超出角色實際能力的描述——`SettingsAdmin` 的 API 金鑰、團隊、標籤、SSO 和網域，`TelemetryAdmin` 的管線和擷取金鑰，`MonitorAdmin` 的探測器和機密，`StatusPageAdmin` 的 SSO——現在說明它做什麼；說得太少的描述，例如 `ProjectMember` 的「can view most resources」，現在說明它會變更什麼。沒有其他角色失去它原本能做的任何事：只有上面的 `RunbookMember` 和 `WorkflowMember` 有所減少。**Create Team** 不再提供給 `ProjectMember`、`SettingsAdmin` 和 `SettingsMember`：團隊名稱需要 `ProjectAdmin` 或 **Create Team**，因此它們本來就無法建立團隊。
- **未能完成的 Slack、Microsoft Teams 或 GitHub 連線會在其發起的頁面上說明原因。** 在完成階段失敗的連線——被 Slack 拒絕的權杖交換、失敗的讀取或寫入——可能讓瀏覽器一直等待而沒有任何回應；被拒絕的 Slack 或 GitHub 連線會停在一個簡陋的錯誤頁面上，而 Microsoft Teams 和 GitHub 的連線可能會顯示 Microsoft 或 GitHub 的原始回覆。現在瀏覽器總會回到連線發起的頁面——專案設定或您自己的使用者設定中的 Slack 或 Microsoft Teams、程式碼存放庫中的 GitHub——該頁面會用您的語言說明未連線以及原因，並在旁邊提供連線按鈕。提供者的回覆只會記錄在伺服器日誌中。無法再使用的連結會轉到 `/dashboard/connect-return`，它會在您開啟的專案中開啟提供者的頁面。無需設定：Slack 應用程式、Microsoft 應用程式註冊和 GitHub App 的重新導向 URL 保持不變。請參閱 [Slack](/docs/self-hosted/slack-integration#疑難排解)、[Microsoft Teams](/docs/self-hosted/microsoft-teams-integration#連接未完成) 和 [GitHub](/docs/self-hosted/github-integration#疑難排解)。
- **伺服器管理員在專案內不受任何方案約束。** 在啟用帳單的地方，伺服器管理員透過 API 自身的路由在專案中發出的請求——測試通知、發起 GitHub 連線——過去會受到專案方案的約束，而建立記錄卻從不受約束。現在到處適用同一條規則：在專案中操作的伺服器管理員不受任何方案約束，其他所有人都受專案方案約束。關閉帳單的安裝（自行託管的預設設定）不會看到任何變化。
- **變更狀態只需要狀態時間軸的權限，不需要其他任何權限。** 事件、警示、片段或維護事件透過其狀態時間軸上的新一列變更狀態，監測器也以同樣方式變更狀態，然後記錄會採用新狀態。這第二次寫入過去是以您自己的權限進行的，因此擁有 **Create Incident State Timeline** 但沒有 **Edit Incident** 的自訂角色（或對 **Edit Incident** 有封鎖的團隊）會出現變更被記錄在時間軸上、卻在事件上被拒絕的情況，事件保持舊狀態。現在只要時間軸列被允許，OneUptime 就會自行寫入記錄的狀態，因此這些角色可以變更狀態。如果您曾用對編輯的封鎖來防止某個團隊變更狀態，請改為封鎖狀態時間軸的建立權限。隨變更一起發布的備註仍然需要備註自身的權限。開始後失敗的狀態變更也不再拖住同一記錄的下一次變更：下一次變更會立即進行，而過去它會等待大約十秒，然後在沒有防止兩次變更交錯的鎖定的情況下繼續。請參閱 [變更狀態](/docs/permissions/index#變更狀態)。
- **在宣告事件時確認警示，所需權限與在其他任何地方確認警示相同。** 在勾選了確認警示的核取方塊的情況下從警示宣告事件——API 中的 `acknowledgeAlertsToLink`——過去對它所確認的每個警示都需要 **Edit Alert** 以及 **Create Alert State Timeline**，比在各自頁面上逐一確認同樣的警示要求更多。現在只需要 **Create Alert State Timeline**，並像在警示頁面上一樣受您的標籤、擁有者以及每個警示的隱私限制，因此擁有該權限但沒有 **Edit Alert** 的自訂角色（或對 **Edit Alert** 有封鎖的團隊）會在宣告時確認警示。對 **Create Alert State Timeline** 的封鎖仍會阻止團隊這樣做，內建角色不會看到任何變化。儀表板的核取方塊要求同樣的權限，而 Terraform 不會從警示宣告事件，因此那裡沒有變化。請參閱 [在宣告時確認警示](/docs/incidents/linked-alerts#宣告時確認警示)。
- **來電策略的電話號碼遵循策略的角色。** 查詢號碼——`POST /api/notification/phone-number/search` 和 `/list-owned`——需要讀取來電策略的權限以及讀取通話和簡訊設定的權限，因此 **檢視者** 和 **Settings** 角色現在可以查詢號碼，而只有 **Read Incoming Call Policy** 的自訂角色——過去它會被放行，然後被告知找不到設定——現在會被拒絕，並傳回"Looking up phone numbers needs permission to read incoming call policies and call and SMS settings." 購買、指派和釋出號碼——`/purchase`、`/assign-existing` 和 `/release`——需要編輯來電策略的權限，**設定管理員** 和 **設定成員** 現在在這裡也擁有該權限，就像在策略本身上一樣。團隊對任一權限的不帶標籤的封鎖會取消該權限，而過去它會被忽略。對於 API 會拒絕的任何人，儀表板的 **新增電話號碼** 和 **釋出** 按鈕會保留在畫面上，但處於鎖定狀態。購買號碼仍然從您自己的 Twilio 帳戶扣款，不需要任何帳單權限。Terraform 不管理電話號碼，因此那裡沒有變化。請參閱 [誰可以新增和釋出電話號碼](/docs/on-call/incoming-call-policy#誰可以新增和釋出電話號碼)。
- **Slack 和 Microsoft Teams 表單以使用它們的 OneUptime 成員的身分操作。** Slack 的 `/incident` 和 `/maintenance`、Microsoft Teams 的 `create incident` 和 `create maintenance` 卡片，以及 **Execute On-Call Policy** 選擇器，過去會列出專案的每個嚴重性、監測器、監測器狀態、待命策略和標籤，而 Slack 的 `/incident` 對工作區中的任何人開放，不論是否已連線。現在，聊天帳戶未連線到 OneUptime 的人會被要求連線；無權宣告事件、建立活動或執行策略的人，會在任何表單開啟之前被告知；每個清單只包含該成員可以讀取的內容；提交以成員自己的權限進行：該成員無權讀取的記錄或其他專案的記錄，會像專案中不存在的記錄一樣被拒絕，並且不會建立任何內容。Teams 的監測器和待命策略檢視同樣以該成員的身分讀取，從卡片上報策略需要執行策略的權限。沒有任何專案設定能恢復在沒有連線帳戶的情況下從 Slack 宣告。REST API 和 Terraform 不變。請參閱 [Slack](/docs/workspace-connections/slack#從-slack-建立事件和維護) 和 [Microsoft Teams](/docs/workspace-connections/microsoft-teams#從-microsoft-teams-建立事件和維護)。
- **Slack 和 Microsoft Teams 按鈕以按下它們的 OneUptime 成員的身分操作。** 事件、警示、片段和維護事件上的 **Acknowledge**、**Resolve**、**Change State**、**Mark as Ongoing**、**Mark as Complete**、**Add Note** 和 **Execute On-Call Policy**，以及透過回應從訊息儲存的備註，現在會以成員自己的權限做出儀表板對同一操作所做的變更，並將其記在該成員名下。無權在 OneUptime 中做出該變更的成員、超出其標籤範圍或屬於其他專案的記錄，以及專案方案不包含的變更都會被拒絕，並且不會變更任何內容。Microsoft Teams 的 **Acknowledge** 和 **Resolve** 過去需要編輯事件或警示的權限；與儀表板的狀態面板一樣，它們現在需要變更其狀態的權限（**Create Incident State Timeline**、**Create Alert State Timeline**），因此請檢查只持有兩者之一的自訂角色。**Change State** 只列出該成員可以讀取的狀態。Teams 的 **Escalate** 會為其卡片所涉及的事件、警示或片段執行策略，不涉及其中任何一項的卡片則會收到回覆。執行已封存的待命策略——無論是從記錄的 **執行待命策略** 還是透過 API——不會呼叫任何人，其執行日誌會說明原因，就像使用這樣的策略宣告事件時早已如此。請參閱 [Slack](/docs/workspace-connections/slack#從-slack-處理事件警示和活動) 和 [Microsoft Teams](/docs/workspace-connections/microsoft-teams#從-microsoft-teams-處理事件警示和活動)。
- **Ask AI 的操作以提問者的身分進行。** 從 Ask AI 確認或解決事件或警示、透過待命策略呼叫、執行運行手冊、變更事件的嚴重性、啟動 AI 調查以及向存放庫寫入程式碼，現在會以提問者自己的權限、標籤和擁有者做出儀表板對同一操作所做的變更，並將其記在該人名下。確認和解決過去需要編輯事件或警示的權限；與儀表板的狀態面板一樣，它們現在需要變更其狀態的權限（**Create Incident State Timeline**、**Create Alert State Timeline**）。呼叫過去需要編輯事件的權限，現在需要執行待命策略的權限（**Execute On-Call Policies**）；執行運行手冊過去需要編輯運行手冊的權限，現在需要啟動運行手冊執行的權限（**Create Runbook Execution**），因此請檢查持有舊權限但沒有新權限的自訂角色。被拒絕的操作不會變更任何內容，Ask AI 會說明原因。AI 在 Slack 和 Microsoft Teams 中的回答以及自主 AI 調查都不會執行這些操作。請參閱 [Ask AI](/docs/ai/ask-ai#操作以你的身分執行)。
- **SSH 憑證只能透過可以讀取運行手冊憑證的人，到達執行 OneUptime AI 指令的 Runner。** 使用開啟了 **執行 AI 修復指令** 的 Runner 建立 SSH 運行手冊憑證，或把這樣的 Runner 新增到憑證中，現在需要讀取運行手冊憑證的權限（`ReadRunbookCredential`，或 `ProjectOwner` 或 `ProjectAdmin`），就像為持有 SSH 憑證的 Runner 開啟該開關早已需要的那樣；沒有該權限，儲存會以指明該 Runner 的 `422` 被拒絕。憑證保留升級前指派給它們的 Runner；移除 Runner、使用已有 Runner 儲存憑證以及 Kubernetes 憑證不需要更多權限。沒有該權限的人建立這樣的憑證和開啟該開關，在一個專案中會逐一儲存：等待另一項儲存太久或無法連線到 Valkey 的此類儲存，會以要求稍後重試的 `400` 被拒絕。不變更開關就儲存 Runner——例如編輯其描述——無論由誰儲存，都不會等待，也不需要 Valkey。工作流程的步驟以專案管理員身分操作，但永遠不會借用運行手冊憑證或任何其他保存憑證的設定的讀取權限：會讓 OneUptime AI 的指令使用運行手冊憑證的步驟，或指定 SMTP 伺服器、通話和簡訊提供者、SNMP 憑證、視訊通話連線、API 金鑰或運行手冊憑證的步驟會被拒絕，其執行日誌會說明必須由能讀取它們的人來進行變更。從 14.0.26 到 14.0.31 的升級：這些版本過去詢問的是最後儲存工作流程步驟的人，記錄在工作流程上唯讀的 `lastSavedByUserId` 欄位中。該欄位會在啟動時刪除，API 和 Terraform 不再傳回它，並且無論是誰儲存了工作流程，步驟都會被拒絕。請參閱 [Runbook 憑證已移除](#runbook-憑證已移除) 和 [工作流程步驟可以做什麼](/docs/workflows/configuration#工作流程步驟可以做什麼)。
- **LLM 提供商的其他參數像其 API 金鑰一樣被讀取，其基底 URL 只能由能讀取它們的人變更。** 提供商的 **其他參數** 會隨每個請求傳送給提供商，並可能攜帶權杖或標頭，因此現在像 **API 金鑰** 一樣，只有專案擁有者和專案管理員（`ProjectOwner`、`ProjectAdmin`）才能讀取。其他成員以及持有其角色的 API 金鑰在請求 `additionalParams` 時會得到 `422`；它們可以改為讀取新的唯讀欄位 `hasAdditionalParams`，該欄位說明是否儲存了參數，並在每次讀取時根據參數計算得出。可以編輯提供商的成員仍然可以取代其 API 金鑰和參數。API 金鑰和參數會傳送到提供商的 **基底 URL**，因此現在變更 `baseUrl` 也需要 `ProjectOwner` 或 `ProjectAdmin`；其他任何人都會得到說明誰可以變更它的 `422`。Terraform 提供者和 MCP 伺服器會省略 API 金鑰無權讀取的內容，因此管理 `additional_params` 或 `base_url` 的 Terraform API 金鑰需要 `ProjectOwner` 或 `ProjectAdmin`。每個讀取提供商的人都會讀取其 **基底 URL**，因此請不要在其中放入金鑰和權杖。請參閱 [誰可以檢視提供商](/docs/ai/llm-provider#設定-llm-提供者)。
- **探測器和 AI 代理程式只能由其專案的成員讀取。** 讀取專案的探測器或 AI 代理程式需要可以讀取它們的角色，例如 **檢視者**、**設定檢視者**、**Read Probe** 或 **Read AI Agent**（對於探測器，監測器角色也可以），沒有已登入使用者或 API 金鑰的請求會得到 `401` 的回應。可以讀取、建立或編輯監測器、監測器的探測器、網路裝置、其探索掃描或網路站台的人，可以讀取探測器選擇器所顯示的專案探測器資訊——名稱、描述、圖示、狀態以及新監測器是否以它開始——但不能讀取探測器的金鑰、版本、標籤或封包擷取報告。探測器的金鑰只留給專案擁有者和專案管理員。全域探測器的清單只回應已登入的使用者。
- **更新或刪除要指明其專案。** 已登入使用者對專案記錄的更新或刪除，如果沒有指明任何專案（沒有 `tenantid` 標頭），或者跨其所有專案進行請求（`is-multi-tenant-query` 標頭），會以要求傳入專案 ID 的 `400` 被拒絕。過去這樣的請求會以 `500` 失敗。API 金鑰在其自己的專案中操作，而儀表板和行動應用程式總會隨變更傳送專案，因此兩者都不受影響。請參閱 [變更一次只在一個專案中進行](/docs/api-reference/api-reference#變更一次在一個專案中進行)。
- **應用程式停止等待的資料庫陳述式會被取消。** 當陳述式執行超過 `DATABASE_QUERY_TIMEOUT_MS`（預設 35 秒）時，應用程式現在會在資料庫上取消它，並關閉它執行所在的連線，而不僅僅是放棄它。在 PgBouncer 後面，這樣的陳述式過去會繼續執行，而它所屬的建立可能在第一個請求被告知失敗之後，由使用該連線的下一個請求提交。陳述式執行這麼久的請求現在會再最多等待 5 秒，讓資料庫確認取消，然後像以前一樣失敗。chart 的 PgBouncer 現在會拒絕在其佇列中等待閒置伺服器連線 30 秒的陳述式（`pgbouncer.queryWaitTimeoutSeconds`；PgBouncer 自己的預設值是 120 秒），因此它不會在應用程式放棄之後才開始。如果您執行自己的 PgBouncer 或代管的連線集區端點，請把它的 `query_wait_timeout` 設定得低於 `DATABASE_QUERY_TIMEOUT_MS`，並在應用程式的資料庫角色上保留 `statement_timeout`：它仍會結束取消請求無法到達資料庫的陳述式。對 SSO 登入設定的變更，或對 OneUptime AI 可使用的 Runner 和憑證的變更，如果其寫入被取消，現在會立即歸還其鎖定，而不是讓其他此類變更最多等待一分鐘。
- **保留為預留位置值的 `ENCRYPTION_SECRET` 不再為登入權杖簽章。** `ENCRYPTION_SECRET` 未設定、為 `secret`，或為 `config.example.env` 所設定之 `please-change-this-to-random-value` 的安裝，以往以這個公開的值為其登入權杖簽章。現在，它改以首次啟動時產生並保存在自身資料庫中的隨機金鑰簽章，因此升級後，它會再要求一次那些無法自行續期的登入：SSO，以及狀態頁面或儀表板的密碼。依照 [產生隨機密鑰](/docs/installation/docker-compose#產生隨機密鑰) 設定了自己的 `ENCRYPTION_SECRET` 的安裝不受影響。
- **工作流程的欄位清單有了易懂的名稱，被監看的相關記錄的變更也能被聽到。** **On Update** 觸發器的 **Listen on** 現在叫 **Fields to watch**，**Select Fields** 現在叫 **Fields to pass on**。兩者都從清單中選擇，已儲存的工作流程會保留原有的欄位。監看相關記錄本身的觸發器，例如 `{"currentIncidentState": true}`，以往從不執行，因為更新變更的是記錄的 `currentIncidentStateId`：現在這個 ID 變更時它就會執行，所以請檢查那些一直悄悄閒置的工作流程。**執行工作流程** 除了用 ID，還可以用編號或名稱找到記錄，並把為觸發器輸入的 JSON 當作 JSON 傳送：Manual 觸發器的 **JSON** 會以物件的形式到達，因此後面的步驟不需要 **Text to JSON** 步驟就能讀取其中的欄位。
- **登入 Cookie 留在 HTTPS 上，HTTPS 安裝會告訴瀏覽器留在那裡。** OneUptime 以往設定 Cookie 時不帶 `Secure`，因此透過 HTTPS 登入的瀏覽器，仍會在送往同一位址的任何一般 HTTP 請求中帶上它的工作階段。現在，瀏覽器處於 HTTPS 時 OneUptime 設定的每個 Cookie 都是 `Secure`，而 `HTTP_PROTOCOL=https` 的安裝會為它的 `HOST` 傳送 `Strict-Transport-Security`：看過它的瀏覽器在一年內、在所有連接埠上只透過 HTTPS 存取這個名稱（`HSTS_MAX_AGE_SECONDS`，`config.example.env` 現在列出了它；設為 `0` 會讓瀏覽器忘掉它）。自訂網域上的狀態頁面與儀表板，只要透過 HTTPS 提供，就會得到 `Secure` Cookie，但不會得到 `Strict-Transport-Security`。瀏覽器在升級前已有的 Cookie，會在工作階段續期時或下次登入時被取代。使用 `HTTP_PROTOCOL=https` 時，必須透過 HTTPS 登入：透過一般 HTTP 登入 `HOST` 將不再保持登入狀態。如果前面有你自己的代理，請確認它會傳送 `X-Forwarded-Proto`，Caddy 與 [設定 HTTPS](/docs/installation/docker-compose#設定-https) 中的 Nginx 範例都會傳送。透過一般 HTTP 提供的安裝（`HTTP_PROTOCOL=http`）沒有任何變化。
- **OneUptime 拒絕保留為預留位置值的 `ONEUPTIME_SECRET`。** OneUptime 自身的各項服務以 `ONEUPTIME_SECRET` 向彼此證明某個呼叫來自它們之一，而存放庫為它附帶的值現在無論來自哪個呼叫端都會被拒絕：未設定、`secret`，或 `config.example.env` 中的預留位置值（它們都包含 `please-change-this`）。保留了這類值的安裝，其應用程式與 worker 無須任何變更：它們改以從安裝自身的權杖簽章金鑰衍生出的金鑰相互呼叫。`npm start` 與 `npm run update` 現在會在 `ONEUPTIME_SECRET` 仍為預留位置值時，在 `config.env` 中為它設定一個隨機值。如果你以其他方式啟動容器，或在 Helm 中把 `oneuptimeSecret` 設為預留位置值，而你自己的指令碼會用 `ONEUPTIME_SECRET` 呼叫 OneUptime，請依照 [產生隨機密鑰](/docs/installation/docker-compose#產生隨機密鑰) 所示，為它設定一個較長的隨機值。設定了自己的 `ONEUPTIME_SECRET` 的安裝不受影響。
- **OneUptime 自身的服務只在請求標頭中傳送 `ONEUPTIME_SECRET`，而且只傳給接受它的路由。** 這些路由只從請求標頭 `clusterkey` 讀取它。URL 中帶有它的請求會被拒絕。OneUptime 中沒有任何地方呼叫的路由已被移除：佇列統計與失敗的工作（`GET .../queue/stats`、`GET .../queue/size`、`GET .../queue/failed`），以及待處理的監測器（`GET /monitor/pending-count/...`、`GET /monitor/pending-list/...`）。管理員儀表板中的支援套件會顯示佇列。你的指令碼若帶著 `ONEUPTIME_SECRET` 呼叫某個路由，現在要在 `clusterkey` 請求標頭中傳送它；如果曾把它放進 URL，請在應用程式與每個使用它的服務上更換 `ONEUPTIME_SECRET`。安裝自身的服務無須任何變更，滾動升級期間也是如此。
- **PostgreSQL 只在伺服器本機上回應，新安裝從一開始就有自己的資料庫密碼。** `docker-compose.yml` 過去在伺服器的所有位址上發布 PostgreSQL 的連接埠 5400。現在它只發布在 `127.0.0.1` 上，`npm run backup` 和 `restore.sh` 仍像以前一樣在那裡連到它，開發環境也以同樣的方式發布它的 PostgreSQL、ClickHouse 和 Valkey 連接埠。另一台機器上原本連到連接埠 5400 的程式，現在需要一條 SSH 通道，或是依照 [備份與還原](/docs/installation/docker-compose#備份與還原) 所示發布的私有位址。在新安裝上，如果 `DATABASE_PASSWORD` 仍是 `config.example.env` 中的預留位置，`npm start` 會在 PostgreSQL 建立資料庫之前把它換成一個隨機值。資料庫已經存在的安裝會保留原本的密碼，只要它還是預留位置，`npm start` 就會發出警告：[變更資料庫密碼](/docs/installation/docker-compose#變更資料庫密碼) 說明了如何變更。如果你把 `docker-compose.yml` 中的連接埠那一行註解掉了，`git pull` 會停在這個檔案上：執行 `git checkout docker-compose.yml`，然後再 pull 一次。Helm 安裝沒有任何變化。
- **隨附的 Runner 不再執行存放庫的命令，並且只持有它需要的內容。** Docker Compose（它的 `runner` 服務）與 Helm chart（`runner.enabled`）啟動的 Runner 為每個沒有自己 Runner 的專案處理 AI 程式碼修正。它不再執行程式碼存放庫的設定、建置與測試命令，它的程式碼代理程式也沒有執行命令的工具：修正會被寫好，拉取請求開啟時驗證顯示為略過，由你的存放庫自己的 CI 檢查這次變更。它啟動時也只帶有自己的 OneUptime URL、金鑰與遙測設定，而不是應用程式的整個環境；你透過 `runner.extraEnv` 或 Compose 覆寫檔給它的設定會保留。若要在拉取請求開啟之前建置並測試修正，請執行 [你自己的 Runner](/docs/ai/ai-agent#執行你自己的-runner)：它會像以前一樣驗證修正。你自己安裝的 Runner 不受影響。
- **錯誤的雙重驗證碼按帳戶計算，無論來自哪裡。** 登入的密碼正確後，來自驗證器應用程式的每個錯誤驗證碼都會計入該帳戶，無論從哪個位址或網路輸入：連續 5 個之後，下一個驗證碼在檢查前需要等待，起初 1 分鐘，每輸錯一次等待時間加倍，最長 1 小時。備用代碼有自己獨立的計數，因此應用程式的錯誤驗證碼永遠不會擋住備用代碼，安全金鑰也永遠不會被擋住。等待開始時，帳戶擁有者會收到電子郵件，每天最多一次。驗證碼正確的登入、新密碼，或主管理員重設雙重驗證都會結束等待，錯誤驗證碼會在最後一個之後一天被遺忘。在 5 次以內輸對驗證碼的人不會察覺任何變化。請參閱 [您的帳戶](/docs/introduction/your-account)。
- **全域探測器和內建 Runner 不再使用儲存庫自帶的金鑰進行驗證。** 全域探測器執行安裝中每個專案的監測器，內建 Runner 為每個專案提供 AI 程式碼修正，因此它們出示的金鑰必須是安裝自己的，而絕不能是 OneUptime 儲存庫中公開的值。`REGISTER_PROBE_KEY`（用於註冊全域探測器）、全域探測器自身的金鑰（`GLOBAL_PROBE_1_KEY`、`GLOBAL_PROBE_2_KEY`）以及 Runner 的 `ONEUPTIME_RUNNER_KEY`，現在在未設定、為 `secret` 或為 `config.example.env` 中的佔位值（它們都包含 `please-change-this`）時都會被拒絕。`npm start` 和 `npm run update` 會在它們仍為佔位值時，在 `config.env` 中為每個設定一個隨機值，內建探測器會用新金鑰重新註冊，而不會失去它的監測器。Helm chart 已經為所有這些產生隨機值。如果你以其他方式啟動容器，或在其中一個金鑰仍為佔位值時執行全域探測器或叢集內 Runner，請按照 [產生隨機密鑰](/docs/installation/docker-compose#產生隨機密鑰) 所示將它設為一個較長的隨機值；在此之前，該探測器或 Runner 無法註冊。你自己安裝的、已經有自己金鑰的自訂探測器和 Runner，以及設定了自己金鑰的安裝，都不受影響。
- **探測器、Runner、基礎設施代理程式與 OneUptime 自己的服務只在它們呼叫的伺服器上跟隨重新導向。** 帶有其中任何一個金鑰的請求，只跟隨到同一位址、或到從 `http` 改為 `https` 的同一位址的重新導向，不會跟隨到其他地方：重新導向到另一台伺服器會使請求失敗，錯誤中會寫明那台伺服器。如果你的 OneUptime 位址重新導向到另一個主機名稱，例如從舊網域重新導向到新網域，請把探測器與 Runner 的 `ONEUPTIME_URL`，以及基礎設施代理程式的 `--oneuptime-url`，設為它重新導向到的位址。直接回應的位址，或只是從 `http` 改為 `https` 的位址，不受影響。
- **內建的 ClickHouse 和 Valkey 現在有各自的密碼。** 當 `CLICKHOUSE_PASSWORD` 或 `VALKEY_PASSWORD` 在 `config.env` 中仍是 `config.example.env` 的佔位值時，`npm start` 和 `npm run update` 現在會給它一個隨機值，既有的安裝也是如此。只有當 `CLICKHOUSE_HOST` 或 `VALKEY_HOST` 指向 Docker Compose 執行的 ClickHouse 或 Valkey 時才會這樣做：兩者每次啟動時都會讀取自己的密碼，因此同一次啟動會用新密碼重新建立它們，ClickHouse 會保留其資料。你自己用來登入其中任一者的工具需要 `config.env` 中的新值。你在別處執行的 ClickHouse 或快取的佔位值會保持原樣，`npm start` 會提示這一點。應用程式現在還會在啟動時發出警告：當 `REGISTER_PROBE_KEY` 未設定或是儲存庫自帶的值時，或者某個資料儲存區的密碼是這樣的值時。探測器、Runner 或 AI 代理的金鑰不能再設定為這樣的值，持有這種金鑰的你自己的 Runner 將無法連線，直到你在儀表板中重設其金鑰並把新金鑰交給該 Runner。使用 Helm 和 Altinity operator（`clickhouseOperator.altinity.enabled`）時，新安裝會為 operator 自己的 ClickHouse 使用者設定一個隨機密碼，而不是其 chart 為每個安裝自帶的密碼。既有的安裝會保留其密碼，`helm upgrade` 會說明如何變更。
- **傳入郵件需要你自己的 Webhook 密鑰。** 設定了 `INBOUND_EMAIL_DOMAIN` 之後，只有當 Webhook URL 以 `INBOUND_EMAIL_WEBHOOK_SECRET` 結尾時，OneUptime 才會接收來自 SendGrid 的郵件。只要它為空或是設定指南中的預留位置，每封郵件都會以 `503` 被拒絕，沒有任何郵件能到達 Incoming Email Monitor 或工作流程；應用程式會在啟動時說明這一點，`helm upgrade` 也會。如果 SendGrid 的 Inbound Parse 設定中的 Destination URL 已經以你自己的長隨機值結尾，就把 `INBOUND_EMAIL_WEBHOOK_SECRET` 設為該值；否則先讓該 URL 以一個新值結尾，再把密鑰設為同一個值，如 [設定 OneUptime](/docs/self-hosted/sendgrid-inbound-email#設定-oneuptime) 所示。在 Docker Compose 上，在 `config.env` 中設定它並執行 `npm start`；在 Helm 上，設定 `inboundEmail.webhookSecret` 並執行 `helm upgrade`。SendGrid 會在最多三天內重試被拒絕的郵件，因此在此期間寄出的郵件會在設定好之後到達。已經設定了自己密鑰的安裝不會有任何變化。
- **內建 Runner 以自己的金鑰註冊，不再持有 `ONEUPTIME_SECRET`。** Docker Compose（它的 `runner` 服務）與 Helm chart（`runner.enabled`）啟動的 Runner 現在以自己的 `ONEUPTIME_RUNNER_KEY` 註冊，應用程式也會拿到這個金鑰，因此它的容器不再持有 `ONEUPTIME_SECRET`，也就是 OneUptime 自身各項服務相互呼叫所用的金鑰。`npm run update` 與 `helm upgrade` 會完成這些設定。如果你以其他方式啟動容器，請把 Runner 的 `ONEUPTIME_RUNNER_KEY` 也交給應用程式，在 Runner 上把 `ONEUPTIME_RUNNER_SHARED` 設為 `true`，並從它的環境中移除 `ONEUPTIME_SECRET`。早期版本的 Runner，或仍被提供 `ONEUPTIME_SECRET` 的 Runner，會繼續以它註冊，應用程式會在記錄中提示應當更新該 Runner。
- **全域 Runner 負責 OneUptime AI 的程式碼修正，共用 Runner 已移除。** 內建的全域 Runner，以及主管理員新增的每個全域 Runner，現在都會在每個在 **全域 Runner** 上工作的程式碼儲存庫中工作：也就是在使用全域 Runner 的專案中，Code 裡的 Runner 設定選擇了它的儲存庫，或在沒有預設 Runner 的專案中沒有選擇 Runner 的儲存庫。關閉了全域 Runner 的專案，以及選擇了自己 Runner 的儲存庫，不受影響。在全域 Runner 上，修正從不執行儲存庫自己的設定、建置與測試命令，程式碼代理程式也沒有執行命令的工具：修正會被寫好並開啟供審查，驗證顯示為略過，與之前在共用 Runner 上一樣。你自己的 Runner 仍會建置並測試修正：請參閱[執行你自己的 Runner](/docs/ai/ai-agent#執行你自己的-runner)。全域 Runner 只透過 HTTPS 連到網際網路上的 Git 伺服器；但在自行託管的 OneUptime 上，它可以連到伺服器本身可以連到的私有 Git 伺服器。它仍然從不執行 Bash、SSH 或 kubectl 步驟、OneUptime AI 的命令，或需要憑證的步驟。全域 Runner 只為它接手的那個修正工作：只有在處理該修正期間，它才會取得該修正的詳細資訊及其儲存庫的權杖。在每個 Runner 上，修正為 GitHub 儲存庫取得的權杖現在只能存取那一個儲存庫，而不是 GitHub App 能存取的每個儲存庫，並且修正結束時 Runner 會撤銷它。上面的說明稱為內建 Runner 的那個獨立的共用 Runner 已移除。Docker Compose 不再有 `runner` 服務，也不再使用 `ONEUPTIME_RUNNER_KEY`、`ONEUPTIME_RUNNER_PORT` 或 `ONEUPTIME_RUNNER_ONEUPTIME_URL`：`npm run update` 會刪除舊容器（如果你手動執行 Compose，則由 `docker compose up -d --remove-orphans` 刪除），你可以從 `config.env` 中刪除這三行。Helm chart 不再有 `runner` 部署，並會忽略 `runner.*` 值；它的 schema 仍然接受這些值，以便舊的 values 檔案繼續可用：請從你的 values 中刪除 `runner:`，並把 `runner.keda` 移到欄位相同的 `globalRunner.keda`。仍以共用 Runner 方式啟動（`ONEUPTIME_RUNNER_SHARED` 設為 `true`）的 Runner，現在會在日誌中說明共用 Runner 已移除，然後停止執行：請把它從你的部署中刪除。如果你設定了 `GLOBAL_RUNNER_REPLICAS=0` 或 `globalRunner.enabled: false`，現在這也會停止在 **全域 Runner** 上工作的儲存庫中的 AI 程式碼修正：請重新開啟全域 Runner，或在 Code 中為這些儲存庫選擇你自己的 Runner。管理員儀表板中位於 **設定 → 人工智慧** 下的全域 AI 代理程式頁面已移除：要管理全域 Runner，請依序開啟 **設定** 、 **全域 Runner** 。用該頁面上某個全域 AI 代理程式的 ID 和金鑰啟動的 Runner 不再接收工作，並會說明這一點：請改用全域 Runner 的 ID 和金鑰啟動它。專案在 12.0 之前建立的 AI 代理程式會照常運作。請參閱[全域 Runner](/docs/runbooks/agents#全域-runner)。
- **探測器與 Runner 的錯誤金鑰會被計數。** 一個位址在一刻鐘內，針對同一個探測器、Runner 或 AI 代理程式最多只能送出十個不同的錯誤金鑰，針對 `REGISTER_PROBE_KEY` 最多只能送出十個不同的錯誤值。超過之後，在這一刻鐘結束前，它對該探測器、Runner 或代理程式的請求以及它的註冊都會收到 `429`，即使金鑰正確也一樣。仍在送出重設前舊金鑰的探測器或 Runner，無論呼叫多少次，都只算一個錯誤金鑰，因此永遠不會因此被拒絕。從私有網路位址（也就是內建探測器與 Runner 發起呼叫的地方）送出的金鑰完全不計數，因此在它們旁邊送出的任何內容都無法讓它們被拒絕。
- **每個安裝都會執行自己的全域 Runner。** Docker Compose 中新的 `global-runner` 服務，以及 Helm chart 中的 `globalRunner` 部署，會執行所有未選擇自己 Runner 的專案的 JavaScript 步驟，每個步驟都在只能存取網際網路的沙箱中執行。它持有自己的金鑰 `GLOBAL_RUNNER_KEY`（`npm start` 和 `npm run update` 會為它設定隨機值，chart 也會產生它），不持有伺服器的任何其他東西。選擇了 Runner 的步驟會保留它，而現有的 Runbook 密鑰只有在您開啟其 **全域 Runner 可以使用** 開關後才會交給它。若要關閉它，請在 `config.env` 中設定 `GLOBAL_RUNNER_REPLICAS=0`，或在 chart 中將 `globalRunner.enabled` 設為 `false`。請參閱 [全域 Runner](/docs/runbooks/agents#全域-runner)。
- **Runbook 機密和 Runbook 步驟使用的憑證已成為 Runbook 變數。** Runbook 像工作流程一樣擁有變數：每個 Runbook 都能使用的全域變數位於 **運行手冊 → 設定 → 全域變數** ，Runbook 自己的變數位於其 **設定 → 變數** 。變數是一般值或機密，機密會被加密、無法讀回，並在步驟輸出中被隱藏。每個 Runbook 機密現在都是同名的機密全域變數，保留其值、Runner 和全域 Runner 開關（現在稱為 **全域 Runner 可以使用** ），`{{runbookSecrets.NAME}}` 仍會讀取它。SSH 步驟現在執行 bash 指令碼並用機密變數登入，Kubernetes 步驟現在是 kubectl 步驟，使用 kubeconfig 變數執行由 kubectl 指令組成的指令碼。每個已儲存的步驟都已遷移到這種形式，其憑證保存的內容已複製到機密全域變數中，並且行為保持不變。憑證曾保留在 **運行手冊 → Runner** 下的 **AI Access** 頁面，供 OneUptime AI 自己的指令使用，遷移後的 Kubernetes 步驟也曾保留其憑證和操作，因此早於此版本的 Runner 仍像以前一樣執行它，直到 [Runbook 憑證被移除](#runbook-憑證已移除)。新的 kubectl 步驟，以及指令碼或 kubeconfig 被變更後的遷移步驟，需要此版本的 Runner：較舊的 Runner 會讓這樣的步驟失敗並說明原因，因此請更新您的 Runner。請參閱 [Runbook 變數](/docs/runbooks/variables)。
- **在更多部署中，訪客保留自己的位址。** OneUptime 依訪客連線時所用的位址來計算訪客，用於登入限制、其他依位址的限制以及 IP 允許清單。它的 ingress 現在除了 IPv4 也會監聽 IPv6，並且可以在 `docker-compose.override.yml` 中為 Docker Compose 的網路開啟 IPv6（需要 Docker Engine 27 或更新版本），讓透過 IPv6 來的訪客保留自己的位址，而不是 Docker 轉交時所用的位址。如果入口是同一台伺服器上你自己的反向代理，請只在 `127.0.0.1` 上發布 ingress（`ONEUPTIME_HTTP_PORT=127.0.0.1:8080`），讓訪客只能透過代理連到 OneUptime。只要 ingress 仍在所有位址上發布，`npm start` 就會提示。使用 Helm 時，`nginx.service.externalTrafficPolicy: Local` 會讓每位訪客的位址穿過會傳遞位址的負載平衡器後仍然保留；在未設定之前，`helm install` 和 `helm upgrade` 會提示這一點。**管理員儀表板 → OneUptime 健康狀態** 會在多人從同一個私人網路位址登入時提出提示。在你設定其中某一項之前，網路和 Service 保持不變。nginx 以前對任何值都會拒絕的 `NGINX_LISTEN_OPTIONS` 現在可以使用了。請參閱[訪客位址](/docs/installation/docker-compose#訪客位址)。
- **程式碼儲存庫會選擇自己的 Runner，Runner 不再有 AI 程式碼修復開關。** 儲存庫在程式碼中的設定會選擇 AI 在其中工作所用的 Runner，沒有選擇的儲存庫在其專案使用全域 Runner 時在全域 Runner 上工作。升級會沿用每個專案的選擇：它的儲存庫會選擇它曾開啟 **Runs AI Code Fixes** 的那個 Runner（最近一次有回應的那個），該開關隨即移除。現在 Runner 只認領選擇了它的儲存庫的程式碼工作，也只有它會取得這些儲存庫的權杖；沒有被任何儲存庫選擇的 Runner 不認領任何工作。請參閱 [選擇儲存庫的 Runner](/docs/ai/ai-agent#選擇儲存庫的-runner)。
- **OneUptime AI 可以用任何運行手冊修正，或只用規則允許的運行手冊修正，規則會選擇自己的 Runner。** 自動補救規則不再詢問 **修正方式**：OneUptime AI 透過受影響叢集或主機上的 AI 代理程式修正它所相符的內容，可以執行專案中合適的運行手冊（任何運行手冊，或只執行規則在 **更多欄位** 中指定的 **運行手冊**），並在規則在那裡選擇的 **Runner** 上執行自有指令。沒有規則時，OneUptime AI 也會為每個新事件或警示提出合適的運行手冊，供您核准。以 **修正方式** 為 **運行手冊** 儲存的規則會繼續在每次相符時啟動其運行手冊（**每次都執行**）。Runner 不再有 **執行 AI 修復指令** 開關：為規則或為 Kubernetes 叢集的 AI 存取選擇 Runner，才能讓 OneUptime AI 的指令在其上執行，選擇持有 SSH 憑證的 Runner 需要讀取運行手冊憑證的權限。升級會讓每條規則繼續做它原來做的事：由 AI 撰寫指令且未指定 Runner 的規則，會指定其專案中它執行過的 Runner；如果只有一個，就選擇那個 Runner。任何 Runner 的開關都不會改變，因此繫結到開關關閉的 Runner 的叢集，會在其 AI 代理程式頁面上請您重新選擇該 Runner。請參閱 [哪些事件會被調查和修正](/docs/ai/ai-sre#哪些事件會被調查和修正)。
- **運行手冊步驟會在執行之前要求核准。** 核准開關位於它所攔住的步驟上，即 **在執行此步驟前需要核准** ，而不是前一個步驟上。升級會移動每個運行手冊的核准，讓每個核准停在原本停的位置：某個步驟之後的核准變為下一個步驟之前的核准；後面接著 Manual 步驟的步驟之後的核准，變為該 Manual 步驟本身的停頓；最後一個步驟之後的核准變為末尾的 Manual 步驟 **Approve the result** 。已經開始的執行會按開始時的方式結束。在 API 和 Terraform 中，此開關是 `requireApprovalBeforeRunning`；`requireApproval` 仍然有效，表示該步驟之後的核准，因此開啟它的 Terraform 設定在升級後會規劃一次對 `steps` 的就地更新，套用它不會改變運行手冊的執行方式。請參閱 [失敗處理與核准](/docs/runbooks/authoring#失敗處理與核准)。
- **未選擇 Runner 的程式碼儲存庫跟隨專案的預設 Runner。** 以前，即使專案有預設 Runner，它也在全域 Runner 上工作；GitHub App 匯入的儲存庫從預設 Runner 的副本開始，之後更換預設 Runner 也不會移動它。現在，未選擇的儲存庫在專案的預設 Runner 上工作，並像運行手冊步驟一樣隨預設 Runner 轉移；在沒有預設 Runner 的專案中，它和以前一樣在全域 Runner 上工作。升級會讓每個儲存庫留在原來工作的地方：在已有預設 Runner 的專案中未選擇 Runner 的儲存庫改為選擇 **全域 Runner**，選擇了 Runner 的儲存庫保留它。在 API 和 Terraform 中，`isGlobalRunnerPicked` 表示儲存庫選擇了 **全域 Runner**。參見 [選擇儲存庫的 Runner](/docs/ai/ai-agent#選擇儲存庫的-runner)。
- **當整個伺服器要求使用 SSO 時，登入頁面只提供 SSO，全域提供者也集中到一個頁面。** 當整個伺服器開啟 "Require SSO to Sign In" 時，登入、單一登入和註冊頁面會為每個已啟用的全域 SSO 提供者顯示一個按鈕，沒有密碼、密碼金鑰、Microsoft 登入和註冊。伺服器同樣會拒絕這些方式，包括用密碼登入的指令碼；只有主管理員的密碼或密碼金鑰仍能在 `/accounts/admin-login` 登入。用密碼登入的人要開啟專案，需要用 SSO 登入，而該頁面現在也會提供能讓人登入該專案的全域提供者。在 Admin Dashboard 中，Global SSO 和 Global OIDC 清單合併為設定下的一個單一登入頁面，提供者下方是 "Require SSO to Sign In"，舊位址會開啟這個頁面。請參閱 [全域 SSO](/docs/identity/global-sso#強制使用-sso)。
- **「擁有」範圍的權限只觸及其所屬團隊自己擁有的內容。** 限定為 **擁有** 範圍的團隊權限，過去會觸及執行操作的人或其任一團隊擁有的資源：某人如果同時屬於一個可以變更自己擁有之事件的團隊，以及另一個只能檢視自己擁有之事件的團隊，就連第二個團隊的事件也能變更。現在，每個團隊的「擁有」範圍權限只觸及此人擁有的和該團隊擁有的內容，絕不觸及只由此人另一個團隊擁有的內容——無論是讀取、變更和刪除資源，新增或移除資源的擁有者（因此無法透過這種方式把第一個團隊設為第二個團隊事件的擁有者），從所屬記錄繼承擁有者的備註或其他記錄，還是遙測資料。自訂角色的「擁有」範圍權限觸及被授予該角色的每個團隊擁有的內容。涵蓋整個專案或限定於標籤的權限，以及個人自己擁有的內容，與以前相同。依賴其他團隊擁有權的人，需要把自己的團隊也設為這些資源的擁有者，或者取得涵蓋整個專案的權限。請參閱 [範圍](/docs/permissions/index#範圍一條允許權限能涵蓋多遠)。
- **限定於標籤的團隊權限，無論以什麼範圍儲存，都再次只限於這些標籤。** 範圍欄位是帶著預設值「全部」加入的，因此舊版安裝中限定於標籤的每條權限都被儲存為「全部」，API 或 Terraform 呼叫者帶標籤但不帶範圍寫入的權限也是如此——而每項檢查都把這樣的列讀作涵蓋整個專案，儀表板卻將其顯示為 **僅限帶有特定標籤的資源**。現在它觸及儀表板所顯示的內容：帶有其某個標籤的資源。應觸及所有資源的團隊，需要不帶標籤的該權限。專案擁有者、專案管理員以及 Settings 和帳單角色照舊涵蓋整個專案。
- **刪除標籤會移除只限定於該標籤的權限。** 團隊、API 金鑰或自訂角色的權限，如果其所有標籤都被刪除，標籤消失後本應什麼都觸及不到，但由於沒有剩下任何標籤，它被讀作涵蓋整個專案的權限。現在它會在標籤之前被移除，因此每個人能做的事都保持刪除之前的樣子。仍保留其另一個標籤的權限會保留下來。
- **私人事件、警示或片段只能透過擁有它的團隊來變更。** 某人同時屬於一個可以變更事件的團隊和另一個擁有某個私人事件、但只能檢視它的團隊，就可以透過第一個團隊變更該事件：編輯它、變更其狀態、新增備註、擁有者和角色，以及刪除它，無論是在儀表板、API、批次操作、Slack、Microsoft Teams 還是 OneUptime AI 中。現在，私人記錄只能用擁有它的團隊的權限（每項權限都有各自的範圍和標籤）以及被指定為其擁有者的人的權限來變更；它的備註、擁有者、狀態歷程、角色、連結、片段成員和通話也是如此。它的狀態歷程、公開備註、角色、SLA 和量測值現在也和它的其他部分一樣，只有可以讀取該記錄的人才能讀取。專案擁有者和專案管理員以及工作流程步驟仍可以像以前一樣變更任何私人記錄。擁有私人記錄但沒有任何權限的團隊會讓其成員看到這些記錄，但不能變更其中任何一筆；待處理的邀請也不再顯示團隊的私人記錄。請把成員應使用的權限授予擁有私人記錄的團隊，或把這些成員設為擁有者。請參閱[私人事件、警示和片段](/docs/permissions/index#私人事件警示和片段)。
- 有關移動或收緊的端點，包括 `GET /api/global-config/license` 以及自行託管的安裝不再提供的授權伺服器端點，請參閱上面的 [API 和端點的變更](#api-和端點的變更)。
:::

### 工作流程步驟以專案管理員身分執行

工作流程的 Find、Create、Update 和 Delete 步驟，以及它的 On Create、On Update 和 On Delete 觸發器，過去以 OneUptime 本身的身分執行：不對它們進行任何權限、欄位或方案檢查。現在它們以工作流程所在專案的 **專案管理員** 身分、依專案的方案執行。請參閱 [工作流程步驟可以做什麼](/docs/workflows/configuration#工作流程步驟可以做什麼)。

現有工作流程會發生的變化：

- 建立、變更或刪除團隊、團隊成員、團隊權限、自訂角色或 API 金鑰權限的步驟會被拒絕，無論它要授予什麼，包括 **專案擁有者** 和 **專案管理員**：工作流程步驟不會改變誰能存取專案。這些變更由管理專案團隊和 API 金鑰的人來做。
- 編輯或刪除動態項目、寫入通知日誌、設定 OneUptime 自行維護的值（已驗證的 CNAME、團隊的保護開關、主要事件角色、通知和提醒欄位、目前誰在待命、SLO 的結果、私人使用者的密碼重設權杖……）或把記錄移到另一個上層之下的步驟會被拒絕。完整清單請參閱該頁面。
- 透過傳送 `createdIncidentTemplateId` 從範本宣告事件的 **Create One Incident** 步驟會被拒絕。請改為在該步驟的 **事件範本** 設定中選擇範本，並從其 **JSON Object** 中去掉 `createdIncidentTemplateId`。這樣該步驟就會像儀表板那樣從範本宣告事件——步驟設定的所有內容優先，包括狀態——新增範本的擁有者，並記錄該範本。仍在傳送該欄位的步驟，其執行日誌會指向該設定。請參閱 [從範本宣告事件](/docs/workflows/components#依據範本宣告事件)。
- 選擇探測器或 AI 代理程式由誰建立的步驟會被拒絕。
- 指定 SMTP 伺服器、通話和簡訊提供者、SNMP 憑證、視訊通話連線、API 金鑰或運行手冊憑證的步驟會被拒絕——例如設定狀態頁面 SMTP 伺服器的步驟，或向 API 金鑰授予權限的步驟。步驟永遠不會借用保存憑證的設定的讀取權限：必須由能讀取它們的人進行該變更。保留記錄已指定的設定或將其清空的步驟不會被拒絕。
- 在 OneUptime Cloud 上，建立或變更專案方案不包含的內容的步驟會被拒絕，並說明所需的方案，就像儀表板一樣。
- Update 步驟不再寫入專案：記錄會留在它所在的專案中，和以前一樣。

被拒絕的步驟會走其 **錯誤** 輸出，不做出被拒絕的變更，其執行日誌會指明該步驟和原因（Create Many 步驟會在被拒絕的記錄處停止，保留它之前建立的記錄）。升級後，請查看工作流程的 **執行記錄**，找出被拒絕的步驟。

不變的方面：API、Terraform 和 MCP 伺服器早已對其呼叫者執行這些檢查，現在仍然如此，因此它們沒有任何變化。與其他系統通訊的工作流程步驟（API、電子郵件、聊天、Custom Code、AI）不受影響。誰可以編輯或執行工作流程也沒有變化。

稽核日誌現在會記錄工作流程步驟所做的變更，並以工作流程當時的名稱指明該工作流程。過去它們是系統事件，只有在開啟 **儲存系統事件** 時才會記錄。稽核日誌的兩個新欄位 `workflowId` 和 `workflowName` 會在啟動時新增；升級前寫入的項目讀起來與以前相同。

Slack 和 Microsoft Teams 操作同樣受專案方案約束：在不包含待命功能的方案上從聊天中透過待命策略呼叫，會被拒絕並說明所需的方案，就像在儀表板中一樣。

### IPv6 的 Ping、Port 和 SSL 監測器

貼上時帶有前後空白的 Ping 或 Port 目標——從 looking glass 或路由器設定中複製位址時就會這樣——過去會被截斷儲存：`2001:518:2800:9::2 ` 會變成主機 `2001` 和連接埠 `518`。兩部分都是合法的，因此不會有任何失敗，也不顯示錯誤；監測器只是在監測一個沒有人輸入過的主機。IPv4 位址從未受到影響，因為其中沒有可以拆分的冒號。14 修正了解析問題，同時修正了 macOS 和 FreeBSD 探測器上的 IPv6 Ping 監測器立即且永久失敗（並被回報為真實故障）的問題，以及 IPv6 SSL 監測器以 `ENOTFOUND` 失敗的問題。

已儲存的目標沒有遷移，因此 **請在升級後重新開啟每個 IPv6 的 Ping、Port 和 SSL 監測器並再次儲存**，並檢查它顯示的目標。預計在 macOS 或 FreeBSD 探測器上一直失敗的監測器會開始回報真實情況，這可能會解決事件，也可能引發新的事件。

### 日誌與追蹤依屬性值搜尋時使用索引

依屬性值篩選的日誌與追蹤（例如 `@http.route:/orders` 或在分面側欄中點選的值）過去會讀取時間範圍內每一行日誌或每個 span 的屬性。在繁忙的安裝中，跨越幾個小時或更長時間的搜尋可能會在 45 秒的查詢限制處停止。14 為日誌表與 span 表的屬性值新增了索引，因此這類搜尋只會讀取表中可能包含該值的部分。清單、圖表、分面計數與匯出會傳回與以前相同的結果，只是更快。

對少數資料列才有的值幫助最大，例如請求路徑，或使用者、租用戶、訂單、工作階段的 ID。大多數資料列都有的值（例如 `GET`）提升不大，萬用字元、包含、排除、比較與 `@k:*` 讀取的資料量與以前相同。

無需任何操作。啟動時，OneUptime 會在不重寫 `LogItemV3` 與 `SpanItemV3` 的情況下為它們新增索引，並在新的日誌與 span 到達時為其建立索引。之後，ClickHouse 會在背景為既有的日誌與 span 建立索引，與資料擷取和搜尋同時進行：它會把每一列的屬性讀取一次，工作量大約相當於對所保留的全部資料做一次搜尋。較早的日期會在它處理到時變快。索引會讓這兩張表增大幾個百分點，在我們的測量中為 4%。

如需追蹤背景建立索引的進度，請在 `clickhouse-client` 中執行以下陳述式。它會列出仍在建立索引的每張表以及剩餘的資料部分數；索引建立完成後不會傳回任何資料列：

```sql
SELECT table, parts_to_do
FROM system.mutations
WHERE command LIKE '%idx_attribute_values%'
  AND NOT is_done;
```

如果建立索引拖慢了非常大的安裝，請停止它（`oneuptime` 是預設的叢集名稱）：

```sql
KILL MUTATION ON CLUSTER 'oneuptime'
WHERE command LIKE '%idx_attribute_values%';
```

此後，它尚未處理到的日期會照常搜尋，直到再次合併或過期。

### Kubernetes 代理程式 chart：Kubernetes AI 代理程式

`kubernetes-agent` chart 現在預設執行 **Kubernetes AI 代理程式**：一個小型的唯讀 Pod（`component=ai-agent`，映像檔 `oneuptime/agent`），讓 OneUptime AI 在調查該叢集上的事件或警示時可以執行 `kubectl`。它取代了 `aiAccess.enabled=true` 安裝的叢集內 Runner。它與 OneUptime 12 中停用的 AI Agent 無關（[如果您執行過獨立的 AI Agent](#如果您執行過獨立的-ai-agent)）。

- **請先升級 OneUptime 伺服器，再升級 chart。** AI 代理程式需要較舊伺服器所沒有的 API。面對這樣的伺服器，它會記錄"This OneUptime server does not have the Kubernetes AI agent API"並每 5 分鐘重試一次——而 chart 升級已經移除了舊的叢集內 Runner。在您能夠升級伺服器之前，請安裝與之相符的 chart 版本（`--version <your OneUptime version>`）。
- **如果您的升級會等待，請鏡像該映像檔，或選擇不啟用代理程式。** chart 升級會新增一個拉取 `docker.io/oneuptime/agent` 的 Pod。如果您的節點透過鏡像登錄或映像檔允許清單拉取映像檔，並且您使用 `--wait` 或 `--atomic`、Terraform 或 Flux 進行升級，請鏡像該映像檔並設定 `aiAgent.image.repository`（私人登錄還需設定 `aiAgent.imagePullSecrets`），或者傳入 `--set aiAgent.enabled=false`。否則 Pod 永遠不會就緒，升級會逾時，而 `--atomic` 會回復整個發行。
- **`aiAccess` 設定會延續。** 寫入權限、命名空間清單、節點操作開關和 `aiAccess.extraEnv` 會一直生效，直到您設定相應的 `aiAgent.*` 值，而該值始終優先。`aiAccess.enabled=false` 不會關閉 AI 代理程式——`--set aiAgent.enabled=false` 才會——`aiAccess.image` 和 `aiAccess.resources` 不會延續。
- **叢集的 AI 設定會保留**，伺服器升級會做兩處變更：有人解除繫結或刪除了其 Runner（叢集內 Runner 或其他任何 Runner）的叢集，會以關閉 kubectl 存取的狀態開始；而專案從未開啟 **Enable AI Command Execution** 的叢集上的 **自動** 或 **略過核准**，會變為 **請求核准**。
- **若要降級 chart，請使用 `helm rollback`**，而不是 `helm upgrade --version <older version>`：較舊 chart 的 schema 會拒絕儲存在發行中的 `aiAgent` 值。在升級後一週內，回復會恢復叢集內 Runner，一旦 AI 代理程式停止，它會自行重新連線。在那之後，OneUptime 可能已經移除了舊的 Runner，回復後的 Runner 不會被使用，直到您透過 API 或 Terraform 再次將其繫結到叢集（叢集的 **AI Access Runner**；專案擁有者、專案管理員或 **Edit AI Rule** 可以執行此操作），或者再次升級 chart。

```bash
helm repo update
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set aiAgent.enabled=true
```

如果您的發行名稱和命名空間不同，請使用您自己的。Kubernetes 代理程式頁面上的 [升級代理程式](/docs/telemetry/kubernetes-agent#升級代理程式) 有詳細說明，[AI SRE – 叢集存取](/docs/ai/ai-sre#叢集存取讓-oneuptime-ai-執行-kubectl) 解釋了代理程式可以做什麼，以及如何讓它修正它發現的問題。

### AI 可以做什麼由 AI 代理程式設定

Kubernetes 叢集或基礎架構資源上的調查和修正，現在是 AI 代理程式自身的設定——chart 的 `aiAgent.investigation` 和 `aiAgent.fixes`，或資源 AI 代理程式執行處的 `ONEUPTIME_AI_INVESTIGATION` 和 `ONEUPTIME_AI_FIXES`。代理程式回報它們，OneUptime 套用它們，AI 代理程式頁面以唯讀方式顯示它們：**變更** 會顯示每個選項的指令，而不是儲存任何內容。

- **您選擇的設定會保留。** 有人在其 AI 代理程式頁面上選擇過 AI 設定的叢集或資源，會一直保留這些設定，直到其代理程式的組態指定它們。早於此版本的代理程式或 chart 不回報任何內容，頁面會像以前一樣設定它們。
- **指定了這些設定的組態優先。** 此時 OneUptime 會拒絕在其他任何地方——AI 代理程式頁面、API、Terraform——進行的變更，直到組態不再指定它們。指令允許清單留在頁面上。
- **尚未選擇任何內容：使用代理程式的預設值。** 調查開啟，修正在代理程式具有寫入權限時為 **請求核准**，否則為 **關閉**。
- 透過您繫結的 Runner 執行 AI 指令的叢集，會在頁面上保留其設定。

[AI SRE – 叢集存取](/docs/ai/ai-sre#叢集存取讓-oneuptime-ai-執行-kubectl) 和 [基礎架構 AI 代理程式](/docs/ai/infrastructure-ai-agents#ai-可以做什麼由代理程式設定) 中有這些指令。

### Runbook 憑證已移除

**運行手冊 → Runner** 下的 **AI Access** 頁面已刪除，它保存的 Runbook 憑證也隨之刪除。OneUptime AI 自己的指令曾透過這些憑證經 SSH 存取伺服器，或從叢集外的 Runner 存取 Kubernetes 叢集。主機和 Kubernetes 叢集現在都有自己的 AI 代理程式，它們以自己的存取權限執行 OneUptime AI 的指令，而 Runbook 步驟使用 [Runbook 變數](/docs/runbooks/variables) 登入。

升級後的變化：

- **憑證會被刪除。** 仍引用憑證的 Runbook 步驟會先遷移到機密 Runbook 變數，方式與遷移到變數時遷移其他步驟相同，並照常執行。無法遷移的憑證（例如伺服器已無法解密其金鑰）會被保留，升級記錄會指出是哪一個以及原因。先前遷移的 Kubernetes 步驟不再為較舊的 Runner 保留憑證或操作：每個 kubectl 步驟都需要 14.0.79 或更新版本的 Runner。
- **OneUptime AI 不再執行任何 SSH 指令。** 包含 SSH 指令的計畫不再被核准，升級前已排入佇列的指令會失敗並說明原因。主機透過其 [AI 代理程式](/docs/ai/infrastructure-ai-agents) 修復，或透過 SSH 步驟使用變數登入的 Runbook 修復。
- **繫結到叢集外 Runner 的叢集會被解除繫結。** OneUptime AI 透過該叢集的 Kubernetes AI 代理程式存取它，該代理程式由 Kubernetes 代理程式 chart 安裝，其 AI 設定與其他任何叢集一樣遵循該代理程式的設定。仍繫結到先前叢集內 Runner 的叢集會保留該繫結，直到升級 chart。
- **四項 Runbook Credential 權限會被移除。** 每個擁有它們的團隊、API 金鑰和自訂角色都會失去這些權限，它們擁有的其他內容不變。
- **API 和 Terraform。** `RunbookCredential` 和 Terraform 資源 `oneuptime_runbook_credential` 已移除，Kubernetes 叢集的 `aiAccessCredentialId`（`ai_access_credential_id`）也已移除。為 Runbook 步驟指定 `credentialId` 的儲存會被拒絕：請將該步驟寫成使用變數登入的指令碼。

**AI Access** 頁面的舊位址會開啟 **運行手冊 → Runner** 。

### 啟用 AI 是唯一的 AI 開關

**專案設定 → 人工智慧 → AI 功能** 過去有三個開關。**Enable Auto-Remediation** 和 **Enable AI Command Execution (for Runners)** 已經移除：只要 **啟用 AI** 處於開啟狀態，自動補救和 Runner 上的 AI 指令就會執行。關閉 **啟用 AI** 會讓它們與其他所有 AI 功能一起停止，包括不使用 AI 而啟動運行手冊的自動補救規則。因此，已經關閉 **啟用 AI** 的專案在升級後會停止執行這些規則；若要保留它們，請開啟 **啟用 AI**。

這兩個開關過去會攔住一些修正。為了在它們消失後不會有任何東西在沒有人參與的情況下開始變更您的系統，伺服器升級會把這些修正改為先詢問：

- 在曾關閉 **Enable Auto-Remediation** 的專案中，**Full Auto** 規則會變為 **建議**，設定為 **自動** 或 **略過核准** 的叢集和資源會變為 **請求核准**。
- 在從未開啟 **Enable AI Command Execution** 的專案中，讓 AI 撰寫指令的 **Full Auto** 規則會變為 **建議**。AI 透過您繫結到它的 Runner（使用 Kubernetes 憑證）存取的 Kubernetes 叢集，會從 **自動** 或 **略過核准** 變為 **請求核准**。透過 Kubernetes AI 代理程式存取的叢集會保留其模式，資源也一樣：它們從來不需要那個開關。

不會關閉任何東西。被其中一個開關壓住的規則、叢集和資源會開始提出修正，每個修正仍然等待人來處理。若要讓專案不進行自動補救，請關閉 **啟用 AI**，或關閉 **自動修正新事件** 和 **自動修正新警示**（事件或警示 → 人工智慧 → 設定；請參閱 [修正新事件和警示有自己的開關](#修正新事件和警示有自己的開關)）。設定了 `enableAutoRemediation` 或 `enableAiCommandExecution`（Terraform 中為 `enable_auto_remediation` 或 `enable_ai_command_execution`）的 API 用戶端和 Terraform 設定應停止設定它們。

### 新專案開始時所有 AI 功能都已開啟

升級後建立的專案開始時所有 AI 功能都已開啟，而不僅僅是事件和警示的自動調查：事後分析草稿（事件 → 人工智慧 → 設定），以及帶有修正拉取請求和預期拒絕例外自動封存的 AI Insights（人工智慧 → 洞察 → 設定）。OneUptime AI 為事件和警示開啟的拉取請求屬於修正的一部分，而修正開始時是關閉的；請參閱 [拉取請求開關已移到自動補救規則中](#拉取請求開關已移到自動補救規則中)。

已存在的專案保留其現有設定；升級不會開啟任何東西。開啟也不意味著正在執行：每個功能仍然需要 LLM 提供商（在 OneUptime Cloud 上還需要 AI 點數），而開啟拉取請求的功能還需要已連線的存放庫和具備程式碼修正能力的 Runner。可以在各自的設定頁面上關閉其中任何一個，或用 **啟用 AI** 關閉全部。

透過 API 建立並將其中某個欄位設為 `false` 的專案，會保持該功能關閉。Terraform 提供者對這些屬性的預設值仍為 `false`，因此用 Terraform 建立的專案開始時這些功能是關閉的，除非其設定將它們設為 `true`。

### AI 預設沒有限制

AI 自行完成的工作的每項限制現在都是選用的，沒有人設定的限制不會生效。現有專案如果把其中某項設定留空，過去會得到一個預設值，現在則沒有限制：

| 設定 | 以前 | 現在 |
| --- | --- | --- |
| **需調查的最低嚴重程度**（警示） | 專案最高的兩個嚴重性等級 | 所有嚴重性 |
| **重新調查冷卻時間（分鐘）**（事件和警示） | 30 分鐘 | 沒有冷卻時間：每個事件和警示都會被調查 |
| **同時進行的事件調查上限**、**同時進行的警示調查上限** | 3，您設定的值被限制在 1–25 | 沒有限制：每次調查都會立即開始 |
| **事件 AI 修正工作每日上限**、**警示 AI 修正工作每日上限** | 每個 UTC 日 25 個 | 沒有限制 |
| 事件和警示之外的 AI 工作：洞察分類，以及針對例外、洞察和效能的修正任務 | 同時 3 次執行，每個 UTC 日 25 個修正任務 | 沒有限制 |
| **開啟中修正 Pull Request 的上限**（存放庫的 **設定** 頁面） | 5 | 沒有上限 |

專案已經設定的值會原樣保留，不會遷移任何內容。它們照常運作，只是並行上限不再被限制在 25：它可以是 1 及以上的任何數字。調查只會在有上限的通道中排隊等待空閒位置，排隊的調查仍會在 30 分鐘後過期。0 仍會在原來暫停的地方暫停：每日修正任務限制為 0 會暫停該通道的修正任務，**開啟中修正 Pull Request 的上限** 為 0 會阻止該存放庫上的 AI 修正拉取請求。冷卻時間仍被限制為最多 1440 分鐘（一天）。

若要保留舊的限制，請自行設定：在 **事件 → 人工智慧 → 設定** 和 **警示 → 人工智慧 → 設定** 上設定 **需調查的最低嚴重程度**、冷卻時間、並行上限和每日修正任務限制，並在每個存放庫的 **設定** 頁面上設定 **開啟中修正 Pull Request 的上限**。事件和警示之外的 AI 工作沒有對應的設定，因此會在沒有這些限制的情況下執行。**事件 AI 權杖每日上限** 和 **警示 AI 權杖每日上限**（0 仍會暫停該通道）以及調查時間限制沒有變化：它們預設本來就未設定，也就是沒有限制。

事件和警示的側邊選單中的 AI 頁面也有變化。每個選單的 **人工智慧** 區段緊跟在 **片段** 之後，在您開啟之前處於摺疊狀態，其中包含 OneUptime AI 針對該類訊號所做的一切：新增的 **洞察** 和 **日誌**，然後是 **設定**（原先名為 **調查** 的頁面）以及 **自動補救規則**（原先名為 **補救** 的頁面）。它們的位址從 `…/settings/ai` 和 `…/settings/auto-remediation-rules` 移到了 `…/ai/settings` 和 `…/ai/auto-remediation-rules`。舊位址會開啟新頁面，因此書籤仍然有效。

### AI 執行現在只受時間上限限制

OneUptime AI 的一次執行過去會在固定次數時停止，例如調查為 100 次模型呼叫和 300 次工具呼叫，程式碼任務為 40 次模型呼叫和 100,000 個輸出 token。這些限制已經取消：一次執行現在依工作需要進行呼叫，最長 120 分鐘。未設定時間限制的調查過去沒有任何時間限制，現在也會在 120 分鐘時停止。迴圈偵測仍會停止原地打轉的調查或回答，您也可以停止任何執行。

對於現有專案，一個難題現在可能比以前需要更多呼叫，因而消耗更多 token，在 OneUptime Cloud 上還會消耗更多 AI 點數；專案的每日限制仍然限制每天的用量。要讓每次執行受到更嚴格的限制，請在 **專案設定 → 人工智慧 → AI 功能** 中的 **更多設定** 下設定 **每次執行的模型呼叫數**、**每次執行的工具呼叫數**、**每次執行的 Token 數** 或 **每次執行的時間上限（分鐘）**。達到其中之一的執行會用它發現的內容作答，並說明是哪項限制讓它停止。沒有任何遷移：此前沒有專案擁有這些設定。

此版本之前的 Runner 仍會在 40 次模型呼叫和 100,000 個輸出 token 時停止程式碼任務；升級它即可取消這些限制。

### AI Logs 為每日 AI 限制新增索引

專案的每日 AI 限制（**專案設定 → 人工智慧 → AI 功能 → 更多設定**）以及事件和警示的每日權杖限制，會在每次 AI 呼叫前彙總當天的 AI Logs。到目前為止，這會讀取專案曾經寫入的每筆 AI Log，而自行託管的安裝會保留全部記錄。升級會在 AI Logs（`LlmLog`）上依專案和每次呼叫的時間新增索引，因此每次檢查只讀取當天的記錄。AI Logs 頁面也會更快地列出專案的日誌。

無需做任何事：索引會在升級期間線上建置（`CREATE INDEX CONCURRENTLY`），建置期間 AI 呼叫照常運作。對於較大的 AI Logs 資料表，這需要幾分鐘。建置最多在單一長時間執行的交易（例如備份）之後等待兩分鐘，並最多執行十五分鐘。如果無法完成，升級仍會完成，限制會在沒有索引的情況下繼續運作，日誌會說明這一點以及如何建置索引。可以隨時在 OneUptime 資料庫上、在交易之外執行以下指令：

```sql
CREATE INDEX CONCURRENTLY IF NOT EXISTS "IDX_LLM_LOG_PROJECT_CREATED_AT"
  ON "LlmLog" ("projectId", "createdAt");
```

如果日誌說留下了未完成的（INVALID）副本，請先使用 `DROP INDEX CONCURRENTLY IF EXISTS "IDX_LLM_LOG_PROJECT_CREATED_AT";` 刪除它。當備份在升級期間執行時就會出現這種情況：備份會一直佔用該資料表直到完成。您在升級前以這種方式建置的索引會原樣保留。

在使用 `migrate.hook: true` 的 Helm 上，`helm upgrade` 會等待遷移，預設等待 5 分鐘。如果您的 AI Logs 資料表非常大，請使用 `--timeout 20m` 執行這次升級。

### 修正新事件和警示有自己的開關

**事件 → 人工智慧 → 設定** 和 **警示 → 人工智慧 → 設定** 各有一個新開關：**自動修正新事件** 和 **自動修正新警示**。開關關閉時，不會修正該類的任何新內容：不會修正 Kubernetes 叢集或主機，也不會執行自動補救規則。它開始時處於關閉狀態，新專案也是如此，因為它會讓 OneUptime AI 變更您的基礎架構。**啟用 AI** 仍會一次關閉所有 AI。

升級會讓每個專案繼續修正它以前修正的內容：

- 在曾為事件（或警示）啟用自動補救規則，或為其任何 Kubernetes 叢集或主機開啟了修正的專案中，該開關為開啟狀態。在其他所有地方，它為關閉狀態。
- 在設定了規則的情況下，現在只有與其中某條規則相符的事件才會被修正。到目前為止，無論規則怎麼說，OneUptime AI 都會修正它所關聯的叢集和主機上的每個事件，因此啟用了規則且為某個叢集或主機開啟了修正的專案會多出一條規則：**Fix every incident with OneUptime AI**（或 **Fix every alert with OneUptime AI**），它會比對每一個事件並讓 OneUptime AI 修正。刪除它即可只修正您的其他規則所比對到的內容。
- 自動補救規則現在會問三個問題：哪些事件（其條件）、**修正方式**（**OneUptime AI** 或 **運行手冊**）以及 **核准**（**修正前先詢問** 或 **無需詢問直接修正**）。沒有 AI 設定的現有規則是 **運行手冊** 規則，會像以前一樣執行其運行手冊；讓 AI 撰寫指令或選擇運行手冊的規則會繼續這樣做。它們的其他設定（指令允許清單、指令 Runner、驗證時間範圍和自動解決）會保留，並透過 API 或 Terraform 設定：儀表板不再顯示它們。
- 這些規則從單獨的頁面移到了 AI 設定頁面上的 **更多設定** 中，旁邊是新的 **調查規則**，它會收窄哪些事件（或警示）被調查；沒有調查規則時，全部都會被調查。`…/ai/auto-remediation-rules` 和 `…/settings/auto-remediation-rules` 會開啟 AI 設定頁面。

API 用戶端和 Terraform 設定可以用專案的 `enableAutomaticIncidentRemediation` 和 `enableAutomaticAlertRemediation`（Terraform 中為 `enable_automatic_incident_remediation` 和 `enable_automatic_alert_remediation`）開啟修正，並在規則的 `remediationAction` 中說明它用什麼修正（`OneUptimeAI` 或 `Runbooks`）。在不指定它的情況下建立、帶有運行手冊且沒有 AI 設定的規則，是 **運行手冊** 規則，與以前的執行方式相同。

### 拉取請求開關已移到自動補救規則中

**Open a fix pull request when an investigation finds a code change** 和 **Open a pull request that adds missing telemetry** 不再是 **事件 → 人工智慧 → 設定** 和 **警示 → 人工智慧 → 設定** 上的開關。現在由每條自動補救規則擁有它們，即 **更多欄位** 中的 **修正 Pull Request** 和 **遙測 Pull Request**，新規則中兩者都預設開啟。拉取請求仍然只在 **自動修正新事件** （或 **自動修正新警示**）開啟期間才會自動開啟：

- 沒有規則時，兩種拉取請求都會開啟，在任一已連線的儲存庫中。
- 有規則時，拉取請求只會為規則符合的事件（或警示）開啟，前提是符合的規則開啟了它，並且只在符合的規則於 **程式碼儲存庫** 中指定的儲存庫中開啟。未指定任何儲存庫的規則允許所有已連線的儲存庫；調查規則以同樣的方式指定 OneUptime AI 可以讀取的儲存庫。

每個專案都保留自己的選擇：

- 修正關閉、或兩個開關都開啟的專案，規則保持原樣，規則中的開關以開啟狀態開始。
- 修正開啟且某個開關關閉的專案，該類型的每條規則中的這個開關都會關閉。如果沒有該類型的已啟用規則，專案會得到一條規則 **All incidents** （或 **All alerts**）：它符合所有對象，像沒有規則時的 OneUptime AI 一樣無需詢問直接修正，並依專案原來的設定保持兩個開關。若要開啟這些拉取請求，請在其中開啟開關，或刪除這條規則。
- 調查上的 **Open Fix PR from this analysis** 維持不變。

規則的 **Runner** 列出您自己的 Runner 和 **全域 Runner**。**AI agent on the cluster or host** 已被移除：受影響的叢集或主機上的指令無論規則選擇什麼，一律透過其 AI 代理程式執行。之前沒有選擇任何 Runner 的規則顯示為 **全域 Runner**，並像以前一樣修正：OneUptime AI 不會在全域 Runner 上執行 Bash 指令。

API 用戶端和 Terraform 設定不再有專案欄位 `enableAutomaticIncidentCodeFixes`、`enableIncidentInstrumentationFixTasks`、`enableAutomaticAlertCodeFixes` 和 `enableAlertInstrumentationFixTasks`（Terraform 中的 `enable_automatic_incident_code_fixes` 等）：請從設定中刪除它們。自動補救規則的 `openCodeFixPullRequests` 和 `openTelemetryPullRequests`（`open_code_fix_pull_requests` 和 `open_telemetry_pull_requests`）除非您設定，否則都為 `true`，兩種規則都在 `codeRepositories`（`code_repositories`）中指定儲存庫，為空表示所有已連線的儲存庫。

### 調查規則和自動補救規則現在是 AI 規則

**事件 → 人工智慧 → 設定** 和 **警示 → 人工智慧 → 設定** 的 **更多設定** 下原有兩個規則表：調查規則，用於縮小 OneUptime AI 調查哪些事件（或警示）；自動補救規則，用於縮小它修正哪些以及如何修正。沒有調查就沒有修正，所以它們現在是一個表 **AI 規則**：規則的條件只寫一次，規則決定 OneUptime AI 何時調查它相符的對象，以及是否修正、如何修正。請參閱 [哪些事件會被調查和修正](/docs/ai/ai-sre#哪些事件會被調查和修正)。

升級後，每個專案的 AI 對事件和警示都照舊行事：

- 相符相同事件（相同條件，同時啟用或同時停用）、並允許相同 MCP 伺服器、程式碼儲存庫和 LLM 提供商的調查規則和自動補救規則會合併為一條規則：即該自動補救規則，它現在也會在調查規則的等待之後進行調查。它保留自己的名稱、修正、運行手冊、Runner 和拉取請求開關。
- 其他每條調查規則都會成為一條調查但不修正的 AI 規則，保留其名稱、條件、等待、MCP 伺服器、程式碼儲存庫和 LLM 提供商。
- 其他每條自動補救規則照舊修正。在已啟用的調查規則決定調查範圍的地方，它不調查（其 **調查與修正** 欄顯示 **不調查**），因此調查範圍不變。在沒有這種規則的地方，它也會調查，除非它選擇了 LLM 提供商；並且如果某條已啟用的規則現在會調查，專案還會得到 **Investigate every incident**（或 **Investigate every alert**），它調查每一個且不修正任何內容，使每個事件仍會被調查——除非某條會調查的規則已經相符所有對象。
- 在已啟用的調查規則決定調查範圍、而沒有已啟用的自動補救規則決定修正範圍的地方，修正開啟時每個事件都會被修正。修正開啟的專案會得到 **Fix every incident**（或 **Fix every alert**），它像沒有規則時的 OneUptime AI 一樣修正每一個，且不調查；修正關閉的專案不會得到任何修正的規則。如果之後在該專案中開啟修正，請先新增一條會修正的規則：有規則時，OneUptime AI 只修正與會修正的規則相符的內容。

API 用戶端和 Terraform 設定：AI 規則是位於 `/api/auto-remediation-rule` 的 `AutoRemediationRule`，沿用自動補救規則原有的路由、權限和 ID。`investigates` 和 `fixes` 表示它做什麼（不設定時為 `false` 和 `true`，因此以前編寫的用戶端仍會建立只修正的規則），`onlyIfOpenAfterMinutes` 是它的等待時間。在 Terraform 中它是 `oneuptime_ai_rule`；`oneuptime_auto_remediation_rule` 仍然可用，但已棄用，`moved` 區塊可以在不替換規則的情況下完成切換。調查規則的路由 `/api/ai-investigation-rule` 會回傳 `410 Gone` 並說明應改用什麼，`oneuptime_investigation_rule` 已不復存在：請將此類規則寫成 `investigates` 為 `true`、`fixes` 為 `false` 的 `oneuptime_ai_rule`。

規則的權限沿用自動補救規則的權限，並更名為 **Create AI Rule**、**Edit AI Rule**、**Delete AI Rule** 和 **Read AI Rule**。擁有這些權限的自訂角色現在也可以管理只調查的規則，而以前這需要專案擁有者或專案管理員。

### 驗證版本和授權

- **管理員儀表板頁首中的版本標籤** 會顯示正在執行的版本，在 Enterprise Edition 上還會同時顯示授權狀態。
- **Compose:** `docker compose images` 會列出您正在執行的標籤——在 Enterprise Edition 上，每個 OneUptime 映像檔都帶有 `enterprise-` 前綴。
- **Helm:** `kubectl get pods -n <namespace> -o jsonpath='{..image}'` 會輸出 Pod 執行的映像檔；同樣的前綴規則適用。
- SCIM 端點可以區分這兩種情況：`404` 表示該映像檔中沒有 `ee/`（Community Edition），而 `402` 或 `403` 表示 Enterprise Edition 正在使用需要處理的授權執行。

### 復原到 13

- 兩個版本和兩個發行版讀取相同的資料，唯一的 schema 變更是 13 會忽略的一個可為 null 的欄位，因此回復映像檔不需要任何資料庫操作。
- **Docker Compose:** 簽出您執行過的 13 版本（`git checkout 13.0.8`），把 `APP_TAG` 設為該版本（`13.0.8` 或 `enterprise-13.0.8`），然後執行 `npm run pull` 和 `npm start`：`npm run rollback` 最多只能回退到 14.0.94。在 13 上，開啟企業功能的是 `IS_ENTERPRISE_EDITION=true`，因此如果您曾設定過它，請把它加回去。
- **Helm:** `helm rollback my-oneuptime`，或把 `image.tag` 固定為 `13.0.8`。
- 執行 14 不會變動您的企業設定，因此復原後會看到它原來的樣子。

> [!TIP]
> 在 Enterprise Edition 上，請在升級當天啟用授權，而不是等到試用期結束。正是啟用讓 SCIM 佈建和稽核日誌記錄保持運作，而試用期從這次升級開始計算，而不是從您最初的安裝日期開始。

## 從 OneUptime 12 → 13 升級

OneUptime 13 以 [Valkey](https://valkey.io) 取代 Redis，作為內建的快取和佇列引擎。Redis 7.4 放棄了 BSD 授權，而 Redis 的大多數原始貢獻者轉向了 Valkey；Valkey 是 Redis 7.2 的分支，使用相同的協定。通訊端之上的一切都沒有變化——如果您願意，仍然可以讓 OneUptime 使用真正的 Redis，或使用代管的 Redis 相容服務。

您所設定的一切現在都以它命名：設定是 `VALKEY_*`，Helm 值是 `valkey:` / `externalValkey:`，Kubernetes 物件是 `<release>-valkey*`。**所有舊名稱仍然有效**，因此未變更的 `config.env` 或 `values.yaml` 會照常升級並繼續執行。沒有必須編輯的設定，也沒有需要遷移的資料——快取不是事實來源，Postgres 和 ClickHouse 不受影響。

您需要做什麼取決於您的部署方式：

- **Docker Compose:** 照常升級，但有一個重要的旗標——請參閱 [Docker Compose 升級](#docker-compose-升級)。
- **Helm:** 無需變更值，但快取 Pod 會被重新建立，並以空的狀態回來——請參閱 [Helm 升級](#helm-升級)。
- **您讓 OneUptime 使用您自己執行的快取**（代管 Redis、ElastiCache、Memorystore、您自己的 Valkey）：請閱讀 [如果您執行自己的快取](#如果您執行自己的快取)。這是唯一一種可能悄悄無法連線到您的伺服器的設定。
- **您有基於 Kubernetes 物件名稱的儀表板、警示、網路原則或指令碼:** 這些名稱會改變——請參閱 [Helm 升級](#helm-升級)。

### 哪些變了，哪些沒變

| | 直到 12 | 從 13 起 |
| --- | --- | --- |
| 引擎 | `redis:7.0.12` | `valkey/valkey:9.1-alpine` |
| 設定 | `REDIS_*` | `VALKEY_*`——仍會讀取 `REDIS_*` |
| Compose 服務 | `redis` | `valkey`——仍回應主機名稱 `redis` |
| Helm 值 | `redis:`、`externalRedis:` | `valkey:`、`externalValkey:`——舊鍵仍然生效 |
| Kubernetes 物件 | `<release>-redis`、`<release>-redis-master` | `<release>-valkey`、`<release>-valkey-master` |
| 產生的 Secret | `<release>-redis` 中的 `redis-password` | `<release>-valkey` 中的 `valkey-password` |
| 外部快取 Secret | `<release>-external-redis` | `<release>-external-valkey` |

重新命名的十個設定是 `VALKEY_HOST`、`VALKEY_PORT`、`VALKEY_DB`、`VALKEY_USERNAME`、`VALKEY_PASSWORD`、`VALKEY_IP_FAMILY`、`VALKEY_TLS_CA`、`VALKEY_TLS_CERT`、`VALKEY_TLS_KEY` 和 `VALKEY_TLS_SENTINEL_MODE`。當某個設定以兩種寫法同時存在時，應用程式優先使用 `VALKEY_*` 的寫法。Helm chart 則反過來解決衝突：舊的 `redis:` 鍵優先於新的預設值，因此您從未變更過的 values 檔案會與以前完全一樣地運作。

**快取會重新啟動一次**，兩種部署方式都是如此，因為容器會被取代，而且它回來時是空的：舊快取中的任何內容都不會被帶過來。快取的值會消失，正在等待、被延遲或處於退避中的 BullMQ 作業會遺失。可重複作業和 cron 作業會在重新連線時自行重新註冊。如果傳輸中的遙測資料或工作流程重試對您很重要，請在離峰時段升級。

### Docker Compose 升級

只需進行標準更新：

```bash
git checkout release # Please make sure you're on release branch.
git pull
npm run update
```

- **如果您手動執行 compose，請使用 `--remove-orphans`。** `npm run update` 和 `npm run start` 已經會傳入它，移除舊 `redis` 容器的正是它。如果讓那個容器繼續執行，就會有兩個容器回應主機名稱 `redis`——連線會隨機落到過時的那個上。
- **您的 `config.env` 不會被改寫。** `npm run update` 通常會附加它在 `config.example.env` 中找到而您的檔案中缺少的每個設定，但它會把這十個設定識別為重新命名，並把您的值——包括您的 `REDIS_PASSWORD`——原樣保留在原處。它會輸出它保留了哪些設定。
- 把您自己的鍵重新命名為 `VALKEY_*` 是選用的，以後再做也是安全的。每個設定只設定一種寫法。
- **如果您在 `docker-compose.override.yml` 中設定了快取變數，請將它們重新命名為 `VALKEY_*`。** 基礎檔案現在會根據您的 `REDIS_HOST` 設定 `VALKEY_HOST`，而應用程式會先讀取 `VALKEY_HOST`，因此只設定 `REDIS_HOST` 的覆寫不再優先。

### Helm 升級

```bash
helm repo update
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```

- **無需變更任何值。** `redis:` 和 `externalRedis:` 仍然有效——您在其中設定的內容會疊加在新的 `valkey:` / `externalValkey:` 預設值之上——並且 `helm upgrade` 會輸出一則 `DEPRECATED VALUES` 通知，列出它找到的舊鍵。方便時再重新命名它們。
- **不會輪替任何內容。** chart 會從您現有的 Secret `<release>-redis` 中讀取密碼，並將其帶入 `<release>-valkey`，而不是產生新密碼。
- **兩個舊 Secret 都會保留。** `<release>-redis` 以及（如果您使用自己的快取）`<release>-external-redis` 帶有註解 `helm.sh/resource-policy: keep`，因此它們會留下來，保存著現在已不再使用的副本。在升級穩定後再刪除它們——但請先閱讀 [復原](#復原到-12)。
- **物件名稱會改變。** 請更新所有基於 `<release>-redis` 或 `<release>-redis-master` 的內容：Grafana 儀表板、警示規則、NetworkPolicy、ServiceMonitor、備份作業。
- Service 也會以其舊名稱 `<release>-redis-master` 發布，這樣尚未輪流更新的 Pod 會自行重新連線，而不會在整個推出過程中都無法解析。所有工作負載都輪流更新後，設定 `valkey.legacyServiceAlias: false` 即可去掉它。
- **如果您曾設定 `persistence.enabled: true`**，新的 StatefulSet 會申請一個新的磁碟區 `data-<release>-valkey-0`。舊的 `data-<release>-redis-0` 從未儲存過任何內容，因此請刪除它，以免繼續為它付費。

### 如果您執行自己的快取

讓 OneUptime 使用並非由它執行的快取仍然完全受支援，另一端的伺服器可以是 Valkey、Redis 或代管的 Redis 相容服務。改變的是設定它的區塊的名稱。

- 在您的 values 檔案中把 `externalRedis:` 重新命名為 `externalValkey:`。這是選用的——舊鍵仍然生效——但這是 chart 現在所記載的方式。
- chart 會以新名稱 `<release>-external-valkey` 重新產生 Secret。舊的 `<release>-external-redis` 會保留，但不再更新，因此如果您自己的任何資訊清單依名稱參照它，請將其指向新名稱。
- **`extraEnv` 覆寫不再能到達快取——而且這種失敗是悄無聲息的。** 如果您用 `extraEnv: [{name: REDIS_HOST, ...}]` 而不是 `externalValkey:` 區塊來指向代管快取，您的項目仍會佔據 `REDIS_HOST` 的位置，但應用程式現在會先讀取 `VALKEY_HOST`——而 chart 會把它設定為自己的叢集內快取。您的覆寫存在於 Pod 規格中，卻被忽略了。請把這些項目重新命名為 `VALKEY_*`，或者把設定移到受支援的方式 `externalValkey:` 中。`helm upgrade` 會對整個 chart 範圍的 `extraEnv` 項目發出警告；它看不到依服務設定的 `<service>.extraEnv` 清單，因此請自行檢查這些清單。Compose 中的對應情況是只設定 `REDIS_HOST` 的覆寫檔案。

### 驗證升級

- **管理員儀表板 → OneUptime 健康狀態 → Valkey** 應顯示「Connected」，並附帶記憶體數值。這與健康警告電子郵件所使用的連線能力檢查相同。
- **Compose:** `docker compose ps` 會列出 `valkey` 服務，並且沒有 `redis` 容器。
- **Helm:** `kubectl get pods,svc -n <namespace>` 會顯示處於 Running 狀態的 `<release>-valkey-0` 和 Service `<release>-valkey-master`。執行 `helm get notes my-oneuptime` 可以重新查看升級輸出的淘汰通知。
- 如需更深入地檢查，`HelmChart/Public/diagnose.sh` 會回報快取記憶體、逐出和連線情況，並且能識別舊的和新的物件名稱。

### 復原到 12

- **Helm:** `helm rollback` 可以正常運作，因為 12 的 chart 會發現它建立的 Secret `<release>-redis` 仍在原處，並重複使用其密碼。這就是保留舊 Secret 的原因——在確定會留在 13 之前，不要刪除它們。
- **Docker Compose:** 在確定之前，請在 `config.env` 中保留 `REDIS_*` 寫法。OneUptime 12 只讀取 `REDIS_*`，因此用已重新命名鍵的 `config.env` 復原，會讓快取沒有設定任何密碼，它會在 compose 網路上完全開放地啟動，而應用程式無法通過驗證。同時保留兩種寫法並使用相同的值也可以。
- 復原會再次重新啟動快取，帶來同樣的冷啟動成本。

### 刻意保留為 Redis 的名稱

這些不是疏忽，也都不需要採取行動：

- **API 保持其形態。** 執行個體健康資料中的 `components.redis` 和 `summary.redis`、路由 `/api/admin/health/redis`，以及管理員 Query Console 中的引擎值 `redis` 都是協定鍵，而不是顯示文字。您針對它們撰寫的任何指令碼都會繼續運作。
- **Redis 協定詞彙:** `redis-cli`、`INFO` 中的 `redis_version` 欄位，以及健康通知用於比較的已儲存記憶體基準鍵。重新命名該鍵會捨棄每個執行個體的歷史記錄。
- **在 18.7 及之前，預設主機名稱一直是 `redis`**，供既未設定 `VALKEY_HOST` 也未設定 `REDIS_HOST` 的手寫資訊清單和簡單的 `docker run` 設定使用。從 19.0.0 起沒有預設值：請參閱 [您需要為 19 做什麼](#您需要為-19-做什麼)。
- 內部類別名稱和 Postgres 欄位名稱，讀者看不到它們，重新命名它們需要一次遷移。

## 從 OneUptime 11 → 12 升級

OneUptime 12 把兩個元件合併為一個。**Runbook Agent**（您安裝在自己的主機上、用於執行運行手冊步驟的容器）和 **AI Agent**（負責 AI 程式碼修正的服務）現在是同一個元件：**OneUptime Runner**，以 Docker 映像檔 `oneuptime/runner` 提供。舊映像檔 `oneuptime/runbook-agent` 和 `oneuptime/ai-agent` 不再建置或發布——現有標籤仍可拉取，但永遠不會再收到更新。

Runner 是一個已安裝的容器，可以擁有多項 **能力**，在儀表板中依 Runner 開關：**執行運行手冊**（預設開啟）、**Runs AI Code Fixes**（預設關閉）和 **執行 AI 修復指令**（預設關閉）。能力的變更會在 Runner 的下一次心跳時生效——無需重新啟動。該元件的日常運作方式請參閱 [Runner](/docs/runbooks/agents)。

您需要做什麼取決於您的部署方式：

- **所有人:** 閱讀 [自動發生的事情](#自動發生的事情) 和 [已移動的儀表板頁面](#已移動的儀表板頁面)。
- **您在主機上安裝了 Runbook Agent:** 將它們重新部署到新映像檔上——請參閱 [重新部署您的 Runbook Agent](#重新部署您的-runbook-agent)。
- **Docker Compose:** 環境變數重新命名，外加 **一個與安全性相關的步驟**——請參閱 [Docker Compose 部署](#docker-compose-部署)。
- **Helm:** values 檔案中的一處重新命名，跳過會導致驗證失敗——請參閱 [Helm 部署](#helm-部署)。
- **被直接授予代理程式權限的 API 金鑰:** 重新授予它們——請參閱 [權限：團隊會遷移，API 金鑰不會](#權限團隊會遷移api-金鑰不會)。

### 自動發生的事情

無需手動操作資料庫。首次啟動時，v12 會執行一個遷移，它會：

- 重新命名 Postgres 資料表和欄位（`RunbookAgent` → `Runner`、`RunbookAgentJob` → `RunnerJob`，以及相應的擁有者、標籤和關聯資料表）。Runner 的 ID、金鑰和作業歷史不受影響——這是重新命名，而不是重新註冊。
- 把每項授予 **團隊** 的權限從舊權限名稱 `…RunbookAgent…` 遷移到新名稱 `…Runner…`，因此團隊角色無需重新指派就能繼續運作。（直接授予 API 金鑰的權限是例外——見下文。）

API 也保持相容：

- 對 `/api/runbook-agent`、`/api/runbook-agent-job`、`/api/runbook-agent-owner-team` 和 `/api/runbook-agent-owner-user` 的請求會在伺服器端改寫為對應的 `/runner…`，因此現有指令碼會繼續運作。
- 面向代理程式的擷取路徑 `/runbook-agent-ingest` 仍與新的 `/runner-ingest` 一起提供，因此 **您尚未重新部署的 Runbook Agent 容器會繼續向 v12 伺服器傳送心跳並執行 Bash 和 JavaScript 步驟**。每個容器都會在伺服器上記錄一則淘汰警告，指明應重新部署的代理程式。

### 重新部署您的 Runbook Agent

您現有的代理程式會繼續原樣執行 Bash 和 JavaScript 步驟，因此這不會阻礙升級——但請盡快完成：

- **SSH 和 Kubernetes 步驟（v12 新增）在舊代理程式上會失敗。** 伺服器不會阻止舊代理程式認領它們：仍在 `runbook-agent` 映像檔上的代理程式會認領 SSH 或 Kubernetes 作業，並以 `Unsupported step type` 使其失敗——通常是在事件進行中、運行手冊執行時。請在撰寫針對該代理程式的 SSH 或 Kubernetes 步驟 **之前** 重新部署它。
- 舊映像檔不會再收到任何形式的更新。

重新部署意味著使用新映像檔和新變數名稱重新執行安裝指令。代理程式的 ID 和金鑰 **保持不變**（同一資料庫列）——更換名稱，保留值：

```bash
docker rm -f oneuptime-runbook-agent

docker run --name oneuptime-runner --restart unless-stopped \
  -e ONEUPTIME_RUNNER_ID=<agent-id> \
  -e ONEUPTIME_RUNNER_KEY=<agent-key> \
  -e ONEUPTIME_URL=https://oneuptime.yourdomain.com \
  -d oneuptime/runner:{{RUNNER_IMAGE_TAG}}
```

（或者在 **運行手冊 → Runner** 中開啟該 Runner，使用 **顯示設定說明** 取得預先填好的指令。）

如果您用環境變數調整過代理程式，請重新命名它們——新映像檔會 **悄悄忽略** 舊名稱：

| 舊（Runbook Agent） | 新（Runner） |
| --- | --- |
| `RUNBOOK_AGENT_ID` | `ONEUPTIME_RUNNER_ID` |
| `RUNBOOK_AGENT_KEY` | `ONEUPTIME_RUNNER_KEY` |
| `RUNBOOK_AGENT_POLL_INTERVAL_MS` | `ONEUPTIME_RUNNER_POLL_INTERVAL_MS` |
| `RUNBOOK_AGENT_HEARTBEAT_INTERVAL_MS` | `ONEUPTIME_RUNNER_HEARTBEAT_INTERVAL_MS` |
| `RUNBOOK_AGENT_JOB_HEARTBEAT_INTERVAL_MS` | `ONEUPTIME_RUNNER_JOB_HEARTBEAT_INTERVAL_MS` |
| `RUNBOOK_AGENT_CONCURRENCY` | `ONEUPTIME_RUNNER_CONCURRENCY` |

### 如果您執行過獨立的 AI Agent

**設定 → 人工智慧 → AI 代理** 頁面已經移除，`oneuptime/ai-agent` 映像檔也不再建置。如果您自己安裝過 AI Agent 容器，請用 Runner 取代它：

:::steps
1. 在 **運行手冊 → Runner** 下建立一個 Runner，並使用 **顯示設定說明** 提供的指令安裝它。
2. 在該 Runner 上開啟 **Runs AI Code Fixes**。變更會在下一次心跳時生效。
:::

舊的 AI Agent 憑證仍然可以透過舊版退回機制啟動新的 `oneuptime/runner` 映像檔（僅限程式碼修正，並會記錄一則提示您建立真正 Runner 的警告）——請把它當作移轉期間的過渡，而不是最終形態。

### Docker Compose 部署

compose 服務 `ai-agent` 現在是 `runner`。如果您使用標準的 `npm run update` 流程升級，新變數會自動附加到您的 `config.env` 中，堆疊也會啟動——但請閱讀下面關於金鑰的警告。如果您手動管理 `config.env` 或覆寫檔案，重新命名如下：

| 舊 | 新 |
| --- | --- |
| `AI_AGENT_KEY` | `ONEUPTIME_RUNNER_KEY` |
| `AI_AGENT_ONEUPTIME_URL` | `ONEUPTIME_RUNNER_ONEUPTIME_URL` |
| `AI_AGENT_PORT` | `ONEUPTIME_RUNNER_PORT` |
| `DISABLE_TELEMETRY_FOR_AI_AGENT` | `DISABLE_TELEMETRY_FOR_RUNNER` |

舊的 `AI_AGENT_*` 行可以留在 `config.env` 中；已經沒有任何東西讀取它們。

**重要——請把 `ONEUPTIME_RUNNER_KEY` 設定為隨機值。** 範本合併會用字面預留位置 `please-change-this-to-random-value` 附加它；您舊的 `AI_AGENT_KEY` 值 **不會** 被帶過來。該金鑰會註冊整個執行個體的 Runner，並對 AI 程式碼修正協定進行驗證——包括簽發存放庫存取權杖——因此保留這個眾所周知的預留位置就是一個安全漏洞。在啟動 v12 之前，請把它設定為一個較長的隨機值（重複使用您舊的 `AI_AGENT_KEY` 值也可以）。

**移除孤立的 `ai-agent` 容器。** `npm start` 會以 `--remove-orphans` 執行 compose 並清理它。如果您手動執行 `docker compose up -d`，請加上 `--remove-orphans`（或用 `docker rm -f` 刪除舊容器）——否則舊的 AI Agent 會繼續執行，並與新的 Runner 一起繼續認領程式碼修正工作。

### Helm 部署

- 把 values 覆寫中的 `aiAgent:` 區塊重新命名為 `runner:`。所有子鍵（`enabled`、`replicaCount`、`resources`、`keda` 等）都保持不變。這是一個硬性中斷：chart 的 schema 會拒絕未知鍵，因此只要還留有 `aiAgent:` 區塊，`helm upgrade` 就會 **驗證失敗**。
- 工作負載名稱從 `<release>-ai-agent` 變為 `<release>-runner`——請更新所有基於舊名稱的內容（儀表板、警示、網路原則）。
- 發行 Secret 的鍵從 `ai-agent-key` 變為 `runner-key`。升級時會產生新金鑰，叢集內 Runner 會自動重新註冊，因此除非有外部內容參照了舊的 Secret 值，否則無需做任何事。
- 刻意保持不變的是：KEDA 擴縮指標仍名為 `oneuptime_ai_agent_queue_size`——不要在自訂擴縮器中重新命名它。

### 權限：團隊會遷移，API 金鑰不會

有十二項權限被重新命名（`CreateRunbookAgent` → `CreateRunner`、`EditRunbookAgent` → `EditRunner`、`DeleteRunbookAgent` → `DeleteRunner`、`ReadRunbookAgent` → `ReadRunner`，以及 `…RunbookAgentOwnerTeam` → `…RunnerOwnerTeam` 和 `…RunbookAgentOwnerUser` → `…RunnerOwnerUser` 的同樣四個動詞）。透過 **團隊** 持有的授予會自動遷移。**直接附加在 API 金鑰上** 的授予不會——持有這十二項權限之一的金鑰在升級後會失去該存取權。請在儀表板中為這些金鑰重新授予新的 `…Runner…` 權限。權限系列 `RunbookSecret`、`RunbookCredential` 和 `RunbookExecution` 保留了原名。

此外，v12 修補了一個漏洞：啟動運行手冊執行現在需要一個持有 `ProjectOwner`、`ProjectAdmin`、`ProjectMember`、`CreateRunbookExecution`、`RunbookAdmin` 或 `RunbookMember` 的已驗證呼叫者——推進或取消執行還接受 `EditRunbookExecution`。未經驗證的觸發不再有效，唯讀角色（例如 `RunbookViewer`）也不再能啟動執行——觸發運行手冊的 API 自動化需要 `CreateRunbookExecution`。

### 已移動的儀表板頁面

舊 URL 沒有重新導向——請更新書籤和內部 wiki 連結：

| 頁面 | 舊位置 | 新位置 |
| --- | --- | --- |
| Runner（原「Agents」） | 運行手冊 → 設定 → Agents（`…/runbooks/settings/agents`） | 設定 → Runner（`…/settings/runners`） |
| Runner 憑證 | 運行手冊 → 設定 → 憑證（`…/runbooks/settings/credentials`） | 設定 → Runner 憑證（`…/settings/runner-credentials`） |
| AI 代理 | 設定 → 人工智慧 → AI 代理（`…/settings/ai-agents`） | 已移除——由具備 **Runs AI Code Fixes** 能力的 Runner 取代 |

運行手冊機密仍在原處，位於運行手冊 → 設定 → 機密下。

這些就是 12 和 13 中頁面所在的位置。在 14 中，兩個 Runner 頁面再次移動，移到了 **運行手冊 → Runner**（`…/runbooks/runners`）和 **運行手冊 → Runner → 憑證**（`…/runbooks/runner-credentials`）；表中 12 和 13 的 URL 會重新導向到那裡。請參閱 [14 中的其他變更](#14-中的其他變更)。

### 12 中的新功能，不會意外開啟

v12 新增了由 AI 撰寫的補救指令：AI 可以提出指令計畫，並將其交給 Runner 執行。與之相關的一切預設都是關閉的，並會保持關閉，直到您兩次選擇加入——專案層級的 **AI command execution** 設定和每個 Runner 的 **執行 AI 修復指令** 能力必須都已開啟，並且只有您為此設定的運行手冊和規則才會參與。升級不會改變這裡的任何內容。

> [!TIP]
> 與每次主要版本升級一樣，升級前請備份 Postgres（復原到 v11 意味著還原該備份），先在預備環境中測試，並逐步升級——11 → 12，不要從更早的主要版本跳過來。

## 從 OneUptime 10 → 11 升級

OneUptime 11 有兩項變更需要您在升級前注意：

1. **SCIM 佈建和團隊合規設定已移至 Enterprise Edition**——如果您在自行託管的 Community 版本上使用它們，請先閱讀這部分。
2. **ClickHouse 遙測儲存已重建**——如果您想把歷史遙測資料帶到新版本，這與您有關。

本頁對這兩項都作了說明——變化了什麼、誰需要採取行動，以及（對於遙測重建）遷移歷史資料所需的每一條查詢。

### SCIM 和團隊合規設定現在需要 Enterprise Edition

在 v11 中，以下存取管理功能移到了 **OneUptime Enterprise Edition**，不再屬於免費的開源（Community）版本：

- **SCIM 使用者佈建**——專案和狀態頁面
- **團隊合規設定**

SAML SSO、OpenID Connect（OIDC）和全域（整個執行個體範圍的）SSO，無論用於專案登入還是狀態頁面登入，都屬於 Community Edition——請參閱 [Community Edition 與 Enterprise Edition 映像檔](#community-edition-與-enterprise-edition-映像檔)。

**升級後您會看到什麼:** 如果您在 Community Edition 版本上設定了 SCIM 或團隊合規設定，設定頁面會顯示升級提示，而不是設定表單，並且設定不能再變更。您現有的設定 **保留在資料庫中**——不會刪除任何內容——一旦執行個體執行 Enterprise Edition，它就會重新生效。

**可用性:**

- **自行託管:** 需要 **Enterprise Edition** 版本。
- **OneUptime Cloud:** 需要 **Scale** 方案（或更高）。

**如果您依賴 SCIM 並且自行託管**，請傳送電子郵件至 [support@oneuptime.com](mailto:support@oneuptime.com) 取得 Enterprise Edition 授權，並說明您從 v10 升級到了 v11，我們會協助您恢復使用。如果您的團隊正在升級途中，而這阻礙了佈建，請在升級正式環境之前與我們聯絡，以便我們與您一起規劃。

### v11 中的變化（遙測儲存）

遙測資料（日誌、追蹤、指標、例外、效能剖析、監測器日誌、稽核日誌）移到新的 ClickHouse 資料表中，這些資料表採用以時間為基礎的分割、依欄位的壓縮編解碼器以及新的實體模型欄位：

| 舊資料表 | 新資料表 |
| --- | --- |
| `LogItemV2` | `LogItemV3` |
| `MetricItemV2` | `MetricItemV3` |
| `SpanItemV2` | `SpanItemV3` |
| `ExceptionItemV2` | `ExceptionItemV3` |
| `ProfileItemV2` | `ProfileItemV3` |
| `ProfileSampleItemV2` | `ProfileSampleItemV3` |
| `MonitorLogV2` | `MonitorLogV3` |
| `AuditLogV1` | `AuditLogV2` |

每個遙測資料表上都有兩個欄位被重新命名：`serviceId` → `primaryEntityId` 和 `serviceType` → `primaryEntityType`。這是硬性重新命名—— **如果您直接使用 `serviceId`/`serviceType` 篩選條件查詢 OneUptime 分析 API，請將它們更新為新名稱。** OneUptime 內部的儀表板、監測器和警示會自動遷移。

這次切換 **只向前進行**：新資料表開始時為空，升級後擷取的所有遙測資料會立即進入新資料表，歷史資料會隨著時間推移自然填滿。舊資料表會在升級期間 **自動刪除** 以回收磁碟空間——如果您想保留把歷史資料帶過來的選項，請在升級 **之前** 重新命名它們（[升級前，重新命名舊資料表](#升級前重新命名舊資料表)）。

> [!IMPORTANT]
> **已經在使用 11.0.0 或 11.0.1？** 這些版本保留了舊資料表（它們透過 TTL 逐漸清空，複製可以「在升級後的任何時間」執行）。之後的任何更新都會 **在啟動時刪除它們**。如果您仍然想複製歷史資料而還沒有做，請在套用更新之前重新命名舊資料表（[升級前，重新命名舊資料表](#升級前重新命名舊資料表)）。

### 誰需要採取行動

- **全新安裝:** 無需任何操作。
- **不需要在 UI 中看到升級前遙測資料的升級:** 無需任何操作。遙測頁面只會顯示從升級時刻起的資料；舊資料表會在升級期間被刪除。
- **希望看到升級前遙測資料的升級:** 在升級 **之前** 重新命名舊資料表（[升級前，重新命名舊資料表](#升級前重新命名舊資料表)），然後在升級後的任何時間執行手動複製。

一如既往：逐步升級主要版本（10 → 11，不要跳過），並在升級前備份 Postgres 和 ClickHouse。

### 選用：把遙測歷史帶過來

第一步在 **升級之前** 執行；之後的每一步都在 **升級完全啟動之後** 執行（新資料表及其具體化檢視必須已經存在）。請直接在 ClickHouse 主機上連線——原生協定沒有 HTTP 逾時，因此執行數小時的陳述式也沒有問題：

```bash
clickhouse-client --database oneuptime
```

開始之前需要了解：

- 複製可以在 OneUptime 執行時安全地進行。新的遙測資料獨立寫入新資料表；複製的歷史資料在其後補齊。
- 在大規模（數百 GB）下，預計需要數小時。
- 下面的每條陳述式都帶有 `insert_deduplication_token`，並且新資料表帶有去重視窗——因此 **重新執行中途失敗的陳述式是安全的** （已插入的區塊會被跳過，包括指標彙總中的區塊），前提是您較快地重新執行。在繁重的即時擷取下，視窗（每個資料表最近 10,000 個插入區塊）最終會逐出舊權杖。
- 複製指標還會自動重建預先彙總的儀表板彙總（每個複製的列都會重新送入彙總具體化檢視）——這使得指標複製比其他複製更慢；請最後執行它。

:::details 逐步完成複製
:::steps
#### 升級前，重新命名舊資料表

升級會在啟動時刪除舊資料表，因此請先把您要從中複製的資料表移出它的範圍。停止 OneUptime（將部署縮減規模），使任何東西都無法寫入或重新建立它們，然後重新命名——`RENAME TABLE` 是即時的中繼資料操作，而 `IF EXISTS` 讓這批陳述式跳過您的安裝從未有過的資料表（早於 10.0.x 中期的部署可能完全沒有 `AuditLogV1` 或某些 `…V2` 資料表——那就沒有該類型的歷史資料可複製）：

```sql
RENAME TABLE IF EXISTS LogItemV2 TO LogItemV2_backup;
RENAME TABLE IF EXISTS MetricItemV2 TO MetricItemV2_backup;
RENAME TABLE IF EXISTS SpanItemV2 TO SpanItemV2_backup;
RENAME TABLE IF EXISTS ExceptionItemV2 TO ExceptionItemV2_backup;
RENAME TABLE IF EXISTS ProfileItemV2 TO ProfileItemV2_backup;
RENAME TABLE IF EXISTS ProfileSampleItemV2 TO ProfileSampleItemV2_backup;
RENAME TABLE IF EXISTS MonitorLogV2 TO MonitorLogV2_backup;
RENAME TABLE IF EXISTS AuditLogV1 TO AuditLogV1_backup;
RENAME TABLE IF EXISTS MetricItemAggMV1mByHost TO MetricItemAggMV1mByHost_backup;
```

然後升級，並等 OneUptime 完全啟動後再繼續。

> [!WARNING]
> 如果您在重新命名後復原到 v10（v10 會在啟動時重新建立空的舊名稱資料表），請在重新啟動 v10 之前把 `_backup` 資料表重新命名回原來的名稱——否則復原期間擷取的遙測資料會進入重新建立的資料表，並在之後的升級中被刪除。

#### 列出來源分割區

每個舊資料表最多有 16 個分割區。對每個來源資料表執行：

```sql
SELECT DISTINCT _partition_id FROM LogItemV2_backup ORDER BY _partition_id;
```

#### 產生複製陳述式

不同安裝之間的欄位集合可能略有不同（較舊的部署可能缺少最近新增的欄位），因此請根據您實際執行的 schema 產生陳述式，而不是複製貼上一條固定的陳述式。把 `WITH` 子句中的 `src` 和 `dst` 設定為上表中的某一對資料表（來源資料表帶有第一步加上的 `_backup` 後綴），然後執行：

```sql
WITH 'LogItemV2_backup' AS src, 'LogItemV3' AS dst
SELECT concat(
  'INSERT INTO ', dst, ' (`', arrayStringConcat(groupArray(name), '`, `'), '`)',
  ' SELECT ', arrayStringConcat(groupArray(selectExpr), ', '),
  ' FROM ', src,
  ' WHERE _partition_id = ''{PARTITION}''',
  ' ORDER BY ', (SELECT sorting_key FROM system.tables WHERE database = currentDatabase() AND name = dst), ', _id',
  ' SETTINGS max_execution_time = 0, max_partitions_per_insert_block = 0, insert_deduplication_token = ''v3copy:', dst, ':{PARTITION}'', deduplicate_blocks_in_dependent_materialized_views = 1'
) AS copy_sql
FROM (
  SELECT name,
    multiIf(name = 'primaryEntityId', 'serviceId', name = 'primaryEntityType', 'serviceType', name) AS srcName,
    if(srcName = name, concat('`', name, '`'), concat('`', srcName, '` AS `', name, '`')) AS selectExpr,
    position
  FROM system.columns
  WHERE database = currentDatabase() AND table = dst
    AND srcName IN (SELECT name FROM system.columns WHERE database = currentDatabase() AND table = src)
  ORDER BY position
);
```

產生的陳述式只複製兩個資料表共有的欄位（新欄位取其預設值），在複製時直接重新命名 `serviceId`/`serviceType`，以確定的順序排列各列，使重試產生相同的、可去重的區塊，並解除這種規模的陳述式所需的執行時間和分割區數量限制。

#### 執行它，一次一個分割區

取產生的陳述式，把 `{PARTITION}`（它出現兩次——在 `WHERE` 中和權杖中）替換為您列出的每個分割區 ID。一次執行一條陳述式，然後對每一對資料表重複列出、產生和執行。

> [!NOTE]
> 如果某個來源資料表在您的安裝中不存在，第一步會跳過它，而列出其分割區會以 `UNKNOWN_TABLE` 失敗——直接跳過這一對即可；沒有該類型的歷史資料可複製。

如果某條陳述式中途失敗，請盡快重新執行 **同一條** 陳述式——已經提交的區塊會被去重。如果很久之後才重新執行，請先比較列數（[驗證複製](#驗證複製)）。

#### 選用：複製依主機的指標彙總

複製的原始指標列會自動重建服務層級彙總，但不會重建 **依主機** 的彙總（舊列沒有主機實體鍵）。您在第一步中重新命名的舊彙總資料表是這部分歷史資料的唯一來源；透過根據主機名稱計算新鍵把它帶過來：

```sql
INSERT INTO MetricItemAggMV1mByHostV2 (projectId, name, hostEntityKey, bucketTime, valueSumState, valueCountState, valueMinState, valueMaxState, retentionDate)
SELECT
  projectId,
  name,
  substring(lower(hex(SHA256(concat(projectId, '|host|host.name=', lower(trimBoth(hostIdentifier)))))), 1, 16) AS hostEntityKey,
  bucketTime,
  valueSumState,
  valueCountState,
  valueMinState,
  valueMaxState,
  retentionDate
FROM MetricItemAggMV1mByHost_backup
ORDER BY projectId, name, hostIdentifier, bucketTime, _id
SETTINGS max_execution_time = 0, insert_deduplication_token = 'v3copy:MetricItemAggMV1mByHostV2:all';
```

`ORDER BY` 很重要：它使重新執行產生相同的插入區塊，以便去重權杖能夠識別它們。沒有它，重試可能會被悄悄跳過或被重複計算。（邊緣情況：包含 `\`、`|` 或 `=` 的主機名稱——它們不是合法的 RFC-1123 主機名稱字元——計算出的鍵會與應用程式不同；除非您知道有這樣的主機，否則請忽略。）

#### 驗證複製

依每一對資料表比較總數（新資料表還包含升級後的列，因此它應該大於或等於舊資料表）：

```sql
SELECT
  (SELECT count() FROM LogItemV2_backup) AS old_rows,
  (SELECT count() FROM LogItemV3) AS new_rows;
```

#### 刪除備份

重新命名的資料表保留其保留期 TTL，因此它們會自行清空並縮小——但一旦您對複製感到滿意，就刪除它們以立即回收磁碟空間：

```sql
DROP TABLE IF EXISTS LogItemV2_backup SETTINGS max_table_size_to_drop = 0;
DROP TABLE IF EXISTS MetricItemV2_backup SETTINGS max_table_size_to_drop = 0;
DROP TABLE IF EXISTS SpanItemV2_backup SETTINGS max_table_size_to_drop = 0;
DROP TABLE IF EXISTS ExceptionItemV2_backup SETTINGS max_table_size_to_drop = 0;
DROP TABLE IF EXISTS ProfileItemV2_backup SETTINGS max_table_size_to_drop = 0;
DROP TABLE IF EXISTS ProfileSampleItemV2_backup SETTINGS max_table_size_to_drop = 0;
DROP TABLE IF EXISTS MonitorLogV2_backup SETTINGS max_table_size_to_drop = 0;
DROP TABLE IF EXISTS AuditLogV1_backup SETTINGS max_table_size_to_drop = 0;
DROP TABLE IF EXISTS MetricItemAggMV1mByHost_backup SETTINGS max_table_size_to_drop = 0;
```

（`max_table_size_to_drop = 0` 為這一條陳述式解除伺服器 50 GB 的刪除保護。）
:::
:::

> [!TIP]
> 與每次主要版本升級一樣，請先在預備環境中測試，並在正式環境中依賴複製之前，確認遙測資料正在流入新資料表。

## 從 OneUptime 9 → 10 升級

沒有需要手動操作的變更：請依照 [如何升級](#如何升級) 操作。

## 從 OneUptime 8 → 9 升級

Helm chart 不再建立 Kubernetes Ingress 資源。OneUptime 自帶一個輸入閘道容器，它已經負責終止 TLS、管理狀態頁面網域並為平台路由流量，因此不再需要叢集輸入控制器。

- 升級前，請從您的自訂 `values.yaml` 檔案中移除所有 `oneuptimeIngress` 覆寫。這些鍵現在會被忽略，如果保留它們會導致驗證錯誤。
- 確保 `nginx.service.type` 反映了您希望如何公開內建的輸入閘道（例如 `LoadBalancer`、`NodePort`，或搭配外部負載平衡器的 `ClusterIP`）。
- 驗證狀態頁面或主要主機的所有 DNS 記錄仍然指向位於 OneUptime 輸入閘道前面的 Service 或負載平衡器。
- 升級後，確認 TLS 憑證繼續透過內建閘道續約，並且狀態頁面網域能夠正確解析。

## 從 OneUptime 7 → 8 升級

如果您在 Kubernetes 上執行，有一些重要的破壞性變更：

- 由於 [Bitnami 授權變更](https://github.com/bitnami/charts/issues/35164)，我們不再為 Postgres、Redis 和 ClickHouse 使用 Bitnami chart
- 這些變更不向後相容。您必須遵循 Helm chart `values.yaml` 中的新結構。
- 升級前請備份您的資料（Postgres、ClickHouse 以及所有持久性磁碟區）。

> [!TIP]
> 請先在預備環境中測試升級。在升級正式環境之前，確認您的工作負載運作正常且資料完好。

## 後續步驟

:::cards
- [Docker Compose](/docs/installation/docker-compose): 安裝、備份和更新單一伺服器執行個體。
- [企業版](/docs/self-hosted/enterprise): 版本、授權以及在它們之間切換。
- [規模與容量規劃](/docs/installation/sizing): 在安裝規模增長之前規劃資源。
- [架構](/docs/self-hosted/architecture): 各個元件如何組合在一起。
:::
