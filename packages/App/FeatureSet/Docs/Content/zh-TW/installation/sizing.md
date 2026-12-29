# 規模與容量規劃

為使用 [Helm Chart](https://artifacthub.io/packages/helm/oneuptime/oneuptime) 在 Kubernetes 上自行託管的 OneUptime 規劃 CPU、記憶體和磁碟。分別為三個資料儲存（**ClickHouse**、**PostgreSQL** 和 **Valkey**）以及應用程式決定規模，從下面的某個級別開始，取得真實數據後再調整。

> [!IMPORTANT]
> Chart 的預設值不是正式環境的規模。沒有 `scale` 設定檔時，它執行的服務只 **要求少量 CPU 和記憶體**，總共約 2 個 CPU 和 4 GiB，PostgreSQL 和 ClickHouse 沒有記憶體限制，只有 **25 Gi** 的小磁碟區，這樣 Chart 才能安裝到任何叢集上。只要不是試用，就請依照您的遙測資料，設定 [起步級別](#起步級別) 所列的 `scale` 設定檔和磁碟區。

如果您改用單台伺服器上的 Docker Compose 安裝，決定規模會更簡單：請參閱[需求](/docs/installation/docker-compose#需求)（建議 16 GB 記憶體、8 核心和 400 GB 磁碟）。

:::cards
- [每個資料儲存的成長因素](#每個資料儲存的成長因素): 三個儲存隨三種不同的東西成長。
- [起步級別](#起步級別): 依您的遙測資料選擇 `scale` 設定檔和磁碟區。
- [高可用性](#高可用性): 每個資料儲存的複本與容錯移轉。
- [保留期](#保留期及其對儲存空間的影響): 讓磁碟成倍成長的設定。
:::

## 決定安裝規模

:::steps
1. 弄清楚您傳送多少遙測資料：每天多少 GB 的記錄、指標和追蹤。如果可以，在小型安裝上測量。
2. 決定保留多少天。保留期會讓 ClickHouse 的磁碟成倍成長（請參閱[保留期](#保留期及其對儲存空間的影響)）。
3. 用[儲存公式](#儲存公式)算出 ClickHouse 的磁碟，再依各自的章節算出 PostgreSQL 和 Valkey 的磁碟。
4. 在 [起步級別](#起步級別) 中找到您的遙測資料量和保留期，然後在 Helm values 中設定它給出的 `scale` 設定檔和磁碟區。
5. 為需要的資料儲存開啟[高可用性](#高可用性)，然後觀察實際用量並調整。
:::

## 每個資料儲存的成長因素

OneUptime 在正式環境中需要三個資料儲存。它們各自隨不同的東西成長，因此要分別決定規模。

```mermaid title="每個資料儲存隨什麼成長"
flowchart TB
    Tel["記錄、指標、追蹤"] -->|"擷取速率<br/>× 保留期"| CH[("ClickHouse")]
    State["監測器、<br/>事件、使用者、<br/>工作佇列"] -->|"實體數量、<br/>歷史和工作"| PG[("PostgreSQL")]
    Work["快取、<br/>計數器、鎖定"] -->|"活動量"| VK[("Valkey")]
```

| 資料儲存 | 儲存的內容 | 決定其大小的因素 |
| --- | --- | --- |
| **ClickHouse** | 所有遙測資料（記錄、指標、追蹤、例外、效能分析） | 遙測的 **擷取速率 × 保留期**。這約占您儲存空間的 95%，是最主要的成本。 |
| **PostgreSQL** | 設定和狀態（監測器、事件、警示、使用者、團隊、專案、工作流程、狀態頁面、儀表板）。背景工作的佇列 | **實體數量和歷史**，而不是遙測資料量。成長緩慢。寫入量隨工作成長。 |
| **Valkey** | 快取、計數器、鎖定和即時更新 | **活動量**：同時進行的要求、登入和開啟的頁面。受記憶體限制，規模不大。不是權威資料來源。 |

OneUptime 執行時從不需要物件儲存（S3、MinIO）。使用 Helm chart 時，ClickHouse 可以把較舊的遙測資料保存在您自己的 S3、GCS 或 Azure 儲存貯體中，作為其冷層：請參閱 [S3 / GCS / Azure 冷層分級](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/databases.md#s3--gcs--azure-cold-tiering)。備份到物件儲存同樣需要儲存貯體：CloudNativePG 的 Barman Cloud 外掛，或 ClickHouse 的 [clickhouse-backup](https://github.com/Altinity/clickhouse-backup)。Chart 自帶的 CloudNativePG 備份（`postgresOperator.cnpg.backup`）會建立磁碟區快照，不需要物件儲存。CloudNativePG 從不刪除舊快照：請自行清理，否則它們會不斷增加。

## ClickHouse：最主要的因素

幾乎所有儲存空間和大部分記憶體都用在 ClickHouse 上，因為每一行記錄、每個指標點、每個追蹤 span 和每個例外都存放在那裡。

### 儲存公式

```text
ClickHouse disk ≈ (daily raw telemetry GB ÷ compression) × (retention days + 1) × replicas × 1.3 (headroom)
```

每次午夜刪除之前，磁碟上會多出一天的資料（請參閱 [保留期](#保留期及其對儲存空間的影響)）。壓縮率取決於訊號類型；[起步級別](#起步級別) 採用 3，即日誌與指標混合時的壓縮率：

| 訊號 | 典型壓縮率 | 影響因素 |
| --- | --- | --- |
| 記錄 | 約 5:1 | 記錄的壓縮效果很好。 |
| 指標 | 約 2:1 | 標籤的 **基數** 高時，磁碟和記憶體的成長會比原始資料量更快。請保持較低的標籤基數。 |
| 追蹤 | 介於兩者之間 | 取決於您傳送的 span 屬性。 |

### 計算範例

一個由 **10 個叢集** 組成的叢集群，每個叢集約有 10 個節點和 100 個以 INFO 層級記錄的 Pod，大致會產生 **每個叢集 30 天 50–150 GB 的原始記錄**（每個叢集每天約 1.7–5 GB）。在整個叢集群範圍內，加上指標和追蹤並壓縮之後，大致按 **每天 5–15 GB 的壓縮遙測資料** 編列預算。

| 保留期 | 單一複本 | 2 個複本 + 30% 餘裕 |
| --- | --- | --- |
| 30 天 | ~150–450 GB | **~0.4–1.2 TB** |
| 90 天 | ~0.45–1.35 TB | **~1.2–3.5 TB** |

儲存空間 **與保留期成正比** 成長：90 天的時間範圍成本約為 30 天的三倍。

伺服器執行後，**Admin Dashboard → OneUptime 健康狀態 → 容量** 會顯示 ClickHouse 的磁碟用了多滿、最近 30 天的情況以及何時會填滿；當用量達到 80%，或預測將在 14 天內填滿時，主要管理員會收到電子郵件，到 90% 時會再收到一次。請參閱 [ClickHouse 磁碟](/docs/self-hosted/clickhouse-disk)。

### 記憶體與磁碟類型

- **使用 NVMe 或 SSD。** 遙測以寫入為主，並伴隨突發的彙總讀取；在傳統硬碟上 ClickHouse 會力不從心。
- **給 ClickHouse 充足的記憶體。** 彙總查詢非常耗記憶體。根據經驗，按 *熱* 資料（最近查詢過的壓縮資料）的 25–50% 配置記憶體，對於任何真正的正式叢集群，實際下限為 16 GB。
- **控制指標的基數。** 它是影響 ClickHouse 記憶體和磁碟的最大單一因素。在收集指標的地方推行低基數的標籤規範，並留意使用中序列的數量。

## PostgreSQL：設定與狀態

PostgreSQL 儲存的是您的設定和運作狀態，而不是遙測資料，因此成長緩慢，與 ClickHouse 相比始終很小。即使是大型部署，通常也只有幾十 GB。預設的 **25 Gi** 磁碟區適合小型安裝；較大的安裝請規劃 50–100 GB，並為事件和警示歷史留出餘裕。

OneUptime 背景工作的佇列也保存在 PostgreSQL 中：探測器的結果、待命呼叫、通知、工作流程和排程的工作。每個工作是一列：排入佇列時寫入，worker 接手時和工作結束時變更，之後刪除。因此 PostgreSQL 的寫入量會隨監測器執行的檢查數量成長：請把它放在 SSD 上。每台處理佇列的伺服器還會保持一個連線開啟，用來得知新工作。只要 worker 跟得上，佇列佔用的空間就很少，因為每個佇列只保留最近完成的工作。當 worker 落後，或沒有伺服器處理某個佇列時，它的工作會堆積在 PostgreSQL 的磁碟上，直到執行為止：請參閱 [沒有伺服器處理佇列時](/docs/self-hosted/architecture#沒有伺服器處理佇列時)。

已解決的事件和警示會一直保留，直到每個專案選擇保留多久。要為每個專案設定上限，請在 **Admin Dashboard → 設定 → 伺服器 → 資料保留** 中設定 **最長保留時間**：請參閱 [整個伺服器的上限](/docs/incidents/settings#整個伺服器的上限)。

當應用程式、worker 和探測器的複本很多時，資料庫連線可能會先於儲存空間耗盡。每個 Pod 預設最多開啟 50 個連線，而內建的 PostgreSQL 允許 500 個。Chart 正是為此提供了選用的連線集區 **PgBouncer**（`pgbouncer.enabled`）：複本很多的部署請開啟它。

## Valkey：快取、計數器與鎖定

快取層執行 [Valkey](https://valkey.io)（Redis 7.2 的 BSD 授權分支），用作快取，並用於速率限制等計數器、鎖定和即時更新。任何支援 Redis 通訊協定的伺服器都可以取代它，下面的規模建議同樣適用。它 **受記憶體限制**，持久化 **預設關閉**：它不是權威資料來源，可以重建。背景工作在 PostgreSQL 中等待，因此積壓的工作不會佔滿它；大多數部署有 2–8 GB 記憶體就夠了。Chart 為它設定 4 Gi 的記憶體限制，並把它的資料上限定為其中的 75%，即 3 GiB（`valkey.maxmemory`），達到上限後它會拒絕寫入。它的逐出原則是 `noeviction`，因此要留意它的記憶體：記憶體填滿後，誰也無法登入。

## 應用程式的運算資源

除了資料儲存，還要為無狀態工作負載決定規模。在您設定它們的 `resources` 之前，每個工作負載都以 **少量要求和一個記憶體限制** 執行：應用程式、每個探測器及其 `browser-runner` 4 Gi，Worker 和遙測寫入器 3 Gi，輸入閘道 2 Gi，沒有 CPU 限制。您在工作負載的 `resources` 中設定的內容會取代這一切，所以請同時設定它的要求和限制。每個工作負載只有一個複本，只有遙測寫入器有兩個。

| 工作負載 | values 鍵 | 隨什麼成長 |
| --- | --- | --- |
| App：儀表板、API 和擷取 | `app` | 使用者、API 呼叫和傳入的遙測資料 |
| Worker（與應用程式拆分時） | `worker` | 遙測資料和背景工作處理 |
| 探測器 | `probes` | 使用中監測器的數量 |
| 輸入閘道 | `nginx` | 要求量 |
| 遙測寫入器（開啟時） | `telemetryWriter` | 不隨負載成長：它把每次遙測插入批次寫入 ClickHouse，因此依 ClickHouse 能承受的量決定規模 |

容器的記憶體上限（`resources.limits.memory`）就是每個服務最多可用的記憶體：需要更多記憶體的服務會被 Kubernetes 終止並重新啟動。若要給它更多記憶體，請提高上限。它們都不再執行 Node.js，因此沒有需要設定大小的堆積，`NODE_OPTIONS` 也不會改變任何東西。

Chart 內建 **KEDA**，因此應用程式、worker、探測器和全域 Runner 可以依佇列積壓自動調整規模。請同時開啟 `keda.enabled` 和每個服務自己的 `keda.enabled`（例如 `app.keda.enabled`）。使用 `scale` 設定檔時，對於該設定檔執行的 worker、關鍵 worker、遙測寫入器和擷取層，只開啟 `keda.enabled` 就夠了：它們自己的 `keda.enabled` 預設不設定，設為 `false` 可讓其中任何一個不使用 KEDA。在尚未安裝 KEDA 的叢集上，同一次安裝會把 KEDA 一起裝好：請參閱 Chart 的 [KEDA 指南](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Keda.md)。KEDA 不管理的服務可以改用以 CPU 或記憶體為依據的自動調整器（`autoscaling`）。

您不需要為應用程式的複本設定黏性工作階段（sticky sessions）。頁面透過一個 WebSocket 開啟即時更新：只需要一次請求，之後連線會一直留在回應它的應用程式 Pod 上。在封鎖 WebSocket 的網路中，瀏覽器會改用 HTTP 長輪詢，長輪詢的所有請求都必須到達同一個應用程式 Pod，而輸入閘道會把它們留在同一個 Pod 上：閘道對第一個請求的回應會設定 `oneuptime_realtime_route` Cookie，指出回應的應用程式 Pod，之後頁面的請求只要該 Pod 仍在執行，就會送往該 Pod。閘道透過它到應用程式的連線池做到這一點：設定 `nginx.upstreamKeepalive.enabled: false` 時，閘道會把每個請求送往任意一個應用程式 Pod，長輪詢只有在應用程式只有一個複本時才能運作。如果由您自己的 Ingress 控制器代替閘道把請求送往應用程式（`nginx.enabled: false`），請在那裡為 `/realtime` 設定以 Cookie 為基礎的親和性。

## 執行大量監控

每個探測器的每個 worker 都會分批向應用程式 Pod 索取到期的監控，每個到期的監控只會交給其中一個 worker。所有每分鐘檢查的監控都在每分鐘開始時一起到期，因此關鍵在於一整分鐘的監控能多快分發出去。檢查頻率較低的監控在其間隔內各有自己的分鐘，因此每分鐘只有其中一部分到期：請參閱 [探測器何時檢查](/docs/monitor/criteria-and-statuses#探測器何時檢查)。以下數據是此前在 39,700 個監控（28,200 個每分鐘檢查，11,500 個每五分鐘檢查，且全部在同一分鐘）和一個有 20 個複本的探測器上測得的，每條資料庫陳述式都像在忙碌的資料庫上一樣，比閒置機器慢 50 或 100 ms。

### 以更大的批次分發監控

把每個探測器的擷取上限（Helm Chart 中為 `monitorFetchLimit`，其他情況下為 `PROBE_MONITOR_FETCH_LIMIT`）從 10 提高到 50。這樣每個請求以大致相同的成本分發五倍的監控。在三個應用程式 Pod、陳述式慢 50 ms 的情況下，每分鐘的 28,200 個監控在 19 秒內分發完畢，上限為 10 時需要 44 秒；每五分鐘到期的 39,700 個監控也在 19 秒內分發完畢，上限為 10 時需要 57 秒。此時探測器的一個複本最多同時執行 worker 數 × 擷取上限個檢查，3 個 worker 時為 150 個：請為它提供相應的記憶體，或增加複本。

```yaml
probes:
  one:
    monitoringWorkers: 3
    monitorFetchLimit: 50
```

### 保持排程上限的預設值

`PROBE_SCHEDULING_MAX_CONCURRENT_REQUESTS`（`app.probeSchedulingMaxConcurrentRequests`）是每個應用程式 Pod 同時處理的探測器請求數：其資料庫連線集區的五分之一，即 50 個中的 10 個。每個 Pod 都有自己的上限，所以你新增的應用程式 Pod 會帶來各自的上限。在 39,700 個監控同時到期、陳述式慢 100 ms 的情況下，一個探測器從一個應用程式 Pod 每秒獲得 313 個監控，三個 Pod 時為 659 個，六個時為 763 個；把上限提高到 20 多了 7%。單獨一個探測器可以使用 Pod 的所有名額，相互競爭的探測器則公平分配名額。Test Monitor 執行有自己的 2 個名額，因此無論監控多忙，測試都會在探測器每十秒一次的輪詢內送達探測器。只有當探測器請求不斷等待名額而資料庫仍有餘裕時才提高上限，並同時提高該 Pod 的資料庫連線集區。

### 一個探測器還是多個

把每個監控放在它需要從那裡檢查的探測器上。無論同時有多少複本請求，每個到期的監控只交給其探測器的一個複本，所以一個有很多複本的探測器和很多探測器一樣跟得上。如果監控延遲而沒有請求在等待名額，表示探測器不夠：增加複本，或讓 KEDA 依每個探測器到期的監控數對其擴縮。

### 依探測器所等待的內容自動擴縮

應用程式連接埠上的 `/metrics/probe-scheduling` 彙總了每個應用程式 Pod 過去一分鐘的情況。除了 CPU 和記憶體，用 KEDA 依其 `queueDepth` 擴縮應用程式 Pod，並在監控分發延遲時發出警示：

```yaml
keda:
  enabled: true
app:
  keda:
    enabled: true
    probeSchedulingQueueDepthThreshold: 5
```

| 欄位 | 含義 |
| --- | --- |
| `queueDepth` | 目前所有應用程式 Pod 上等待名額的探測器請求數。連續數分鐘大於 0：增加應用程式 Pod。 |
| `slotWaitP95Ms` | 在最忙的應用程式 Pod 上，請求等待名額的時間。 |
| `refusalsPerMinute` | 收到伺服器忙碌回覆的探測器請求數。 |
| `reconnectsAskedPerMinute` | 要求探測器的連線重新連線的回覆數，讓它的下一個請求可以送往另一個應用程式 Pod：應用程式 Pod 積壓時每秒幾次。連續數分鐘大於 0：增加應用程式 Pod。 |
| `dispatchLagP95Seconds` | 監控在其間隔使其到期之後延遲了多久才分發出去。在沒有請求等待時接近你最短的間隔：增加探測器複本。 |
| `monitorsLateByAnIntervalPerMinute` | 延遲了整整一個間隔才分發的監控：即被略過的檢查。 |
| `monitorTestWaitP95Seconds` | Test Monitor 執行等待探測器的時間。 |

## 起步級別

找出您每天傳送的遙測資料量和保留時間，然後在 Helm values 中設定該列的 `scale` 設定檔和磁碟區。標示為「設定檔預設」的磁碟區，是設定檔為新安裝提供的大小；其他的請自行設定，即 `clickhouse.persistence.size` 和 `postgresql.primary.persistence.size`。Helm chart 的 [規模估算頁面](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/sizing.md) 有相同的表格，並列出每個設定檔執行的所有內容。

| 每天的遙測資料（壓縮前） | 保留時間 | `scale` | ClickHouse 磁碟區 | PostgreSQL 磁碟區 | Pod 至少要求 | Docker Compose |
| --- | --- | --- | --- | --- | --- | --- |
| 最多 7 GB | 15 天 | `small` | 50Gi，設定檔預設 | 25Gi，設定檔預設 | 2.0 個 CPU、4.1 GiB | `docker-compose.yml` |
| 最多 7 GB | 30 天 | `small` | 100Gi | 25Gi，設定檔預設 | 2.0 個 CPU、4.1 GiB | `docker-compose.yml` |
| 最多 30 GB | 15 天 | `medium` | 200Gi，設定檔預設 | 100Gi，設定檔預設 | 9.9 個 CPU、19.8 GiB | `docker-compose.yml` 和 `docker-compose.scale.yml` |
| 最多 30 GB | 30 天 | `medium` | 400Gi | 100Gi，設定檔預設 | 9.9 個 CPU、19.8 GiB | `docker-compose.yml` 和 `docker-compose.scale.yml` |
| 最多 30 GB | 90 天 | `medium` | 1200Gi | 100Gi，設定檔預設 | 9.9 個 CPU、19.8 GiB | `docker-compose.yml` 和 `docker-compose.scale.yml` |
| 最多 100 GB | 30 天 | `large` | 2 個分片各 1Ti，設定檔預設 | 500Gi，設定檔預設 | 44.3 個 CPU、131.3 GiB | 無 |
| 最多 100 GB | 90 天 | `large` | 2 個分片各 2Ti | 500Gi，設定檔預設 | 44.3 個 CPU、131.3 GiB | 無 |
| 最多 400 GB | 90 天 | `petabyte` | 4 個分片各 4Ti，設定檔預設 | 2Ti，設定檔預設 | 119.0 個 CPU、348.0 GiB | 無 |

ClickHouse 的磁碟區大小來自 [儲存公式](#儲存公式)，而非實際測量的安裝：請觀察您自己的磁碟並調整，如 [先測量再決定](#先測量再決定) 所述。`large` 和 `petabyte` 列在新安裝上需要 `highAvailability: true`：它會在 Altinity operator 上執行 ClickHouse，使用設定檔的分片數，每個分片兩個副本。表中的磁碟區是每個副本的大小，以 `clickhouseOperator.altinity.persistence.size` 設定，PostgreSQL 的則以 `postgresOperator.cnpg.persistence.size` 設定。

這些要求是 OneUptime 的 Pod 和內建資料庫在 Pod 數量最少時（自動擴縮新增任何 Pod 之前）的要求。使用 `highAvailability` 時，operator 會以更多 Pod 執行資料庫，每個 Pod 有自己的要求：三個 PostgreSQL 執行個體、每個 ClickHouse 分片兩個副本，以及三個 ClickHouse Keeper 節點。Docker Compose 在一台伺服器上執行所有內容，因此最多到 `medium`，並使用該列所列的檔案（請參閱 [Docker Compose](/docs/installation/docker-compose)）。

設定檔只決定新磁碟區的大小。對於已有磁碟區的安裝，請設定較大的大小並執行 `helm upgrade`：在儲存類別允許的情況下，Chart 會就地擴充每個磁碟區。

每個接收遙測資料的 Pod 還會把資料寫入其節點自身磁碟上的日誌，直到 ClickHouse 將其儲存。如果節點的磁碟較小或較慢，請為該日誌提供一個磁碟區：將 Chart 的 `telemetryWal.volume` 設定為 `claim` 並使用更快的 `telemetryWal.storageClass`，或設定為 `memory`。Chart 的[設定頁面](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#telemetrys-write-ahead-log)對它們進行了比較。

這些級別用於決定 OneUptime 後端的規模。在每個受監控叢集上安裝的代理程式請參閱 [Kubernetes 代理程式](/docs/telemetry/kubernetes-agent)頁面，那裡也介紹如何減少它傳送的資料量。

## 高可用性

Chart 內建的資料儲存預設以 **單一執行個體** 執行，在每個 `scale` 設定檔下都是如此。在新安裝上，`highAvailability: true` 只需一項設定，就能讓 PostgreSQL 和 ClickHouse 具備高可用性：

| 資料儲存 | 實現高可用性 |
| --- | --- |
| **PostgreSQL** | `highAvailability: true` 會在內建的 [CloudNativePG](https://cloudnative-pg.io) operator（`postgresOperator.cnpg.enabled`）上執行它，使用 **3 個執行個體**（`postgresOperator.cnpg.instances`）：一個主要執行個體和兩個熱待命執行個體，並自動容錯移轉。 |
| **ClickHouse** | `highAvailability: true` 會在內建的 [Altinity](https://github.com/Altinity/clickhouse-operator) operator（`clickhouseOperator.altinity.enabled`）上執行它，使用 **每個分片 2 個或更多副本**（`clickhouseOperator.altinity.cluster.replicasCount`）。它內建的 ClickHouse Keeper 執行 **3 個節點** 以形成仲裁。當單一節點的磁碟或記憶體成為瓶頸時，再新增分片（`shardsCount`）。 |
| **Valkey** | Chart 不會複寫 Valkey：快取仍是**單一 Pod**。若要讓快取能夠容錯移轉，請讓 OneUptime 指向您自己的、搭配 Sentinel 的 Redis 或 Valkey（`externalValkey.sentinel`），或指向代管服務的主要端點（`externalValkey`），而不是叢集模式的端點。 |

> [!WARNING]
> `highAvailability: true` 不會搬移任何資料。在現有安裝上，單一執行個體資料庫會留在原處，安裝說明會輸出把每個資料庫搬到其 operator 上的升級步驟，如 Chart 指南所述：[PostgreSQL](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/MigratePostgresStandaloneToOperator.md) 和 [ClickHouse](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/MigrateClickhouseStandaloneToOperator.md)。自行開啟任一 operator 都會啟動一個新的空白資料庫，因此在資料搬移之前，Chart 會拒絕這麼做。

## 保留期及其對儲存空間的影響

遙測保留期是 **以天計算的 ClickHouse TTL**。每個版本都有專案的預設值，位於 **專案設定 > 遙測與 APM > 資料保留**（**預設保留期（天）**）；未設定時為 15 天。[Enterprise Edition](/docs/self-hosted/enterprise) 增加了覆寫設定：依訊號（記錄、追蹤、指標、效能分析）、依記錄嚴重性和追蹤狀態，以及依服務或資源。

記錄、指標、追蹤、例外和效能分析資料在保留期結束後的第一個午夜（ClickHouse 伺服器時間）按天刪除，這樣 ClickHouse 不必在資料到期期間每隔幾小時重寫每一天的資料。每種保留期各自到期：保留 90 天的錯誤追蹤不會讓同一天的其餘追蹤繼續留在磁碟上。在午夜之前，磁碟上最多還會多保留一天的資料：請按 **保留天數 + 1** 為記錄、指標、追蹤、例外和效能分析資料決定規模。

由於保留期會讓 ClickHouse 的儲存空間成倍成長，請在決定磁碟規模之前先決定保留期。若要把較舊的遙測資料保存在較便宜的儲存空間，Helm chart 可以在 ClickHouse 填滿其磁碟區時，把它們移到您自己的 S3、GCS 或 Azure 儲存貯體：請參閱 [S3 / GCS / Azure 冷層分級](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/databases.md#s3--gcs--azure-cold-tiering)。如果出於合規需要保留多年，請延長保留時間範圍，並相應地決定 ClickHouse 儲存空間或其儲存貯體的規模，或匯出到您選擇的外部封存。

## 先測量再決定

遙測資料量會因應用程式記錄的詳細程度、命名空間數量、擷取間隔以及是否在某處開啟了 DEBUG 記錄而相差極大。請把上面的級別當作起點：**從您的環境中至少收集四週的資料**，測量每種訊號每天的實際 GB 數，再根據真實資料決定保留期和儲存規模。

OneUptime 執行後，**Admin Dashboard → OneUptime 健康狀態 → 容量** 會在 **容量規劃** 下替您測量這些數字。它會加總最近 30 天每天的遙測資料用量，算出 ClickHouse 的磁碟最終會穩定在多少，並讀取容量檢查。上面的級別說明從哪裡起步，而不是某個設定檔的上限。只有在沒有選擇設定檔時，規劃才依級別來定；一旦伺服器上有資源不足，它會指出更大的設定檔：某個限制即將達到，或遙測資料送達的速度比 ClickHouse 儲存的速度快而遭到拒絕。它會說明測量了什麼、涵蓋哪些天，並輸出要做的變更：在 Kubernetes 上，是設定 `scale` 的 `helm upgrade`，以及在 ClickHouse 的磁碟區容納不下其資料穩定量再多一半時，磁碟區的大小；在 Docker Compose 上，則是在 `npm start` 之前要加入的 `config.env` 行。

## 後續步驟

:::cards
- [Docker Compose](/docs/installation/docker-compose): 單一伺服器安裝的需求。
- [自行託管架構](/docs/self-hosted/architecture): 各元件如何協同運作。
- [Kubernetes 代理程式](/docs/telemetry/kubernetes-agent): 傳送叢集遙測資料的收集器。
- [Enterprise Edition](/docs/self-hosted/enterprise): 保留期覆寫設定和其他 Enterprise 功能。
:::
