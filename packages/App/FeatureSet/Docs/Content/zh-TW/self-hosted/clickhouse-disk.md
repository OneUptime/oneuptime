# ClickHouse 磁碟

ClickHouse 保存伺服器的所有遙測資料：日誌、指標、追蹤、例外和效能剖析。當它的某顆磁碟滿了，ClickHouse 就會停止儲存遙測資料。OneUptime 每五分鐘檢查一次每顆 ClickHouse 磁碟，並在磁碟滿之前通知主要管理員。

:::cards
- [你會收到的通知](#你會收到的通知): 先是一封電子郵件，然後是一則故障通知。
- [磁碟何時會滿](#磁碟何時會滿): 預測，以及每顆磁碟最近 30 天的狀況。
- [變更或關閉通知](#變更或關閉通知): ClickHouse 頁面上的一個開關。
- [給 ClickHouse 更多空間](#給-clickhouse-更多空間): 更大的磁碟，或更少的遙測資料。
- [自動清除](#自動清除): 刪除最舊的遙測資料以騰出空間。
- [從你的設定檔設定它們](#從你的設定檔設定它們): 為新伺服器使用 Helm values 或 `config.env`。
- [當 ClickHouse 拒絕遙測資料時](#當-clickhouse-拒絕遙測資料時): 唯讀資料表，以及 Keeper。
- [超過保留期的遙測資料](#超過保留期的遙測資料): ClickHouse 早該刪除的資料，以及如何釋出它占用的空間。
:::

## 你會收到的通知

以使用率最高的磁碟為準：在叢集上，就是任何分片或副本中使用率最高的磁碟。預測會在 14 天內滿的磁碟也算在內，無論它目前有多滿：請參閱 [磁碟何時會滿](#磁碟何時會滿)。

| 磁碟使用率 | 會發生什麼 |
| --- | --- |
| 80%，即通知閾值 | **OneUptime 健康狀態 > 容量** 會把 **ClickHouse 磁碟** 顯示為接近上限，並附上給它更多空間的設定。每位主要管理員都會收到一封電子郵件。 |
| 預測會在 14 天內滿 | 與達到閾值時相同。電子郵件會說明磁碟何時會滿。 |
| 預測會在 3 天內滿 | 每位主要管理員都會收到第二封電子郵件，標示為嚴重。 |
| 90% | 每位主要管理員都會收到第二封電子郵件（標示為嚴重），以及透過推播和簡訊傳送的故障通知，經由 Admin Dashboard 中 **OneUptime 健康狀態 > 故障通知** 下選擇的管道傳送。 |
| 比閾值低 5 個百分點（75%） | 恢復正常。下次磁碟再滿時，你會再次收到通知。 |
| 發出故障通知後降到 85% 以下 | 一則故障通知會說明磁碟又有空間了。 |

每封電子郵件只會寄出一次。說明磁碟又有空間了的故障通知會在 5 分鐘內發出，其他故障通知最多每小時發出一次。

每台伺服器都開啟了這項功能，無論是新安裝的還是升級的。從關閉它的版本升級的伺服器會把它開啟：請參閱 [升級](/docs/installation/upgrading#18-中的其他變更)。

## 磁碟何時會滿

OneUptime 根據 ClickHouse 已知的資訊預測每顆 ClickHouse 磁碟何時會滿：最近七個完整日中，一天的遙測資料在磁碟上占用多少空間，以及一天的資料在被保留期刪除之前會留存多久。因此，一顆仍在增長、但最終會停在保留期所保留之量的磁碟，不會被說成會滿：保留 15 天的遙測資料，在第一天的資料被刪除之後，就不會再讓磁碟增長。這項預測只涵蓋遙測資料。磁碟上增加的其他內容，例如使用 Docker Compose 時的 PostgreSQL、映像檔和備份，會計入磁碟的使用率，因此也會反映在 80% 和 90% 的電子郵件中。

- **OneUptime 健康狀態 > 容量** 和 **OneUptime 健康狀態 > ClickHouse** 會顯示每顆磁碟最近 30 天的狀況，並說明它何時會滿，例如「以每天 40 GB 的速度，它大約 5 天後會填滿」，或它的遙測資料增加到多少為止，例如「遙測資料達到保留期後就不再增加。如果磁碟上沒有其他內容增加，屆時磁碟約會用掉 500 GB 中的 480 GB」。
- **OneUptime 健康狀態 > 容量** 的 **容量規劃** 下會說明磁碟是否容納得下其資料穩定量再多一半，以及容納得下的大小：在 Kubernetes 上附有設定它的 `helm upgrade`，在 Docker Compose 上則是伺服器磁碟要擴充到的大小。
- 預測會在 14 天內滿的磁碟，無論目前有多滿，都算接近上限：每位主要管理員都會收到說明磁碟何時會滿的電子郵件，而 OneUptime 健康狀態會顯示一則附有日期的 **ClickHouse 磁碟** 發現。在 3 天內會滿時，他們會收到第二封電子郵件（標示為嚴重），而該發現會成為需要修正的問題。透過推播和簡訊傳送的故障通知仍然在使用率達到 90% 時發出。
- 新伺服器會說明目前還沒有足夠的歷史資料：預測需要磁碟上有三天的遙測資料。
- 無法讀取 ClickHouse 的 parts 時（例如在沒有回應的節點上），預測會改為讀取磁碟自己的樣本：最近兩週內每天之間變化量的中位數。
- 保存著 ClickHouse 早該刪除之遙測資料的資料表，會被預測為保留全部資料，因為它的保留期沒有被套用：請參閱 [超過保留期的遙測資料](#超過保留期的遙測資料)。

OneUptime 每小時為每顆磁碟以及容量頁面上的其他每項上限保存一個樣本，保留 400 天。worker 會刪除較舊的樣本。

若要給快滿的磁碟更多空間，在 Kubernetes 上請調高 `clickhouse.persistence.size`（使用 Altinity operator 時為 `clickhouseOperator.altinity.persistence.size`），然後執行 `helm upgrade`。在 Docker Compose 上，請擴大它所執行之伺服器的磁碟。或者保留較少的遙測資料：請參閱 [給 ClickHouse 更多空間](#給-clickhouse-更多空間)。

## 變更或關閉通知

:::steps
### 開啟 ClickHouse 頁面
在 Admin Dashboard 中，開啟 **OneUptime 健康狀態**，然後開啟 **ClickHouse**。

### 編輯容量原則
選擇 **編輯容量原則**。關閉 **容量過高時通知**，或變更 **通知閾值（%）**，然後儲存。
:::

- 關閉後，不會再寄出任何關於 ClickHouse 磁碟的電子郵件或故障通知。**OneUptime 健康狀態 > 容量** 仍會顯示它有多滿。
- 閾值高於 90% 時，第二封電子郵件和故障通知會改為在達到閾值時發出。

## 給 ClickHouse 更多空間

| 安裝方式 | 該怎麼做 |
| --- | --- |
| Kubernetes（Helm） | 調高 `clickhouse.persistence.size`（使用 Altinity operator 時為 `clickhouseOperator.altinity.persistence.size`），然後執行 `helm upgrade`。當儲存類別允許時，chart 會就地擴大磁碟區。 |
| Docker Compose | 擴大執行 Docker Compose 之伺服器的磁碟。ClickHouse 把資料保存在該磁碟上的 `clickhouse` 磁碟區中。 |
| 任何安裝方式 | 保留較少的遙測資料：在 **專案設定 > 遙測與 APM > 資料保留** 下調低它的保留期。請參閱 [資料保留](/docs/telemetry/data-retention)。 |

## 自動清除

除非你在 ClickHouse 頁面上開啟，否則自動清除是關閉的。

開啟後，一旦某顆磁碟達到清除觸發值（除非變更，否則為 90%），OneUptime 就會永久刪除整個叢集中最舊的遙測分割區，直到每顆磁碟都回到清除目標值（除非變更，否則為 80%）。除非你有備份，否則被刪除的遙測資料無法復原。

每次清除都會記錄在 **OneUptime 健康狀態 > 健康狀態記錄** 中，並說明使用率最高的磁碟上已使用空間中有多少是遙測資料。如果大部分是其他內容，例如使用 Docker Compose 時 PostgreSQL、映像檔和備份都在同一顆磁碟上，清除可能永遠達不到目標值：請[將 OneUptime 的資料放在專屬磁碟上](/docs/installation/docker-compose#將-oneuptime-的資料放在專屬磁碟上)，或用 `npm run cleanup` 移除舊版本的映像檔。

## 從你的設定檔設定它們

以 Helm 或 Docker Compose 安裝的伺服器，可以在啟動時就已完成這些設定。請在 Helm chart 的 `clickhouseCapacity` values 中設定它們，Docker Compose 則在 `config.env` 中設定：

```yaml
clickhouseCapacity:
  notifications:
    thresholdPercent: 75
  pruning:
    enabled: true
    thresholdPercent: 90
    targetPercent: 80
```

| Helm 值 | `config.env` | 可接受的值 |
| --- | --- | --- |
| `notifications.enabled` | `CLICKHOUSE_CAPACITY_NOTIFICATION_ENABLED` | `true` 或 `false`。除非為 `false`，否則開啟 |
| `notifications.thresholdPercent` | `CLICKHOUSE_CAPACITY_NOTIFICATION_THRESHOLD_PERCENT` | 1 到 100 的整數百分比。未設定時為 80 |
| `pruning.enabled` | `CLICKHOUSE_DATA_PRUNING_ENABLED` | `true` 或 `false`。除非為 `true`，否則關閉 |
| `pruning.thresholdPercent` | `CLICKHOUSE_DATA_PRUNING_THRESHOLD_PERCENT` | 1 到 100 的整數百分比。未設定時為 90 |
| `pruning.targetPercent` | `CLICKHOUSE_DATA_PRUNING_TARGET_PERCENT` | 1 到 100 的整數百分比，須低於觸發值。未設定時為 80 |

- 它們只在伺服器是新的時候讀取一次。之後由 ClickHouse 頁面保存這些設定，並顯示目前生效的設定。
- 之後在設定檔中變更的值不會被套用。請在頁面上變更。
- 每個值都會像在頁面上一樣受到檢查。會被拒絕的值（例如高於觸發值的目標值）會被略過，伺服器的日誌會說明原因。其他值仍會被設定。
- 將值留空即可保留 OneUptime 的預設值。

## 當 ClickHouse 拒絕遙測資料時

OneUptime 用來保存遙測資料的每個 ClickHouse 資料表都是複寫的，並由 ClickHouse Keeper 協調，在單一伺服器上也是如此。在單一伺服器上，Keeper 在 ClickHouse 內部執行，並把它的日誌保存在 ClickHouse 的磁碟上，因此磁碟滿了可能會讓 Keeper 停止。失去 Keeper 工作階段的資料表會變成唯讀，而 ClickHouse 雖然仍有回應，卻會拒絕寫入該資料表的每一筆資料。OneUptime 健康狀態的總覽和 `npm run doctor` 會說明這一點：

| 發現 | 代表的意思 |
| --- | --- |
| **ClickHouse 拒絕了寫入** | 在最近 10 分鐘內 ClickHouse 拒絕了遙測資料，並說明原因：`NOT_ENOUGH_SPACE`（磁碟已滿）、`TABLE_IS_READ_ONLY`、`KEEPER_EXCEPTION` 或 `NO_ZOOKEEPER`（Keeper）、`AUTHENTICATION_FAILED`（它不再接受 OneUptime 的 ClickHouse 密碼）。它還會說明這些遙測資料是由 OneUptime 保留著、待 ClickHouse 接受後儲存，還是沒有被儲存。 |
| **ClickHouse 唯讀資料表** | ClickHouse 保持為唯讀的資料表，依名稱列出。 |
| **ClickHouse Keeper 連線** | ClickHouse 無法連線到 Keeper。 |
| **ClickHouse 分散式寫入** | ClickHouse 為其分片保存、但無法轉送出去的遙測資料，以及所屬的資料表。 |

依你的安裝方式，在 `clickhouse-client` 中執行下面的陳述式，並在 ClickHouse 的日誌中查看錯誤：

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
npm run logs -- clickhouse
```
@tab Kubernetes
```bash
kubectl exec -it my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl logs my-oneuptime-clickhouse-shard0-0 -c clickhouse --tail=200
```

請把 `my-oneuptime` 換成你的發行名稱。使用 Altinity operator 時，`kubectl get pods` 會列出它的 ClickHouse 和 Keeper Pod。
:::

若要讓唯讀資料表恢復：

:::steps
### 給 ClickHouse 空間
如果磁碟已滿，請先 [給 ClickHouse 更多空間](#給-clickhouse-更多空間)。

### 檢查 Keeper
在單一伺服器上，Keeper 就是 ClickHouse 本身：請在 ClickHouse 的日誌中查看 Keeper 的錯誤。使用 Altinity operator 時，請檢查 `<release>-clickhouse-keeper` Pod。

### 重新啟動唯讀資料表
在 `clickhouse-client` 中列出它們，然後逐一重新啟動：

```sql
SELECT database, table FROM system.replicas WHERE is_readonly;
SYSTEM RESTART REPLICA oneuptime.LogItemV3Local;
```

如果 ClickHouse 說某個資料表在 Keeper 中的中繼資料已遺失，請改為對它執行 `SYSTEM RESTORE REPLICA`。
:::

對於為分片保存的遙測資料，請查看它無法轉送出去的原因：

```sql
SELECT database, table, error_count, data_files, last_exception FROM system.distribution_queue WHERE data_files > 0;
```

修正 `last_exception` 指出的問題，例如停機的分片、唯讀資料表或已滿的磁碟。之後 ClickHouse 會自行傳送這些檔案；對該資料表執行 `SYSTEM FLUSH DISTRIBUTED` 會立即傳送它們。

## 超過保留期的遙測資料

ClickHouse 會在背景合併中刪除超過保留期的遙測資料：同一保留期中某一天的資料列，會在其保留期結束後的第一個午夜一起刪除。合併無法在快滿的磁碟上執行，而失敗的 mutation 也可能拖住合併。這時遙測資料會留下來，磁碟也會比保留期設定所允許的更快填滿。

當 ClickHouse 仍保留著至少兩天前就該刪除的遙測資料時，OneUptime 健康狀態會指出這一點，並附上資料表、其分割區和大小。**OneUptime 健康狀態 > ClickHouse** 會以 **超過保留期** 顯示它占用了 ClickHouse 磁碟的多少空間，每個副本的資料都計算在內。

- 只有在每個節點上整個分割區都超過保留期時，它才會被計入。只要在任何分片上，某一天仍保存著仍在保留期內的遙測資料，那一天就不會被計入。
- 它是從每個節點上 ClickHouse 的 parts 讀取的。當某個節點沒有回應時，**超過保留期** 會顯示破折號：此時無法得知。

依你的安裝方式，在 `clickhouse-client` 中執行下面的陳述式：

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
npm run logs -- clickhouse
```
@tab Kubernetes
```bash
kubectl exec -it my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl logs my-oneuptime-clickhouse-shard0-0 -c clickhouse --tail=200
```

請把 `my-oneuptime` 換成你的發行名稱。使用 Altinity operator 時，`kubectl get pods` 會列出它的 ClickHouse 和 Keeper Pod。
:::

若要釋出這些空間：

:::steps
### 讓 ClickHouse 合併
如果磁碟快滿了，請 [給 ClickHouse 更多空間](#給-clickhouse-更多空間)。然後在 `clickhouse-client` 中尋找失敗的 mutation，並修正或終止它：

```sql
SELECT database, table, mutation_id, latest_fail_reason FROM system.mutations WHERE latest_fail_reason != '';
```

### 套用保留期
讓 ClickHouse 從最舊的開始，對 OneUptime 健康狀態指出的每個分割區套用保留期。它會顯示最舊分割區的指令，並帶入你的資料庫和叢集，例如：

```sql
ALTER TABLE oneuptime.LogItemV3Local ON CLUSTER 'oneuptime' MATERIALIZE TTL IN PARTITION ID '20261112';
```

它只會刪除超過保留期的資料列。請在 `system.mutations` 中追蹤它，直到完成為止：

```sql
SELECT database, table, mutation_id, parts_to_do, latest_fail_reason FROM system.mutations WHERE NOT is_done;
```

### 或捨棄分割區
若要立即釋出空間，請改為在每個節點上捨棄該分割區。`max_partition_size_to_drop = 0` 會解除 ClickHouse 防止捨棄超過 50 GB 分割區的保護，僅對這個陳述式有效：

```sql
ALTER TABLE oneuptime.LogItemV3Local ON CLUSTER 'oneuptime' DROP PARTITION ID '20261112' SETTINGS max_partition_size_to_drop = 0;
```
:::

## 後續步驟

:::cards
- [規模與容量規劃](/docs/installation/sizing): ClickHouse 需要多少磁碟空間。
- [資料保留](/docs/telemetry/data-retention): 遙測資料保留多久。
:::
