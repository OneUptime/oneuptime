# سلامت OneUptime

OneUptime هر ۵ دقیقه خودش را بررسی می‌کند: پایگاه‌های داده‌اش، کارهای پس‌زمینه‌اش، پراب‌هایش، نشانی‌اش و تنظیماتش. آنچه نیاز به توجه دارد بالای **سلامت OneUptime** در داشبورد مدیریت فهرست می‌شود، بدترین اول. روی سرور، `npm run doctor` در Docker Compose، و `helm test` و `diagnose.sh` در Kubernetes، همین یافته‌ها را چاپ می‌کنند. هر یافته به بخش خودش در این صفحه پیوند می‌دهد، یا به راهنمایی که آن را به‌طور کامل پوشش می‌دهد.

:::cards
- [پیش از شروع](#پیش-از-شروع): جایی که یافته‌ها فهرست می‌شوند، و فرمان‌هایی که این صفحه به کار می‌برد.
- [مخزن‌های داده‌ای که پاسخ نمی‌دهند](#مخزنهای-دادهای-که-پاسخ-نمیدهند): PostgreSQL، ClickHouse و Valkey.
- [سلامت PostgreSQL](#سلامت-postgresql): اتصال‌ها، استخر اتصال OneUptime، انتظارهای قفل، تراکنش‌های طولانی، تورم جدول‌ها، عمر شناسهٔ تراکنش، دیسک و اسلات‌های تکثیر، رپلیکای خواندنی، یک تجمیع‌کنندهٔ اتصال و گواهی TLS خود PostgreSQL.
- [سلامت Valkey](#سلامت-valkey): سیاست حذف کلید، حافظه، اتصال‌ها و ذخیره‌سازی روی دیسک.
- [سلامت ClickHouse](#سلامت-clickhouse): درج‌های ردشده، جهش‌ها، بخش‌ها، دیسک و طرح‌وارهٔ آن.
- [تله‌متری و ساعت‌ها](#تلهمتری-و-ساعتها): تله‌متری ردشده، و ساعت‌هایی که هم‌خوان نیستند.
- [پراب‌ها](#پرابها): دسته‌بندی، پینگ‌ها، مرورگر شبیه‌سازی و رپلیکاها.
- [Address and certificates](#نشانی-و-گواهیها): Visitor addresses, live updates, the proxy in front of OneUptime, TLS, your own certificate authority and custom domains' certificates.
- [تنظیمات، پروانه و پیام‌رسانی](#تنظیمات-پروانه-و-پیامرسانی): متغیرهای محیطی، مهاجرت‌های هنگام راه‌اندازی، احراز هویت دو مرحله‌ای مدیران ارشد، پروانهٔ Enterprise، کانال‌های پیام‌رسانی و سفارشی، و Slack و Microsoft Teams.
- [Seen from the host and the cluster](#seen-from-the-host-and-the-cluster): What the scheduled doctor found on the server or in the cluster, and when its reports stop.
- [بررسی‌هایی که نتوانستند اجرا شوند](#بررسیهایی-که-نتوانستند-اجرا-شوند): وقتی OneUptime نتوانست آنچه را بررسی می‌کند بخواند.
- [یافته‌هایی با راهنمای جداگانه](#یافتههایی-با-راهنمای-جداگانه): مهاجرت‌ها و ارتقاها، کارهای پس‌زمینه و زمان‌بندی‌شده، فرایندها و نسخه‌ها، درج‌های ردشده و دورهٔ نگهداری ClickHouse، رازها، ضربان، شبکه، callbackهای Twilio و به‌روزرسانی‌ها.
:::

## پیش از شروع

فرمان‌های Docker Compose روی سرور اجرا می‌شوند، در پوشه‌ای که OneUptime در آن نصب شد. فرمان‌های Kubernetes نام release `my-oneuptime` را به کار می‌برند، مانند [Kubernetes و Helm](/docs/installation/kubernetes): نام خودتان را جای آن بگذارید، و وقتی OneUptime در فضای نام فعلی kubectl اجرا نمی‌شود، `-n <namespace>` را به هر کدام اضافه کنید. این فرمان‌ها به PostgreSQL، ClickHouse و Valkey همراه OneUptime می‌رسند. اگر مخزن‌های دادهٔ خودتان را اجرا می‌کنید، همان پرس‌وجوها را با کلاینت خودتان اجرا کنید.

:::tabs
@tab Docker Compose
```bash
# What OneUptime says is wrong, with each fix
npm run doctor

# The containers, and the last lines of one's log
npm run ps
npm run logs --services=app
```
@tab Kubernetes
```bash
# What OneUptime says is wrong, with each fix
helm test my-oneuptime --logs

# The pods, and the last lines of one's log
kubectl get pods
kubectl logs deploy/my-oneuptime-app --tail=200
```

`diagnose.sh` همین را چاپ می‌کند، و پادها، ولوم‌ها و ingress را هم بررسی می‌کند: [عیب‌یابی](/docs/installation/kubernetes#عیبیابی) را ببینید.
:::

## مخزن‌های داده‌ای که پاسخ نمی‌دهند

### PostgreSQL پاسخ نمی‌دهد

PostgreSQL پروژه‌ها، مانیتورها، حوادث، صفحه‌های وضعیت و کاربران را نگه می‌دارد. تا وقتی پاسخ نمی‌دهد، OneUptime نمی‌تواند چیزی بخواند یا ذخیره کند. علت‌های معمول، محتمل‌ترین اول: کانتینر یا پادش متوقف شده یا پیوسته دوباره راه‌اندازی می‌شود، دیسکش پر است، رمز عبوری که OneUptime با آن وصل می‌شود رمز عبور PostgreSQL نیست، حافظه‌اش تمام شده، یا همهٔ اتصال‌ها گرفته شده‌اند.

When the finding says PostgreSQL's disk is full, see [PostgreSQL disk](#postgresql-disk). When it says OneUptime's pool is full while PostgreSQL answers, PostgreSQL runs: see [PostgreSQL connection pool](#postgresql-connection-pool).

:::tabs
@tab Docker Compose
ببینید در حال اجراست یا نه، و بخوانید چرا متوقف شد:

```bash
npm run ps
npm run logs --services=postgres
df -h
```

اگر دیسک پر است: روی سرور فضا آزاد کنید، سپس `npm start` را اجرا کنید. اگر `password authentication failed` در لاگ آمده است: `DATABASE_PASSWORD` را در `config.env` به رمز عبوری برگردانید که PostgreSQL با آن ساخته شد، سپس `npm start` را اجرا کنید. در غیر این صورت، `npm start` را اجرا کنید تا دوباره راه‌اندازی شود.
@tab Kubernetes
ببینید در حال اجراست یا نه، و بخوانید چرا متوقف شد:

```bash
kubectl get pod my-oneuptime-postgresql-0
kubectl describe pod my-oneuptime-postgresql-0
kubectl logs my-oneuptime-postgresql-0 -c postgresql --previous --tail=200
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- df -h /var/lib/postgresql/data
```

اگر `kubectl describe` می‌گوید `OOMKilled`: `postgresql.primary.resources.limits.memory` را در مقادیر Helm خود بالا ببرید. اگر دیسک پر است: `postgresql.primary.persistence.size` را بالا ببرید. سپس `helm upgrade` را اجرا کنید. با PostgreSQL خودتان (`externalPostgres`)، بررسی کنید که در حال اجرا باشد و این خوشه به آن دسترسی داشته باشد.
:::

### ClickHouse پاسخ نمی‌دهد

ClickHouse لاگ‌ها، متریک‌ها، ترِیس‌ها و نتایج مانیتورها را نگه می‌دارد. تا وقتی پاسخ نمی‌دهد، هیچ‌کدام ذخیره نمی‌شوند. علت‌های معمول: کانتینر یا پادش متوقف شده، دیسکش پر است، یا حافظه‌اش تمام شده.

:::tabs
@tab Docker Compose
```bash
npm run ps
npm run logs --services=clickhouse
df -h
```

اگر دیسک پر است: روی سرور فضا آزاد کنید، و پاک‌سازی خودکار را در صفحهٔ **ClickHouse** در سلامت OneUptime روشن کنید، سپس `npm start` را اجرا کنید.
@tab Kubernetes
```bash
kubectl get pod my-oneuptime-clickhouse-shard0-0
kubectl describe pod my-oneuptime-clickhouse-shard0-0
kubectl logs my-oneuptime-clickhouse-shard0-0 -c clickhouse --previous --tail=200
```

اگر `kubectl describe` می‌گوید `OOMKilled`: `clickhouse.resources.limits.memory` را بالا ببرید. اگر دیسک پر است: `clickhouse.persistence.size` را بالا ببرید. سپس `helm upgrade` را اجرا کنید.
:::

### Valkey پاسخ نمی‌دهد

Valkey صف‌های کارهای پس‌زمینه و به‌روزرسانی‌های زنده را نگه می‌دارد. تا وقتی پاسخ نمی‌دهد، کارهای پس‌زمینه و به‌روزرسانی‌های زنده متوقف می‌شوند. وقتی صف‌ها روی Valkey جداگانهٔ خودشان اجرا می‌شوند (`VALKEY_QUEUE_HOST`، یا `valkey.queue.enabled` در مقادیر Helm)، یافته **Valkey صف‌ها** را نام می‌برد، و دریافت تله‌متری و به‌روزرسانی پراب‌ها هم متوقف می‌شوند. علت‌های معمول: کانتینر یا پادش متوقف شده، حافظه‌اش تمام شده، یا رمز عبوری که OneUptime با آن وصل می‌شود رمز عبور Valkey نیست.

:::tabs
@tab Docker Compose
```bash
npm run ps
npm run logs --services=valkey
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli PING'
```

وقتی Valkey کار می‌کند، فرمان آخر `PONG` پاسخ می‌دهد. `npm start` را اجرا کنید تا دوباره راه‌اندازی شود. با Valkey خودتان، بررسی کنید که `VALKEY_HOST` و `VALKEY_QUEUE_HOST` در `config.env` آن را نام ببرند، و سرور به آن دسترسی داشته باشد.
@tab Kubernetes
```bash
kubectl get pods my-oneuptime-valkey-0 my-oneuptime-valkey-queue-0
kubectl logs my-oneuptime-valkey-0 -c valkey --previous --tail=200
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli PING
```

پاد `my-oneuptime-valkey-queue-0` فقط با `valkey.queue.enabled` وجود دارد. اگر `kubectl describe pod` می‌گوید `OOMKilled`: `valkey.master.resources.limits.memory` را بالا ببرید (`valkey.queue.master.resources.limits.memory` برای Valkey صف‌ها)، سپس `helm upgrade` را اجرا کنید.
:::

## سلامت PostgreSQL

### اتصال‌های PostgreSQL

PostgreSQL به `max_connections` نزدیک است. وقتی همهٔ اتصال‌ها گرفته شوند، اتصال‌های تازه را رد می‌کند، و درخواست‌ها و کارهای پس‌زمینه ناموفق می‌شوند.

OneUptime Health counts every connection against what OneUptime's role can open, and judges it by one rule in its findings, on **Health > Capacity** and in its emails, and in the outage notifications. From 80% it is worth a look: Capacity says it is near its limit and emails the master admins. From 90% it is something to fix: the Capacity email is marked critical, and an outage notification goes out. The notification says it is over once the count is back under 80%.

:::tabs
@tab Docker Compose
ببینید چه کسی اتصال‌ها را در اختیار دارد:

```bash
echo "SELECT usename, application_name, state, count(*) FROM pg_stat_activity GROUP BY 1, 2, 3 ORDER BY 4 DESC; SHOW max_connections;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

PgBouncer را اجرا کنید: پروفایل `pgbouncer` از `docker-compose.scale.yml` را با `DATABASE_HOST=pgbouncer` و `DATABASE_PORT=6432` در `config.env` راه‌اندازی کنید. یا `POSTGRES_MAX_CONNECTIONS` را در `config.env` بالا ببرید. سپس `npm start` را اجرا کنید.
@tab Kubernetes
ببینید چه کسی اتصال‌ها را در اختیار دارد:

```bash
echo "SELECT usename, application_name, state, count(*) FROM pg_stat_activity GROUP BY 1, 2, 3 ORDER BY 4 DESC; SHOW max_connections;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

`pgbouncer.enabled: true` را در مقادیر Helm خود تنظیم کنید. یا `max_connections` در PostgreSQL را بالا ببرید و `deployment.databaseMaxOpenConnections` را پایین بیاورید، یعنی اتصال‌هایی که هر پاد باز می‌کند. سپس `helm upgrade` را اجرا کنید.
:::

### PostgreSQL connection pool

Each OneUptime process opens at most a set number of connections to PostgreSQL, its pool: 50 by default. The pool was full as the check began and as it ended, and queries waited for a connection. A query that waits too long fails. Slow or blocked queries that hold their connections are the usual cause: **PostgreSQL lock waits** and **PostgreSQL long transactions** name the sessions in their way, so fix those first. When the queries of a process wait until they fail, its **PostgreSQL** finding says the pool is full while PostgreSQL answers, and this fix holds for it too.

:::tabs
@tab Docker Compose
See which containers hold connections, in what state, and the queries that have run longest:

```bash
echo "SELECT client_addr, state, count(*) FROM pg_stat_activity WHERE datname = current_database() GROUP BY 1, 2 ORDER BY 3 DESC; SELECT pid, client_addr, now() - query_start AS running_for, left(query, 100) FROM pg_stat_activity WHERE datname = current_database() AND state <> 'idle' ORDER BY 3 DESC LIMIT 10; SHOW max_connections;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

If OneUptime needs more connections, set `DATABASE_MAX_OPEN_CONNECTIONS` in `config.env` higher than 50, its default, keeping every container's pool within PostgreSQL's `max_connections` (`POSTGRES_MAX_CONNECTIONS`). Then run `npm start`.
@tab Kubernetes
See which pods hold connections, in what state, and the queries that have run longest:

```bash
echo "SELECT client_addr, state, count(*) FROM pg_stat_activity WHERE datname = current_database() GROUP BY 1, 2 ORDER BY 3 DESC; SELECT pid, client_addr, now() - query_start AS running_for, left(query, 100) FROM pg_stat_activity WHERE datname = current_database() AND state <> 'idle' ORDER BY 3 DESC LIMIT 10; SHOW max_connections;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

If OneUptime needs more connections, raise `deployment.databaseMaxOpenConnections` in your Helm values, or a component's own `databaseMaxOpenConnections`, keeping every pod's pool within PostgreSQL's `max_connections`. Then run `helm upgrade`.
:::

### انتظار قفل در PostgreSQL

پرس‌وجوها منتظر قفل‌هایی هستند که پرس‌وجوهای دیگر نگه داشته‌اند. درخواست‌ها و کارهای پس‌زمینه‌ای که به همان سطرها نیاز دارند، همراه آن‌ها منتظر می‌مانند. علت معمول یک تراکنش طولانی است، یا پرس‌وجویی که فرایندی متوقف‌شده آن را در حال اجرا رها کرده است.

صفحهٔ **PostgreSQL** در سلامت OneUptime، در هر ویرایش، آن‌ها را زیر **انتظارهای قفل** فهرست می‌کند: هر پرس‌وجویی که منتظر است، پرس‌وجویی که قفلش را نگه داشته، و دستورهایی که به آن یکی پایان می‌دهند. این دستورها را مانند زیر با `psql` اجرا کنید: اولی پرس‌وجو را لغو می‌کند، و دومی اتصالش را می‌بندد، که تراکنشی را هم که باز مانده پایان می‌دهد.

:::tabs
@tab Docker Compose
هر پرس‌وجوی منتظر، پرس‌وجویی که آن را مسدود کرده، و مدت انتظارش را فهرست کنید:

```bash
echo "SELECT w.pid AS waiting_pid, now() - w.query_start AS waiting_for, b.pid AS blocking_pid, b.state AS blocking_state, left(b.query, 200) AS blocking_query FROM pg_stat_activity w JOIN pg_stat_activity b ON b.pid = ANY(pg_blocking_pids(w.pid)) ORDER BY 2 DESC;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

پرس‌وجوی مسدودکننده را با `blocking_pid` آن پایان دهید، نخست با ملایمت:

```bash
echo "SELECT pg_cancel_backend(<blocking_pid>);" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "SELECT pg_terminate_backend(<blocking_pid>);" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
@tab Kubernetes
هر پرس‌وجوی منتظر، پرس‌وجویی که آن را مسدود کرده، و مدت انتظارش را فهرست کنید:

```bash
echo "SELECT w.pid AS waiting_pid, now() - w.query_start AS waiting_for, b.pid AS blocking_pid, b.state AS blocking_state, left(b.query, 200) AS blocking_query FROM pg_stat_activity w JOIN pg_stat_activity b ON b.pid = ANY(pg_blocking_pids(w.pid)) ORDER BY 2 DESC;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

پرس‌وجوی مسدودکننده را با `blocking_pid` آن پایان دهید، نخست با ملایمت:

```bash
echo "SELECT pg_cancel_backend(<blocking_pid>);" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "SELECT pg_terminate_backend(<blocking_pid>);" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
:::

### PostgreSQL long transactions

A transaction has been open for more than an hour, so vacuum cannot remove the rows it may still see: tables and their indexes grow, and queries slow down. OneUptime's own sessions cannot hold one open that long. Another client of its database can: a `psql` left open after `BEGIN`, a long `pg_dump`, a reporting tool, a prepared transaction nobody committed, or a replication slot whose standby or consumer fell behind. The finding names which: the session, with its process ID; the prepared transaction, with its gid; or the replication slot. Past 6 hours, or once it holds vacuum back by more than 100 million transaction IDs, it is something to fix. Let a backup or a restore finish unless it is stuck, and never end a session that runs a OneUptime migration: one ended halfway starts over on the next start.

:::tabs
@tab Docker Compose
List the transactions open longest, and the prepared transactions:

```bash
echo "SELECT pid, now() - xact_start AS open_for, usename, application_name, client_addr, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SELECT gid, prepared, owner FROM pg_prepared_xacts;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

End the session the finding names with its process ID, which rolls back its transaction. Commit or roll back a prepared transaction with its gid, as the application that prepared it would:

```bash
echo "SELECT pg_terminate_backend(<pid>);" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "ROLLBACK PREPARED '<gid>';" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Drop a replication slot whose standby or consumer is gone as [PostgreSQL replication slot](#postgresql-replication-slot) shows.
@tab Kubernetes
List the transactions open longest, and the prepared transactions:

```bash
echo "SELECT pid, now() - xact_start AS open_for, usename, application_name, client_addr, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SELECT gid, prepared, owner FROM pg_prepared_xacts;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

End the session the finding names with its process ID, which rolls back its transaction. Commit or roll back a prepared transaction with its gid, as the application that prepared it would:

```bash
echo "SELECT pg_terminate_backend(<pid>);" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "ROLLBACK PREPARED '<gid>';" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Drop a replication slot whose standby or consumer is gone as [PostgreSQL replication slot](#postgresql-replication-slot) shows.
:::

### PostgreSQL table bloat

A table holds more than a million dead rows, over a fifth of its live rows, and vacuum has not cleaned it for a day. Dead rows are what updates and deletes leave behind until vacuum removes them: until then, the table and its indexes grow, and the queries that read it slow down. When something holds vacuum back, the finding names it: end that first, as [PostgreSQL long transactions](#postgresql-long-transactions) shows, since vacuum cannot remove a row that is still held.

:::tabs
@tab Docker Compose
See the tables with the most dead rows, when each was last vacuumed, and whether autovacuum is on:

```bash
echo "SELECT relname, n_dead_tup, n_live_tup, last_autovacuum, last_vacuum FROM pg_stat_user_tables ORDER BY n_dead_tup DESC LIMIT 10; SHOW autovacuum;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Vacuum the table the finding names:

```bash
echo 'VACUUM (VERBOSE, ANALYZE) "<table>";' | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

If it happens again, check that autovacuum is on, for PostgreSQL and for that table.
@tab Kubernetes
See the tables with the most dead rows, when each was last vacuumed, and whether autovacuum is on:

```bash
echo "SELECT relname, n_dead_tup, n_live_tup, last_autovacuum, last_vacuum FROM pg_stat_user_tables ORDER BY n_dead_tup DESC LIMIT 10; SHOW autovacuum;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Vacuum the table the finding names:

```bash
echo 'VACUUM (VERBOSE, ANALYZE) "<table>";' | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

If it happens again, check that autovacuum is on, for PostgreSQL and for that table.
:::

### عمر شناسهٔ تراکنش PostgreSQL

PostgreSQL تراکنش‌ها را شماره‌گذاری می‌کند، و باید پیش از آنکه شماره‌ها تمام شوند، سطرهای قدیمی را منجمد کند. وقتی autovacuum از پس آن برنمی‌آید، عمر قدیمی‌ترین شناسهٔ تراکنش به سوی حدی بالا می‌رود که در آن PostgreSQL برای محافظت از داده‌ها پذیرش نوشتن را متوقف می‌کند. علت‌های معمول: autovacuum خاموش یا بیش از حد کند است، یا تراکنشی که مدت زیادی باز مانده نمی‌گذارد سطرها را منجمد کند.

:::tabs
@tab Docker Compose
عمر هر پایگاه داده، قدیمی‌ترین جدول‌ها، و تراکنش‌هایی را که باز می‌مانند ببینید:

```bash
echo "SELECT datname, age(datfrozenxid) FROM pg_database ORDER BY 2 DESC; SELECT relname, age(relfrozenxid) FROM pg_class WHERE relkind = 'r' ORDER BY 2 DESC LIMIT 10; SELECT pid, now() - xact_start AS open_for, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SHOW autovacuum;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

تراکنشی را که ساعت‌ها باز بوده با `pg_terminate_backend(<pid>)` پایان دهید، و قدیمی‌ترین جدول‌ها را منجمد کنید:

```bash
echo 'VACUUM (FREEZE, VERBOSE) "<table>";' | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
@tab Kubernetes
عمر هر پایگاه داده، قدیمی‌ترین جدول‌ها، و تراکنش‌هایی را که باز می‌مانند ببینید:

```bash
echo "SELECT datname, age(datfrozenxid) FROM pg_database ORDER BY 2 DESC; SELECT relname, age(relfrozenxid) FROM pg_class WHERE relkind = 'r' ORDER BY 2 DESC LIMIT 10; SELECT pid, now() - xact_start AS open_for, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SHOW autovacuum;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

تراکنشی را که ساعت‌ها باز بوده با `pg_terminate_backend(<pid>)` پایان دهید، و قدیمی‌ترین جدول‌ها را منجمد کنید:

```bash
echo 'VACUUM (FREEZE, VERBOSE) "<table>";' | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
:::

### PostgreSQL disk

PostgreSQL's volume is filling up, or PostgreSQL refused a write because its disk is full. Every incident, alert, monitor status change and on-call event is saved in PostgreSQL. Once its disk is full, it refuses every write, and it stops once it cannot write its WAL: OneUptime stops with it. OneUptime counts every database and the WAL against the size of the volume: worth a look from 80% used, something to fix from 90%. **Health > Capacity** emails the master admins too. A refused write is reported for 10 minutes after the last one, on any install. When a replication slot that nothing uses keeps WAL on the volume, the finding names it: see [PostgreSQL replication slot](#postgresql-replication-slot).

:::tabs
@tab Docker Compose
The bundled PostgreSQL keeps its data in the `postgres` volume, on the server's own disk, which the **ClickHouse disk** finding already watches. See how full the disk is, and what takes the room:

```bash
df -h
echo "SELECT datname, pg_size_pretty(pg_database_size(datname)) FROM pg_database ORDER BY pg_database_size(datname) DESC; SELECT pg_size_pretty(sum(size)) AS wal FROM pg_ls_waldir();" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Free space on the server's disk, or grow it. When PostgreSQL has a disk of its own, set `POSTGRES_VOLUME_SIZE_BYTES` in `config.env` to its size (`500G`, `500Gi`, or bytes) and run `npm start`, so OneUptime can say how full it is. Set it again when you grow the disk.
@tab Kubernetes
The chart tells OneUptime the size of PostgreSQL's volume: `postgresql.primary.persistence.size` (25Gi by default), or `postgresOperator.cnpg.persistence.size` with CloudNativePG. For a PostgreSQL of your own, set `externalPostgres.volumeSize` to the size of its disk. See how full the volume is, and whether its StorageClass can grow it:

```bash
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- df -h /var/lib/postgresql/data
kubectl get storageclass -o custom-columns=NAME:.metadata.name,EXPANSION:.allowVolumeExpansion
```

Raise the size in your Helm values and run `helm upgrade`: the volume grows in place when its StorageClass allows volume expansion. Grow your own PostgreSQL's disk where it runs, then set `externalPostgres.volumeSize` to its new size.
:::

### PostgreSQL replication slot

A replication slot keeps every WAL segment its standby or consumer has not received yet. When nothing uses the slot any more, such as a standby that was removed or a backup or change-data-capture tool that stopped, it keeps them for good, and PostgreSQL's disk fills. The finding names a slot nothing uses that keeps more than 1 GB of WAL, and calls it something to fix past 10 GB or a fifth of the volume. Drop it only when nothing needs it any more. If a standby or a tool still needs it, bring that back so it catches up.

:::tabs
@tab Docker Compose
List the slots, whether something uses each, and the WAL each keeps:

```bash
echo "SELECT slot_name, slot_type, active, pg_size_pretty(pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn)) AS retained FROM pg_replication_slots ORDER BY pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn) DESC NULLS LAST;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Drop the slot the finding names:

```bash
echo "SELECT pg_drop_replication_slot('<slot>');" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
@tab Kubernetes
List the slots, whether something uses each, and the WAL each keeps:

```bash
echo "SELECT slot_name, slot_type, active, pg_size_pretty(pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn)) AS retained FROM pg_replication_slots ORDER BY pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn) DESC NULLS LAST;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Drop the slot the finding names:

```bash
echo "SELECT pg_drop_replication_slot('<slot>');" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

With your own PostgreSQL, run the same statements with your own client.
:::

### نسخهٔ خواندنی PostgreSQL

OneUptime پرس‌وجوهای فقط‌خواندنی را به یک رپلیکای خواندنی می‌فرستد، و این رپلیکا پاسخ نمی‌دهد، پس آن‌ها به‌جایش به سرور اصلی می‌روند. چیزی از دست نمی‌رود، اما سرور اصلی همهٔ کار را انجام می‌دهد.

:::tabs
@tab Docker Compose
`DATABASE_READ_REPLICA_HOST` و `DATABASE_READ_REPLICA_PORT` در `config.env` رپلیکا را نام می‌برند. ببینید چه مقداری دارند، و چرا برنامه نتوانست به آن برسد:

```bash
grep -E '^DATABASE_READ_REPLICA_(HOST|PORT)=' config.env
npm run logs --services=app | grep -i replica
```

رپلیکا را راه‌اندازی کنید، یا نشانی‌اش را اصلاح کنید، سپس `npm start` را اجرا کنید. برای کنار گذاشتن آن، `DATABASE_READ_REPLICA_HOST` را خالی کنید و `npm start` را اجرا کنید.
@tab Kubernetes
با CloudNativePG، وقتی `postgresOperator.cnpg.instances` بیش از ۱ است، چارت OneUptime را به Service فقط‌خواندنی آن وصل می‌کند. با PostgreSQL خودتان، `externalPostgres.readReplica.host` و `externalPostgres.readReplica.port` رپلیکا را نام می‌برند. ببینید رپلیکاها در حال اجرا هستند یا نه:

```bash
kubectl get pods -l cnpg.io/cluster
kubectl logs deploy/my-oneuptime-app --tail=200 | grep -i replica
```

رپلیکا را راه‌اندازی کنید، یا نشانی‌اش را اصلاح کنید، سپس `helm upgrade` را اجرا کنید. برای کنار گذاشتن آن، `postgresOperator.cnpg.readReplica.enabled: false` را تنظیم کنید، یا `externalPostgres.readReplica.host` را خالی کنید.
:::

### تنظیمات نشست PostgreSQL

OneUptime هنگام اتصال، `lock_timeout` و `jit=off` را از PostgreSQL می‌خواهد. یک تجمیع‌کنندهٔ اتصال جلوی PostgreSQL، مانند PgBouncer خودتان، آن‌ها را حذف کرده است، پس یک پرس‌وجو می‌تواند بی‌پایان منتظر یک قفل بماند.

:::tabs
@tab Docker Compose
با کلاینت خودتان از راه تجمیع‌کنندهٔ اتصالتان وصل شوید و `SHOW lock_timeout; SHOW jit;` را اجرا کنید تا ببینید یک نشست چه می‌گیرد. آن‌ها را روی پایگاه داده تنظیم کنید، تا هر نشست، هر چه تجمیع‌کننده حذف کند، آن‌ها را داشته باشد:

```bash
echo "ALTER DATABASE \"<database>\" SET lock_timeout = '3s'; ALTER DATABASE \"<database>\" SET jit = off;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

یا `options` را به `ignore_startup_parameters` در پیکربندی PgBouncer خود اضافه کنید.
@tab Kubernetes
PgBouncer خود چارت همین حالا هم آن‌ها را به PostgreSQL می‌رساند (`pgbouncer.ignoreStartupParameters`)، و PostgreSQL چارت با `lock_timeout` تنظیم‌شده عرضه می‌شود. با تجمیع‌کنندهٔ اتصال یا PostgreSQL خودتان، آن‌ها را روی پایگاه داده تنظیم کنید:

```bash
echo "ALTER DATABASE \"<database>\" SET lock_timeout = '3s'; ALTER DATABASE \"<database>\" SET jit = off;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

برای یک PostgreSQL بیرونی، همان دستورها را با کلاینت خودتان اجرا کنید.
:::

### گواهی TLS در PostgreSQL

OneUptime از راه TLS به PostgreSQL وصل می‌شود، بی‌آنکه گواهی PostgreSQL را بررسی کند. اتصال رمزنگاری‌شده است، اما هر کسی که بتواند میان آن‌ها قرار بگیرد می‌تواند خود را جای پایگاه داده جا بزند و آنچه را OneUptime برایش می‌فرستد بخواند. وقتی OneUptime گواهی را بررسی کند، فقط زمانی وصل می‌شود که CA داده‌شده از سوی شما، یا اگر CA نداده باشید یک CA عمومی، آن را برای میزبانی که OneUptime به آن وصل می‌شود امضا کرده باشد.

:::tabs
@tab Docker Compose
ببینید `config.env` چه می‌خواهد:

```bash
grep -E '^DATABASE_SSL_(ENABLED|REJECT_UNAUTHORIZED|CA)=' config.env
```

`DATABASE_SSL_REJECT_UNAUTHORIZED=true` را تنظیم کنید، CA امضاکنندهٔ گواهی PostgreSQL را در `DATABASE_SSL_CA` بگذارید، مگر آنکه یک CA عمومی آن را امضا کرده باشد، و `npm start` را اجرا کنید. وقتی گواهی پذیرفته نشود، OneUptime وصل نمی‌شود، و لاگ برنامه دلیلش را می‌گوید:

```bash
npm run logs --services=app | grep "TLS verification of PostgreSQL"
```
@tab Kubernetes
ببینید برنامه از مقادیر شما چه می‌گیرد:

```bash
kubectl get deploy my-oneuptime-app -o yaml | grep -A 1 DATABASE_SSL_REJECT_UNAUTHORIZED
```

`externalPostgres.ssl.verify: true` را تنظیم کنید، با CA امضاکنندهٔ گواهی PostgreSQL در `externalPostgres.ssl.ca`، مگر آنکه یک CA عمومی آن را امضا کرده باشد، و `helm upgrade` را اجرا کنید. وقتی گواهی پذیرفته نشود، OneUptime وصل نمی‌شود، و برنامه و Job مهاجرت دلیلش را در لاگ می‌نویسند:

```bash
kubectl logs deploy/my-oneuptime-app --tail=200 | grep "TLS verification of PostgreSQL"
```
:::

## سلامت Valkey

### سیاست حذف کلید Valkey

وقتی `maxmemory-policy` در Valkey چیزی جز `noeviction` باشد، Valkey برای باز کردن جا کلیدها را حذف می‌کند. صف‌های کارهای پس‌زمینه و قفل‌هایشان در Valkey نگه داشته می‌شوند، پس Valkey می‌تواند یک کار یا یک قفل را بی‌آنکه خبری بدهد حذف کند.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli CONFIG GET maxmemory-policy'
```

Valkey همراه OneUptime با `noeviction` راه‌اندازی می‌شود. اگر Valkey خودتان را اجرا می‌کنید، `maxmemory-policy noeviction` را در پیکربندی آن تنظیم کنید.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli CONFIG GET maxmemory-policy
```

Valkey چارت با `noeviction` راه‌اندازی می‌شود: اگر `valkey.commonConfiguration` را تنظیم می‌کنید، این مقدار را نگه دارید. با Valkey خودتان یا یک Valkey مدیریت‌شده، `maxmemory-policy noeviction` را همان‌جا تنظیم کنید.
:::

### حافظه Valkey

Valkey is close to its `maxmemory`, or has none. Once full it refuses writes: background jobs cannot be queued, and telemetry is refused.

OneUptime Health judges it by one rule in its findings, on **Health > Capacity** and in its emails, and in the outage notifications. From 70% of `maxmemory` it is worth a look: Capacity says it is near its limit and emails the master admins. From 85% it is something to fix: OneUptime refuses telemetry there (`TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT`, which is something to fix from its own line when you set it lower), the Capacity email is marked critical, and an outage notification goes out. The notification says it is over once Valkey is back under 70%. A Valkey with no `maxmemory` is worth a look too: it grows until its server runs out of memory, and is then killed.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO memory' | grep -E 'used_memory_human|maxmemory_human'
```

`VALKEY_MAX_MEMORY` را در `config.env` بالا ببرید (اگر خالی بماند، `2gb` در نظر گرفته می‌شود)، سپس `npm start` را اجرا کنید. اگر صف‌ها همچنان بزرگ‌تر می‌شوند، کارگرها عقب افتاده‌اند: [وقتی هیچ سروری صف‌ها را پردازش نمی‌کند](/docs/self-hosted/architecture#وقتی-هیچ-سروری-صفها-را-پردازش-نمیکند) را ببینید.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO memory | grep -E 'used_memory_human|maxmemory_human'
```

`valkey.master.resources.limits.memory` را بالا ببرید (`maxmemory` در Valkey سهمی از آن است)، یا `valkey.maxmemory` را تنظیم کنید. برای جدا نگه داشتن صف‌ها از کش، `valkey.queue.enabled: true` را تنظیم کنید. سپس `helm upgrade` را اجرا کنید.
:::

### حذف کلیدهای Valkey

Valkey برای باز کردن جا کلیدهایی را حذف کرده است، و با آن‌ها کارهای پس‌زمینه، شمارنده‌های محدودیت نرخ یا قفل‌ها را هم. این وقتی رخ می‌دهد که سیاست حذف کلید `noeviction` نباشد و حافظه پر باشد. هر دو را رفع کنید، همان‌طور که در [سیاست حذف کلید Valkey](#سیاست-حذف-کلید-valkey) و [حافظه Valkey](#حافظه-valkey) آمده است.

Valkey counts the keys it evicted from the moment it started. OneUptime Health tells you how many it evicted in the last 30 minutes, with the count since it started: it keeps a reading of Valkey's counters in Valkey every few minutes, and compares them. Half an hour after the last eviction the finding goes away, and so does the outage notification, with no restart of Valkey. Without an earlier reading, a count on a Valkey that started less than an hour ago counts as recent; one on a Valkey that has run longer is not said, as OneUptime cannot tell when it happened.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO stats' | grep evicted_keys
```
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO stats | grep evicted_keys
```
:::

### اتصال‌های ردشدهٔ Valkey

Valkey اتصال‌هایی را رد کرد، چون به `maxclients` رسیده بود. هر اتصالی که برنامه، کارگر یا پراب باز می‌کند به حساب می‌آید.

As with evicted keys, OneUptime Health tells you how many it refused in the last 30 minutes, and the finding goes away half an hour after the last one. From 100 in that time it is something to fix.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO clients' | grep -E 'connected_clients|maxclients'
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO stats' | grep rejected_connections
```

کانتینرهای `app` و `worker` کمتری اجرا کنید، یا `maxclients` را در پیکربندی Valkey خودتان بالا ببرید.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO clients | grep -E 'connected_clients|maxclients'
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO stats | grep rejected_connections
```

سقف تعداد رپلیکاهای برنامه، کارگر و نویسندهٔ تله‌متری را پایین بیاورید، یا `maxclients` را با `valkey.commonConfiguration` بالا ببرید، سپس `helm upgrade` را اجرا کنید.
:::

### ذخیره‌سازی پایدار Valkey

Valkey نتوانست روی دیسک خود بنویسد. تا وقتی که بتواند، ممکن است هر نوشتنی را با خطای `MISCONF` رد کند. علت‌های معمول: دیسک پر، ولومی که Valkey نمی‌تواند روی آن بنویسد، یا میزبانی که به آن اجازهٔ fork نمی‌دهد.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO persistence' | grep -E 'status|last_bgsave|aof_last'
npm run logs --services=valkey
df -h
```

روی سرور فضا آزاد کنید. اگر لاگ می‌گوید fork ناموفق بوده است، `vm.overcommit_memory = 1` را با `sysctl` روی میزبان تنظیم کنید. سپس `npm start` را اجرا کنید.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO persistence | grep -E 'status|last_bgsave|aof_last'
kubectl logs my-oneuptime-valkey-0 -c valkey --tail=200
```

اگر ولوم پر است: `valkey.master.persistence.size` را بالا ببرید، سپس `helm upgrade` را اجرا کنید.
:::

### Valkey restarted

The Valkey that holds OneUptime's queues restarted in the last day: its container or pod was restarted, killed for its memory or moved to another node, or its server rebooted. By default Valkey keeps nothing on disk, so it comes back empty, and every job that waited in it is lost: notifications not yet sent, such as the emails, SMS and calls for an incident just opened, workflow runs, retries waiting their turn, and monitor results and telemetry not yet processed. Scheduled jobs are not lost: each OneUptime server adds them again when Valkey is back.

The finding says when Valkey restarted, for a day after. When Valkey keeps an append-only file, it says the queued jobs were kept. When Valkey loses what it held while OneUptime runs, OneUptime also records which queues held jobs and how many, and the telemetry lost finding and the Downtime and lost telemetry card name them.

Keeping the jobs has a cost: Valkey writes every change to disk, in an append-only file synced every second, which takes disk space and adds a little latency on a slow disk. On Kubernetes its memory limit is also set lower, to leave room for rewriting the file.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO server' | grep uptime_in_seconds
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO persistence' | grep aof_enabled
npm run logs --services=valkey
```

To keep the queued jobs across a restart, set `VALKEY_APPEND_ONLY=yes` in `config.env`, then run `npm start`. Valkey restarts once to turn it on, and that restart does not keep what it held.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO server | grep uptime_in_seconds
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO persistence | grep aof_enabled
kubectl describe pod my-oneuptime-valkey-0
```

To keep the queued jobs across a restart, run the queues on a Valkey of their own kept on disk (`valkey.queue.enabled: true`), or set `valkey.master.persistence.enabled: true`, on a fast disk, then run `helm upgrade`. Kubernetes does not let an upgrade add a volume to the Valkey StatefulSet, so before that delete the StatefulSet and leave its pod running: `kubectl delete statefulset my-oneuptime-valkey --cascade=orphan`.
:::

## سلامت ClickHouse

### فشار بازگشتی درج ClickHouse

ClickHouse درج‌ها را رد می‌کند، پس OneUptime تله‌متری را معطل نگه می‌دارد و کارگرهایش منتظر می‌مانند. علت‌های معمول: دیسک آن تقریباً پر است، ادغام‌ها عقب افتاده‌اند ([بخش‌های فعال ClickHouse](#بخشهای-فعال-clickhouse))، یا تعداد درج‌هایی که هم‌زمان اجرا می‌شوند بیش از حد است.

:::tabs
@tab Docker Compose
```bash
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10; SELECT count() AS merges FROM system.merges;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
npm run logs --services=clickhouse
```

فضای دیسک را آزاد کنید، سپس `TELEMETRY_FANIN_MAX_CONCURRENT_INSERTS` را در `config.env` پایین بیاورید تا درج‌های کمتری هم‌زمان اجرا شوند، و `npm start` را اجرا کنید.
@tab Kubernetes
```bash
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10; SELECT count() AS merges FROM system.merges;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl logs my-oneuptime-clickhouse-shard0-0 -c clickhouse --tail=200
```

وقتی دیسک تقریباً پر است، `clickhouse.persistence.size` را بالا ببرید، و `app.telemetryFanInMaxConcurrentInserts` را (و اگر `worker.enabled` را تنظیم کرده‌اید، `worker.telemetryFanInMaxConcurrentInserts` را هم) پایین بیاورید تا درج‌های کمتری هم‌زمان اجرا شوند. سپس `helm upgrade` را اجرا کنید.
:::

در صفحهٔ **ClickHouse** در سلامت OneUptime، **ظرفیت ClickHouse** دیسک‌ها و آنچه را هر جدول در خود دارد نشان می‌دهد، و **جهش‌ها و ادغام‌ها** ادغام‌های در حال اجرا و تنظیماتی را که درج‌ها و ادغام‌ها را محدود می‌کنند نشان می‌دهد.

### جهش‌های ClickHouse

ClickHouse نتوانست جهش‌ها را اجرا کند: دستورهای `ALTER TABLE ... DELETE` و `UPDATE` که دورهٔ نگهداری و پاک‌سازی از آن‌ها استفاده می‌کنند. جهشی که شکست خورده دوباره امتحان می‌شود، و جهش‌های پس از خودش را روی جدولش معطل نگه می‌دارد.

صفحهٔ **ClickHouse** در سلامت OneUptime، در همهٔ نسخه‌ها، آن‌ها را زیر **جهش‌ها و ادغام‌ها** فهرست می‌کند: هر جهشی که ClickHouse تمام نکرده است، علت شکست هر کدام، و دستوری که همان جهش را متوقف می‌کند. علت شکست را رفع کنید، که اغلب دیسک پر است. برای متوقف کردن جهشی که نمی‌تواند موفق شود، دستور آن را با `clickhouse-client` اجرا کنید، مانند زیر.

:::tabs
@tab Docker Compose
جهش‌های ناموفق را همراه با علت شکست هر کدام فهرست کنید:

```bash
echo "SELECT database, table, mutation_id, command, latest_fail_reason FROM system.mutations WHERE is_done = 0 AND latest_fail_reason != '' FORMAT Vertical;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

چیزی را که `latest_fail_reason` نام می‌برد رفع کنید، که اغلب دیسک پر است. برای متوقف کردن جهشی که نمی‌تواند موفق شود، دستوری را که صفحه نشان می‌دهد میان علامت‌های نقل‌قول بگذارید:

```bash
echo "KILL MUTATION WHERE database = '<database>' AND table = '<table>' AND mutation_id = '<mutation_id>';" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```
@tab Kubernetes
جهش‌های ناموفق را همراه با علت شکست هر کدام فهرست کنید:

```bash
echo "SELECT database, table, mutation_id, command, latest_fail_reason FROM system.mutations WHERE is_done = 0 AND latest_fail_reason != '' FORMAT Vertical;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

چیزی را که `latest_fail_reason` نام می‌برد رفع کنید، که اغلب دیسک پر است. برای متوقف کردن جهشی که نمی‌تواند موفق شود، دستوری را که صفحه نشان می‌دهد میان علامت‌های نقل‌قول بگذارید:

```bash
echo "KILL MUTATION WHERE database = '<database>' AND table = '<table>' AND mutation_id = '<mutation_id>';" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```
:::

### بخش‌های فعال ClickHouse

هر درج یک بخش می‌نویسد، و ClickHouse بخش‌ها را در پس‌زمینه ادغام می‌کند. پارتیشنی که بخش‌های فعال بیش از اندازه دارد یعنی ادغام‌ها عقب افتاده‌اند؛ با رسیدن به ۳۰۰ بخش، ClickHouse درج در آن پارتیشن را رد می‌کند. علت‌های معمول: درج‌های کوچک و پرشمار، یا ClickHouse که برای ادغام‌هایش CPU یا سرعت دیسک کافی ندارد.

:::tabs
@tab Docker Compose
```bash
echo "SELECT database, table, partition, count() AS parts FROM system.parts WHERE active GROUP BY 1, 2, 3 ORDER BY parts DESC LIMIT 10;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

OneUptime همین حالا هم درج‌های تله‌متری را دسته‌دسته انجام می‌دهد. دسته‌ها را بزرگ‌تر و کمتر کنید: `TELEMETRY_FANIN_MAX_WAIT_MS` را بالا ببرید و `TELEMETRY_FANIN_MAX_CONCURRENT_INSERTS` را پایین بیاورید، هر دو در `config.env`، سپس `npm start` را اجرا کنید. اگر ادغام‌ها باز هم عقب می‌مانند، به سرور CPU بیشتری بدهید.
@tab Kubernetes
```bash
echo "SELECT database, table, partition, count() AS parts FROM system.parts WHERE active GROUP BY 1, 2, 3 ORDER BY parts DESC LIMIT 10;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

OneUptime همین حالا هم درج‌های تله‌متری را دسته‌دسته انجام می‌دهد. دسته‌ها را بزرگ‌تر و کمتر کنید: `app.telemetryFanInMaxWaitMs` را بالا ببرید و `app.telemetryFanInMaxConcurrentInserts` را پایین بیاورید (و اگر `worker.enabled` را تنظیم کرده‌اید، همین‌ها را زیر `worker`). CPU بیشتری را با `clickhouse.resources` به ClickHouse بدهید. سپس `helm upgrade` را اجرا کنید.
:::

### دیسک ClickHouse

دیسک ClickHouse در حال پر شدن است. وقتی پر شود، ClickHouse دیگر تله‌متری را ذخیره نمی‌کند.

:::tabs
@tab Docker Compose
```bash
echo "SELECT name, path, formatReadableSize(free_space) AS free, formatReadableSize(total_space) AS total FROM system.disks;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
df -h
```

به دیسک سرور فضای بیشتری بدهید، یا کاری کنید که OneUptime کمتر نگه دارد: پاک‌سازی خودکار را زیر **سیاست ظرفیت ClickHouse** در صفحهٔ **ClickHouse** در سلامت OneUptime روشن کنید، و دورهٔ نگهداری پروژه‌هایی را که بیشترین داده را می‌فرستند کوتاه‌تر کنید.
@tab Kubernetes
```bash
echo "SELECT name, path, formatReadableSize(free_space) AS free, formatReadableSize(total_space) AS total FROM system.disks;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl get pvc
```

`clickhouse.persistence.size` را بالا ببرید و `helm upgrade` را اجرا کنید: اگر کلاس ذخیره‌سازی ولوم اجازه دهد، چارت ولوم را درجا بزرگ‌تر می‌کند. یا پاک‌سازی خودکار را زیر **سیاست ظرفیت ClickHouse** در صفحهٔ **ClickHouse** در سلامت OneUptime روشن کنید.
:::

دیسکی که پیش‌بینی می‌شود به‌زودی پر شود همین راه رفع را دارد: [چه وقت پر می‌شود](/docs/self-hosted/clickhouse-disk#چه-وقت-پر-میشود) می‌گوید OneUptime چطور آن را پیش‌بینی می‌کند.

### طرح‌واره ClickHouse

هر ارتقا جدول‌های ClickHouse را با مدل‌های آن release همگام می‌کند. همگام‌سازی فقط اضافه می‌کند: ستونی که نوعش با مدل فرق دارد همان‌طور که هست می‌ماند، و نمای مادی‌شده‌ای که همگام‌سازی نتواند بسازد کنار گذاشته می‌شود، پس تله‌متری‌ای که آن نما پر می‌کند دیگر پر نمی‌شود. صفحهٔ **مهاجرت‌ها** در سلامت OneUptime فهرست می‌کند که آخرین همگام‌سازی چه کارهایی را نتوانست انجام دهد. ممکن است یک مهاجرت دادهٔ همان release هنوز آن را تغییر دهد. وقتی هیچ مهاجرت داده‌ای باقی نمانده باشد، با آنچه آن صفحه فهرست می‌کند یک issue در GitHub مربوط به OneUptime باز کنید: تغییر یک ستون، یا بازسازی یک نما، کار یک مهاجرت داده است.

:::tabs
@tab Docker Compose
OneUptime هنگام راه‌اندازی طرح‌واره را همگام می‌کند. آنچه را همگام‌سازی در لاگ نوشته است، و نوع ستون را در ClickHouse بخوانید:

```bash
npm run logs --services=app | grep "ClickHouse schema sync"
echo "SELECT database, table, name, type FROM system.columns WHERE table = '<table>' AND name = '<column>';" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```
@tab Kubernetes
Job مهاجرت چارت، یک بار برای هر `helm upgrade`، طرح‌واره را همگام می‌کند. آنچه را همگام‌سازی در لاگ نوشته است، و نوع ستون را در ClickHouse بخوانید:

```bash
kubectl logs -l app=my-oneuptime-migrate --tail=-1 | grep "ClickHouse schema sync"
echo "SELECT database, table, name, type FROM system.columns WHERE table = '<table>' AND name = '<column>';" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

با `migrate.enabled: false`، پادهای app هنگام راه‌اندازی آن را همگام می‌کنند: به‌جای آن، `kubectl logs deploy/my-oneuptime-app --tail=2000` را بخوانید.
:::

### مدخل‌های ذخیره‌نشدهٔ گزارش ممیزی

یک کارگر هر مدخل گزارش ممیزی را در ClickHouse ذخیره می‌کند، و وقتی ClickHouse آن را رد کند، تا حدود یک روز دوباره تلاش می‌کند. این یافته می‌گوید دست‌کم چند مدخل هنوز ذخیره نشده است: صف گزارش ممیزی کارهایی را که این مدخل‌ها را در خود دارند، یعنی ۱۰٬۰۰۰ کار آخر را، نگه می‌دارد تا وقتی یک مدیر ارشد آن‌ها را دوباره امتحان کند یا دور بریزد، و این مدخل‌ها در هیچ جای دیگری ذخیره نمی‌شوند. اول پیدا کنید چرا ClickHouse درج‌ها را رد می‌کند، مثلاً دیسکی که جا ندارد: [وقتی ClickHouse تله‌متری را رد می‌کند](/docs/self-hosted/clickhouse-disk#وقتی-clickhouse-تلهمتری-را-رد-میکند) را ببینید. وقتی ClickHouse دوباره درج‌ها را بپذیرد، در صفحهٔ نخست **سلامت OneUptime** در داشبورد مدیریت، زیر این یافته **تلاش دوباره** را انتخاب کنید. گزینهٔ **نادیده گرفتن** آن‌ها را برای همیشه حذف می‌کند. [وقتی مدخل‌های گزارش ممیزی ذخیره نشدند](/docs/self-hosted/architecture#وقتی-مدخلهای-گزارش-ممیزی-ذخیره-نشدند) را ببینید.

:::tabs
@tab Docker Compose
`npm run doctor` می‌گوید چند مدخل ذخیره نشده است، تا وقتی که ذخیره یا دور ریخته شوند:

```bash
npm run doctor
```
@tab Kubernetes
`helm test` می‌گوید چند مدخل ذخیره نشده است، تا وقتی که ذخیره یا دور ریخته شوند:

```bash
helm test my-oneuptime --logs
```
:::

## تله‌متری و ساعت‌ها

### تله‌متری رد شد

OneUptime تله‌متری‌ای را که از پس آن برنمی‌آید رد می‌کند، و به فرستنده‌ها می‌گوید بعداً دوباره تلاش کنند. تله‌متری همهٔ پروژه‌ها را تا وقتی رد می‌کند که Valkey صف‌هایش بیش از `TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT` از حافظه‌اش را مصرف می‌کند، و یک نوع تله‌متری یک پروژه را تا وقتی که بیش از `TELEMETRY_INGEST_PROJECT_QUEUE_LIMIT` دسته از آن منتظرند. مانیتورها در هر دو حالت به بررسی ادامه می‌دهند.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO memory' | grep -E 'used_memory_human|maxmemory_human'
npm run logs --services=app
```

برای همهٔ پروژه‌ها: با `VALKEY_MAX_MEMORY` در `config.env` حافظهٔ بیشتری به Valkey بدهید، سپس پیدا کنید چرا صف این‌قدر پر است: کارگرهایی که عقب افتاده‌اند، یا ClickHouse که آنچه را آن‌ها ذخیره می‌کنند رد می‌کند. برای یک پروژه: بودجه‌هایش را در صفحهٔ **بودجه‌های دریافت داده** آن تعیین کنید، یا `TELEMETRY_INGEST_PROJECT_QUEUE_LIMIT` را در `config.env` بالا ببرید. سپس `npm start` را اجرا کنید.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO memory | grep -E 'used_memory_human|maxmemory_human'
kubectl logs deploy/my-oneuptime-app --tail=200
```

برای همهٔ پروژه‌ها: `valkey.master.resources.limits.memory` را بالا ببرید (`valkey.queue.master.resources.limits.memory` اگر صف‌ها Valkey جداگانهٔ خودشان را دارند)، سپس پیدا کنید چرا صف این‌قدر پر است: کارگرهایی که عقب افتاده‌اند، یا ClickHouse که آنچه را آن‌ها ذخیره می‌کنند رد می‌کند. برای یک پروژه: بودجه‌هایش را در صفحهٔ **بودجه‌های دریافت داده** آن تعیین کنید، یا `telemetry.projectQueueLimit` را بالا ببرید. سپس `helm upgrade` را اجرا کنید.
:::

### ساعت‌ها هم‌خوان نیستند

ساعت برنامهٔ OneUptime و ساعت یک مخزن داده با هم فرق دارند. OneUptime زمان‌هایی را که هر دو می‌نویسند با هم مقایسه می‌کند، پس مانیتورها و پراب‌ها ممکن است دیرکرده یا آفلاین به نظر برسند، و نمودارها ممکن است داده‌هایی را از قلم بیندازند. هر جا ساعتی نادرست است، همگام‌سازی زمان را با chrony یا systemd-timesyncd روشن کنید.

:::tabs
@tab Docker Compose
کانتینرها از ساعت میزبان استفاده می‌کنند. آن را روی سرور بررسی کنید، و اگر مخزن داده جای دیگری اجرا می‌شود، روی میزبان آن هم:

```bash
timedatectl status
```

`System clock synchronized: no`: همگام‌سازی زمان را روشن کنید، برای مثال با `sudo timedatectl set-ntp true`.
@tab Kubernetes
پادها از ساعت گرهٔ خود استفاده می‌کنند. ساعت برنامه و ساعت هر مخزن داده را با ساعت خودتان مقایسه کنید:

```bash
date -u
kubectl exec deploy/my-oneuptime-app -- date -u
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- date -u
kubectl exec my-oneuptime-clickhouse-shard0-0 -c clickhouse -- date -u
kubectl exec my-oneuptime-valkey-0 -c valkey -- date -u
```

همگام‌سازی زمان را روی هر گره‌ای که ساعتش نادرست است روشن کنید، و اگر مخزن داده بیرون از خوشه اجرا می‌شود، روی میزبان آن هم.
:::

## پراب‌ها

### دسته‌بندی پراب

یک پراب کارگرهای پایش زیادی اجرا می‌کند که هر کدام هر بار مانیتورهای کمی را واکشی می‌کنند، پس خیلی بیشتر از آنچه لازم است از PostgreSQL کار می‌خواهد. کارگرهای کمتری که هر کدام مانیتورهای بیشتری واکشی می‌کنند، همان تعداد مانیتور را با پرس‌وجوهای کمتری بررسی می‌کنند.

:::tabs
@tab Docker Compose
`config.env` دو پرابی را که OneUptime اجرا می‌کند تنظیم می‌کند: `GLOBAL_PROBE_1_MONITOR_FETCH_LIMIT` را بالا ببرید (برای مثال به `50`) و `GLOBAL_PROBE_1_MONITORING_WORKERS` را پایین بیاورید، و همین کار را برای `GLOBAL_PROBE_2_` بکنید. سپس `npm start` را اجرا کنید. پرابی که خودتان اجرا می‌کنید `PROBE_MONITOR_FETCH_LIMIT` و `PROBE_MONITORING_WORKERS` را می‌گیرد.
@tab Kubernetes
در مقادیر Helm خود `probes.<name>.monitorFetchLimit` را بالا ببرید (برای مثال به `50`) و `probes.<name>.monitoringWorkers` را پایین بیاورید، سپس `helm upgrade` را اجرا کنید. پرابی که خودتان اجرا می‌کنید `PROBE_MONITOR_FETCH_LIMIT` و `PROBE_MONITORING_WORKERS` را می‌گیرد.
:::

### پینگ ICMP پراب

پراب نمی‌تواند پینگ ICMP بومی بفرستد، پس مانیتورهای پینگ به روش جایگزین روی می‌آورند یا ناموفق می‌شوند. پراب به قابلیت `NET_RAW` نیاز دارد، یا به یک `net.ipv4.ping_group_range` که کاربر آن را در بر بگیرد.

:::tabs
@tab Docker Compose
```bash
npm run logs --services=probe-1
```

پراب‌های OneUptime، یعنی `probe-1` و `probe-2`، قابلیت `NET_RAW` را دارند. پرابی که خودتان اجرا می‌کنید: `--cap-add NET_RAW` را به `docker run` آن، یا `cap_add: [NET_RAW]` را به سرویس Compose آن اضافه کنید.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```

چارت به پراب‌هایش `NET_RAW` می‌دهد. سطح یا سیاستی از Pod Security admission که آن را حذف کند نمی‌گذارد پینگ‌ها کار کنند: آن را برای پادهای پراب مجاز کنید، یا sysctl `net.ipv4.ping_group_range` را در security context پادهای آن روی `0 2147483647` بگذارید.
:::

### مرورگر شبیه‌سازی پراب

پراب نمی‌تواند بررسی‌های مرورگر شبیه‌سازی‌شده را به‌طور پایدار اجرا کند: Chromium وجود ندارد، یا `/dev/shm` برای آن بیش از حد کوچک است.

:::tabs
@tab Docker Compose
```bash
npm run logs --services=probe-1
sh Scripts/Install/WithConfig.sh docker compose exec probe-1 df -h /dev/shm
```

ایمیج پراب OneUptime، Chromium را دارد. دست‌کم ۵۱۲ MiB حافظهٔ مشترک به پراب بدهید: `GLOBAL_PROBE_1_SHM_SIZE` (یا `GLOBAL_PROBE_2_SHM_SIZE`) در `config.env`، که وقتی خالی باشد `512m` است. سپس `npm start` را اجرا کنید.
@tab Kubernetes
```bash
kubectl exec deploy/my-oneuptime-probe-one -- df -h /dev/shm
```

چارت یک `/dev/shm` مبتنی بر حافظه به اندازهٔ `probes.<name>.syntheticMonitorSharedMemorySizeLimit` مانت می‌کند، که وقتی خالی باشد `512Mi` است: اگر حافظهٔ مشترک بررسی‌ها کم می‌آید آن را بالا ببرید، سپس `helm upgrade` را اجرا کنید. از ایمیج پرابی استفاده کنید که OneUptime منتشر می‌کند، که Chromium را دارد.
:::

### سلامت رپلیکاهای پراب

رونوشت‌هایی از یک پراب دچار مشکل‌اند، پس مانیتورهایشان با تأخیر بررسی می‌شوند یا اصلاً بررسی نمی‌شوند. هر نوع مشکل یافتهٔ جداگانه‌ای است: رونوشت‌ها را با نام میزبانشان نام می‌برد، و تنها تنظیم مربوط به آن نوع را. زیر **رپلیکاهای پراب** در صفحهٔ **پراب‌های سراسری** در سلامت OneUptime، هر رونوشت از هر پراب متصل با نام میزبانش، نسخه‌اش، آخرین باری که گزارش داد و ایرادی که دارد فهرست شده است.

- **نتیجه‌های ازدست‌رفته**: پراب نتوانست نتیجهٔ بررسی‌ها را به OneUptime بسپارد. OneUptime در حال راه‌اندازی دوباره یا دور از دسترس بود، یا وقتی صفش پر بود پاسخ «مشغول» داد، و لاگ پراب می‌گوید کدام. هیچ تنظیمی در خود پراب آن‌ها را برنمی‌گرداند: آن مشکل را رفع کنید، سپس پراب را دوباره راه‌اندازی کنید، چون شمارش از زمان راه‌اندازی آن است.
- **بررسی‌های سینتتیک در انتظار**: بیش از آنچه هم‌زمان اجرا می‌کند بررسی سینتتیک دارد. بگذارید بیشتر اجرا کند، و حافظهٔ لازم را به آن بدهید: تا ۱٫۵ GiB برای هر کدام.
- **پرس‌وجوهای دستگاه در انتظار**: هم‌زمان از بیشترین تعداد دستگاه شبکه‌ای که مجاز است پرس‌وجو می‌کند. بگذارید بیشتر پرس‌وجو کند، و CPU متناسب با آن را به آن بدهید.
- **کمبود CPU**: از کار می‌ایستد، پس بررسی‌هایش ممکن است به پایان مهلت برسند و مانیتورهایشان از کار افتاده به نظر برسند. CPU بیشتری به آن بدهید.

:::tabs
@tab Docker Compose
```bash
npm run logs --services=probe-1
docker stats --no-stream
```

این‌ها را برای `probe-1` در `config.env` تنظیم کنید، یا همین‌ها را با `GLOBAL_PROBE_2_` برای `probe-2`، سپس `npm start` را اجرا کنید:

- بررسی‌های سینتتیک در انتظار: `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY` را بالا ببرید. وقتی تنظیم شود، `npm start` هیچ سقف حافظه‌ای برای پراب تعیین نمی‌کند، پس سرور باید آن حافظه را داشته باشد.
- پرس‌وجوهای دستگاه در انتظار: `GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY` را بالا ببرید.
- کمبود CPU: پراب‌ها هیچ تنظیمی برای CPU ندارند. CPU بیشتری به سرور بدهید، یا `GLOBAL_PROBE_1_MONITORING_WORKERS` را پایین بیاورید.
@tab Kubernetes
```bash
kubectl top pods -l app=my-oneuptime-probe-one
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```

این‌ها را در مقادیر Helm خود تنظیم کنید، سپس `helm upgrade` را اجرا کنید:

- بررسی‌های سینتتیک در انتظار: `probes.<name>.syntheticMonitorMaxConcurrency` را بالا ببرید، و `probes.<name>.resources.limits.memory` را هم متناسب با آن، حدود ۱٫۵ GiB برای هر کدام. پراب هم‌زمان به تعدادی اجرا می‌کند که در سقف حافظه‌اش جا شود، حداکثر ۴: تا وقتی سقف آن را به تعداد کمتری محدود می‌کند، سقف را بالا ببرید.
- پرس‌وجوهای دستگاه در انتظار: `probes.<name>.networkDevicePollConcurrency` را بالا ببرید.
- کمبود CPU: `probes.<name>.resources.requests.cpu` را بالا ببرید، و اگر سقف CPU دارد، آن را هم همراهش.
:::

پرابی که خودتان اجرا می‌کنید `PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY`، `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` و `PROBE_MONITORING_WORKERS` را می‌گیرد.

### ساعت پراب

ساعت یک پراب سراسری هنگام اعلام حضورش بیش از ۳۰ ثانیه با ساعت OneUptime اختلاف داشت، به اندازه‌ای که یافته نام می‌برد. کدهای یک‌بارمصرفی که برای مانیتورهایی می‌سازد که با آن‌ها وارد می‌شوند ممکن است کار نکنند، و زمان‌هایی که روی بررسی‌هایش ثبت می‌کند به همان اندازه نادرست‌اند. از پنج دقیقه که بگذرد، یافته‌ای است که باید رفع شود. جایی که پراب اجرا می‌شود، همگام‌سازی زمان را با chrony یا systemd-timesyncd روشن کنید.

:::tabs
@tab Docker Compose
پراب‌های OneUptime، یعنی `probe-1` و `probe-2`، از ساعت سرور استفاده می‌کنند. آن را بررسی کنید:

```bash
timedatectl status
```

`System clock synchronized: no`: همگام‌سازی زمان را روشن کنید، برای مثال با `sudo timedatectl set-ntp true`.
@tab Kubernetes
پادهای یک پراب از ساعت گرهٔ خود استفاده می‌کنند. ساعت پراب را با ساعت برنامه مقایسه کنید:

```bash
kubectl exec deploy/my-oneuptime-probe-one -- date -u
kubectl exec deploy/my-oneuptime-app -- date -u
```

همگام‌سازی زمان را روی گره‌ای که ساعتش نادرست است روشن کنید.
:::

### دسترسی پراب به اینترنت

یک پراب سراسری به اینترنت رسید و سپس دسترسی‌اش را از دست داد. هنگام راه‌اندازی، و هر ده دقیقه، از راه HTTPS و با تنظیمات پراکسی خودش به چند سایت شناخته‌شده درخواست می‌فرستد، و از زمانی که یافته نام می‌برد به هیچ‌کدام از آن‌ها نرسیده است. تا وقتی دوباره به آن‌ها برسد، نتیجهٔ بررسی‌های ناموفقش روی نشانی‌های عمومی را نگه می‌دارد، پس مانیتورهای آن‌ها به‌جای اینکه هر کدام حادثه‌ای باز کنند وضعیتشان را حفظ می‌کنند، و بررسی‌هایش روی نشانی‌های خصوصی را همچنان گزارش می‌دهد. اجرای **آزمایش مانیتور** هرگز نگه داشته نمی‌شود. راه خروج پراب به اینترنت را برگردانید: قواعد فایروال، پراکسی (`HTTP_PROXY`، `HTTPS_PROXY`)، تفکیک‌گر DNS و دروازهٔ NAT آن. پرابی که از زمان راه‌اندازی به آن سایت‌ها نرسیده است ایزوله در نظر گرفته می‌شود، و بررسی‌های ناموفقش را مانند قبل گزارش می‌دهد. پرابی که خودتان اجرا می‌کنید با `PROBE_HOLD_RESULTS_WHEN_OFFLINE=false` همهٔ آن‌ها را گزارش می‌دهد.

لاگ پراب می‌گوید چه زمانی دسترسی‌اش را از دست داد، چرا، و چه زمانی دوباره به اینترنت رسید:

:::tabs
@tab Docker Compose
```bash
npm run logs --services=probe-1 | grep -i internet
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-probe-one --tail=500 | grep -i internet
```
:::

### توافق پراب‌ها

بیشتر بررسی‌های یک پراب سراسری روی مانیتورهایی که پراب‌های دیگر در ۱۰ دقیقهٔ گذشته آنلاین دیدند ناموفق بود، پس به احتمال زیاد ایراد از مسیر این پراب تا آن مانیتورهاست، نه از خود مانیتورها. فقط مانیتورهایی شمرده می‌شوند که دو پراب یا بیشتر بررسی‌شان می‌کنند. آنچه را این پراب می‌تواند به آن برسد با آنچه پراب‌های دیگر می‌توانند مقایسه کنید: قواعد فایروال، پراکسی، تفکیک‌گر DNS و مسیرهای آن به نشانی‌های آن مانیتورها. لاگ آن می‌گوید هر بررسی چرا ناموفق شد:

:::tabs
@tab Docker Compose
```bash
npm run logs --services=probe-1
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```
:::

### A global probe stopped reporting

A global probe has not reported since the time the finding names, while another global probe still reports. Its monitors are checked by their other probes only, and a monitor no other probe checks is not checked at all: the finding says how many of each. The usual causes: its container or pod stopped or keeps restarting, it cannot reach OneUptime's address, or the server no longer knows its key. If you no longer run it, move its monitors to another global probe with **Move Monitors** under **Settings > Global Probes**, then delete it there.

:::tabs
@tab Docker Compose
See whether it runs, and read why it stopped:

```bash
npm run ps
npm run logs --services=probe-1
```

Then run `npm start` to start it again. For the second probe, use `probe-2`.
@tab Kubernetes
See whether it runs, and read why it stopped:

```bash
kubectl get pods | grep probe
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```

Then start it again with `kubectl rollout restart deploy/my-oneuptime-probe-one`. Each probe of the Helm values' `probes` runs as `my-oneuptime-probe-<key>`.
:::

## نشانی و گواهی‌ها

**Network & domains**, under **OneUptime Health** in the Admin Dashboard, shows on one page what this section checks, with the fix of each thing that fails: your address opened the way visitors open it (its name, the host name and HTTPS it reaches OneUptime with, WebSockets, requests of 50 MB, OTLP over gRPC, HSTS and the certificate people get), how OneUptime tells visitors' addresses apart, every project's custom domains and why their certificates fail to renew, and each service outside the server that its settings use, reached directly or through your outbound proxy. It asks only the hosts your settings name. Opening the page shows what the checks last found, and runs them when none ran in the last day; **Run again** runs them now. **Copy for support** copies all of it, and the Support Bundle carries the same in `networkAndDomains`.

### نشانی مشترک بازدیدکنندگان

چند نفر از یک نشانی شبکهٔ خصوصی وارد شده‌اند. OneUptime هر بازدیدکننده را با نشانی‌اش می‌شمارد، پس آن‌ها را یک بازدیدکننده می‌شمارد: ورودهای ناموفق یک نفر می‌تواند دیگران را مسدود کند. معمولاً چیزی جلوی OneUptime همهٔ بازدیدکنندگان را با نشانی خودش به OneUptime می‌سپارد. اگر این افراد یک رایانه یا یک VPN مشترک دارند، لازم نیست چیزی تغییر کند.

پراکسی خودتان می‌تواند نشانی هر بازدیدکننده را منتقل کند، اما OneUptime فقط تا وقتی می‌تواند به آن اعتماد کند که پراکسی تنها راه ورود باشد: هر کسی که بدون گذر از پراکسی به OneUptime برسد، خودش نشانی‌ای را که OneUptime می‌بیند انتخاب می‌کند. پس اول پراکسی را تنها راه ورود کنید، سپس آن را بشمارید.

:::tabs
@tab Docker Compose
بدون پراکسی خودتان، آن چیز Docker است: هر کسی را که از راه IPv6 می‌آید با یک نشانی به OneUptime می‌سپارد. همان‌طور که [نشانی بازدیدکنندگان](/docs/installation/docker-compose#نشانی-بازدیدکنندگان) نشان می‌دهد، IPv6 را برای شبکهٔ OneUptime روشن کنید.

پشت پراکسی خودتان روی همین سرور، پورت‌های OneUptime را فقط روی نشانی loopback منتشر کنید تا بازدیدکنندگان فقط از راه پراکسی به آن برسند. سپس پراکسی را بشمارید:

```ini title="config.env"
ONEUPTIME_HTTP_PORT=127.0.0.1:8080
STATUS_PAGE_HTTPS_PORT=127.0.0.1:8443
TRUSTED_PROXY_HOPS=2
```

`TRUSTED_PROXY_HOPS=2` counts your proxy and OneUptime's ingress: add one for each further proxy that appends to `X-Forwarded-For`, such as a CDN. Then run `npm start`. With the proxy on another machine, let only the proxy reach ports 80 and 443, with your firewall. [Use your own reverse proxy](/docs/installation/docker-compose#استفاده-از-پراکسی-معکوس-خودتان) has each step. A load balancer that ends each connection itself, such as DigitalOcean's or Hetzner's, adds no `X-Forwarded-For`: have it send the PROXY protocol, and set `INGRESS_PROXY_PROTOCOL=true` with its addresses in `INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES`, as [Behind a load balancer that sends the PROXY protocol](/docs/installation/docker-compose#behind-a-load-balancer-that-sends-the-proxy-protocol) shows.
@tab Kubernetes
اگر Service دروازهٔ چارت از نوع `LoadBalancer` یا `NodePort` است، نشانی هر بازدیدکننده را در راه رسیدن به دروازه نگه دارید. این را در مقادیر Helm خود تنظیم کنید، سپس `helm upgrade` را اجرا کنید:

```yaml title="values.yaml"
nginx:
  service:
    externalTrafficPolicy: Local
```

پشت کنترلر ingress خودتان (`ingress.enabled`)، به‌جای آن `externalTrafficPolicy: Local` را روی Service خود کنترلر تنظیم کنید. چارت Service دروازه را داخلی می‌کند تا کنترلر تنها راه ورود باشد، و `trustedProxyHops` را برای کلاس کنترلر تنظیم می‌کند.

A load balancer that ends the connection itself, such as an AWS Classic Load Balancer, shows its own address whatever the policy: have it send the PROXY protocol, and set `nginx.proxyProtocol.enabled: true` with its addresses in `nginx.proxyProtocol.trustedAddresses`, as [Behind a load balancer that sends the PROXY protocol](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#behind-a-load-balancer-that-sends-the-proxy-protocol) in the chart's guide shows; or put an ingress controller that reads the PROXY protocol in front, and bring people in through the chart's Ingress. Do not raise `trustedProxyHops` to make up for a shared address: past the proxies a visitor really passes through, it reads an entry the visitor writes.
:::

### به‌روزرسانی‌های زنده

Pages update on their own through a connection to `/realtime/socket`. A proxy in front of OneUptime that does not pass the `Upgrade` and `Connection` headers on stops WebSockets; one that closes connections that stay open cuts them; one that spreads a page's long-polling requests across App servers breaks the fallback. When none of a whole day's connections had a WebSocket, OneUptime says a proxy in front of it blocks WebSockets, with the fix for the proxy [the address check](#the-proxy-in-front-of-oneuptime) last named; one WebSocket connection clears it.

:::tabs
@tab Docker Compose
پراکسی شما باید سرآیندهای `Upgrade` و `Connection` را برای `/realtime/socket` منتقل کند و اتصال‌ها را بیش از یک دقیقه باز نگه دارد. [پراکسی را پیکربندی کنید](/docs/installation/docker-compose#پراکسی-را-پیکربندی-کنید) تنظیمات Caddy، NGINX و Traefik را دارد.
@tab Kubernetes
دروازهٔ OneUptime اتصال‌های WebSocket را منتقل می‌کند. پشت کنترلر ingress خودتان، مهلت‌های خواندن و ارسال آن را به بیش از یک دقیقه برسانید و بگذارید اتصال‌های WebSocket را منتقل کند: [به‌روزرسانی‌های زنده به مرورگر نمی‌رسند](/docs/installation/kubernetes#بهروزرسانیهای-زنده-به-مرورگر-نمیرسند) را ببینید.
:::

### The proxy in front of OneUptime

`npm run doctor` and `diagnose.sh` have OneUptime open the address people open, through whatever stands in front of it, the way browsers and exporters do. Each thing that does not get through is a finding, with the line to change in the proxy that answered:

- **The host name.** OneUptime tells its own address, status pages and custom domains apart by the `Host` header, so the proxy must pass on the one the browser sent. Nginx: `proxy_set_header Host $host;`. Apache: `ProxyPreserveHost On`.
- **HTTPS.** A proxy that ends TLS must send `X-Forwarded-Proto: https`, or OneUptime writes `http://` links and does not keep sign-in cookies on HTTPS. Nginx: `proxy_set_header X-Forwarded-Proto $scheme;`.
- **WebSockets.** Live updates open a WebSocket on `/realtime/`. Without one, pages fall back to long-polling, which is slower and needs each page's requests to reach the same App server. Nginx: `proxy_http_version 1.1;`, `proxy_set_header Upgrade $http_upgrade;` and `proxy_set_header Connection "upgrade";`. Cloudflare: **WebSockets**, under **Network**.
- **Requests of 50 MB.** OneUptime takes requests of up to 50 MB: attachments, probes' screenshots, telemetry batches. Nginx refuses more than 1 MB unless told otherwise: `client_max_body_size 50M;`. ingress-nginx: the annotation `nginx.ingress.kubernetes.io/proxy-body-size: 50m`.
- **OTLP over gRPC.** Nothing to change unless exporters send OTLP over gRPC to this address. Then the proxy must speak HTTP/2 and pass `/opentelemetry.proto.collector.` on to port 4317, as [Through your own proxy](/docs/installation/docker-compose#through-your-own-proxy) shows.

OneUptime tells the proxy by its answers: its `Server` and `Via` headers, and its error pages. Nginx, ingress-nginx, Apache, Caddy, Traefik, HAProxy, Cloudflare, and AWS's and Google Cloud's load balancers each get their own line; any other gets the lines of the usual ones. The check sends about 55 MB through the proxy, of which OneUptime keeps nothing. A `HOST` of the server's own, such as `localhost`, is not checked.

:::tabs
@tab Docker Compose
```bash
npm run doctor
```

Change the line a finding names in your proxy, reload the proxy, then run `npm run doctor` again. [Configure the proxy](/docs/installation/docker-compose#پراکسی-را-پیکربندی-کنید) has configurations for Caddy and Nginx that let everything through. Without a proxy of your own, OneUptime's ingress answers, and lets everything through.
@tab Kubernetes
```bash
bash diagnose.sh
```

`diagnose.sh` runs the check from an app pod, through whatever fronts the release: [Check your installation](/docs/installation/kubernetes#نصب-خود-را-بررسی-کنید) says how to get it. The chart's gateway lets everything through, and so does an ingress controller of the `nginx` class (`ingress.enabled`), with the annotations the chart sets on its Ingress. For another class, add what its controller needs to `ingress.annotations` in your Helm values, then run `helm upgrade` and `diagnose.sh` again. A load balancer or CDN in front of the cluster is set up in its own console.
:::

### گواهی TLS

گواهی یکی از دامنه‌های OneUptime منقضی شده است، پس مرورگرها آن را رد می‌کنند. OneUptime گواهی‌هایی را که از Let's Encrypt گرفته است خودش تمدید می‌کند؛ وقتی تمدید ناموفق باشد، علت معمولاً یا یک رکورد DNS است که دیگر به سرور اشاره نمی‌کند، یا پورت‌های ۸۰ و ۴۴۳ که Let's Encrypt نمی‌تواند به آن‌ها برسد.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep -A 5 CoreSSL
echo | openssl s_client -connect <domain>:443 -servername <domain> 2>/dev/null | openssl x509 -noout -dates
```

رکورد DNS دامنه را به سرور اشاره دهید، پورت‌های ۸۰ و ۴۴۳ را به روی اینترنت باز کنید، سپس `npm start` را اجرا کنید.
@tab Kubernetes
```bash
kubectl describe certificate -A
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -A 5 CoreSSL
```

رکورد DNS دامنه را به متعادل‌کننده بار خوشه اشاره دهید، و بگذارید Let's Encrypt به پورت‌های ۸۰ و ۴۴۳ برسد. اگر از cert-manager استفاده می‌کنید، `kubectl describe certificate` می‌گوید چرا تمدید نشد.
:::

### اعتبارسنجی گواهی TLS

`NODE_TLS_REJECT_UNAUTHORIZED=0` turns off certificate checks for every HTTPS connection OneUptime makes, so anyone on the network can read and change what it sends. Trust the certificate authority your network uses instead, with one setting: [Trust your own certificate authority](/docs/self-hosted/private-network-access#trust-your-own-certificate-authority) has each step.

:::tabs
@tab Docker Compose
Remove `NODE_TLS_REJECT_UNAUTHORIZED` from the `docker-compose.override.yml` that sets it: `config.env` passes it, and `NODE_EXTRA_CA_CERTS`, to no container. Put your certificate authority's certificate in a PEM file on the server, and name it with `TRUSTED_CA_CERTIFICATES_FILE` in `config.env`. Then run `npm start`.
@tab Kubernetes
Set `ssl.skipVerification` to `false`, and remove `NODE_TLS_REJECT_UNAUTHORIZED` from any `extraEnv`. Give your certificate authority's certificate in `ssl.trustedCaBundle`, which mounts it in every pod that runs OneUptime's code. Then run `helm upgrade`.
:::

### Your own certificate authority

OneUptime trusts the certificate authorities of your own it is given, besides the public ones: for an SMTP relay, an SSO provider, a webhook, a monitored site or a proxy that inspects TLS. The finding says that the file of them could not be read or holds no certificate, so OneUptime refuses the servers they signed, or that one of them expires soon or has expired.

:::tabs
@tab Docker Compose
```bash
grep TRUSTED_CA_CERTIFICATES_FILE config.env
openssl crl2pkcs7 -nocrl -certfile <that file> | openssl pkcs7 -print_certs -text -noout | grep -E 'Subject:|Not After'
```

The second command lists the certificates in the file `TRUSTED_CA_CERTIFICATES_FILE` names: each one's expiry, then its subject. Put your certificate authorities' certificates in that file as PEM, renewed ones included, and let everyone read it (`chmod 644`). Then restart OneUptime: `npm stop`, then `npm start`. `npm run doctor` checks the file too.
@tab Kubernetes
```bash
helm get values my-oneuptime --all | grep -A 4 trustedCaBundle
kubectl get configmap <its existingConfigMap> -o jsonpath='{.data.ca\.crt}' > ca.pem
openssl crl2pkcs7 -nocrl -certfile ca.pem | openssl pkcs7 -print_certs -text -noout | grep -E 'Subject:|Not After'
```

The last command lists the certificates in the bundle: each one's expiry, then its subject; with `ssl.trustedCaBundle.pem`, put them in `ca.pem` yourself; with a key other than `ca.crt`, name it in place of `ca\.crt`. Put your certificate authorities' certificates in the bundle as PEM, renewed ones included. Then run `helm upgrade`, and restart OneUptime's pods when the bundle is a ConfigMap or Secret of yours: they read it as they start.
:::

[Trust your own certificate authority](/docs/self-hosted/private-network-access#trust-your-own-certificate-authority) has each step.

### گواهی‌های دامنه سفارشی

OneUptime برای هر دامنه سفارشی که پروژه‌ها اضافه می‌کنند از Let's Encrypt گواهی سفارش می‌دهد و خودش آن را تمدید می‌کند. وقتی سفارش‌های یک دامنه پیوسته ناموفق می‌شوند، یافته آن را نام می‌برد، به تفکیک اینکه علت در کدام سمت است:

- علتی که فقط پروژهٔ دامنه می‌تواند رفع کند، مانند رکورد DNS یا CAA آن: روی این سرور تغییری لازم نیست. **وضعیت** دامنه، در صفحهٔ **دامنه‌های سفارشی** پروژه‌اش، دلیل را می‌گوید، و OneUptime به تلاش ادامه می‌دهد.
- علتی در سمت این سرور، مانند پورت ۸۰ که Let's Encrypt نمی‌تواند به آن برسد، یا Let's Encrypt که از اینجا در دسترس نیست: هر سفارش دلیل Let's Encrypt را کنار دامنه در لاگ می‌نویسد. آن را رفع کنید، و OneUptime خودش آن‌ها را تمدید می‌کند.

گواهی‌ای را که پروژه‌ای بارگذاری کرده است، فقط خود پروژه تمدید می‌کند: گواهی تمدیدشده را در صفحهٔ **دامنه‌های سفارشی** خود بارگذاری می‌کند.

:::tabs
@tab Docker Compose
```bash
npm run logs --services=app | grep "Cannot order cert for domain"
echo | openssl s_client -connect <domain>:443 -servername <domain> 2>/dev/null | openssl x509 -noout -issuer -dates
```

وقتی کانتینرهای `worker` اجرا می‌شوند، `npm run logs --services=worker` را هم بخوانید. پورت ۸۰ این سرور را به روی اینترنت باز کنید، و بگذارید این سرور به Let's Encrypt برسد.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=2000 | grep "Cannot order cert for domain"
echo | openssl s_client -connect <domain>:443 -servername <domain> 2>/dev/null | openssl x509 -noout -issuer -dates
```

وقتی `worker.enabled` روشن است، `kubectl logs deploy/my-oneuptime-worker` را هم بخوانید. بگذارید Let's Encrypt از راه متعادل‌کننده بار یا ingress شما به پورت ۸۰ برسد، و پادها به Let's Encrypt برسند.
:::

## تنظیمات، پروانه و پیام‌رسانی

### پیکربندی محیط

تنظیمی که OneUptime هنگام راه‌اندازی خواند مقداری دارد که نمی‌تواند از آن استفاده کند، پس به مقدار پیش‌فرض برگشت. یافته هر تنظیم را نام می‌برد.

:::tabs
@tab Docker Compose
```bash
grep -n -E '^(<SETTING>)=' config.env
npm run doctor
```

مقدار را در `config.env` درست کنید: جایی که عدد انتظار می‌رود یک عدد، و برای یک کلید `true` یا `false`. سپس `npm start` را اجرا کنید.
@tab Kubernetes
```bash
kubectl get deploy my-oneuptime-app -o yaml | grep -A 1 '<SETTING>'
```

مقدار را در مقادیر Helm خود درست کنید، سپس `helm upgrade` را اجرا کنید.
:::

### مهاجرت هنگام راه‌اندازی

هر بار که OneUptime راه‌اندازی می‌شود، و در هر Job مهاجرت در Kubernetes، مهاجرت‌های هنگام راه‌اندازی‌اش آنچه را محیط تنظیم می‌کند اعمال می‌کنند، مانند ارائه‌دهندهٔ LLM در `GLOBAL_LLM_PROVIDER_*`. مهاجرتی که ناموفق شود نادیده گرفته می‌شود تا OneUptime باز هم راه‌اندازی شود، و آنچه اعمال می‌کند اعمال نشده است. خطای آن، در صفحهٔ **مهاجرت‌ها** در سلامت OneUptime و در لاگ، می‌گوید چه چیزی را باید رفع کرد، که بیشتر وقت‌ها یک تنظیم است. یافته وقتی از بین می‌رود که مهاجرت بدون خطا اجرا شود.

:::tabs
@tab Docker Compose
```bash
npm run logs --services=app | grep -A 5 "Startup Migration Failed"
```

تنظیم را در `config.env` درست کنید، سپس `npm start` را اجرا کنید: OneUptime هر بار که راه‌اندازی می‌شود، مهاجرت‌های هنگام راه‌اندازی‌اش را اجرا می‌کند.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=2000 | grep -A 5 "Startup Migration Failed"
kubectl rollout restart deployment/my-oneuptime-app
```

مقدار را در مقادیر Helm خود درست کنید و `helm upgrade` را اجرا کنید، یا اگر هیچ مقداری تغییر نمی‌کند، پادهای برنامه را دوباره راه‌اندازی کنید: هر کدام هنگام راه‌اندازی، مهاجرت‌های هنگام راه‌اندازی را اجرا می‌کند.
:::

### احراز هویت دو مرحله‌ای برای مدیران ارشد

یک مدیر ارشد می‌تواند همهٔ تنظیمات این سرور را تغییر دهد و همهٔ پروژه‌ها و کاربران را مدیریت کند، پس یک رمز عبور دزدیده‌شده برای تصاحب سرور کافی است. یافته هر مدیر ارشدی را که فقط با رمز عبور وارد می‌شود نام می‌برد. هر کدام از آن‌ها احراز هویت دومرحله‌ای را در پروفایل خودش در داشبورد روشن می‌کند، همان‌طور که [احراز هویت دومرحله‌ای را روشن کنید](/docs/introduction/your-account#احراز-هویت-دومرحلهای-را-روشن-کنید) نشان می‌دهد. مدیران ارشدی که حسابشان را ورود یکپارچه ساخته است کنار گذاشته می‌شوند: ارائه‌دهنده هویتشان عامل دوم را می‌خواهد.

:::tabs
@tab Docker Compose
`npm run doctor` مدیران ارشدی را که هنوز فقط با رمز عبور وارد می‌شوند نام می‌برد. وقتی احراز هویت دومرحله‌ای را روشن کردند، آن را دوباره اجرا کنید:

```bash
npm run doctor
```
@tab Kubernetes
`helm test` مدیران ارشدی را که هنوز فقط با رمز عبور وارد می‌شوند نام می‌برد. وقتی احراز هویت دومرحله‌ای را روشن کردند، آن را دوباره اجرا کنید:

```bash
helm test my-oneuptime --logs
```
:::

### پروانهٔ Enterprise

پروانهٔ Enterprise منقضی شده یا معتبر نیست، پس قابلیت‌های Enterprise Edition محدود شده‌اند. برای دیدن آن، **تنظیمات ← پروانه** را در داشبورد مدیریت باز کنید و همان‌جا آن را تمدید یا جایگزین کنید. قابلیت‌های Community همچنان کار می‌کنند.

:::tabs
@tab Docker Compose
```bash
npm run logs --services=app | grep -i license
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -i license
```
:::

### کانال پیام‌رسانی

اعلان‌هایی که از یکی از کانال‌های پیام‌رسانی سرور، مانند WhatsApp یا Telegram، فرستاده می‌شوند ناموفق‌اند، با خطایی که یافته نام می‌برد. اطلاعات ورود کانال را در صفحهٔ آن زیر **تنظیمات** در داشبورد مدیریت بررسی کنید، و از همان‌جا یک پیام آزمایشی بفرستید.

:::tabs
@tab Docker Compose
```bash
npm run logs --services=app | grep -i -E 'whatsapp|telegram'
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -i -E 'whatsapp|telegram'
```
:::

### کانال سفارشی

فراخوانی‌هایی که از یکی از کانال‌های سفارشی سرور فرستاده می‌شوند، از زمانی که یافته نام می‌برد نرسیده‌اند. **وضعیت** کانال، در **تنظیمات ← کانال‌های سفارشی** در داشبورد مدیریت، دلیلش را می‌گوید: کد وضعیتی که سرویس آن در پاسخ برگرداند، یا اینکه سرویس به‌موقع پاسخ نداد، اتصال را رد کرد، نام میزبانی دارد که پیدا نمی‌شود، یا گواهی TLS دارد که OneUptime آن را نمی‌پذیرد. سرویس را درست کنید، سپس همان‌جا **ارسال آزمایشی** را انتخاب کنید: فراخوانی یا آزمایش بعدی که برسد، یافته را پاک می‌کند. [وقتی یک کانال دیگر نمی‌رساند](/docs/self-hosted/custom-notification-channels#وقتی-یک-کانال-دیگر-نمیرساند) را ببینید.

برای اینکه ببینید OneUptime به سرویس می‌رسد یا نه، از روی سرور خود OneUptime درخواستی بفرستید. هر کد وضعیت HTTP، حتی یک کد خطا، یعنی می‌رسد؛ در غیر این صورت خطا می‌گوید چرا نمی‌رسد:

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T app node -e "fetch(process.argv[1]).then((r) => console.log(r.status), (e) => console.log(e.cause || e))" '<channel URL>'
```
@tab Kubernetes
```bash
kubectl exec deploy/my-oneuptime-app -- node -e "fetch(process.argv[1]).then((r) => console.log(r.status), (e) => console.log(e.cause || e))" '<channel URL>'
```
:::

### Slack و Microsoft Teams

تنظیمات اپلیکیشن‌های Slack و Microsoft Teams مال سرور است، پس وقتی یکی از کار بیفتد، در همهٔ پروژه‌ها هم‌زمان از کار می‌افتد. هر یافته می‌گوید چه چیزی اشتباه است، با راه رفع آن، و به راهنمای اپلیکیشن خودش پیوند می‌دهد: [Slack](/docs/self-hosted/slack-integration#وقتی-سلامت-oneuptime-میگوید-برنامهٔ-slack-کار-نمیکند) یا [Microsoft Teams](/docs/self-hosted/microsoft-teams-integration#وقتی-سلامت-oneuptime-میگوید-برنامهٔ-microsoft-teams-کار-نمیکند). مقادیر را دوباره از صفحهٔ اپلیکیشن Slack خود در api.slack.com، یا از ثبت اپلیکیشن در پورتال Azure، کپی کنید، سپس آن‌ها را تنظیم کنید:

:::tabs
@tab Docker Compose
```ini title="config.env"
SLACK_APP_CLIENT_ID=
SLACK_APP_CLIENT_SECRET=
SLACK_APP_SIGNING_SECRET=
MICROSOFT_TEAMS_APP_CLIENT_ID=
MICROSOFT_TEAMS_APP_CLIENT_SECRET=
MICROSOFT_TEAMS_APP_TENANT_ID=
```

سپس `npm start` را اجرا کنید.
@tab Kubernetes
```yaml title="values.yaml"
slackApp:
  clientId:
  clientSecret:
  signingSecret:
microsoftTeamsApp:
  clientId:
  clientSecret:
  tenantId:
```

سپس `helm upgrade` را اجرا کنید.
:::

### اعلان‌های قطعی به هیچ‌کس نمی‌رسند

وقتی ایمیل این سرور از کار بیفتد، OneUptime نمی‌تواند با ایمیل به مدیران ارشد خبر بدهد. به جای آن با پوش، روی هر دستگاهی که در آن وارد اپلیکیشن OneUptime شده‌اند، یا با پیامک، به شماره‌ای که در کارت **اعلان‌های قطعی** در **تنظیمات ← اعلان‌ها ← ایمیل‌ها** در داشبورد مدیریت داده شده، به آن‌ها خبر می‌دهد. یافته می‌گوید هیچ‌کدام به کسی نمی‌رسد: هیچ مدیر ارشدی دستگاهی ندارد که پوش به آن برسد، و به هیچ شماره‌ای پیامک فرستاده نمی‌شود. به‌عنوان مدیر ارشد وارد اپلیکیشن OneUptime شوید، یا در همان کارت شماره‌ای برای پیامک بدهید؛ پیامک از راه تنظیمات پیامک خود سرور فرستاده می‌شود. سپس همان‌جا **ارسال آزمایشی** را انتخاب کنید: می‌گوید هر راه چه کرد. [باخبر شدن وقتی ایمیل یا پراب‌ها از کار می‌افتند](/docs/emails/email-providers#باخبر-شدن-وقتی-ایمیل-یا-پرابها-از-کار-میافتند) را ببینید.

:::tabs
@tab Docker Compose
`npm run doctor` تا وقتی پوش یا پیامک به یک مدیر ارشد نرسد، این را می‌گوید:

```bash
npm run doctor
```
@tab Kubernetes
`helm test` تا وقتی پوش یا پیامک به یک مدیر ارشد نرسد، این را می‌گوید:

```bash
helm test my-oneuptime --logs
```
:::

### On-call pages failing

On-call pages failed to deliver in the last hour, across every project: the finding says how many, and the codes the providers answered with. **Delivery**, under **OneUptime Health** in the Admin Dashboard, lists each code with what it means, how many projects it affects, and whether those pages went through the server's settings or a project's own. Fix the settings or the provider account the code names: the server's on their page under **Settings** in the Admin Dashboard, and a project's own Twilio account, SMTP server or workspace connection in that project. Each message, and what the provider answered, is in its project's [notification logs](/docs/notifications/notification-logs).

The finding clears an hour after the failures stop:

:::tabs
@tab Docker Compose
`npm run doctor` lists it until then:

```bash
npm run doctor
```
@tab Kubernetes
`helm test` lists it until then:

```bash
helm test my-oneuptime --logs
```
:::

### On-call policies that do not start

On-call policy runs could not be started in the last hour, so they paged nobody: the finding says how many. A run does not start when, for example, the database times out or its policy was deleted a moment before. The log names each run's policy, the incident, alert or episode it was for, and why, on a line with `could not be started`. That record's on-call tab shows the runs that did start: page anyone else it needs by hand. The finding clears an hour after the last run that did not start.

:::tabs
@tab Docker Compose
```bash
npm run logs --services=app | grep "could not be started"
```

Read `npm run logs --services=worker` too when the `worker` containers run.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=2000 | grep "could not be started"
```

Read `kubectl logs deploy/my-oneuptime-worker` too with `worker.enabled`.
:::

### Email bounces and spam complaints

The server's own mail service reported that too many of the emails the server sent in the last 24 hours bounced for good, or were marked as spam: see [Read bounces and spam complaints](/docs/emails/email-providers#read-bounces-and-spam-complaints). Mail services review an account whose bounce rate reaches 5% or whose complaint rate passes 0.1%, and Amazon SES may pause one at 10% or 0.5%: then every email the server sends fails. Both rates are on the **Bounces and Spam Complaints** card, on **Settings > Notifications > Emails** in the Admin Dashboard.

- Bounces: **Addresses the mail server refused**, on the same page, lists each address that bounced, and each project's **Email Log** marks the emails that did. Take those addresses off status page subscribers and notification methods.
- Spam complaints: send status page emails only to subscribers who asked for them, and keep unsubscribing one click away.

The rates count only the events the server took. A post it refused, and an event it could not save, are in the app's log:

:::tabs
@tab Docker Compose
```bash
npm run logs --services=app | grep -i "email event"
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=2000 | grep -i "email event"
```
:::

## Seen from the host and the cluster

OneUptime checks itself from inside, so it cannot see a container of its own that keeps restarting, the server's disk filling up, or a pod that never starts. The scheduled doctor checks those from outside, and reports what it finds to OneUptime Health: under **Seen from the host** on Docker Compose, and **Seen from the cluster** on Kubernetes, each with the time of its last report. A finding to fix is told to the master admins once, as OneUptime's own findings are. A report holds each finding's words and fix, and never a log line or a setting.

- On Docker Compose, `npm start` schedules `npm run doctor -- --report` every 15 minutes, with a systemd timer, or a cron line where it cannot use systemd. `DOCTOR_SCHEDULE` in `config.env` says how often: `5m`, `10m`, `15m`, `30m` or `1h`, or `off`.
- On Kubernetes, the Helm chart's doctor CronJob runs `diagnose.sh` in OneUptime's namespace every 15 minutes. Its role reads OneUptime's pods, events, Jobs, Deployments, volume claims and autoscalers there, and neither a secret, a log nor a shell. `doctor.schedule.everyMinutes` in your Helm values says how often, and `doctor.schedule.enabled: false` turns it off.

### Seen from the host or the cluster

Each finding gives what the doctor found, and its fix. Run the doctor to see each in full:

:::tabs
@tab Docker Compose
```bash
npm run doctor
```

Fix what it says. The next report leaves out what is fixed, and the finding goes.
@tab Kubernetes
```bash
curl -fsSL http://oneuptime.example.com/install/diagnose -o diagnose.sh
bash diagnose.sh
```

Fix what it says. The CronJob's next report leaves out what is fixed, and the finding goes.
:::

### No report from the scheduled doctor

OneUptime Health says so when no report came for twice the schedule: what only the host or the cluster sees is not checked until one comes.

:::tabs
@tab Docker Compose
See whether the schedule runs, and why a run did not report:

```bash
systemctl status oneuptime-doctor.timer
journalctl -u oneuptime-doctor.service -n 50
npm run doctor -- --report
```

Without systemd, `crontab -l` shows its line, or `/etc/cron.d/oneuptime-doctor` as root. `npm start` puts the schedule back. To stop it, set `DOCTOR_SCHEDULE=off` in `config.env` and run `npm start`.
@tab Kubernetes
See the CronJob's last runs, and read one's log:

```bash
kubectl get cronjob,jobs -l app.kubernetes.io/component=doctor
kubectl logs job/<job>
```

To stop it, set `doctor.schedule.enabled` to `false` in your Helm values and run `helm upgrade`. OneUptime Health stops waiting for its reports 7 days after the last one.
:::

## بررسی‌هایی که نتوانستند اجرا شوند

OneUptime وقتی نتواند آنچه را بررسی می‌کند بخواند، به جای آنکه آن را سالم بنامد، همین را می‌گوید: ساعت‌های مخزن‌های داده‌اش، اینکه آیا تله‌متری را رد می‌کند، یا اینکه آیا `ENCRYPTION_SECRET` همان کلیدی است که پایگاه داده با آن رمزنگاری شده است. دلیلش در لاگ سرویس app است، در خطی که `AdminHealth` را نام می‌برد. بیشتر وقت‌ها یک مخزن داده پاسخ نداده است: اول آن یافته را رفع کنید. سپس **بررسی دوباره** را انتخاب کنید.

:::tabs
@tab Docker Compose
```bash
npm run logs --services=app | grep AdminHealth
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep AdminHealth
```
:::

## یافته‌هایی با راهنمای جداگانه

این یافته‌ها به راهنمایی پیوند می‌دهند که آن‌ها را، برای Docker Compose و Kubernetes، پوشش می‌دهد:

| یافته | راهنما |
| --- | --- |
| مهاجرت‌های پایگاه داده که ناموفق شده‌اند یا هنوز در حال اجرا هستند، و ارتقایی که متوقف شده است | [مهاجرت‌ها را دوباره اجرا کنید](/docs/installation/upgrading#مهاجرتها-را-دوباره-اجرا-کنید) |
| کارهای پس‌زمینه، کارگرهای صف، کارهای زمان‌بندی‌شده و بررسی‌های خود OneUptime | [وقتی هیچ سروری صف‌ها را پردازش نمی‌کند](/docs/self-hosted/architecture#وقتی-هیچ-سروری-صفها-را-پردازش-نمیکند) |
| کارهای پس‌زمینه‌ای که پیوسته ناموفق می‌شوند | [وقتی کارهای پس‌زمینه پیوسته ناموفق می‌شوند](/docs/self-hosted/architecture#وقتی-کارهای-پسزمینه-پیوسته-ناموفق-میشوند) |
| کارهای زمان‌بندی‌شده‌ای که اجرا نمی‌شوند، پیوسته ناموفق می‌شوند یا جا می‌افتند | [وقتی یک کار زمان‌بندی‌شده متوقف می‌شود یا پیوسته ناموفق است](/docs/self-hosted/architecture#وقتی-یک-کار-زمانبندیشده-متوقف-میشود-یا-پیوسته-ناموفق-است) |
| راه‌اندازی‌های دوباره فرایند، حافظه، حلقه رویداد و فرایندهای غایب | [وقتی یک فرایند پیوسته دوباره راه‌اندازی می‌شود](/docs/self-hosted/architecture#وقتی-یک-فرایند-پیوسته-دوباره-راهاندازی-میشود) |
| نسخه‌های ناهمسان، تنظیماتی که میان پادها فرق دارند، و نسخهٔ یک پراب سراسری | [وقتی بخش‌های OneUptime با نسخه‌ها یا تنظیمات متفاوت اجرا می‌شوند](/docs/self-hosted/architecture#وقتی-بخشهای-oneuptime-با-نسخهها-یا-تنظیمات-متفاوت-اجرا-میشوند) |
| Runnerهای سراسری | [وقتی یک Runner سراسری دیگر ضربان نمی‌فرستد](/docs/runbooks/agents#وقتی-یک-runner-سراسری-دیگر-ضربان-نمیفرستد) |
| درج‌های ردشده ClickHouse، جدول‌های فقط‌خواندنی، Keeper و درج‌های توزیع‌شده | [وقتی ClickHouse تله‌متری را رد می‌کند](/docs/self-hosted/clickhouse-disk#وقتی-clickhouse-تلهمتری-را-رد-میکند) |
| تله‌متری فراتر از دوره نگهداری | [تله‌متری فراتر از دوره نگهداری](/docs/self-hosted/clickhouse-disk#تلهمتری-فراتر-از-دوره-نگهداری) |
| دیسک ClickHouse که پیش‌بینی می‌شود پر شود | [چه وقت پر می‌شود](/docs/self-hosted/clickhouse-disk#چه-وقت-پر-میشود) |
| ضربان | [OneUptime را از بیرون پایش کنید](/docs/installation/docker-compose#oneuptime-را-از-بیرون-پایش-کنید)، و روی [Kubernetes](/docs/installation/kubernetes#oneuptime-را-از-بیرون-زیر-نظر-بگیرید) |
| دریافت نشدن داده، و تله‌متری از دست‌رفته | [وقتی OneUptime داده دریافت نمی‌کند](/docs/monitor/when-oneuptime-is-not-receiving) |
| پراب‌های سراسری عقب‌مانده، و تقسیم کار بین پراب‌ها | [پرابی عقب مانده است](/docs/probe/custom-probe#پرابی-عقب-مانده-است) |
| نشانی، و گواهی‌ای که افراد روی آن نشانی می‌گیرند | [HTTPS را روشن کنید](/docs/installation/self-hosting-guide#https-را-روشن-کنید) |
| DNS و شبکه | [سایر اتصال‌های خروجی](/docs/self-hosted/private-network-access#سایر-اتصالهای-خروجی) |
| کلید رمزنگاری | [وقتی ENCRYPTION_SECRET با پایگاه داده جور درنمی‌آید](/docs/self-hosted/secrets#وقتی-encryption_secret-با-پایگاه-داده-جور-درنمیآید)، و [چرخاندن ENCRYPTION_SECRET](/docs/self-hosted/secrets#چرخاندن-encryption_secret) برای کلیدی که همراه OneUptime آمده است |
| ثبت پراب سراسری | [REGISTER_PROBE_KEY](/docs/self-hosted/secrets#register_probe_key) |
| کلید خوشه | [ONEUPTIME_SECRET](/docs/self-hosted/secrets#oneuptime_secret) |
| رمزهای عبور پایگاه داده | [رمزهای عبور پایگاه داده](/docs/self-hosted/secrets#رمزهای-عبور-پایگاه-داده) |
| ایمیل ورودی | [پیکربندی OneUptime](/docs/self-hosted/sendgrid-inbound-email#پیکربندی-oneuptime) |
| callbackهای ردشده Twilio | [دسترسی شبکه را پیکربندی کنید](/docs/self-hosted/twilio-integration#۳-دسترسی-شبکه-را-پیکربندی-کنید) |
| callbackهای Twilio که به این سرور نمی‌رسند | [انتشار فراخوان‌های بازگشتی از یک استقرار خصوصی](/docs/self-hosted/twilio-integration#انتشار-فراخوانهای-بازگشتی-از-یک-استقرار-خصوصی) |
| چارت Helm، روی Kubernetes | [آنچه چارت دربارهٔ آن هشدار می‌دهد](/docs/installation/kubernetes#آنچه-چارت-دربارهٔ-آن-هشدار-میدهد) |
| نوشتن تله‌متری | [تنظیماتی که پیش‌فرضشان تغییر کرد](/docs/installation/upgrading#تنظیماتی-که-پیشفرضشان-تغییر-کرد) |
| Version, an upgrade in progress, and a database a newer version migrated | [Upgrading](/docs/installation/upgrading), on the standalone quickstart [Update the quickstart](/docs/installation/docker-compose#بهروزرسانی-شروع-سریع) |
| Datastore versions: older than OneUptime runs on, at their end of life, or newer than OneUptime is tested on | [Datastore versions](/docs/installation/upgrading#نسخههای-پایگاه-داده) |
