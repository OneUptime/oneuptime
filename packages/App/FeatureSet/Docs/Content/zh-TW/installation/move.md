# 搬移 OneUptime

把自行託管的 OneUptime 連同它的使用者、監測器、事件、儲存的認證資訊和探測器，搬移到新的 Docker Compose 伺服器、從 Docker Compose 搬到 Kubernetes、搬到新的 Kubernetes 叢集，或從隨附的 PostgreSQL 搬到由你的雲端供應商執行的 PostgreSQL。Each path on this page was run end to end on OneUptime 18.8.0, its scripts and its Helm chart.

:::cards
- [搬移之前](#搬移之前): 每次搬移都遵循的順序，以及原因。
- [從 Docker Compose 到 Docker Compose](#從-docker-compose-到-docker-compose): 在新伺服器上的同一個安裝。
- [從 Docker Compose 到 Kubernetes](#從-docker-compose-到-kubernetes): 從 `config.env` 到 Helm chart。
- [從 Kubernetes 到 Kubernetes](#從-kubernetes-到-kubernetes): 新叢集上的發行。
- [移到代管的 PostgreSQL](#移到代管的-postgresql): 以 Amazon RDS、Cloud SQL 或 Azure Database for PostgreSQL 取代隨附的 PostgreSQL。
- [設定與 chart 值](#設定與-chart-值): 每個 `config.env` 設定會變成 chart 的哪個值。
:::

## 搬移之前

每次搬移都依照相同的步驟和順序：

1. **先處理金鑰。** 在新安裝第一次啟動之前，把舊安裝的 `ENCRYPTION_SECRET` 和其他金鑰交給它。OneUptime 用 `ENCRYPTION_SECRET` 加密它儲存的認證資訊，而且不會在以另一把金鑰加密的資料庫上啟動。PostgreSQL 只在建立資料庫時採用它的密碼，而探測器只有使用自己的金鑰才能保有它的監測器。
2. **兩邊使用相同的版本。** 先更新舊安裝，再在新安裝上安裝該版本。備份也能還原到較新的版本上，但同時搬移和升級，會讓一個問題有兩個可能的原因。
3. **在 OneUptime 停止時備份。** 停止 OneUptime，讓它的資料庫繼續執行，然後備份它們：備份之後就不會再有任何寫入。
4. **還原到空的資料庫中。** 新安裝的資料庫上從未啟動過 OneUptime。
5. **搬移 ClickHouse，或在沒有遙測資料的情況下開始。** ClickHouse 保存你的日誌、追蹤和指標。它自己的 `BACKUP` 和 `RESTORE` 會搬移它們。兩者都略過，新安裝就會在沒有任何遙測資料的情況下開始。
6. **啟動，然後檢查。** 只有當 `ENCRYPTION_SECRET` 是加密其資料時所用的金鑰時，OneUptime 才會啟動。登入、找到你的監測器，並在 Admin Dashboard 中開啟 **OneUptime 健康狀態**：它不會列出任何需要修正的問題。
7. **切換 DNS，並讓你的探測器指向新安裝。** 讓舊安裝保持停止：同一份資料的兩個安裝都會呼叫你的團隊。

在執行 Valkey 的地方（例如 Kubernetes），它保存快取、計數器和鎖定，其中沒有任何東西會搬移。在新安裝依你預期的方式執行幾天之前，請保留舊安裝、它的磁碟區和備份。

在 Enterprise Edition 上，Admin Dashboard 建立的備份可以在新安裝上還原，無論是在 Docker Compose 還是 Kubernetes 上，因此它們也能把安裝從 Docker Compose 搬到 Helm chart：請參閱 [移轉到新伺服器](/docs/installation/backups#移轉到新伺服器)。它的第一步就是本頁的第一步：金鑰。

## 從 Docker Compose 到 Docker Compose

在每個指令所指的伺服器的 `oneuptime` 資料夾中執行該指令。

:::steps
### 把 config.env 複製到新伺服器

在新伺服器上，像 [安裝 OneUptime](/docs/installation/docker-compose#安裝-oneuptime) 那樣複製 release 分支，然後把舊伺服器的 `config.env` 複製到新資料夾中。請把 `you@old-server:oneuptime` 換成你的舊伺服器的位址和資料夾：

```bash
git clone --depth 1 --single-branch --branch release https://github.com/OneUptime/oneuptime.git
scp you@old-server:oneuptime/config.env oneuptime/config.env
chmod 600 oneuptime/config.env
```

先不要執行 `npm start`：第一次啟動會以 `config.env` 中的密碼建立資料庫。讓 `HOST` 保持不變：電子郵件中的連結、狀態頁面、探測器和代理程式都會使用它。OneUptime 從檔案讀取的金鑰（請參閱 [從檔案讀取密鑰](/docs/self-hosted/hardening#從檔案讀取密鑰)）不在 `config.env` 中：請把該檔案和你的 `docker-compose.override.yml` 也複製到相同的路徑。

### 更新舊伺服器

依照 [更新 OneUptime](/docs/installation/docker-compose#更新-oneuptime) 的說明，把舊伺服器更新到最新版本，讓兩邊執行相同的版本：

```bash
git checkout release
npm run update
```

然後確認舊伺服器執行的版本，就是新資料夾中的版本：

```bash
curl -s https://oneuptime.example.com/version
grep '"version"' package.json
```

第一行可以在任何地方以你的位址執行，第二行則在新伺服器的 `oneuptime` 資料夾中執行。

### 停止舊伺服器並備份

在舊伺服器上，停止 OneUptime，單獨啟動 PostgreSQL 和 ClickHouse，然後備份它們：

```bash
npm stop
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres clickhouse
npm run backup -- --clickhouse-native-backup="File('move')"
sh Scripts/Install/WithConfig.sh docker compose cp clickhouse:/var/lib/clickhouse/backups/move ./move-clickhouse
```

`npm run backup` 會把 PostgreSQL 的備份寫入 `Backups/db-<date>T<time>Z-v<version>.backup`，並讓 ClickHouse 把它自己的備份 `move` 寫入其磁碟區。最後一行會把它複製到 `move-clickhouse` 資料夾。ClickHouse 的備份需要兩倍於其資料的空間：在它的磁碟區中，以及在 `move-clickhouse` 中。若要把遙測資料留在原處，請只執行 `npm run backup`，並略過 [在新伺服器上還原 ClickHouse](#在新伺服器上還原-clickhouse)。

然後也停止舊伺服器的資料庫：

```bash
npm stop
```

### 把備份複製到新伺服器

在舊伺服器上執行：

```bash
scp -r Backups/db-<date>T<time>Z-v<version>.backup move-clickhouse you@new-server:oneuptime/
```

### 啟動新伺服器的資料庫

在新伺服器上，單獨啟動 PostgreSQL 和 ClickHouse。PostgreSQL 會以 `config.env` 中的密碼建立資料庫，而該資料庫是空的：

```bash
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres clickhouse
```

### 在新伺服器上還原 ClickHouse

把 ClickHouse 的備份複製到它的磁碟區中，把擁有者設為 ClickHouse，然後還原它：

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse mkdir -p /var/lib/clickhouse/backups
sh Scripts/Install/WithConfig.sh docker compose cp move-clickhouse clickhouse:/var/lib/clickhouse/backups/move
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse chown -R clickhouse:clickhouse /var/lib/clickhouse/backups
echo "RESTORE DATABASE oneuptime FROM File('move')" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T clickhouse clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

最後一行會輸出這次還原的 ID 和 `RESTORED`。`oneuptime` 是 `config.env` 中的 `CLICKHOUSE_DATABASE`：如果你變更過它，請換成你的值。ClickHouse 要在 PostgreSQL 之前還原，因為 PostgreSQL 還原後，OneUptime 就會隨下面的 `npm start` 啟動。

### 在新伺服器上還原 PostgreSQL

```bash
npm run restore -- --no-safety-backup ./db-<date>T<time>Z-v<version>.backup
npm start
```

`npm run restore` 會檢查 `ENCRYPTION_SECRET` 是否就是加密備份時所用的金鑰，如果不是就會停止。它會把備份還原到新的資料庫中，把它更新到這個版本，並用它取代空的資料庫。`--no-safety-backup` 會略過對空資料庫的備份。OneUptime 原本沒有在執行，因此還原會把啟動它的工作留給 `npm start`，它最後會顯示 **OneUptime is up!** 關於還原在每個步驟做了什麼，請參閱 [備份與還原](/docs/installation/docker-compose#備份與還原)。

### 檢查新伺服器

OneUptime 已經啟動，因此 `ENCRYPTION_SECRET` 就是加密你資料時所用的金鑰：OneUptime 不會在以另一把金鑰加密的資料庫上啟動。用舊伺服器的帳號登入，找到你的專案、監測器和事件。在 Admin Dashboard 中，**OneUptime 健康狀態** 不會列出任何需要修正的問題。然後在兩台伺服器上刪除 ClickHouse 備份的副本：

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse rm -rf /var/lib/clickhouse/backups/move
rm -rf move-clickhouse
```

在舊伺服器上，`move` 位於 `clickhouse` 磁碟區中，在你刪除該磁碟區之前會一直保持原樣。

### 讓 DNS 指向新伺服器

讓 `HOST` 的 DNS 記錄指向新伺服器。它的探測器和 Runner 以舊的金鑰執行，因此它們就是舊伺服器的探測器和 Runner，連同監測器在內。你在其他地方執行的探測器、代理程式和收集器會連線到 `HOST`，並跟隨 DNS 記錄。在新伺服器依你預期的方式執行幾天之前，請讓舊伺服器保持停止，並保留它的磁碟區。
:::

## 從 Docker Compose 到 Kubernetes

`npm run export-helm-values` 會把 `config.env` 轉換成 Helm chart 的 values，而資料則以備份的形式搬移。請先在你執行 `helm` 和 `kubectl` 的電腦上設定這些：

```bash
RELEASE=my-oneuptime     # the release to install
NAMESPACE=oneuptime      # and its namespace
```

:::steps
### 把 config.env 匯出為 Helm values

在 Docker Compose 伺服器的 `oneuptime` 資料夾中：

```bash
npm run export-helm-values
```

它會寫出 `oneuptime-values.yaml`：其中包含 `config.env` 相對於 `config.example.env` 變更過的每個設定所對應的 chart 值，而且一定包含位址、`ENCRYPTION_SECRET`、`ONEUPTIME_SECRET`、探測器和 Runner 的金鑰，以及資料庫密碼。OneUptime 會讀取、但 chart 沒有對應值的設定會放進 `extraEnv`。它會印出每個設定變成的值，並列出它沒有帶過去的每個設定及原因：請閱讀這份清單。這個檔案保存著你的金鑰，因此請像保護 `config.env` 一樣妥善保管它。把它複製到你執行 `helm` 的電腦上。

仍停留在舊版 `config.example.env` 所附預設值上的設定（例如 `VAPID_SUBJECT=mailto:support@oneuptime.com`）並不是你選的。如果 `npm run update` 會自行變更這個預設值，匯出會把該設定交給 chart 的預設值。如果 `npm run update` 把決定留給你，匯出會把它帶過去。無論哪種情況，匯出都會列出該設定並說明原因。`ONEUPTIME_KEEP_OLD_DEFAULTS` 中列出的設定會當作你的設定帶過去。

由 `DATABASE_HOST`、`CLICKHOUSE_HOST` 或 `VALKEY_HOST` 指定的你自己的 PostgreSQL、ClickHouse 或 Valkey，會放進 `externalPostgres`、`externalClickhouse` 或 `externalValkey`，而 chart 自己的那一個會被關閉。你的資料已經在那裡：請略過下面對它的備份和還原。

### 安裝相同版本的 chart

找出 Docker Compose 伺服器執行的版本，然後安裝該版本的 chart，並暫時關閉 OneUptime 自己的 Pod：`deployment.disableDeployments` 只會啟動 PostgreSQL、ClickHouse 和 Valkey。

```bash
curl -s https://oneuptime.example.com/version
VERSION=18.8.0           # the version it answered
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install $RELEASE oneuptime/oneuptime -n $NAMESPACE --create-namespace --version $VERSION \
  -f oneuptime-values.yaml --set deployment.disableDeployments=true
```

用 `-f values.yaml` 加上叢集需要、而 Docker Compose 不需要的設定，例如它的 ingress：請參閱 [安裝 chart](/docs/installation/kubernetes#安裝-chart)。等到 `kubectl get pods -n $NAMESPACE` 顯示 PostgreSQL、ClickHouse 和 Valkey 的 Pod 為 `Running`。

### 停止 Docker Compose 並備份

在 Docker Compose 伺服器上，停止 OneUptime，單獨啟動 PostgreSQL 和 ClickHouse，然後備份它們：

```bash
npm stop
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres clickhouse
npm run backup -- --clickhouse-native-backup="File('move')"
sh Scripts/Install/WithConfig.sh docker compose cp clickhouse:/var/lib/clickhouse/backups/move ./move-clickhouse
npm stop
```

把 `Backups/db-<date>T<time>Z-v<version>.backup` 和 `move-clickhouse` 資料夾複製到你執行 `kubectl` 的電腦上。若要把遙測資料留在原處，請只執行 `npm run backup`，並略過 [在 Kubernetes 上還原 ClickHouse](#在-kubernetes-上還原-clickhouse)。

### 在 Kubernetes 上還原 PostgreSQL

把備份複製到 PostgreSQL Pod 中，並確認資料庫是空的：

```bash
DUMP=db-<date>T<time>Z-v<version>.backup
POD=$RELEASE-postgresql-0
kubectl cp --retries=5 -c postgresql ./$DUMP $NAMESPACE/$POD:/var/lib/postgresql/data/$DUMP
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  psql -U postgres -d oneuptimedb -Atc "SELECT count(*) FROM pg_tables WHERE schemaname = 'public'"
```

它會印出 `0`：OneUptime 尚未在它上面啟動。以 `npm run restore` 使用的旗標把備份還原到其中，然後刪除副本：

```bash
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  pg_restore -U postgres -d oneuptimedb --no-owner --no-acl --no-comments \
    --no-publications --no-subscriptions --no-security-labels --exit-on-error \
    /var/lib/postgresql/data/$DUMP
kubectl exec -n $NAMESPACE $POD -c postgresql -- rm /var/lib/postgresql/data/$DUMP
```

`oneuptimedb` 是 chart 的資料庫，即 `postgresql.auth.database`，你自己的 `DATABASE_NAME` 已匯出到這裡。這些步驟適用於 chart 自己的 PostgreSQL。若要使用 CloudNativePG，請先搬移到 chart 自己的 PostgreSQL，再依照 [移轉到 CloudNativePG](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/MigratePostgresStandaloneToOperator.md) 進行。

### 在 Kubernetes 上還原 ClickHouse

把 ClickHouse 的備份複製到它的 Pod 中，把擁有者設為 ClickHouse，還原它，然後刪除副本：

```bash
CLICKHOUSE_POD=$RELEASE-clickhouse-shard0-0
kubectl exec -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- mkdir -p /var/lib/clickhouse/backups
kubectl cp -c clickhouse ./move-clickhouse $NAMESPACE/$CLICKHOUSE_POD:/var/lib/clickhouse/backups/move
kubectl exec -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- chown -R clickhouse:clickhouse /var/lib/clickhouse/backups
echo "RESTORE DATABASE oneuptime FROM File('move')" | kubectl exec -i -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- \
  sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl exec -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- rm -rf /var/lib/clickhouse/backups/move
```

還原會印出它的 id 和 `RESTORED`。這些步驟適用於 chart 自己的 ClickHouse，它把資料保存在 Pod 的磁碟區上：該磁碟區需要在資料之外還有容納備份的空間。

### 在 Kubernetes 上啟動 OneUptime

不帶 `deployment.disableDeployments`，以相同的版本和 values 檔案升級發行：

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION -f oneuptime-values.yaml
```

遷移 Job 會先執行，對於這個版本的資料沒有任何事要做，然後 OneUptime 的 Pod 會啟動。一旦 `kubectl get pods -n $NAMESPACE` 顯示每個 Pod 都是 `Running` 且已就緒，`helm test $RELEASE -n $NAMESPACE --logs` 就會詢問 OneUptime 自身有什麼問題。用 Docker Compose 伺服器的帳號登入，找到你的監測器，並在 Admin Dashboard 中開啟 **OneUptime 健康狀態**。

### 讓 DNS 指向叢集

讓 `HOST` 的 DNS 記錄指向叢集的 ingress。chart 的探測器 `probes.one` 以 `GLOBAL_PROBE_1_KEY` 作為金鑰：它就是 Docker Compose 伺服器的 `probe-1`，連同監測器在內。在叢集依你預期的方式執行幾天之前，請讓 Docker Compose 伺服器保持停止，並保留它的磁碟區。
:::

## 從 Kubernetes 到 Kubernetes

在每個步驟所指的叢集上，以 `kubectl` 和 `helm` 執行每個指令：`kubectl config use-context` 會同時切換兩者。請先設定這些：

```bash
RELEASE=my-oneuptime     # the release, the same on both clusters
NAMESPACE=oneuptime      # and its namespace
```

:::steps
### 複製 values 和金鑰

在舊叢集上，儲存發行的 values，並印出 chart 建立的金鑰和密碼：

```bash
helm get values $RELEASE -n $NAMESPACE -o yaml > values.yaml
for name in secrets postgresql clickhouse valkey; do
  kubectl get secret "$RELEASE-$name" -n $NAMESPACE \
    -o go-template='{{range $k, $v := .data}}{{$k}}: {{$v | base64decode}}{{"\n"}}{{end}}'
done
```

把它印出的每把金鑰，以 chart 中的名稱設定在 `values.yaml` 中：

| 印出的名稱 | 設定為 |
| --- | --- |
| `oneuptime-secret` | `oneuptimeSecret` |
| `encryption-secret` | `encryptionSecret` |
| `register-probe-key` | `registerProbeKey` |
| `probe-<name>` | `probes.<name>.key` |
| `global-runner-key` | `globalRunner.key` |
| `postgres-password` | `postgresql.auth.postgresPassword` |
| `admin-password` | `clickhouse.auth.password` |
| `valkey-password` | `valkey.auth.password` |

保存在你自己的 Secret 中、由 `existingSecret` 或 `externalSecrets` values 指定的金鑰會留在那裡：請也在新叢集上建立那些 Secret。`values.yaml` 現在保存著你的金鑰：請像保護金鑰本身一樣妥善保管它。

### 在新叢集上安裝相同的版本

在舊叢集上，`helm list -n $NAMESPACE` 會顯示發行所執行的 chart，例如 `oneuptime-18.8.0`。在新叢集上安裝該版本，並暫時關閉 OneUptime 自己的 Pod：

```bash
VERSION=18.8.0
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install $RELEASE oneuptime/oneuptime -n $NAMESPACE --create-namespace --version $VERSION \
  -f values.yaml --set deployment.disableDeployments=true
```

### 停止舊叢集並備份

在舊叢集上，停止 OneUptime 的 Pod，讓它的資料庫繼續執行：

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION \
  --reset-then-reuse-values --set deployment.disableDeployments=true
```

在 PostgreSQL 的 Pod 中傾印 PostgreSQL，把傾印複製出來，並確認副本相同：

```bash
DUMP=oneuptime-move.dump
POD=$RELEASE-postgresql-0
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  pg_dump -U postgres -d oneuptimedb -Fc -f /var/lib/postgresql/data/$DUMP
kubectl cp --retries=5 -c postgresql $NAMESPACE/$POD:/var/lib/postgresql/data/$DUMP ./$DUMP
kubectl exec -n $NAMESPACE $POD -c postgresql -- sha256sum /var/lib/postgresql/data/$DUMP
sha256sum ./$DUMP
```

然後讓 ClickHouse 自行備份，並把備份複製出來：

```bash
CLICKHOUSE_POD=$RELEASE-clickhouse-shard0-0
echo "BACKUP DATABASE oneuptime TO File('move')" | kubectl exec -i -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- \
  sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl cp --retries=5 -c clickhouse $NAMESPACE/$CLICKHOUSE_POD:/var/lib/clickhouse/backups/move ./move-clickhouse
```

`BACKUP` 會印出它的 id 和 `BACKUP_CREATED`。若要把遙測資料留在原處，請略過它。

### 在新叢集上還原

在新叢集上，以 [在 Kubernetes 上還原 PostgreSQL](#在-kubernetes-上還原-postgresql) 和 [在 Kubernetes 上還原 ClickHouse](#在-kubernetes-上還原-clickhouse) 的指令還原 PostgreSQL 和 ClickHouse，並使用 `DUMP=oneuptime-move.dump`。

### 在新叢集上啟動 OneUptime

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION -f values.yaml
```

依照 [在 Kubernetes 上啟動 OneUptime](#在-kubernetes-上啟動-oneuptime) 的方式檢查它。

### 讓 DNS 指向新叢集

讓 `HOST` 的 DNS 記錄指向新叢集的 ingress。探測器使用它們舊的金鑰，因此它們就是舊叢集的探測器，連同監測器在內。在新叢集依你預期的方式執行幾天之前，請讓舊發行保持停止，並保留它的磁碟區。
:::

## 移到代管的 PostgreSQL

把 OneUptime 的 PostgreSQL 搬移到由你的雲端供應商執行的 PostgreSQL，例如 Amazon RDS、Google Cloud SQL 或 Azure Database for PostgreSQL。OneUptime、ClickHouse 和金鑰都留在原處。

:::steps
### 建立資料庫

在代管的 PostgreSQL 上為 OneUptime 建立一個使用者，以及一個由它擁有的資料庫。該使用者也要能建立資料庫：`npm run restore` 會還原到新的資料庫中，然後重新命名它。

```sql
CREATE USER oneuptime WITH PASSWORD '<password>' CREATEDB;
CREATE DATABASE oneuptimedb OWNER oneuptime;
```

在 Docker Compose 上，請使用你的安裝所執行的主要版本，也就是 `config.env` 中的 `POSTGRES_VERSION`（新安裝為 17，未設定時為 15）：`npm run backup` 會用該版本的 `pg_dump` 進行傾印，而它無法傾印較新版本的伺服器。

### 停止 OneUptime 並備份 PostgreSQL

:::tabs
@tab Docker Compose
```bash
npm stop
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres
npm run backup
```
@tab Kubernetes
停止 OneUptime 的 Pod，並在 PostgreSQL 的 Pod 中傾印 PostgreSQL，就像 [停止舊叢集並備份](#停止舊叢集並備份) 所做的那樣，但不要把傾印複製出來。`VERSION` 是發行所執行的 chart 版本，`helm list -n $NAMESPACE` 會顯示它。
:::

### 讓 OneUptime 指向代管的 PostgreSQL

:::tabs
@tab Docker Compose
在 `config.env` 中以你的資料庫位址設定這些。`DATABASE_BACKUP_*` 設定讓每晚的備份在它上面進行，而 `DATABASE_RESTORE_*` 設定則是下一步還原的目標：

```ini title="config.env"
DATABASE_HOST=oneuptime.abc123.eu-west-1.rds.amazonaws.com
DATABASE_PORT=5432
DATABASE_USERNAME=oneuptime
DATABASE_PASSWORD=<password>
DATABASE_NAME=oneuptimedb
DATABASE_BACKUP_HOST=oneuptime.abc123.eu-west-1.rds.amazonaws.com
DATABASE_BACKUP_PORT=5432
DATABASE_BACKUP_USERNAME=oneuptime
DATABASE_BACKUP_NAME=oneuptimedb
DATABASE_RESTORE_HOST=oneuptime.abc123.eu-west-1.rds.amazonaws.com
DATABASE_RESTORE_PORT=5432
DATABASE_RESTORE_USERNAME=oneuptime
DATABASE_RESTORE_NAME=oneuptimedb
```

當你的供應商要求 TLS 時，請設定 `DATABASE_SSL_ENABLED=true` 和 `DATABASE_SSL_REJECT_UNAUTHORIZED=true`，讓 OneUptime 驗證資料庫的憑證。請將簽發該憑證的 CA 設定在 `DATABASE_SSL_CA` 中，除非它由公開 CA 簽發，例如 Azure Database for PostgreSQL：Amazon RDS 和 Google Cloud SQL 有自己的 CA（[各供應商需要的 CA](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/databases.md#tls-to-a-database-of-yours)）。只有在它要求用戶端憑證時，才設定 `DATABASE_SSL_CERT` 和 `DATABASE_SSL_KEY`。
@tab Kubernetes
在發行所使用的 `values.yaml` 中，關閉 chart 的 PostgreSQL，並指定你的 PostgreSQL：

```yaml title="values.yaml"
postgresql:
  enabled: false
externalPostgres:
  host: oneuptime.abc123.eu-west-1.rds.amazonaws.com
  port: 5432
  username: oneuptime
  password: <password>
  database: oneuptimedb
```

當你的供應商要求 TLS 時，請設定 `externalPostgres.ssl.enabled: true` 和 `externalPostgres.ssl.verify: true`，讓 OneUptime 驗證資料庫的憑證，並在 `externalPostgres.ssl.ca` 中設定簽發該憑證的 CA，除非它由公開 CA 簽發（[各供應商需要的 CA](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/databases.md#tls-to-a-database-of-yours)）。只有在它要求用戶端憑證時，才設定 `externalPostgres.ssl.cert` 和 `externalPostgres.ssl.key`。
:::

### 還原到代管的 PostgreSQL

:::tabs
@tab Docker Compose
```bash
npm run restore -- --no-safety-backup
npm start
```
還原會把最新的備份（也就是你剛建立的那份）還原到代管 PostgreSQL 上的新資料庫中，並用它取代空的資料庫。接著 `npm start` 會在它上面啟動 OneUptime。
@tab Kubernetes
從 PostgreSQL 的 Pod 把傾印還原到代管的 PostgreSQL，該 Pod 必須能連線到它：

```bash
kubectl exec -n $NAMESPACE $POD -c postgresql -- env PGPASSWORD='<password>' \
  pg_restore -h oneuptime.abc123.eu-west-1.rds.amazonaws.com -U oneuptime -d oneuptimedb \
    --no-owner --no-acl --no-comments --no-publications --no-subscriptions \
    --no-security-labels --exit-on-error /var/lib/postgresql/data/$DUMP
```

然後以新的 values 啟動 OneUptime：

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION -f values.yaml
```
:::

### 在代管的 PostgreSQL 上檢查 OneUptime

登入、找到你的監測器，並在 Admin Dashboard 中開啟 **OneUptime 健康狀態**。隨附的 PostgreSQL 的資料會留在原處：在 Docker Compose 上位於 `postgres` 磁碟區中，`postgres` 容器會繼續在上面執行；在 Kubernetes 上則位於 `$RELEASE-postgresql` 的 `PersistentVolumeClaim` 中。在 OneUptime 依你預期的方式在代管的 PostgreSQL 上執行幾天之後，再刪除它。
:::

## 設定與 chart 值

`npm run export-helm-values` 會為每個有對應值的 `config.env` 設定提供 chart 值，並列出其他設定。搬移最需要的幾個：

| `config.env` | chart 的值 |
| --- | --- |
| `HOST`, `HTTP_PROTOCOL` | `host`, `httpProtocol` |
| `ENCRYPTION_SECRET` | `encryptionSecret` |
| `ONEUPTIME_SECRET` | `oneuptimeSecret` |
| `REGISTER_PROBE_KEY` | `registerProbeKey` |
| `GLOBAL_PROBE_1_KEY`, `GLOBAL_PROBE_1_NAME`, `GLOBAL_PROBE_1_DESCRIPTION` | `probes.one.key`, `probes.one.name`, `probes.one.description` |
| `GLOBAL_RUNNER_KEY` | `globalRunner.key` |
| `DATABASE_PASSWORD` | `postgresql.auth.postgresPassword`，或 `externalPostgres.password` |
| `POSTGRES_VERSION` | `postgresql.image.tag` |
| `DATABASE_HOST`, `DATABASE_PORT`, `DATABASE_USERNAME`, `DATABASE_NAME` | `externalPostgres.host`, `externalPostgres.port`, `externalPostgres.username`, `externalPostgres.database` |
| `DATABASE_SSL_CA`, `DATABASE_SSL_CERT`, `DATABASE_SSL_KEY` | `externalPostgres.ssl.ca`, `externalPostgres.ssl.cert`, `externalPostgres.ssl.key` |
| `DATABASE_SSL_ENABLED`, `DATABASE_SSL_REJECT_UNAUTHORIZED` | `externalPostgres.ssl.enabled`, `externalPostgres.ssl.verify` |
| `CLICKHOUSE_PASSWORD` | `clickhouse.auth.password`，或 `externalClickhouse.password` |
| `CLICKHOUSE_HOST`, `CLICKHOUSE_PORT`, `CLICKHOUSE_USER`, `CLICKHOUSE_DATABASE` | `externalClickhouse.host`, `externalClickhouse.port`, `externalClickhouse.username`, `externalClickhouse.database` |
| `VALKEY_PASSWORD` | `valkey.auth.password`，或 `externalValkey.password` |
| `VALKEY_HOST`, `VALKEY_PORT`, `VALKEY_USERNAME`, `VALKEY_DB` | `externalValkey.host`, `externalValkey.port`, `externalValkey.username`, `externalValkey.database` |
| `VALKEY_TLS_ENABLED`, `VALKEY_TLS_CA` | `externalValkey.tls.enabled`, `externalValkey.tls.ca` |
| Enterprise Edition 的 `APP_TAG`，或 `IS_ENTERPRISE_EDITION` | `image.type: enterprise-edition` |
| `PROVISION_SSL`, `LETS_ENCRYPT_NOTIFICATION_EMAIL`, `LETS_ENCRYPT_ACCOUNT_KEY` | `ssl.provision`, `letsEncrypt.email`, `letsEncrypt.accountKey` |
| `GLOBAL_EMAIL_*` | `email.*` |
| `GLOBAL_TWILIO_*` | `twilio.*` |
| OneUptime 會讀取、但 chart 沒有對應值的設定，例如 `HSTS_MAX_AGE_SECONDS` | `extraEnv` |

當 `DATABASE_HOST`、`CLICKHOUSE_HOST` 或 `VALKEY_HOST` 指定你自己的伺服器時，chart 自己的那一個會被關閉：`postgresql.enabled`、`clickhouse.enabled` 或 `valkey.enabled` 為 `false`。chart 的版本決定映像檔，因此 `APP_TAG` 的版本就是你安裝時的 `--version`。

## 疑難排解

:::details RESTORE 表示某個資料表已包含資料
OneUptime 在還原之前就已在新的 ClickHouse 上啟動，並寫入了資料。請再次停止 OneUptime，讓資料庫繼續執行，然後刪除新安裝的 ClickHouse 資料庫（其中還沒有任何你的資料），再重新還原。在 Docker Compose 上：

```bash
echo "DROP DATABASE oneuptime ON CLUSTER 'oneuptime' SYNC" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T clickhouse clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

在 Kubernetes 上，請像還原時那樣，把同一行傳送到 ClickHouse Pod 中的 `clickhouse-client`。
:::

:::details RESTORE 表示 Permission denied
備份的副本屬於複製它的使用者，ClickHouse 無法讀取它。請再次執行還原中的 `chown` 那一行，然後再還原。
:::

:::details 備份表示 File 備份已存在
先前的嘗試在 ClickHouse 的磁碟區中留下了它的備份。請刪除它，然後再次備份。在 Docker Compose 上：

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse rm -rf /var/lib/clickhouse/backups/move
```

在 Kubernetes 上，請在 ClickHouse Pod 中執行 `rm -rf /var/lib/clickhouse/backups/move`。
:::

:::details pg_restore 因為某些東西已存在而停止
OneUptime 在還原之前就已在 chart 的資料庫上啟動，並建立了它的資料表。在新安裝上（該資料庫中還沒有任何你的資料），請刪除它、重新建立，然後再次還原：

```bash
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  psql -U postgres -v ON_ERROR_STOP=1 -c 'DROP DATABASE "oneuptimedb"' -c 'CREATE DATABASE "oneuptimedb"'
```
:::

:::details OneUptime 無法啟動：ENCRYPTION_SECRET 不是正確的金鑰
新安裝的 `ENCRYPTION_SECRET` 與加密你資料時所用的不同。請依照 [當 ENCRYPTION_SECRET 與資料庫不符時](/docs/self-hosted/secrets#當-encryption_secret-與資料庫不符時) 的說明設定舊的值，然後再次啟動 OneUptime。
:::

## 後續步驟

:::cards
- [備份](/docs/installation/backups): Enterprise Edition 的排程備份，它也能搬移安裝。
- [Kubernetes 和 Helm](/docs/installation/kubernetes): 在你自己的叢集上執行 OneUptime。
- [密鑰](/docs/self-hosted/secrets): 安裝擁有的每把金鑰，以及變更它會破壞什麼。
:::
