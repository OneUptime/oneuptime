# 連接資料庫

資料可觀測性會使用只讀取目錄的登入來讀取每個資料庫：其中有哪些資料表和檢視、它們的欄、列數和大小，以及它們何時變更。本頁說明每種引擎至少需要的權限，如何透過探測器或你已經在執行的 Database Agent 把連線字串留在你的網路內部，以及日後如何變更、移除或刪除資料庫。

## 開始之前

- **能連接資料庫的角色**：專案擁有者、專案管理員或遙測管理員。
- **唯讀登入**，以下方的陳述式建立。你日後新增的檢查會讀取它們所檢查的資料表中的列，因此只有在新增檢查時，才授予該登入對這些資料表的 `SELECT` 權限。

## 選擇由誰連接

在 **資料可觀測性 > 資料庫** 上，選擇 **連接資料庫**，然後：

- **由 OneUptime 連線**：貼上連線字串。它會以加密形式儲存，只由 OneUptime 的工作程序使用，而且不會再次顯示。
- **由我網路中的探測器連線**：選擇你的一個探測器，並指定該探測器上保存連線字串的環境變數名稱，例如 `ORDERS_DB_URL`。連線字串永遠不會離開你的網路。請參閱 [自訂探測器](/docs/probe/custom-probe)。
- **由我的 Database Agent 連線**：選擇旁邊已經在執行 [Database Agent](/docs/telemetry/databases) 的資料庫伺服器，並指定該伺服器上要讀取的資料庫（在 MySQL 和 MariaDB 上將資料庫名稱留空，即可監看其登入可讀取的所有資料庫）。代理程式會使用其自身環境中的登入讀取它，因此 OneUptime 中不會儲存任何登入。請參閱 [透過 Database Agent](#透過-database-agent)。

已經為資料安全連接的資料庫也會受到監看，不需再次連接；你的 [雲端連線](/docs/telemetry/cloud-accounts) 找到的每個 BigQuery 資料集也是如此。

## 可以連接的資料庫

**資料庫** 下的 **可連接的資料庫** 會列出你的專案已經知道、但還沒有人連接的資料庫：你的追蹤所呼叫的資料庫、你的雲端帳戶中的資料庫，以及資料庫監控所監看的資料庫。**連線** 會根據每個資料庫已知的資訊開啟表單，並附上一個要填寫的連線字串。**隱藏** 可以讓某一個不再出現。在你連接它之前，不會讀取任何內容。

## 透過 Database Agent

Database Agent 已經能連上它的資料庫伺服器並傳送其指標。只要它的擁有者開啟，它也可以為資料可觀測性讀取該伺服器上的 PostgreSQL、MySQL 和 MariaDB 資料庫：在代理程式的 `.env` 中加入 `ONEUPTIME_DATA_OBSERVABILITY=true`，然後執行 `docker compose up -d`。在此之前，代理程式在清單中會顯示為 **資料可觀測性已關閉**，透過它連接的資料庫會說明需要怎麼做。

OneUptime 會告訴代理程式要讀取哪個資料庫（未指定資料庫時，在 MySQL 或 MariaDB 伺服器上讀取所有可存取的非系統資料庫）以及哪些檢查到期，每項檢查都附上其類型以及它讀取的資料表和欄。它從不傳送陳述式或登入。代理程式會根據 OneUptime 自己的收集器所用的同一套固定形式，自行建立每個陳述式，並在限時 30 秒的唯讀交易中執行每個陳述式。只有當檢查所指的每個資料表和欄都在代理程式剛讀取的目錄中時，它才會執行該檢查；它會繫結檢查用來比較的每個值，且每項檢查只傳回一個數字，從不傳回資料列。**自訂 SQL** 和 **失敗的資料列** 檢查只會在代理程式擁有者設定了 `ONEUPTIME_DATA_OBSERVABILITY_ALLOW_CUSTOM_SQL=true` 的地方執行；在其他地方，它們會說明這一點，其他所有檢查照常執行。

代理程式使用 `ONEUPTIME_DATA_OBSERVABILITY_DATABASE_USERNAME`（或收集器的登入）讀取目錄，並使用 `ONEUPTIME_DATA_OBSERVABILITY_CHECKS_USERNAME`（或目錄的登入）執行檢查：只授予每個登入下方各索引標籤為其列出的權限。代理程式的 README 列出了所有變數。

## 每種引擎的唯讀登入

:::tabs
@tab PostgreSQL
```sql
CREATE ROLE oneuptime_reader LOGIN PASSWORD '...';
GRANT CONNECT ON DATABASE orders TO oneuptime_reader;
GRANT USAGE ON SCHEMA public TO oneuptime_reader;
```

需要 PostgreSQL 10 或更新版本。連線字串：`postgres://oneuptime_reader:...@orders-db.internal:5432/orders?sslmode=require`。OneUptime 會讀取 `pg_class`、`pg_stat_user_tables` 和 `pg_attribute`：資料表的插入、更新或刪除計數器有所變動時，資料表即為已變更；掃描計數器有所變動時，資料表即為已讀取。
@tab MySQL and MariaDB
```sql
CREATE USER 'oneuptime_reader'@'%' IDENTIFIED BY '...';
GRANT SHOW VIEW, REFERENCES ON orders.* TO 'oneuptime_reader'@'%';
GRANT SELECT ON performance_schema.table_io_waits_summary_by_table TO 'oneuptime_reader'@'%';
```

需要 MySQL 5.7 或更新版本，或 MariaDB 10.1 或更新版本。`performance_schema` 讓 OneUptime 能看到兩次收集之間的寫入和讀取；即使沒有它，`information_schema.TABLES` 仍會說明每個資料表最後一次變更的時間。指定資料庫則只監看該資料庫，或省略它（並授予 `*.*` 而非 `orders.*` 的權限）以監看除了伺服器本身之外，登入可讀取的所有資料庫。
@tab SQL Server
```sql
CREATE LOGIN oneuptime_reader WITH PASSWORD = '...';
CREATE USER oneuptime_reader FOR LOGIN oneuptime_reader;
GRANT VIEW DEFINITION TO oneuptime_reader;
GRANT VIEW DATABASE STATE TO oneuptime_reader;
```

`VIEW DATABASE STATE` 讓 OneUptime 能讀取大小、最後更新時間和最後讀取時間。
@tab Amazon Redshift
```sql
CREATE USER oneuptime_reader PASSWORD '...';
GRANT USAGE ON SCHEMA public TO oneuptime_reader;
ALTER USER oneuptime_reader SYSLOG ACCESS UNRESTRICTED;
```

使用 PostgreSQL 連線字串連接到叢集或工作群組的端點，例如 `postgres://oneuptime_reader:...@cluster.abc123.us-east-1.redshift.amazonaws.com:5439/dev?sslmode=require`。`SYSLOG ACCESS UNRESTRICTED` 讓 OneUptime 能讀取列數和大小、每個使用者最後的寫入和讀取，以及來自查詢記錄的血緣。即使沒有它，資料表的列數有所變動時，仍能得知它何時變更。
@tab Snowflake
```sql
CREATE ROLE ONEUPTIME_READER;
GRANT USAGE ON DATABASE ANALYTICS TO ROLE ONEUPTIME_READER;
GRANT USAGE ON ALL SCHEMAS IN DATABASE ANALYTICS TO ROLE ONEUPTIME_READER;
GRANT REFERENCES ON ALL TABLES IN DATABASE ANALYTICS TO ROLE ONEUPTIME_READER;
GRANT USAGE ON WAREHOUSE CHECKS_WH TO ROLE ONEUPTIME_READER;
GRANT IMPORTED PRIVILEGES ON DATABASE SNOWFLAKE TO ROLE ONEUPTIME_READER;
CREATE USER ONEUPTIME_READER DEFAULT_ROLE = ONEUPTIME_READER RSA_PUBLIC_KEY = 'MIIBIjANBgkqh...';
GRANT ROLE ONEUPTIME_READER TO USER ONEUPTIME_READER;
```

Snowflake 透過其 SQL API 讀取，並使用金鑰組驗證。以 JSON 連接：

```json
{ "account": "myorg-myaccount", "user": "ONEUPTIME_READER", "privateKey": "-----BEGIN PRIVATE KEY-----\n...\n-----END PRIVATE KEY-----", "database": "ANALYTICS", "warehouse": "CHECKS_WH", "role": "ONEUPTIME_READER" }
```

目錄是以 `SHOW` 讀取，它不需要倉儲，因此收集不會耗用任何點數。只有檢查會在倉儲上執行，並依你設定的排程進行。
@tab Google BigQuery
你的雲端連線找到的每個資料集，都會以該連線的服務帳戶進行監看。請在專案上授予它 **BigQuery Metadata Viewer** 和 **BigQuery Job User** 以讀取目錄，在你的檢查所讀取的資料表上授予 **BigQuery Data Viewer**，並授予 **BigQuery Resource Viewer** 以取得來自其作業的血緣。

每次收集都會讀取資料集的 `__TABLES__`（列數、位元組數和最後變更時間，不需費用）以及它的 `INFORMATION_SCHEMA.COLUMNS`（依 BigQuery 的 10 MB 最低計費量計費）。若要在沒有雲端連線的情況下連接資料集，請提供包含服務帳戶金鑰的 JSON：

```json
{ "projectId": "my-project", "dataset": "analytics", "location": "US", "serviceAccountJson": { "type": "service_account", "...": "..." } }
```
@tab ClickHouse
```sql
CREATE USER oneuptime_reader IDENTIFIED BY '...' SETTINGS readonly = 2;
GRANT SHOW TABLES, SHOW COLUMNS ON *.* TO oneuptime_reader;
GRANT SELECT ON system.parts TO oneuptime_reader;
GRANT SELECT ON system.part_log TO oneuptime_reader;
GRANT SELECT ON system.query_log TO oneuptime_reader;
```

ClickHouse 透過其 HTTP 介面讀取，使用 TLS 時連接埠為 8443（ClickHouse Cloud），不使用時為 8123：`clickhouse://oneuptime_reader:...@abc123.us-east-1.aws.clickhouse.cloud:8443/analytics`。指定一個資料庫就只監看它，省略則監看伺服器本身資料庫以外的所有資料庫。`system.parts` 讓 OneUptime 能看到每次插入（合併不計入）；在伺服器保留 `system.part_log` 的情況下，它會提供每次插入的時間；`system.query_log` 則每小時提供一次最後讀取時間和血緣。每個陳述式都以唯讀方式執行，因此即使登入本身能夠寫入，也無法寫入。
@tab Databricks
```sql
GRANT USE CATALOG, BROWSE ON CATALOG main TO `oneuptime-reader`;
GRANT USE SCHEMA ON CATALOG main TO `oneuptime-reader`;
GRANT USE CATALOG ON CATALOG system TO `oneuptime-reader`;
GRANT USE SCHEMA, SELECT ON SCHEMA system.access TO `oneuptime-reader`;
```

一個 Unity Catalog 目錄就是一個資料庫。使用服務主體連接，或以個人存取權杖作為 `"token"` 取代 `clientId` 和 `clientSecret` 來連接：

```json
{ "host": "adb-1234567890123456.7.azuredatabricks.net", "clientId": "...", "clientSecret": "...", "catalog": "main", "warehouseId": "abc123def456" }
```

目錄、其欄以及每個 Delta 資料表的最後一次提交，都來自 Unity Catalog 的 REST API，不需 SQL 倉儲，因此收集不會耗用運算資源。檢查，以及每小時一次來自 `system.access.table_lineage` 的血緣和最後讀取時間，都在你指定的 SQL 倉儲上執行；請在該倉儲上授予服務主體 **Can use** 權限。
@tab Oracle
```sql
CREATE USER oneuptime_reader IDENTIFIED BY "...";
GRANT CREATE SESSION TO oneuptime_reader;
GRANT READ ON sales.orders TO oneuptime_reader;
GRANT SELECT_CATALOG_ROLE TO oneuptime_reader;
```

需要 Oracle Database 12.1 或更新版本。Oracle 透過其自有協定讀取，無需安裝 Oracle 用戶端：`oracle://oneuptime_reader:...@orders-db.internal:1521/ORCLPDB1`。該登入只能看到它有權讀取的資料表：為每個要監控的資料表授予 `READ`，這樣它可以查詢這些資料表，但永遠不能鎖定或變更它們。`SELECT_CATALOG_ROLE` 讓 OneUptime 讀取每個資料表的大小，`ALL_TAB_MODIFICATIONS` 提供每個資料表自上次統計以來的插入、更新和刪除，以及最後一次變化的時間。
@tab Amazon Athena
一個 Glue 資料庫就是一個資料庫。它的資料表和檢視、欄位和統計資訊，以及每個 Iceberg 資料表的最後一次提交都來自 Glue Data Catalog 的 API，不讀取任何資料，也不產生費用。檢查會以 Athena 查詢在你指定的工作群組中執行。使用一個 IAM 使用者或角色的金鑰連接，它需要能呼叫 `glue:GetDatabase` 和 `glue:GetTables`，並且為了檢查，能在工作群組中以對資料表資料的讀取權限執行 Athena 查詢：

```json
{ "region": "us-east-1", "accessKeyId": "AKIA...", "secretAccessKey": "...", "database": "analytics", "workgroup": "primary", "outputLocation": "s3://acme-athena-results/oneuptime/" }
```
@tab MongoDB
```javascript
use admin
db.createUser({
  user: "oneuptime_reader",
  pwd: "...",
  roles: [{ role: "readAnyDatabase", db: "admin" }]
})
```

需要 MongoDB 4.4 或更新版本。MongoDB 透過其自有驅動程式讀取：`mongodb+srv://oneuptime_reader:...@cluster0.example.mongodb.net/`，或帶有複本集主機清單的 `mongodb://`。路徑中指定的資料庫是唯一受監控的；未指定時，監控該登入可讀取的每個資料庫，以 `{ role: "read", db: "orders" }` 取代 `readAnyDatabase` 可將其限制為一個。每個集合的文件、大小和寫入來自 `$collStats`，最後一次收到文件的時間來自其最新的 `_id`。欄位來自其驗證器的 JSON 結構描述，否則來自其最新 100 份文件的欄位名稱和類型，皆在資料庫內計算，任何值都不會離開資料庫。有次要節點時在次要節點上讀取文件，自訂檢查是 JSON 格式的聚合管線。
@tab Microsoft Dataverse
OneUptime 以應用程式身分登入環境。在 Microsoft Entra ID 中註冊一個應用程式，並為它建立用戶端密碼。接著將它以應用程式使用者的身分新增到環境中：在 Power Platform admin center 中開啟該環境，然後依序選擇 **Settings** > **Users + permissions** > **Application users** > **New app user**。為它指派一個能讀取你所監看的資料表的安全性角色。

以 JSON 連接：

```json
{ "environmentUrl": "https://contoso.crm.dynamics.com", "tenantId": "72f988bf-86f1-41af-91ab-2d7cd011db47", "clientId": "11111111-2222-3333-4444-555555555555", "clientSecret": "..." }
```

或使用 Dataverse 連線字串，格式與其 SDK 接受的相同：`AuthType=ClientSecret;Url=https://contoso.crm.dynamics.com;ClientId=...;ClientSecret=...`。省略租用戶時，環境會說明它位於哪個租用戶。

一個環境本身就有數百個資料表，因此只會監看以下這些：核心商務資料表（`account`、`contact`、`lead`、`opportunity`、`quote`、`salesorder`、`invoice`、`product`、`incident`、`email`、`phonecall`、`appointment`、`task` 和 `annotation`）以及你自己的自訂資料表。Microsoft 應用程式的資料表會被排除，它們的名稱以 `msdyn_`、`adx_` 或其他 `ms` 前置詞開頭。若也要監看其他資料表，請以其邏輯名稱指定：`"tables": ["msdyn_workorder", "systemuser"]`。

Web API 每五分鐘提供每個資料表的定義、列數和最新的 `modifiedon`，也就是它最後一次變更的時間。列數來自 Dataverse 每天進行一次的計數，因此最多會落後一天。欄位每小時讀取一次。每次收集會發出兩個請求，每個受監看的資料表再多一個，這些請求計入該應用程式每五分鐘 6,000 個請求的上限。Dataverse 短暫失敗或要求等待幾秒鐘的請求會重新送出，最多兩次；如果它要求等待更久，其餘的讀取會等到下一次收集。Dataverse 無法讀取的資料表會單獨被略過，並附上 Dataverse 自己的錯誤代碼和訊息，在下一次嘗試之前都會持續略過：下一次嘗試在一小時後，之後依序是兩小時後、四小時後，間隔最長為一天。資料庫的頁面會在 **已略過的資料表** 下列出這些資料表。**立即收集** 會馬上再次詢問所有這些資料表，環境中的資料表或讀取它們的應用程式有所變更時也是如此。排除某個資料表即可停止讀取它。

檢查會以唯讀 SQL 在環境的 TDS 端點上執行，連接埠為 1433 或 5558，並以同一個應用程式身分登入。除非管理員已將它關閉，否則該端點是開啟的。如果該端點啟用了使用者層級的存取控制，該應用程式的角色需要 **Allow user to access TDS endpoint** 權限。它的 SQL 不支援規則運算式、`WITH` 和取樣，因此 Dataverse 上的檢查會讀取每一列。
:::

## TLS to PostgreSQL, Redshift and MySQL

The connection string says whether OneUptime uses TLS, and what it checks. Wherever a PostgreSQL or Redshift string asks for TLS, OneUptime checks the certificate and the host it names, so `sslmode=require` is as strict as `sslmode=verify-full`, unlike in `psql`.

| PostgreSQL and Redshift | MySQL and MariaDB | What it does |
| --- | --- | --- |
| `sslmode=require`, `sslmode=verify-ca` or `sslmode=verify-full` | `ssl-mode=VERIFY_IDENTITY` | Connects over TLS, and only to a database whose certificate is trusted and names the host in the connection string. |
| | `ssl-mode=VERIFY_CA` with `ssl-ca` | Connects over TLS, and only to a database whose certificate the authority in `ssl-ca` signed, whatever host it names. |
| `sslmode=no-verify` | `ssl-mode=REQUIRED` | Connects over TLS and takes any certificate. Somebody between OneUptime and the database could read the password and the data, so use it only on a network you trust. |
| `sslmode=disable` | `ssl-mode=DISABLED` | Connects without TLS. |
| None of these | None of these | Uses TLS where the database offers it, with any certificate, and connects without TLS elsewhere. |

A certificate is trusted when a public certificate authority signed it. For one that your own authority signed, connect through a probe and name the file that holds the authority's certificate, by its path on the probe: add `sslrootcert=/path/to/ca.pem` to a PostgreSQL or Redshift string, or `ssl-ca=/path/to/ca.pem` to a MySQL one. If you run OneUptime yourself, you can [trust your own certificate authority](/docs/self-hosted/private-network-access#trust-your-own-certificate-authority) for every connection at once instead.

## 讀取的內容和頻率

| 內容 | 時間 |
| --- | --- |
| 資料表、檢視、欄、列數、大小和最後變更時間 | 每五分鐘 |
| 檢查 | 每 15 分鐘、每小時、每 6 小時或每天，依各檢查的設定而定 |
| 來自查詢歷史的血緣和最後讀取時間 | 每小時一次，回溯到上次讀取的位置 |

每個陳述式都以唯讀方式執行，並在引擎支援的情況下設定陳述式逾時和鎖定逾時。Snowflake、Databricks、BigQuery、Athena、ClickHouse 或 Dataverse 以 429、503 或其自身表示過於忙碌的回應而暫時拒絕或失敗的請求會重新送出，最多兩次，每次收集的等待時間不超過一分鐘，而且絕不會以可能讓陳述式執行兩次的方式重新送出。連線字串從不寫入記錄，並會從每個錯誤中移除。登入無權讀取的統計資料會被略過，並在資料庫上顯示一則警告，而不會導致收集失敗。在 OneUptime Cloud 上，連到私人位址的連線會被拒絕：請使用探測器。

## 管理資料庫

每個資料庫都有一個 **設定** 頁面：在 **資料庫** 中它所在的那一列上，或在它的選單中，選擇 **設定**。

- **編輯詳細資料** 可重新命名資料庫。資料安全會顯示相同的名稱。
- **變更連線** 可為資料庫指定新的登入、另一個探測器或 Database Agent。已儲存的連線字串不會再次顯示：將該欄位留空即可保留它。將資料庫改為透過 Database Agent 讀取時，會刪除其已儲存的連線字串，除非資料安全使用它對資料庫的內容進行取樣。
- **概覽** 上的 **停止監看** 會暫時停止讀取資料庫，並保留它的資料表及其歷程記錄。**重新監看** 會重新開始。
- **從資料可觀測性中移除** 會停止讀取資料庫，並清除它的資料表、這些資料表的檢查及其歷程記錄。資料安全會保留該資料庫、其連線以及掃描發現的內容，而且該資料庫會再次出現在 **可連接的資料庫** 中。
- **刪除資料庫** 會從 OneUptime 中刪除資料庫，連同資料可觀測性和資料安全為其保留的內容。確認對話方塊會先列出將被刪除的內容。

這裡的資料庫同時也是資料安全的資料儲存區。只要資料安全依賴它（資料安全發現了該資料庫、有人在那裡新增了它，或者它有相關的發現、問題、掃描、擁有者或處理活動紀錄），就只有可以刪除資料安全資料儲存區的人才能刪除它，也只有可以編輯這些資料儲存區的人才能變更資料安全用來對內容取樣的連線。設定頁面會在相應的按鈕處說明這一點。監看資料庫的監測器在資料庫移除後仍會保留：請在 **監測器** 中刪除它們。

## 唯讀複本

PostgreSQL 或 SQL Server 的唯讀複本不會更新其寫入計數器，因此其中的資料表可能在變更時看起來卻沒有變。OneUptime 會發現它是複本，略過這些計數器，並在資料庫上說明這一點，然後改用資料表的大小和列數。請盡可能連接主要節點，或為重要的資料表指定 [freshness 欄位](/docs/data-observability/table-health)。

## 儲存路徑

你所倚賴的並非全都在資料庫裡。每晚送進儲存貯體的匯出檔，也會和任何資料表一樣延遲或短少。在 **儲存路徑** 下，針對你的 [雲端連線](/docs/telemetry/cloud-accounts) 找到的儲存貯體（位於 Amazon S3、Google Cloud Storage 或 Azure 儲存體帳戶）選擇 **編輯路徑**，並指定重要的路徑，每行一個。在 Azure 上，每個路徑都以其容器名稱開頭。

之後每個路徑都會顯示在 **資料表** 下：它最新的物件就是它最後一次變更的時間，它的物件就是它的列，它們的大小就是它的大小，並適用相同的警示。只讀取名稱、大小和時間，絕不讀取物件本身。包含超過 10000 個物件的路徑沒有精確的數量、大小或最新物件，並且會如實說明：請指定範圍更窄的路徑。

## 疑難排解

- **資料庫顯示「Database Agent 未就緒」。** 代理程式目前無法讀取它，資料庫頁面會說明原因：其伺服器沒有連接任何 Database Agent；或者代理程式已對資料可觀測性關閉（`ONEUPTIME_DATA_OBSERVABILITY=true` 可將其開啟）、沒有回應、版本過舊（請重新執行其 `install.sh`），或者位於既不是 PostgreSQL 也不是 MySQL 的伺服器上。
- **資料庫顯示「失敗」。** 它的訊息會說明原因：OneUptime 無法連上的主機、遭拒的登入、伺服器不接受的 TLS 模式。對於你網路內部的資料庫，請透過探測器連接。對於 Snowflake、Databricks、BigQuery、Athena、ClickHouse 和 Dataverse，訊息會寫明當時正在讀取的內容、該服務自己的錯誤代碼和訊息，以及其支援團隊可以追蹤的請求 ID 或查詢 ID（如果服務有提供）。**立即收集** 會馬上重試，頁面會顯示結果。
- **資料表沒有顯示最後變更時間。** 該登入無法讀取引擎的統計資料：請授予你的引擎索引標籤中列出的權限，或等待資料表的列數變更兩次。
- **缺少某個資料表。** 它位於該登入無法使用的結構描述中，或在該資料庫上遭到排除。請授予對其結構描述的 `USAGE` 權限，或移除該排除項目。
- **MySQL 資料表沒有欄位。** 該登入需要 `REFERENCES`，如上所述：它能顯示資料表的欄位，卻不會授予讀取其列的權限。
- **Dataverse 環境表示它拒絕了該應用程式。** 將該應用程式以應用程式使用者的身分新增到環境中，並為它指派能讀取這些資料表的安全性角色，如 Microsoft Dataverse 索引標籤所述。
- **某個 Dataverse 資料表遭到略過。** Dataverse 無法讀取它，資料庫頁面上的 **已略過的資料表** 會以 Dataverse 自己的話說明原因。如果該應用程式的安全性角色無權讀取該資料表，請授予它讀取權限，然後選擇 **立即收集**：所有已略過的資料表都會馬上被再次詢問。
- **缺少某個 Dataverse 資料表。** 只會監看核心商務資料表和你自己的自訂資料表。請在 `tables` 中以其邏輯名稱指定它。

## 後續步驟

:::cards
- [資料表健康](/docs/data-observability/table-health): 每次收集對每個資料表所了解的資訊，以及它建議的警示。
- [檢查與對帳](/docs/data-observability/checks): 針對資料表內容的規則。
:::
