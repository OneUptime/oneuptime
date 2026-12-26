# 连接数据库

数据可观测性使用一个只读取目录的登录来读取每个数据库：它包含哪些表和视图、它们的列、行数和大小，以及它们何时更改。本页给出每种引擎至少需要的权限，如何借助探测器或你已经在运行的 Database Agent 把连接字符串保留在你的网络内部，以及以后如何更改、移除或删除数据库。

## 开始之前

- **能够连接数据库的角色**：项目所有者、项目管理员或遥测管理员。
- **一个只读登录**，用下面的语句创建。你以后添加的检查会读取它们所检查的表中的行，因此只在添加检查时，才授予该登录对这些表的 `SELECT` 权限。

## 选择由谁连接

在 **数据可观测性 > 数据库** 上，选择 **连接数据库**，然后：

- **OneUptime 进行连接**：粘贴一个连接字符串。它会被加密存储，只由 OneUptime 的工作进程使用，并且不会再次显示。
- **我网络中的探测器进行连接**：选择你的一个探测器，并指定该探测器上保存连接字符串的环境变量名称，例如 `ORDERS_DB_URL`。连接字符串永远不会离开你的网络。请参阅 [自定义探测器](/docs/probe/custom-probe)。
- **我的 Database Agent 进行连接**：选择旁边已经运行着 [Database Agent](/docs/telemetry/databases) 的数据库服务器，并指定该服务器上要读取的数据库（在 MySQL 和 MariaDB 上留空数据库名称，则会监视其登录可读取的所有数据库）。代理使用其自身环境中的登录读取它，因此 OneUptime 中不会保存任何登录。请参阅 [通过 Database Agent](#通过-database-agent)。

已经为数据安全连接的数据库也会受到监视，无需再次连接；你的 [云连接](/docs/telemetry/cloud-accounts) 找到的每个 BigQuery 数据集也是如此。

## 可连接的数据库

**数据库** 下的 **可连接的数据库** 列出了你的项目已经知道、但还没有人连接的内容：你的追踪所访问的数据库、你的云账户中的数据库，以及数据库监控所监视的数据库。**连接** 会根据对每个数据库已知的信息启动表单，并留出连接字符串供你填写。**隐藏** 可以让某个数据库不再出现。在你连接之前不会读取任何内容。

## 通过 Database Agent

Database Agent 已经能够访问它的数据库服务器并发送其指标。只要它的所有者开启，它也可以为数据可观测性读取该服务器上的 PostgreSQL、MySQL 和 MariaDB 数据库：在代理的 `.env` 中添加 `ONEUPTIME_DATA_OBSERVABILITY=true`，然后运行 `docker compose up -d`。在此之前，代理在列表中显示为 **数据可观测性已关闭**，通过它连接的数据库会说明需要怎么做。

OneUptime 告诉代理要读取哪个数据库（未指定数据库时，在 MySQL 或 MariaDB 服务器上读取所有可访问的非系统数据库）以及哪些检查到期，每项检查都附带其类型以及它读取的表和列。它从不发送语句或登录。代理根据 OneUptime 自己的收集器所用的同一套固定形式，自行构建每条语句，并在限时 30 秒的只读事务中运行每条语句。只有当检查引用的每个表和列都在代理刚刚读取的目录中时，它才会运行该检查；它会绑定检查用来比较的每个值，并且每项检查只返回一个数字，从不返回行。**自定义 SQL** 和 **失败的行** 检查只在代理所有者设置了 `ONEUPTIME_DATA_OBSERVABILITY_ALLOW_CUSTOM_SQL=true` 的地方运行；在其他地方，它们会说明这一点，其他所有检查照常运行。

代理使用 `ONEUPTIME_DATA_OBSERVABILITY_DATABASE_USERNAME`（或收集器的登录）读取目录，并使用 `ONEUPTIME_DATA_OBSERVABILITY_CHECKS_USERNAME`（或目录的登录）运行检查：只授予每个登录下面各标签页为其列出的权限。代理的 README 列出了所有变量。

## 每种引擎的只读登录

:::tabs
@tab PostgreSQL
```sql
CREATE ROLE oneuptime_reader LOGIN PASSWORD '...';
GRANT CONNECT ON DATABASE orders TO oneuptime_reader;
GRANT USAGE ON SCHEMA public TO oneuptime_reader;
```

需要 PostgreSQL 10 或更高版本。连接字符串：`postgres://oneuptime_reader:...@orders-db.internal:5432/orders?sslmode=require`。OneUptime 会读取 `pg_class`、`pg_stat_user_tables` 和 `pg_attribute`：表的插入、更新或删除计数器发生变化时，表即为已更改；扫描计数器发生变化时，表即为已读取。
@tab MySQL and MariaDB
```sql
CREATE USER 'oneuptime_reader'@'%' IDENTIFIED BY '...';
GRANT SHOW VIEW, REFERENCES ON orders.* TO 'oneuptime_reader'@'%';
GRANT SELECT ON performance_schema.table_io_waits_summary_by_table TO 'oneuptime_reader'@'%';
```

需要 MySQL 5.7 或更高版本，或 MariaDB 10.1 或更高版本。`performance_schema` 让 OneUptime 能够看到两次采集之间的写入和读取；即使没有它，`information_schema.TABLES` 仍会说明每个表最后一次更改的时间。指定一个数据库则仅监视该数据库，或将其留空（并授予 `*.*` 而非 `orders.*` 上的权限）以监视登录可读取的除服务器自身以外的所有数据库。
@tab SQL Server
```sql
CREATE LOGIN oneuptime_reader WITH PASSWORD = '...';
CREATE USER oneuptime_reader FOR LOGIN oneuptime_reader;
GRANT VIEW DEFINITION TO oneuptime_reader;
GRANT VIEW DATABASE STATE TO oneuptime_reader;
```

`VIEW DATABASE STATE` 让 OneUptime 能够读取大小、最后更新时间和最后读取时间。
@tab Amazon Redshift
```sql
CREATE USER oneuptime_reader PASSWORD '...';
GRANT USAGE ON SCHEMA public TO oneuptime_reader;
ALTER USER oneuptime_reader SYSLOG ACCESS UNRESTRICTED;
```

使用 PostgreSQL 连接字符串连接到集群或工作组的端点，例如 `postgres://oneuptime_reader:...@cluster.abc123.us-east-1.redshift.amazonaws.com:5439/dev?sslmode=require`。`SYSLOG ACCESS UNRESTRICTED` 让 OneUptime 能够读取行数和大小、每个用户最后的写入和读取，以及来自查询日志的血缘。即使没有它，表的行数发生变化时，仍能知道它何时更改。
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

Snowflake 通过其 SQL API 读取，使用密钥对认证。使用 JSON 连接：

```json
{ "account": "myorg-myaccount", "user": "ONEUPTIME_READER", "privateKey": "-----BEGIN PRIVATE KEY-----\n...\n-----END PRIVATE KEY-----", "database": "ANALYTICS", "warehouse": "CHECKS_WH", "role": "ONEUPTIME_READER" }
```

目录通过 `SHOW` 读取，它不需要仓库，因此采集不消耗任何积分。只有检查会在仓库上运行，并按你设定的计划执行。
@tab Google BigQuery
你的云连接找到的每个数据集，都会使用该连接的服务账号进行监视。请在项目上授予它 **BigQuery Metadata Viewer** 和 **BigQuery Job User** 以读取目录，在你的检查所读取的表上授予 **BigQuery Data Viewer**，并授予 **BigQuery Resource Viewer** 以获取来自其作业的血缘。

每次采集都会读取数据集的 `__TABLES__`（行数、字节数和最后更改时间，不产生费用）以及它的 `INFORMATION_SCHEMA.COLUMNS`（按 BigQuery 的 10 MB 最低计费量计费）。要在没有云连接的情况下连接数据集，请提供包含服务账号密钥的 JSON：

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

ClickHouse 通过其 HTTP 接口读取，使用 TLS 时端口为 8443（ClickHouse Cloud），不使用时为 8123：`clickhouse://oneuptime_reader:...@abc123.us-east-1.aws.clickhouse.cloud:8443/analytics`。指定一个数据库则只监视它，省略则监视除服务器自身数据库以外的所有数据库。`system.parts` 让 OneUptime 能够看到每次插入（合并不计在内）；在服务器保留 `system.part_log` 的情况下，它会提供每次插入的时间；`system.query_log` 则每小时提供一次最后读取时间和血缘。每条语句都以只读方式运行，因此即使登录本身可以写入，也无法写入。
@tab Databricks
```sql
GRANT USE CATALOG, BROWSE ON CATALOG main TO `oneuptime-reader`;
GRANT USE SCHEMA ON CATALOG main TO `oneuptime-reader`;
GRANT USE CATALOG ON CATALOG system TO `oneuptime-reader`;
GRANT USE SCHEMA, SELECT ON SCHEMA system.access TO `oneuptime-reader`;
```

一个 Unity Catalog 目录就是一个数据库。使用服务主体连接，或者用个人访问令牌作为 `"token"` 代替 `clientId` 和 `clientSecret` 进行连接：

```json
{ "host": "adb-1234567890123456.7.azuredatabricks.net", "clientId": "...", "clientSecret": "...", "catalog": "main", "warehouseId": "abc123def456" }
```

目录、它的列以及每个 Delta 表的最后一次提交都来自 Unity Catalog 的 REST API，无需 SQL 仓库，因此采集不消耗计算资源。检查，以及每小时一次来自 `system.access.table_lineage` 的血缘和最后读取时间，都在你指定的 SQL 仓库上运行；请在该仓库上授予服务主体 **Can use** 权限。
@tab Oracle
```sql
CREATE USER oneuptime_reader IDENTIFIED BY "...";
GRANT CREATE SESSION TO oneuptime_reader;
GRANT READ ON sales.orders TO oneuptime_reader;
GRANT SELECT_CATALOG_ROLE TO oneuptime_reader;
```

需要 Oracle Database 12.1 或更高版本。Oracle 通过其自有协议读取，无需安装 Oracle 客户端：`oracle://oneuptime_reader:...@orders-db.internal:1521/ORCLPDB1`。该登录只能看到它有权读取的表：为每个要监控的表授予 `READ`，这样它可以查询这些表，但永远不能锁定或更改它们。`SELECT_CATALOG_ROLE` 让 OneUptime 读取每个表的大小，`ALL_TAB_MODIFICATIONS` 给出每个表自上次统计以来的插入、更新和删除，以及最后一次变化的时间。
@tab Amazon Athena
一个 Glue 数据库就是一个数据库。它的表和视图、列和统计信息，以及每个 Iceberg 表的最后一次提交都来自 Glue Data Catalog 的 API，不读取任何数据，也不产生费用。检查作为 Athena 查询在你指定的工作组中运行。使用一个 IAM 用户或角色的密钥连接，它需要能调用 `glue:GetDatabase` 和 `glue:GetTables`，并且为了检查，能在工作组中以对表数据的读取权限运行 Athena 查询：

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

需要 MongoDB 4.4 或更高版本。MongoDB 通过其自有驱动读取：`mongodb+srv://oneuptime_reader:...@cluster0.example.mongodb.net/`，或带副本集主机列表的 `mongodb://`。路径中指定的数据库是唯一被监控的；未指定时，监控该登录可读取的每个数据库，用 `{ role: "read", db: "orders" }` 代替 `readAnyDatabase` 可将其限制为一个。每个集合的文档、大小和写入来自 `$collStats`，最后一次收到文档的时间来自其最新的 `_id`。字段来自其验证器的 JSON 模式，否则来自其最新 100 个文档的字段名称和类型，均在数据库内计算，任何值都不会离开数据库。有从节点时在从节点上读取文档，自定义检查是 JSON 格式的聚合管道。
@tab Microsoft Dataverse
OneUptime 以应用身份登录到环境。在 Microsoft Entra ID 中注册一个应用，并为它创建客户端密钥。接着把它作为应用程序用户添加到环境中：在 Power Platform admin center 中打开该环境，然后依次选择 **Settings** > **Users + permissions** > **Application users** > **New app user**。为它分配一个能够读取你所监视的表的安全角色。

使用 JSON 连接：

```json
{ "environmentUrl": "https://contoso.crm.dynamics.com", "tenantId": "72f988bf-86f1-41af-91ab-2d7cd011db47", "clientId": "11111111-2222-3333-4444-555555555555", "clientSecret": "..." }
```

或者使用 Dataverse 连接字符串，格式与其 SDK 接受的相同：`AuthType=ClientSecret;Url=https://contoso.crm.dynamics.com;ClientId=...;ClientSecret=...`。省略租户时，环境会说明它所在的租户。

一个环境自带数百个表，因此只监视以下这些：核心业务表（`account`、`contact`、`lead`、`opportunity`、`quote`、`salesorder`、`invoice`、`product`、`incident`、`email`、`phonecall`、`appointment`、`task` 和 `annotation`）以及你自己的自定义表。Microsoft 应用的表会被排除，它们的名称以 `msdyn_`、`adx_` 或其他 `ms` 前缀开头。要同时监视其他任何表，请用它的逻辑名称指定它：`"tables": ["msdyn_workorder", "systemuser"]`。

Web API 每五分钟提供每个表的定义、行数和最新的 `modifiedon`，也就是它最后一次更改的时间。行数来自 Dataverse 每天进行一次的计数，因此最多滞后一天。列每小时读取一次。每次采集会发出两个请求，每个被监视的表再加一个，这些请求计入该应用每五分钟 6,000 个请求的限制。Dataverse 短暂失败或要求等待几秒钟的请求会重新发送，最多两次；如果它要求等待更久，其余的读取会等到下一次采集。Dataverse 无法读取的表会被单独略过，并附上 Dataverse 自己的错误代码和消息，在下一次尝试之前一直被跳过：下一次尝试在一小时后，之后依次是两小时后、四小时后，间隔最长为一天。数据库页面会在 **已跳过的表** 下列出被跳过的表。**立即收集** 会马上再次请求所有这些表，环境中的表或读取它们的应用发生更改时也是如此。排除某个表即可停止读取它。

检查以只读 SQL 的形式在环境的 TDS 端点上运行，端口为 1433 或 5558，并以同一个应用身份登录。除非管理员已将其关闭，否则该端点处于开启状态。如果该端点启用了用户级访问控制，该应用的角色需要 **Allow user to access TDS endpoint** 权限。它的 SQL 不支持正则表达式、`WITH` 和采样，因此 Dataverse 上的检查会读取每一行。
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

## 读取的内容和频率

| 内容 | 时间 |
| --- | --- |
| 表、视图、列、行数、大小和最后更改时间 | 每五分钟 |
| 检查 | 每 15 分钟、每小时、每 6 小时或每天，以各检查的设置为准 |
| 来自查询历史的血缘和最后读取时间 | 每小时一次，回溯到上次读取的位置 |

每条语句都以只读方式运行，并在引擎支持的情况下设置语句超时和锁超时。Snowflake、Databricks、BigQuery、Athena、ClickHouse 或 Dataverse 以 429、503 或其自身表示过于繁忙的响应而暂时拒绝或失败的请求会重新发送，最多两次，每次采集的等待时间不超过一分钟，并且绝不会以可能使语句运行两次的方式重新发送。连接字符串从不写入日志，并会从每条错误中删除。登录无权读取的统计信息会被略过，并在数据库上显示一条警告，而不会导致采集失败。在 OneUptime Cloud 上，到私有地址的连接会被拒绝：请使用探测器。

## 管理数据库

每个数据库都有一个 **设置** 页面：在 **数据库** 中它所在的行上，或在它的菜单中，选择 **设置**。

- **编辑详情** 用于重命名数据库。数据安全显示相同的名称。
- **更改连接** 为数据库指定新的登录、另一个探测器或 Database Agent。已保存的连接字符串不会再次显示：将该字段留空即可保留它。将数据库改为通过 Database Agent 读取时，会删除其已保存的连接字符串，除非数据安全使用它对数据库的内容进行采样。
- **概览** 上的 **停止监控** 会暂时停止读取数据库，并保留它的表及其历史记录。**重新监控** 会重新开始。
- **从数据可观测性中移除** 会停止读取数据库，并清除它的表、这些表的检查及其历史记录。数据安全会保留该数据库、其连接以及扫描发现的内容，并且该数据库会再次出现在 **可连接的数据库** 中。
- **删除数据库** 会从 OneUptime 中删除数据库，连同数据可观测性和数据安全为其保留的内容。确认对话框会先列出将被删除的内容。

这里的数据库同时也是数据安全的数据存储。只要数据安全依赖它（数据安全发现了该数据库、有人在那里添加了它，或者它有与之相关的发现、问题、扫描、所有者或处理活动记录），就只有可以删除数据安全数据存储的人才能删除它，也只有可以编辑这些数据存储的人才能更改数据安全用来对内容采样的连接。设置页面会在相应按钮处说明这一点。监控数据库的监视器在数据库被移除后仍会保留：请在 **监视器** 中删除它们。

## 只读副本

PostgreSQL 或 SQL Server 的只读副本不会移动其写入计数器，因此那里的表在发生更改时看起来可能没有变化。OneUptime 会发现它是副本，忽略这些计数器，并在数据库上说明这一点，然后改用表的大小和行数。请尽可能连接主库，或者为重要的表指定 [新鲜度列](/docs/data-observability/table-health)。

## 存储路径

并非你所依赖的一切都在数据库中。每晚落入存储桶的导出文件，与任何表一样可能延迟或不完整。在 **存储路径** 下，为你的 [云连接](/docs/telemetry/cloud-accounts) 找到的存储桶（位于 Amazon S3、Google Cloud Storage 或 Azure 存储账户上）选择 **编辑路径**，并指定重要的路径，每行一个。在 Azure 上，每个路径以其容器名称开头。

每个路径随后会显示在 **表** 下：它最新的对象就是它最后更改的时间，它的对象就是它的行，它们的大小就是它的大小，并且适用相同的警报。只读取名称、大小和时间，绝不读取对象本身。包含超过 10000 个对象的路径没有确切的数量、大小或最新对象，并会说明这一点：请指定范围更窄的路径。

## 故障排除

- **数据库显示“Database Agent 未就绪”。** 代理目前无法读取它，数据库页面会说明原因：其服务器没有连接任何 Database Agent；或者代理已对数据可观测性关闭（`ONEUPTIME_DATA_OBSERVABILITY=true` 可将其开启）、没有响应、版本过旧（请重新运行其 `install.sh`），或者位于既不是 PostgreSQL 也不是 MySQL 的服务器上。
- **数据库显示“失败”。** 它的消息会说明原因：OneUptime 无法访问的主机、被拒绝的登录、服务器不接受的 TLS 模式。对于你网络内部的数据库，请通过探测器连接。对于 Snowflake、Databricks、BigQuery、Athena、ClickHouse 和 Dataverse，消息会写明当时正在读取的内容、该服务自己的错误代码和消息，以及其支持团队可以追踪的请求 ID 或查询 ID（如果服务提供的话）。**立即收集** 会马上重试，页面会显示结果。
- **表没有显示最后更改时间。** 该登录无法读取引擎的统计信息：请授予你的引擎标签页中列出的权限，或者等待表的行数更改两次。
- **缺少某个表。** 它位于该登录无法使用的架构中，或者在该数据库上被排除。请授予对其架构的 `USAGE` 权限，或者移除该排除项。
- **MySQL 表没有列。** 该登录需要 `REFERENCES`，如上所述：它可以显示表的列，而不授予对其行的任何读取权限。
- **Dataverse 环境提示它拒绝了该应用。** 把该应用作为应用程序用户添加到环境中，并为它分配能够读取这些表的安全角色，如 Microsoft Dataverse 标签页所述。
- **某个 Dataverse 表被跳过。** Dataverse 无法读取它，数据库页面上的 **已跳过的表** 会用 Dataverse 自己的话说明原因。如果该应用的安全角色无权读取该表，请授予它读取权限，然后选择 **立即收集**：所有被跳过的表都会马上被再次请求。
- **缺少某个 Dataverse 表。** 只有核心业务表和你自己的自定义表会被监视。请在 `tables` 中用它的逻辑名称指定它。

## 后续步骤

:::cards
- [表健康](/docs/data-observability/table-health): 每次采集了解到的关于每个表的信息，以及它推荐的警报。
- [检查与对账](/docs/data-observability/checks): 针对表中内容的规则。
:::
