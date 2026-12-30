# 架構

自架的 OneUptime 由少數幾個容器組成：每個請求都從它進入的一個 ingress、負責處理工作的一個應用程式映像檔、執行監測器檢查的探測器，以及資料儲存。本頁說明它們如何組合在一起、各自做什麼，以及哪些連線會跨越你的網路邊界。

```mermaid title="自架的 OneUptime"
flowchart TB
    People["使用者和瀏覽器"]
    Senders["遙測傳送端：<br/>OpenTelemetry、<br/>Fluent Bit、<br/>syslog、代理程式"]
    Targets["你監控的對象：<br/>內部和公開"]
    subgraph Install["你的網路"]
        direction TB
        Ingress["Ingress<br/>（Nginx、TLS）"]
        App["應用程式<br/>儀表板、狀態頁、<br/>API、擷取、背景工作"]
        Runner["全域 Runner"]
        Probe["探測器"]
        subgraph Data["資料儲存"]
            direction LR
            Postgres[("PostgreSQL<br/>設定、狀態<br/>與佇列")]
            ClickHouse[("ClickHouse<br/>記錄、指標、<br/>追蹤")]
            Valkey[("Valkey<br/>(選用)<br/>快取、計數器<br/>與鎖定")]
        end
    end
    People -->|"HTTPS"| Ingress
    Senders -->|"OTLP, HTTPS"| Ingress
    Ingress --> App
    Runner -->|"認領工作，<br/>傳送結果"| App
    Probe -->|"領取工作，<br/>傳送結果"| App
    Probe -->|"HTTP、<br/>TCP、ping、<br/>DNS、SNMP"| Targets
    App --> Postgres
    App --> ClickHouse
    App --> Valkey
    Targets ~~~ Probe
```

## 圖中呈現了什麼

- 使用者透過 **ingress** 存取 OneUptime。ingress 終止 TLS，並把每個請求路由到應用程式：Dashboard、狀態頁、API，以及接收遙測資料的每個擷取端點。
- **應用程式** 把自己的狀態和背景工作的佇列保存在 PostgreSQL 中，把遙測資料保存在 ClickHouse 中。在執行 Valkey（Redis 7.2 的 BSD 授權分支）的地方，它的快取、計數器和鎖定保存在 Valkey 中，Valkey 還會傳遞即時更新。Helm chart 會執行一個 Valkey。Docker Compose 只有在你啟用時才執行，否則由應用程式自己保存。
- **探測器** 可以執行在你的叢集內（建議），也可以執行在你網路中的其他位置。它們可以監控：
  - 防火牆後方的內部/私有服務。
  - 網際網路上的外部/公開資源。
- 探測器的結果傳送到應用程式，在 PostgreSQL 中排入佇列，再由背景工作處理並寫入你的資料儲存。位於你網路中其他位置的探測器，會透過 ingress 以你的 OneUptime URL 連到應用程式。
- 遙測資料（指標、追蹤、記錄等）由同一個應用程式擷取，並儲存在 ClickHouse 中。

> [!NOTE]
> 如果你使用外部的 PostgreSQL、Valkey（或 Redis）或 ClickHouse，而不是內建的，應用程式會改為連線到你的外部端點。邏輯流程維持不變。

## 元件

| 元件 | Docker Compose 服務 | Helm Chart | 作用 |
| --- | --- | --- | --- |
| Ingress | `ingress` | `nginx` | 終止 TLS，為你的主機名稱與狀態頁網域提供服務，並把每個請求路由到應用程式。 |
| 應用程式 | `app` | `app` | Dashboard、狀態頁、API 與擷取端點，以及（除非你把它們拆分出去）背景工作。 |
| Worker | `app` 的一部分 | `worker`（預設關閉） | 在獨立的 Pod 中執行背景工作，讓繁重的佇列處理永遠不與 API 請求爭搶資源。 |
| Critical worker | `app` 的一部分 | `criticalWorker`（從 medium 規模設定檔起開啟） | 在獨立的 Pod 中執行待命呼叫與上報、探測器的結果、遙測監測器的評估，以及新事件的後續處理，讓大量湧入的遙測無法拖慢它們。 |
| Telemetry writer | `app` 的一部分 | `telemetryWriter`（預設關閉） | 一個固定規模的層，執行每一次 ClickHouse 插入，使插入量無論 worker 擴展到多大都維持在限度內。 |
| 探測器 | `probe-1` | `probes` | 執行監測器檢查並把結果傳回。每個內建探測器都是所有專案都能使用的全域探測器。 |
| Browser runner | `browser-runner` | `browserRunner` of each of `probes` | The browsers a probe runs its synthetic monitors in, beside the probe. Only that probe reaches it. |
| 全域 Runner | `global-runner` | `globalRunner` | 一個[全域 Runner](/docs/runbooks/agents#全域-runner)：它會執行所有未選擇自己 Runner 的專案的 JavaScript 步驟，每個步驟都在只能存取網際網路的沙箱中執行，並在每個未選擇 Runner 的程式碼儲存庫中執行 OneUptime AI 的程式碼修正。它持有自己的金鑰，不持有伺服器的任何其他東西。Bash、SSH 與 kubectl 步驟執行在你安裝到相應位置的 [Runner](/docs/runbooks/agents) 上。 |
| PostgreSQL | `postgres` | `postgresql`，或 `postgresOperator.cnpg` | 專案、監測器、事件、使用者以及其他所有設定與狀態。背景工作的佇列。 |
| ClickHouse | `clickhouse` | `clickhouse`，或 `clickhouseOperator.altinity` | 記錄、指標、追蹤、例外、效能剖析與監測器記錄。 |
| Valkey | `valkey` | `valkey`（預設關閉） | 快取、計數器、鎖定，以及待處理的推播回執之類的短期狀態（在執行 Valkey 的地方）。應用程式有多個副本時需要它。 |
| ClamAV | `clamav` | `clamav`（預設關閉） | 在儲存之前掃描使用者傳送的檔案是否含有惡意軟體。僅在你開啟時執行：Docker Compose 用 `COMPOSE_PROFILES=clamav`，Helm 用 `clamav.enabled`。 |
| SIP 語音閘道 | `sip-voice-gateway` | `sipVoiceGateway`（預設關閉） | 透過你自己的 SIP 電話系統撥打 OneUptime 的電話，語音在伺服器上產生，供無法連線電話服務商的安裝使用（參見 [離線隔離網路簡訊與語音通話](/docs/self-hosted/air-gapped-sms-and-calls)）。僅在你開啟時執行：Docker Compose 用 `COMPOSE_PROFILES=sip-voice-gateway`，Helm 用 `sipVoiceGateway.enabled`。 |

應用程式的所有角色都是同一個映像檔：Docker Compose 在一個 `app` 容器中執行它們，而 Helm Chart 可以把 worker 與 telemetry writer 作為各自獨立的部署來執行。如何為每一層決定規模，請參閱[規模估算與容量規劃](/docs/installation/sizing)。

## 背景工作

OneUptime 自行執行的大部分工作，都以背景工作的形式透過 PostgreSQL 中的佇列執行：待命呼叫與上報、心跳檢查、訂閱者通知、探測器結果、工作流程、運行手冊，以及 OneUptime 傳送給其主管理員、關於自身的警示。

除非伺服器以 `DISABLE_QUEUE_WORKERS=true` 執行，否則它會處理這些佇列：

- **Docker Compose:** 由 `app` 容器處理它們。使用 `docker-compose.scale.yml` 的 `worker` 設定檔時，設定 `DISABLE_QUEUE_WORKERS=true`，改由 `worker` 容器處理它們。
- **Kubernetes:** 由 `app` Pod 處理它們。使用 `worker.enabled` 時，chart 會在 `app` Pod 上設定 `DISABLE_QUEUE_WORKERS=true`，改由 `<release>-worker` Pod 處理它們。

`WORKER_QUEUES` 指定伺服器從哪些佇列取得工作，讓呼叫人員的工作與大量的遙測分開執行。從 medium 規模設定檔起，chart 會執行 `<release>-critical-worker` Pod，由它們單獨接手待命呼叫與上報、探測器的結果、遙測監測器的評估，以及新事件的後續處理（`WORKER_QUEUES=critical`），而 `app` 和 `worker` Pod 則把這些佇列留給它們（`WORKER_QUEUES=-critical`）：如此一來，大量湧入的遙測就無法拖慢呼叫。在 Docker Compose 上，`docker-compose.scale.yml` 的 `critical-worker` 設定檔也會這麼做。

在企業版上，**Admin Dashboard > OneUptime 健康狀態 > 背景佇列** 會顯示有多少 worker 接手每個佇列的工作，以及每個 worker 執行的版本。

### 沒有伺服器處理佇列時

當沒有伺服器從某個佇列取得工作時，其工作會等待，沒有任何一個會執行，但佇列看起來卻很平靜：每個排程工作只有一次執行（也就是下一次）在那裡等待，因此幾乎沒有工作算作在等待。**OneUptime 健康狀態** 的頂部、`npm run doctor` 和 `HelmChart/Public/diagnose.sh` 會指出這樣的佇列；當待命呼叫或通知也在其中時，會將其列為需要修正的問題。當已有 worker 連線但某個佇列的排程工作延遲超過五分鐘，以及 OneUptime 自己的檢查（負責傳送主管理員的警示和容量電子郵件）已有 15 分鐘沒有執行時，它們也會說明。

若要讓伺服器再次處理佇列：

- **Docker Compose:** 在 `config.env` 中設定 `DISABLE_QUEUE_WORKERS=false`，讓 `app` 容器處理它們。或者保留 `worker` 容器：在 `config.env` 中加入 `COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml` 和 `COMPOSE_PROFILES=worker`，讓 `npm start` 和 `npm run update` 保留它們。然後執行 `npm start`。如果 `worker` 容器正在執行，請以 `npm run logs -- worker` 閱讀它們的記錄。
- **Kubernetes:** 查看 worker Pod 為何沒有接手任何工作：

  ```bash
  kubectl get pods -l app=<release>-worker
  kubectl logs deploy/<release>-worker
  ```

  不斷重新啟動的 Pod 通常是記憶體不足：請調高 `worker.resources`，然後執行 `helm upgrade`。

當這些佇列是 `WORKER_QUEUES=-critical` 留給 critical worker 的佇列（`WorkerCritical`、`MonitorIngest`、`TelemetryMonitorEvaluation` 和 `RecordCreatedFollowUp`）時，修正方法會改為指出 critical worker。在 Docker Compose 上，請確認 `COMPOSE_PROFILES` 包含 `critical-worker`，執行 `npm start`，並以 `npm run logs -- critical-worker` 閱讀它們的記錄：這些佇列的工作會在那裡說明失敗的原因。在 Kubernetes 上，以相同的方式查看 `<release>-critical-worker` Pod 為何沒有接手任何工作，並在其記錄中查看這些佇列的工作為何失敗；對於不斷重新啟動的 Pod，請調高 `criticalWorker.resources`。當 critical worker 跟不上時，OneUptime 健康狀態會在 Docker Compose 上指出 `CRITICAL_WORKER_REPLICAS`，在 Kubernetes 上指出 `criticalWorker.keda.maxReplicas` 或 `criticalWorker.replicaCount`。

OneUptime 在 PostgreSQL 中計算 worker 的數量，每個 worker 每 30 秒會在那裡登記一次自己正在取得某個佇列的工作。當無法讀取這些登記時，OneUptime 會如實說明，而不是聲稱佇列健康：**OneUptime 健康狀態** 的頂部、`npm run doctor` 和 `HelmChart/Public/diagnose.sh` 會將 **佇列背景工作程式** 列為無法執行的檢查，背景佇列頁面則會將其 worker 顯示為未知。

### 排程工作停止或持續失敗時

OneUptime 在這些佇列上執行約 240 個排程工作：待命上報、心跳檢查、資料保留、憑證續約，以及企業版上的備份。無論你是否將 OneUptime 自己的遙測傳送到任何地方，每次執行都會在 PostgreSQL 中記錄它的開始時間、耗時和結束方式。**Admin Dashboard > OneUptime 健康狀態 > 排程工作** 在每種版別上都會列出每個工作，以及其排程、上次執行、該次執行的結束方式，以及連續失敗了幾次。

**OneUptime 健康狀態** 的頂部、`npm run doctor` 和 `HelmChart/Public/diagnose.sh` 會指出：

- 已有三個間隔沒有啟動的工作：它的下一次執行可能沒有排入佇列。位於沒有伺服器處理之佇列上的工作，交由上述該佇列的發現處理。
- 最近三次執行都失敗或逾時的工作，並附上其最後一個錯誤。失敗的執行不會再次執行：該工作的下一次排程執行就是重試。
- 最近三次執行都因上一次執行仍在進行而被略過的工作：一次執行所花的時間超過該工作排程允許的時間，因此該工作的執行頻率低於其排程。

當工作是待命、上報或心跳工作時，沒有啟動或持續失敗就是需要修正的問題，否則值得查看。被略過的工作值得查看。只在有工作時才由其分派器執行的工作（例如擁有者通知工作）永遠不會被說成沒有執行：會被指出的是它的分派器。在新安裝上，沒有執行記錄的工作要等到經過三個間隔後才會被指出。

停止的工作在其下一次執行排入佇列後會再次執行：每個處理佇列的伺服器都會在啟動時將每個工作的下一次執行排入佇列，並在消失的執行到期後的幾秒內重新排入。它會將無法排入佇列的每次執行記錄為錯誤，並附上 `Could not queue the run of`。若要查看工作失敗的原因，請在這些伺服器的記錄中搜尋該工作的名稱：

- **Docker Compose:** `npm run logs -- app`，或在由 `worker` 容器處理佇列時使用 `npm run logs -- worker`。
- **Kubernetes:** `kubectl logs deploy/<release>-app`，或在設定了 `worker.enabled` 時使用 `kubectl logs deploy/<release>-worker`。

### 背景工作持續失敗時

每個在最後一次嘗試後仍最終失敗的背景工作，都會依其佇列保存在 PostgreSQL 中，並附上它的資料、最後一個錯誤和它最後記錄的行（兩者都已移除機密）。每個佇列保留其最近 100 個失敗的工作，`MonitorIngest` 和 `TelemetryMonitorEvaluation` 保留最近 50 個，稽核日誌保留得更多，見下文。在時間限制時停止、並在寬限時間內返回的執行不算失敗。

**Admin Dashboard > OneUptime 健康狀態 > 背景佇列** 在每種版別上都會列出過去一小時內失敗的背景工作：每個工作在過去 15 分鐘和這一小時內各失敗了幾次、第一次和最後一次失敗的時間，以及最後一次失敗的原因。只計算佇列保留的失敗工作。當同一個佇列在過去 15 分鐘內有 10 個以上的工作失敗時，**OneUptime 健康狀態** 的頂部、`npm run doctor` 和 `HelmChart/Public/diagnose.sh` 會指出該佇列、最後失敗的工作及其錯誤，並列為值得查看。在企業版上，**Admin Dashboard > OneUptime 健康狀態 > 背景佇列** 會將該佇列顯示為失敗中，過去一小時內失敗較少的佇列則會顯示失敗了幾次。佇列保留的失敗工作，無論多舊，都不會再讓它變成紅色。

若要查看工作失敗的原因，請閱讀清單顯示的錯誤，然後以上述指令閱讀處理佇列之伺服器的記錄：每次失敗都會記錄為 `Queue job failed`，並附上工作的名稱。修正錯誤指出的問題，常見的是拒絕 OneUptime 的郵件伺服器、Webhook 或其他服務。工作不再失敗之後，計數會隨著這一小時過去而下降。

修正之後，請再次執行失敗的工作。清單中的每個工作都有 **重試**（將它的每個失敗工作再執行一次）和 **捨棄**（在你確認後將它們連同其資料一起移除）。兩者都會作用於佇列保留的該工作的每個失敗工作，無論多舊。在企業版上，**背景佇列** 上佇列旁的 **檢視失敗** 會顯示其失敗的工作，並提供 **全部重試** 和 **全部捨棄**。只有主管理員可以使用它們，**Admin Dashboard > OneUptime 健康狀態 > 健康狀態記錄** 會記錄每次使用：誰、哪個佇列和工作，以及多少個工作。你不再需要佇列儀表板（`ENABLE_QUEUE_DASHBOARD`）來做這件事。

### 稽核日誌項目無法儲存時

worker 會將每個稽核日誌項目儲存在 ClickHouse 中。當 ClickHouse 拒絕插入時，持有該項目的工作會在大約一天內重試。仍然失敗的工作會與稽核日誌的失敗工作一起保留，最多保留最新的 10,000 個，無論多舊：重新啟動、部署和新的 worker 都不再會移除它們。它們的項目不會儲存在其他任何地方。

只要稽核日誌還保留任何失敗工作，**OneUptime 健康狀態** 的頂部和 `npm run doctor` 就會說明，並附上至少有多少個項目：每個工作持有一個或多個項目。一旦 ClickHouse 再次接受插入（例如其磁碟有空間後），請在 **OneUptime 健康狀態** 第一頁上該發現的下方選擇 **重試**。每個工作會再執行一次，其項目會在 worker 儲存後顯示在稽核日誌中，時間為儲存的時間。在企業版上，**背景佇列** 上 `AuditLogWrite` 佇列失敗中的 **全部重試** 也會這麼做。**捨棄** 會永久移除這些項目。只有主管理員可以執行其中任一項，**Admin Dashboard > OneUptime 健康狀態 > 健康狀態記錄** 會記錄每次使用。

### 處理程序持續重新啟動時

每個 OneUptime 伺服器處理程序（app，以及在分開執行時的 worker、ingest 和 telemetry writer）每 10 秒向 Valkey 回報一次：它的版本、記憶體，以及其事件迴圈被阻塞了多久。**Admin Dashboard > OneUptime 健康狀態 > 處理程序** 在每種版別上都會列出它們，以及過去 24 小時內每次執行的結束方式：已停止、未正常關閉就結束、當機，或啟動失敗並附上其錯誤的第一行。啟動失敗會保留一天，因此修正之後你仍然可以閱讀原因。

**OneUptime 健康狀態** 的頂部、`npm run doctor` 和 `HelmChart/Public/diagnose.sh` 會在下列情況說明：

- 容器或 Pod 在未正常關閉就結束、當機或啟動失敗的執行之後，在一小時內重新啟動了 3 次以上。達到 10 次時，就是需要修正的問題。滾動升級、擴充和 `docker compose restart` 不計入：它們會正常停止每個處理程序，或啟動新的 Pod；
- 某個處理程序在其最近三次回報中，每次都使用了超過其容器記憶體上限的 90%，或仍執行 Node.js 的舊版本處理程序使用了超過 90% 的堆積；
- 處理程序的事件迴圈在其最近三次回報中，每次都被阻塞了一秒以上；
- 某個角色已有一段時間沒有任何處理程序回報，而最後幾個處理程序沒有正常停止。

未正常關閉就結束的執行是被終止的：最常見的原因是記憶體不足，有時是健康檢查失敗或節點遺失。當它最後使用了 90% 以上的記憶體時，OneUptime 會說它可能是記憶體不足。若要為處理程序提供更多記憶體：

- **Docker Compose:** OneUptime 的容器沒有記憶體上限，因此請為伺服器分配更多記憶體。在小型伺服器上，請改為開啟低記憶體設定檔：在 `config.env` 中設定 `ONEUPTIME_COMPOSE_OVERLAY=low-ram` 和 `SERVER_PRODUCTS=monitoring-and-status-pages`，然後執行 `npm start`。使用該設定檔時，每個容器都有記憶體上限：要調高應用程式的上限，請在 `docker-compose.override.yml` 的 `app` 下設定 `mem_limit`，然後執行 `npm start`。用 `docker compose logs app` 讀取容器停止前記錄的內容。
- **Kubernetes:** 在你的 values 中調高 `app.resources.limits.memory`（這些 Pod 則為 `worker`、`telemetryWriter` 或 `ingest` 下的相同設定），然後執行 `helm upgrade`。以 `kubectl logs --previous <pod>` 閱讀 Pod 在上次重新啟動前記錄的內容。

Valkey 停止時，此頁面無法列出處理程序，OneUptime 健康狀態會將它們列在無法執行的檢查中。

### OneUptime 的各部分執行不同的版本或設定時

升級之後，沒有跟著升級的 OneUptime 部分會繼續執行舊版本：無法拉取映像的新 Pod 會讓舊 Pod 繼續提供服務、固定在較舊標籤的 worker、沒有重新建立的容器、你自己啟動的全域探測器或 Runner。**Admin Dashboard > OneUptime 健康狀態 > 版本** 在每種版別上都會列出此伺服器的版本、組建和版別、每個伺服器處理程序、每個全域探測器及其副本、每個全域 Runner，以及 PostgreSQL、ClickHouse 和 Valkey 各自回報的版本。與伺服器版本不同的部分會被標示，並附上更新它的方法。

**Admin Dashboard > OneUptime 健康狀態 > 全域探測器** 在每種版別上都會將全域探測器和全域 Runner 一起列出：每個是否已連線、其版本與伺服器版本的對照，以及上次出現的時間。全域探測器那一列也會說明它何時落後、有多少個副本在回報、其中有多少個有問題、它們有多忙碌、捨棄了多少個結果，以及執行它們的自動調整器。OneUptime 健康狀態中指出某個探測器或 Runner 的發現會出現在其那一列上，每個都會開啟概覽，修正方法就在那裡。當運行手冊和程式碼都已關閉時，Runner 上不會執行任何工作，因此不會列出任何 Runner。

**Admin Dashboard > OneUptime 健康狀態 > 全域探測器** 在每種版別上都會在 **探測器副本** 下列出每個已連線探測器在過去 5 分鐘內回報過的每個副本，以及它回報的內容：其版本、上次回報的時間、它有什麼問題以及從何時開始執行、它同時執行多少個檢查、合成瀏覽器檢查和網路裝置輪詢（以及最多可以執行多少個）、等待傳送的結果以及自啟動以來捨棄的結果、其最長停滯、其記憶體，以及它是否能 ping 和執行瀏覽器。OneUptime 健康狀態的某項發現所關注的數字會被標示：在結果或檢查遺失的地方為紅色，否則為琥珀色。OneUptime 健康狀態會先讀取每個已連線全域探測器的副本，然後讀取最近回報的自訂探測器的副本，總共最多 200 個探測器，因此即使連線了許多自訂探測器，也不會遺漏全域探測器的發現。

每個伺服器處理程序也會回報它讀到的自身設定。**OneUptime 健康狀態** 的頂部、`npm run doctor` 和 `HelmChart/Public/diagnose.sh` 會在下列情況說明：

- 伺服器處理程序並行執行不同版本超過 10 分鐘，並指出每個版本上的角色和主機。滾動升級會在幾分鐘內取代其 Pod，不會被回報；
- 每個處理程序都必須共用的設定在它們之間不一致超過 10 分鐘：`ENCRYPTION_SECRET`、`ONEUPTIME_SECRET`、`DATABASE_NAME`、`CLICKHOUSE_DATABASE`、`HOST` 和 `HTTP_PROTOCOL`，以及 app、ingest 和 worker 處理程序之間的 `SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY`。該發現會指出設定以及每一方的處理程序，但從不指出值。每個處理程序比較的是加上金鑰的指紋，從不比較值或其單純的雜湊，而且指紋從不離開伺服器；
- 有些處理程序設定了 `NODE_TLS_REJECT_UNAUTHORIZED=0` 或隨附的 `ENCRYPTION_SECRET`，而其他處理程序沒有，無論由哪個處理程序回應，都會指出它們；
- 某個設定在任何處理程序中有無效的值，並指出改用其預設值的角色，例如 `DATABASE_MAX_OPEN_CONNECTIONS (worker)`；
- 已連線的全域探測器執行的版本與伺服器的版本相差一個次要版本以上（在伺服器的版本已執行 10 分鐘之後），或其副本已並行執行不同版本 10 分鐘。伺服器的預先發行版本和測試組建不會被比較。

若要讓每個部分都使用同一個版本和相同的設定：

- **Docker Compose:** 在 `config.env` 中將每個設定設定一次，將它從任何為單一服務設定它的 `docker-compose.override.yml` 中移除，然後執行 `npm start`。它會以 `config.env` 指定的版本（`APP_TAG`）重新建立每個容器。`npm run update` 也會更新 Docker Compose 執行的探測器和 Runner。
- **Kubernetes:** 在你的 values 中為每個元件將每個設定設定一次，而不是在某一個元件的 `extraEnv` 中設定，然後執行 `helm upgrade`。當新的 Pod 沒有取代舊的 Pod 時，`kubectl rollout status deployment/<name>` 和 `kubectl describe pod <pod>` 會顯示原因。保留了你已變更之 Secret 舊值的 Pod，會在重新啟動時取得新值：`kubectl rollout restart deployment/<name>`。
- **你自己啟動的探測器或 Runner：** 為伺服器的版本拉取 `oneuptime/probe:<release>` 或 `oneuptime/runner:<release>`，然後再次啟動它。

## 從你的網路向外的連線

除非你變更設定，否則會建立以下五個連線：

- 應用程式每天一次向 GitHub 的 API（`api.github.com`）詢問是否有更新的版本。它也會讀取 OneUptime 發布的安全性公告，以便在某則公告影響你執行的版本時通知你的主管理員（[更新與安全性檢查](/docs/self-hosted/update-checks)）。要關閉它，請在 Helm Chart 中設定 `updateCheck.disabled: true`，或在 Docker Compose 的 `config.env` 中設定 `DISABLE_UPDATE_CHECK=true`。
- 應用程式每天一次把你的安裝位址與它執行的版本告知 `oneuptime.com`，以便 OneUptime 知道哪些安裝仍在執行有安全問題的版本。不會傳送任何關於你的使用者、專案或監控資料的內容。要關閉它，請在 Helm Chart 中設定 `instanceCheckIn.disabled: true`，或在 Docker Compose 的 `config.env` 中設定 `DISABLE_INSTANCE_CHECK_IN=true`。
- 勾選「通知我有關安全修補程式與新版本」註冊時（此選項預設已勾選），會把此人的姓名與電子郵件、其填寫的公司與電話號碼，以及你的安裝位址與版本傳送到 `oneuptime.com`。在無法存取網際網路的網路中，請取消勾選。關閉上方的每日呼叫後，表單不再提供此選項，也不會傳送任何內容。
- 在 Kubernetes 上，探測器在你叢集本身的 DNS 之後會改用公用解析器 `8.8.8.8` 與 `1.1.1.1`。將 `dnsConfig.nameservers` 設為 `[]`，即可讓所有查詢都留在你自己的 DNS 上。
- 每個探測器會向 google.com、facebook.com、microsoft.com、youtube.com 和 apple.com 詢問自己是否仍能連到網際網路：啟動時、每十分鐘，以及對公開位址的檢查失敗之後（[探測器失去網際網路存取時](/docs/probe/custom-probe#探測器失去網際網路存取時)）。要關閉它，請在 Helm Chart 中設定 `probes.<name>.internetAccessCheckEnabled: false`，或在 Docker Compose 的 `config.env` 中設定 `GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED=false`。

其他一切只有在你開啟時才會向外連線，並且每一項都有一個頁面列出需要放行的確切位址：

| 對外連線 | 用途 | 了解更多 |
| --- | --- | --- |
| 電子郵件（SMTP，或 SendGrid 的 API） | 通知與邀請 | [SMTP](/docs/emails/smtp) |
| Twilio | 簡訊與電話 | [Twilio 整合](/docs/self-hosted/twilio-integration) |
| OneUptime 的推播中繼，或 Expo | 行動推播通知 | [推播通知](/docs/self-hosted/push-notifications) |
| Slack 與 Microsoft Teams | 工作區通知與動作 | [Slack 整合](/docs/self-hosted/slack-integration) |
| LLM 供應商，例如 OpenAI、Anthropic、Microsoft Foundry，或你自己執行的模型 | OneUptime AI | [LLM 供應商](/docs/ai/llm-provider) |
| `oneuptime.com` | 線上啟用 Enterprise 授權 | [企業版](/docs/self-hosted/enterprise) |
| Let's Encrypt | OneUptime 自行申請的憑證：`PROVISION_SSL=true`（Helm Chart 中為 `ssl.provision`）時為你的安裝位址申請，以及為狀態頁的自有網域申請 | [狀態頁憑證](/docs/status-pages/branding-and-domains#ssl-憑證) |
| 憑證的簽發者，位址由憑證載明 | 詢問它是否已撤銷你的某個監測器所檢查的 `https` 位址的憑證 | [SSL 憑證監控](/docs/monitor/ssl-certificate-monitor) |
| ClamAV 的病毒碼更新，來自 `database.clamav.net` | 在你開啟 OneUptime 隨附的 ClamAV 後，對人們傳送的檔案進行惡意軟體掃描 | [惡意軟體掃描](/docs/forms/sharing-and-security#惡意軟體掃描) |
| 你設定的心跳 URL，例如 OneUptime Cloud 上「傳入請求」監測器的 URL | 在 OneUptime、其資料庫或其 worker 停止時，通知 OneUptime 之外的人 | [從外部監看 OneUptime](/docs/installation/docker-compose#從外部監看-oneuptime) |

反方向的連線——SendGrid 投遞傳入郵件、Slack 與 Microsoft Teams 回呼——需要 ingress 能從網際網路連到。應用程式和探測器可以連到哪些私有位址由你決定：請參閱[私有網路存取](/docs/self-hosted/private-network-access)。

OneUptime 的標誌就在它寄出的每封郵件之中，因此即使在無法連上網際網路的網路中也能顯示，開啟郵件時也不會向其他任何主機請求內容。你自己上傳的標誌也會放在郵件之中：你自己的標誌須是 PNG、JPEG 或 GIF，狀態頁的標誌可以是 PNG、JPEG、GIF、WebP 或 SVG，OneUptime 會把它做成與郵件頁首大小相稱的圖片。你上傳的其他圖片會從你的 OneUptime URL 顯示，因此閱讀這些郵件的人需要能夠連到它；字樣是文字而不是圖形的狀態頁 SVG 標誌也是如此。

## 後續步驟

:::cards
- [Docker Compose](/docs/installation/docker-compose): 在一台機器上安裝所有元件。
- [規模估算與容量規劃](/docs/installation/sizing): 每一層需要多少 CPU、記憶體和磁碟。
- [自訂探測器](/docs/probe/custom-probe): 在另一個網路中執行探測器。
- [企業版](/docs/self-hosted/enterprise): Enterprise 映像檔增加了什麼，以及授權如何運作。
:::
