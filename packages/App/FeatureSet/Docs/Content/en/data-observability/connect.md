# Connect a Database

Data Observability reads each database with a login that only reads its catalog: which tables and views it holds, their columns, rows and size, and when they changed. This page gives the least each engine needs, how to keep the connection string inside your network with a probe or the Database Agent you already run, and how to change, remove or delete a database later.

## Before you begin

- **A role that can connect databases**: Project Owner, Project Admin or Telemetry Admin.
- **A read-only login**, made with the statements below. Checks you add later read rows of the tables they check, so give the login `SELECT` on those tables only when you add one.

## Choose who connects

On **Data Observability > Databases**, choose **Connect a Database**, then:

- **OneUptime connects**: paste a connection string. It is stored encrypted, used only by OneUptime's workers, and never shown again.
- **A probe in my network connects**: pick one of your probes and name the environment variable on the probe that holds the connection string, such as `ORDERS_DB_URL`. The connection string never leaves your network. See [Custom Probes](/docs/probe/custom-probe).
- **My Database Agent connects**: pick the database server whose [Database Agent](/docs/telemetry/databases) already runs beside it, and name the database on it to read (or leave the database name empty on MySQL and MariaDB to watch every database its login can read). The agent reads it with logins of its own environment, so no login is saved in OneUptime. See [Through a Database Agent](#through-a-database-agent).

A database already connected for Data Security is watched too, with nothing to connect, and so is every BigQuery dataset your [cloud connection](/docs/telemetry/cloud-accounts) found.

## Databases you could connect

**Databases You Could Connect**, under **Databases**, lists what your project already knows of and nobody has connected: databases your traces talk to, ones in your cloud accounts, and ones Database Monitoring watches. **Connect** starts the form from what is known of each, with a connection string to fill in. **Dismiss** keeps one from coming back. Nothing is read until you connect it.

## Through a Database Agent

A Database Agent already reaches its database server and sends its metrics. It can read that server's PostgreSQL, MySQL and MariaDB databases for Data Observability too, once its owner turns it on: add `ONEUPTIME_DATA_OBSERVABILITY=true` to the agent's `.env` and run `docker compose up -d`. Until then, the agent is listed with **Data Observability off**, and a database connected through it says what to do.

OneUptime tells the agent which database to read (or every accessible non-system database on a MySQL or MariaDB server when no database is named) and which checks are due, each as its type and the table and columns it reads. It never sends a statement or a login. The agent builds every statement itself, from the same fixed shapes OneUptime's own collectors use, and runs each in a read-only transaction with a 30-second limit. It runs a check only when every table and column it names is in the catalog it has just read, binds every value the check compares with, and sends back one number per check, never a row. **Custom SQL** and **Failing Rows** checks run only where the agent's owner sets `ONEUPTIME_DATA_OBSERVABILITY_ALLOW_CUSTOM_SQL=true`; elsewhere they say so, and every other check runs.

The agent reads the catalog with `ONEUPTIME_DATA_OBSERVABILITY_DATABASE_USERNAME`, or the collector's login, and runs checks with `ONEUPTIME_DATA_OBSERVABILITY_CHECKS_USERNAME`, or the catalog's login: give each only what the tabs below list for it. The agent's README lists every variable.

## A read-only login, per engine

:::tabs
@tab PostgreSQL
```sql
CREATE ROLE oneuptime_reader LOGIN PASSWORD '...';
GRANT CONNECT ON DATABASE orders TO oneuptime_reader;
GRANT USAGE ON SCHEMA public TO oneuptime_reader;
```

Requires PostgreSQL 10 or later. The connection string: `postgres://oneuptime_reader:...@orders-db.internal:5432/orders?sslmode=require`. OneUptime reads `pg_class`, `pg_stat_user_tables` and `pg_attribute`: a table changed when its insert, update or delete counters moved, and was read when its scan counters did.
@tab MySQL and MariaDB
```sql
CREATE USER 'oneuptime_reader'@'%' IDENTIFIED BY '...';
GRANT SHOW VIEW, REFERENCES ON orders.* TO 'oneuptime_reader'@'%';
GRANT SELECT ON performance_schema.table_io_waits_summary_by_table TO 'oneuptime_reader'@'%';
```

Requires MySQL 5.7 or later, or MariaDB 10.1 or later. `performance_schema` lets OneUptime see writes and reads between collections; without it, `information_schema.TABLES` still says when each table last changed. Name a database to watch only it, or leave it out (and grant on `*.*` instead of `orders.*`) to watch every database the login can read except the server's own.
@tab SQL Server
```sql
CREATE LOGIN oneuptime_reader WITH PASSWORD = '...';
CREATE USER oneuptime_reader FOR LOGIN oneuptime_reader;
GRANT VIEW DEFINITION TO oneuptime_reader;
GRANT VIEW DATABASE STATE TO oneuptime_reader;
```

`VIEW DATABASE STATE` lets OneUptime read sizes, last updates and last reads.
@tab Amazon Redshift
```sql
CREATE USER oneuptime_reader PASSWORD '...';
GRANT USAGE ON SCHEMA public TO oneuptime_reader;
ALTER USER oneuptime_reader SYSLOG ACCESS UNRESTRICTED;
```

Connect with a PostgreSQL connection string to the cluster or workgroup endpoint, such as `postgres://oneuptime_reader:...@cluster.abc123.us-east-1.redshift.amazonaws.com:5439/dev?sslmode=require`. `SYSLOG ACCESS UNRESTRICTED` lets OneUptime read row counts and sizes, every user's last writes and reads, and lineage from the query log. Without it, a table's rows changing still says when it changed.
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

Snowflake is read over its SQL API with key-pair authentication. Connect with JSON:

```json
{ "account": "myorg-myaccount", "user": "ONEUPTIME_READER", "privateKey": "-----BEGIN PRIVATE KEY-----\n...\n-----END PRIVATE KEY-----", "database": "ANALYTICS", "warehouse": "CHECKS_WH", "role": "ONEUPTIME_READER" }
```

The catalog is read with `SHOW`, which needs no warehouse, so collection costs no credits. Only checks run on the warehouse, on the schedule you give them.
@tab Google BigQuery
Every dataset your cloud connection found is watched with that connection's service account. Give it **BigQuery Metadata Viewer** and **BigQuery Job User** on the project to read the catalog, **BigQuery Data Viewer** on the tables your checks read, and **BigQuery Resource Viewer** for lineage from its jobs.

Each collection reads the dataset's `__TABLES__` (rows, bytes and last change, at no cost) and its `INFORMATION_SCHEMA.COLUMNS` (billed at BigQuery's 10 MB minimum). To connect a dataset without a cloud connection, give JSON with a service account key:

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

ClickHouse is read over its HTTP interface, port 8443 with TLS (ClickHouse Cloud) or 8123 without: `clickhouse://oneuptime_reader:...@abc123.us-east-1.aws.clickhouse.cloud:8443/analytics`. Name a database to watch only it, or leave it out to watch every database but the server's own. `system.parts` lets OneUptime see each insert (a merge does not count), `system.part_log`, where the server keeps it, gives each insert's time, and `system.query_log` gives last reads and lineage once an hour. Every statement runs read-only, so even a login that could write cannot.
@tab Databricks
```sql
GRANT USE CATALOG, BROWSE ON CATALOG main TO `oneuptime-reader`;
GRANT USE SCHEMA ON CATALOG main TO `oneuptime-reader`;
GRANT USE CATALOG ON CATALOG system TO `oneuptime-reader`;
GRANT USE SCHEMA, SELECT ON SCHEMA system.access TO `oneuptime-reader`;
```

One Unity Catalog catalog is one database. Connect with a service principal, or with a personal access token as `"token"` in place of `clientId` and `clientSecret`:

```json
{ "host": "adb-1234567890123456.7.azuredatabricks.net", "clientId": "...", "clientSecret": "...", "catalog": "main", "warehouseId": "abc123def456" }
```

The catalog, its columns and each Delta table's last commit come from Unity Catalog's REST API with no SQL warehouse, so collection costs no compute. Checks, and lineage and last reads from `system.access.table_lineage` once an hour, run on the SQL warehouse you name; give the service principal **Can use** on it.
@tab Oracle
```sql
CREATE USER oneuptime_reader IDENTIFIED BY "...";
GRANT CREATE SESSION TO oneuptime_reader;
GRANT READ ON sales.orders TO oneuptime_reader;
GRANT SELECT_CATALOG_ROLE TO oneuptime_reader;
```

Requires Oracle Database 12.1 or later. Oracle is read over its own protocol, with no Oracle client to install: `oracle://oneuptime_reader:...@orders-db.internal:1521/ORCLPDB1`. The login sees the tables it may read: grant `READ` on each one to watch, which lets it query them and never lock or change them. `SELECT_CATALOG_ROLE` lets OneUptime read every table's size, and `ALL_TAB_MODIFICATIONS` gives each table's inserts, updates and deletes since its last statistics, and when it last changed.
@tab Amazon Athena
One Glue database is one database. Its tables and views, their columns and statistics, and each Iceberg table's last commit come from the Glue Data Catalog's API, which reads no data and costs nothing. Checks run as Athena queries in the workgroup you name. Connect with the keys of an IAM user or role that may call `glue:GetDatabase` and `glue:GetTables`, and for checks run Athena queries in the workgroup with read access to the tables' data:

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

Requires MongoDB 4.4 or later. MongoDB is read over its own driver: `mongodb+srv://oneuptime_reader:...@cluster0.example.mongodb.net/`, or `mongodb://` with a replica set's hosts. A database in the path is the only one watched; without one, every database the login may read is watched, and `{ role: "read", db: "orders" }` in place of `readAnyDatabase` limits it to one. Each collection's documents, size and writes come from `$collStats`, and when it last took a document from its newest `_id`. Its fields come from its validator's JSON schema, or else from the names and types of the fields of its 100 newest documents, worked out in the database so no value leaves it. Documents are read on a secondary where there is one, and a custom check is an aggregation pipeline, as JSON.
@tab Microsoft Dataverse
OneUptime signs in to the environment as an app. Register one in Microsoft Entra ID and give it a client secret. Then add it to the environment as an application user: in the Power Platform admin center, open the environment, then **Settings** > **Users + permissions** > **Application users** > **New app user**. Give it a security role that may read the tables you watch.

Connect with JSON:

```json
{ "environmentUrl": "https://contoso.crm.dynamics.com", "tenantId": "72f988bf-86f1-41af-91ab-2d7cd011db47", "clientId": "11111111-2222-3333-4444-555555555555", "clientSecret": "..." }
```

Or with a Dataverse connection string, as its SDKs take it: `AuthType=ClientSecret;Url=https://contoso.crm.dynamics.com;ClientId=...;ClientSecret=...`. Leave the tenant out and the environment says which one it is in.

An environment holds hundreds of tables of its own, so only these are watched: the core business tables (`account`, `contact`, `lead`, `opportunity`, `quote`, `salesorder`, `invoice`, `product`, `incident`, `email`, `phonecall`, `appointment`, `task` and `annotation`) and your own custom tables. The tables of Microsoft's apps, whose names start with `msdyn_`, `adx_` or another `ms` prefix, are left out. Name any other table by its logical name to watch it too: `"tables": ["msdyn_workorder", "systemuser"]`.

Every five minutes the Web API gives each table's definition, its rows and its newest `modifiedon`, which is when it last changed. The rows come from the count Dataverse takes once a day, so they lag by up to a day. The columns are read once an hour. Each collection makes two requests, and one more per watched table, against the app's limit of 6,000 requests in five minutes. A request Dataverse fails for a moment, or asks to wait a few seconds for, is sent again, twice at most; when it asks to wait longer, the rest of the reads wait for the next collection. A table Dataverse cannot read is left out on its own, with Dataverse's own error code and message, and skipped until its next try: an hour later, then two hours, then four, up to a day. The database's page lists the skipped tables under **Skipped Tables**. **Collect Now** asks them all again at once, and so does a change to the environment's tables or to the app that reads them. Exclude a table to stop reading it.

Checks run as read-only SQL on the environment's TDS endpoint, on port 1433 or 5558, signed in as the same app. It is on unless an admin turned it off. Where user level access control for it is on, the app's role needs the **Allow user to access TDS endpoint** privilege. Its SQL has no regular expressions, no `WITH` and no sample, so a check there reads every row.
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

## What is read, and how often

| What | When |
| --- | --- |
| Tables, views, columns, rows, size and last change | Every five minutes |
| Checks | Every 15 minutes, hour, 6 hours or day, as each says |
| Lineage and last reads from query history | Once an hour, back to the last read |

Every statement runs read-only, with a statement and lock timeout where the engine has them. A request that Snowflake, Databricks, BigQuery, Athena, ClickHouse or Dataverse turns away or fails for a moment, with a 429, a 503 or its own answer that it is too busy, is sent again, twice at most and within a minute of waiting per collection, and never in a way that could run a statement twice. The connection string is never logged and is taken out of every error. A statistic the login may not read is left out with a warning on the database, never a failed collection. Connections to private addresses are refused on OneUptime Cloud: use a probe.

## Manage a database

Each database has a **Settings** page: choose **Settings** on its row under **Databases**, or in its menu.

- **Edit Details** renames it. Data Security shows the same name.
- **Change Connection** gives it a new login, another probe, or a Database Agent. A saved connection string is never shown again: leave the field empty to keep it. Moving a database to a Database Agent deletes its saved connection string, unless Data Security samples the database's content with it.
- **Stop Watching**, on its **Overview**, stops reading it for a while and keeps its tables and their history. **Watch Again** starts again. Until it is read again, its tables show **Not watched** in place of their freshness: none of them is called late, and a data product is judged by its other tables.
- **Remove from Data Observability** stops reading it and forgets its tables, their checks and their history. Data Security keeps the database, its connection and what its scans found, and it is offered again under **Databases You Could Connect**.
- **Delete Database** deletes it from OneUptime, with what Data Observability and Data Security keep of it. The confirmation lists what goes first.

A database here is also Data Security's data store. While Data Security relies on it (it found the database, someone added it there, or it holds findings, issues, scans, owners or a record of processing of it), only someone who may delete Data Security's data stores can delete it, and only someone who may edit them can change the connection Data Security samples content with. Settings says so where its button is. Monitors that watch a database are kept when it goes: delete them in **Monitors**.

## Read replicas

A PostgreSQL or SQL Server read replica does not move its write counters, so a table there can look unchanged while it changes. OneUptime sees that it is a replica, leaves the counters out, says so on the database, and falls back to the table's size and rows. Connect the primary where you can, or name a [freshness column](/docs/data-observability/table-health) for the tables that matter.

## Storage paths

Not everything you rely on is in a database. An export that lands in a bucket every night is as late, or as short, as any table. Under **Storage Paths**, choose **Edit Paths** for a bucket your [cloud connection](/docs/telemetry/cloud-accounts) found, on Amazon S3, Google Cloud Storage or an Azure storage account, and name the paths that matter, one per line. On Azure, start each with its container's name.

Each path then shows under **Tables**: its newest object is when it last changed, its objects are its rows, and their size its size, and the same alerts apply. Only names, sizes and times are read, never an object. A path holding more than 10000 objects has no exact count, size or newest object, and says so: name a narrower one.

## Troubleshooting

- **The database shows Database Agent not ready.** The agent cannot read it now, and the database's page says why: its server has no Database Agent connected, or the agent is off for Data Observability (`ONEUPTIME_DATA_OBSERVABILITY=true` turns it on), not heard from, too old (run its `install.sh` again), or on a server that is not PostgreSQL or MySQL.
- **The database shows Failed.** Its message says why: a host OneUptime cannot reach, a login refused, a TLS mode the server does not accept. For a database inside your network, connect it through a probe. For Snowflake, Databricks, BigQuery, Athena, ClickHouse and Dataverse, it names what was being read, the service's own error code and message, and the request or query ID its support can trace, where it gives one. **Collect Now** tries again at once, and the page shows how it went.
- **Tables show no last change.** The login cannot read the engine's statistics: grant what your engine's tab lists, or wait for a table's rows to change twice.
- **A table is missing.** It is in a schema the login cannot use, or it is excluded on the database. Grant `USAGE` on its schema, or remove the exclusion.
- **A MySQL table has no columns.** The login needs `REFERENCES`, as above: it shows a table's columns without giving any read of its rows.
- **A Dataverse environment says it refused the app.** Add the app to the environment as an application user, with a security role that may read the tables, as on the Microsoft Dataverse tab.
- **A Dataverse table is skipped.** Dataverse could not read it, and **Skipped Tables** on the database's page says why, in Dataverse's own words. If the app's security role may not read the table, give it read access, then choose **Collect Now**: every skipped table is asked again at once.
- **A Dataverse table is missing.** Only the core business tables and your own custom tables are watched. Name it in `tables`, by its logical name.

## Next steps

:::cards
- [Table Health](/docs/data-observability/table-health): What each collection learns about every table, and the alerts it recommends.
- [Checks and Reconciliations](/docs/data-observability/checks): Rules on what a table holds.
:::
