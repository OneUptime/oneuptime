# Docker Swarm 代理程式

OneUptime Docker Swarm 代理程式會監控 Docker Swarm 叢集：它的節點、服務、工作、堆疊、overlay 網路、密碼、設定和磁碟區，以及每個容器的指標和日誌。你在 swarm 管理節點上用 Docker Compose 執行它，叢集就會連同這些內容一起出現在 OneUptime 中。[Docker Swarm 監控](/docs/monitor/docker-swarm-monitor) 會根據收到的資料發出警示。

:::cards
- [安裝代理程式](#安裝代理程式): 在管理節點上使用安裝指令碼或 Docker Compose。
- [代理程式收集的內容](#代理程式收集的內容): 清單、叢集計數，以及容器指標和日誌。
- [AI 代理程式](#ai-代理程式): 讓 OneUptime AI 在調查時讀取 swarm。
- [疑難排解](#疑難排解): 一個診斷指令碼，以及常見問題。
:::

## 運作方式

代理程式是三個容器，全部定義在一個 `docker-compose.yml` 中：

1. **Collector**：一個 OpenTelemetry Collector，會讀取 `docker_stats` 取得每個容器的指標、追蹤容器的日誌檔，並追蹤清單快照檔案。它會為所有資料加上你的叢集名稱（`docker.swarm.cluster.name`），為每個工作的指標加上其服務和節點，並透過 OTLP 傳送到 OneUptime。
2. **清單輪詢器**：一個以 `curl` 和 `jq` 組成的小型 sidecar 容器，每 5 分鐘走訪一次 swarm 管理節點的 API（`/nodes`、`/services`、`/tasks`、`/networks`、`/secrets`、`/configs`、`/volumes`），並根據服務標籤 `com.docker.stack.namespace` 推斷出堆疊。它會為每個物件寫入一行 JSON，由 Collector 轉送。 它還會每分鐘讀取每個節點是否就緒，以及每個服務需要和正在執行的複本數，並將其寫為指標（從代理程式檔案版本 0.161.3 起）。
3. **AI 代理程式**：`oneuptime-docker-swarm-ai-agent`，會在 OneUptime AI 調查此叢集上的事件或警示時，執行它要求的 `docker` 命令。除非你允許修正，否則它是唯讀的（請參閱 [AI 代理程式](#ai-代理程式)）。

```mermaid title="管理節點上的三個容器"
flowchart TB
    api["管理節點上的<br/>Docker Engine API"]
    files["容器統計資料<br/>和日誌檔"]
    poller["清單輪詢器"] -->|"每 5 分鐘"| api
    poller -->|"共用磁碟區上的<br/>JSON 行"| collector["Collector"]
    files --> collector
    collector -->|"OTLP"| oneuptime["OneUptime"]
    oneuptime -->|"調查事件<br/>或警示"| ai["Docker Swarm AI 代理程式"]
    ai -->|"docker 命令"| api
```

叢集會隨其第一批資料，以你設定的叢集名稱自行註冊。

## 開始之前

- 一個用來執行代理程式的 swarm **管理** 節點：清單輪詢器和 AI 代理程式呼叫的 API 端點只有管理節點才會回應。
- Docker Engine 20.10 或更新版本，搭配 Docker Compose v2 外掛程式。
- 一把擷取金鑰。在 **專案設定 → 遙測與 APM → 擷取金鑰** 下建立一把並複製其值。
- 從節點到你的 OneUptime URL 的輸出 HTTPS。

### 在哪裡執行代理程式

請在管理節點上執行它。Collector 回報的是它所在節點的容器，因此若要取得所有節點的容器指標，請在每個節點上執行 Collector，並且都使用相同的 `DOCKER_SWARM_CLUSTER_NAME`；清單輪詢器和 AI 代理程式只需在一個管理節點上執行。`install.sh` 在非管理節點上不會安裝 AI 代理程式（並會移除先前在那裡安裝的 AI 代理程式）。即使在工作節點上啟動了 AI 代理程式，它也永遠不會為叢集註冊：它會一直等到所在節點成為管理節點，因此無法取代管理節點上的 AI 代理程式。要以 swarm 堆疊而不是 Compose 部署代理程式嗎？請用限制條件 `node.role == manager` 讓清單輪詢器和 AI 代理程式留在管理節點上。

## 安裝代理程式

:::steps
### 安裝並啟動代理程式

每個 OneUptime 都提供其自身發行版本的代理程式安裝指令碼和檔案：下面的命令從 `https://oneuptime.com` 下載它們，因此在自行架設的 OneUptime 上請把這個位址換成你的 URL。安裝指令碼會先儲存為 `install.sh`，讓你可以在執行前先閱讀它。

:::tabs
@tab install.sh
下載安裝指令碼並在管理節點上執行：

```bash
curl -fsSL https://oneuptime.com/install/docker-swarm-agent -o install.sh
sh install.sh
```

指令碼會詢問你的 OneUptime URL、擷取金鑰和叢集名稱。它會安裝到 `/opt/oneuptime-docker-swarm-agent`，寫入一個只有擁有者能讀取的 `.env` 檔案（其中以節點的主機名稱作為 `DOCKER_SWARM_NODE_NAME`），並啟動全部三個容器。加上 `--no-ai-agent` 即可不安裝 AI 代理程式。
@tab Docker Compose
從你的 OneUptime 下載 `docker-compose.yml`、`otel-collector-config.yaml` 和 `inventory-snapshot.sh` 到管理節點上的一個新資料夾中：

```bash
curl -fsSLO https://oneuptime.com/install/docker-swarm-agent/docker-compose.yml
curl -fsSLO https://oneuptime.com/install/docker-swarm-agent/otel-collector-config.yaml
curl -fsSLO https://oneuptime.com/install/docker-swarm-agent/inventory-snapshot.sh
chmod +x inventory-snapshot.sh
```

在它們旁邊建立一個 `.env` 檔案。它存放著擷取金鑰，因此請用 `chmod 600 .env` 保持其私密：

```bash title=".env"
ONEUPTIME_URL=https://oneuptime.com
ONEUPTIME_INGESTION_KEY=your-telemetry-ingestion-key
DOCKER_SWARM_CLUSTER_NAME=my-swarm
```

在其中加入節點的名稱。Collector 會把它加到該節點的容器指標上：

```bash
echo "DOCKER_SWARM_NODE_NAME=$(docker info --format '{{.Name}}')" >> .env
```

啟動代理程式：

```bash
docker compose up -d
```
:::

### 檢查代理程式是否正在執行

```bash
docker compose ps
docker compose logs --tail 50 oneuptime-docker-swarm-agent oneuptime-docker-swarm-inventory
```

`docker compose ps` 會列出三個容器：Collector（`oneuptime-docker-swarm-agent`）、清單輪詢器（`oneuptime-docker-swarm-inventory`）和 AI 代理程式（`oneuptime-docker-swarm-ai-agent`）。

### 在 OneUptime 中找到叢集

開啟 **產品 → 基礎設施 → Docker Swarm → 所有叢集**。叢集會在幾分鐘內出現，在第一次清單快照之後的 5 分鐘內，其 **節點**、**服務**、**任務**、**堆疊**、**網路**、**密鑰**、**組態** 和 **磁碟區** 頁面會填入內容。叢集的 **拓撲** 頁面將其堆疊、服務、工作和節點繪製在一張地圖上：請參閱 [拓撲](/docs/telemetry/topology#開啟資源自己的地圖)。
:::

## 環境變數

安裝指令碼會將前四個寫入 `/opt/oneuptime-docker-swarm-agent/.env`；Docker Compose 安裝則會從 `docker-compose.yml` 旁邊的 `.env` 中讀取它們。在那裡新增或變更其中任何一個，然後在該資料夾中執行 `docker compose up -d`。

| 變數 | 必要 | 說明 |
| --- | --- | --- |
| `ONEUPTIME_URL` | 是 | 你的 OneUptime URL，例如 `https://oneuptime.com` 或你的自行託管執行個體。如果執行個體只支援 HTTP，請使用 `http://` 及其連接埠。 |
| `ONEUPTIME_INGESTION_KEY` | 是 | 來自 **專案設定 → 遙測與 APM → 擷取金鑰** 的擷取金鑰。 |
| `DOCKER_SWARM_CLUSTER_NAME` | 否 | 叢集在 OneUptime 中的名稱，也是匯合每個節點資料的鍵：會作為 `docker.swarm.cluster.name` 資源屬性加到所有資料上。請保持不變：之後變更它會註冊另一個叢集。預設為 `docker-swarm`。 |
| `DOCKER_SWARM_NODE_NAME` | 否 | 節點的名稱，會作為 `docker.swarm.node.name` 資源屬性加到其容器的指標和日誌上，[Docker Swarm 監控](/docs/monitor/docker-swarm-monitor#監測器設定) 會依它篩選。安裝指令碼會將它設為節點的主機名稱，也就是 `docker node ls` 顯示的名稱。留空：不加上節點名稱。 |
| `DOCKER_INVENTORY_INTERVAL_SECONDS` | 否 | 清單輪詢器拍攝快照的頻率，單位為秒。預設為 `300`。 |
| `DOCKER_API_VERSION` | 否 | Collector 和清單輪詢器使用的 Docker Engine API 版本。預設為空：它們使用常駐程式自己的版本，因此從 20.10 起的每個 Docker Engine 都能使用。僅在需要固定某個版本時才設定它（請參閱 [疑難排解](#疑難排解)）。除非你指定一個版本，否則 AI 代理程式會自行協商。 |
| `ONEUPTIME_LOG_OPERATOR_1` 到 `ONEUPTIME_LOG_OPERATOR_5` | 否 | 你自己的 Collector operators，每個都以 JSON 形式提供，用於代理程式讀取不了的日誌格式。請參閱 [讀取自訂日誌格式](#讀取自訂日誌格式)。 |

AI 代理程式自己的設定請見 [AI 代理程式](#ai-代理程式)。

## 代理程式收集的內容

| 訊號 | 來源 | 顯示位置 |
| --- | --- | --- |
| 節點、服務、工作、堆疊、網路、密碼、設定和磁碟區 | 清單輪詢器，來自 swarm 管理節點的 API | 叢集的清單頁和詳細資料頁 |
| 叢集計數（就緒的節點、執行中的工作、服務、堆疊等） | 同一個快照 | 概覽中的計數標籤和側邊選單上的徽章 |
| 每個節點是否就緒和每個服務的複本，每分鐘 | 清單輪詢器，作為指標 `docker.swarm.node.ready`、`docker.swarm.service.replicas.desired` 和 `docker.swarm.service.replicas.running` | Node Not Ready 和 Service Replicas Mismatch 警示，以及 **指標** 頁面 |
| 容器的 CPU、記憶體、處理程序數和運作時間 | `docker_stats` 接收器 | **指標** 頁面 |
| 容器的 stdout 和 stderr 日誌 | `filelog` 接收器 | **日誌** 頁面 |

每個工作的指標都帶有其容器的身分，由 `docker_stats` 接收器加上（`container.name`、`container.image.name`、`container.id` 和 `container.runtime=docker`）；還帶有其服務和所在節點的 ID，由 Collector 從 Swarm 加在工作上的標籤複製而來（`docker.swarm.service.name` 和 `docker.swarm.node.id`）；以及來自 `DOCKER_SWARM_NODE_NAME` 的節點名稱（`docker.swarm.node.name`）。[Docker Swarm 監控](/docs/monitor/docker-swarm-monitor#監測器設定) 會依這些屬性篩選。

### 它與 Docker 代理程式有何不同

[Docker 代理程式](/docs/telemetry/docker-host) 為單一主機建立模型，並為所有資料加上 `host.name`。Docker Swarm 代理程式刻意加上 `docker.swarm.cluster.name`，而從不加上 `host.name`：這樣 OneUptime 會將資料歸到 swarm 叢集下，而不是把每個節點註冊為獨立的主機。

## 叢集頁面顯示的內容

叢集頁面讀取同一份清單，並像 `docker node ls` 和 `docker service ls` 那樣依 Docker 本身的規則判斷，因此概覽、清單以及節點、服務或任務自己的頁面始終一致：

- **概覽**：swarm 的健康狀態，以及 **需要注意**：哪些東西已損壞或需要查看，最緊急的在前，每項都附有原因和 Docker 本身的錯誤。當機的節點、其他管理節點無法連線的管理節點、即將失去管理節點多數的 swarm、沒有任何複本在執行或複本不足的服務、已暫停或已回復的滾動更新、反覆失敗的任務。下方可以一眼看到每個節點。
- **節點**、**服務** 和 **任務**：每一列的狀態使用相同的措辭和顏色，並附有原因。
- 節點、服務或任務自己的頁面：其中需要查看的問題、它的任務、它上面未解決的項目、監看它的警示（一步即可開啟），以及 Docker 回報的相關資訊。

## 用專案標籤標記叢集

以 `oneuptime.label.` 開頭的資源屬性會成為叢集上的專案標籤：`oneuptime.label.<dimension>=<value>` 就是標籤 `<dimension>:<value>`。在 `otel-collector-config.yaml` 的 `resource` 處理器中，緊鄰 `docker.swarm.cluster.name` 新增這些屬性：

```yaml
processors:
  resource:
    attributes:
      # ...existing attributes...
      - key: oneuptime.label.team
        value: platform
        action: upsert
      - key: oneuptime.label.env
        value: production
        action: upsert
```

Collector 只在啟動時讀取其設定：請執行 `docker compose restart oneuptime-docker-swarm-agent`。之後叢集會顯示標籤 `team:platform` 和 `env:production`。標籤比對不區分大小寫，因此現有的 `Production` 標籤會被重複使用而不是重複建立，而且代理程式絕不會移除別人在 OneUptime 中新增的標籤。

## 讀取自訂日誌格式

代理程式能讀取大多數程式所寫格式中的等級。對於它讀取不了的格式，例如公司內部的格式，最多可以給它五個你自己的 Collector operators，每個都以 JSON 形式寫在 `ONEUPTIME_LOG_OPERATOR_1` 到 `ONEUPTIME_LOG_OPERATOR_5` 中。它們會作用於每一行容器日誌，時機是在代理程式讀取其容器和串流之後，在讀取該行的等級之前。若要設定某一行的等級，請將它以代理程式能讀取的字詞寫入 `attributes.severity_text`，例如 `ERROR`、`warn` 或 `critical`，並把該行交給代理程式的第一步 `severity-router`。自行設定嚴重性的 operator（例如 `severity_parser`）的結果會被覆寫：代理程式會在你的 operators 之後讀取每一行的等級。

對於 `<<E>> payment failed` 這樣以字母表示等級的行，請在設定好該 operator 後執行安裝指令碼：

```bash
export ONEUPTIME_LOG_OPERATOR_1='{"type":"regex_parser","id":"inhouse-level","if":"body matches \"^<<[DIWEF]>> \"","regex":"^<<(?P<severity_text>[DIWEF])>> "}'
sh install.sh
```

指令碼會將每個 operator 用單引號括起來寫入 `.env`，並在取代你現有的 `.env` 之前，用 Collector 自己的 `validate` 檢查它們。如果 Collector 拒絕它們，指令碼會停止並顯示 Collector 的訊息，代理程式則會依原有設定繼續執行。已寫入 `.env` 的 operator，在你不帶它再次執行指令碼時會保留在那裡；含有單引號的 operator 會被拒絕，因為 `.env` 無法保存它。

使用 Docker Compose 時，將它們寫入 `docker-compose.yml` 旁邊的 `.env`，每個值都用單引號括起來，然後執行 `docker compose up -d`。`oneuptime-docker-swarm-agent-config-check` 服務會先執行同樣的檢查，只有檢查通過，代理程式才會啟動。

[Kubernetes 代理程式](/docs/telemetry/kubernetes-agent#讀取自訂日誌格式) 說明了範例中的 operators，Kubernetes 代理程式也接受這些 operators。

## 以 systemd 服務執行

若要讓代理程式隨節點啟動，並在失敗時重新啟動，請安裝它的 systemd 單元。它假設代理程式位於 `/opt/oneuptime-docker-swarm-agent`，也就是安裝指令碼放置它的位置：

```bash
sudo curl -fsSL https://oneuptime.com/install/docker-swarm-agent/systemd/oneuptime-docker-swarm-agent.service -o /etc/systemd/system/oneuptime-docker-swarm-agent.service
sudo systemctl daemon-reload
sudo systemctl enable --now oneuptime-docker-swarm-agent
```

## 升級代理程式

代理程式會回報其檔案的版本：即這些檔案執行的 Collector 版本，每當 OneUptime 只修改檔案而不更換 Collector 時，最後一位數字就會增加。當該版本早於此 OneUptime 版本提供的版本時，叢集的 **概覽** 頁面上代理程式版本旁會出現一個警告標誌。選取它即可查看這些命令。

在管理節點上再次執行安裝指令碼，並用相同的 URL、金鑰和叢集名稱回答它的問題。它會下載最新的檔案、提取映像檔並重新啟動代理程式：

```bash
curl -fsSL https://oneuptime.com/install/docker-swarm-agent -o install.sh
sh install.sh
```

指令碼會根據你的回答重新寫入 `.env`。它只保留 AI 代理程式的目標清單、AI 可以執行的操作（`ONEUPTIME_AI_INVESTIGATION`、`ONEUPTIME_AI_FIXES`）和你的日誌 operators（`ONEUPTIME_LOG_OPERATOR_1` 到 `ONEUPTIME_LOG_OPERATOR_5`）：請把你自己設定的任何變數加回去，例如 `DOCKER_API_VERSION`。開啟過 AI 修正嗎？請以 `ONEUPTIME_AI_ALLOW_WRITES=true sh install.sh` 執行它，讓修正保持開啟。之前沒有安裝 AI 代理程式嗎？請再次傳入 `--no-ai-agent`。

若使用 Docker Compose，請在代理程式的資料夾中重新下載這三個檔案（然後重新做一次你對 `docker-compose.yml` 所做的任何修改），再提取映像檔並重新啟動：

```bash
docker compose pull
docker compose up -d --force-recreate
```

Collector 版本固定在這些檔案中，因此只提取映像檔並不能讓代理程式升級。

## 解除安裝代理程式

```bash
cd /opt/oneuptime-docker-swarm-agent
docker compose down
```

## AI 代理程式

swarm 的 `docker-compose.yml`（以及 `install.sh`）也會執行 **Docker Swarm AI 代理程式**：第三個容器 `oneuptime-docker-swarm-ai-agent`（映像檔 `oneuptime/resource-ai-agent:{{RESOURCE_AI_AGENT_IMAGE_TAG}}`），會在 OneUptime AI 調查此叢集上的事件或警示時，執行它要求的唯讀 `docker` 命令——`docker node ls`、`docker service ps web --no-trunc`、`docker service logs --tail 200 web`——並且只在你允許時套用修正，例如對指定服務進行滾動重新啟動。它讀取與 Collector 相同的 `ONEUPTIME_URL`、`ONEUPTIME_INGESTION_KEY` 和 `DOCKER_SWARM_CLUSTER_NAME`，因此服務的正是這個叢集，並顯示在 OneUptime 中該叢集的 **人工智慧 → AI 代理程式** 頁面上。

- **AI 調查預設為開啟。** 代理程式連線後，OneUptime AI 會用它來調查該叢集上的事件和警示，叢集的 **概覽** 會顯示代理程式的狀態。若要停止，請在代理程式執行的位置設定 `ONEUPTIME_AI_INVESTIGATION=false`（AI 代理程式頁面上 **AI 可以執行的操作** 下的 **變更** 會顯示方法），或不安裝代理程式。
- 和清單輪詢器一樣，它 **必須在管理節點上執行**：節點、服務和工作命令只在管理節點上可用。在工作節點上，它什麼也不執行，並且在節點成為管理節點之前不會為叢集註冊（它的 `/status` 會說明原因）。每個叢集執行一個。
- 除非你在 `.env` 中設定 `ONEUPTIME_AI_ALLOW_WRITES=true` 並執行 `docker compose up -d`（或帶上該變數執行 `install.sh`；安裝程式會將其環境中的 `ONEUPTIME_AI_ALLOW_WRITES`、`ONEUPTIME_AI_INVESTIGATION`、`ONEUPTIME_AI_FIXES`、`ONEUPTIME_AI_WRITE_TARGETS` 和 `ONEUPTIME_AI_PROTECTED_TARGETS` 寫入 `.env`，再次執行時，除非你傳入該變數（即使為空），否則後四個變數會保留 `.env` 中已有的值），否則它是 **唯讀** 的；`ONEUPTIME_AI_WRITE_TARGETS`（服務和節點名稱的萬用字元模式，例如 `web_*,api_*`）會限制修正可以觸及的範圍。同一個 `.env` 中的 `ONEUPTIME_AI_FIXES` 決定修正如何執行——`ask-for-approval`（由人逐一核准）、`automatic` 或 `bypass-approval`——AI 代理程式頁面會以唯讀方式顯示它（[AI 可以執行的操作，由代理程式設定](/docs/ai/infrastructure-ai-agents#ai-可以做什麼由代理程式設定)）。無論處於哪種模式，清空節點一律需要人工核准。
- 它以 root 身分執行並掛載了 Docker 通訊端，因為該通訊端歸 root 所有——而在管理節點上，能使用該通訊端的人就能控制整個 swarm，無論是否帶 `:ro`。真正的限制是代理程式的命令原則：它絕不建立或移除服務或堆疊，絕不觸碰密碼或設定，也絕不變更它自己、Collector、清單輪詢器或 `ONEUPTIME_AI_PROTECTED_TARGETS`（服務和節點名稱的萬用字元模式）中的任何內容。
- `install.sh --no-ai-agent` 會不安裝它；也可以從 `docker-compose.yml` 中刪除 `oneuptime-docker-swarm-ai-agent` 服務。

它可以執行什麼、修正如何運作以及如何排解它的問題：[Infrastructure AI Agents](/docs/ai/infrastructure-ai-agents#docker-swarm-叢集)。

## 疑難排解

:::details 先執行診斷指令碼
代理程式隨附一個指令碼 [`troubleshoot.sh`](https://oneuptime.com/install/docker-swarm-agent/troubleshoot.sh)，它會檢查整條鏈路：各個容器、清單輪詢器是否在管理節點上（`docker node ls`）、快照檔案、加到所有資料上的叢集名稱、權杖的格式、Collector 自身的指標，以及 OneUptime 是否接受擷取金鑰。最後一項檢查最重要。OneUptime 會以 `401` 拒絕錯誤的金鑰（已停用的金鑰或瀏覽器金鑰為 `422`），而 Collector 只會每個批次記錄一行 `Exporting failed`，很容易被忽略。該指令碼會要求 `GET <url>/otlp/v1/validate`，直接得到 `200`（有效）或 `401`（無效）。請在管理節點上執行它：

```bash
curl -fsSL https://oneuptime.com/install/docker-swarm-agent/troubleshoot.sh -o troubleshoot.sh
bash troubleshoot.sh    # add -d <dir> if you installed outside /opt/oneuptime-docker-swarm-agent
```
:::

:::details 叢集始終沒有出現
先執行診斷指令碼。否則，請閱讀 Collector 的日誌（`docker compose logs oneuptime-docker-swarm-agent`），檢查 `.env` 中的 `ONEUPTIME_INGESTION_KEY` 和 `ONEUPTIME_URL` 是否正確，以及節點能否連到你的 OneUptime URL。
:::

:::details 沒有出現清單
檢查清單輪詢器是否在管理節點上執行：`docker node ls` 必須能在那裡成功執行。然後在它的日誌中尋找 `failed to emit ...` 行：`docker compose logs oneuptime-docker-swarm-inventory`。
:::

:::details 叢集變為已中斷連線
當 OneUptime 在 15 分鐘內沒有從叢集收到任何資料時，叢集會變為已中斷連線；OneUptime 每 5 分鐘檢查一次，而且它自身未在接收資料的時間不計入。請確保 Collector 容器持續執行：`docker compose ps` 會顯示它。
:::

:::details Collector 以 "client version is too new" 結束
Collector 的日誌顯示：

```text
Error: cannot start pipelines: failed to start "docker_stats" receiver:
Error response from daemon: client version 1.44 is too new.
Maximum supported API version is 1.41
```

常駐程式支援的最高 API 版本低於 Collector 要求的版本（Docker Engine 20.10 最高為 `1.41`），因此 `docker_stats` 接收器無法啟動，容器會不斷重新啟動。除非 `DOCKER_API_VERSION` 指定了版本，否則 Collector 會與常駐程式協商版本，而早於 0.161.2 版本的代理程式檔案固定使用 `1.44`。[升級代理程式](#升級代理程式)，並在執行代理程式的每個節點上，從 `.env` 中移除任何帶有版本號的 `DOCKER_API_VERSION`（或將其留空，即 `DOCKER_API_VERSION=`）。

如果仍要固定某個版本，請使用不超過常駐程式支援的最高版本：

```bash
docker version --format '{{ .Server.APIVersion }}'
```

在 `.env` 中將 `DOCKER_API_VERSION` 設為該值，並在執行代理程式的每個節點上執行 `docker compose up -d`。較新的常駐程式仍然支援較舊的 API 版本，因此升級 Docker 後該設定仍然有效。
:::

:::details 叢集以錯誤的名稱出現
叢集的名稱來自 `DOCKER_SWARM_CLUSTER_NAME`。在 `.env` 中變更它並執行 `docker compose up -d`：新名稱會註冊一個新叢集，而不是重新命名舊叢集。
:::

:::details 任務 CPU 是一條平線
舊版 `otel-collector-config.yaml` 傳送的是 `docker_stats` 接收器自己算出的 CPU 值。從 Collector 0.150.0 起，接收器只根據一次統計讀數來計算它：容器自啟動以來用掉的全部 CPU，除以節點自開機以來用掉的全部 CPU。這條線幾乎不動，也不隨負載變化，而 `container.cpu.usage.total` 會隨負載變化。這樣的代理程式回報的版本為 0.161.0 或更早，所以版本旁會出現警告標誌：請依照 [升級代理程式](#升級代理程式) 重新下載代理程式的檔案。從第二次讀數起，Collector 就會傳送每個容器在每個 30 秒間隔內用掉的 CPU。已儲存的讀數保持不變。
:::

:::details 清單不再變化
早於版本 0.161.3 的代理程式檔案會以相同的位元組開始每個快照，因此 Collector 會把平靜的 swarm 的新快照當作已經讀過的快照：叢集的清單不再變化，並在代理程式啟動 15 分鐘後清空。請在執行清單輪詢器的管理節點上 [升級代理程式](#升級代理程式)。
:::

## 後續步驟

:::cards
- [Docker Swarm 監控](/docs/monitor/docker-swarm-monitor): 針對節點、服務、工作和容器發出警示。
- [Infrastructure AI Agents](/docs/ai/infrastructure-ai-agents): Docker Swarm AI 代理程式可以執行什麼，以及修正如何運作。
- [Docker 代理程式](/docs/telemetry/docker-host): 改為監控單一 Docker 主機。
:::
