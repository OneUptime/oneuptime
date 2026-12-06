# 架構

自架的 OneUptime 由少數幾個容器組成：每個請求都從它進入的一個 ingress、負責處理工作的一個應用程式映像檔、執行監測器檢查的探測器，以及三個資料儲存。本頁說明它們如何組合在一起、各自做什麼，以及哪些連線會跨越你的網路邊界。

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
            Postgres[("PostgreSQL<br/>設定<br/>與狀態")]
            ClickHouse[("ClickHouse<br/>記錄、指標、<br/>追蹤")]
            Valkey[("Valkey<br/>快取與<br/>佇列")]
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
- **應用程式** 在 PostgreSQL 中讀寫自己的狀態，把遙測資料保存在 ClickHouse 中，並使用 Valkey（Redis 7.2 的 BSD 授權分支）作為快取，以及承載其背景工作所處理的佇列。
- **探測器** 可以執行在你的叢集內（建議），也可以執行在你網路中的其他位置。它們可以監控：
  - 防火牆後方的內部/私有服務。
  - 網際網路上的外部/公開資源。
- 探測器的結果傳送到應用程式，在 Valkey 中排入佇列，再由背景工作處理並寫入你的資料儲存。位於你網路中其他位置的探測器，會透過 ingress 以你的 OneUptime URL 連到應用程式。
- 遙測資料（指標、追蹤、記錄等）由同一個應用程式擷取，並儲存在 ClickHouse 中。

> [!NOTE]
> 如果你使用外部的 PostgreSQL、Valkey（或 Redis）或 ClickHouse，而不是內建的，應用程式會改為連線到你的外部端點。邏輯流程維持不變。

## 元件

| 元件 | Docker Compose 服務 | Helm Chart | 作用 |
| --- | --- | --- | --- |
| Ingress | `ingress` | `nginx` | 終止 TLS，為你的主機名稱與狀態頁網域提供服務，並把每個請求路由到應用程式。 |
| 應用程式 | `app` | `app` | Dashboard、狀態頁、API 與擷取端點，以及（除非你把它們拆分出去）背景工作。 |
| Worker | `app` 的一部分 | `worker`（預設關閉） | 在獨立的 Pod 中執行背景工作，讓繁重的佇列處理永遠不與 API 請求爭搶資源。 |
| Critical worker | Part of `app` | `criticalWorker` (on from the medium scale profile up) | On-call paging and escalations, the probes' results, the telemetry monitors' evaluations and new incidents' follow-ups, in pods of their own, so a flood of telemetry cannot slow them. |
| Telemetry writer | `app` 的一部分 | `telemetryWriter`（預設關閉） | 一個固定規模的層，執行每一次 ClickHouse 插入，使插入量無論 worker 擴展到多大都維持在限度內。 |
| 探測器 | `probe-1` | `probes` | 執行監測器檢查並把結果傳回。每個內建探測器都是所有專案都能使用的全域探測器。 |
| 全域 Runner | `global-runner` | `globalRunner` | 一個[全域 Runner](/docs/runbooks/agents#全域-runner)：它會執行所有未選擇自己 Runner 的專案的 JavaScript 步驟，每個步驟都在只能存取網際網路的沙箱中執行，並在每個未選擇 Runner 的程式碼儲存庫中執行 OneUptime AI 的程式碼修正。它持有自己的金鑰，不持有伺服器的任何其他東西。Bash、SSH 與 kubectl 步驟執行在你安裝到相應位置的 [Runner](/docs/runbooks/agents) 上。 |
| PostgreSQL | `postgres` | `postgresql`，或 `postgresOperator.cnpg` | 專案、監測器、事件、使用者以及其他所有設定與狀態。 |
| ClickHouse | `clickhouse` | `clickhouse`，或 `clickhouseOperator.altinity` | 記錄、指標、追蹤、例外、效能剖析與監測器記錄。 |
| Valkey | `valkey` | `valkey` | 快取、工作佇列，以及待處理的推播回執之類的短期狀態。 |
| ClamAV | `clamav` | `clamav`（預設關閉） | 在儲存之前掃描使用者傳送的檔案是否含有惡意軟體。僅在你開啟時執行：Docker Compose 用 `COMPOSE_PROFILES=clamav`，Helm 用 `clamav.enabled`。 |

應用程式的所有角色都是同一個映像檔：Docker Compose 在一個 `app` 容器中執行它們，而 Helm Chart 可以把 worker 與 telemetry writer 作為各自獨立的部署來執行。如何為每一層決定規模，請參閱[規模估算與容量規劃](/docs/installation/sizing)。

## 從你的網路向外的連線

除非你變更設定，否則會建立以下四個連線：

- 應用程式每天一次向 GitHub 的 API（`api.github.com`）詢問是否有更新的版本。它也會讀取 OneUptime 發布的安全性公告，以便在某則公告影響你執行的版本時通知你的主管理員（[更新與安全性檢查](/docs/self-hosted/update-checks)）。要關閉它，請在 Helm Chart 中設定 `updateCheck.disabled: true`，或在 Docker Compose 的 `config.env` 中設定 `DISABLE_UPDATE_CHECK=true`。
- 應用程式每天一次把你的安裝位址與它執行的版本告知 `oneuptime.com`，以便 OneUptime 知道哪些安裝仍在執行有安全問題的版本。不會傳送任何關於你的使用者、專案或監控資料的內容。要關閉它，請在 Helm Chart 中設定 `instanceCheckIn.disabled: true`，或在 Docker Compose 的 `config.env` 中設定 `DISABLE_INSTANCE_CHECK_IN=true`。
- 勾選「通知我有關安全修補程式與新版本」註冊時（此選項預設已勾選），會把此人的姓名與電子郵件、其填寫的公司與電話號碼，以及你的安裝位址與版本傳送到 `oneuptime.com`。在無法存取網際網路的網路中，請取消勾選。關閉上方的每日呼叫後，表單不再提供此選項，也不會傳送任何內容。
- 在 Kubernetes 上，探測器在你叢集本身的 DNS 之後會改用公用解析器 `8.8.8.8` 與 `1.1.1.1`。將 `dnsConfig.nameservers` 設為 `[]`，即可讓所有查詢都留在你自己的 DNS 上。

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
| ClamAV 的病毒碼更新，來自 `database.clamav.net` | 在你開啟 OneUptime 隨附的 ClamAV 後，對人們傳送的檔案進行惡意軟體掃描 | [惡意軟體掃描](/docs/forms/sharing-and-security#惡意軟體掃描) |

反方向的連線——SendGrid 投遞傳入郵件、Slack 與 Microsoft Teams 回呼——需要 ingress 能從網際網路連到。應用程式和探測器可以連到哪些私有位址由你決定：請參閱[私有網路存取](/docs/self-hosted/private-network-access)。

OneUptime 的標誌就在它寄出的每封郵件之中，因此即使在無法連上網際網路的網路中也能顯示，開啟郵件時也不會向其他任何主機請求內容。你自己上傳的標誌也會放在郵件之中：你自己的標誌須是 PNG、JPEG 或 GIF，狀態頁的標誌可以是 PNG、JPEG、GIF、WebP 或 SVG，OneUptime 會把它做成與郵件頁首大小相稱的圖片。你上傳的其他圖片會從你的 OneUptime URL 顯示，因此閱讀這些郵件的人需要能夠連到它；字樣是文字而不是圖形的狀態頁 SVG 標誌也是如此。

### When no server works the queues

When no server takes jobs from a queue, its jobs wait and none runs, yet the queue looks calm: a scheduled job stays in the queue's delayed set until a worker asks for it, so nothing counts as waiting. The top of **OneUptime Health**, `npm run doctor` and `HelmChart/Public/diagnose.sh` name such queues, as something to fix when on-call paging or notifications are among them. They also say when a queue's scheduled jobs are more than five minutes late though a worker is connected, and when OneUptime's own checks, which send master admins their alerts and capacity emails, have not run for 15 minutes.

To have a server work the queues again:

- **Docker Compose:** set `DISABLE_QUEUE_WORKERS=false` in `config.env`, so the `app` container works them. Or keep the `worker` containers: put `COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml` and `COMPOSE_PROFILES=worker` in `config.env`, so `npm start` and `npm run update` keep them. Then run `npm start`. If the `worker` containers run, read their log with `npm run logs --services=worker`.
- **Kubernetes:** see why the worker pods take no jobs:

  ```bash
  kubectl get pods -l app=<release>-worker
  kubectl logs deploy/<release>-worker
  ```

  Pods that keep restarting are often short of memory: raise `worker.resources`, then run `helm upgrade`.

When the queues are the ones `WORKER_QUEUES=-critical` leaves to the critical workers (`WorkerCritical`, `MonitorIngest`, `TelemetryMonitorEvaluation` and `RecordCreatedFollowUp`), the fix names the critical workers instead. On Docker Compose, check that `COMPOSE_PROFILES` names `critical-worker`, run `npm start`, and read their log with `npm run logs --services=critical-worker`: the jobs of those queues say there why they fail. On Kubernetes, see why the `<release>-critical-worker` pods take no jobs the same way, and in their log why the jobs of those queues fail; raise `criticalWorker.resources` for pods that keep restarting. When the critical workers fall behind, OneUptime Health names `CRITICAL_WORKER_REPLICAS` on Docker Compose, and `criticalWorker.keda.maxReplicas` or `criticalWorker.replicaCount` on Kubernetes.

Some managed Valkey and Redis services do not answer `CLIENT LIST`. There OneUptime cannot count the workers, and says so rather than call the queues healthy: the top of **OneUptime Health**, `npm run doctor` and `HelmChart/Public/diagnose.sh` name **Queue workers** as a check that could not run, and the Background Queues page shows their workers as unknown. A queue whose scheduled jobs are late is still named.

### When a scheduled job stops or keeps failing

OneUptime runs some 280 scheduled jobs on these queues: on-call escalations, heartbeat checks, retention, certificate renewal and, on the Enterprise Edition, backups. Each run records in Valkey when it started, how long it took and how it ended, whether or not you send OneUptime's own telemetry anywhere. **Admin Dashboard > OneUptime Health > Scheduled Jobs** lists every job, on every edition, with its schedule, its last run, how that ended, and how many runs in a row failed.

The top of **OneUptime Health**, `npm run doctor` and `HelmChart/Public/diagnose.sh` name:

- a job that has not started for three of its intervals: its schedule may be gone from Valkey. A job on a queue no server works is left to that queue's finding, above.
- a job whose last three runs failed or ran out of time, with its last error. A run that fails is not run again: the job's next scheduled run is the retry.
- a job whose last three runs were skipped because its previous run was still going: a run takes longer than the job's schedule allows, so the job runs less often than its schedule says.

A job that has not started, or keeps failing, is something to fix when it is an on-call, escalation or heartbeat job, and worth a look otherwise. A job that is skipped is worth a look. A job its dispatcher runs only when it has work, such as an owner notification job, is never said not to run: its dispatcher is. On a new install, or after a Valkey restart that lost its data, a job with no run recorded is not named until three of its intervals have passed.

A job that stopped runs again once its schedule is back: each server that works the queues puts its schedules back as it starts, when its connection to Valkey comes back, and within two minutes of Valkey losing one while it runs, to a `FLUSHALL`, to eviction when its `maxmemory-policy` is not `noeviction`, or to a removal in the queue dashboard. It logs each schedule it puts back as an error, with `was missing from Valkey and was added again`. To see why a job fails, read the log of those servers for the job's name:

- **Docker Compose:** `npm run logs --services=app`, or `npm run logs --services=worker` when the `worker` containers work the queues.
- **Kubernetes:** `kubectl logs deploy/<release>-app`, or `kubectl logs deploy/<release>-worker` when `worker.enabled` is set.

### When background jobs keep failing

Each background job that fails for good, after its last try, is counted in Valkey by its queue and its name, with the first line of its last error, secrets taken out. A job that removes itself when done, such as a follow-up of a monitor's status change, leaves no failed job behind, and is counted too. A job's data is never kept. A run that stops at its time limit and returns within its grace is not a failure.

The first page of **OneUptime Health** lists, on every edition, the background jobs that failed in the last hour: how many times each failed in the last 15 minutes and in the hour, when it first and last failed, and why it last failed. When 10 or more jobs of one queue failed in the last 15 minutes, the top of **OneUptime Health**, `npm run doctor` and `HelmChart/Public/diagnose.sh` name that queue, the job that failed last and its error, as worth a look. On the Enterprise Edition, **Admin Dashboard > OneUptime Health > Background Queues** shows that queue as failing, and a queue with fewer failures in the last hour with how many. The failed jobs a queue keeps, however old, no longer make it red.

To see why the jobs fail, read the error the list shows, then the log of the servers that work the queues, with the commands above: each failure is logged as `Queue job failed`, with the job's name. Fix what the error names, often a mail server, a webhook or another service that refuses OneUptime. Once the jobs stop failing, the counts fall as the hour passes.

Once you have fixed it, run the failed jobs again. A job in the list whose queue keeps its failed jobs has **Retry**, which runs each failed job of it once more, and **Discard**, which removes them with their data once you confirm. Both act on every failed job of it the queue keeps, however old. A job that removes itself when done keeps no failed job, so it has neither. On the Enterprise Edition, **View failures** beside a queue on **Background Queues** shows its failed jobs, with **Retry All** and **Discard All**. Only a master admin can use them, and **Admin Dashboard > OneUptime Health > Instance Logs** records each use: who, which queue and job, and how many jobs. You no longer need the queue dashboard (`ENABLE_QUEUE_DASHBOARD`) for this.

### When audit log entries could not be stored

A worker stores each audit log entry in ClickHouse. When ClickHouse refuses the insert, the job that holds the entry is tried again for about a day. A job that still fails is kept with the audit log's failed jobs, the latest 10,000 of them, however old: restarts, deploys and new workers no longer remove them. Its entries are stored nowhere else.

While the audit log keeps any, the top of **OneUptime Health** and `npm run doctor` say so, with how many entries at least: each job holds one entry or more. Once ClickHouse accepts inserts again, for example once its disk has room, choose **Retry** under that finding on the first page of **OneUptime Health**. Each job runs once more, and its entries show in the audit log once a worker stores them, timed when they are stored. On the Enterprise Edition, so does **Retry All** in the failures of the `AuditLogWrite` queue on **Background Queues**. **Discard** removes the entries for good. Only a master admin can do either, and **Admin Dashboard > OneUptime Health > Instance Logs** records each use.

### When a process keeps restarting

Every OneUptime server process (the app, and the worker, ingest and telemetry writer where they run apart) reports to Valkey every 10 seconds: its version, its memory, and how long its event loop was blocked. **Admin Dashboard > OneUptime Health > Processes** lists them, on every edition, with how each run of the last 24 hours ended: stopped, ended without a clean shutdown, crashed, or failed to start with the first line of its error. A failed start stays listed for a day, so you can still read why after you have fixed it.

The top of **OneUptime Health**, `npm run doctor` and `HelmChart/Public/diagnose.sh` say when:

- a container or pod restarted 3 times or more in an hour after runs that ended without a clean shutdown, crashed or failed to start. From 10 times, it is something to fix. A rolling upgrade, a scale-out and `docker compose restart` are not counted: they stop each process cleanly, or start new pods;
- a process used more than 90% of its heap in each of its last three reports;
- a process's event loop was blocked for a second or more in each of its last three reports;
- no process of a role has reported for a while, and the last ones did not stop cleanly.

A run that ended without a clean shutdown was killed: most often for running out of memory, sometimes for a failed health check or a lost node. When it last used 90% or more of its memory, OneUptime says it probably ran out. To give a process more memory:

- **Docker Compose:** raise `APP_NODE_MAX_HEAP_MB` in `config.env` (`WORKER_NODE_MAX_HEAP_MB` or `TELEMETRY_WRITER_NODE_MAX_HEAP_MB` for those containers), then run `npm start`. On a small server, run the low-RAM override instead: `COMPOSE_FILE=docker-compose.yml:docker-compose.low-ram.yml npm start`. Read what a container logged before it stopped with `docker compose logs app`.
- **Kubernetes:** raise `app.nodeMaxHeapMb` and `app.resources.limits.memory` in your values (the same under `worker`, `telemetryWriter` or `ingest` for those pods), then run `helm upgrade`. Read what a pod logged before its last restart with `kubectl logs --previous <pod>`.

With Valkey down, the page cannot list the processes, and OneUptime Health lists them among the checks it could not run.

### When parts of OneUptime run different releases or settings

After an upgrade, a part of OneUptime that did not follow it keeps running the old release: a new pod that cannot pull its image leaves the old one serving, a worker pinned to an older tag, a container that was not recreated, a global probe or Runner you started yourself. **Admin Dashboard > OneUptime Health > Versions** lists, on every edition, this server's release, build and edition, every server process, every global probe and its replicas, every global Runner, and the version PostgreSQL, ClickHouse and Valkey each report. A part on another release than the server is marked, with how to update it.

Each server process also reports what it reads of its own settings. The top of **OneUptime Health**, `npm run doctor` and `HelmChart/Public/diagnose.sh` say when:

- server processes have run different versions side by side for more than 10 minutes, naming the roles and hosts on each version. A rolling upgrade replaces its pods within minutes and is not reported;
- a setting every process must share differs between them for more than 10 minutes: `ENCRYPTION_SECRET`, `ONEUPTIME_SECRET`, `DATABASE_NAME`, `CLICKHOUSE_DATABASE`, `HOST` and `HTTP_PROTOCOL`, and `SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY` between the app, ingest and worker processes. The finding names the setting and the processes on each side, never a value. Each process compares a keyed fingerprint, never the value or a plain hash of it, and the fingerprints never leave the server;
- `NODE_TLS_REJECT_UNAUTHORIZED=0`, or a shipped `ENCRYPTION_SECRET`, is set in some processes and not others, naming them, whichever process answers;
- a setting has an invalid value in any process, naming the roles that use its default instead, such as `DATABASE_MAX_OPEN_CONNECTIONS (worker)`;
- a connected global probe runs a release a minor version or more away from the server's, after the server's release has run for 10 minutes, or its replicas have run different releases side by side for 10 minutes. Pre-release and test builds of the server are not compared.

To bring every part to one release and the same settings:

- **Docker Compose:** set each setting once in `config.env`, take it out of any `docker-compose.override.yml` that sets it for one service, and run `npm start`. It recreates every container on the release `config.env` names (`APP_TAG`). `npm run update` also updates the probes and the Runner Docker Compose runs.
- **Kubernetes:** set each setting once for every component in your values, not in one component's `extraEnv`, and run `helm upgrade`. When new pods do not replace the old ones, `kubectl rollout status deployment/<name>` and `kubectl describe pod <pod>` show why. Pods that kept an old value of a Secret you changed take the new one when they restart: `kubectl rollout restart deployment/<name>`.
- **A probe or Runner you started yourself:** pull `oneuptime/probe:<release>` or `oneuptime/runner:<release>` for the server's release, and start it again.

## 後續步驟

:::cards
- [Docker Compose](/docs/installation/docker-compose): 在一台機器上安裝所有元件。
- [規模估算與容量規劃](/docs/installation/sizing): 每一層需要多少 CPU、記憶體和磁碟。
- [自訂探測器](/docs/probe/custom-probe): 在另一個網路中執行探測器。
- [企業版](/docs/self-hosted/enterprise): Enterprise 映像檔增加了什麼，以及授權如何運作。
:::
## Next steps

:::cards
- [Docker Compose](/docs/installation/docker-compose): Install every component on one machine.
- [Sizing & Capacity Planning](/docs/installation/sizing): How much CPU, memory and disk each tier needs.
- [Custom Probes](/docs/probe/custom-probe): Run a probe inside another network.
- [Enterprise Edition](/docs/self-hosted/enterprise): What the Enterprise images add, and how licensing works.
:::

