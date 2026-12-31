# Docker Compose

使用 Docker Compose 在一台 Linux 伺服器上執行完整、免費的 OneUptime 執行個體。本頁帶你從一台全新的伺服器走到一個執行中的執行個體，接著說明 HTTPS、正式環境強化、備份、更新與移除。如果要開發 OneUptime 本身的程式碼，請參閱 [本機開發](/docs/installation/local-development)。

:::cards
- [安裝 OneUptime](#安裝-oneuptime): 從全新伺服器到第一個帳號，共五個步驟。
- [設定 HTTPS](#設定-https): 讓 OneUptime 取得憑證，或在前面放置你自己的代理。
- [正式環境檢查清單](#正式環境檢查清單): 真實流量進來前需要確定的事項。
- [更新 OneUptime](#更新-oneuptime): 升級到最新版本。
:::

## 運作方式

Docker Compose 會把 OneUptime 的每個部分當作容器在你的伺服器上執行。所有流量都從 `ingress` 容器進入，再由它轉送到 `app`。應用程式把資料保存在 PostgreSQL 和 ClickHouse 中。內建的探測器會執行監控的檢查，並透過 ingress 回報結果。

```mermaid title="Docker Compose 部署"
flowchart TB
    Users["使用者與代理程式"]
    Proxy["你的反向代理<br/>（選用）"]
    Targets["你監控的網站"]
    subgraph Server["你的伺服器"]
        Ingress["ingress"]
        App["app"]
        Probe["probe-1,<br/>browser-runner"]
        Runner["global-runner"]
        subgraph Data["資料存放區"]
            direction LR
            PG[("postgres")]
            CH[("clickhouse")]
        end
    end
    Users -->|HTTPS| Proxy
    Proxy -->|HTTP| Ingress
    Users -.->|"不經代理"| Ingress
    Ingress --> App
    App --> PG
    App --> CH
    Probe -->|結果| Ingress
    Runner -->|工作| App
    Probe -->|檢查| Targets
    Data ~~~ Probe
    Data ~~~ Runner
```

| 服務 | 映像檔 | 作用 |
| --- | --- | --- |
| `ingress` | `oneuptime/nginx` | 接收連接埠 80 和 443 上的所有流量，並轉送到應用程式。當 OneUptime 管理憑證時提供 HTTPS。 |
| `app` | `oneuptime/app` | 儀表板、API、狀態頁面、遙測資料接收與背景工作程序。 |
| `probe-1` | `oneuptime/probe` | 執行監控檢查的全域探測器。它使用主機的網路。 |
| `browser-runner` | `oneuptime/browser-runner` | `probe-1` 執行合成監測器所用的瀏覽器：Chromium 和 Firefox。只有 `probe-1` 能連到它。你自己執行的探測器需要自己的 `browser-runner`：請參閱[執行合成監測器](/docs/probe/custom-probe#執行合成監測器)。 |
| `global-runner` | `oneuptime/runner` | 內建的全域 Runner，為所有專案執行運行手冊的 JavaScript 步驟與 OneUptime AI 的程式碼修正。 |
| `postgres` | `postgres:17` | 設定與狀態：監控、事件、使用者。儲存在 `postgres` 磁碟區中。 |
| `clickhouse` | `clickhouse/clickhouse-server:26.8.80.15` | 遙測資料：日誌、指標、追蹤與例外。儲存在 `clickhouse` 磁碟區中。 |
| `valkey` | `valkey/valkey:9.1-alpine` | 供多台 OneUptime 伺服器共用的快取。只有一個 `app` 時，快取保存在它自己的處理程序中，因此這個服務不會自動啟動：`COMPOSE_PROFILES` 中的 `ha` 設定檔會啟動它，擴展覆寫設定的任一設定檔也會啟動它。 |

新安裝會執行 `postgres:17`：`npm start` 會在 PostgreSQL 第一次啟動前，在 `config.env` 中設定 `POSTGRES_VERSION=17`。`config.env` 中沒有 `POSTGRES_VERSION` 的安裝會執行 `postgres:15`，直到 `npm run upgrade-postgres` 把它移到 PostgreSQL 17 和 `postgres-17` 磁碟區為止，如[將 PostgreSQL 移到較新的主要版本](#將-postgresql-移到較新的主要版本)所述。獨立快速開始執行 `postgres:15`。

沒有 Valkey 時，`app` 會把本應由 Valkey 保存的內容放在自己的記憶體中。它在停止時把這些內容寫入 PostgreSQL，因此重新啟動或更新 OneUptime 不會遺失任何內容。如果它被強制終止，或其伺服器發生故障，它正要呼叫的每個人仍會被呼叫：遺失的只是少數計數的最後幾秒，而當時正在登入的人需要重新開始。日後為 OneUptime 配上 Valkey，或再把它關閉時，計數會一起移過去，而不能遺失的內容仍留在 PostgreSQL 中。

> [!NOTE]
> 若要執行 `valkey` 服務，請在 `config.env` 中把 `ha` 加入 `COMPOSE_PROFILES`，並設定 `VALKEY_HOST=valkey`。它執行 [Valkey](https://valkey.io)，也就是 Redis 7.2 的 BSD 授權分支，透過 `VALKEY_*` 設定來設定。任何支援 Redis 協定的伺服器都能使用：如果你偏好，可以把 `VALKEY_HOST` 指向代管的 Redis。這些設定在 13.0.0 之前名為 `REDIS_*`；舊名稱仍會被讀取，容器也仍會回應主機名稱 `redis`。較舊的 `config.env` 不需要修改：當其中的 `VALKEY_HOST` 或 `REDIS_HOST` 指向 `valkey` 服務，而沒有任何東西啟動它時，`npm start` 會清空該設定並說明這一點。

對於大規模的正式環境，或需要高可用性時，請改用 Kubernetes 上的 [Helm chart](https://artifacthub.io/packages/helm/oneuptime/oneuptime)：Docker Compose 在一台伺服器上為每個服務只執行一份。若要連同資料與金鑰一起搬移安裝，請參閱[搬移 OneUptime](/docs/installation/move)。

## 需求

依照要在伺服器上執行的內容選擇伺服器規格。決定記憶體與磁碟用量的是遙測資料（日誌、指標、追蹤）；知道你的資料量後，請參閱 [規模與容量規劃](/docs/installation/sizing)。

| | 建議 | 家庭實驗室最低配置 |
| ---------------- | --------------------------------------- | --------------------------- |
| **記憶體** | 16 GB | 8 GB |
| **CPU** | 8 核心 | 4 核心 |
| **磁碟** | 400 GB | 20 GB |
| **系統** | Ubuntu 22.04，或其他以 Debian、Ubuntu 或 RHEL 為基礎的 Linux | 相同 |
| **架構** | x86-64（`amd64`）或 ARM（`arm64`） | 相同 |

家庭實驗室最低配置適合個人與實驗用途——有些使用者在 Raspberry Pi 上執行 OneUptime。

Docker 把 OneUptime 的資料庫放在它的資料根目錄 `/var/lib/docker` 之下；除非你把它移走，否則它位於系統磁碟上。如果伺服器的大容量磁碟是另一顆，請在第一次啟動前參閱[將 OneUptime 的資料放在專屬磁碟上](#將-oneuptime-的資料放在專屬磁碟上)。

你還需要：

- **Docker** 以及 **Docker Compose v2** 外掛程式（也就是 `docker compose` 指令）。
- **Git**，用來取得 OneUptime。
- **Node.js 和 npm**，用來執行包裝 Docker Compose 的 `npm start` 與 `npm run update` 指令碼。
- 伺服器上的 **連接埠 80、443 和 4317** 沒有被佔用。下表列出 OneUptime 在主機上使用的每個連接埠。

| 主機連接埠 | 使用者 | 設定 | 用途 |
| --- | --- | --- | --- |
| 80 | `ingress` | `ONEUPTIME_HTTP_PORT` | 儀表板、API、遙測資料接收與 Let's Encrypt 驗證。 |
| 443 | `ingress` | `STATUS_PAGE_HTTPS_PORT` | 當 OneUptime 管理憑證時，為執行個體提供 HTTPS，並為自訂網域上的狀態頁面與儀表板提供 HTTPS。 |
| 4317 | `ingress` | `ONEUPTIME_OTLP_GRPC_PORT` | 來自 OpenTelemetry 匯出器和你自己的代理、以 gRPC 傳送且不使用 TLS 的 OTLP。把這項設定留空即可關閉它。請參閱 [透過 gRPC 傳送 OTLP](#透過-grpc-傳送-otlp)。 |
| 5400 | `postgres` | `DATABASE_PUBLISHED_PORT` | 讓 `npm run backup` 和 `restore.sh` 從伺服器本機連到 PostgreSQL。它只發布在 `127.0.0.1` 上。 |
| 3874 | `probe-1` | `GLOBAL_PROBE_1_PORT` | 探測器本身的伺服器。伺服器以外不需要連到它。 |
| 4100 | `browser-runner` | `GLOBAL_PROBE_1_BROWSER_RUNNER_PORT` | `probe-1` 在這裡將合成檢查交給它，僅限 `127.0.0.1`。如果其他程式占用了該連接埠，`npm start` 會說明：請在此設定一個空閒的連接埠。 |
| 5140，UDP 和 TCP | `probe-1` | `GLOBAL_PROBE_1_SYSLOG_RECEIVER_PORT` | 來自你的網路設備的 Syslog。請參閱 [網路事件](/docs/monitor/network-events)。 |
| 2055、4739 和 6343，UDP | `probe-1` | `GLOBAL_PROBE_1_NETFLOW_RECEIVER_PORT`、`GLOBAL_PROBE_1_IPFIX_RECEIVER_PORT`、`GLOBAL_PROBE_1_SFLOW_RECEIVER_PORT` | 來自你的網路設備的 NetFlow、IPFIX 和 sFlow。請參閱 [網路流量](/docs/monitor/network-traffic)。 |
| 162，UDP | `probe-1` | `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_PORT` | SNMP trap。如果伺服器上的其他程式佔用了這個連接埠，請設定一個高於 1024 的連接埠（例如 `1162`），並把你的設備的 trap 傳送到那裡。請參閱 [網路設備監控](/docs/monitor/network-device-monitor)。 |

`probe-1` 使用主機的網路，因此它會在伺服器的每個位址上接聽 Syslog、流記錄和 SNMP trap。請透過防火牆只讓你的網路設備連到這些連接埠。若要關閉某個接收器，請在 `config.env` 中把它的設定設為 `false`，然後執行 `npm start`：`GLOBAL_PROBE_1_SYSLOG_RECEIVER_ENABLED`、`GLOBAL_PROBE_1_NETFLOW_RECEIVER_ENABLED`（全部三個流量連接埠）或 `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_ENABLED`。設為 `0` 的流量連接埠只會關閉該連接埠。低記憶體覆寫設定 `docker-compose.low-ram.yml` 會讓 Syslog 接收器和流量收集器保持關閉。

這些連接埠不一定要空著。當其他程式佔用其中一個時，該接收器會保持關閉，而 OneUptime 的其餘部分照常執行。探測器的日誌會說明它無法開啟哪個連接埠，而 `npm run doctor` 會指出用來變更該連接埠的設定。

另有一段安裝過程的 [影片導覽](https://youtu.be/j1SWmMW2oL4)。

## 安裝 OneUptime

在全新的 Ubuntu、Debian 或以 RHEL 為基礎的伺服器上，一個指令就能替你完成下面的步驟：它會安裝缺少的 Docker、Git 與 Node.js，把 release 分支複製到 `oneuptime` 資料夾，詢問大家將使用的位址，然後執行 `npm start`：

```bash
curl -fsSL https://oneuptime.com/install.sh | bash
```

它也會詢問管理員帳號的電子郵件與密碼，以及你的郵件伺服器，兩者都可以按 Enter 略過。OneUptime 啟動後，它會執行 `npm run finish-setup`。這個指令會檢查管理員帳號、HTTPS、電子郵件（會寄一封測試郵件給管理員）、探測器與備份，並等待幾分鐘，讓 Let's Encrypt 憑證這類會自動到位的東西就緒。最後它會列出一份摘要，說明每個尚未完成的項目該怎麼做。若要再次檢查，請在 `oneuptime` 資料夾中執行 `npm run finish-setup`。

若要在不提問的情況下安裝（例如透過 cloud-init），請以環境變數提供答案。安裝指令碼開頭的註解列出了全部變數。下面的指令會設定 Let's Encrypt HTTPS、管理員帳號與電子郵件，並關閉註冊：

```bash
curl -fsSL https://oneuptime.com/install.sh | \
  ONEUPTIME_HOST=oneuptime.example.com \
  ONEUPTIME_HTTPS_MODE=letsencrypt \
  ONEUPTIME_FIRST_ADMIN_EMAIL=admin@example.com \
  ONEUPTIME_FIRST_ADMIN_PASSWORD='a passphrase of 15 characters or more' \
  ONEUPTIME_SMTP_HOST=smtp.example.com \
  ONEUPTIME_SMTP_USERNAME=alerts@example.com \
  ONEUPTIME_SMTP_PASSWORD='your mail password' \
  ONEUPTIME_DISABLE_SIGNUP=true \
  bash
```

在使用 systemd 的伺服器上，安裝程式也會讓 Docker 在每次開機時啟動（`systemctl enable docker`），因此 OneUptime 會在重新開機後恢復運作。

在正式環境中請這樣執行 OneUptime：安裝程式會建立下方的[完整儲存庫安裝](#完整儲存庫安裝)，由 `npm run update`、`npm run backup`、`npm run restore` 和 `npm run doctor` 維持它的運作。[獨立快速開始](#獨立快速開始無需複製無需-nodejs)是用來試用 OneUptime 的。

### 獨立快速開始（無需複製，無需 Node.js）

快速開始只用一個檔案執行 OneUptime，用於試用：對於你要倚賴的伺服器，請使用上方的安裝程式。快速開始沒有完整安裝的任何工具：

- `npm run update`：它會加入新設定、套用已變更的預設值，並在更新會跳過某個主要版本之前停下。快速開始改為在[更新快速開始](#更新快速開始)中重新下載檔案。
- `npm run backup` 和 `npm run restore`，以及 Admin Dashboard 的伺服器初始設定中顯示的有關其備份的資訊：[備份快速開始](#備份快速開始)改為手動完成。
- `npm run doctor`，以及 `npm start` 在啟動 OneUptime 前後所做的檢查：快速開始有自己的 doctor，見下文。
- 依伺服器大小設定的記憶體上限：記憶體少於 16 GB 時，請依檔案開頭的說明，自己在 `.env` 中設定。
- 低記憶體與擴展覆寫設定。
- 以 gRPC 在連接埠 4317 上傳送的 OTLP，完整安裝會開啟它：只有在 `.env` 設定了 `ONEUPTIME_OTLP_GRPC_PORT` 時，快速開始才會開啟它，如檔案開頭所示。

如果你已經安裝了含 Compose v2 外掛程式的 Docker，並想在不複製儲存庫、也不在主機上安裝 Node.js 的情況下啟動 OneUptime，請下載獨立的 `compose.quickstart.yml` 檔案，並在它旁邊放上探測器的 seccomp 設定檔，然後在該資料夾中啟動它：

```bash
curl -fsSLO https://oneuptime.com/compose.quickstart.yml -O https://oneuptime.com/compose.quickstart.seccomp.json
docker compose -f compose.quickstart.yml up -d
```

首次啟動時，`init-secrets` 會在持久化的 Docker 磁碟區中產生隨機 256 位元密鑰，重新啟動時會自動重複使用；ClickHouse 設定也已直接內嵌在 Compose 檔案中。`browser-runner` 服務會像完整安裝中一樣，在受限環境中執行你的合成監測器的瀏覽器，所用的 seccomp 設定檔是 `compose.quickstart.seccomp.json`：請把它放在同一個資料夾中，否則啟動會在做出任何變更之前停止。

若要設定自訂 `HOST`、HTTPS、連接埠、電子郵件或自己的密鑰，請在 `compose.quickstart.yml` 旁邊放置標準 `.env` 檔案，然後再次執行 `docker compose -f compose.quickstart.yml up -d`。[`config.example.env`](https://github.com/OneUptime/oneuptime/blob/release/config.example.env) 中為應用程式、ingress、探測器和 Runner 提供的每項設定都可以在這裡使用，預設值與完整安裝中相同。值中含有 `$` 或 `#` 時，請用單引號括起來，例如 `GLOBAL_EMAIL_SMTP_PASSWORD='p@ss$word #1'`：否則 Compose 會把 `$` 當作變數的開頭，把 `#` 當作註解的開頭。

接著，使用應用程式啟動後寫入日誌的註冊連結建立管理員帳號：只有這個含有伺服器設定權杖的連結，才能建立第一個帳號。下面的指令可以找到它：

```bash
docker compose -f compose.quickstart.yml logs app | grep "Create the admin account at"
```

遇到問題時，請在 `compose.quickstart.yml` 所在的資料夾中執行快速開始的 doctor。它在 OneUptime 自己的映像檔上、在快速開始的網路中執行，因此既不需要儲存庫，也不需要 Node.js：

```bash
docker compose -f compose.quickstart.yml run --rm doctor
```

它會檢查 PostgreSQL 和 ClickHouse（以及 `.env` 中指定的 Valkey）是否有回應、應用程式是否就緒，並像 `npm run doctor` 一樣詢問 OneUptime 它對自己看到了什麼，然後列出有問題的地方（最嚴重的排在最前面，每項都附上修正方法），接著列出值得了解但不算故障的事項（以 • 標示），例如哪些產品已關閉。當有標示為 ✗ 的項目需要修正時，它會以 `1` 結束，並且和 `npm run doctor` 一樣接受 `--json` 和 `--quiet`。它看不到容器本身，並會告訴你執行 `docker compose -f compose.quickstart.yml ps` 來查看它們，除非你在那次執行時以唯讀方式把 Docker socket 交給它：

```bash
docker compose -f compose.quickstart.yml run --rm -u root -v /var/run/docker.sock:/var/run/docker.sock:ro doctor
```

:::details 在 Unraid 上透過 Compose Manager 執行獨立快速開始
從 Unraid 的 Apps 分頁安裝 Compose Manager（或 Compose Manager Plus），接著在位於 SSD 或快取池的 `appdata` 共用目錄中建立持久化資料夾，讓 PostgreSQL、ClickHouse 與產生的密鑰保存在 `docker.img` 之外：

```bash
mkdir -p /mnt/user/appdata/oneuptime/{postgres,clickhouse,server-secrets,agent-secrets}
```

在 Unraid 中開啟 Docker，點擊 Add Stack，並將堆疊命名為 `oneuptime`。將 `https://oneuptime.com/compose.quickstart.yml` 貼到 Compose 分頁中，並將底部的 `volumes:` 區塊替換為下面的內容：資料與密鑰會存到這些資料夾中，其他磁碟區則留在 `docker.img` 中：

```yaml title="compose.quickstart.yml"
volumes:
  postgres:
    driver: local
    driver_opts:
      type: none
      o: bind
      device: /mnt/user/appdata/oneuptime/postgres
  clickhouse:
    driver: local
    driver_opts:
      type: none
      o: bind
      device: /mnt/user/appdata/oneuptime/clickhouse
  server-secrets:
    driver: local
    driver_opts:
      type: none
      o: bind
      device: /mnt/user/appdata/oneuptime/server-secrets
  agent-secrets:
    driver: local
    driver_opts:
      type: none
      o: bind
      device: /mnt/user/appdata/oneuptime/agent-secrets
  runner-secrets:
  postgres-secrets:
  clickhouse-secrets:
  valkey-secrets:
  ingress-secrets:
  valkey:
  clamav:
  browser-runner-key:
  telemetry-wal:
```

堆疊的 Compose 檔案旁邊還需要 `compose.quickstart.seccomp.json`，也就是探測器瀏覽器的安全設定檔：沒有它，什麼都不會啟動。在 Unraid 的終端機中將它下載到堆疊的資料夾（這是名為 `oneuptime` 的堆疊的資料夾；如果你選了其他名稱或資料夾，請使用該資料夾）：

```bash
curl -fsSL https://oneuptime.com/compose.quickstart.seccomp.json -o /boot/config/plugins/compose.manager/projects/oneuptime/compose.quickstart.seccomp.json
```

Unraid 的 WebGUI 佔用了 80 與 443 連接埠，因此請在 ENV 分頁中將 OneUptime 移至其他連接埠，並將 `HOST` 設為你的 Unraid 位址與連接埠（或在反向代理後方設定 `HOST=oneuptime.example.com`、`HTTP_PROTOCOL=https`、`PROVISION_SSL=false` 與 `TRUSTED_PROXY_HOPS=2`）：

```ini title=".env"
HOST=192.168.1.50:8080
HTTP_PROTOCOL=http
ONEUPTIME_HTTP_PORT=8080
STATUS_PAGE_HTTPS_PORT=8443
```

在 `compose.quickstart.yml` 中，`probe-1` 會透過內部 `oneuptime` 橋接網路連線至 `ingress`，因此變更主機連接埠不會使內建探測器中斷連線。點擊 Compose Up 並開啟 `http://192.168.1.50:8080`。
:::

### 完整儲存庫安裝

:::steps
### 複製 release 分支

`release` 分支包含最新版本的檔案。

```bash
git clone --depth 1 --single-branch --branch release https://github.com/OneUptime/oneuptime.git
cd oneuptime
```

### 建立 config.env

OneUptime 的所有設定都在 `config.env` 中。從範例檔案開始：

```bash
cp config.example.env config.env
```

`config.env` 將存放你的安裝的每個密碼與金鑰。`npm start` 會在寫入它們之前，讓這個檔案只有你能讀寫（模式 `600`），並在伺服器的其他使用者能讀取 `config.env` 時發出警告。請參閱[將密鑰保存在你的密鑰儲存庫中](/docs/self-hosted/hardening#將密鑰保存在你的密鑰儲存庫中)。

`config.example.env` 列出大多數安裝會變更的設定。OneUptime 伺服器讀取的其他每項設定也都可以寫在 `config.env` 中，例如用於登入速率限制的 `IDENTITY_LOGIN_RATE_LIMIT_PER_IP_PER_WINDOW=50`：`npm start` 會把它傳給 OneUptime，而你沒有設定的設定會保留其預設值。

[設定參考](/docs/self-hosted/settings-reference) 列出每項設定，以及它的預設值和設定它的 Helm chart 值。

如果 `config.env` 中有 OneUptime 任何部分都不會讀取的名稱，`npm start` 會發出警告，並指出你可能想用的設定：

```text
  ! PORT in config.env is not a setting OneUptime reads, so it does nothing. Did you mean ONEUPTIME_HTTP_PORT?
```

這只是警告：OneUptime 仍會啟動。`npm run doctor` 也會指出同樣的問題，並附上修正方法。Docker Compose 啟動的探測器和 Runner 使用各自的 `GLOBAL_PROBE_1_...`、`GLOBAL_PROBE_2_...` 和 `GLOBAL_RUNNER_...` 設定；若要給其中某個服務其他設定，請在 `docker-compose.override.yml` 中把它加到該服務的 `environment`。

### 設定主機名稱

開啟 `config.env`，把 `HOST` 設為大家連到 OneUptime 時使用的網域名稱或 IP 位址，不要加上 `http://`。只有在自己的電腦上試用 OneUptime 時才保留 `localhost`。 IPv6 位址要像網址中那樣寫在方括號內，如有連接埠，寫在方括號之後：`HOST=[2001:db8::1]:8080`。

```ini title="config.env"
HOST=oneuptime.example.com
```

### 啟動 OneUptime

:::tabs
@tab npm
```bash
npm start
```
@tab Docker CLI
```bash
sh Scripts/Install/WithConfig.sh docker compose up --remove-orphans -d
```
第一次啟動前，請依照 [產生隨機密鑰](#產生隨機密鑰) 中的說明自行替換預留位置密鑰：只有 `npm start` 會替你完成這一步。

直接執行 `docker compose` 時，它讀取的是 `.env`，而不是 `config.env`。若要在不使用 `WithConfig.sh` 的情況下執行它，請先建立一次連結：`ln -s config.env .env`。它仍然不會加入低記憶體覆寫設定（`ONEUPTIME_COMPOSE_OVERLAY=low-ram`），而且 shell 匯出的變數優先於 `.env` 中的變數。如果您需要其中任何一項，請使用 `npm start` 或 `sh Scripts/Install/WithConfig.sh docker compose ...`。
:::

`npm start` 會先檢查伺服器：Docker、記憶體、磁碟空間、OneUptime 使用的連接埠以及 `HOST`。遇到任何會讓 OneUptime 無法運作的問題，它都會停下來並說明要改什麼。接著它為 `config.env` 中的每個預留位置密鑰產生各自的隨機值，啟動 OneUptime，並等待每個部分都有回應。第一次啟動需要幾分鐘，因為 Docker 要下載映像檔，OneUptime 要建立資料庫。最後它輸出 **OneUptime is up!** 與要開啟的位址。

### 建立第一個帳號

開啟 `npm start` 在 **OneUptime is up!** 之後輸出的註冊連結（例如 `http://localhost/accounts/register?setup=...`）並註冊。新執行個體上的第一個帳號會成為它的主要管理員，可以在 `/admin` 開啟 Admin Dashboard。只有含有伺服器設定權杖（`config.env` 中的 `ONEUPTIME_SETUP_TOKEN`）的連結才能建立這個帳號：沒有權杖的註冊會被拒絕，因此先找到你伺服器的人無法讓自己成為它的管理員。`npm run status-check` 會再次輸出這個連結。伺服器有帳號之後，就不再使用這個權杖。

若要不透過瀏覽器建立帳號，請在第一次啟動前於 `config.env` 中設定 `ONEUPTIME_FIRST_ADMIN_EMAIL` 和 `ONEUPTIME_FIRST_ADMIN_PASSWORD`（15 到 100 個字元）：OneUptime 會在啟動時建立帳號，之後你就可以從 `config.env` 中刪除密碼。位於 `https://oneuptime.com/install.sh` 的安裝程式會詢問這兩項。

在你之後，任何能連到該頁面的人都可以註冊。若要阻止這種情況，請開啟 Admin Dashboard，前往 **設定 > 驗證**，並關閉 **允許註冊**。你邀請加入專案的人仍然可以建立帳號。若要從第一次啟動起就關閉註冊，請在啟動前於 `config.env` 中設定 `DISABLE_SIGNUP=true`：OneUptime 只在伺服器還是新的時候讀取它一次，之後就由這個開關決定。

然後在 `/admin/setup` 完成伺服器設定，在那裡設定並測試電子郵件、簡訊和電話：請參閱[完成伺服器設定](/docs/installation/self-hosting-guide#完成伺服器設定)。
:::

### 產生隨機密鑰

`config.example.env` 中的每個密鑰都是預留位置，而這些預留位置在 GitHub 上是公開的。`npm start` 會在啟動任何內容之前為每一個產生各自的隨機值，並列出它填入的設定：

| 設定 | 保護的內容 |
| --- | --- |
| `ONEUPTIME_SECRET` | OneUptime 自身服務之間的呼叫。 |
| `ENCRYPTION_SECRET` | OneUptime 儲存的密鑰（例如整合權杖與 SMTP 密碼），以及它簽發的登入權杖。 |
| `DATABASE_PASSWORD`、`CLICKHOUSE_PASSWORD`、`VALKEY_PASSWORD` | 三個資料存放區。 |
| `REGISTER_PROBE_KEY` | 向你的執行個體註冊探測器。 |
| `GLOBAL_PROBE_1_KEY`、`GLOBAL_PROBE_2_KEY` | Docker Compose 可以執行的全域探測器（預設執行 `probe-1`）。 |
| `GLOBAL_RUNNER_KEY` | 內建的全域 Runner，執行所有專案的 JavaScript 步驟與 AI 程式碼修正。 |
| `ONEUPTIME_SETUP_TOKEN` | 建立新伺服器的第一個帳號，也就是它的管理員：只有含有它的註冊連結才能建立。伺服器有帳號之後就不再使用。 |

> [!IMPORTANT]
> OneUptime 啟動之後，請保留這些密鑰。PostgreSQL 只在建立資料庫時採用它的密碼，而之後只變更 `ENCRYPTION_SECRET` 會讓所有以舊密鑰加密的值都無法讀取：請改用 `npm run rotate-encryption-secret` 輪替它，它會用新金鑰重新加密每個已儲存的值。這就是為什麼 `npm start` 只在新安裝上、在 PostgreSQL 建立資料庫之前，設定 `DATABASE_PASSWORD` 和 `ENCRYPTION_SECRET`。

如果使用 Docker CLI，請在第一次啟動前讓 `config.env` 只有你能存取，並自行替換預留位置：

```bash
chmod 600 config.env
while grep -q "please-change-this-to-random-value" config.env; do
  sed -i "0,/please-change-this-to-random-value/{s/please-change-this-to-random-value/$(openssl rand -hex 32)/}" config.env
done
grep -c "please-change-this" config.env
```

最後一個指令會輸出 `0`：表示沒有剩下任何預留位置。這個迴圈使用 GNU `sed`，每台 Linux 伺服器都有，而且它會保留檔案的模式。

## 設定 HTTPS

OneUptime 會提供一般的 HTTP，直到你從以下三種新增 HTTPS 的方式中選擇一種：

| | 讓 OneUptime 取得憑證 | 使用你自己的憑證 | 使用你自己的反向代理 |
| --- | --- | --- | --- |
| **TLS 終止於** | OneUptime 的 `ingress`，使用它自行續約的免費 Let's Encrypt 憑證 | OneUptime 的 `ingress`，使用你提供給它的憑證：來自你自己的憑證授權單位、萬用字元憑證，或你購買的憑證 | 你的代理：Caddy、Nginx 或負載平衡器 |
| **你需要** | 指向伺服器的公開網域名稱，以及可從網際網路連到的連接埠 80 和 443 | 你的網域的憑證及其私密金鑰 | 一個代理，以及你的網域的憑證 |
| **設定** | `PROVISION_SSL=true`、`HTTP_PROTOCOL=https` | `SSL_CERTIFICATE_FILE`、`SSL_CERTIFICATE_KEY_FILE`、`HTTP_PROTOCOL=https` | `PROVISION_SSL=false`、`HTTP_PROTOCOL=https`、`TRUSTED_PROXY_HOPS=2` |
| **自訂網域上的狀態頁面** | 無需額外設定即可運作 | 使用 `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt` 取得免費憑證，或為每個網域上傳一張憑證 | 你的代理也必須為這些網域提供服務：請參閱 [位於你自己的代理之後的自訂網域](#位於你自己的代理之後的自訂網域) |

如果你把狀態頁面或儀表板放在自訂網域上，讓 OneUptime 處理 TLS 是比較簡單的做法：ingress 會自行申請並提供這些網域的憑證。

設定 `HTTP_PROTOCOL=https` 後，OneUptime 會產生 HTTPS 連結，把登入 Cookie 留在 HTTPS 上，並告訴瀏覽器只透過 HTTPS 存取你的 `HOST`。瀏覽器會在一年內、在這個名稱的所有連接埠上遵守這一點；所以如果 `HOST` 將來需要重新透過一般的 HTTP 回應，請提前一段時間把 `HSTS_MAX_AGE_SECONDS=0` 寫進 `config.env`：瀏覽器會在下次造訪時忘掉這條規則。

### 讓 OneUptime 取得憑證

:::steps
#### 將網域指向伺服器

為你的網域建立一筆 DNS `A` 記錄（IPv6 用 `AAAA`），值為伺服器的公開 IP 位址。如果新增了 `AAAA` 記錄，也要為 OneUptime 開啟 IPv6：請參閱[訪客位址](#訪客位址)。

#### 開啟憑證申請

在 `config.env` 中設定以下值：

```ini title="config.env"
HOST=oneuptime.example.com
PROVISION_SSL=true
HTTP_PROTOCOL=https
LETS_ENCRYPT_NOTIFICATION_EMAIL=ops@yourdomain.com
```

`HOST` 必須是網域名稱：OneUptime 無法為 IP 位址或 `localhost` 取得憑證。 `LETS_ENCRYPT_ACCOUNT_KEY` 留空時，OneUptime 會自行產生 Let's Encrypt 帳戶金鑰，以 `ENCRYPTION_SECRET` 加密後保存在資料庫中，因此資料庫備份也會包含它：`npm start` 不會在 `config.env` 中寫入任何金鑰。`LETS_ENCRYPT_NOTIFICATION_EMAIL` 用於接收 Let's Encrypt 續期通知。

#### 使用新設定重新啟動

```bash
npm start
```

#### 透過 HTTPS 開啟你的執行個體

開啟 `https://oneuptime.example.com`。OneUptime 會在啟動時申請憑證，之後每小時檢查一次，並在剩餘效期少於 30 天時更新。在第一張憑證到來之前（通常在幾分鐘內），ingress 會提供一張暫時的自我簽署憑證，瀏覽器會發出警告。
:::

### 從另一個 ACME 伺服器或透過 DNS 申請憑證

OneUptime 會向 Let's Encrypt 申請 `HOST` 的憑證和自訂網域的憑證，而 Let's Encrypt 會從網際網路透過連接埠 80 連到每個名稱來檢查它。`config.env` 中的設定可以改變這一點：

- **另一個 ACME 伺服器。** `ACME_DIRECTORY_URL` 會向你自己的、支援 ACME 的憑證授權單位申請憑證，例如 step-ca、HashiCorp Vault 或 Active Directory Certificate Services，讓沒有網際網路連線的伺服器也能連到；或向要求外部帳戶綁定（external account binding）的公開憑證授權單位申請，例如 ZeroSSL 或 Sectigo。
- **透過 DNS 證明 `HOST` 的名稱（DNS-01）。** `ACME_DNS_PROVIDER` 會以 TXT 記錄 `_acme-challenge.<HOST>` 證明 `HOST` 的名稱：OneUptime 會在檢查前透過你的 DNS 供應商的 API 新增這筆記錄，並在檢查後移除它，因此連接埠 80 可以對網際網路保持關閉。它適用於 Cloudflare 和 Amazon Route 53。自訂網域是其擁有者的名稱，位於 OneUptime 無法寫入的區域中：它們仍會在連接埠 80 上接受檢查。

請在 [讓 OneUptime 取得憑證](#讓-oneuptime-取得憑證) 的設定之外再加上這些設定，然後以 `npm start` 重新啟動。在這些設定推出之前建立的 `config.env` 沒有它們的那幾行：`npm run update` 會加上它們。

#### 你自己的 ACME 伺服器

例如，在網際網路連不到的網路上使用 step-ca：

```ini title="config.env"
HOST=oneuptime.example.internal
PROVISION_SSL=true
HTTP_PROTOCOL=https
ACME_DIRECTORY_URL=https://ca.example.internal/acme/acme/directory
TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem
```

OneUptime 透過 HTTPS 連到 ACME 伺服器，因此它必須信任該伺服器的憑證：請把你的憑證授權單位的根憑證放進 `TRUSTED_CA_CERTIFICATES_FILE` 所指定的檔案中（請參閱 [信任你自己的憑證授權單位](#信任你自己的憑證授權單位)）。沒有它時，申請會失敗並說明原因。接著 ACME 伺服器會在伺服器的連接埠 80 上檢查 `HOST` 的名稱，或透過 `ACME_DNS_PROVIDER` 以 DNS 檢查。當瀏覽器所在的裝置信任你的憑證授權單位時，瀏覽器就會信任該憑證，而 `npm run doctor` 也會根據該檔案檢查它。

對於要求外部帳戶綁定的 ACME 伺服器，請設定它顯示給你的金鑰 ID 和 HMAC 金鑰，這裡以 ZeroSSL 的為例：

```ini title="config.env"
ACME_DIRECTORY_URL=https://acme.zerossl.com/v2/DV90
ACME_EAB_KID=your-eab-key-id
ACME_EAB_HMAC_KEY=your-eab-hmac-key
```

只有在向 Let's Encrypt 申請時，OneUptime 才會把申請間隔開來，以保持在 Let's Encrypt 的速率限制之內。效期少於 90 天的憑證（例如 step-ca 的憑證，除非你變更，否則為 24 小時）會在與 90 天憑證相同的效期比例時續約，**OneUptime 健康狀態** 和 `npm run doctor` 也會在同樣的比例時發出警告：`HOST` 的憑證會在其效期的最後三分之一續約，也就是 24 小時憑證到期前 8 小時。

#### 透過 DNS 證明 HOST 的名稱

使用 Cloudflare 時，請在 **My Profile > API Tokens** 中建立一個 API 權杖，並為保存 `HOST` 的區域授予 **Zone > Zone > Read** 和 **Zone > DNS > Edit** 權限：

```ini title="config.env"
ACME_DNS_PROVIDER=cloudflare
ACME_DNS_CLOUDFLARE_API_TOKEN=your-api-token
```

使用 Amazon Route 53 時，請提供 IAM 使用者的存取金鑰：

```ini title="config.env"
ACME_DNS_PROVIDER=route53
ACME_DNS_ROUTE53_ACCESS_KEY_ID=your-access-key-id
ACME_DNS_ROUTE53_SECRET_ACCESS_KEY=your-secret-access-key
# Optional: found by HOST's name when empty.
ACME_DNS_ROUTE53_HOSTED_ZONE_ID=Z0123456789ABCDEFGHIJ
```

在 EC2 執行個體上，把存取金鑰留空即可改用執行個體設定檔的角色，並把執行個體的中繼資料跳數限制設為 2，讓容器能連到它。IAM 使用者或角色需要以下權限：

```json
{
  "Version": "2012-10-17",
  "Statement": [
    {
      "Effect": "Allow",
      "Action": "route53:ChangeResourceRecordSets",
      "Resource": "arn:aws:route53:::hostedzone/Z0123456789ABCDEFGHIJ"
    },
    {
      "Effect": "Allow",
      "Action": ["route53:GetChange", "route53:ListHostedZonesByName"],
      "Resource": "*"
    }
  ]
}
```

OneUptime 會等到 Route 53 在它的所有名稱伺服器上都提供這筆記錄後，才讓 ACME 伺服器檢查它。申請失敗時，Admin Dashboard 中的 **OneUptime 健康狀態** 會依 DNS 供應商的回應說明原因：它不接受的權杖或金鑰、缺少的權限，或沒有保存 `HOST` 的區域。OneUptime 在申請後無法移除的記錄不會造成損害：日誌會指出它，你可以手動移除。

### 使用你自己的憑證

OneUptime 的 ingress 會以你已有的憑證透過 HTTPS 提供 `HOST`：由你自己的憑證授權單位簽發的憑證、萬用字元憑證，或你購買的憑證。前方不需要代理，也不會向 Let's Encrypt 申請任何憑證。

:::steps
#### 把憑證放進 certs 資料夾

把憑證（後面接著它的憑證鏈）和它的私密金鑰複製到 OneUptime 資料夾的 `certs` 資料夾中，並讓金鑰只有其擁有者能讀取：

```bash
cp /path/to/fullchain.pem certs/oneuptime.crt
cp /path/to/privkey.pem certs/oneuptime.key
chmod 600 certs/oneuptime.key
```

兩個檔案都是 PEM 格式。憑證檔案以 `-----BEGIN CERTIFICATE-----` 開頭：先是你的網域的憑證，然後是簽發它的授權單位的憑證，順序與 `fullchain.pem` 相同。金鑰檔案以 `-----BEGIN PRIVATE KEY-----` 或類似的一行開頭，而且沒有密碼片語，因為 ingress 無法輸入密碼片語：`openssl pkey -in key.pem -out key-without-passphrase.pem` 會寫出不含密碼片語的金鑰。`.pfx` 或 `.p12` 檔案可透過 `openssl pkcs12 -in cert.pfx -nokeys -out oneuptime.crt` 和 `openssl pkcs12 -in cert.pfx -nocerts -nodes -out oneuptime.key` 取得這兩個檔案。Git 不會動 `certs` 資料夾中你的檔案。

#### 在 config.env 中指定檔案

```ini title="config.env"
HOST=oneuptime.example.com
HTTP_PROTOCOL=https
PROVISION_SSL=false
SSL_CERTIFICATE_FILE=./certs/oneuptime.crt
SSL_CERTIFICATE_KEY_FILE=./certs/oneuptime.key
```

憑證必須涵蓋 `HOST`：它的名稱，或萬用字元，例如 `*.example.com`。兩個路徑都以 `./certs/` 開頭：Docker Compose 會以唯讀方式把該資料夾掛載到 ingress 中，而不會掛載此伺服器的其他任何資料夾。在這些設定推出之前建立的 `config.env` 沒有這幾行：`npm run update` 會加上它們。

#### 以新的憑證設定重新啟動

```bash
npm start
```

`npm start` 會先像 ingress 一樣檢查這些檔案。當檔案遺失、金鑰不屬於該憑證、憑證未涵蓋 `HOST`、已過期或排在它的憑證鏈之後，以及 `PROVISION_SSL=true` 會另外為 `HOST` 申請一張憑證時，它會停止。它會說明要變更什麼；沒有問題時，則說明 `HOST` 使用哪張憑證提供服務。`npm run doctor` 也會說明相同的內容。

#### 開啟你的執行個體並查看你的憑證

開啟 `https://oneuptime.example.com`。你的瀏覽器會顯示你的憑證。
:::

若要續約憑證，請以相同的名稱把新檔案複製到舊檔案上。ingress 每分鐘會重新讀取它們，並在一兩分鐘內提供新憑證，不需要重新啟動。它只會提供通過其檢查的一對檔案：例如，續約後的憑證搭配舊金鑰就不會被提供。這時 ingress 會保留它現有的憑證，並在它的日誌 `docker compose logs ingress` 中說明原因。

Admin Dashboard 中的 **OneUptime 健康狀態** 會在 `HOST` 所使用的憑證到期前 14 天發出警告，並以電子郵件通知伺服器管理員。當 ingress 改為提供它的暫時憑證時，它也會說明這一點（這發生在 ingress 從未能提供你的憑證時），以及該去哪裡查看。

[獨立快速開始](#獨立快速開始無需複製無需-nodejs) 也會以同樣的方式把 `compose.quickstart.yml` 旁邊的 `certs` 資料夾掛載到它的 ingress 中：把檔案複製到那裡，在它的 `.env` 中寫入同樣的幾行，然後執行 `docker compose -f compose.quickstart.yml up -d`。資料夾不存在時，Docker 會在快速開始啟動時建立它，在 Linux 上其擁有者為 root：若要不用 `sudo` 就能把檔案複製進去，請先用 `mkdir certs` 自行建立。快速開始沒有檢查這些檔案的 `npm start`：如果它的 ingress 沒有提供這些憑證，`docker compose -f compose.quickstart.yml logs ingress` 會說明原因。

### 使用你自己的反向代理

以下步驟在與 OneUptime 相同的伺服器上執行代理。如果你的代理執行在另一台機器上，請略過第一個步驟，把代理指向這台伺服器的連接埠 80，並用雲端供應商的防火牆只讓代理連到連接埠 80 和 443：繞過代理連到 OneUptime 的訪客，可以自己選擇 OneUptime 用來計算他的位址。

:::steps
#### 將 ingress 移出連接埠 80 和 443

代理需要連接埠 80 和 443，所以要把 ingress 移到其他連接埠，並且只發布在這台伺服器的回送位址 `127.0.0.1` 上，讓訪客只能透過你的代理連到 OneUptime：

```ini title="config.env"
ONEUPTIME_HTTP_PORT=127.0.0.1:8080
STATUS_PAGE_HTTPS_PORT=127.0.0.1:8443
ONEUPTIME_OTLP_GRPC_PORT=127.0.0.1:4317
```

最後一行也讓以 gRPC 傳送的 OTLP 的連接埠只在回送位址上發布，[你的代理可以在那裡連到它](#透過你自己的代理)。

探測器使用主機的網路，透過 `http://localhost` 連到 OneUptime。`npm start` 會把它改到 ingress 的新連接埠 `http://localhost:8080`，並加以說明。

#### 告訴 OneUptime 它位於代理之後

```ini title="config.env"
HOST=oneuptime.example.com
HTTP_PROTOCOL=https
PROVISION_SSL=false
TRUSTED_PROXY_HOPS=2
```

`HTTP_PROTOCOL=https` 會讓 OneUptime 產生的連結使用 HTTPS。`TRUSTED_PROXY_HOPS=2` 會把你的代理和 OneUptime 的 ingress 都算進去，讓 OneUptime 在 IP 允許清單與速率限制中讀取訪客的真實位址。每多一層會附加 `X-Forwarded-For` 的代理（例如 CDN 或負載平衡器），就再加一。

#### 在新連接埠上重新啟動 OneUptime

```bash
npm start
```

`npm start` 會在 ingress 現在監聽的位址 `127.0.0.1:8080` 上檢查 OneUptime，最後輸出 **OneUptime is up!**

現在只有這台伺服器能連到 ingress。ingress 依主機名稱轉送請求：只有 `HOST` 和 `localhost` 能連到整個應用程式，其他任何名稱（包括位址 `127.0.0.1`）都會被當作狀態頁面的網域。所以你的代理會把瀏覽器要求的名稱 `HOST` 原樣傳過去，探測器呼叫 `http://localhost:8080`，而 `npm start` 結尾的檢查和 `npm run doctor` 一樣，會用主機名稱 `localhost:8080` 連到 `127.0.0.1:8080`。

#### 設定代理

:::tabs
@tab Caddy
```text title="Caddyfile"
oneuptime.example.com {
	reverse_proxy localhost:8080
}
```
Caddy 會自行取得並更新憑證、把 HTTP 重新導向到 HTTPS，並放行 WebSocket 連線。修改檔案後請重新載入 Caddy，例如使用 `sudo systemctl reload caddy`。

`config.env` 保留上述步驟的設定：`HTTP_PROTOCOL=https`、`PROVISION_SSL=false` 和 `TRUSTED_PROXY_HOPS=2`，其中的 2 計算的是 Caddy 和 ingress。之後 `npm run doctor -- --all` 會顯示 `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Nginx
```nginx title="/etc/nginx/conf.d/oneuptime.conf"
map $http_upgrade $oneuptime_connection_upgrade {
    default upgrade;
    ""      close;
}

server {
    listen 80;
    listen [::]:80;
    server_name oneuptime.example.com;
    return 301 https://$host$request_uri;
}

server {
    listen 443 ssl http2;
    listen [::]:443 ssl http2;
    server_name oneuptime.example.com;

    ssl_certificate     /etc/letsencrypt/live/oneuptime.example.com/fullchain.pem;
    ssl_certificate_key /etc/letsencrypt/live/oneuptime.example.com/privkey.pem;

    # The limits OneUptime's own ingress uses.
    client_max_body_size 50M;
    proxy_read_timeout 300s;
    proxy_send_timeout 300s;

    proxy_http_version 1.1;
    proxy_set_header Host $host;
    proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
    proxy_set_header X-Forwarded-Proto $scheme;
    proxy_set_header Upgrade $http_upgrade;
    proxy_set_header Connection $oneuptime_connection_upgrade;

    location / {
        proxy_pass http://127.0.0.1:8080;
    }

    # OpenTelemetry over gRPC.
    location /opentelemetry.proto.collector. {
        grpc_pass grpc://127.0.0.1:4317;
    }
}
```
憑證路徑是 Certbot 存放 Let's Encrypt 憑證的位置；如果你的憑證來自其他地方，請使用它自己的路徑。使用 `sudo nginx -t && sudo systemctl reload nginx` 檢查檔案並重新載入 Nginx。

在 Red Hat Enterprise Linux、以它為基礎的系統（例如 Rocky Linux 和 AlmaLinux）以及 Fedora 上，SELinux 不允許 Nginx 連線到 OneUptime，訪客會得到 **502 Bad Gateway**，直到你執行 `sudo setsebool -P httpd_can_network_connect on`。

`config.env` 保留上述步驟的設定：`HTTP_PROTOCOL=https`、`PROVISION_SSL=false` 和 `TRUSTED_PROXY_HOPS=2`，其中的 2 計算的是 Nginx 和 ingress。之後 `npm run doctor -- --all` 會顯示 `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Traefik
以服務的形式在此伺服器上執行 Traefik，或在使用 `network_mode: host` 的容器中執行它，讓它能連到 `127.0.0.1:8080`。它的靜態設定會指定進入點、憑證解析器和較長的讀取逾時，而一個動態設定檔會把 `HOST` 送到 OneUptime：

```yaml title="/etc/traefik/traefik.yml"
entryPoints:
  web:
    address: ":80"
    http:
      redirections:
        entryPoint:
          to: websecure
          scheme: https
  websecure:
    address: ":443"
    transport:
      respondingTimeouts:
        readTimeout: 300s

certificatesResolvers:
  letsencrypt:
    acme:
      email: ops@example.com
      storage: /etc/traefik/acme.json
      httpChallenge:
        entryPoint: web

providers:
  file:
    directory: /etc/traefik/dynamic
```

```yaml title="/etc/traefik/dynamic/oneuptime.yml"
http:
  routers:
    oneuptime:
      rule: Host(`oneuptime.example.com`)
      entryPoints:
        - websecure
      service: oneuptime
      tls:
        certResolver: letsencrypt
  services:
    oneuptime:
      loadBalancer:
        servers:
          - url: http://127.0.0.1:8080
```
Traefik 會自行取得並續約憑證、傳遞主機名稱、以自己的值取代訪客送出的任何 `X-Forwarded-Proto` 和 `X-Forwarded-For`，並讓 WebSocket 連線和 MCP 串流通過。從 Traefik 3 起，它會結束 60 秒內未讀完的請求，例如長時間的上傳：`readTimeout` 讓它擁有與 OneUptime 自己的 ingress 相同的 300 秒。它不限制請求本文，而 OneUptime 的 ingress 會拒絕超過 50 MB 的請求。變更 Traefik 的靜態設定後請重新啟動它；它會自行重新讀取動態檔案。

OneUptime 的 ingress 上的 Docker 標籤可以取代動態設定檔。若要這麼做，請在靜態設定中以 Docker 取代 `file` 作為提供者；當 Traefik 在容器中執行時，還要把 `/var/run/docker.sock` 掛載進去：

```yaml title="/etc/traefik/traefik.yml"
providers:
  docker:
    exposedByDefault: false
```

建立 `docker-compose.override.yml`（放在 `docker-compose.yml` 旁邊），或把以下內容加到你已有的檔案中；`npm start` 和 `npm run update` 會讀取它：

```yaml title="docker-compose.override.yml"
services:
  ingress:
    labels:
      - traefik.enable=true
      - traefik.http.routers.oneuptime.rule=Host(`oneuptime.example.com`)
      - traefik.http.routers.oneuptime.entrypoints=websecure
      - traefik.http.routers.oneuptime.tls.certresolver=letsencrypt
      - traefik.http.services.oneuptime.loadbalancer.server.port=7849
```

然後執行 `npm start`。進入點、憑證解析器和讀取逾時仍留在靜態設定中，因為標籤無法設定它們。`7849` 是 ingress 在其容器內接收 HTTP 的連接埠。

當 Traefik 前方也有 Cloudflare 的代理時，請在進入點的 `forwardedHeaders.trustedIPs` 下列出 Cloudflare 的位址，讓 Traefik 保留 Cloudflare 送來的訪客位址，並設定 `TRUSTED_PROXY_HOPS=3`：Cloudflare、Traefik 和 ingress。

`config.env` 保留上述步驟的設定：`HTTP_PROTOCOL=https`、`PROVISION_SSL=false` 和 `TRUSTED_PROXY_HOPS=2`，其中的 2 計算的是 Traefik 和 ingress。之後 `npm run doctor -- --all` 會顯示 `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab HAProxy
HAProxy 從一個檔案讀取憑證（後面接著它的憑證鏈）和它的金鑰：`cat fullchain.pem privkey.pem > /etc/haproxy/certs/oneuptime.example.com.pem`。保留 `/etc/haproxy/haproxy.cfg` 的 `global` 區段，並在它之後放入以下區段，取代其餘內容：

```text title="/etc/haproxy/haproxy.cfg"
defaults
    mode http
    option forwardfor
    timeout connect 5s
    timeout client  300s
    timeout server  300s
    # WebSocket connections stay open this long while quiet.
    timeout tunnel  1h

frontend oneuptime_http
    bind :::80 v4v6
    http-request redirect scheme https code 301

frontend oneuptime_https
    bind :::443 v4v6 ssl crt /etc/haproxy/certs/oneuptime.example.com.pem alpn h2,http/1.1
    http-request set-header X-Forwarded-Proto https
    default_backend oneuptime

backend oneuptime
    server ingress 127.0.0.1:8080
```
`:::443 v4v6` 會接受透過 IPv6 和 IPv4 來的訪客。HAProxy 會照瀏覽器送出的樣子傳遞主機名稱，`option forwardfor` 會把訪客的位址加到 `X-Forwarded-For`，而 `timeout tunnel` 會在 WebSocket 連線閒置時讓它們保持開啟。它不限制請求本文，而 OneUptime 的 ingress 會拒絕超過 50 MB 的請求。使用 `haproxy -c -f /etc/haproxy/haproxy.cfg && sudo systemctl reload haproxy` 檢查檔案並重新載入 HAProxy。

`config.env` 保留上述步驟的設定：`HTTP_PROTOCOL=https`、`PROVISION_SSL=false` 和 `TRUSTED_PROXY_HOPS=2`，其中的 2 計算的是 HAProxy 和 ingress。之後 `npm run doctor -- --all` 會顯示 `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Apache
在 Debian 和 Ubuntu 上，開啟網站所需的模組：

```bash
sudo a2enmod ssl http2 proxy proxy_http headers
```

```apache title="/etc/apache2/sites-available/oneuptime.conf"
<VirtualHost *:80>
    ServerName oneuptime.example.com
    Redirect permanent / https://oneuptime.example.com/
</VirtualHost>

<VirtualHost *:443>
    ServerName oneuptime.example.com
    Protocols h2 http/1.1

    SSLEngine on
    SSLCertificateFile    /etc/letsencrypt/live/oneuptime.example.com/fullchain.pem
    SSLCertificateKeyFile /etc/letsencrypt/live/oneuptime.example.com/privkey.pem

    # The host name the browser sent, the scheme, and the limits OneUptime's own ingress uses.
    ProxyPreserveHost On
    RequestHeader set X-Forwarded-Proto "https"
    ProxyTimeout 300
    LimitRequestBody 52428800

    # Some page addresses hold a name with a slash in it, such as qemu%2F100.
    AllowEncodedSlashes NoDecode

    # Everything goes to OneUptime, WebSocket connections included.
    ProxyPass        / http://127.0.0.1:8080/ nocanon upgrade=websocket
    ProxyPassReverse / http://127.0.0.1:8080/
</VirtualHost>
```
Apache 會自行把訪客的位址加到 `X-Forwarded-For`。`upgrade=websocket` 需要 Apache 2.4.47 或更新版本。憑證路徑是 Certbot 存放 Let's Encrypt 憑證的位置；如果你的憑證來自其他地方，請使用它自己的路徑。使用 `sudo a2ensite oneuptime && sudo apachectl configtest && sudo systemctl reload apache2` 啟用網站並重新載入 Apache。

在 Red Hat Enterprise Linux、以它為基礎的系統（例如 Rocky Linux 和 AlmaLinux）以及 Fedora 上，SELinux 不允許 Apache 連線到 OneUptime，訪客會得到 **503 Service Unavailable**，直到你執行 `sudo setsebool -P httpd_can_network_connect on`。

`config.env` 保留上述步驟的設定：`HTTP_PROTOCOL=https`、`PROVISION_SSL=false` 和 `TRUSTED_PROXY_HOPS=2`，其中的 2 計算的是 Apache 和 ingress。之後 `npm run doctor -- --all` 會顯示 `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Cloudflare Tunnel
Cloudflare 在它的邊緣結束 TLS，而此伺服器上的 `cloudflared` 會把每個請求帶到 ingress，因此此伺服器不需要對網際網路開放任何連接埠。使用 `cloudflared tunnel create oneuptime` 建立通道，它會寫出通道的認證檔案，再使用 `cloudflared tunnel route dns oneuptime oneuptime.example.com` 讓 `HOST` 指向通道。然後把認證檔案移到 `/etc/cloudflared`，並把 `HOST` 送到 ingress：

```yaml title="/etc/cloudflared/config.yml"
tunnel: <tunnel ID>
credentials-file: /etc/cloudflared/<tunnel ID>.json

ingress:
  - hostname: oneuptime.example.com
    service: http://localhost:8080
  - service: http_status:404
```
以服務的形式在此伺服器上執行 `cloudflared`，或在使用 `network_mode: host` 的容器中執行它，讓它能連到 `localhost:8080`，並在變更檔案後重新啟動它。如果是改從 Cloudflare 儀表板管理的通道，請在那裡把 `HOST` 路由到服務 `http://localhost:8080`。

Cloudflare 會傳遞主機名稱、傳送 `X-Forwarded-Proto`、把訪客的位址加到 `X-Forwarded-For`，並讓 WebSocket 連線通過。當 OneUptime 花超過 100 秒才回應某個請求時，它會以錯誤 524 結束該請求，而 OneUptime 自己的 ingress 會等 300 秒。在 Free 和 Pro 方案中，它接受最大 100 MB 的請求本文，比 OneUptime 的 ingress 接受的 50 MB 還多。

Cloudflare 只會傳遞它提供服務的名稱：位於自有網域上的狀態頁面、儀表板和表單，只有在它們是你的 Cloudflare 帳戶中的區域（每個區域都以一條位於最後一條規則之上的專屬規則路由到通道），或是 Cloudflare for SaaS 的自訂主機名稱時，才會到達通道。

`config.env` 保留上述步驟的設定：`HTTP_PROTOCOL=https`、`PROVISION_SSL=false` 和 `TRUSTED_PROXY_HOPS=2`，其中的 2 計算的是 Cloudflare 和 ingress，因為 `cloudflared` 不會在 `X-Forwarded-For` 中加入位址。之後 `npm run doctor -- --all` 會顯示 `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab AWS ALB
Application Load Balancer 會使用來自 AWS Certificate Manager 的憑證結束 TLS，並把每個請求轉送到此伺服器的連接埠 80。與位於另一台機器上的任何代理一樣，請略過上面的第一個步驟：ingress 保留在連接埠 80 和 443 上，而且只有負載平衡器的安全群組可以連到它們。以下列設定建立負載平衡器：

- 一個協定為 `HTTP`、連接埠為 `80` 的目標群組，以此伺服器為目標，並在路徑 `/status/live` 上進行健康檢查；無論主機名稱為何，OneUptime 都會回應該路徑。
- 一個位於連接埠 443、使用你的憑證並轉送到目標群組的 `HTTPS` 接聽程式，以及一個位於連接埠 80、重新導向到 HTTPS 的 `HTTP` 接聽程式。
- 在負載平衡器的屬性中，把閒置逾時設為 300 秒（取代 60 秒），與 OneUptime 自己的 ingress 等待其最慢回應的時間一樣長。

負載平衡器會傳遞主機名稱、傳送 `X-Forwarded-Proto`、把訪客的位址加到 `X-Forwarded-For`，並讓 WebSocket 連線通過。它不限制請求本文，而 OneUptime 的 ingress 會拒絕超過 50 MB 的請求。

`config.env` 保留告訴 OneUptime 它位於代理之後的那個步驟的設定：`HTTP_PROTOCOL=https`、`PROVISION_SSL=false` 和 `TRUSTED_PROXY_HOPS=2`，其中的 2 計算的是負載平衡器和 ingress。之後 `npm run doctor -- --all` 會顯示 `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
:::

它們每一個都會傳送 `X-Forwarded-Proto`，告訴 OneUptime 訪客是透過 HTTPS 而來。其他任何代理也必須傳送它，否則你自訂網域上的狀態頁面和儀表板的登入 Cookie 不會保留在 HTTPS 上。

#### 透過代理開啟你的執行個體

開啟 `https://oneuptime.example.com`。你應該會看到 OneUptime 的登入頁面，使用的是你代理的憑證。
:::

> [!NOTE]
> OpenTelemetry 也會經由你的代理到達 OneUptime：透過 HTTP 時使用 `/otlp`，透過 gRPC 時則如 [透過你自己的代理](#透過你自己的代理) 所述。

### 讓探測器、代理程式和 CLI 通過防火牆

OneUptime 前面的 Web 應用程式防火牆（例如 Cloudflare 的防火牆或 AWS WAF）可能會拒絕並非來自瀏覽器的請求。OneUptime 的程式會在每個請求的 `User-Agent` 標頭中寫明自己的名稱，因此你可以撰寫一條讓它們通過的規則：

| 程式 | `User-Agent` |
| --- | --- |
| [探測器](/docs/probe/custom-probe) | `OneUptime-Probe/19.0.0` |
| [伺服器](/docs/monitor/server-monitor)、[Docker 主機](/docs/telemetry/docker-host)和 [Kubernetes 叢集](/docs/telemetry/kubernetes-agent)上的代理程式 | `OneUptime-Agent/19.0.0` |
| Kubernetes AI 代理程式 | `oneuptime-kubernetes-ai-agent/19.0.0` |
| 其他 [基礎設施 AI 代理程式](/docs/ai/infrastructure-ai-agents) | `oneuptime-resource-ai-agent/19.0.0` |
| [Runner](/docs/runbooks/agents) | `OneUptime-Runner/19.0.0` |
| [CLI](/docs/cli/index) | `OneUptime-CLI/19.0.0` |
| [SIP 語音閘道](/docs/self-hosted/air-gapped-sms-and-calls) | `OneUptime-SipVoiceGateway/19.0.0` |
| `npm run doctor`, `oneuptime backup-check-in` | `OneUptime/19.0.0` |

每個名稱只需比對到斜線為止：斜線後面的版本會隨每次發行而改變。任何人都可以傳送這些名稱，所以該規則應當只略過針對機器人和瀏覽器的檢查；每個程式的金鑰由 OneUptime 自行檢查。OpenTelemetry Collector 和 SDK 傳送它們自己的名稱，而探測器 [替其他系統轉送的內容](/docs/probe/incoming-request-ingress) 會保留傳送方的 `User-Agent`。

### 位於你自己的代理之後的自訂網域

位於自有網域上的狀態頁面、儀表板和表單也會透過你的代理到達 OneUptime，因此代理必須透過 HTTPS 為這些網域中的每一個提供服務。有兩種設定可以做到這一點：有人新增網域時不需要變更代理，而且只為 OneUptime 已驗證其 CNAME 記錄的網域提供服務：

| | 由 Caddy 申請憑證 | 由 HAProxy 把網域轉送給 OneUptime |
| --- | --- | --- |
| **誰申請網域的憑證** | Caddy，在有人第一次開啟該網域時 | OneUptime，在網域通過驗證後向 Let's Encrypt 申請 |
| **HOST 的憑證** | Caddy 的 | 你的代理的 |
| **設定** | 上述步驟的設定 | `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt`、`INGRESS_PROXY_PROTOCOL=true`、`TRUSTED_PROXY_HOPS=1` |

Nginx 兩者都做不到：它不會申請憑證，而且在為 `HOST` 結束 TLS 的同時，它無法把其他名稱完整轉送出去，又同時向 OneUptime 指出每位訪客。在 Nginx 之後，請在每個網域的 **更多欄位** 下為它上傳憑證，或改為在 OneUptime 前方放置 Caddy 或 HAProxy。

#### 讓 Caddy 申請憑證

在 Caddy 為一個它還沒有憑證的名稱申請憑證之前，它會先詢問 OneUptime。`GET /status-page-api/custom-domain-allowed?domain=<name>` 對於 OneUptime 已驗證其 CNAME 記錄的狀態頁面、儀表板或表單的網域會回應 `200`，對其他任何名稱則回應 `404`，因此沒有人能讓 Caddy 為他們自己的名稱申請憑證。請把上述步驟的 Caddyfile 替換為：

```text title="Caddyfile"
{
	on_demand_tls {
		ask http://localhost:8080/status-page-api/custom-domain-allowed
	}
}

oneuptime.example.com {
	reverse_proxy localhost:8080
}

https:// {
	tls {
		on_demand
	}
	reverse_proxy localhost:8080
}
```

重新載入 Caddy，例如使用 `sudo systemctl reload caddy`。`config.env` 保留上述步驟的設定，包括 `TRUSTED_PROXY_HOPS=2`：Caddy 會以它看到的位址取代訪客送出的任何 `X-Forwarded-For`。

第一次造訪新驗證的網域時，會等待幾秒鐘讓 Caddy 申請它的憑證。在最近一分鐘內驗證的網域，在這一分鐘結束前可能會回應 `404`，因為 OneUptime 會把每個回應保留一分鐘。Caddy 會照瀏覽器送出的樣子傳遞每個名稱，因此 OneUptime 會提供該網域的狀態頁面、儀表板或表單。

#### 使用 HAProxy 把網域轉送給 OneUptime

在這裡，HAProxy 以它自己的憑證為 `HOST` 結束 TLS，並把其他每個名稱完整轉送給 OneUptime 的 ingress，由 ingress 向 Let's Encrypt 申請每個網域的憑證並提供它，就像前方沒有代理時一樣。完整轉送的連線沒有可供代理加入訪客的 `X-Forwarded-For`，因此 HAProxy 改用 PROXY 協定指出每位訪客，用在它對 ingress 開啟的每條連線上，包括 `HOST` 的連線。接著 ingress 會加入 OneUptime 唯一計算的 `X-Forwarded-For` 項目，因此 `TRUSTED_PROXY_HOPS` 改回 `1`。

ingress 看到的 HAProxy 連線來自 OneUptime 的 Docker 網路的閘道。輸出它的位址：

```bash
docker network ls --quiet --filter name=_oneuptime | xargs docker network inspect --format '{{range .IPAM.Config}}{{.Gateway}} {{end}}'
```

把它放進 `config.env`，取代 `172.18.0.1`，放在上述步驟的設定旁邊：

```ini title="config.env"
TRUSTED_PROXY_HOPS=1
CUSTOM_DOMAIN_CERTIFICATES=letsencrypt
INGRESS_PROXY_PROTOCOL=true
INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES=172.18.0.1
```

HAProxy 從一個檔案讀取 `HOST` 的憑證（後面接著它的憑證鏈）和它的金鑰：`cat fullchain.pem privkey.pem > /etc/haproxy/certs/oneuptime.example.com.pem`。

```text title="/etc/haproxy/haproxy.cfg"
defaults
    timeout connect 5s
    timeout client  300s
    timeout server  300s
    timeout tunnel  1h

# Port 80: HOST goes to HTTPS. Every other name goes on to OneUptime,
# which answers Let's Encrypt's checks of the custom domains there.
frontend oneuptime_http
    bind :::80 v4v6
    mode http
    http-request redirect scheme https code 301 if { hdr(host) -i oneuptime.example.com }
    default_backend oneuptime_ingress_http

# Port 443: TLS for HOST ends at HAProxy. Every other name passes on whole.
frontend oneuptime_https
    bind :::443 v4v6
    mode tcp
    tcp-request inspect-delay 5s
    tcp-request content accept if { req.ssl_hello_type 1 }
    use_backend oneuptime_host_tls if { req.ssl_sni -i oneuptime.example.com }
    default_backend oneuptime_ingress_tls

backend oneuptime_host_tls
    mode tcp
    server host abns@oneuptime_host send-proxy-v2

frontend oneuptime_host
    bind abns@oneuptime_host accept-proxy ssl crt /etc/haproxy/certs/oneuptime.example.com.pem alpn h2,http/1.1
    mode http
    http-request set-header X-Forwarded-Proto https
    default_backend oneuptime_ingress_http

backend oneuptime_ingress_http
    mode http
    server ingress 127.0.0.1:8080 send-proxy-v2

backend oneuptime_ingress_tls
    mode tcp
    server ingress 127.0.0.1:8443 send-proxy-v2
```

使用 `haproxy -c -f /etc/haproxy/haproxy.cfg && sudo systemctl reload haproxy` 檢查檔案並重新載入 HAProxy，然後執行 `npm start`。現在 ingress 在連接埠 8080 和 8443 上只接受以 PROXY 協定開始的連線，而 `npm start`、`npm run doctor` 和隨附的探測器改為透過 `127.0.0.1:7848` 連到它（請參閱 [在傳送 PROXY 協定的負載平衡器之後](#在傳送-proxy-協定的負載平衡器之後)）。

之後 `npm run doctor -- --all` 會顯示 `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.` 自訂網域在通過驗證後 15 分鐘內，就會以它自己的 Let's Encrypt 憑證提供服務：它的狀態欄會說明何時。

## 透過 gRPC 傳送 OTLP

ingress 會在伺服器的連接埠 4317（OpenTelemetry 的預設值）上接受以 gRPC 傳送、不使用 TLS 的 OTLP，由 `config.env` 中的 `ONEUPTIME_OTLP_GRPC_PORT` 發布。把匯出器指向 `oneuptime.example.com:4317` 並關閉 TLS，然後在 `x-oneuptime-token` 標頭中傳送你的擷取金鑰。在 OpenTelemetry Collector 中：

```yaml title="otel-collector-config.yaml"
exporters:
  otlp:
    endpoint: oneuptime.example.com:4317
    tls:
      insecure: true
    headers:
      x-oneuptime-token: YOUR_ONEUPTIME_INGESTION_KEY
```

不使用 TLS 時，匯出器和 OneUptime 之間網路上的任何人都能讀取擷取金鑰和遙測資料，因此請在你信任的網路上使用連接埠 4317。透過網際網路時，請以 TLS 傳送 gRPC：當 OneUptime 自己以 HTTPS 提供它的位址時，傳送到連接埠 443（使用 Let's Encrypt 憑證時為 `PROVISION_SSL=true`，使用 [你自己的憑證](#使用你自己的憑證) 時為 `SSL_CERTIFICATE_FILE`），或透過你自己的代理傳送。

### 透過你自己的代理

你的代理會結束 TLS，因此匯出器會透過 TLS 傳送到 `oneuptime.example.com:443`，不需要 `insecure: true`。依照 [使用你自己的反向代理](#使用你自己的反向代理) 所示設定後，Caddy、Traefik、HAProxy 和 Apache 會把 gRPC 與其他所有內容一起轉送。Nginx 預設不會轉送尾端欄位（trailers），而 gRPC 正是在其中說明 OneUptime 是否接收了遙測資料，因此它的設定會把 gRPC 以不使用 TLS 的 HTTP/2 傳送到連接埠 4317。

其他任何代理都必須接受來自匯出器的 HTTP/2，並且轉送尾端欄位，或同樣把以 `/opentelemetry.proto.collector.` 開頭的路徑傳送到連接埠 4317。當代理位於另一台機器上時，那是此伺服器的連接埠 4317，而不是 `127.0.0.1:4317`：只讓該代理連到它。

### 關閉連接埠

在 `config.env` 中把這項設定留空，然後執行 `npm start`：

```ini title="config.env"
ONEUPTIME_OTLP_GRPC_PORT=
```

透過 HTTP 傳送的 OTLP 會繼續在 `ONEUPTIME_HTTP_PORT` 上運作。在這項設定推出之前建立的 `config.env` 沒有它的那一行，因此在 `npm run update` 加上那一行之前，該連接埠會保持關閉。`NGINX_HTTP2=off` 也會關閉此連接埠上的 gRPC。

`npm run doctor` 會像匯出器一樣，不帶金鑰地呼叫該連接埠，並說明 OneUptime 是否有回應。

## 訪客位址

OneUptime 依每位訪客連線時使用的位址來計算訪客：登入限制、其他依位址的限制，以及狀態頁面和儀表板的 IP 允許清單都會讀取它。有三種部署需要一項設定，才能讓該位址成為訪客自己的位址：

| 部署 | 設定 |
| --- | --- |
| 有人透過 IPv6 存取 OneUptime，例如透過 `AAAA` 記錄 | 在 `docker-compose.override.yml` 中為 OneUptime 的網路開啟 IPv6 |
| OneUptime 前面有你自己的反向代理 | `TRUSTED_PROXY_HOPS=2`，並且 ingress 發布在 `127.0.0.1` 上（請參閱[使用你自己的反向代理](#使用你自己的反向代理)） |
| 前方是自行結束每條連線的負載平衡器：DigitalOcean 的、Hetzner 的、Linode NodeBalancer、AWS Classic Load Balancer、HAProxy | `INGRESS_PROXY_PROTOCOL=true`，並加上負載平衡器的位址（請參閱 [在傳送 PROXY 協定的負載平衡器之後](#在傳送-proxy-協定的負載平衡器之後)） |

OneUptime 的網路沒有開啟 IPv6 時，Docker 會用它自己的一個位址把每位透過 IPv6 來的訪客轉交給 OneUptime，OneUptime 就會把他們全部算作同一位訪客：一個人的登入失敗可能會把其他人鎖在外面。開啟 IPv6 需要 Docker Engine 27 或更新版本（`docker version` 會顯示你的版本）。

:::steps
### 開啟 IPv6

建立 `docker-compose.override.yml`（放在 `docker-compose.yml` 旁邊），或把以下內容加到你已有的檔案中；`npm start` 和 `npm run update` 會讀取它：

```yaml title="docker-compose.override.yml"
networks:
  oneuptime:
    enable_ipv6: true
```

### 重新啟動 OneUptime

```bash
npm stop
npm start
```

OneUptime 會先停止，再於網路開啟 IPv6 的情況下重新啟動。你的資料會保留。如果你自己的容器（例如反向代理）仍連接在 OneUptime 的網路上，Docker 無法刪除這個網路：請先把它從 OneUptime 的網路中斷連線，之後再連接回來。如果 `npm start` 因 `has active endpoints` 而停止，請中斷它的連線，然後再次執行 `npm stop` 和 `npm start`。

### 檢查網路

```bash
docker network ls --quiet --filter name=_oneuptime | xargs docker network inspect | grep EnableIPv6
```

它會輸出 `"EnableIPv6": true,`。
:::

### 在傳送 PROXY 協定的負載平衡器之後

自行結束每條連線的負載平衡器會從它自己的位址把每位訪客轉交給 OneUptime，因此 OneUptime 會把他們全部算成一位訪客。大多數這類負載平衡器都能傳送 PROXY 協定，它會在每條連線的開頭指出訪客：在 DigitalOcean 和 Hetzner 的負載平衡器設定中，它是一個名為 **Proxy Protocol** 的開關；在 Linode NodeBalancer 上，則是每個連接埠設定中的 **Proxy Protocol**。

請同時在負載平衡器和 `config.env` 中開啟它。開啟後，ingress 在 `ONEUPTIME_HTTP_PORT`、`STATUS_PAGE_HTTPS_PORT` 和 `ONEUPTIME_OTLP_GRPC_PORT` 發布它的地方，只接受以 PROXY 協定開始的連線，並捨棄其他任何連線：

```ini title="config.env"
INGRESS_PROXY_PROTOCOL=true
INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES=10.0.0.0/8
```

`INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES` 是負載平衡器用來連到此伺服器的位址，以逗號分隔：它的私人網路範圍，或它自己的位址。OneUptime 只會在來自這些位址的連線上，從 PROXY 協定取得訪客的位址，而來自其他任何地方的連線則保留它自己的位址。然後執行 `npm start`；如果開關已開啟卻沒有位址，它會停止。

請用你的雲端供應商的防火牆，只讓負載平衡器連到這些連接埠：任何從你信任的位址連到它們的人，都可以把任何位址宣稱為自己的位址。

此伺服器自己的請求（來自隨附的探測器、`npm start` 結尾的檢查和 `npm run doctor`）會送到 `127.0.0.1:7848`，在開關開啟期間，ingress 會在那裡接受不使用 PROXY 協定的請求；`npm start` 會把探測器指向那裡，並加以說明。`TRUSTED_PROXY_HOPS` 保持不變：傳送 PROXY 協定的負載平衡器不會加入 `X-Forwarded-For`。

[獨立快速開始](#獨立快速開始無需複製無需-nodejs) 在它的 `.env` 中接受這兩項設定。它的探測器在快速開始自己的網路上以名稱連到 ingress，因此也請在同一個 `.env` 中以 `GLOBAL_PROBE_1_ONEUPTIME_URL=http://ingress:7848` 把它指向那裡不使用 PROXY 協定接受請求的連接埠：否則它會顯示為已中斷連線，而且不執行任何監測器。

若要關閉它，請清空 `config.env` 中的 `INGRESS_PROXY_PROTOCOL`，在負載平衡器上關閉它，然後執行 `npm start`。

當多人從同一個私人網路位址登入時，Admin Dashboard 的 **OneUptime 健康狀態** 頁面會指出這一點，並列出可以改變它的設定。

## 在對外代理伺服器之後

當此伺服器只能透過代理伺服器連到網際網路時，OneUptime 有三個部分需要它。每個部分都從自己的地方取得它：

| 什麼會連到網際網路 | 在哪裡設定它的代理伺服器 |
| --- | --- |
| OneUptime 的應用程式和全域 Runner，以及擴展覆寫設定的 worker、critical worker 和 telemetry writer：電子郵件和簡訊供應商、Slack、Microsoft Teams、Webhook、LLM 供應商和 Let's Encrypt | `config.env` 中的 `HTTPS_PROXY`、`HTTP_PROXY` 和 `NO_PROXY` |
| 探測器，用於它所監測的網站 | `config.env` 中的 `GLOBAL_PROBE_1_HTTPS_PROXY_URL`、`GLOBAL_PROBE_1_HTTP_PROXY_URL` 和 `GLOBAL_PROBE_1_NO_PROXY` |
| Docker，用於拉取 OneUptime 的映像檔 | Docker 常駐程式自己的代理伺服器設定 |

在拉取任何內容之前，當已設定代理伺服器但 Docker 常駐程式沒有設定時，以及當你的 shell 有一個 `config.env` 沒有指定的代理伺服器時，`npm start` 會發出警告。

:::steps
### 在 config.env 中設定代理伺服器

```bash title="config.env"
HTTPS_PROXY=http://proxy.corp.example:3128
HTTP_PROXY=http://proxy.corp.example:3128
NO_PROXY=.corp.example,10.0.0.0/8
```

使用者名稱和密碼要放在 URL 中，並經過百分比編碼：密碼 `p@ss` 寫成 `http://user:p%40ss@proxy.corp.example:3128`。請以容器能連到的位址指定代理伺服器。在容器內，`127.0.0.1` 和 `localhost` 是容器本身，而不是此伺服器。

OneUptime 自己的服務一律直接連線。`NO_PROXY` 指定其他要直接連線的主機，以逗號分隔：名稱、後綴（例如 `.corp.example`）或範圍（例如 `10.0.0.0/8`）。在這幾行推出之前建立的 `config.env` 沒有它們：`npm run update` 會加上它們。

### 讓 Docker 常駐程式使用代理伺服器

在 Linux 上，為 Docker 的服務開啟一個 drop-in 檔案：

```bash
sudo systemctl edit docker
```

加入以下幾行並儲存：

```ini
[Service]
Environment="HTTPS_PROXY=http://proxy.corp.example:3128"
Environment="HTTP_PROXY=http://proxy.corp.example:3128"
Environment="NO_PROXY=localhost,127.0.0.1"
```

重新啟動 Docker。在它重新啟動期間，OneUptime 的容器會停止：

```bash
sudo systemctl restart docker
```

現在 `docker info` 會把代理伺服器顯示為 `HTTP Proxy` 和 `HTTPS Proxy`。在 Docker Desktop 上，請改在 Docker Desktop 自己的設定中設定它，位於 Resources 下的 Proxies。

### 使用代理伺服器啟動 OneUptime

```bash
npm start
```

容器會以代理伺服器重新建立。`docker compose restart` 不會重新讀取 `config.env`。
:::

若要查看伺服器使用的是什麼，請在 Admin Dashboard 中開啟支援套件。它的 `outboundProxy` 會以主機和連接埠指出代理伺服器，絕不包含其使用者名稱或密碼，並列出不論 `NO_PROXY` 如何設定都會直接連線的主機。哪些連線會使用代理伺服器，請參閱 [私有網路存取](/docs/self-hosted/private-network-access#在對外代理伺服器之後)。

## 信任你自己的憑證授權單位

OneUptime 信任公開的憑證授權單位。由你自己的憑證授權單位簽署憑證的伺服器會被拒絕，直到 OneUptime 也信任該授權單位為止：SMTP 轉送伺服器、SSO 提供者、Webhook、你監測的網站，或檢查 TLS 的代理伺服器。一項設定就能讓 OneUptime 的每個部分都信任它。

:::steps
### 把憑證放在伺服器上

把你的憑證授權單位的憑證複製到 OneUptime 資料夾的 `certs` 資料夾中，並讓伺服器的每個使用者都能讀取它：

```bash
cp /path/to/corp-root-ca.pem certs/ca-certificates.pem
chmod 644 certs/ca-certificates.pem
```

該檔案是 PEM 格式：它以 `-----BEGIN CERTIFICATE-----` 開頭。若要信任多個授權單位，請把它們的憑證一個接一個放進檔案中。DER 格式的憑證可以用 `openssl x509 -inform der -in ca.crt -out ca.pem` 轉換。Git 不會動 `certs` 資料夾中你的檔案。

### 在 config.env 中指定該檔案

```bash title="config.env"
TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem
```

不以 `/` 開頭的路徑會從 OneUptime 資料夾讀取。在這項設定推出之前建立的 `config.env` 沒有這一行：`npm run update` 會加上它。

### 使用你的憑證授權單位啟動 OneUptime

```bash
npm start
```

`npm start` 會先檢查該檔案。當檔案遺失或不含任何憑證時，它會停止，並說明 OneUptime 信任多少個憑證授權單位。
:::

Docker Compose 會以唯讀方式把該檔案掛載到應用程式、ingress、探測器和全域 Runner 中，以及擴展覆寫設定的 worker、critical worker 和 telemetry writer 中。除了公開的憑證授權單位之外，它們每一個都會信任它：用於電子郵件、單一登入、Webhook、LLM 供應商、Let's Encrypt 或 [你自己的 ACME 伺服器](#從另一個-acme-伺服器或透過-dns-申請憑證)，以及每個監測器。探測器啟動時，也會把它提供給合成監測器的瀏覽器。[獨立快速開始](#獨立快速開始無需複製無需-nodejs) 也會以同樣的方式把它掛載到自己的應用程式、ingress、探測器、全域 Runner 和 doctor 中：在它的 `.env` 中依 `compose.quickstart.yml` 所在資料夾的相對路徑指定它，例如 `TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem`，然後執行 `docker compose -f compose.quickstart.yml up -d`。它沒有檢查該檔案的 `npm start`：檔案不存在時，啟動會在取代任何容器之前停止。

每個容器都會在啟動時讀取該檔案。變更檔案內容後，請重新啟動 OneUptime：

```bash
npm stop
npm start
```

`config.env` 中的 `NODE_EXTRA_CA_CERTS` 和 `NODE_TLS_REJECT_UNAUTHORIZED` 不會傳到任何容器，因此它們不會改變任何事情：`npm run doctor` 發現它們時會說明這一點。不要為了連到這樣的伺服器而關閉憑證檢查。否則網路上的任何人都能讀取並變更 OneUptime 傳送的內容。

設定 `TWILIO_CA_BUNDLE` 時，它會指定 OneUptime 對 Twilio 的請求唯一信任的憑證授權單位：不包括公開的，也不包括你的。把它留空，這些請求就會同時信任兩者。

Admin Dashboard 中的 **OneUptime 健康狀態** 會在你的某個憑證授權單位到期前 30 天發出警告，並在某個已經到期或無法讀取該檔案時說明。支援套件會在 `trustedCaCertificates` 中列出它們：每一個的名稱、簽發者、到期日和指紋，絕不包含檔案本身。

## 正式環境檢查清單

Docker Compose 在一台伺服器上為每個服務只執行一份，適合小型團隊與家庭實驗室。在依賴它之前，請逐項檢查這份清單。

| 面向 | 要做的事 |
| --- | --- |
| **密鑰** | `config.env` 中沒有任何值仍是 `please-change-this-to-random-value` 預留位置。請參閱 [產生隨機密鑰](#產生隨機密鑰)。對於以預留位置 `DATABASE_PASSWORD` 啟動過的安裝，請參閱 [變更資料庫密碼](#變更資料庫密碼)。只有你能讀取 `config.env`：伺服器的其他使用者也能讀取時，`npm run doctor` 會指出，而 `npm run doctor -- --fix` 會修正這一點。請參閱 [將密鑰保存在你的密鑰儲存庫中](/docs/self-hosted/hardening#將密鑰保存在你的密鑰儲存庫中)。 |
| **HTTPS** | 大家透過 HTTPS 連到 OneUptime，且已設定 `HTTP_PROTOCOL=https`。請參閱 [設定 HTTPS](#設定-https)。 |
| **註冊** | 團隊成員都有帳號後，在 Admin Dashboard 的 **設定 > 驗證** 下關閉 **允許註冊**。 |
| **登入連結** | 登入頁面可以透過電子郵件傳送登入連結，這需要郵件伺服器。如果不需要，請在 Admin Dashboard 的 **設定 > 驗證** 下關閉 **允許使用電子郵件連結登入**。請參閱 [使用電子郵件連結登入](/docs/introduction/your-account#使用電子郵件連結登入)。 |
| **防火牆** | 只有連接埠 80 和 443（以及 SSH）對網際網路開放。OneUptime 只在 `127.0.0.1` 上發布 PostgreSQL 的連接埠 5400。你自己發布的其他連接埠，請用雲端供應商的防火牆關閉：`ufw` 規則不適用於 Docker 發布的連接埠。 |
| **開機時啟動** | Docker 在每次開機時啟動，因此 OneUptime 會在重新開機後恢復運作。在使用 systemd 的伺服器上，`systemctl is-enabled docker` 會輸出 `enabled`；如果沒有，請執行 `sudo systemctl enable docker`。安裝程式會開啟這項設定，而 `npm start` 和 `npm run doctor` 會在它關閉時提示。 |
| **訪客位址** | Admin Dashboard 的 **OneUptime 健康狀態** 頁面沒有提示多人從同一個位址登入。請參閱[訪客位址](#訪客位址)。 |
| **備份** | 每天備份 PostgreSQL，並把副本移出伺服器。請參閱 [備份與還原](#備份與還原)。已經演練過還原：請參閱 [災難復原](/docs/installation/disaster-recovery#演練還原)。 |
| **電子郵件** | 已在 Admin Dashboard 的 **設定 > 通知 > 電子郵件** 下設定郵件伺服器，讓 OneUptime 能傳送邀請與通知。請參閱 [SMTP](/docs/emails/smtp)。 |
| **磁碟** | 持續留意剩餘空間。ClickHouse 會隨保留的遙測資料成長（請參閱 [規模與容量規劃](/docs/installation/sizing)）；每個容器的日誌上限為 50 MB（3 個輪替檔案）。Docker 的資料根目錄位於有成長空間的磁碟上：請參閱 [將 OneUptime 的資料放在專屬磁碟上](#將-oneuptime-的資料放在專屬磁碟上)。 |
| **更新** | 至少每週更新一次 OneUptime。新版本發布頻繁。請參閱 [更新 OneUptime](#更新-oneuptime)。 |
| **外部監看** | OneUptime 停止時，OneUptime 以外的某個人會得知。請參閱 [從外部監看 OneUptime](#從外部監看-oneuptime)。 |
| **自身指標** | OneUptime 把自己的指標、追蹤和日誌傳送到它以外、會依據它們發出警示的系統。請參閱 [監測 OneUptime](/docs/self-hosted/monitor-oneuptime)。 |
| **高可用性** | 如果需要，請改用 Kubernetes 上的 [Helm chart](https://artifacthub.io/packages/helm/oneuptime/oneuptime)。請參閱 [搬移 OneUptime](/docs/installation/move)。 |

### 變更資料庫密碼

PostgreSQL 會一直使用建立時的密碼，所以只變更 `config.env` 中的 `DATABASE_PASSWORD` 會讓 OneUptime 無法連到自己的資料庫。要為以預留位置啟動過的安裝設定專屬密碼，請同時在 PostgreSQL 和 `config.env` 中變更它，然後重新啟動 OneUptime：

```bash
NEW_PASSWORD=$(openssl rand -hex 32) &&
  echo "ALTER USER CURRENT_USER PASSWORD '$NEW_PASSWORD';" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -v ON_ERROR_STOP=1 -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"' &&
  sed -i "s/^DATABASE_PASSWORD=.*/DATABASE_PASSWORD=$NEW_PASSWORD/" config.env
npm start
```

如果你設定了 `DATABASE_BACKUP_PASSWORD` 和 `DATABASE_RESTORE_PASSWORD`，也請為它們填入新值。

## 備份與還原

PostgreSQL 保存你設定的一切：監測器、事件、狀態頁面、使用者。`npm run backup` 會把它傾印到 `Backups` 資料夾中的一個檔案，而 `npm start` 會把它排程在每晚執行。Enterprise Edition 還可以從 Admin Dashboard 依排程把 PostgreSQL 和 ClickHouse 備份到你自己的儲存空間：請參閱 [備份](/docs/installation/backups)。[災難復原](/docs/installation/disaster-recovery) 說明每種備份方式可能遺失多少資料，以及如何演練還原。

:::steps
### 為備份指令碼提供資料庫密碼

在 `config.env` 中將 `DATABASE_BACKUP_PASSWORD` 留空即可自動沿用 `DATABASE_PASSWORD`（若使用外部 PostgreSQL，可另行設定備份密碼）。

### 執行備份

```bash
npm run backup
```

它不使用 `sudo`，直接執行 Docker，並寫入 `Backups/db-<date>T<time>Z-v<version>.backup`，檔名取自它開始的時間（UTC）以及產生它的 OneUptime 版本。備份成功後，它會刪除比它早 `BACKUP_KEEP_DAYS` 天以上的備份（預設 14 天；設為 0 則全部保留）；當資料夾的空間小於上一次備份的大小再加五分之一時，它會拒絕開始，而不是占滿資料庫所在的磁碟。請另外備份 `config.env`（特別是 `ENCRYPTION_SECRET`，或 `ENCRYPTION_SECRET_FILE` 指定的檔案）。請以擁有 `config.env` 的使用者或 root 身分執行它：其他人都無法讀取私有的 `config.env`。

每次執行都會把結果告訴 OneUptime，因此 Admin Dashboard 中的伺服器初始設定會顯示上一次備份何時完成，並在備份失敗或上一次備份已超過一週時提示。傾印失敗的執行會說明這一點並以錯誤結束，這樣 cron 工作也能察覺。

備份失敗，或一週內沒有產生任何備份，都會在 OneUptime 健康狀態中列為需要修正的問題；主要管理員會透過他們的[故障通知](/docs/emails/email-providers#在電子郵件或探測器停止時收到通知)收到通知，並在備份恢復正常時再收到一次。

### 檢查每晚的備份

`npm start` 會排程在這台伺服器的時間每天 03:00 執行 `npm run backup`：以 root 執行時使用 systemd 計時器 `oneuptime-backup.timer`，否則使用 `/etc/cron.d/oneuptime-backup`，再不然就使用你的 crontab。每次排程執行都會把它做了什麼寫入 `Backups/backup.log`，並且除了傾印檔之外，還會在磁碟上保留 2 GB 的可用空間（小於 20 GB 的磁碟則保留十分之一）：空間不足時，它不會產生傾印，伺服器初始設定會顯示備份因磁碟空間不足而失敗。如果使用的是 systemd 計時器，下面的指令會顯示它下一次執行的時間：

```bash
systemctl list-timers oneuptime-backup.timer
```

如果使用 crontab，`crontab -l` 會顯示它。若要在其他時間備份，請在 `config.env` 中設定 `BACKUP_AT`（例如 `BACKUP_AT=01:30`），然後執行 `npm start`。若要關閉排程，請設定 `BACKUP_SCHEDULE=off`，然後執行 `npm start`。排程遺失或過時時，`npm run doctor` 會指出，而 `npm run doctor -- --fix` 會把它補回來。當 Enterprise Edition 的排程備份已開啟，或你自己的 cron 工作會執行 `npm run backup` 時，`npm start` 不會排程任何東西。`backup.sh` 和 `restore.sh` 會從它們自己的資料夾執行，因此 `bash /opt/oneuptime/backup.sh` 在任何資料夾中都能運作。

### 檢查備份能否還原

寫入完成的備份，還不等於能還原的備份。若要檢查備份，請執行：

```bash
npm run backup -- --verify
```

備份完成後，它會使用 `pg_restore --exit-on-error` 把傾印還原到 Docker 中一個臨時的 PostgreSQL，計算其中的專案數，然後移除這個臨時 PostgreSQL。OneUptime 使用的任何東西都不會變更。傾印無法還原時，這次執行會說明原因並以錯誤結束，傾印則會保留。在 `config.env` 中設定 `BACKUP_VERIFY=weekly`，每晚的備份就會每週檢查一次傾印，並在某次檢查未通過之後改為每晚檢查。

這項檢查需要 Docker 存放資料的位置有可用的磁碟空間，以容納資料庫的第二份副本。空間不足，或 Docker 無法啟動臨時 PostgreSQL 時，檢查不會執行：這次執行會說明原因並以錯誤結束，備份則會保留。每次檢查都會把結果告訴 OneUptime，因此伺服器初始設定會顯示備份上一次成功還原的時間，以及還原花了多久。設定了 `BACKUP_VERIFY=weekly`，而 30 天內沒有任何檢查通過時，伺服器初始設定會顯示備份未經證實可以還原。

### 把備份複製到伺服器以外

與資料庫位於同一顆磁碟上的備份，無法在這顆磁碟損毀後保存下來。

在 `config.env` 中設定 `BACKUP_OFFSITE_DESTINATION` 後，`npm run backup` 會把它產生的每個備份複製到那裡，檢查副本與備份大小相同，並刪除那裡比它早 `BACKUP_KEEP_DAYS` 天以上的副本，但絕不刪除剛產生的那一份。它使用 `rclone/rclone` Docker 映像檔中的 rclone 複製，因此不需要安裝任何東西。保持出廠時的空白時，備份只會留在這台伺服器上。`BACKUP_OFFSITE_DESTINATION` 可以是下列其中之一：

- `s3://my-bucket/oneuptime`：Amazon S3 儲存貯體中的資料夾。請把儲存貯體的區域填入 `BACKUP_OFFSITE_REGION`（空白時為 `us-east-1`），並把存取金鑰填入 `BACKUP_OFFSITE_ACCESS_KEY_ID` 和 `BACKUP_OFFSITE_SECRET_ACCESS_KEY`；如果伺服器的執行個體角色可以使用該儲存貯體，則兩者都不用填。
- 支援 S3 協定的儲存空間也一樣，例如 MinIO、Cloudflare R2、Backblaze B2 或 Wasabi，並把它的位址填入 `BACKUP_OFFSITE_ENDPOINT`，例如 `https://<account-id>.r2.cloudflarestorage.com`。
- `sftp://backup@nas.example.com/oneuptime`：透過 SSH 連到的伺服器上的資料夾。路徑從該伺服器的根目錄算起，因此 `sftp://backup@nas.example.com/~/oneuptime` 是 `backup` 主資料夾中的資料夾，而 `nas.example.com:2222` 會連到連接埠 2222。它使用 `BACKUP_OFFSITE_SSH_KEY` 指定的私密金鑰登入，否則使用 `~/.ssh/id_ed25519`、`id_ecdsa` 或 `id_rsa`，而且只會登入金鑰在 `~/.ssh/known_hosts` 中的伺服器：請先用 `ssh` 連線一次，把它加進去。這些是執行備份之使用者的檔案；每晚的備份以執行 `npm start` 的使用者身分執行。
- `/mnt/nas/oneuptime`：這台伺服器上的資料夾，例如掛載在那裡的網路共用資料夾。

```bash title="config.env"
BACKUP_OFFSITE_DESTINATION=s3://my-bucket/oneuptime
BACKUP_OFFSITE_REGION=eu-west-1
BACKUP_OFFSITE_ACCESS_KEY_ID=your-access-key-id
BACKUP_OFFSITE_SECRET_ACCESS_KEY=your-secret-access-key
```

金鑰或 SSH 帳號需要能在那裡寫入、讀取、列出和刪除檔案。`npm run doctor` 會用一個測試檔案逐一執行這些動作，並指出哪一項失敗，讓錯誤在當晚的備份之前就顯現出來。金鑰和密語絕不會顯示，也不會寫入 `Backups/backup.log`。下面說明的、由 `--with-clickhouse` 寫出的 ClickHouse 匯出會隨傾印一起複製：會檢查它的每個檔案在那裡的大小是否與這裡相同，而且它會在那裡隨傾印一起刪除。寫到 `File(...)` 的 ClickHouse 原生備份不會複製：它會留在這台伺服器上的 `oneuptime_clickhouse` 磁碟區中。若要讓它也位於伺服器之外，請把它寫到 `S3(...)`，或使用 `--with-clickhouse`。

複製失敗時，備份會留在 `Backups` 資料夾中，這次執行會說明原因並以錯誤結束，伺服器初始設定會把備份顯示為失敗：它會說明上一次備份沒有複製到伺服器以外。否則，伺服器初始設定會說明上一次備份是否已複製到伺服器以外，還是只在這台伺服器上。沒有完整複製的 ClickHouse 匯出同樣算是複製失敗，其中已複製的部分會在那裡刪除。當 ClickHouse 部分是寫到 `File(...)` 的原生備份時，伺服器初始設定會說明備份已複製到伺服器以外，但不包括其 ClickHouse 部分。

若要連同還原所需的 `ENCRYPTION_SECRET` 一起複製 `config.env`，請設定 `BACKUP_OFFSITE_INCLUDE_CONFIG=true`，並在 `BACKUP_OFFSITE_PASSPHRASE` 中設定一個長密語。`config.env` 會以該密語加密，以 `config-<date>T<time>Z-v<version>.env.enc` 的名稱複製到每個備份旁邊。若要讀取它，請使用 OpenSSL 1.1.1 或更新版本，它會詢問密語：

```bash
openssl enc -d -aes-256-cbc -md sha256 -pbkdf2 -iter 600000 -in config-<date>T<time>Z-v<version>.env.enc -out config.env
```

請把密語保存在這台伺服器以外的地方，例如密碼管理器：沒有它，就無法讀取 `config.env` 的副本。
:::

只有伺服器本機能連到 PostgreSQL：它在 `127.0.0.1` 的連接埠 5400 上回應。要從另一台機器備份它，請在那台機器上開一條 SSH 通道，然後連到那台機器自己的連接埠 5400：

```bash
ssh -N -L 5400:127.0.0.1:5400 you@oneuptime.example.com
```

:::details 在私有網路位址上發布 PostgreSQL
如果私有網路中的某個工具必須不經通道連到 PostgreSQL，請同時把它發布在伺服器於該網路中的位址上，並使用獨立的連接埠。在 `docker-compose.yml` 旁邊建立 `docker-compose.override.yml`；`npm start` 和 `npm run update` 會讀取它：

```yaml title="docker-compose.override.yml"
services:
  postgres:
    ports:
      - "10.0.0.5:5401:5432"
```

把 `10.0.0.5` 換成伺服器自己的私有位址，絕不要使用公開位址，並先為 PostgreSQL 設定專屬密碼（請參閱 [變更資料庫密碼](#變更資料庫密碼)）。然後執行 `npm start`，PostgreSQL 也會在該位址的連接埠 5401 上回應。
:::

ClickHouse 把遙測資料保存在 Docker 磁碟區 `oneuptime_clickhouse` 中。若要連同 PostgreSQL 一起備份 ClickHouse：

- **小型執行個體**：傳入 `--with-clickhouse`（執行 `npm run backup -- --with-clickhouse`，或在 `config.env` 中設定 `BACKUP_CLICKHOUSE=true`），將每個 ClickHouse 資料表匯出到 `Backups/clickhouse-<date>T<time>Z-v<version>/`。
- **大量遙測資料（原生 `BACKUP DATABASE`）**：在 `config.env` 中將 `CLICKHOUSE_BACKUP_DESTINATION` 設為 ClickHouse 寫入備份的位置，然後執行 `npm run backup -- --clickhouse-native-backup`（或設定 `CLICKHOUSE_NATIVE_BACKUP=true`）。`File('clickhouse-{BACKUP}/')` 無需任何設定，會把備份存放在 `oneuptime_clickhouse` 磁碟區中；`S3('https://my-bucket.s3.amazonaws.com/oneuptime/clickhouse-{BACKUP}', 'ACCESS_KEY', 'SECRET_KEY')` 會把備份存放在伺服器之外。ClickHouse 以壓縮形式寫入備份，資料列不經過指令碼。

`--with-clickhouse` 只把每個存有資料列的資料表儲存一次，不儲存建立在其上的資料表和檢視，這些由 OneUptime 自行重新建立。資料列以未壓縮的形式寫入，資料夾空間不足時會拒絕執行。兩種方式都不會儲存安全事件的位址保管庫和使用者保管庫，它們只在 30 天內記錄某個位址或使用者是誰。

在原生備份的目標中，`{BACKUP}` 會替換為傾印的名稱，因此每個備份都有自己的位置：ClickHouse 不會覆寫任何備份，所以含有 `{DAY}` 的目標會在一個月後、當天的備份已經存在時失敗。`File(...)` 備份需要 ClickHouse 磁碟上有可用空間，空間不足時會拒絕執行；它會隨傾印一起刪除。S3 中的備份會一直保留，直到儲存貯體本身的生命週期規則將其刪除。金鑰絕不會出現在命令列上，也不會出現在備份的輸出中。

當一次執行中的 ClickHouse 部分失敗時，這次執行會以錯誤結束，伺服器初始設定會把備份顯示為失敗：它會說明 PostgreSQL 已備份，但 ClickHouse 備份失敗。

若要連同 PostgreSQL 一起還原 ClickHouse，請執行 `npm run restore -- --with-clickhouse`。它會先把匯出內容還原到一個新的 ClickHouse 資料庫中，然後才用它取代 OneUptime 的資料庫，原資料庫會以 `oneuptime_old_<time>` 的名稱保留，但不含其具體化檢視。如果某個步驟失敗，ClickHouse 的資料庫會保持原樣。確認還原後的資料無誤後，請使用還原結束時列印的命令刪除舊資料庫。

若要改為還原原生備份，請執行 `npm run restore -- --clickhouse-native-restore`：它會以相同方式還原。備份會把存放位置（不含金鑰）寫在傾印旁邊的 `Backups/clickhouse-<date>T<time>Z-v<version>/native-backup.txt` 中，因此 S3 中的備份會使用 `CLICKHOUSE_BACKUP_DESTINATION` 中的金鑰還原。當備份沒有匯出時，`--with-clickhouse` 也會還原它。若要從其他位置還原，請指定該位置：`npm run restore -- --clickhouse-native-restore="File('clickhouse-2026-12-01T0215Z-v18.3.0/')"`。

若要還原 PostgreSQL，請讓 PostgreSQL 保持執行，並在 `config.env` 中設定 `DATABASE_RESTORE_*`（將 `DATABASE_RESTORE_PASSWORD` 留空即沿用 `DATABASE_PASSWORD`）。然後執行 `npm run restore`（或 `bash restore.sh`）：它會還原 `Backups` 資料夾中最新的備份；在詢問之前，它會顯示該備份的建立時間、存在多久、大小和產生它的版本，並列出最新的五個備份。若要還原其他備份，請指定它的名稱：`npm run restore -- db-2026-12-01T0215Z-v18.3.0.backup`，或把 `DATABASE_RESTORE_FILENAME` 設為它的名稱。較舊版本以 `db-<day of the month>.backup` 命名的備份也以相同方式還原。在詢問之前，它還會檢查 `ENCRYPTION_SECRET` 是否就是加密該備份所用的金鑰，不是時就會停止：請把 `ENCRYPTION_SECRET` 設為產生該備份的安裝上的值，然後再執行一次。在輪替 `ENCRYPTION_SECRET` 期間產生的備份需要該次輪替的兩把金鑰，並依產生它的安裝上的設定來設：新金鑰作為 `ENCRYPTION_SECRET`，被它取代的金鑰作為 `ENCRYPTION_SECRET_PREVIOUS`。

還原會自行停止 OneUptime，並在結束時再次啟動它，所以請讓它保持執行。在做出任何變更之前，它會把資料庫目前的狀態儲存到 `Backups/before-restore-<date>T<time>Z-v<version>.backup`（`npm run restore -- --no-safety-backup` 會略過這一步）。它會把備份還原到一個新的資料庫，將其更新到已安裝的 OneUptime 版本，然後才用它取代 OneUptime 的資料庫，原資料庫則以 `oneuptimedb_old_<time>` 的名稱保留。如果某個步驟失敗，它會說明是哪一步，OneUptime 的資料庫則保持原樣。確認還原後的資料無誤後，請使用還原結束時輸出的指令刪除舊資料庫。

備份可以還原到產生它的 OneUptime 版本或更新的版本上。若要以較舊版本產生的備份回到該版本，請執行 `ONEUPTIME_ROLLBACK_RESTORE=<backup> npm run rollback`：它會簽出該版本，並在啟動它之前把備份放到資料庫的位置上，如 [在 Docker Compose 上復原](/docs/installation/upgrading#在-docker-compose-上復原) 所述。`npm run rollback` 最遠可回到 14.0.94：若是更舊的版本，請依該節所說簽出其標籤，並將 `APP_TAG` 設為該版本，然後還原該版本產生的備份。使用你自己的 PostgreSQL（`DATABASE_RESTORE_HOST`）時，其使用者需要有建立資料庫的權限（`ALTER USER <user> CREATEDB;`），而且必須擁有 OneUptime 的資料庫，或是超級使用者。

> [!CAUTION]
> `restore.sh` 會用備份取代整個資料庫：備份建立之後的所有變更都會從 OneUptime 中消失。它在開始之前會先詢問；請檢查它顯示的備份和資料庫名稱。

## 只執行你需要的部分

許多伺服器執行 OneUptime 只為了一項工作，例如監控網站並發布狀態頁面。主管理員可以在 Admin Dashboard 的 **設定 > 產品** 中，為伺服器上的所有專案一次關閉沒人使用的產品。

- **預設組合** 一鍵設定所有開關：**監測與狀態頁面** 保留監測器、事件、待命、狀態頁面和排定維護；**事件應變** 再加上警示、SLOs、工作流程和運行手冊；**全部** 保留所有產品。**逐一選擇產品** 可切換單一產品。使用者、團隊和專案設定一律開啟。
- 已關閉的產品會從每個專案的 **產品** 選單、首頁和搜尋中消失，**專案設定 > 產品** 會將其顯示為已關閉。指向其某個頁面的連結會說明該產品已在此伺服器上關閉，以及誰可以開啟它。
- API、工作流程以及 Slack、Microsoft Teams、Mattermost 和 Matrix 應用程式會拒絕建立、變更或刪除該產品的記錄，詢問 AI 也會將其排除在外。讀取仍然有效，因為保持開啟的產品會顯示其他產品的記錄：事件會列出它的監控。
- OneUptime AI 不會對該產品啟動任何工作：不會進行調查、起草事後分析、修復、程式碼修復或洞察。在運行手冊關閉期間，運行手冊仍會依其自身的排程、Webhook 和規則執行，其他任何東西都不會啟動它：無論是人、自動修復、OneUptime AI、安全劇本還是工作流程。
- 不會刪除任何內容，已在執行的內容會繼續執行：監控會繼續檢查，已發布的狀態頁面維持上線，遙測資料也會持續送達，除非你同時停止資料接收。重新開啟的產品會恢復原樣。

若要以程式碼方式設定產品，請在 `config.env` 中把 `SERVER_PRODUCTS`（Helm：`products.onThisServer`）設為 `everything`、`monitoring-and-status-pages`、`incident-response`，或依鍵名列出要保持開啟的產品，例如 `monitors,incidents,on-call,status-pages`。這是一個初始值：一旦管理員儲存了 **設定 > 產品**，就以其儲存的內容為準。

### 監測與狀態頁面設定組合

對於只監控網站和 API 並發布狀態頁面的伺服器，請在 `config.env` 中設定以下值，然後執行 `npm start`：

```bash
SERVER_PRODUCTS=monitoring-and-status-pages
DISABLE_TELEMETRY_INGESTION=true
GLOBAL_RUNNER_REPLICAS=0
MQTT_INGEST_ENABLED=false
```

| 設定 | 作用 |
| --- | --- |
| `SERVER_PRODUCTS=monitoring-and-status-pages` | 每個專案提供監測器、事件、待命、狀態頁面和排定維護。 |
| `DISABLE_TELEMETRY_INGESTION=true` | OneUptime 不保存傳送給它的任何日誌、指標、追蹤或效能剖析資料。探測器轉發的 SNMP Trap 也不會作為日誌保存，但仍會透過監測它們的監測器產生事件和警示。日誌、指標、追蹤、效能設定檔和例外顯示為已關閉。 |
| `GLOBAL_RUNNER_REPLICAS=0` | `global-runner` 服務不會啟動。只有運行手冊和 OneUptime AI 的程式碼修正會用到它。 |
| `MQTT_INGEST_ENABLED=false` | 關閉 IoT 裝置傳送資料所用的 MQTT 監聽器。 |

仍有六個服務在執行：`ingress`、`app`、`probe-1`、`browser-runner`、`postgres` 和 `clickhouse`。ClickHouse 會保留，因為監控會把結果和日誌保存在其中。在 Kubernetes 上，請在 Helm values 中設定 `products.onThisServer: monitoring-and-status-pages`、`telemetry.disableIngestion: true` 和 `globalRunner.enabled: false`。

**所需資源。** 在 18.3.0 版本上以 Docker Compose 測量，每個服務都限制在相同的 4 個 CPU 核心上，與 4 核心伺服器相同。記憶體為 `docker stats` 回報的值，取間隔 30 秒的五次讀數平均值：

| 服務 | 閒置時 | 100 個監測器 |
| --- | --- | --- |
| `ingress` | 397 MiB | 389 MiB |
| `app` | 623 MiB | 659 MiB |
| `probe-1` | 196 MiB | 173 MiB |
| `postgres` | 186 MiB | 198 MiB |
| `clickhouse` | 550 MiB | 574 MiB |
| `valkey` | 12 MiB | 13 MiB |
| 合計 | 1,964 MiB | 2,006 MiB |

閒置時是指 OneUptime 就緒 10 分鐘後、沒有任何監測器時。100 個監測器是指新增 100 個每分鐘檢查一次的 Website 監測器，以及一個顯示它們的公開狀態頁面 30 分鐘後。OneUptime 啟動期間，各服務會在一兩分鐘內用得更多：合計最多 3,639 MiB。閒置時，沒有任何服務使用超過十分之一個 CPU 核心。

這 30 分鐘後，PostgreSQL 的資料占用 189 MiB，ClickHouse 的資料占用 322 MiB，幾乎全是 ClickHouse 自己的日誌：監測器的檢查結果占用不到 2 MiB。

因此，這個設定組合可以在 4 個 CPU 核心、6 GB 記憶體的伺服器上執行，還為系統、Docker 和更新留有餘裕。`ingress` 中的 nginx 會為每個核心啟動一個 worker，因此在核心更多的伺服器上會用得更多：32 核心時約 655 MiB。

在預設設定下，一個探測器一次最多檢查 50 個監測器：5 個 worker（`GLOBAL_PROBE_1_MONITORING_WORKERS`），每個檢查 10 個監測器（`GLOBAL_PROBE_1_MONITOR_FETCH_LIMIT`）。它一有空位就請求更多，因此每分鐘不限於 50 個監測器：用 252 個每分鐘檢查一次的網站、API 和連接埠監測器測量時，它每分鐘都檢查了其中每一個。上面的測量保留了這些預設設定：探測器每分鐘都檢查了 100 個監測器中的每一個。落後的探測器會在管理員儀表板的 OneUptime 健康狀態中提示：在 `config.env` 中調高其中任一設定，讓它一次檢查更多。

## 記憶體上限

在 Docker 可用記憶體少於 16 GB 的伺服器上，`npm start` 會為 ClickHouse、Valkey 和 `probe-1` 設定各自的記憶體上限，並寫入 `config.env`。OneUptime 自己的服務已不再執行 Node.js，也沒有可設定的上限：`npm start` 改為替每個服務保留一份記憶體，數量與其 Node.js 堆積原有的相同。如此一來，在負載高峰時，單一服務會在自己的上限內運作，而不會耗盡整台伺服器的記憶體。連同 PostgreSQL 的共用緩衝區和保留的份額，這些上限合計約占記憶體的五分之四，`npm start` 會輸出它設定的值。

| 設定 | 限制的對象 | 占記憶體的比例 | 至少 |
| --- | --- | --- | --- |
| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE` | ClickHouse，單位位元組 | 1/3 | 1024 MB |
| `VALKEY_MAX_MEMORY` | Valkey | 1/16 | 256 MB |
| `GLOBAL_PROBE_1_MEMORY_LIMIT` | `probe-1` 和 `browser-runner` 各自：探測器本身，以及合成執行所用的瀏覽器 | — | 2048 MB |

`GLOBAL_PROBE_1_MEMORY_LIMIT` 在每台設定它的伺服器上都是 2048 MB：`browser-runner` 中足以容納一次最多 1.5 GiB 的合成執行，因此 `probe-1` 一次只進行一次合成執行，`browser-runner` 啟動時會在日誌中說明這一點。它不計入那五分之四，因為一次執行的瀏覽器通常佔用 600 到 900 MiB，且只在執行期間佔用記憶體。只要 `config.env` 設定了 `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY` 或 `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES`，`npm start` 就不給 `probe-1` 設定上限，並在每次啟動時提示：18.3.0 及更早版本的 `config.env` 將它們設為 `4` 和 `1610612736`，即同時進行四次執行、每次最多 1.5 GiB，2048 MB 容納不下。清空這兩項即可設定該上限。

`npm start` 會填入空白或缺少的設定，並保留你設定的值：你清空的設定會在下次啟動時重新計算大小。記憶體為 16 GB 以上時，它不設定任何上限，每個服務保留自己的預設值。使用低記憶體覆寫設定時，它也不設定任何上限，因為該覆寫設定會自行限制每個容器。在這些設定推出之前的安裝，其 `config.env` 中有 `VALKEY_MAX_MEMORY=2gb`，`npm start` 會保留它：當它說上限加起來佔用了太多記憶體時，請清空該設定。

`npm start` 也會把它計算上限時依據的記憶體以 `ONEUPTIME_MEMORY_SIZED_FOR` 寫入 `config.env`。當 Docker 的記憶體變動超過 5% 時（例如你調整了伺服器的大小），它會重新計算每個仍保有它所寫入之值的上限。記憶體在 16 GB 以上且未使用擴展覆寫設定時，它會清空這些上限，讓每個服務重新採用自己的預設值。它會輸出它變更的每個上限。你變更過的上限會保持你設定的值；當它少於 `npm start` 會給的值的一半時，`npm start` 會在每次啟動時提示。

ClickHouse 會拒絕會使其超出上限的查詢，已滿的 Valkey 會拒絕寫入，遙測的傳送端會重試這些寫入。19.0.0 之前的 `config.env` 可能仍保留著 `npm start` 寫入的 Node.js 堆積，例如 `APP_NODE_MAX_HEAP_MB`：由於已沒有任何元件讀取它們，`npm start` 會清空仍是其寫入值的每一項，而你自己設定的值，伺服器會指名提示。

使用擴展覆寫設定時，`npm start` 會在每台伺服器上（包括 16 GB 以上的伺服器）計算這些上限，並為覆寫設定中 `worker`、`critical-worker` 和 `telemetry-writer` 服務的每個副本保留一份記憶體。它的 Valkey 使用 `SCALE_VALKEY_MAX_MEMORY`（空白時為 4 GB），而不是 `VALKEY_MAX_MEMORY`，PostgreSQL 則使用 1 GB 的共用緩衝區。只有當 `COMPOSE_PROFILES` 指定了設定檔（任何一個）時，覆寫設定才會啟動這個 Valkey：只使用覆寫設定時，`npm start` 不計入 Valkey，並把這 4 GB 留給 ClickHouse。因此各服務的份額較小，而 ClickHouse 取用記憶體 85% 中剩下的部分。任何服務保留的記憶體都不會超過 8096 MB。

| 設定 | 限制的對象 | 占記憶體的比例 | 至少 |
| --- | --- | --- | --- |
| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE` | ClickHouse，單位位元組 | 85% 中剩下的部分 | 1024 MB |
| `GLOBAL_PROBE_1_MEMORY_LIMIT` | `probe-1` 和 `browser-runner` 各自：探測器本身，以及合成執行所用的瀏覽器 | 1/8 | 2048 MB |

在 16 GB 的伺服器上，每一層都以兩個副本執行時，這些上限合計為記憶體的 85%。`probe-1` 在 16 GB 的伺服器上一次進行一次合成執行，在 32 GB 上同時進行兩次，在 64 GB 上同時進行四次。當 `WORKER_REPLICAS`、`CRITICAL_WORKER_REPLICAS` 或 `TELEMETRY_WRITER_REPLICAS` 執行更多副本，使上限超過記憶體的十分之九時，`npm start` 會指出要調低的設定。在 16 GB 以上的伺服器上移除覆寫設定後，`npm start` 會清空它寫入的上限。

## 低記憶體與擴展設定檔

除了 `docker-compose.yml` 之外，也隨附兩個 Compose 覆寫檔案，無需修改基礎檔案即可為資源有限的主機或多核心伺服器調整 OneUptime 規模。

### 低記憶體覆寫設定（4–8 GB 伺服器）

疊加 `docker-compose.low-ram.yml` 可限制容器記憶體、調整 PostgreSQL（`shared_buffers=128MB`、`effective_cache_size=384MB`、`max_connections=100`）、限制 Valkey（`VALKEY_MAX_MEMORY=256mb`）與 ClickHouse 標記快取（`64 MiB` / `32 MiB`）、停用遙測擷取並略過 `global-runner`：

```ini title="config.env"
ONEUPTIME_COMPOSE_OVERLAY=low-ram
SERVER_PRODUCTS=monitoring-and-status-pages
```

```bash
npm start
```

此覆寫設定將 `ingress` 限制在 512 MiB，並將其中的 nginx 限制為兩個 worker，而非每個核心一個，因此在核心更多的伺服器上也不需要更多記憶體。如需其他數量，請在 `config.env` 中設定 `NGINX_WORKER_PROCESSES`，然後再次執行上面的指令：每個 worker 約佔 7 MiB，在 18.3.0 版本上使用四個 worker 時，`ingress` 用了 359 MiB。

只要 `config.env` 指定了這個覆寫設定，`npm start`、`npm run update` 和其他 npm 指令碼就會加上它；如果你保留了 `docker-compose.override.yml`，會把它加在覆寫設定之後。`SERVER_PRODUCTS=monitoring-and-status-pages` 為每個專案提供這個覆寫設定所針對的產品：監測、狀態頁面、事件和待命。使用這個覆寫設定時，無論 `SERVER_PRODUCTS` 怎麼設定，遙測資料接收都保持關閉。

當 Docker 的記憶體少於 8 GB 時，安裝程式會詢問是否執行這個設定檔，在終端機中執行的 `npm start` 也會詢問：答案會寫入 `config.env`，而 `ONEUPTIME_COMPOSE_OVERLAY=none` 會記住「否」，因此兩者都不會再問。若要執行完整的堆疊，請設定 `ONEUPTIME_COMPOSE_OVERLAY=none`，並把 `SERVER_PRODUCTS` 設為你要的產品，然後執行 `npm start`。像本指南以前所說的那樣在 `COMPOSE_FILE` 中指定覆寫設定的 `config.env`，仍然可以運作。

### 擴展覆寫設定與選用設定檔（16+ GB 伺服器）

疊加 `docker-compose.scale.yml` 可提高 PostgreSQL、ClickHouse 與 Valkey 的記憶體上限，並可依需求透過 Docker Compose 設定檔隔離獨立的 `worker`、`critical-worker`、`telemetry-writer` 與 `pgbouncer` 層：

```ini title="config.env"
COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml
COMPOSE_PROFILES=worker,critical-worker,telemetry-writer,pgbouncer
DISABLE_QUEUE_WORKERS=true
WORKER_QUEUES=-critical
TELEMETRY_WRITER_URL=http://telemetry-writer:3002
DATABASE_HOST=pgbouncer
DATABASE_PORT=6432
```

把這些內容放進 `config.env`，只保留你使用的設定檔及其在下表中的設定，然後執行 `npm start`。`npm start` 和 `npm run update` 會搭配 `config.env` 執行 Compose，因此兩者都會保留覆寫設定及其設定檔。`COMPOSE_PROFILES` 列出你使用的每個設定檔：搭配隨附的 ClamAV 時為 `COMPOSE_PROFILES=clamav,worker`。它們也會保留 `docker-compose.override.yml`：只有在未設定 `COMPOSE_FILE` 時，Compose 才會自行讀取它，因此它們會把它加在 `COMPOSE_FILE` 指定的檔案之後。

| 設定檔 | 新增內容 | 對應的 `config.env` 設定 |
| --- | --- | --- |
| `worker` | 代替 `app` 執行背景工作的工作程式（`WORKER_REPLICAS`，預設 `2`）。 | 設定 `DISABLE_QUEUE_WORKERS=true`，讓 `app` 僅處理 API、介面與擷取。 |
| `critical-worker` | 專門處理待命呼叫與升級、探測器結果、遙測監測器評估以及新事件後續工作的背景工作程式，因此大量湧入的遙測資料不會拖慢它們（`CRITICAL_WORKER_REPLICAS`，預設 `2`）。 | 設定 `WORKER_QUEUES=-critical`，讓 `app` 和 `worker` 把這些佇列留給它們。 |
| `telemetry-writer` | 固定規模的 ClickHouse 匯聚寫入層（`TELEMETRY_WRITER_REPLICAS`，預設 `2`）。 | 設定 `TELEMETRY_WRITER_URL=http://telemetry-writer:3002`。 |
| `pgbouncer` | 監聽內部連接埠 `6432` 的 PgBouncer 交易連線集區。 | 設定 `DATABASE_HOST=pgbouncer` 與 `DATABASE_PORT=6432`。 |

當 `config.env` 把工作交給一個不會執行的層時，`npm start` 會在啟動任何東西之前停止，並說明要加上什麼：設定了 `DISABLE_QUEUE_WORKERS=true` 卻沒有 `worker` 服務，佇列就沒有人處理，因此不會傳送任何通知，也不會執行任何排程工作；設定了 `WORKER_QUEUES=-critical` 卻沒有 `critical-worker` 服務，呼叫就沒有人處理。當某一層在另一台伺服器上執行時（例如從這台伺服器的 PostgreSQL 領取工作的背景工作程式），請在 `config.env` 中指定它，例如 `ONEUPTIME_TIERS_ON_OTHER_HOSTS=worker`。

`worker` 容器只啟動佇列背景工作程式（`APP_ROLE=worker`），`telemetry-writer` 容器只啟動遙測端點（`APP_ROLE=telemetry-writer`）：兩者都不提供 API、介面或文件，也不監聽透過 gRPC 的 OTLP 或 MQTT。如需讓其中之一同時啟動 API、介面與文件，請在 `config.env` 中設定 `WORKER_APP_ROLE=all` 或 `TELEMETRY_WRITER_APP_ROLE=all`。`critical-worker` 容器只啟動關鍵佇列的背景工作程式（`APP_ROLE=critical-worker`、`WORKER_QUEUES=critical`），不論 `config.env` 中的 `WORKER_QUEUES` 為其他容器指定了什麼。

使用這個覆寫設定時，`npm start` 會依伺服器計算記憶體上限，並為每個 `worker`、`critical-worker` 和 `telemetry-writer` 保留一份記憶體，如上方記憶體上限一節所述。

你也可以直接在 `config.env` 中透過 `POSTGRES_SHARED_BUFFERS`、`POSTGRES_EFFECTIVE_CACHE_SIZE`、`POSTGRES_MAX_CONNECTIONS`、`POSTGRES_WORK_MEM`、`POSTGRES_MAINTENANCE_WORK_MEM`、`POSTGRES_AUTOVACUUM_WORK_MEM`、`POSTGRES_AUTOVACUUM_MAX_WORKERS`、`CLICKHOUSE_MAX_CONCURRENT_QUERIES`、`CLICKHOUSE_MAX_SERVER_MEMORY_USAGE_RATIO`、`CLICKHOUSE_MARK_CACHE_SIZE`、`CLICKHOUSE_INDEX_MARK_CACHE_SIZE` 微調資料存放區的上限，以及 Valkey 的記憶體：在這個覆寫設定下是 `SCALE_VALKEY_MAX_MEMORY`（空白時為 `4gb`），而不是 `VALKEY_MAX_MEMORY`。

使用 `pgbouncer` 設定檔時，PostgreSQL 只會看到 PgBouncer 連線集區開啟的連線：最多 `PGBOUNCER_DEFAULT_POOL_SIZE` 條（預設 200），上限為 `PGBOUNCER_MAX_DB_CONNECTIONS`。這些連線全部在使用中時，陳述式會在 PgBouncer 中等待，並在 `PGBOUNCER_QUERY_WAIT_TIMEOUT`（30 秒）後被拒絕。**健康狀態 > 容量** 會讀取 PgBouncer 的連線集區：一旦有陳述式在其中等待了一秒，或在相隔一秒的兩次讀取時都有陳述式在等待，**PostgreSQL 連線** 就會顯示接近上限，主要管理員也會收到電子郵件。已滿但沒有任何等待的連線集區是健康的。請在 `config.env` 中調高 `PGBOUNCER_DEFAULT_POOL_SIZE`，但不要超過 `PGBOUNCER_MAX_DB_CONNECTIONS`（預設 450）和 `POSTGRES_MAX_CONNECTIONS`（預設 500），需要更多時也一併調高它們，然後執行 `npm start`。或者給 PostgreSQL 更多 CPU，讓每個陳述式占用連線的時間更短。除了連線集區的連線，每台執行背景工作的伺服器在 PostgreSQL 上還有一條連線，用來得知新工作。

若要讓覆寫設定及其設定檔在 `npm start` 和 `npm run update` 之後持續生效，請在 `config.env` 中設定它們：`COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml`，以及列出你執行之設定檔的 `COMPOSE_PROFILES`，例如 `worker,pgbouncer`。`config.example.env` 列出覆寫設定讀取的每項設定。

若要知道伺服器是否需要擴展覆寫設定，請開啟 **Admin Dashboard → OneUptime 健康狀態 → 容量**。**容量規劃** 會說明伺服器上是否有資源不足：某個限制即將達到，或遙測資料遭到拒絕。一旦有，它會輸出執行 `medium` 設定檔各級別所需的 `config.env` 行（已與 `config.env` 已指定的檔案和設定檔合併），以及接著要執行的 `npm start`。

## 將 OneUptime 的資料放在專屬磁碟上

PostgreSQL、ClickHouse、Valkey 和 ClamAV 把資料保存在 Docker 磁碟區中，位於 Docker 的資料根目錄之下：除非你移動過它，否則就是 `/var/lib/docker`。在大多數雲端伺服器上，它位於較小的系統磁碟上，即使另外掛載了較大的資料磁碟也一樣，因此 OneUptime 會占滿系統磁碟，而較大的磁碟卻是空的。當 Docker 的資料根目錄位於小於 100 GB 的磁碟上，而另有一顆較大的磁碟已掛載時，`npm start` 會發出警告；當它所在磁碟的可用空間少於五分之一時，`npm start` 和 `npm run doctor` 也會發出警告。若要查看 Docker 把資料存放在哪裡，以及該磁碟還有多少空間：

```bash
df -h "$(docker info --format '{{.DockerRootDir}}')"
```

下面的步驟會把 Docker 的資料根目錄連同 OneUptime 的資料，一起移到掛載在 `/data` 的磁碟：請把它換成你的磁碟的掛載點。從第一步開始，OneUptime 就會停止服務，直到它再次啟動為止；資料越多，複製所需的時間越長。如果 Docker 使用 containerd 映像檔存放區，映像檔會留在系統磁碟上的 `/var/lib/containerd` 中：OneUptime 的資料仍會照樣移動。在新伺服器上沒有任何東西需要複製：請在第一次執行 `npm start` 之前，依照第三步的說明設定 `data-root`，然後執行 `sudo systemctl restart docker`。

:::steps
### 停止 OneUptime 和 Docker

在 `oneuptime` 資料夾中：

```bash
npm stop
sudo systemctl stop docker docker.socket
```

### 把 Docker 的資料複製到磁碟

```bash
sudo mkdir -p /data/docker
sudo rsync -aHAX --numeric-ids /var/lib/docker/ /data/docker/
sudo mv /var/lib/docker /var/lib/docker.old
```

`rsync` 會保留每個檔案的擁有者和權限：如果伺服器沒有它，請先安裝。舊的資料根目錄會改名保留，直到 OneUptime 從新的資料根目錄執行為止。

### 讓 Docker 指向它

在 `/etc/docker/daemon.json` 中設定 `data-root`。如果這個檔案不存在，請以下列內容建立它：

```json title="/etc/docker/daemon.json"
{
  "data-root": "/data/docker"
}
```

如果檔案已存在，請把 `data-root` 這一行加在它的大括號內，並在它和前一行之間加上逗號。

### 啟動 Docker 和 OneUptime

```bash
sudo systemctl start docker
docker info --format '{{.DockerRootDir}}'
npm start
```

第二個指令會輸出 `/data/docker`。如果 Docker 或 OneUptime 無法啟動，請把一切恢復原狀：執行 `sudo systemctl stop docker docker.socket`，從 `/etc/docker/daemon.json` 中移除 `data-root` 這一行，執行 `sudo mv /var/lib/docker.old /var/lib/docker` 和 `sudo systemctl start docker`，然後執行 `npm start`。

### 刪除舊的副本

當 OneUptime 像以前一樣顯示你的監測器、事件和遙測資料之後：

```bash
sudo rm -rf /var/lib/docker.old
```
:::

### 擴大磁碟

當 Docker 存放資料的磁碟快滿時，雲端伺服器可以在 OneUptime 執行期間就地擴大它。請在供應商的主控台中放大磁碟，然後在伺服器上擴大它的分割區和檔案系統。若要查看它們是哪些：

```bash
df -hT "$(docker info --format '{{.DockerRootDir}}')"
lsblk
```

對於 `/dev/nvme0n1` 第 1 個分割區上的 ext4 檔案系統：

```bash
sudo growpart /dev/nvme0n1 1
sudo resize2fs /dev/nvme0n1p1
```

對於 XFS，請改用 `sudo xfs_growfs` 加上它的掛載點來擴大檔案系統，例如 `sudo xfs_growfs /`。沒有分割區的磁碟只需要擴大它的檔案系統。使用 LVM 時，請先擴大分割區，再擴大實體磁碟區，以及邏輯磁碟區和它的檔案系統，例如 `sudo pvresize /dev/sda2` 和 `sudo lvextend -r -l +100%FREE /dev/mapper/rl-root`。`growpart` 隨附於 `cloud-guest-utils` 套件（在以 RHEL 為基礎的系統上是 `cloud-utils-growpart`）。

## 執行日常操作

OneUptime 安裝資料夾中的 `./oneuptime` 會執行 Docker Compose 安裝的日常操作。每項操作只作用於此安裝的 Compose 專案：沒有任何指令會停止或移除伺服器上其他任何東西的容器、映像檔或磁碟區。

```bash
./oneuptime start              # start OneUptime with config.env
./oneuptime stop               # stop it, and keep its data
./oneuptime restart worker     # restart one service
./oneuptime status             # its containers, then what needs attention
./oneuptime logs app           # the last 100 lines of the app's log
./oneuptime logs app -f        # and follow it
./oneuptime doctor             # check the installation
./oneuptime update             # update to the latest release
./oneuptime backup             # back up its data
./oneuptime help               # every command
```

`logs`、`ps`、`stop` 和 `restart` 只需要 Docker，因此在沒有 Node.js 或 npm 的伺服器上也能運作。其他指令執行的指令碼與 `npm start`、`npm run update` 等相同，使用 Node.js 而不需要 npm，但 `upgrade` 除外，它和 `npm run upgrade` 一樣需要 npm。npm 指令碼仍可使用。請在 `--` 之後把服務傳給 `npm run logs`，例如 `npm run logs -- app`：npm 會警告 `--services=app` 將停止運作。當 `./oneuptime doctor` 執行 doctor 時，它的修正方法會指出 `./oneuptime` 指令。

### 變更位址、HTTPS 或產品

安裝程式會詢問大家開啟 OneUptime 的位址、他們如何透過 HTTPS 連線，以及要執行哪些產品，但只在新伺服器上詢問。`./oneuptime configure` 會在你已有的安裝上詢問相同的問題。每個問題都會顯示 `config.env` 中的目前值，按 Enter 即可保留。它只會變更你修改過的設定，然後以這些設定啟動 OneUptime。Docker Compose 只會重新建立設定有變更的容器。

```bash
./oneuptime configure
```

若要不經詢問直接提供答案（例如在指令碼中）：

```bash
./oneuptime configure --host oneuptime.example.com --https letsencrypt --email ops@example.com --products everything
```

`--https` 接受 `http`、`letsencrypt` 或 `proxy`（你自己的反向代理）。`--products` 接受 `everything`、`monitoring-and-status-pages` 或 `incident-response`。加上 `--no-restart` 可在不啟動 OneUptime 的情況下變更 `config.env`。

若要讀取或變更一項設定，然後以它啟動 OneUptime：

```bash
./oneuptime config get HOST
./oneuptime config set SERVER_PRODUCTS monitoring-and-status-pages
./oneuptime start
```

`config set` 會說明哪些服務讀取該設定，`./oneuptime start` 會以它重新建立這些服務。它會拒絕 OneUptime 沒有任何部分讀取的名稱，並指出你可能想用的設定。

### 在伺服器開機時啟動 OneUptime

```bash
./oneuptime enable-boot
```

這會讓 systemd 在伺服器開機時啟動 Docker。接著 Docker 會再次啟動 OneUptime 的容器。

## 更新 OneUptime

先備份，然後執行：

```bash
git checkout release
npm run update
```

`npm run update` 會把 `config.example.env` 中的新設定加入你的 `config.env`（你自己的值保持不變），下載新映像檔並啟動新版本。與 `npm start` 一樣，它最後輸出 **OneUptime is up!**

新設定會加在 `config.env` 的結尾、一行標明版本的文字之下，每項設定都附有 `config.example.env` 中說明它的註解，而 `npm run update` 會輸出它們的名稱。不再有任何版本讀取的設定會留在原處：`npm run update` 會列出它的名稱，讓你可以刪除那一行。

新版本啟動時，正在執行的版本會繼續提供服務。首先，新版本的資料庫遷移會在單獨的容器中執行。大多數只需幾秒。在大型資料表上建立索引，或等待鎖定的遷移，可能需要好幾分鐘。請讓它執行完畢：停止它會讓遷移回復，下次執行 `npm start` 時會再執行一次。接著，新的應用程式會在舊的旁邊啟動，就緒後接手服務。其間 Docker 替換 `ingress` 時，OneUptime 約有兩秒鐘不回應。如果新的應用程式未能就緒，舊的會繼續提供服務，`npm run update` 會停止並說明原因，並附上新應用程式日誌的最後幾行。

Docker 會給舊的應用程式一分鐘時間停止。應用程式用這段時間完成正在執行的背景工作，並儲存它持有的資料。到這一分鐘快結束時仍在執行的工作會被停止，佇列會在幾分鐘後重新開始它。

第二個應用程式需要 512 MB 可用記憶體，持續約一分鐘。如果可用記憶體不足，`npm start` 會說明這一點，舊的應用程式會先停止，在新的就緒之前 OneUptime 不會回應。此時遷移會在新的應用程式啟動時執行，Docker 會給它 20 分鐘。如果遷移超過這個時間，`npm run update` 會以 `dependency failed to start` 停止，`npm run doctor` 會指出仍在執行的遷移。完成之後，請執行 `npm start` 啟動其餘的服務。

下載之前，`npm run update` 會檢查 Docker 存放映像檔的磁碟是否有足夠空間容納新映像檔：大約是現在執行的 OneUptime 映像檔所佔的空間，再加上供資料庫使用的 2 GB。空間不足時，它會在做出任何變更之前停止，並說明需要釋放多少空間；`ONEUPTIME_SKIP_DISK_CHECK=true npm run update` 則無論如何都會更新。新版本執行起來之後，它會刪除沒有任何容器使用的舊版本映像檔，免得它們隨著一次次更新占滿磁碟。它只刪除已沒有標籤的 OneUptime 映像檔和此安裝執行過的映像檔，絕不刪除容器正在使用的映像檔，也絕不刪除磁碟區。帶標籤的映像檔只要伺服器上的另一個安裝（例如已停止的預備環境副本）可能還需要它，就會保留：它會被列出，並附上在不再需要它時將其刪除的 `docker image rm`。要保留它們，請執行 `npm run update -- --keep-old-images`，或在 `config.env` 中設定 `ONEUPTIME_KEEP_OLD_IMAGES=true`。`npm run cleanup` 在你每次執行時都會刪除它們。

與 `npm start` 一樣，`npm run update` 在做出任何變更之前，也會檢查拉取映像檔所需的條件：當這台伺服器透過代理伺服器連外，而 Docker 常駐程式沒有設定代理伺服器時，它會發出警告；當 `IMAGE_REGISTRY` 是 Docker Compose 拒絕的值時，它會停止。`ONEUPTIME_SKIP_PREFLIGHT=true npm run update` 會跳過這些檢查。拉取失敗時，Docker 會說明原因，`npm run update` 會說明目前的狀況：原本執行的版本仍在執行，而此資料夾中的檔案和 `config.env` 已經是新版本的了。等 Docker 能夠拉取後，再次執行 `npm run update`。

在做出任何變更之前，`npm run update` 會詢問是否要執行 `npm run backup`。當 Enterprise Edition 的備份已設定且排程備份已開啟時，如果新版本有要執行的資料庫遷移，它會改由執行中的應用程式備份 PostgreSQL，並等待該備份完成：備份失敗時，更新會以其錯誤停止，且不做任何變更。當 `npm run backup` 已排程在每晚執行，而終端機前沒有人回答時（例如在 cron 工作中），它會先執行 `npm run backup`，除非新版本沒有要執行的遷移。`ONEUPTIME_SKIP_BACKUP=true npm run update` 完全不進行備份，而 `SKIP_PRE_UPGRADE_BACKUP=true npm run update` 則不進行 Enterprise Edition 的任何備份。

`npm run upgrade` 會做這一切，還會做更多：當 `npm run doctor` 發現需要修正的問題時，它會在做出任何變更之前停止；之後它會說明新增了什麼、移除了什麼。請參閱 [用一個指令升級](/docs/installation/upgrading#用一個指令升級)。

升級到新的主要版本（例如從 13 到 14）可能需要更多步驟：開始前請閱讀 [升級 OneUptime](/docs/installation/upgrading)。

`config.env` 中的 `APP_TAG=release` 一律下載 Community Edition 的最新版本。若要固定在某個版本，請把 `APP_TAG` 設為該版本號碼，例如 `14.0.22`。Enterprise Edition 的標籤則是 `enterprise-release` 和 `enterprise-14.0.22`。

若要改為追蹤穩定通道，請設定 `APP_TAG=stable`（Enterprise Edition 為 `enterprise-stable`）並執行 `npm run update`：這個資料夾之後就會追蹤 `stable` 分支，其中是已發布一週且沒有修正版本的最新版本。[發行通道](/docs/installation/upgrading#發行通道) 有更多說明。

若要移到某個版本並停留在該版本，請執行 `ONEUPTIME_UPDATE_TO=18.3.0 npm run update`：它會簽出該版本的檔案，並把 `APP_TAG` 設為該版本，讓該版本的映像檔搭配它自己的檔案執行。當更新會跳過某個主要版本時，`npm run update` 會在做出任何變更之前停止，並依序為每個主要版本輸出這個指令。

在沒有網際網路連線的伺服器上，`npm run update` 會從離線套件取得版本，該套件由 `air-gap.sh` 在能連到 GitHub 和 Docker Hub 的機器上儲存：`ONEUPTIME_UPDATE_BUNDLE=/path/to/oneuptime-air-gap-14.0.103 npm run update` 會檢查它、載入其映像檔並把檔案移到該版本，不需要 `docker compose pull`。當 `npm run update` 無法連到 GitHub 且沒有離線套件時，它會說明這一點，且不做任何變更。`config.env` 中的 `IMAGE_REGISTRY` 會改從你自己的映像檔登錄（而不是 Docker Hub）拉取每個映像檔。請參閱 [沒有網際網路連線的 Docker Compose](/docs/installation/air-gapped#docker-compose)。

仍是某個預設值、而後來的版本刻意變更了該預設值的設定，並不是你自己設定的值：`npm run update` 會設定新的預設值；如果新的預設值會改變 OneUptime 的行為，則會說明變更了什麼，如 [預設值已變更的設定](/docs/installation/upgrading#預設值已變更的設定) 所列。`config.env` 中的 `ONEUPTIME_KEEP_OLD_DEFAULTS` 會保留它指定的設定。

在備份任何東西或下載映像檔之前，`npm run update` 會列出目前執行的版本與要移到的版本之間的不相容變更，並附上各版本說明為它們所下的標題；在終端機中執行時，還會詢問是否繼續，如 [版本之間的不相容變更](/docs/installation/upgrading#版本之間的不相容變更) 所述。

### 將 PostgreSQL 移到較新的主要版本

新安裝會執行 PostgreSQL 17：`npm start` 會在 PostgreSQL 第一次啟動前，在 `config.env` 中設定 `POSTGRES_VERSION=17`。`config.env` 中沒有 `POSTGRES_VERSION` 的安裝（在此之前建立的每個安裝都是如此）會執行 PostgreSQL 15，它將於 2027 年 11 月 11 日終止支援：OneUptime 健康狀態會從該日之前六個月起發出警告。PostgreSQL 無法以另一個主要版本產生的資料啟動，因此只換新映像檔是不夠的：資料要透過傾印與還原來移動，而 `npm run upgrade-postgres` 會完成這件事。請先備份，然後在 `oneuptime` 資料夾中執行它：

```bash
npm run backup
npm run upgrade-postgres
```

它會停止 OneUptime，用 PostgreSQL 15 把資料庫傾印到備份資料夾，在新的磁碟區 `oneuptime_postgres-17` 上啟動 PostgreSQL 17，把傾印還原到其中，並計算兩邊每個資料表的資料列數。兩邊相符時，它會在 `config.env` 中設定 `POSTGRES_VERSION=17` 和 `POSTGRES_VOLUME=postgres-17`，並在 PostgreSQL 17 上啟動 OneUptime。某個步驟失敗時，它會移除新的磁碟區，並在 PostgreSQL 15 和 `oneuptime_postgres` 磁碟區上重新啟動 OneUptime，你的資料仍和原來一樣保存在其中。

- 執行期間 OneUptime 會停止服務，時間與傾印和還原所需的時間一樣長。
- 磁碟需要有空間容納傾印和資料庫的第二份副本。
- 在無法連到 Docker Hub 的伺服器上，請先用 `docker load` 載入 `postgres:17` 映像檔。
- 使用你自己的 PostgreSQL（`DATABASE_HOST`）時，它不會變更任何東西：請依照供應商的說明升級你的 PostgreSQL。
- 獨立快速開始沒有 `npm run upgrade-postgres`：`compose.quickstart.yml` 執行 PostgreSQL 15。

`oneuptime_postgres` 磁碟區和傾印會保留。OneUptime 在 PostgreSQL 17 上正常運作之後，請用 `docker volume rm oneuptime_postgres` 移除該磁碟區。移動之後，若用 `npm run rollback` 或 `ONEUPTIME_UPDATE_TO` 回到 `POSTGRES_VERSION` 出現之前的版本，會在不做任何變更的情況下停止：那個版本會在舊磁碟區上啟動 PostgreSQL 15，而沒有之後寫入的資料。

## 移除 OneUptime

停止 OneUptime 並移除它的容器與網路：

```bash
npm run down
```

你的資料會保留在 `oneuptime_postgres` 和 `oneuptime_clickhouse` 磁碟區中，`oneuptime` 資料夾也會保留 `config.env` 和你的備份。若也要刪除資料：

```bash
sh Scripts/Install/WithConfig.sh docker compose down --volumes --remove-orphans
```

然後刪除 `oneuptime` 資料夾。

> [!CAUTION]
> `--volumes` 會永久刪除所有監控、事件、使用者與全部遙測資料。如果你可能還需要其中任何內容，請先備份。

執行 `npm run upgrade-postgres` 之後，PostgreSQL 的資料位於 `oneuptime_postgres-17` 磁碟區中，而 `oneuptime_postgres` 會保留移動之前的資料，直到你移除它為止。

## 執行獨立快速開始

這些步驟適用於[獨立快速開始](#獨立快速開始無需複製無需-nodejs)。請在存放 `compose.quickstart.yml` 的資料夾中執行它們。要停止它，執行 `docker compose -f compose.quickstart.yml down`：它的資料會留在它的磁碟區中，除非你加上 `--volumes`，那會永久刪除資料。

### 更新快速開始

先備份。然後把兩個檔案重新下載到同一個資料夾（你的 `.env` 仍在那裡），拉取新映像檔並啟動它們：

```bash
curl -fsSLO https://oneuptime.com/compose.quickstart.yml -O https://oneuptime.com/compose.quickstart.seccomp.json
docker compose -f compose.quickstart.yml pull
docker compose -f compose.quickstart.yml up -d
```

每次都要重新下載檔案：其中包含每個版本的設定及其預設值，新映像檔需要它們。在升級到新的主要版本之前，請閱讀[升級 OneUptime](/docs/installation/upgrading)。

對於你的 `.env` 中沒有寫出的每個設定，新檔案也會帶來已變更的預設值，而不會像 `npm run update` 那樣先發出警告：[預設值已變更的設定](/docs/installation/upgrading#預設值已變更的設定)列出了它們。如果你的 `.env` 讓快速開始透過 TLS 連線到你自己的 PostgreSQL，那麼從 18.4.0 之後的版本起，OneUptime 會檢查資料庫的憑證（`DATABASE_SSL_REJECT_UNAUTHORIZED` 為 `true`），憑證未通過檢查時就不會連線。更新之前，請把簽發該憑證的 CA 寫入 `.env` 中的 `DATABASE_SSL_CA`（由公開 CA 簽發的除外），或在那裡設定 `DATABASE_SSL_REJECT_UNAUTHORIZED=false`，像以前一樣不檢查憑證就連線。

新版本的資料庫遷移會在應用程式啟動時執行：`up -d` 最多會等待它們 20 分鐘，並在應用程式就緒後啟動 `ingress`、`probe-1` 和 `global-runner`。如果它以 `dependency failed to start` 停止，而 `docker compose -f compose.quickstart.yml logs app` 仍顯示 `Still applying`，請讓遷移執行完畢，然後再次執行 `docker compose -f compose.quickstart.yml up -d`。

在 18.7 及更早的版本中，快速開始會執行一個 Valkey，裡面保存著佇列中的工作和還沒有人答覆的工作流程核准。新版本不需要它。從這些版本更新時，新版本會自行接管舊 Valkey 中還留著的內容，`up -d` 會為此讓那個容器繼續執行。一小時後，移除該容器：

```bash
docker compose -f compose.quickstart.yml rm --stop --force valkey
```

如果仍想讓快速開始執行 Valkey，請在 `.env` 中設定 `COMPOSE_PROFILES=ha` 和 `VALKEY_HOST=valkey`；如果也執行 ClamAV，則設定 `COMPOSE_PROFILES=clamav,ha`。它不在磁碟上保存任何內容，因此重新啟動後速率限制的計數器會重新開始計數。要把它們保留在它的 `valkey` 磁碟區中，請在那裡再設定 `VALKEY_APPEND_ONLY=yes`。隨附的 ClamAV 只有在 `.env` 中有 `COMPOSE_PROFILES=clamav` 時才會啟動，再加上 `CLAMAV_HOST=clamav` 後，OneUptime 會用它掃描上傳的檔案。

新檔案也會像完整安裝一樣，把它旁邊的 `certs` 資料夾掛載到 ingress 中，並把 `TRUSTED_CA_CERTIFICATES_FILE` 指向的檔案掛載到應用程式、ingress、探測器、全域 Runner 和 doctor 中：你自己的憑證和你自己的憑證授權單位都可以透過 `.env` 使用。`certs` 資料夾不存在時，Docker 會建立一個空資料夾。如果你的 `.env` 已經設定了 `TRUSTED_CA_CERTIFICATES_FILE`（以前它不會傳到任何容器），請在更新前把該檔案放到位：在它不存在期間，`up -d` 會在取代任何容器之前以 Docker 的 `bind source path does not exist` 停止。

### 備份快速開始

PostgreSQL 保存你設定的一切。快速開始把讀取它所需的金鑰保存在 `server-secrets` 和 `agent-secrets` 磁碟區中：`ENCRYPTION_SECRET`（用於加密 OneUptime 儲存的密碼，例如你的 SMTP 伺服器密碼）、資料庫密碼和探測器的金鑰。請把資料庫和金鑰連同你的 `.env` 一起備份：

```bash
docker compose -f compose.quickstart.yml exec -T postgres sh -c 'pg_dump -Fc -U "$POSTGRES_USER" "$POSTGRES_DB"' > oneuptime.dump
docker compose -f compose.quickstart.yml run --rm -T init-secrets tar -C /run -cf - oneuptime-secrets oneuptime-agent-secrets > oneuptime-secrets.tar
```

任何拿到 `oneuptime-secrets.tar` 的人都能讀取傾印中的內容：請把兩者都保存在伺服器之外、只有你能讀取的地方。ClickHouse 中的遙測資料不在其中。每天備份一次（例如用 cron），然後在 Admin Dashboard 的伺服器初始設定中確認 **此伺服器已有備份**。

### 還原快速開始

還原到一個從未啟動過的快速開始中：放在另一台伺服器上的資料夾裡，或本伺服器上另一個名稱的資料夾裡，因為 Docker Compose 會依資料夾名稱命名磁碟區。像[獨立快速開始](#獨立快速開始無需複製無需-nodejs)中那樣把兩個檔案放進去，再放入你的 `.env`、`oneuptime.dump` 和 `oneuptime-secrets.tar`，然後執行：

```bash
docker compose -f compose.quickstart.yml run --rm -T init-secrets tar -C /run -xf - < oneuptime-secrets.tar
docker compose -f compose.quickstart.yml up -d postgres
docker compose -f compose.quickstart.yml exec -T postgres sh -c 'until pg_isready -q -h 127.0.0.1; do sleep 1; done; pg_restore -U "$POSTGRES_USER" -d "$POSTGRES_DB" --no-owner --no-acl --exit-on-error' < oneuptime.dump
docker compose -f compose.quickstart.yml up -d
```

金鑰會在 PostgreSQL 建立之前放回，因此 PostgreSQL 會用舊的資料庫密碼建立，OneUptime 也能讀取舊伺服器加密的內容，包括你的 SMTP 密碼。備份可以還原到建立它的 OneUptime 版本或更新的版本上。要還原到已經啟動過的快速開始中，請先用 `docker compose -f compose.quickstart.yml down --volumes` 刪除它的資料。

## 檢查你的安裝

遇到問題時，在 `oneuptime` 資料夾中執行 doctor：

```bash
npm run doctor
```

它會列出出錯的地方，最嚴重的排在最前，每行都附有確切的修正方法，最後顯示 **Everything looks right.** 或需要修正的問題數量。它會檢查每個容器，並顯示未執行容器日誌的最後幾行，還會檢查 `config.env`、`HOST` 能否到達這台伺服器、前方的代理伺服器是否傳遞了主機名稱和 `X-Forwarded-Proto`、`PROVISION_SSL` 開啟時的憑證以及可用磁碟空間。它還會詢問 OneUptime 對自身的了解：PostgreSQL、ClickHouse 和 Valkey、遷移、佇列、過去一天內接受後又遺失的遙測資料以及沒有在接收的時段、因磁碟上的緩衝區或 Valkey 的記憶體快滿而目前拒收的遙測資料、PostgreSQL、ClickHouse 和 Valkey 的時鐘是否與它自己的一致、版本，以及伺服器的初始設定步驟，例如電子郵件和探測器。OneUptime 無法執行的檢查絕不會算作通過：自身讀取失敗的檢查（例如逾時的查詢）會標記為 ! 並說明原因；只要有任何檢查無法執行，doctor 結束時就會說明伺服器的檢查中有多少沒有發現問題、有多少無法執行，而絕不會顯示 **Everything looks right.**。每項檢查都只有幾秒鐘，讓 OneUptime 能在 doctor 等待的 10 秒內回應：接受連線卻沒有及時回應的資料庫會標記為 ✗（太慢），逾時的檢查則標記為 !（無法執行）。當 OneUptime 完全沒有回應 doctor 時（例如某個資料庫停住了），也會標記為 ✗，並附上顯示應用程式日誌的指令。標記為 • 的行是值得了解的資訊，並非故障，也不計入數量：這台伺服器上關閉了哪些產品、是在哪裡設定的，以及因所需資料庫沒有回應而無法執行的檢查。如果 `SERVER_PRODUCTS` 中有 OneUptime 不認識的名稱，會標記為 ! 提醒你查看。`npm start` 結束時也會做同樣的檢查，只列出需要處理的問題。當 Docker 不會在開機時啟動，以致 OneUptime 在重新開機後不會恢復運作時，doctor 也會發出警告；無法判斷的伺服器則以 • 標記。

當啟動失敗時（因為 Docker Compose 無法啟動某個容器，或 OneUptime 沒有及時回應），`npm start` 會在停止之前執行 doctor：螢幕上最後顯示的就是出錯的地方及其修正方法。它仍會以錯誤結束，因此執行 `npm start` 的指令碼也會停止。`npm run update` 最後會執行 `npm start`，因此更新也是如此。

當 OneUptime 尚未就緒時，doctor 會從應用程式的容器內部詢問它對自身的了解，因此答案不取決於 ingress。當應用程式沒有在執行時，它改為從每個資料庫自己的容器檢查該資料庫：PostgreSQL 是否接受 `config.env` 中的 `DATABASE_PASSWORD`（若不接受，原因為何）、Valkey 是否回應以及它有多滿，以及 ClickHouse 是否回應。

可用磁碟空間會在 Docker 存放映像檔的位置檢查，也會從每個資料庫的容器內部，在其磁碟區所在的磁碟上檢查，因此位於另一顆磁碟上的磁碟區和 Docker Desktop 的虛擬機器也會被檢查。磁碟快滿時，修正方法是 `npm run cleanup`，它會刪除沒有任何容器使用的舊版 OneUptime 映像檔，但絕不刪除磁碟區。

現在正在執行的服務，可能在夜裡停止後又重新啟動過。當某個容器在過去 24 小時內重新啟動過時，doctor 會說明重新啟動了幾次、上一次啟動的時間，以及上一次執行是如何結束的，並附上它在結束前一分鐘內輸出的內容。如果它因記憶體不足而被終止，doctor 會指出 `config.env` 中決定其記憶體大小的設定。使用超過容器記憶體上限 90% 的服務，也值得在它被終止之前查看。

OneUptime 自己的服務（應用程式、探測器、Runner 和 ingress）都應該執行同一個版本。如果不是（例如某個探測器還停留在 `npm run pull` 之前的映像檔上，或 `docker-compose.override.yml` 給了某個服務它自己的映像檔），doctor 會列出每個服務執行的映像檔、版本和映像檔 ID，並說明 `npm start` 是否能修正它們。當 Docker Compose 會以不同於目前執行中的映像檔啟動其中某個服務時（例如服務啟動後才下載的映像檔，或 `config.env` 中不同的 `APP_TAG`），doctor 也會指出。

如需同時查看每個服務最近的錯誤（每條都標明服務名稱）：

```bash
npm run doctor -- --logs
```

它會顯示過去一小時的錯誤，每條都附有時間。若要往前查看更久，請加上時間範圍，例如 `--since 6h` 或 `--since 2d`，或加上日期，例如 `--since 2026-12-01`。OneUptime 中附有參考編號的錯誤訊息，會指出找到它的指令，並已填入參考編號。該指令會輸出提及該參考編號的每一行，以及其服務在前後記錄的幾行；除非 `--since` 另有指定，否則範圍是過去 24 小時：

```bash
npm run doctor -- --logs --reference 1a2b3c4d
```

若要讓 doctor 進行它能安全完成的修正，請加上 `--fix` 執行它：

```bash
npm run doctor -- --fix
```

它會先像 `npm start` 一樣修正 `config.env`：仍是 `config.example.env` 中預留位置的金鑰或資料存放區密碼，會各自獲得一個隨機值。它會把舊檔案保留為 `config.env.bak-<date>-<time>`，而新檔案要麼完整寫入、要麼完全不寫入，因此磁碟滿了也絕不會留下寫到一半的檔案。檢查完成後，它會列出它能進行的其他每項修正及其指令，並且只在你回答「是」時才進行：

- 啟動已停止或沒有容器的服務；
- 重新建立使用它在 `config.env` 中變更之值的服務；
- 當隨附的探測器呼叫 ingress 未發布的連接埠時，讓它們指向 ingress；
- 磁碟快滿時，刪除沒有任何容器使用的舊版 OneUptime 映像檔。

在指令碼中，`npm run doctor -- --fix --yes` 會不經詢問直接進行所有修正。`--fix` 絕不會變更 `DATABASE_PASSWORD`、`ENCRYPTION_SECRET`、`ONEUPTIME_SECRET`、`HOST`、`PROVISION_SSL` 或 `SERVER_PRODUCTS`，絕不會移除磁碟區或任何資料，絕不會執行、略過或復原遷移，絕不會把 OneUptime 移到較舊的版本，也絕不會切換到或離開低記憶體設定檔。對於這些，它會說明該怎麼做。

當有標記為 ✗ 的問題需要修正時，它以結束代碼 `1` 結束，因此可以在指令碼中執行。Admin Dashboard 會在 **OneUptime 健康狀態** 頁面頂端顯示 OneUptime 對自身的了解，在 Kubernetes 上則由 `HelmChart/Public/diagnose.sh` 輸出，它還會檢查使用者開啟的位址及其憑證。OneUptime 寫入日誌的每一行，開頭都是寫入的時間（UTC）和層級。回應請求時寫入的行還帶有該請求的參考編號，也就是錯誤訊息向請求失敗的人顯示的那個編號：在日誌中搜尋它，就能找到該請求的每一行。

### 從指令碼讀取

為了指令碼、排程檢查或支援工單，doctor 可以把一次執行輸出為一份 JSON 文件，並以與不加此選項時相同的結束代碼結束：

```bash
npm run --silent doctor -- --json
```

`--silent` 會讓 npm 自己的開頭幾行不出現在輸出中。這份文件遵循 `oneuptime` 資料夾中的 `Scripts/Install/DoctorReport.schema.json`：

| 欄位 | 內容 |
| --- | --- |
| `schemaVersion` | `1`. |
| `tool` | `npm-run-doctor`；Kubernetes 上的 `diagnose.sh` 為 `diagnose-sh`；獨立快速開始的 doctor 為 `quickstart-doctor`。 |
| `version` | OneUptime 回報它執行的版本；沒有回應時為 `null`。 |
| `checkedAt` | doctor 執行的時間（UTC）。 |
| `target` | 它檢查的對象：`kind`（`docker-compose`、`docker-compose-quickstart` 或 `kubernetes`），以及資料夾和 `HOST`，或 context、命名空間、發行和主機。 |
| `findings` | 每項發現：它的 `id`、`level`（`fix`、`warn`、`note` 或 `ok`）、`source`（`server` 表示 OneUptime 對自身的發現，`host` 表示 doctor 自己的檢查）、`component`、`title`、`fix`（或 `null`）以及 `details`。 |
| `skipped` | 每項無法執行的檢查及其原因：它的 `id`、`source`、`component`、`title` 和 `fix`。 |
| `summary` | doctor 結束時顯示的那一行。 |
| `exitCode` | `0`、`1` 或 `2`：它的結束代碼。 |

每項發現的 `id`（例如 `disk-low` 或 `setup-email`）在各版本之間保持不變，不論其文字怎麼寫，因此請比對它，絕不要比對 `title`。OneUptime 自己的發現會保留 OneUptime 給它們的 id。在 `schemaVersion` 為 `1` 期間，可能會新增欄位和 id，但不會重新命名或移除任何欄位或 id。

對於只應在出問題時寄送郵件的 cron 工作：

```bash
npm run --silent doctor -- --quiet
```

一切正常時，它不會輸出任何內容，否則會輸出需要處理的問題，最嚴重的排在最前面，每項都附上修正方法。`--fix` 不會與 `--json` 或 `--quiet` 一起執行，因為它會在每次修正前詢問；`--bundle` 也不會，因為它的封存檔包含這兩個選項不會輸出的報告。在 Kubernetes 上，`diagnose.sh --json` 和 `diagnose.sh --quiet` 的作用相同；在獨立快速開始上，它的 doctor 也一樣，需加上 `-T`，讓 Docker Compose 不為它配置終端機：`docker compose -f compose.quickstart.yml run --rm -T doctor --json`。

## 從外部監看 OneUptime

當 OneUptime 的電子郵件、探測器或資料庫發生故障時，它會通知主要管理員，但這些通知來自它的內部。當伺服器停止，或 PostgreSQL、Valkey 或背景工作程式停止時，它內部沒有任何東西能通知任何人。因此也請從其他地方監看它：從 OneUptime Cloud、從第二個 OneUptime，或從任何正常運作時間監控服務。

### 傳送心跳

心跳是 OneUptime 在狀況良好時每分鐘傳送的請求：PostgreSQL、ClickHouse 和 Valkey 都有回應，而且有伺服器在處理它的背景工作。其中任何一項停止時，請求也會停止，而監看這些請求的人就會收到通知。

1. 在 OneUptime Cloud 或另一個 OneUptime 上，[建立傳入請求監測器](/docs/monitor/incoming-request-monitor#建立傳入請求監測器)，讓它在沒有請求進來時變為離線，如 [在 ping 停止時發出警示](/docs/monitor/incoming-request-monitor#10-分鐘內沒有心跳就標示為離線失效開關) 所述。複製它的心跳 URL。
2. 把這個 URL 放進 `config.env`：

   ```bash title="config.env"
   SELF_HEARTBEAT_URL=https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
   ```

3. 執行 `npm start`。

在獨立快速開始上，請把同一行放進 `compose.quickstart.yml` 旁邊的 `.env` 檔案，然後再次執行 `docker compose -f compose.quickstart.yml up -d`。

每個請求都是一個 POST，內容只有伺服器執行的 OneUptime 版本。Admin Dashboard 中 **OneUptime 健康狀態** 的頂端會顯示上一個請求的傳送時間，以及該 URL 的回應。`SELF_HEARTBEAT_URL` 為空白時，OneUptime 不會傳送任何請求。

如果該監測器的專案[要求每個請求都攜帶密鑰](/docs/monitor/incoming-request-monitor#要求每個請求都攜帶密鑰)，或其他服務要求 Bearer 權杖，請一併設定該密鑰：

```bash title="config.env"
SELF_HEARTBEAT_SECRET=YOUR_SECRET
```

此後每個請求都會以 `Authorization: Bearer` 攜帶它，而且不會傳送到其他位址。沒有密鑰或密鑰錯誤時，這樣的專案會回應 `401`，**OneUptime 健康狀態** 會指出這一點。

### 檢查它的位址

`https://<HOST>/status/health` 在 **OneUptime 健康狀態** 上沒有任何需要修正的項目時回應 `200`，在有需要修正的項目或 OneUptime 無法判斷時回應 `503`。它不需要登入，因此只會回答 `ok`、`degraded` 或 `unknown`。請將 HTTP 監測器指向它。若要一次監看一個部分：

| 位址 | 在下列情況回應 `200` |
| --- | --- |
| `/status/health` | **OneUptime 健康狀態** 上沒有任何需要修正的項目。 |
| `/status/ready` | 應用程式已就緒，並能連到 PostgreSQL。 |
| `/status/database` | PostgreSQL 有回應。 |
| `/status/global-cache` | Valkey 有回應，或 OneUptime 不使用 Valkey。 |
| `/status/analytics-database` | ClickHouse 有回應。 |

位址只有在伺服器運作時才會回應：整台伺服器停止運作時，只有心跳的沉默能說明這一點。請兩者並用。

OneUptime 的背景工作每 5 分鐘檢查一次它對自身的了解，並將結果保留 90 天。**OneUptime 健康狀態** 會顯示最近一次檢查，包括每個問題從何時開始存在，以及過去 24 小時內已解除的問題；它的「歷程記錄」頁面則顯示過去 30 天：每個問題何時開始、何時解除，以及每天有多少比例的檢查沒有發現需要修正的問題。「歷程記錄」也會顯示伺服器上的變更：每個啟動的 `app` 或 `worker` 處理程序及其執行的版本、每次版本變更、每次遷移執行，以及每次儲存伺服器設定（顯示設定的名稱和儲存者，絕不顯示其值）。在版本變更、設定變更或遷移執行後 2 小時內開始的問題，會與該變更一起顯示。如果最近一次檢查已超過 15 分鐘，兩個頁面都會提示：請檢查 `app` 服務（或擴展覆寫設定的 `worker` 服務）是否正在執行。頁面上的「重新檢查」、`npm run doctor` 和 `diagnose.sh` 一律會立即檢查。

應用程式啟動時會等待 PostgreSQL，直到它有回應，而不是重新啟動。ClickHouse 以及（如果使用）Valkey 有幾秒鐘的時間回應，之後應用程式會在沒有它們的情況下啟動：監測器、事件和待命呼叫繼續執行，`/status/ready` 和 **OneUptime 健康狀態** 會說明缺少哪一個。每次重試時，它的日誌都會說明在等哪一個、原因以及要檢查什麼。doctor 也會顯示同樣的原因：

```text
Waiting for Valkey at valkey:6379: authentication failed (WRONGPASS). Check VALKEY_PASSWORD in config.env (Helm: valkey.auth.password, or externalValkey.password or its existingSecret). Trying again in 20 s.
```

修正該行指出的問題，然後執行 `npm start`。如果希望應用程式在一段時間後停止，請在 `config.env` 中將 `DATASTORE_BOOT_WAIT_TIMEOUT_MS` 設為該時長（毫秒）。

應用程式的程式碼沒有處理的錯誤（panic）只會結束發生該錯誤的請求或工作，應用程式會繼續執行：請求會得到錯誤回應，工作會像其他失敗的工作一樣重試。只有當它結束了應用程式不可或缺的部分（例如從佇列中取出工作的部分）時，應用程式才會在最多 10 秒內完成能做的事，然後以代碼 1 結束，再由 Docker 重新啟動。它的日誌中有一行包含 `panicked at`，說明錯誤發生在程式碼的哪個位置。`npm run doctor -- --logs` 會顯示這一行。

## 疑難排解

先執行 `npm run doctor`：它會指出下面大多數問題，並提供修正方法。

當你尋求協助時（在 GitHub issue 中或在 [oneuptime.com/support](https://oneuptime.com/support)），請附上 `npm run doctor -- --bundle` 在 `oneuptime` 資料夾中寫入的單一封存檔 `oneuptime-support-<host>-<UTC time>.tar.gz`。它包含 doctor 所說的內容、`docker compose ps`、`docker inspect` 中每個容器的狀態、每個服務日誌的最後 1,000 行、每個密鑰的值都以 `[redacted]` 取代的 `config.env`，以及 OneUptime、Docker 和映像檔的版本；當 OneUptime 有回應時，也包含它自己的支援套件和檢查。即使 OneUptime 停止運作時也會寫入它，只有你能讀取它，而且它不會被傳送到任何地方：你要自己附加它。日誌仍可能指出你的使用者和他們監測的內容，因此分享之前請先閱讀它。

:::details npm start 在啟動 OneUptime 之前停止
`npm start` 會先檢查伺服器，遇到任何會讓 OneUptime 無法運作的問題都會停下來：缺少 Docker 或其 Compose 外掛程式、Docker 未執行或你的使用者無權使用、某個連接埠被其他程式占用，或是 `HOST` 為任何瀏覽器都開不了的位址。每一行標有 ✗ 的內容都說明了要改什麼。改好後再次執行 `npm start`。如果某項檢查對你的伺服器判斷有誤，可以略過檢查啟動：

```bash
ONEUPTIME_SKIP_PREFLIGHT=true npm start
```
:::

:::details 執行 npm start 時 Docker 顯示 "permission denied"
你的使用者無法連到 Docker 精靈程序。把該使用者加入 `docker` 群組，然後登出再重新登入：

```bash
sudo usermod -aG docker $USER
```
:::

:::details ingress 無法啟動，因為連接埠 80 或 443 已被占用
伺服器上的另一個程式（通常是網頁伺服器）占用了該連接埠。`npm start` 會在啟動任何內容之前檢查連接埠，如果占用連接埠的是 Docker 執行的容器，還會列出它的名稱。停止該程式，或把 ingress 移到其他連接埠，並依照 [使用你自己的反向代理](#使用你自己的反向代理) 中的說明把該程式放在 OneUptime 前面。
:::

:::details npm start 以 "Maximum retries reached" 結束
`npm start` 以這種方式結束時會執行 doctor，並在訊息下方輸出它的發現：尚未就緒的服務、其日誌的最後幾行，以及修正方法。若要再次執行，請在 `oneuptime` 資料夾中執行：

```bash
npm run doctor
```

`npm start` 最後的檢查在 OneUptime 回應之前就放棄了。第一次啟動時要下載映像檔與建立資料庫，所需時間可能比檢查等待的時間還長。升級時也可能如此，因為要執行資料庫遷移：應用程式的日誌會說明正在執行哪一個遷移（執行較久時每 30 秒說明一次），以及它是否在等待鎖定。請讓它執行完畢，因為重新啟動 OneUptime 會讓進行中的遷移回復，下次啟動時會再執行一次。查看正在執行的內容並閱讀日誌：

```bash
npm run ps
npm run logs
```

所有容器都執行後，用 `npm run status-check` 再次執行檢查。它會在 `ONEUPTIME_HTTP_PORT` 發布 ingress 的位址和連接埠（例如 `127.0.0.1:8080`）上，像伺服器上的瀏覽器那樣用主機名稱 `localhost` 檢查 ingress。如果 `PROVISION_SSL=true`，它還會在 `STATUS_PAGE_HTTPS_PORT` 發布 ingress 的地方，透過 HTTPS 檢查 `HOST`。
:::

:::details 瀏覽器顯示 "此位址未設定 OneUptime"
你是用 `HOST` 以外的位址開啟 OneUptime 的，例如在 `HOST` 仍為 `localhost` 時使用了伺服器的 IP 位址。頁面會顯示與你開啟的位址對應的 `HOST` 行，並提供複製按鈕：把這一行寫入 `config.env`，然後執行 `npm start`。如果你開啟的就是 `HOST` 中的位址，而頁面指出你的代理伺服器沒有傳遞該位址，請讓代理伺服器原樣傳遞瀏覽器要求的主機名稱：Caddy 預設就會這樣做，Nginx 要用 `proxy_set_header Host $host;`，Apache 要用 `ProxyPreserveHost On`。
:::

:::details 部分頁面能載入，但即時更新或上傳失敗
請透過 `HOST` 中的位址開啟 OneUptime。ingress 依主機名稱轉送請求：只有 `HOST` 和 `localhost` 能連到整個應用程式，其他任何名稱（例如伺服器的 IP 位址）都會被當作狀態頁面的網域。把 `HOST` 設為大家實際使用的名稱，然後執行 `npm start`。
:::

:::details 註冊或登入失敗，顯示 "Page not found"
註冊頁面能載入，但註冊失敗並顯示 `Page not found - /identity/signup`，登入失敗並顯示 `Page not found - /identity/login`。請求以 `HOST` 以外的主機名稱到達 OneUptime，所以 ingress 把它當作狀態頁面的自訂網域來轉送，而那裡不提供 OneUptime 本身的註冊和登入。請檢查以下兩項：

- `HOST` 是大家開啟的位址；如果使用連接埠，就要帶上連接埠，例如 `oneuptime.example.com:8080`。修改後執行 `npm start`。
- OneUptime 前面的代理伺服器原樣傳遞瀏覽器要求的主機名稱。Caddy 預設就會這樣做，Nginx 要用 `proxy_set_header Host $host;`（見[使用你自己的反向代理](#使用你自己的反向代理)），Apache 要用 `ProxyPreserveHost On`。
:::

:::details 設定 PROVISION_SSL 後瀏覽器對憑證發出警告
在 Let's Encrypt 簽發憑證之前，ingress 會提供一張暫時的自我簽署憑證。如果警告持續超過幾分鐘，請檢查：

- `HOST` 是網域名稱，而不是 IP 位址或 `localhost`。
- 網域的 DNS 記錄指向這台伺服器。
- 連接埠 80 能從網際網路連到，讓 Let's Encrypt 驗證該網域。

當申請失敗時，應用程式會記錄一則以 `CoreSSL:EnsurePrimaryHostCertificate` 開頭的錯誤，同一行後面接著 Let's Encrypt 自己提供的原因以及該怎麼做：

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep -A 5 CoreSSL
```
:::

:::details 移動 ingress 連接埠後，內建探測器顯示已中斷連線
Admin Dashboard 在 **設定 > 所有專案共用 > 全域探測器** 下列出該探測器。它透過 `GLOBAL_PROBE_1_ONEUPTIME_URL` 連到 OneUptime，預設值為 `http://localhost`（連接埠 80）。只要它指向 `localhost`，`npm start` 就會把它改到 ingress 的連接埠。如果你把它設成其他位址，或是以 Docker CLI 啟動 OneUptime，請把它設為 ingress 的新連接埠，例如 `http://localhost:8080`，然後重新啟動 OneUptime。
:::

:::details OneUptime 健康狀態顯示 PostgreSQL 查詢在等待鎖定
**OneUptime 健康狀態** 會計算等待鎖定超過 30 秒的查詢，並指出持有該鎖定的工作階段：它的處理程序 ID、應用程式、使用者、位址和狀態，例如 `pid 4123 (psql, postgres@10.0.0.5, idle in transaction)`。五個這樣的等待是需要修正的問題，而等待超過 5 分鐘的單一等待值得查看。等待 OneUptime 自己的 advisory 鎖定絕不計入：某個副本會在另一個副本執行遷移時等待這種鎖定，而受專案限制約束的寫入會刻意輪流進行。

常見的原因是某個工作階段停留在交易中，例如在 `BEGIN` 之後一直開著的 `psql`。請用該發現指出的處理程序 ID 結束它。它未完成的交易會被回復：

```bash
echo "SELECT pg_terminate_backend(4123);" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

絕不要結束正在執行遷移的工作階段：當持有鎖定的工作階段正在執行 OneUptime 的某個遷移時，該發現會指出這一點，而遷移完成後，查詢就會繼續進行。
:::

:::details OneUptime 健康狀態顯示某個 PostgreSQL 交易已開啟數小時
OneUptime 自己的工作階段無法長時間讓交易保持開啟，但其資料庫的其他用戶端可以：在 `BEGIN` 之後一直開著的 `psql`、執行很久的 `pg_dump`、報表工具、沒有人認可的已準備的交易，或備援伺服器或取用端已落後的複寫槽。Vacuum 無法移除這類交易可能仍看得到的資料列，因此資料表及其索引會不斷變大，查詢也會變慢。

**OneUptime 健康狀態** 會指出讓交易保持開啟超過一小時的對象：工作階段（附上其處理程序 ID、應用程式、使用者、位址和狀態）、已準備的交易（附上其 gid），或複寫槽。超過 6 小時，或讓 vacuum 落後超過 1 億個交易 ID 時，就是需要修正的問題。如果是備份或還原（例如 `npm run backup` 的 `pg_dump`），它會說明這一點：除非它卡住了，否則請讓它執行完畢。絕不要結束正在執行 OneUptime 遷移的工作階段。

請用該發現指出的處理程序 ID 結束工作階段。它未完成的交易會被回復：

```bash
echo "SELECT pg_terminate_backend(4123);" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

OneUptime 健康狀態也會指出無效資料列超過一百萬、且超過其有效資料列五分之一，而 vacuum 已有一天沒有清理的資料表。在沒有任何東西拖住 vacuum 之後，請對該發現指出的資料表執行 vacuum：

```bash
echo 'VACUUM (VERBOSE, ANALYZE) public."MonitorProbe";' | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

如果這種情況再次發生，請檢查 PostgreSQL 和該資料表是否都開啟了 autovacuum。
:::

:::details OneUptime 健康狀態顯示 PostgreSQL、ClickHouse 或 Valkey 沒有回應
**OneUptime 健康狀態** 會說明原因，並附上錯誤的第一行：連線被拒絕、主機名稱無法解析、TLS 失敗、驗證失敗、資料庫不存在、資料存放區的用戶端已達允許的上限、它仍在啟動中，或它無法寫入其磁碟。修正方法會指出 `config.env` 中要變更的設定（例如 PostgreSQL 密碼錯誤時的 `DATABASE_PASSWORD`），然後執行 `npm start`。錯誤中的密碼或連線字串絕不會顯示。

PostgreSQL 可能有回應，但 OneUptime 的查詢卻失敗：OneUptime 自己的連線集區中的每條連線都被緩慢或遭封鎖的查詢占用，因此每個查詢都在等待連線，然後失敗。這時 OneUptime 健康狀態會在連線集區之外自行開啟一條連線，並說明 PostgreSQL 有回應但連線集區已滿。它的 PostgreSQL 鎖定等待和長時間交易項目會指出造成阻礙的工作階段：請先結束這些工作階段。檢查開始時和結束時連線集區都已滿、且有查詢在等待時，即使查詢仍能通過，也值得查看。

每個容器的連線集區有 `DATABASE_MAX_OPEN_CONNECTIONS` 條連線，預設為 50。如果 OneUptime 需要更多，請在 `config.env` 中調高它，但不要超過 PostgreSQL 的 `max_connections`（`POSTGRES_MAX_CONNECTIONS`，預設為 500），並為每個容器的連線集區留出空間，然後執行 `npm start`。
:::

:::details PostgreSQL 的磁碟快滿了
隨附的 PostgreSQL 把資料保存在伺服器自己磁碟上的 `postgres` 磁碟區中，而 ClickHouse 的磁碟檢查已經在監看這顆磁碟。當 PostgreSQL 有自己的磁碟時，請在 `config.env` 中把 `POSTGRES_VOLUME_SIZE_BYTES` 設為它的大小（`500G`、`500Gi` 或位元組數），然後執行 `npm start`：**OneUptime 健康狀態** 便會顯示它有多滿（計入每個資料庫和 WAL），使用 80% 起值得查看，90% 起是需要修正的問題，而 **健康狀態 > 容量** 也會寄電子郵件給主要管理員。擴大磁碟後，請重新設定它。

沒有任何東西在使用的複寫槽（例如已移除的備援伺服器，或已停止的備份或異動資料擷取工具）會保留它上次使用以來的每個 WAL 區段。OneUptime 健康狀態會指出保留超過 1 GB 的複寫槽，並附上刪除它的指令。只有在不再有任何東西需要它時，才刪除它：

```bash
echo "SELECT pg_drop_replication_slot('old_standby');" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

當 PostgreSQL 因磁碟已滿而拒絕寫入時，無論是否設定了大小，OneUptime 健康狀態都會在最後一次拒絕後的 10 分鐘內顯示這一點；當 PostgreSQL 不再回應時，它會說明是磁碟讓 PostgreSQL 停止的。
:::

:::details 你需要某個服務的 DEBUG 行
在 Admin Dashboard 中開啟 **OneUptime 健康狀態 > 診斷記錄**，然後提高某一個服務的日誌層級：應用程式、worker（連同 critical worker）、telemetry writer、全域探測器或全域 Runner。選擇層級和持續時間：15 分鐘、1 小時或 4 小時。不會重新啟動任何東西，因此你正在偵錯的狀況會保持原樣。應用程式、worker 和 telemetry writer 會在 10 秒內以該層級記錄；隨附的探測器和全域 Runner 則從下一次報到起（一分鐘內）開始。時間到了，或你選擇 **立即恢復為 LOG_LEVEL** 時，每個服務都會自行恢復為 `LOG_LEVEL`。**健康狀態記錄** 會記錄誰提高了哪個層級，以及何時恢復。DEBUG 行可能含有敏感資料，因此只在需要的期間提高層級。

若要讓某個服務保持自己的層級，請在 `config.env` 中設定它的變數，然後執行 `npm start`：`APP_LOG_LEVEL`、`GLOBAL_PROBE_1_LOG_LEVEL`、`GLOBAL_PROBE_2_LOG_LEVEL` 或 `GLOBAL_RUNNER_LOG_LEVEL`，使用 `docker-compose.scale.yml` 時還有 `WORKER_LOG_LEVEL`、`CRITICAL_WORKER_LOG_LEVEL` 和 `TELEMETRY_WRITER_LOG_LEVEL`。留空時，每個服務都依循 `LOG_LEVEL`。
:::

:::details 錯誤訊息附有參考編號
參考編號（例如 `1a2b3c4d`）是失敗請求之 id 的開頭，而 OneUptime 對該請求的回應會在 `X-Request-Id` 標頭中提供完整的 id。ingress 和應用程式都會在它們記錄該請求的行中寫入這個 id：ingress 寫在存取記錄行的結尾，形式為 `req=` 加上 id；應用程式則寫在回應期間所寫每一行的時間和層級之後，形式為 `[ref 1a2b3c4d]`。對於失敗的請求，應用程式還會寫一行，說明是哪個請求以及出了什麼問題，因此在兩份日誌中搜尋參考編號，就能看到什麼失敗以及為什麼失敗：

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app ingress | grep -i 1a2b3c4d
```

使用 `LOG_FORMAT=json` 時，應用程式的每一行都會在 `reference` 欄位中保存參考編號，在 `requestId` 中保存完整的 id。

OneUptime 前面的代理伺服器可以在 `X-Request-Id` 中傳送自己的 id，讓它的日誌指出同一個請求。OneUptime 會保留以八個十六進位數字開頭、後面接著最多 120 個字母、數字、句點、連字號、底線或冒號的 id（例如 UUID），並以自己產生的 id 取代其他任何 id。
:::

## 後續步驟

:::cards
- [完成伺服器設定](/docs/installation/self-hosting-guide#完成伺服器設定): 先是電子郵件，然後是簡訊和電話，每一項都附測試。
- [快速開始](/docs/introduction/quickstart): 你的第一個監測器、第一個待命策略和第一個狀態頁面。
- [升級 OneUptime](/docs/installation/upgrading): 每個主要版本需要你做的事。
- [自行託管架構](/docs/self-hosted/architecture): 各元件如何搭配運作。
:::
