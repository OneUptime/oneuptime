# 데이터베이스 연결

데이터 옵저버빌리티는 각 데이터베이스를 카탈로그만 읽는 로그인으로 읽습니다. 어떤 테이블과 뷰가 있는지, 그 열, 행 수, 크기, 그리고 언제 바뀌었는지입니다. 이 페이지에서는 각 엔진에 필요한 최소한의 권한, 프로브나 이미 실행 중인 Database Agent로 연결 문자열을 네트워크 안에 두는 방법, 그리고 나중에 데이터베이스를 변경, 제거 또는 삭제하는 방법을 설명합니다.

## 시작하기 전에

- **데이터베이스를 연결할 수 있는 역할**: 프로젝트 소유자, 프로젝트 관리자 또는 텔레메트리 관리자.
- **읽기 전용 로그인**. 아래 SQL 문으로 만듭니다. 나중에 추가하는 검사는 검사 대상 테이블의 행을 읽으므로, 그 테이블에 대한 `SELECT` 는 검사를 추가할 때에만 로그인에 부여하세요.

## 연결 주체 선택하기

**데이터 관측 가능성 > 데이터베이스** 에서 **데이터베이스 연결** 을 선택한 다음, 아래 중 하나를 고릅니다.

- **OneUptime이 연결합니다**: 연결 문자열을 붙여 넣습니다. 연결 문자열은 암호화되어 저장되고, OneUptime의 워커만 사용하며, 다시는 표시되지 않습니다.
- **내 네트워크의 프로브가 연결합니다**: 프로브 하나를 고르고, 그 프로브에서 연결 문자열을 담고 있는 환경 변수의 이름(예: `ORDERS_DB_URL`)을 지정합니다. 연결 문자열은 절대 네트워크 밖으로 나가지 않습니다. [사용자 지정 프로브](/docs/probe/custom-probe)를 참고하세요.
- **내 Database Agent가 연결합니다**: [Database Agent](/docs/telemetry/databases)가 이미 옆에서 실행 중인 데이터베이스 서버를 고르고, 그 서버에서 읽을 데이터베이스의 이름을 지정합니다(MySQL 및 MariaDB에서는 데이터베이스 이름을 비워 두면 해당 로그인이 읽을 수 있는 모든 데이터베이스를 지켜봅니다). 에이전트는 자체 환경의 로그인으로 데이터베이스를 읽으므로 OneUptime에는 로그인이 저장되지 않습니다. [Database Agent를 통해](#database-agent를-통해)를 참고하세요.

데이터 보안을 위해 이미 연결된 데이터베이스도 따로 연결하지 않아도 감시되며, [클라우드 연결](/docs/telemetry/cloud-accounts)이 찾은 모든 BigQuery 데이터 세트도 마찬가지입니다.

## 연결할 수 있는 데이터베이스

**데이터베이스** 아래의 **연결할 수 있는 데이터베이스** 에는 프로젝트가 이미 알고 있지만 아무도 연결하지 않은 항목이 나열됩니다. 트레이스가 통신하는 데이터베이스, 클라우드 계정에 있는 데이터베이스, Database Monitoring이 감시하는 데이터베이스입니다. **연결** 은 각 항목에 대해 알려진 정보로 양식을 채워 시작하며, 연결 문자열만 채우면 됩니다. **숨기기** 는 항목이 다시 나타나지 않게 합니다. 연결하기 전까지는 아무것도 읽지 않습니다.

## Database Agent를 통해

Database Agent는 이미 데이터베이스 서버에 접근해 그 메트릭을 보냅니다. 소유자가 켜면 그 서버의 PostgreSQL, MySQL, MariaDB 데이터베이스를 데이터 옵저버빌리티용으로도 읽을 수 있습니다. 에이전트의 `.env`에 `ONEUPTIME_DATA_OBSERVABILITY=true`를 추가하고 `docker compose up -d`를 실행하세요. 그 전까지 에이전트는 **데이터 관측 가능성 꺼짐** 으로 표시되며, 에이전트를 통해 연결된 데이터베이스에 해야 할 일이 표시됩니다.

OneUptime은 에이전트에게 읽을 데이터베이스(MySQL 또는 MariaDB 서버에서 데이터베이스 이름을 지정하지 않은 경우 접근 가능한 모든 비시스템 데이터베이스)와 실행할 차례가 된 검사를 알려 주며, 각 검사는 그 유형과 읽는 테이블 및 열로 전달됩니다. 문이나 로그인은 절대 보내지 않습니다. 에이전트는 OneUptime의 자체 수집기가 사용하는 것과 같은 고정된 형태로 모든 문을 직접 만들고, 각 문을 30초 제한이 있는 읽기 전용 트랜잭션에서 실행합니다. 검사가 가리키는 모든 테이블과 열이 방금 읽은 카탈로그에 있을 때에만 그 검사를 실행하고, 검사가 비교하는 모든 값을 바인딩하며, 검사마다 숫자 하나만 돌려보내고 행은 절대 돌려보내지 않습니다. **사용자 지정 SQL** 및 **실패한 행** 검사는 에이전트 소유자가 `ONEUPTIME_DATA_OBSERVABILITY_ALLOW_CUSTOM_SQL=true`를 설정한 곳에서만 실행됩니다. 다른 곳에서는 그렇다고 표시되며, 나머지 검사는 모두 실행됩니다.

에이전트는 `ONEUPTIME_DATA_OBSERVABILITY_DATABASE_USERNAME` 또는 수집기의 로그인으로 카탈로그를 읽고, `ONEUPTIME_DATA_OBSERVABILITY_CHECKS_USERNAME` 또는 카탈로그의 로그인으로 검사를 실행합니다. 각각에는 아래 탭에 나열된 권한만 부여하세요. 에이전트의 README에 모든 변수가 나와 있습니다.

## 엔진별 읽기 전용 로그인

:::tabs
@tab PostgreSQL
```sql
CREATE ROLE oneuptime_reader LOGIN PASSWORD '...';
GRANT CONNECT ON DATABASE orders TO oneuptime_reader;
GRANT USAGE ON SCHEMA public TO oneuptime_reader;
```

PostgreSQL 10 이상이 필요합니다. 연결 문자열은 `postgres://oneuptime_reader:...@orders-db.internal:5432/orders?sslmode=require` 입니다. OneUptime은 `pg_class`, `pg_stat_user_tables`, `pg_attribute` 를 읽습니다. 삽입, 업데이트, 삭제 카운터가 움직이면 테이블이 바뀐 것이고, 스캔 카운터가 움직이면 테이블이 읽힌 것입니다.
@tab MySQL and MariaDB
```sql
CREATE USER 'oneuptime_reader'@'%' IDENTIFIED BY '...';
GRANT SHOW VIEW, REFERENCES ON orders.* TO 'oneuptime_reader'@'%';
GRANT SELECT ON performance_schema.table_io_waits_summary_by_table TO 'oneuptime_reader'@'%';
```

MySQL 5.7 이상 또는 MariaDB 10.1 이상이 필요합니다. `performance_schema` 가 있으면 OneUptime이 수집과 수집 사이의 쓰기와 읽기를 볼 수 있습니다. 없더라도 `information_schema.TABLES` 로 각 테이블이 마지막으로 바뀐 시점은 알 수 있습니다. 데이터베이스를 지정하면 그 데이터베이스만 지켜보고, 비워 두고 `orders.*` 대신 `*.*` 에 권한을 부여하면 서버 자체 데이터베이스를 제외한, 로그인이 읽을 수 있는 모든 데이터베이스를 지켜봅니다.
@tab SQL Server
```sql
CREATE LOGIN oneuptime_reader WITH PASSWORD = '...';
CREATE USER oneuptime_reader FOR LOGIN oneuptime_reader;
GRANT VIEW DEFINITION TO oneuptime_reader;
GRANT VIEW DATABASE STATE TO oneuptime_reader;
```

`VIEW DATABASE STATE` 가 있으면 OneUptime이 크기, 마지막 업데이트, 마지막 읽기를 읽을 수 있습니다.
@tab Amazon Redshift
```sql
CREATE USER oneuptime_reader PASSWORD '...';
GRANT USAGE ON SCHEMA public TO oneuptime_reader;
ALTER USER oneuptime_reader SYSLOG ACCESS UNRESTRICTED;
```

클러스터 또는 작업 그룹 엔드포인트에 `postgres://oneuptime_reader:...@cluster.abc123.us-east-1.redshift.amazonaws.com:5439/dev?sslmode=require` 같은 PostgreSQL 연결 문자열로 연결합니다. `SYSLOG ACCESS UNRESTRICTED` 가 있으면 OneUptime이 행 수와 크기, 모든 사용자의 마지막 쓰기와 읽기, 그리고 쿼리 로그에서 리니지를 읽을 수 있습니다. 없더라도 테이블의 행 수가 바뀌면 언제 바뀌었는지는 알 수 있습니다.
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

Snowflake는 키 페어 인증을 사용해 SQL API로 읽습니다. JSON으로 연결합니다.

```json
{ "account": "myorg-myaccount", "user": "ONEUPTIME_READER", "privateKey": "-----BEGIN PRIVATE KEY-----\n...\n-----END PRIVATE KEY-----", "database": "ANALYTICS", "warehouse": "CHECKS_WH", "role": "ONEUPTIME_READER" }
```

카탈로그는 웨어하우스가 필요 없는 `SHOW` 로 읽으므로, 수집에는 크레딧이 들지 않습니다. 웨어하우스에서는 검사만, 지정한 일정에 따라 실행됩니다.
@tab Google BigQuery
클라우드 연결이 찾은 모든 데이터 세트는 그 연결의 서비스 계정으로 감시됩니다. 카탈로그를 읽도록 프로젝트에 대해 **BigQuery Metadata Viewer** 와 **BigQuery Job User** 를, 검사가 읽는 테이블에 대해 **BigQuery Data Viewer** 를, 작업에서 리니지를 얻도록 **BigQuery Resource Viewer** 를 부여하세요.

각 수집은 데이터 세트의 `__TABLES__`(행 수, 바이트, 마지막 변경을 비용 없이 제공)와 `INFORMATION_SCHEMA.COLUMNS`(BigQuery의 최소 과금 단위인 10MB로 과금)를 읽습니다. 클라우드 연결 없이 데이터 세트를 연결하려면 서비스 계정 키가 담긴 JSON을 입력합니다.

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

ClickHouse는 HTTP 인터페이스로 읽으며, 포트는 TLS를 쓰면 8443(ClickHouse Cloud), 쓰지 않으면 8123입니다. 예: `clickhouse://oneuptime_reader:...@abc123.us-east-1.aws.clickhouse.cloud:8443/analytics`. 데이터베이스 이름을 지정하면 그 데이터베이스만 감시하고, 생략하면 서버 자체의 데이터베이스를 뺀 모든 데이터베이스를 감시합니다. `system.parts` 로 OneUptime이 각 삽입을 볼 수 있고(병합은 세지 않음), 서버가 보관하는 경우 `system.part_log` 에서 각 삽입의 시각을, `system.query_log` 에서 마지막 읽기와 리니지를 한 시간에 한 번 얻습니다. 모든 문은 읽기 전용으로 실행되므로, 쓰기가 가능한 로그인이라도 쓸 수 없습니다.
@tab Databricks
```sql
GRANT USE CATALOG, BROWSE ON CATALOG main TO `oneuptime-reader`;
GRANT USE SCHEMA ON CATALOG main TO `oneuptime-reader`;
GRANT USE CATALOG ON CATALOG system TO `oneuptime-reader`;
GRANT USE SCHEMA, SELECT ON SCHEMA system.access TO `oneuptime-reader`;
```

Unity Catalog의 카탈로그 하나가 데이터베이스 하나입니다. 서비스 주체로 연결하거나, `clientId` 와 `clientSecret` 대신 개인용 액세스 토큰을 `"token"` 으로 지정해 연결합니다.

```json
{ "host": "adb-1234567890123456.7.azuredatabricks.net", "clientId": "...", "clientSecret": "...", "catalog": "main", "warehouseId": "abc123def456" }
```

카탈로그, 그 열, 각 Delta 테이블의 마지막 커밋은 SQL 웨어하우스 없이 Unity Catalog의 REST API에서 가져오므로, 수집에는 컴퓨팅 비용이 들지 않습니다. 검사, 그리고 한 시간에 한 번 `system.access.table_lineage` 에서 가져오는 리니지와 마지막 읽기는 지정한 SQL 웨어하우스에서 실행됩니다. 서비스 주체에 그 웨어하우스에 대한 **Can use** 를 부여하세요.
@tab Oracle
```sql
CREATE USER oneuptime_reader IDENTIFIED BY "...";
GRANT CREATE SESSION TO oneuptime_reader;
GRANT READ ON sales.orders TO oneuptime_reader;
GRANT SELECT_CATALOG_ROLE TO oneuptime_reader;
```

Oracle Database 12.1 이상이 필요합니다. Oracle은 Oracle 클라이언트를 설치하지 않고 자체 프로토콜로 읽습니다: `oracle://oneuptime_reader:...@orders-db.internal:1521/ORCLPDB1`. 로그인은 읽을 수 있는 테이블만 봅니다. 모니터링할 각 테이블에 `READ`를 부여하세요. 쿼리는 할 수 있지만 잠그거나 변경할 수는 없습니다. `SELECT_CATALOG_ROLE`로 OneUptime은 모든 테이블의 크기를 읽고, `ALL_TAB_MODIFICATIONS`는 각 테이블의 마지막 통계 이후의 삽입, 업데이트, 삭제와 마지막 변경 시각을 제공합니다.
@tab Amazon Athena
하나의 Glue 데이터베이스가 하나의 데이터베이스입니다. 테이블과 뷰, 그 열과 통계, 각 Iceberg 테이블의 마지막 커밋은 Glue Data Catalog API에서 읽으며, 데이터는 읽지 않고 비용도 들지 않습니다. 검사는 지정한 워크그룹에서 Athena 쿼리로 실행됩니다. `glue:GetDatabase`와 `glue:GetTables`를 호출할 수 있고, 검사를 위해 테이블 데이터에 대한 읽기 권한으로 워크그룹에서 Athena 쿼리를 실행할 수 있는 IAM 사용자 또는 역할의 키로 연결하세요:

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

MongoDB 4.4 이상이 필요합니다. MongoDB는 자체 드라이버로 읽습니다: `mongodb+srv://oneuptime_reader:...@cluster0.example.mongodb.net/` 또는 레플리카 세트의 호스트를 지정한 `mongodb://`. 경로에 데이터베이스가 있으면 그 데이터베이스만 모니터링합니다. 없으면 로그인이 읽을 수 있는 모든 데이터베이스를 모니터링하며, `readAnyDatabase` 대신 `{ role: "read", db: "orders" }`를 부여하면 하나로 제한됩니다. 각 컬렉션의 문서, 크기, 쓰기는 `$collStats`에서, 마지막으로 문서를 받은 시각은 가장 최신 `_id`에서 가져옵니다. 필드는 검증기의 JSON 스키마에서, 없으면 가장 최신 문서 100개의 필드 이름과 유형에서 가져오며, 데이터베이스 안에서 계산되므로 어떤 값도 밖으로 나가지 않습니다. 문서는 세컨더리가 있으면 세컨더리에서 읽고, 사용자 지정 검사는 JSON 형식의 집계 파이프라인입니다.
@tab Microsoft Dataverse
OneUptime은 앱으로 환경에 로그인합니다. Microsoft Entra ID에 앱을 등록하고 클라이언트 시크릿을 만듭니다. 그런 다음 그 앱을 애플리케이션 사용자로 환경에 추가합니다: Power Platform admin center에서 환경을 열고 **Settings** > **Users + permissions** > **Application users** > **New app user** 를 선택합니다. 감시할 테이블을 읽을 수 있는 보안 역할을 부여하세요.

JSON으로 연결합니다.

```json
{ "environmentUrl": "https://contoso.crm.dynamics.com", "tenantId": "72f988bf-86f1-41af-91ab-2d7cd011db47", "clientId": "11111111-2222-3333-4444-555555555555", "clientSecret": "..." }
```

또는 Dataverse SDK에서 쓰는 형식의 Dataverse 연결 문자열로 연결합니다: `AuthType=ClientSecret;Url=https://contoso.crm.dynamics.com;ClientId=...;ClientSecret=...`. 테넌트를 생략하면 환경이 자신이 속한 테넌트를 알려 줍니다.

환경에는 자체 테이블이 수백 개 있으므로, 다음 테이블만 감시합니다. 핵심 비즈니스 테이블(`account`, `contact`, `lead`, `opportunity`, `quote`, `salesorder`, `invoice`, `product`, `incident`, `email`, `phonecall`, `appointment`, `task`, `annotation`)과 직접 만든 사용자 지정 테이블입니다. 이름이 `msdyn_`, `adx_` 또는 다른 `ms` 접두사로 시작하는 Microsoft 앱의 테이블은 제외됩니다. 그 밖의 테이블도 감시하려면 논리적 이름으로 지정하세요: `"tables": ["msdyn_workorder", "systemuser"]`.

Web API는 5분마다 각 테이블의 정의, 행 수, 가장 최신 `modifiedon` 을 제공합니다. 이것이 테이블이 마지막으로 바뀐 시점입니다. 행 수는 Dataverse가 하루에 한 번 세는 값에서 가져오므로, 최대 하루까지 늦을 수 있습니다. 열은 한 시간에 한 번 읽습니다. 각 수집은 요청을 2개 보내고, 감시하는 테이블마다 1개씩 더 보냅니다. 이 요청들은 앱의 한도인 5분당 6,000개 요청에 포함됩니다. Dataverse가 잠시 실패하거나 몇 초 기다리라고 한 요청은 최대 2번까지 다시 보냅니다. 더 오래 기다리라고 하면 나머지 읽기는 다음 수집까지 기다립니다. Dataverse가 읽을 수 없는 테이블은 Dataverse 자체의 오류 코드 및 메시지와 함께 그 테이블만 제외되며, 다음 시도 때까지 건너뜁니다. 다음 시도는 1시간 후이고, 그다음은 2시간 후, 4시간 후로 간격이 늘어나며 최대 하루까지입니다. 건너뛴 테이블은 데이터베이스 페이지의 **건너뛴 테이블** 에 나열됩니다. **지금 수집** 을 누르면 이 테이블들을 모두 즉시 다시 요청하며, 환경의 테이블이나 테이블을 읽는 앱이 바뀌어도 마찬가지입니다. 테이블을 더 이상 읽지 않으려면 그 테이블을 제외하세요.

검사는 환경의 TDS 엔드포인트(포트 1433 또는 5558)에서 같은 앱으로 로그인해 읽기 전용 SQL로 실행됩니다. TDS 엔드포인트는 관리자가 끄지 않았다면 켜져 있습니다. TDS 엔드포인트에 사용자 수준 액세스 제어가 켜져 있으면, 앱의 역할에 **Allow user to access TDS endpoint** 권한이 필요합니다. 이 SQL은 정규식, `WITH`, 샘플링을 지원하지 않으므로 Dataverse의 검사는 모든 행을 읽습니다.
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

## 읽는 항목과 주기

| 항목 | 시점 |
| --- | --- |
| 테이블, 뷰, 열, 행 수, 크기, 마지막 변경 | 5분마다 |
| 검사 | 각 검사의 설정에 따라 15분, 1시간, 6시간 또는 하루마다 |
| 쿼리 기록에서 얻는 리니지와 마지막 읽기 | 한 시간에 한 번, 마지막으로 읽은 시점까지 거슬러 올라가며 |

모든 문은 읽기 전용으로 실행되며, 엔진이 지원하면 문 시간 제한과 잠금 시간 제한이 걸립니다. Snowflake, Databricks, BigQuery, Athena, ClickHouse 또는 Dataverse가 429, 503 또는 너무 바쁘다는 자체 응답으로 잠시 거절하거나 실패한 요청은 최대 2번, 수집당 대기 시간 1분 이내로 다시 보내며, 문이 두 번 실행될 수 있는 방식으로는 절대 다시 보내지 않습니다. 연결 문자열은 절대 로그에 남지 않으며, 모든 오류 메시지에서 제거됩니다. 로그인이 읽을 수 없는 통계는 수집 실패로 처리하지 않고, 데이터베이스에 경고를 남긴 채 제외합니다. OneUptime Cloud에서는 사설 주소로의 연결이 거부되므로 프로브를 사용하세요.

## 데이터베이스 관리하기

각 데이터베이스에는 **설정** 페이지가 있습니다. **데이터베이스** 에 있는 해당 행이나 그 메뉴에서 **설정** 을 선택하세요.

- **세부 정보 편집** 은 이름을 바꿉니다. 데이터 보안에도 같은 이름이 표시됩니다.
- **연결 변경** 은 새 로그인, 다른 프로브 또는 Database Agent를 지정합니다. 저장된 연결 문자열은 다시 표시되지 않으므로, 유지하려면 필드를 비워 두세요. 데이터베이스를 Database Agent로 옮기면 저장된 연결 문자열이 삭제됩니다. 단, 데이터 보안이 그 연결 문자열로 데이터베이스의 콘텐츠를 샘플링하는 경우에는 삭제되지 않습니다.
- **개요** 의 **감시 중지** 는 한동안 읽기를 멈추고 테이블과 그 기록을 유지합니다. **다시 감시** 로 다시 시작합니다.
- **데이터 관측 가능성에서 제거** 는 읽기를 멈추고 테이블, 그 검사, 그 기록을 지웁니다. 데이터 보안은 데이터베이스와 그 연결, 스캔에서 찾은 내용을 유지하며, 데이터베이스는 **연결할 수 있는 데이터베이스** 에 다시 표시됩니다.
- **데이터베이스 삭제** 는 데이터 옵저버빌리티와 데이터 보안이 보관하는 내용과 함께 데이터베이스를 OneUptime에서 삭제합니다. 확인 창에 삭제되는 항목이 먼저 나열됩니다.

여기의 데이터베이스는 데이터 보안의 데이터 저장소이기도 합니다. 데이터 보안이 이 데이터베이스를 사용하는 동안(데이터 보안이 데이터베이스를 찾았거나, 누군가 데이터 보안에 추가했거나, 데이터베이스에 대한 발견 사항, 이슈, 스캔, 소유자 또는 처리 기록이 있는 경우), 데이터베이스를 삭제할 수 있는 사람은 데이터 보안의 데이터 저장소를 삭제할 수 있는 사용자뿐이며, 데이터 보안이 콘텐츠 샘플링에 사용하는 연결을 변경할 수 있는 사람은 데이터 저장소를 편집할 수 있는 사용자뿐입니다. 설정 페이지는 해당 버튼이 있는 곳에서 이를 알려 줍니다. 데이터베이스를 감시하는 모니터는 데이터베이스가 사라져도 유지됩니다. **모니터** 에서 삭제하세요.

## 읽기 복제본

PostgreSQL이나 SQL Server의 읽기 복제본은 쓰기 카운터가 움직이지 않으므로, 테이블이 바뀌는데도 바뀌지 않은 것처럼 보일 수 있습니다. OneUptime은 복제본임을 알아보고 카운터를 제외한 뒤 데이터베이스에 그렇다고 표시하며, 테이블의 크기와 행 수로 대체합니다. 가능하면 프라이머리를 연결하거나, 중요한 테이블에는 [Freshness 열](/docs/data-observability/table-health)을 지정하세요.

## 스토리지 경로

의존하는 모든 것이 데이터베이스에 있지는 않습니다. 매일 밤 버킷에 도착하는 내보내기 파일도 어떤 테이블만큼 늦거나 적을 수 있습니다. **스토리지 경로** 아래에서 [클라우드 연결](/docs/telemetry/cloud-accounts)이 찾은 Amazon S3, Google Cloud Storage, Azure 스토리지 계정의 버킷에 대해 **경로 편집** 을 선택하고, 중요한 경로를 한 줄에 하나씩 지정하세요. Azure에서는 각 경로를 컨테이너 이름으로 시작하세요.

그러면 각 경로가 **테이블** 아래에 표시됩니다. 가장 최신 객체가 마지막 변경 시점이고, 객체가 행이며, 그 크기가 크기이고, 같은 경고가 적용됩니다. 이름, 크기, 시각만 읽으며 객체 자체는 읽지 않습니다. 10000개보다 많은 객체가 있는 경로는 정확한 수, 크기, 가장 최신 객체를 알 수 없으며 그렇다고 표시됩니다. 더 좁은 경로를 지정하세요.

## 문제 해결

- **데이터베이스에 "Database Agent 준비 안 됨"이 표시됩니다.** 에이전트가 지금은 데이터베이스를 읽을 수 없으며, 데이터베이스 페이지에 이유가 나옵니다. 서버에 연결된 Database Agent가 없거나, 에이전트가 데이터 옵저버빌리티에 대해 꺼져 있거나(`ONEUPTIME_DATA_OBSERVABILITY=true`로 켭니다), 응답이 없거나, 너무 오래되었거나(`install.sh`를 다시 실행하세요), PostgreSQL도 MySQL도 아닌 서버에 있는 경우입니다.
- **데이터베이스에 "실패"가 표시됩니다.** 메시지에 이유가 나옵니다. OneUptime이 도달할 수 없는 호스트, 거부된 로그인, 서버가 받아들이지 않는 TLS 모드 같은 것입니다. 네트워크 안에 있는 데이터베이스라면 프로브를 통해 연결하세요. Snowflake, Databricks, BigQuery, Athena, ClickHouse, Dataverse의 경우 메시지에 읽고 있던 대상, 서비스 자체의 오류 코드와 메시지, 그리고 서비스가 제공한다면 그 지원팀이 추적할 수 있는 요청 ID 또는 쿼리 ID가 나옵니다. **지금 수집** 을 누르면 즉시 다시 시도하며, 페이지에 결과가 표시됩니다.
- **테이블에 마지막 변경이 표시되지 않습니다.** 로그인이 엔진의 통계를 읽을 수 없습니다. 엔진 탭에 나열된 권한을 부여하거나, 테이블의 행 수가 두 번 바뀔 때까지 기다리세요.
- **테이블이 보이지 않습니다.** 로그인이 사용할 수 없는 스키마에 있거나, 데이터베이스에서 제외되어 있습니다. 그 스키마에 대한 `USAGE` 를 부여하거나, 제외를 해제하세요.
- **MySQL 테이블에 열이 없습니다.** 로그인에 위와 같이 `REFERENCES` 가 필요합니다. 테이블의 행을 읽을 권한은 주지 않으면서 테이블의 열을 보여 줍니다.
- **Dataverse 환경이 앱을 거부했다고 표시됩니다.** Microsoft Dataverse 탭에 나온 대로, 테이블을 읽을 수 있는 보안 역할과 함께 앱을 애플리케이션 사용자로 환경에 추가하세요.
- **Dataverse 테이블을 건너뜁니다.** Dataverse가 그 테이블을 읽을 수 없었으며, 데이터베이스 페이지의 **건너뛴 테이블** 에 그 이유가 Dataverse 자체의 표현으로 나옵니다. 앱의 보안 역할이 그 테이블을 읽을 수 없다면 읽기 권한을 부여한 다음 **지금 수집** 을 선택하세요. 건너뛴 모든 테이블을 즉시 다시 요청합니다.
- **Dataverse 테이블이 보이지 않습니다.** 핵심 비즈니스 테이블과 직접 만든 사용자 지정 테이블만 감시합니다. 그 테이블을 논리적 이름으로 `tables` 에 지정하세요.

## 다음 단계

:::cards
- [테이블 상태](/docs/data-observability/table-health): 각 수집이 모든 테이블에 대해 알아내는 것과 권장하는 경고.
- [검사 및 대사](/docs/data-observability/checks): 테이블에 담긴 내용에 대한 규칙.
:::
