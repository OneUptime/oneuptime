# 災難復原

失去一顆磁碟、一個磁碟區或整台伺服器時會失去什麼、每種備份方式可能遺失多少資料、還原需要多久，以及如何在需要之前確認你的備份能夠還原。文中的指令是 OneUptime 18.4、其指令碼和 Helm chart 的指令。

:::cards
- [每個磁碟區保存什麼](#每個磁碟區保存什麼): 失去它的代價、如何復原，以及 OneUptime 是否會通知你。
- [備份可能遺失多少](#備份可能遺失多少): 每種備份方式的復原點與參考復原時間。
- [演練還原](#演練還原): 在不會取代任何東西的地方還原備份、檢查它，並計時。
- [把這些保存在伺服器以外](#把這些保存在伺服器以外): 備份、金鑰和授權。
- [何時開啟 VALKEY_APPEND_ONLY](#何時開啟-valkey_append_only): 很少需要，而且只在執行 Valkey 的地方才有用。Valkey 重新啟動不會遺失佇列中的工作。
:::

## 每個磁碟區保存什麼

OneUptime 把資料保存在兩個資料存放區中。PostgreSQL 保存你設定的一切：在沒有備份的情況下失去它，你就得從零開始。ClickHouse 保存遙測資料，OneUptime 沒有它也能執行。在同時執行 Valkey 的地方（例如 Kubernetes），Valkey 保存快取、計數器和鎖定，OneUptime 會重新產生它們。

### Docker Compose 上的磁碟區

Docker Compose 把每個資料存放區保存在以專案命名的 Docker 磁碟區中：除非你變更了 `COMPOSE_PROJECT_NAME`，否則名稱是 `oneuptime_` 加上磁碟區的名稱。`docker volume ls` 會列出它們。

| 磁碟區 | 保存的內容 | 失去它的代價 | 如何復原 | OneUptime 會通知你嗎？ |
| --- | --- | --- | --- | --- |
| `oneuptime_postgres` | 你設定的一切：專案、監測器、事件、待命策略、狀態頁面、使用者、上傳的檔案，以及伺服器自己的設定。 | 一切。OneUptime 會以沒有任何帳號的新伺服器重新開始。 | 用 `npm run restore` 還原最近一次備份（請參閱 [備份與還原](/docs/installation/docker-compose#備份與還原)），或還原 Enterprise Edition 的備份（請參閱 [還原備份](/docs/installation/backups#還原備份)）。 | 不會：它會像新伺服器一樣顯示註冊頁面。PostgreSQL 沒有回應期間，**OneUptime 健康狀態** 會列出 **PostgreSQL**（`postgres`）。 |
| `oneuptime_postgres-17` | PostgreSQL 17 的資料，在 `npm run upgrade-postgres` 把 `oneuptime_postgres` 保存的一切移到這裡之後：此時 `config.env` 中為 `POSTGRES_VOLUME=postgres-17`。 | 一切，就像移動之前失去 `oneuptime_postgres` 一樣。在你移除 `oneuptime_postgres` 之前，它保留著移動之前的資料，但沒有之後寫入的內容。 | 與 `oneuptime_postgres` 相同，用 `npm run restore` 還原最近一次備份。 | 不會，與 `oneuptime_postgres` 相同。 |
| `oneuptime_clickhouse` | 日誌、指標、追蹤、例外和監測器日誌，以及 ClickHouse Keeper 對資料表的紀錄，ClickHouse 需要這些紀錄才能寫入資料表。 | 遙測資料的歷史。OneUptime 啟動時會建立空的資料表，並從此保留新的遙測資料。 | 還原 ClickHouse 備份（請參閱 [在新伺服器上還原 ClickHouse](/docs/installation/move#在新伺服器上還原-clickhouse)），或從空的資料表開始。 | 不會。ClickHouse 沒有回應期間：**ClickHouse**（`clickhouse`）。它的磁碟快滿時：**ClickHouse 磁碟**（`clickhouse-disk`）。 |
| `oneuptime_valkey` | 什麼都沒有，除非 `COMPOSE_PROFILES` 中有 `ha` 而執行 Valkey，並且設定了 `VALKEY_APPEND_ONLY=yes`：此時是 OneUptime 的快取。 | 最多只有速率限制等計數器：等待執行的工作，以及其他一切不能遺失的內容，都存放在 PostgreSQL 中。 | 無需還原。OneUptime 會重新填滿快取。 | 不會。Valkey 沒有回應期間：**Valkey**（`valkey`）。它無法寫入磁碟區時：**Valkey 持久化**（`valkey-persistence-failed`）。 |
| `oneuptime_clamav` | ClamAV 的惡意軟體特徵碼，在 `COMPOSE_PROFILES=clamav` 執行它時。 | 重新下載特徵碼。在 ClamAV 回應之前，上傳會被拒絕。 | 沒有需要還原的東西：ClamAV 啟動時會下載它們。 | 不會。 |
| `oneuptime_sip-voice-gateway-voices` | 為 SIP 語音閘道放入其中的 Piper 語音，在 `COMPOSE_PROFILES=sip-voice-gateway` 執行它時。 | 這些語音。在重新放入之前，閘道會用其映像檔內建的 eSpeak-NG 播報通話。 | 重新放入 Piper 的 `.onnx` 檔案及對應的 `.onnx.json` 檔案（參見 [離線隔離網路簡訊與語音通話](/docs/self-hosted/air-gapped-sms-and-calls)）。 | 不會。 |
| `oneuptime_telemetry-wal` | The logs, metrics and traces the app accepted and has not yet written to ClickHouse, each app container's in a folder of its own. It is empty but for the time ClickHouse is away or busy. | That telemetry, though its senders were told it was received. While ClickHouse answers, nothing: the app writes what it accepts to ClickHouse within seconds. | Nothing to restore: Docker makes the volume again at the next `npm start`. A container that starts writes to ClickHouse what the containers that stopped left in it. | No. While ClickHouse does not answer: **ClickHouse** (`clickhouse`). |
| `oneuptime_browser-runner-key` | `probe-1` 和 `browser-runner` 用來互相識別的金鑰，每次啟動時都會重新產生。 | 什麼都不會遺失。 | 沒有需要還原的東西。 | 不會。 |

沒有 Valkey 時，`app` 會把本應由 Valkey 保存的內容放在自己的記憶體中。它在停止時把這些內容寫入 PostgreSQL，因此重新啟動或更新 OneUptime 不會遺失任何內容。如果它被強制終止，或其伺服器發生故障，它正要呼叫的每個人仍會被呼叫：遺失的只是少數計數的最後幾秒，而當時正在登入的人需要重新開始。日後為 OneUptime 配上 Valkey，或再把它關閉時，計數會一起移過去，而不能遺失的內容仍留在 PostgreSQL 中。

`oneuptime` 資料夾中有兩樣東西同樣重要：

- **`config.env`** 保存 `ENCRYPTION_SECRET` 和其他金鑰，除非 OneUptime 從檔案讀取其中某個金鑰（例如 `ENCRYPTION_SECRET_FILE` 指定的檔案）：那個檔案同樣重要。OneUptime 不會在以另一個 `ENCRYPTION_SECRET` 加密的資料庫上啟動，它的日誌和 `npm run doctor` 會說明原因。在 OneUptime 開始檢查金鑰之前的資料庫上，它會啟動，但它儲存的認證資訊會被讀成空白、密碼登入會失敗，而 **OneUptime 健康狀態** 會列出 **加密金鑰**（`encryption-secret-mismatch`）。請參閱 [密鑰](/docs/self-hosted/secrets)。
- **`Backups`** 保存 `npm run backup` 產生的備份。磁碟故障時，備份會隨之遺失，除非它們已複製到伺服器以外。

### Kubernetes 上的磁碟區

chart 把每個資料存放區保存在一個 PersistentVolumeClaim 上，其中 `<release>` 是你的發行名稱。`kubectl get pvc -n <namespace>` 會列出它們。

| 磁碟區 | 保存的內容 | 失去它的代價 | 如何復原 | OneUptime 會通知你嗎？ |
| --- | --- | --- | --- | --- |
| `data-<release>-postgresql-0` | 內建的 PostgreSQL：你設定的一切，與 Docker Compose 上相同。 | 一切。OneUptime 會以沒有任何帳號的新伺服器重新開始。 | 還原最近一次備份：你的雲端的磁碟區快照、傾印（請參閱 [從傾印還原內建的 PostgreSQL](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-built-in-postgresql-from-a-dump)），或 Enterprise Edition 的備份（請參閱 [還原備份](/docs/installation/backups#還原備份)）。 | 不會，與 Docker Compose 上相同。PostgreSQL 沒有回應期間：**PostgreSQL**（`postgres`）。 |
| `data-<release>-clickhouse-shard0-0` | 內建的 ClickHouse：遙測資料，以及其 Keeper 對資料表的紀錄。 | 遙測資料的歷史。 | 還原 ClickHouse 備份：Enterprise Edition 的備份，或 ClickHouse 自己的備份（請參閱 [在 Kubernetes 上還原 ClickHouse](/docs/installation/move#在-kubernetes-上還原-clickhouse)）。或者從空的資料表開始，migrate Job 會在下一次 `helm upgrade` 時建立它們。 | 不會。ClickHouse 沒有回應期間：**ClickHouse**（`clickhouse`）。它的磁碟快滿時：**ClickHouse 磁碟**（`clickhouse-disk`）。 |
| `data-<release>-valkey-0` | 僅在設定 `valkey.master.persistence.enabled` 時：OneUptime 的快取。 | 最多只有速率限制等計數器：等待執行的工作，以及其他一切不能遺失的內容，都存放在 PostgreSQL 中。 | 沒有需要還原的東西。 | 不會。它沒有回應期間：**Valkey**（`valkey`）。 |
| `<release>-postgresql-cnpg-1`、`-2`、`-3` | 使用 CloudNativePG 時：每個執行個體各一份 PostgreSQL 副本。 | 一個：沒有損失，因為其他副本保存著相同的資料。失去主要執行個體的磁碟區，可能會遺失備援執行個體尚未收到的最後幾筆寫入。全部：一切。 | 一個：CloudNativePG 會從其他執行個體重新建立該執行個體。全部：還原磁碟區快照（請參閱 [從磁碟區快照還原 CloudNativePG 叢集](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-cloudnativepg-cluster-from-a-volume-snapshot)）。 | 不會。PostgreSQL 沒有回應期間：**PostgreSQL**（`postgres`）。 |
| `data-volume-template-chi-…`，每個 ClickHouse 副本一個 | 使用 Altinity operator 時：每個副本各一份遙測資料。 | 一個：只要另一個副本保存著相同的資料，就沒有損失。全部：遙測資料的歷史。 | 一個：副本在新的磁碟區上執行之後，請在 **OneUptime 健康狀態 > ClickHouse** 確認它已趕上進度。全部：與內建的 ClickHouse 相同。 | **OneUptime 健康狀態 > ClickHouse** 會列出落後或遺失的副本（Enterprise Edition）。 |
| `data-<release>-clickhouse-keeper-0`、`-1`、`-2` | 使用 Altinity operator 時：ClickHouse Keeper，保存複寫資料表的紀錄。 | 一個：沒有損失，因為另外兩個仍然一致。超過一個：ClickHouse 的資料表可能變成唯讀，新的遙測資料不會被儲存。 | 一個：新的 Keeper 會從另外兩個趕上進度。超過一個：Keeper 執行之後，對每個唯讀的資料表執行 [`SYSTEM RESTORE REPLICA`](https://clickhouse.com/docs/sql-reference/statements/system#restore-replica)。 | **OneUptime 健康狀態 > ClickHouse** 會顯示唯讀的副本和 Keeper 連線（Enterprise Edition）。 |

金鑰不在磁碟區上：chart 把它們保存在 `<release>-secrets` Secret 中，除非你在 values 中設定了它們。`helm uninstall` 會保留該 Secret 和磁碟區，而刪除命名空間會把兩者都刪除。請在叢集之外保存一份金鑰：請參閱 [保管你的金鑰](/docs/installation/kubernetes#保管你的金鑰)。

The telemetry the app's and the ingest's pods accepted and have not yet written to ClickHouse is on no volume either: a Deployment's pods keep no disk. As a pod stops while ClickHouse is away, it hands those rows to another pod of its Deployment, which keeps them in its own log and writes them to ClickHouse once it can. A pod that stops with no other running, or that is stopped before it is done, loses them.

## 備份可能遺失多少

還原會帶回備份建立的那一刻，並遺失之後寫入的內容：兩次備份之間的時間，就是你可能遺失的量，也就是你的復原點。還原需要多久，也就是你的復原時間，取決於資料的大小和你的磁碟。

| 備份方式 | 復原點：還原可能遺失的內容 | 復原時間（參考） |
| --- | --- | --- |
| `npm run backup`，每晚執行（Docker Compose） | 最多一天：它在這台伺服器時間的 03:00 執行（`BACKUP_AT`）。只備份 PostgreSQL，除非你也備份 ClickHouse。伺服器遺失時，只剩下已複製到伺服器以外的備份。 | 複製回來的時間、PostgreSQL 的還原時間（見下文），以及停止並重新啟動 OneUptime 的幾分鐘。 |
| Enterprise Edition 的備份 | 最多為兩次備份之間的時間，從一小時到一週（**頻率**），再加上一次備份所需的時間。 | 從你的儲存空間下載備份的時間、PostgreSQL 的還原時間（見下文），以及 ClickHouse 的還原時間（會把備份複製回來）。 |
| CloudNativePG 的磁碟區快照（Kubernetes） | 最多為兩次快照之間的時間：使用 [備份你的資料](/docs/installation/kubernetes#備份你的資料) 中的排程時為一天。只有 PostgreSQL。 | 通常幾分鐘，與大小無關：新叢集的磁碟區是從快照建立的。 |
| 你的雲端的磁碟區快照 | 最多為兩次快照之間的時間。 | 通常幾分鐘，與大小無關：每個磁碟區都是從其快照建立的。 |
| 手動建立的 chart 內建 PostgreSQL 傾印 | 上次建立傾印以來的一切。 | 複製回來的時間、PostgreSQL 的還原時間（見下文），以及停止並重新啟動 OneUptime 的時間。 |

作為參考：以 `npm run restore` 的執行方式，用單一工作執行 `pg_restore`，在使用 SSD 儲存空間和 PostgreSQL 15 的繁忙雲端伺服器上，OneUptime 的 1,200 個資料表和 4,900 個索引（沒有資料列）花了一分半鐘，而一個有三個索引的 2.5 GB 資料表（370 MB 的傾印）花了一分鐘。因此請預估幾分鐘，再加上每 GB 資料庫約半分鐘。索引多的資料表和較慢的磁碟需要更久。在某些雲端上，從快照建立的磁碟區一開始讀取得很慢，直到其資料從快照中取回為止。你自己的數字來自演練：請參閱 [演練還原](#演練還原)。

### 沒有時間點復原

OneUptime 的任何版別都沒有時間點復原。上述每種方式都只能帶回備份或快照建立的那一刻，絕不能帶回兩者之間的某個時刻。若要把 PostgreSQL 還原到任意時刻，必須在寫入時就封存它的預寫式日誌，而 OneUptime 不會設定這一點：

- **你自己的 PostgreSQL**，搭配 [pgBackRest](https://pgbackrest.org) 或 [WAL-G](https://github.com/wal-g/wal-g)，把預寫式日誌封存到伺服器以外的儲存空間。
- **代管的 PostgreSQL**，例如 Amazon RDS、Google Cloud SQL 或 Azure Database for PostgreSQL，它會依你選擇的天數保留時間點復原。請參閱 [移到代管的 PostgreSQL](/docs/installation/move#移到代管的-postgresql)。
- **搭配 [Barman Cloud 外掛程式](https://cloudnative-pg.io/plugin-barman-cloud/) 的 CloudNativePG**，它會把預寫式日誌封存到物件儲存空間。chart 不會設定它。

ClickHouse 也沒有時間點復原：ClickHouse 備份就是它建立的那一刻。

### PostgreSQL 和 ClickHouse 是在不同時刻備份的

`npm run backup` 和 Enterprise Edition 會先備份 PostgreSQL，再備份 ClickHouse。PostgreSQL 備份是其傾印開始的那一刻。ClickHouse 備份在傾印完成後才開始，每個資料表都是 ClickHouse 讀取它時的狀態。因此 ClickHouse 會多保存一點：傾印期間那幾分鐘的遙測資料和監測器日誌，以上述 2.5 GB 的資料表來說是半分鐘。兩個磁碟區的快照相隔多久，取決於它們各自建立的時刻，除非你的儲存空間同時建立它們。Docker Compose 通常把兩個磁碟區放在同一顆磁碟上，而該磁碟的快照會在同一時刻擷取兩者。

一起還原時，兩者仍能互相搭配運作：那幾分鐘的遙測資料可能會指向還原後的 PostgreSQL 中沒有的監測器、事件或服務。如果只還原 PostgreSQL，ClickHouse 會保留備份之後寫入的遙測資料，其中可能有已不存在的監測器和服務。

## 演練還原

在備份被還原之前，你無法知道它能否還原。請在不會取代任何東西的地方還原一份備份，檢查其內容並計時：這段時間就是你的復原時間的大部分。請在備份開始執行後、每次主要版本升級後，以及每隔幾個月演練一次。

### 在 Docker Compose 上演練

`npm run restore` 會還原到另一個名稱的資料庫中，而 OneUptime 繼續在自己的資料庫上執行。請不要加上 `--with-clickhouse`，否則會取代 ClickHouse 的資料表。在兩次演練之間，`npm run backup -- --verify`（或 `config.env` 中的 `BACKUP_VERIFY=weekly`）會把傾印還原到臨時的 PostgreSQL 中，並說明它能否還原：請參閱 [檢查備份能否還原](/docs/installation/docker-compose#檢查備份能否還原)。

:::steps
#### 讓還原指向一個臨時資料庫

在 `config.env` 中，把 `DATABASE_RESTORE_NAME` 設為一個不存在的資料庫：

```bash title="config.env"
DATABASE_RESTORE_NAME=oneuptimedb_rehearsal
```

#### 把最新的備份還原到其中

```bash
time npm run restore
```

在它詢問之前，請確認它指出的目標資料庫是 `oneuptimedb_rehearsal`。它會檢查 `config.env` 中的 `ENCRYPTION_SECRET` 是否就是建立備份時所用的金鑰（設定了 `ENCRYPTION_SECRET_FILE` 時，它無法檢查，並會說明這一點），把備份還原到 `oneuptimedb_rehearsal`，並讓 OneUptime 保持執行。若要演練已移出伺服器的那份副本，請先把它放進 `Backups` 資料夾並指定它的名稱：`npm run restore -- db-<date>T<time>Z-v<version>.backup`。

#### 檢查臨時資料庫的內容

```bash
echo 'SELECT (SELECT count(*) FROM "User") AS users, (SELECT count(*) FROM "Project") AS projects, (SELECT count(*) FROM "Monitor") AS monitors' | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d oneuptimedb_rehearsal'
```

這些數量是建立備份當天的數量。

#### 刪除臨時資料庫

```bash
echo 'DROP DATABASE "oneuptimedb_rehearsal"' | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d postgres'
```

然後把 `config.env` 中的 `DATABASE_RESTORE_NAME` 設回 `oneuptimedb`，或者如果你變更過 `DATABASE_NAME`，就設回它。
:::

每年演練一次失去整台伺服器的情況：在另一台伺服器上，只用你保存在伺服器以外的東西，依照 [從 Docker Compose 到 Docker Compose](/docs/installation/move#從-docker-compose-到-docker-compose) 進行。

### 演練 Enterprise Edition 的備份

請在預備環境的安裝上演練，絕不要在正式環境上演練：還原會取代它所執行之安裝的資料。預備環境的安裝從專屬的儲存空間還原備份，因此會保留自己的備份設定，絕不會備份到你的正式環境儲存空間。在兩次演練之間，每週的 [還原演練](/docs/installation/backups#還原演練) 會把最新的備份還原到線上資料庫旁邊的臨時資料庫中，而伺服器初始設定會顯示上一次通過的時間。

:::steps
#### 把備份複製到專屬的儲存空間

在正式環境中選一份備份，例如 **設定 → 備份** 中最新的那一份，把它的資料夾 `oneuptime/backups/<backup>/` 連同其中的所有內容，從你的目的地複製到一個不作其他用途的儲存貯體或容器中，路徑保持相同。預備環境的安裝之後就會在那裡讀取和寫入，絕不會動到你的正式環境備份。

#### 安裝預備環境的 OneUptime

在另一台伺服器或叢集上，以建立該備份的版本或更新的版本安裝 Enterprise Edition，並使用正式環境的 `ENCRYPTION_SECRET`（請參閱 [搬移 OneUptime](/docs/installation/move)）。還原不需要授權，因此試用期間的新安裝也能還原。

#### 在預備環境上還原備份

在預備環境的 **設定 → 備份** 中，把專屬的儲存貯體設為目的地。備份會列在那裡：依照 [還原備份](/docs/installation/backups#還原備份) 的說明還原它，並記下所需的時間。

#### 檢查預備環境，然後移除它

用正式環境的帳號登入，找到你的監測器，並開啟 **OneUptime 健康狀態**：它沒有列出 **加密金鑰** 的發現。還原保留了預備環境安裝自己的備份設定，因此它從未備份到你的正式環境儲存空間。請解除安裝它，並刪除它的儲存貯體。
:::

### 在 Kubernetes 上演練

- **內建的 PostgreSQL：** 把傾印還原到 OneUptime 資料庫旁邊的一個新資料庫中，OneUptime 會繼續執行：執行 [從傾印還原內建的 PostgreSQL](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-built-in-postgresql-from-a-dump) 的第 2 和第 3 步，檢查資料列，然後刪除新的資料庫。
- **CloudNativePG：** 把磁碟區快照還原到 OneUptime 叢集旁邊的一個專屬叢集中：執行 [從磁碟區快照還原 CloudNativePG 叢集](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-cloudnativepg-cluster-from-a-volume-snapshot) 的第 1 和第 2 步，把它的資料與 OneUptime 的資料比對，然後刪除該叢集：`kubectl delete cluster <release>-postgresql-check -n <namespace>`。

## 把這些保存在伺服器以外

伺服器自己磁碟上的副本會隨那顆磁碟一起遺失。請把這些保存在其他地方，例如另一個區域或另一個雲端帳戶：

- **備份。** 在 Docker Compose 上，`BACKUP_OFFSITE_DESTINATION` 會把每個備份複製到伺服器以外：請參閱 [把備份複製到伺服器以外](/docs/installation/docker-compose#把備份複製到伺服器以外)。Enterprise Edition 會把備份寫入你選擇的儲存空間：請選擇不在同一台伺服器或叢集上的儲存空間。在雲端允許的情況下，把雲端快照保存在另一個區域或帳戶中。
- **金鑰。** 在 Docker Compose 上是 `config.env`：`BACKUP_OFFSITE_INCLUDE_CONFIG=true` 會把它複製到每個備份旁邊，並以你保存在其他地方（例如密碼管理器）的密語加密。OneUptime 從檔案讀取的金鑰（請參閱 [從檔案讀取密鑰](/docs/self-hosted/hardening#從檔案讀取密鑰)）不在該副本中：請一併保存該檔案。在 Kubernetes 上是你的 values 和 `<release>-secrets` Secret：請參閱 [複製 values 和金鑰](/docs/installation/move#複製-values-和金鑰)。沒有 `ENCRYPTION_SECRET`，OneUptime 不會在還原的資料庫上啟動。
- **備份目的地。** 在 Enterprise Edition 上，是儲存貯體、它的區域或端點，以及能讀取它的金鑰。OneUptime 把它們儲存在備份所還原的資料庫中，因此新安裝需要從其他地方取得它們，才能找到備份。
- **授權。** 請保存你的授權金鑰：還原的資料庫會帶回其授權，而新的空白資料庫需要金鑰才能啟用。離線授權權杖只在簽發它的安裝上有效。請參閱 [授權](/docs/self-hosted/enterprise#授權)。

### Offline Enterprise license continuity during DR

An Enterprise installation's `instanceId` lives in PostgreSQL (`GlobalConfig`), and every signed offline license token is bound to that `instanceId`:

- Cold restore (PostgreSQL backup or snapshot): restoring PostgreSQL onto a replacement server or cluster restores the original `instanceId`. The production offline license token (whether restored in PostgreSQL or mounted via `enterpriseLicense.offlineToken.existingSecret` / `ENTERPRISE_LICENSE_TOKEN_FILE`) stays valid immediately after restore.
- Warm standby (separate empty PostgreSQL database): a standby initialized from scratch generates a different `instanceId`. Give a warm standby its own offline token if it runs before failover, or point it at a replicated/restored copy of production PostgreSQL so it inherits production's `instanceId` on promotion.
- See [Declarative GitOps offline licensing](/docs/self-hosted/enterprise#declarative-gitops-offline-licensing) for Kubernetes Secret rotation and non-production tokens.

## 何時開啟 VALKEY_APPEND_ONLY

很少需要，而且只在執行 Valkey 的地方才有用：Kubernetes，或 `COMPOSE_PROFILES` 中有 `ha` 的 Docker Compose。沒有 Valkey 時，這個設定不起任何作用。Valkey 存放 OneUptime 的快取，以及存在時間很短的計數器和鎖定。預設情況下，它不會在磁碟上保存任何內容，因此伺服器重新開機、映像檔更新或當機造成的重新啟動會清空它，OneUptime 會在運作中重新填入。等待執行的工作存放在 PostgreSQL 中，所以一個也不會遺失。

如果希望計數器（例如速率限制的計數器）在重新啟動後保留，請啟用它。使用 Docker Compose 時，在 `config.env` 中設定它，然後執行 `npm start`：

```bash title="config.env"
VALKEY_APPEND_ONLY=yes
```

此後 Valkey 會在其磁碟區寫入一個僅附加檔案，最多落後一秒。該檔案占用的磁碟空間最多約為 `VALKEY_MAX_MEMORY`，重寫該檔案時建立的副本還會占用記憶體。在 Kubernetes 上，`valkey.master.persistence.enabled: true` 的作用相同。

當 Valkey 無法寫入它的檔案時，**OneUptime 健康狀態** 會列出 **Valkey 持久化**（`valkey-persistence-failed`）。

## 後續步驟

:::cards
- [備份與還原](/docs/installation/docker-compose#備份與還原): Docker Compose 上的 `npm run backup` 和 `npm run restore`。
- [備份](/docs/installation/backups): Enterprise Edition 依排程備份到你自己的儲存空間。
- [搬移 OneUptime](/docs/installation/move): 在新伺服器或叢集上還原安裝。
:::
