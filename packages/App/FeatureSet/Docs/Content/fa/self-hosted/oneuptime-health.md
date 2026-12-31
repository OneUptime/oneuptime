# سلامت OneUptime

OneUptime هر ۵ دقیقه خودش را بررسی می‌کند: پایگاه‌های داده‌اش، کارهای پس‌زمینه‌اش، پراب‌هایش، نشانی‌اش و تنظیماتش. آنچه نیاز به توجه دارد بالای **سلامت OneUptime** در داشبورد مدیریت فهرست می‌شود، بدترین اول. روی سرور، `npm run doctor` در Docker Compose، `docker compose -f compose.quickstart.yml run --rm doctor` در شروع سریع مستقل، و `helm test` و `diagnose.sh` در Kubernetes، همین یافته‌ها را چاپ می‌کنند. هر یافته به بخش خودش در این صفحه پیوند می‌دهد، یا به راهنمایی که آن را به‌طور کامل پوشش می‌دهد.

:::cards
- [پیش از شروع](#پیش-از-شروع): جایی که یافته‌ها فهرست می‌شوند، و فرمان‌هایی که این صفحه به کار می‌برد.
- [مخزن‌های داده‌ای که پاسخ نمی‌دهند](#مخزنهای-دادهای-که-پاسخ-نمیدهند): PostgreSQL، ClickHouse و Valkey.
- [سلامت PostgreSQL](#سلامت-postgresql): اتصال‌ها، استخر اتصال OneUptime، انتظارهای قفل، تراکنش‌های طولانی، تورم جدول‌ها، عمر شناسهٔ تراکنش، دیسک و اسلات‌های تکثیر، رپلیکای خواندنی، یک تجمیع‌کنندهٔ اتصال و گواهی TLS خود PostgreSQL.
- [سلامت Valkey](#سلامت-valkey): سیاست حذف کلید، حافظه، اتصال‌ها و ذخیره‌سازی روی دیسک.
- [سلامت ClickHouse](#سلامت-clickhouse): درج‌های ردشده، جهش‌ها، بخش‌ها، دیسک و طرح‌وارهٔ آن.
- [تله‌متری و ساعت‌ها](#تلهمتری-و-ساعتها): تله‌متری ردشده، و ساعت‌هایی که هم‌خوان نیستند.
- [پراب‌ها](#پرابها): دسته‌بندی، پینگ‌ها، مرورگر شبیه‌سازی و رپلیکاها.
- [نشانی و گواهی‌ها](#نشانی-و-گواهیها): نشانی بازدیدکنندگان، به‌روزرسانی‌های زنده، پراکسی جلوی OneUptime، TLS و مرجع صدور گواهی خودتان.
- [تنظیمات، پروانه و پیام‌رسانی](#تنظیمات-پروانه-و-پیامرسانی): متغیرهای محیطی، مهاجرت‌های هنگام راه‌اندازی، احراز هویت دو مرحله‌ای مدیران ارشد، پروانهٔ Enterprise، کانال‌های پیام‌رسانی و سفارشی، و Slack و Microsoft Teams.
- [از دید میزبان و خوشه](#از-دید-میزبان-و-خوشه): آنچه doctor زمان‌بندی‌شده روی سرور یا در خوشه یافت، و وقتی گزارش‌هایش قطع می‌شوند.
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
npm run logs -- app
```
@tab شروع سریع مستقل
```bash
# What OneUptime says is wrong, with each fix
docker compose -f compose.quickstart.yml run --rm doctor

# The containers, and the last lines of one's log
docker compose -f compose.quickstart.yml ps
docker compose -f compose.quickstart.yml logs --tail=200 app
```

این دستورها را کنار `compose.quickstart.yml` اجرا کنید. doctor روی ایمیج خود OneUptime اجرا می‌شود، پس نه به مخزن نیاز دارد و نه به Node.js: [شروع سریع مستقل](/docs/installation/docker-compose#شروع-سریع-مستقل-بدون-کلون-بدون-nodejs) را ببینید.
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

وقتی یافته می‌گوید دیسک PostgreSQL پر است، [دیسک PostgreSQL](#دیسک-postgresql) را ببینید. وقتی می‌گوید استخر اتصال OneUptime پر است در حالی که PostgreSQL پاسخ می‌دهد، PostgreSQL در حال اجراست: [استخر اتصال PostgreSQL](#استخر-اتصال-postgresql) را ببینید.

:::tabs
@tab Docker Compose
ببینید در حال اجراست یا نه، و بخوانید چرا متوقف شد:

```bash
npm run ps
npm run logs -- postgres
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

ClickHouse لاگ‌ها، متریک‌ها، ترِیس‌ها و نتایج مانیتورها را نگه می‌دارد. تا وقتی پاسخ نمی‌دهد، هیچ‌کدام ذخیره نمی‌شوند. مانیتورهای لاگ، متریک و ترِیس منتظر آن می‌مانند. همهٔ مانیتورهای دیگر، حوادث و فراخوانی آنکال ادامه می‌یابند. OneUptime بدون آن هم راه‌اندازی می‌شود و همین که پاسخ دهد از آن استفاده می‌کند. علت‌های معمول: کانتینر یا پادش متوقف شده، دیسکش پر است، یا حافظه‌اش تمام شده.

:::tabs
@tab Docker Compose
```bash
npm run ps
npm run logs -- clickhouse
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

Valkey کش OneUptime، شمارنده‌های محدودیت نرخ و قفل‌های آن را نگه می‌دارد و به‌روزرسانی‌های زنده را منتقل می‌کند. تا وقتی پاسخ ندهد، به‌روزرسانی‌های زنده متوقف می‌شوند و هیچ‌کس نمی‌تواند وارد شود، چون تلاش‌ها را نمی‌توان شمرد. مانیتورها، فراخوانی آنکال و دیگر کارهای پس‌زمینه ادامه می‌یابند. OneUptime بدون آن هم راه‌اندازی می‌شود و همین که پاسخ دهد از آن استفاده می‌کند. علت‌های معمول: کانتینر یا پادش متوقف شده، حافظه‌اش تمام شده، یا رمز عبوری که OneUptime با آن وصل می‌شود رمز عبور Valkey نیست.

:::tabs
@tab Docker Compose
```bash
npm run ps
npm run logs -- valkey
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli PING'
```

وقتی Valkey کار می‌کند، فرمان آخر `PONG` پاسخ می‌دهد. `npm start` را اجرا کنید تا دوباره راه‌اندازی شود. اگر Valkey خودتان را دارید، بررسی کنید که `VALKEY_HOST` در `config.env` به آن اشاره کند و سرور بتواند به آن برسد.
@tab Kubernetes
```bash
kubectl get pods my-oneuptime-valkey-0
kubectl logs my-oneuptime-valkey-0 -c valkey --previous --tail=200
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli PING
```

اگر `kubectl describe pod` می‌گوید `OOMKilled`: `valkey.master.resources.limits.memory` را بالا ببرید، سپس `helm upgrade` را اجرا کنید.
:::

## سلامت PostgreSQL

### اتصال‌های PostgreSQL

PostgreSQL به `max_connections` نزدیک است. وقتی همهٔ اتصال‌ها گرفته شوند، اتصال‌های تازه را رد می‌کند، و درخواست‌ها و کارهای پس‌زمینه ناموفق می‌شوند.

سلامت OneUptime هر اتصال را در برابر تعدادی که نقش OneUptime می‌تواند باز کند می‌شمارد، و آن را با یک قاعده می‌سنجد، در یافته‌هایش، در **سلامت ← ظرفیت** و ایمیل‌هایش، و در اعلان‌های قطعی. از ۸۰٪ ارزش نگاه کردن دارد: ظرفیت آن را نزدیک سقف نشان می‌دهد و به مدیران ارشد ایمیل می‌زند. از ۹۰٪ چیزی است که باید رفع شود: ایمیل ظرفیت بحرانی علامت می‌خورد، و یک اعلان قطعی فرستاده می‌شود. وقتی شمار اتصال‌ها دوباره به زیر ۸۰٪ برگردد، اعلان می‌گوید که مشکل تمام شده است.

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

### استخر اتصال PostgreSQL

هر فرایند OneUptime حداکثر تعداد معینی اتصال به PostgreSQL باز می‌کند، یعنی استخر خود را: به‌طور پیش‌فرض ۵۰. استخر هم هنگام شروع بررسی و هم هنگام پایان آن پر بود، و پرس‌وجوها منتظر یک اتصال ماندند. پرس‌وجویی که بیش از حد منتظر بماند ناموفق می‌شود. علت معمول، پرس‌وجوهای کند یا مسدودی است که اتصال‌هایشان را نگه می‌دارند: **انتظار قفل در PostgreSQL** و **تراکنش‌های طولانی PostgreSQL** نشست‌هایی را که سد راهشان هستند نام می‌برند، پس اول آن‌ها را رفع کنید. وقتی پرس‌وجوهای یک فرایند آن‌قدر منتظر می‌مانند که ناموفق شوند، یافتهٔ **PostgreSQL** آن می‌گوید استخر پر است در حالی که PostgreSQL پاسخ می‌دهد، و این راه‌حل برای آن هم کارساز است.

:::tabs
@tab Docker Compose
ببینید کدام کانتینرها اتصال‌ها را در اختیار دارند، در چه وضعیتی، و کدام پرس‌وجوها طولانی‌ترین زمان را در حال اجرا بوده‌اند:

```bash
echo "SELECT client_addr, state, count(*) FROM pg_stat_activity WHERE datname = current_database() GROUP BY 1, 2 ORDER BY 3 DESC; SELECT pid, client_addr, now() - query_start AS running_for, left(query, 100) FROM pg_stat_activity WHERE datname = current_database() AND state <> 'idle' ORDER BY 3 DESC LIMIT 10; SHOW max_connections;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

اگر OneUptime به اتصال‌های بیشتری نیاز دارد، `DATABASE_MAX_OPEN_CONNECTIONS` را در `config.env` بالاتر از ۵۰، مقدار پیش‌فرضش، تنظیم کنید، طوری که استخر همهٔ کانتینرها روی هم در حد `max_connections` در PostgreSQL (`POSTGRES_MAX_CONNECTIONS`) بماند. سپس `npm start` را اجرا کنید.
@tab Kubernetes
ببینید کدام پادها اتصال‌ها را در اختیار دارند، در چه وضعیتی، و کدام پرس‌وجوها طولانی‌ترین زمان را در حال اجرا بوده‌اند:

```bash
echo "SELECT client_addr, state, count(*) FROM pg_stat_activity WHERE datname = current_database() GROUP BY 1, 2 ORDER BY 3 DESC; SELECT pid, client_addr, now() - query_start AS running_for, left(query, 100) FROM pg_stat_activity WHERE datname = current_database() AND state <> 'idle' ORDER BY 3 DESC LIMIT 10; SHOW max_connections;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

اگر OneUptime به اتصال‌های بیشتری نیاز دارد، `deployment.databaseMaxOpenConnections` را در مقادیر Helm خود بالا ببرید، یا `databaseMaxOpenConnections` خود یک جزء را، طوری که استخر همهٔ پادها روی هم در حد `max_connections` در PostgreSQL بماند. سپس `helm upgrade` را اجرا کنید.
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

### تراکنش‌های طولانی PostgreSQL

یک تراکنش بیش از یک ساعت است که باز مانده، پس vacuum نمی‌تواند ردیف‌هایی را که آن تراکنش ممکن است هنوز ببیند پاک کند: جدول‌ها و ایندکس‌هایشان بزرگ‌تر می‌شوند، و پرس‌وجوها کند می‌شوند. نشست‌های خود OneUptime نمی‌توانند تراکنشی را این‌قدر باز نگه دارند. کلاینت دیگری از پایگاه داده‌اش می‌تواند: یک `psql` که پس از `BEGIN` باز مانده، یک `pg_dump` طولانی، یک ابزار گزارش‌گیری، یک تراکنش آماده‌شده (prepared) که هیچ‌کس آن را commit نکرده، یا یک اسلات تکثیر که گره آماده‌به‌کار یا مصرف‌کننده‌اش عقب افتاده است. یافته می‌گوید کدام: نشست، با شناسهٔ فرایندش؛ تراکنش آماده‌شده، با gid آن؛ یا اسلات تکثیر. از ۶ ساعت به بعد، یا وقتی vacuum را بیش از ۱۰۰ میلیون شناسهٔ تراکنش عقب نگه دارد، چیزی است که باید رفع شود. بگذارید پشتیبان‌گیری یا بازیابی تمام شود، مگر آنکه گیر کرده باشد، و هرگز نشستی را که یک مهاجرت OneUptime را اجرا می‌کند پایان ندهید: مهاجرتی که نیمه‌کاره پایان یابد، در راه‌اندازی بعدی از نو شروع می‌شود.

:::tabs
@tab Docker Compose
تراکنش‌هایی را که طولانی‌ترین زمان باز مانده‌اند، و تراکنش‌های آماده‌شده را فهرست کنید:

```bash
echo "SELECT pid, now() - xact_start AS open_for, usename, application_name, client_addr, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SELECT gid, prepared, owner FROM pg_prepared_xacts;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

نشستی را که یافته نام می‌برد با شناسهٔ فرایندش پایان دهید، که تراکنش آن را برمی‌گرداند. یک تراکنش آماده‌شده را با gid آن commit کنید یا برگردانید، همان کاری که برنامه‌ای که آن را آماده کرده بود می‌کرد:

```bash
echo "SELECT pg_terminate_backend(<pid>);" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "ROLLBACK PREPARED '<gid>';" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

اسلات تکثیری را که گره آماده‌به‌کار یا مصرف‌کننده‌اش دیگر وجود ندارد، همان‌طور که [اسلات تکثیر PostgreSQL](#اسلات-تکثیر-postgresql) نشان می‌دهد حذف کنید.
@tab Kubernetes
تراکنش‌هایی را که طولانی‌ترین زمان باز مانده‌اند، و تراکنش‌های آماده‌شده را فهرست کنید:

```bash
echo "SELECT pid, now() - xact_start AS open_for, usename, application_name, client_addr, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SELECT gid, prepared, owner FROM pg_prepared_xacts;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

نشستی را که یافته نام می‌برد با شناسهٔ فرایندش پایان دهید، که تراکنش آن را برمی‌گرداند. یک تراکنش آماده‌شده را با gid آن commit کنید یا برگردانید، همان کاری که برنامه‌ای که آن را آماده کرده بود می‌کرد:

```bash
echo "SELECT pg_terminate_backend(<pid>);" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "ROLLBACK PREPARED '<gid>';" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

اسلات تکثیری را که گره آماده‌به‌کار یا مصرف‌کننده‌اش دیگر وجود ندارد، همان‌طور که [اسلات تکثیر PostgreSQL](#اسلات-تکثیر-postgresql) نشان می‌دهد حذف کنید.
:::

### تورم جدول در PostgreSQL

یک جدول بیش از یک میلیون ردیف مرده دارد، بیش از یک‌پنجم ردیف‌های زنده‌اش، و vacuum یک روز است که آن را پاک‌سازی نکرده است. ردیف‌های مرده چیزی‌اند که به‌روزرسانی‌ها و حذف‌ها به جا می‌گذارند تا وقتی vacuum آن‌ها را پاک کند: تا آن زمان، جدول و ایندکس‌هایش بزرگ‌تر می‌شوند، و پرس‌وجوهایی که آن را می‌خوانند کند می‌شوند. وقتی چیزی vacuum را عقب نگه می‌دارد، یافته آن را نام می‌برد: همان‌طور که [تراکنش‌های طولانی PostgreSQL](#تراکنشهای-طولانی-postgresql) نشان می‌دهد، اول به آن پایان دهید، چون vacuum نمی‌تواند ردیفی را که هنوز نگه داشته شده پاک کند.

:::tabs
@tab Docker Compose
جدول‌هایی را که بیشترین ردیف مرده را دارند، آخرین باری که هر کدام vacuum شد، و اینکه autovacuum روشن است یا نه ببینید:

```bash
echo "SELECT relname, n_dead_tup, n_live_tup, last_autovacuum, last_vacuum FROM pg_stat_user_tables ORDER BY n_dead_tup DESC LIMIT 10; SHOW autovacuum;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

جدولی را که یافته نام می‌برد vacuum کنید:

```bash
echo 'VACUUM (VERBOSE, ANALYZE) "<table>";' | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

اگر دوباره رخ داد، بررسی کنید که autovacuum روشن باشد، هم برای PostgreSQL و هم برای آن جدول.
@tab Kubernetes
جدول‌هایی را که بیشترین ردیف مرده را دارند، آخرین باری که هر کدام vacuum شد، و اینکه autovacuum روشن است یا نه ببینید:

```bash
echo "SELECT relname, n_dead_tup, n_live_tup, last_autovacuum, last_vacuum FROM pg_stat_user_tables ORDER BY n_dead_tup DESC LIMIT 10; SHOW autovacuum;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

جدولی را که یافته نام می‌برد vacuum کنید:

```bash
echo 'VACUUM (VERBOSE, ANALYZE) "<table>";' | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

اگر دوباره رخ داد، بررسی کنید که autovacuum روشن باشد، هم برای PostgreSQL و هم برای آن جدول.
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

### دیسک PostgreSQL

ولوم PostgreSQL در حال پر شدن است، یا PostgreSQL نوشتنی را رد کرد چون دیسکش پر است. هر حادثه، هشدار، تغییر وضعیت مانیتور و رویداد آنکال در PostgreSQL ذخیره می‌شود. وقتی دیسکش پر شود، هر نوشتنی را رد می‌کند، و وقتی نتواند WAL خود را بنویسد متوقف می‌شود: OneUptime هم با آن متوقف می‌شود. OneUptime همهٔ پایگاه‌های داده و WAL را با اندازهٔ ولوم می‌سنجد: از ۸۰٪ استفاده ارزش نگاه کردن دارد، و از ۹۰٪ چیزی است که باید رفع شود. **سلامت ← ظرفیت** هم به مدیران ارشد ایمیل می‌زند. نوشتن ردشده تا ۱۰ دقیقه پس از آخرین مورد گزارش می‌شود، روی هر نصبی. وقتی یک اسلات تکثیر که هیچ چیز از آن استفاده نمی‌کند WAL را روی ولوم نگه می‌دارد، یافته آن را نام می‌برد: [اسلات تکثیر PostgreSQL](#اسلات-تکثیر-postgresql) را ببینید.

:::tabs
@tab Docker Compose
PostgreSQL همراه OneUptime داده‌هایش را در ولوم `postgres` نگه می‌دارد، روی دیسک خود سرور، که یافتهٔ **دیسک ClickHouse** همین حالا هم آن را زیر نظر دارد. ببینید دیسک چقدر پر است، و چه چیزی جا را گرفته است:

```bash
df -h
echo "SELECT datname, pg_size_pretty(pg_database_size(datname)) FROM pg_database ORDER BY pg_database_size(datname) DESC; SELECT pg_size_pretty(sum(size)) AS wal FROM pg_ls_waldir();" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

روی دیسک سرور فضا آزاد کنید، یا آن را بزرگ‌تر کنید. وقتی PostgreSQL دیسک جداگانهٔ خودش را دارد، `POSTGRES_VOLUME_SIZE_BYTES` را در `config.env` روی اندازهٔ آن تنظیم کنید (`500G`، `500Gi` یا بر حسب بایت) و `npm start` را اجرا کنید، تا OneUptime بتواند بگوید چقدر پر است. هر وقت دیسک را بزرگ‌تر کردید، دوباره آن را تنظیم کنید.
@tab Kubernetes
چارت اندازهٔ ولوم PostgreSQL را به OneUptime می‌گوید: `postgresql.primary.persistence.size` (به‌طور پیش‌فرض 25Gi)، یا با CloudNativePG، `postgresOperator.cnpg.persistence.size`. برای PostgreSQL خودتان، `externalPostgres.volumeSize` را روی اندازهٔ دیسک آن تنظیم کنید. ببینید ولوم چقدر پر است، و اینکه آیا StorageClass آن می‌تواند آن را بزرگ‌تر کند:

```bash
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- df -h /var/lib/postgresql/data
kubectl get storageclass -o custom-columns=NAME:.metadata.name,EXPANSION:.allowVolumeExpansion
```

اندازه را در مقادیر Helm خود بالا ببرید و `helm upgrade` را اجرا کنید: اگر StorageClass ولوم اجازهٔ بزرگ کردن ولوم را بدهد، ولوم درجا بزرگ‌تر می‌شود. دیسک PostgreSQL خودتان را همان‌جا که اجرا می‌شود بزرگ‌تر کنید، سپس `externalPostgres.volumeSize` را روی اندازهٔ تازه‌اش تنظیم کنید.

فضای ذخیره‌سازی‌ای مثل `local-path` که k3s به کار می‌برد، `hostPath` یا NFS، ولوم را به اندازه‌اش محدود نمی‌کند: در این حالت `df` در بالا دیسک زیر آن را نشان می‌دهد، با جایی بیش از آنچه یافته حساب می‌کند. اندازهٔ آن دیسک را با `extraEnv` در مقادیر Helm خود به OneUptime بگویید، `helm upgrade` را اجرا کنید، و هر وقت دیسک را بزرگ‌تر کردید، دوباره آن را تنظیم کنید:

```yaml title="values.yaml"
extraEnv:
  - name: POSTGRES_VOLUME_SIZE_BYTES
    value: 2Ti
```

وقتی ClickHouse هم داده‌هایش را روی همان دیسک نگه می‌دارد، یافتهٔ **دیسک ClickHouse** کل دیسک را زیر نظر دارد.
:::

### اسلات تکثیر PostgreSQL

یک اسلات تکثیر هر قطعهٔ WAL را که گره آماده‌به‌کار یا مصرف‌کننده‌اش هنوز دریافت نکرده نگه می‌دارد. وقتی دیگر هیچ چیز از اسلات استفاده نمی‌کند، مانند گره آماده‌به‌کاری که حذف شده یا ابزار پشتیبان‌گیری یا ثبت تغییرات داده (change data capture) که متوقف شده، اسلات آن قطعه‌ها را برای همیشه نگه می‌دارد، و دیسک PostgreSQL پر می‌شود. یافته اسلاتی را نام می‌برد که هیچ چیز از آن استفاده نمی‌کند و بیش از ۱ GB از WAL را نگه می‌دارد، و از ۱۰ GB یا یک‌پنجم ولوم به بعد آن را چیزی می‌داند که باید رفع شود. آن را فقط وقتی حذف کنید که دیگر هیچ چیز به آن نیاز ندارد. اگر یک گره آماده‌به‌کار یا یک ابزار هنوز به آن نیاز دارد، آن را دوباره راه بیندازید تا عقب‌ماندگی‌اش را جبران کند.

:::tabs
@tab Docker Compose
اسلات‌ها را فهرست کنید، با اینکه آیا چیزی از هر کدام استفاده می‌کند، و WALی که هر کدام نگه می‌دارد:

```bash
echo "SELECT slot_name, slot_type, active, pg_size_pretty(pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn)) AS retained FROM pg_replication_slots ORDER BY pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn) DESC NULLS LAST;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

اسلاتی را که یافته نام می‌برد حذف کنید:

```bash
echo "SELECT pg_drop_replication_slot('<slot>');" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
@tab Kubernetes
اسلات‌ها را فهرست کنید، با اینکه آیا چیزی از هر کدام استفاده می‌کند، و WALی که هر کدام نگه می‌دارد:

```bash
echo "SELECT slot_name, slot_type, active, pg_size_pretty(pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn)) AS retained FROM pg_replication_slots ORDER BY pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn) DESC NULLS LAST;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

اسلاتی را که یافته نام می‌برد حذف کنید:

```bash
echo "SELECT pg_drop_replication_slot('<slot>');" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

با PostgreSQL خودتان، همین دستورها را با کلاینت خودتان اجرا کنید.
:::

### نسخهٔ خواندنی PostgreSQL

OneUptime پرس‌وجوهای فقط‌خواندنی را به یک رپلیکای خواندنی می‌فرستد، و این رپلیکا پاسخ نمی‌دهد، پس آن‌ها به‌جایش به سرور اصلی می‌روند. چیزی از دست نمی‌رود، اما سرور اصلی همهٔ کار را انجام می‌دهد.

:::tabs
@tab Docker Compose
`DATABASE_READ_REPLICA_HOST` و `DATABASE_READ_REPLICA_PORT` در `config.env` رپلیکا را نام می‌برند. ببینید چه مقداری دارند، و چرا برنامه نتوانست به آن برسد:

```bash
grep -E '^DATABASE_READ_REPLICA_(HOST|PORT)=' config.env
npm run logs -- app | grep -i replica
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

وقتی `DATABASE_LOCK_TIMEOUT_MS` و `DATABASE_DISABLE_JIT` تنظیم شده باشند، OneUptime هنگام اتصال، `lock_timeout` و `jit=off` را از PostgreSQL می‌خواهد. یک تجمیع‌کنندهٔ اتصال جلوی PostgreSQL، مانند PgBouncer خودتان، آن‌ها را حذف کرده است، پس یک پرس‌وجو می‌تواند بی‌پایان منتظر یک قفل بماند.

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
npm run logs -- app | grep "TLS failed"
```
@tab Kubernetes
ببینید برنامه از مقادیر شما چه می‌گیرد:

```bash
kubectl get deploy my-oneuptime-app -o yaml | grep -A 1 DATABASE_SSL_REJECT_UNAUTHORIZED
```

`externalPostgres.ssl.verify: true` را تنظیم کنید، با CA امضاکنندهٔ گواهی PostgreSQL در `externalPostgres.ssl.ca`، مگر آنکه یک CA عمومی آن را امضا کرده باشد، و `helm upgrade` را اجرا کنید. وقتی گواهی پذیرفته نشود، OneUptime وصل نمی‌شود، و برنامه و Job مهاجرت دلیلش را در لاگ می‌نویسند:

```bash
kubectl logs deploy/my-oneuptime-app --tail=200 | grep "TLS failed"
```
:::

## سلامت Valkey

### سیاست حذف کلید Valkey

وقتی `maxmemory-policy` در Valkey چیزی جز `noeviction` باشد، Valkey برای باز کردن جا کلیدها را حذف می‌کند. قفل‌ها و شمارنده‌های OneUptime در Valkey نگه داشته می‌شوند، پس Valkey می‌تواند یک قفل یا یک شمارنده را بی‌آنکه خبری بدهد حذف کند.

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

Valkey به `maxmemory` خود نزدیک است، یا اصلاً آن را ندارد. وقتی پر شود، نوشتن‌ها را رد می‌کند: هیچ‌کس نمی‌تواند وارد شود، و تله‌متری رد می‌شود.

سلامت OneUptime آن را با یک قاعده می‌سنجد، در یافته‌هایش، در **سلامت ← ظرفیت** و ایمیل‌هایش، و در اعلان‌های قطعی. از ۷۰٪ `maxmemory` ارزش نگاه کردن دارد: ظرفیت آن را نزدیک سقف نشان می‌دهد و به مدیران ارشد ایمیل می‌زند. از ۸۵٪ چیزی است که باید رفع شود: OneUptime از آنجا تله‌متری را رد می‌کند (`TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT`، که اگر آن را پایین‌تر تنظیم کنید، از همان حد خودش چیزی است که باید رفع شود)، ایمیل ظرفیت بحرانی علامت می‌خورد، و یک اعلان قطعی فرستاده می‌شود. وقتی Valkey دوباره به زیر ۷۰٪ برگردد، اعلان می‌گوید که مشکل تمام شده است. Valkey بدون `maxmemory` هم ارزش نگاه کردن دارد: آن‌قدر بزرگ می‌شود تا حافظهٔ سرورش تمام شود، و آنگاه به‌اجبار متوقف می‌شود.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO memory' | grep -E 'used_memory_human|maxmemory_human'
```

`VALKEY_MAX_MEMORY` را در `config.env` بالا ببرید (اگر خالی بماند، `2gb` در نظر گرفته می‌شود)، سپس `npm start` را اجرا کنید. OneUptime در آنجا نه تله‌متری نگه می‌دارد و نه کار پس‌زمینه، پس پیدا کنید چه چیزی آن را پر می‌کند، مانند برنامهٔ دیگری که از همان Valkey استفاده می‌کند.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO memory | grep -E 'used_memory_human|maxmemory_human'
```

`valkey.master.resources.limits.memory` را بالا ببرید (`maxmemory` در Valkey سهمی از آن است)، یا `valkey.maxmemory` را تنظیم کنید. سپس `helm upgrade` را اجرا کنید.
:::

### حذف کلیدهای Valkey

Valkey برای باز کردن جا کلیدهایی را حذف کرده است، و با آن‌ها شمارنده‌های محدودیت نرخ، قفل‌ها یا داده‌های کش را هم. این وقتی رخ می‌دهد که سیاست حذف کلید `noeviction` نباشد و حافظه پر باشد. هر دو را رفع کنید، همان‌طور که در [سیاست حذف کلید Valkey](#سیاست-حذف-کلید-valkey) و [حافظه Valkey](#حافظه-valkey) آمده است.

Valkey کلیدهایی را که حذف کرده از لحظهٔ راه‌اندازی‌اش می‌شمارد. سلامت OneUptime به شما می‌گوید در ۳۰ دقیقهٔ گذشته چند کلید حذف کرده است، همراه با شمار آن‌ها از زمان راه‌اندازی: هر چند دقیقه یک بار خوانشی از شمارنده‌های Valkey را در خود Valkey نگه می‌دارد، و خوانش‌ها را با هم مقایسه می‌کند. نیم ساعت پس از آخرین حذف، یافته از بین می‌رود، و اعلان قطعی هم پایان می‌یابد، بی‌آنکه Valkey دوباره راه‌اندازی شود. بدون خوانشی قدیمی‌تر، شماری که روی Valkeyای با کمتر از یک ساعت عمر دیده شود تازه به حساب می‌آید؛ شمار روی Valkeyای که مدت بیشتری اجرا شده گفته نمی‌شود، چون OneUptime نمی‌تواند بگوید کی رخ داده است.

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

Valkey اتصال‌هایی را رد کرد، چون به `maxclients` رسیده بود. هر اتصالی که برنامه یا کارگر باز می‌کند به حساب می‌آید.

مانند کلیدهای حذف‌شده، سلامت OneUptime به شما می‌گوید در ۳۰ دقیقهٔ گذشته چند اتصال را رد کرده است، و یافته نیم ساعت پس از آخرین مورد از بین می‌رود. از ۱۰۰ مورد در این مدت به بعد، چیزی است که باید رفع شود.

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
npm run logs -- valkey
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

### Valkey دوباره راه‌اندازی شد

Valkey در یک روز گذشته دوباره راه‌اندازی شده است: کانتینر یا پاد آن دوباره راه‌اندازی شده، به‌دلیل حافظه‌اش متوقف شده یا به گرهٔ دیگری منتقل شده، یا سرور آن دوباره راه‌اندازی شده است. Valkey به‌طور پیش‌فرض چیزی روی دیسک نگه نمی‌دارد، پس خالی برمی‌گردد. هیچ کار در صفی از بین نمی‌رود، چون صف‌های OneUptime در PostgreSQL قرار دارند. کش‌ها، شمارنده‌های محدودیت نرخ و قفل‌هایی را که Valkey نگه می‌داشت، OneUptime به‌مرور دوباره می‌سازد، پس راه‌حل این است که پیدا کنید چرا دوباره راه‌اندازی شد.

Valkey می‌تواند آنچه را نگه می‌دارد پس از راه‌اندازی دوباره حفظ کند، اما هزینه دارد: هر تغییر را روی دیسک می‌نویسد، در یک فایل فقط‌افزودنی که هر ثانیه همگام می‌شود، و این فضای دیسک می‌گیرد و روی دیسک کند کمی تأخیر اضافه می‌کند. در Kubernetes سقف حافظهٔ آن نیز پایین‌تر تنظیم می‌شود تا برای بازنویسی فایل جا بماند.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO server' | grep uptime_in_seconds
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO persistence' | grep aof_enabled
npm run logs -- valkey
```

برای آنکه آنچه Valkey نگه می‌دارد پس از راه‌اندازی دوباره باقی بماند، `VALKEY_APPEND_ONLY=yes` را در `config.env` تنظیم کنید و سپس `npm start` را اجرا کنید. Valkey برای روشن کردن آن یک بار دوباره راه‌اندازی می‌شود و آن راه‌اندازی آنچه را نگه می‌داشت حفظ نمی‌کند.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO server | grep uptime_in_seconds
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO persistence | grep aof_enabled
kubectl describe pod my-oneuptime-valkey-0
```

برای آنکه آنچه Valkey نگه می‌دارد پس از راه‌اندازی دوباره باقی بماند، `valkey.master.persistence.enabled: true` را روی یک دیسک سریع تنظیم کنید و سپس `helm upgrade` را اجرا کنید. Kubernetes اجازه نمی‌دهد یک ارتقا ولومی به StatefulSet مربوط به Valkey اضافه کند، پس پیش از آن StatefulSet را حذف کنید و پادش را در حال اجرا رها کنید: `kubectl delete statefulset my-oneuptime-valkey --cascade=orphan`.
:::

## سلامت ClickHouse

### فشار بازگشتی درج ClickHouse

ClickHouse درج‌ها را رد می‌کند، پس OneUptime تله‌متری را معطل نگه می‌دارد و کارگرهایش منتظر می‌مانند. علت‌های معمول: دیسک آن تقریباً پر است، ادغام‌ها عقب افتاده‌اند ([بخش‌های فعال ClickHouse](#بخشهای-فعال-clickhouse))، یا تعداد درج‌هایی که هم‌زمان اجرا می‌شوند بیش از حد است.

:::tabs
@tab Docker Compose
```bash
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10; SELECT count() AS merges FROM system.merges;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
npm run logs -- clickhouse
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

OneUptime همین حالا هم درج‌های تله‌متری را دسته‌دسته انجام می‌دهد. دسته‌ها را بزرگ‌تر و کمتر کنید: `TELEMETRY_FANIN_MAX_CONCURRENT_INSERTS=1` را در `config.env` بگذارید، سپس `npm start` را اجرا کنید. آن‌گاه درج‌ها یکی پس از دیگری اجرا می‌شوند، هر کدام با آنچه در این میان رسیده است، و تله‌متری تازه یک یا دو ثانیه دیرتر دیده می‌شود. اگر ادغام‌ها باز هم عقب می‌مانند، به سرور CPU بیشتری بدهید.
@tab Kubernetes
```bash
echo "SELECT database, table, partition, count() AS parts FROM system.parts WHERE active GROUP BY 1, 2, 3 ORDER BY parts DESC LIMIT 10;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

OneUptime همین حالا هم درج‌های تله‌متری را دسته‌دسته انجام می‌دهد. وقتی تنها یک پاد تله‌متری را دریافت می‌کند، دسته‌ها را بزرگ‌تر و کمتر کنید: `app.telemetryFanInMaxConcurrentInserts` را برابر `1` بگذارید (و اگر `worker.enabled` را تنظیم کرده‌اید، همین را زیر `worker`). آن‌گاه درج‌ها یکی پس از دیگری اجرا می‌شوند، هر کدام با آنچه در این میان رسیده است، و تله‌متری تازه یک یا دو ثانیه دیرتر دیده می‌شود. اگر چند پاد از این دست دارید، بگذارید روی `4` بماند: ClickHouse خودش درج‌های آن‌ها را کنار هم می‌گذارد، و عدد کمتر می‌تواند بخش‌های بیشتری بسازد. CPU بیشتری را با `clickhouse.resources` به ClickHouse بدهید. سپس `helm upgrade` را اجرا کنید.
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
npm run logs -- app | grep "ClickHouse schema sync"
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

یک کارگر هر مدخل گزارش ممیزی را در ClickHouse ذخیره می‌کند، و وقتی ClickHouse آن را رد کند، تا حدود یک روز دوباره تلاش می‌کند. این یافته می‌گوید دست‌کم چند مدخل هنوز ذخیره نشده است: صف گزارش ممیزی کارهایی را که این مدخل‌ها را در خود دارند، یعنی ۱۰٬۰۰۰ کار آخر را، نگه می‌دارد تا وقتی یک مدیر ارشد آن‌ها را دوباره امتحان کند یا دور بریزد، و این مدخل‌ها در هیچ جای دیگری ذخیره نمی‌شوند. اول پیدا کنید چرا ClickHouse درج‌ها را رد می‌کند، مثلاً دیسکی که جا ندارد: [وقتی ClickHouse تله‌متری را رد می‌کند](/docs/self-hosted/clickhouse-disk#وقتی-clickhouse-تلهمتری-را-رد-میکند) را ببینید. وقتی ClickHouse دوباره درج‌ها را بپذیرد، در صفحهٔ نخست **سلامت OneUptime** در داشبورد مدیریت، زیر این یافته **تلاش دوباره** را انتخاب کنید. گزینهٔ **دور ریختن** آن‌ها را برای همیشه حذف می‌کند. [وقتی مدخل‌های گزارش ممیزی ذخیره نشدند](/docs/self-hosted/architecture#وقتی-مدخلهای-گزارش-ممیزی-ذخیره-نشدند) را ببینید.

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

OneUptime تله‌متری‌ای را که از پس آن برنمی‌آید رد می‌کند، و به فرستنده‌ها می‌گوید بعداً دوباره تلاش کنند. تله‌متری همهٔ پروژه‌ها را تا وقتی رد می‌کند که Valkey بیش از `TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT` از حافظه‌اش را مصرف می‌کند. بافری که تله‌متری در آن منتظر ClickHouse می‌ماند محدودیت‌های خودش را دارد: [بافر تله‌متری تقریباً پر](#بافر-تلهمتری-تقریباً-پر) را ببینید. مانیتورها در هر دو حالت به بررسی ادامه می‌دهند.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO memory' | grep -E 'used_memory_human|maxmemory_human'
npm run logs -- app
```

برای همهٔ پروژه‌ها: با `VALKEY_MAX_MEMORY` در `config.env` حافظهٔ بیشتری به Valkey بدهید. OneUptime در آنجا نه تله‌متری نگه می‌دارد و نه کار پس‌زمینه، پس پیدا کنید چه چیزی آن را پر می‌کند، مانند برنامهٔ دیگری که از همان Valkey استفاده می‌کند. برای یک پروژه: بودجه‌هایش را در صفحهٔ **بودجه‌های دریافت داده** آن تعیین کنید. سپس `npm start` را اجرا کنید.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO memory | grep -E 'used_memory_human|maxmemory_human'
kubectl logs deploy/my-oneuptime-app --tail=200
```

برای همهٔ پروژه‌ها: `valkey.master.resources.limits.memory` را بالا ببرید. OneUptime در آنجا نه تله‌متری نگه می‌دارد و نه کار پس‌زمینه، پس پیدا کنید چه چیزی آن را پر می‌کند، مانند برنامهٔ دیگری که از همان Valkey استفاده می‌کند. برای یک پروژه: بودجه‌هایش را در صفحهٔ **بودجه‌های دریافت داده** آن تعیین کنید. سپس `helm upgrade` را اجرا کنید.
:::

### بافر تله‌متری تقریباً پر

هر فرایند OneUptime که تله‌متری می‌گیرد، آن را تا وقتی ClickHouse ذخیره‌اش کند در یک بافر روی دیسک خودش نگه می‌دارد. وقتی ClickHouse تله‌متری را کندتر از رسیدنش ذخیره می‌کند، بافر پر می‌شود: از ۸۵٪ به بالا فرایند تله‌متری همهٔ پروژه‌ها را رد می‌کند تا وقتی که بافر دوباره زیر ۶۸٪ برود، و از نیمه‌پر به بالا تله‌متری پروژه‌ای را رد می‌کند که نیمی از بافر یا بیشتر را گرفته است. به فرستنده‌ها گفته می‌شود بعداً دوباره تلاش کنند. مانیتورها در هر دو حالت به بررسی ادامه می‌دهند.

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep -i "wal drain"
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

اول آنچه ClickHouse را کند می‌کند درست کنید: [فشار بازگشتی درج ClickHouse](#فشار-بازگشتی-درج-clickhouse) و [دیسک ClickHouse](#دیسک-clickhouse) می‌گویند چطور. برای پروژه‌ای که بیشترِ بافر را گرفته است: بودجه‌هایش را در صفحهٔ **بودجه‌های دریافت داده** آن تعیین کنید. برای اینکه بافر تا وقتی ClickHouse عقب‌ماندگی‌اش را جبران می‌کند بیشتر نگه دارد، `TELEMETRY_FANIN_MAX_PENDING_BYTES` را در `config.env` بالا ببرید: بافر می‌تواند روی دیسک تا چهار برابر آن بزرگ شود. سپس `npm start` را اجرا کنید.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -i "wal drain"
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

اول آنچه ClickHouse را کند می‌کند درست کنید: [فشار بازگشتی درج ClickHouse](#فشار-بازگشتی-درج-clickhouse) و [دیسک ClickHouse](#دیسک-clickhouse) می‌گویند چطور. برای پروژه‌ای که بیشترِ بافر را گرفته است: بودجه‌هایش را در صفحهٔ **بودجه‌های دریافت داده** آن تعیین کنید. هر پاد app بافر خودش را دارد: برای اینکه تا وقتی ClickHouse عقب‌ماندگی‌اش را جبران می‌کند بیشتر نگه دارد، `app.telemetryFanInMaxPendingBytes` را بالا ببرید؛ بافر می‌تواند روی دیسک پاد تا چهار برابر آن بزرگ شود. سپس `helm upgrade` را اجرا کنید.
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
kubectl exec deploy/my-oneuptime-app -- oneuptime in-container date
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

[پراب برای پینگ به چه نیاز دارد](/docs/probe/custom-probe#پراب-برای-پینگ-به-چه-نیاز-دارد) را ببینید.

:::tabs
@tab Docker Compose
```bash
npm run logs -- probe-1
```

پراب‌های OneUptime، یعنی `probe-1` و `probe-2`، قابلیت `NET_RAW` را دارند. اگر یافته از `no-new-privileges` نام می‌برد، فایل‌های Compose شما از ایمیج پراب قدیمی‌ترند: `npm run update` را اجرا کنید که هر دو را به یک نسخه می‌رساند. پرابی که خودتان اجرا می‌کنید: `--cap-add NET_RAW` را به `docker run` آن، یا `cap_add: [NET_RAW]` را به سرویس Compose آن اضافه کنید.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```

چارت sysctl `net.ipv4.ping_group_range` را برای پادهای پراب‌هایش روی `0 2147483647` می‌گذارد، تا بدون قابلیت `NET_RAW` پینگ کنند. اگر پرابی باز هم نمی‌تواند پینگ کند، این sysctl را به `probes.<name>.podSecurityContext.sysctls` در مقادیر Helm خود اضافه کنید: فهرستی که آنجا تنظیم کنید جای فهرست چارت را می‌گیرد.
:::

### مرورگر شبیه‌سازی پراب

پراب نمی‌تواند بررسی‌های مرورگر سینتتیک را اجرا کند، چون هیچ `browser-runner`ی به آن پاسخ نمی‌دهد. مرورگرها در کانتینر دومی کنار پراب اجرا می‌شوند. یافته می‌گوید پراب چه دیده است، و مانیتور سینتتیکی که پراب دیگری آن را بررسی نمی‌کند، تا وقتی پاسخی نیاید بررسی نمی‌شود.

:::tabs
@tab Docker Compose
```bash
npm run ps
npm run logs -- browser-runner
```

`npm start`، `browser-runner` را کنار `probe-1` اجرا می‌کند: وقتی فهرست آن را ندارد، اجرایش کنید. وقتی لاگ آن می‌گوید پورت 4100 در حال استفاده است، `GLOBAL_PROBE_1_BROWSER_RUNNER_PORT` را در `config.env` روی یک پورت آزاد بگذارید، سپس `npm start` را اجرا کنید. پرابی که خودتان اجرا می‌کنید، یا `probe-2`، یکی برای خودش لازم دارد: [اجرای مانیتورهای سینتتیک](/docs/probe/custom-probe#اجرای-مانیتورهای-سینتتیک) را ببینید.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-probe-one -c browser-runner --tail=200
```

چارت، `browser-runner` را در پاد هر پراب اجرا می‌کند. وقتی پاد چنین کانتینری ندارد، `probes.<name>.browserRunner.enabled` در مقادیر Helm شما `false` است: آن را روی `true` بگذارید، سپس `helm upgrade` را اجرا کنید. پرابی که خودتان اجرا می‌کنید یکی برای خودش لازم دارد: [اجرای مانیتورهای سینتتیک](/docs/probe/custom-probe#اجرای-مانیتورهای-سینتتیک) را ببینید.
:::

پرابی که از 18.8 قدیمی‌تر است خودش مرورگرها را اجرا می‌کند. آن را به‌روز کنید، یا به آن Chromium و دست‌کم ۵۱۲ MiB از `/dev/shm` بدهید.

### سلامت رپلیکاهای پراب

رونوشت‌هایی از یک پراب دچار مشکل‌اند، پس مانیتورهایشان با تأخیر بررسی می‌شوند یا اصلاً بررسی نمی‌شوند. هر نوع مشکل یافتهٔ جداگانه‌ای است: رونوشت‌ها را با نام میزبانشان نام می‌برد، و تنها تنظیم مربوط به آن نوع را. زیر **رپلیکاهای پراب** در صفحهٔ **پراب‌های سراسری** در سلامت OneUptime، هر رونوشت از هر پراب متصل با نام میزبانش، نسخه‌اش، آخرین باری که گزارش داد و ایرادی که دارد فهرست شده است.

- **نتیجه‌های ازدست‌رفته**: پراب نتوانست نتیجهٔ بررسی‌ها را به OneUptime بسپارد. OneUptime در حال راه‌اندازی دوباره یا دور از دسترس بود، یا وقتی صفش پر بود پاسخ «مشغول» داد، و لاگ پراب می‌گوید کدام. هیچ تنظیمی در خود پراب آن‌ها را برنمی‌گرداند: آن مشکل را رفع کنید، سپس پراب را دوباره راه‌اندازی کنید، چون شمارش از زمان راه‌اندازی آن است.
- **بررسی‌های سینتتیک در انتظار**: بیش از آنچه هم‌زمان اجرا می‌کند بررسی سینتتیک دارد. بگذارید بیشتر اجرا کند، و حافظهٔ لازم را به آن بدهید: تا ۱٫۵ GiB برای هر کدام.
- **پرس‌وجوهای دستگاه در انتظار**: هم‌زمان از بیشترین تعداد دستگاه شبکه‌ای که مجاز است پرس‌وجو می‌کند. بگذارید بیشتر پرس‌وجو کند، و CPU متناسب با آن را به آن بدهید.
- **کمبود CPU**: از کار می‌ایستد، پس بررسی‌هایش ممکن است به پایان مهلت برسند و مانیتورهایشان از کار افتاده به نظر برسند. CPU بیشتری به آن بدهید.

:::tabs
@tab Docker Compose
```bash
npm run logs -- probe-1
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

- بررسی‌های سینتتیک در انتظار: `probes.<name>.syntheticMonitorMaxConcurrency` را بالا ببرید، و `probes.<name>.browserRunner.resources.limits.memory` را هم متناسب با آن، حدود ۱٫۵ GiB برای هر کدام. پراب هم‌زمان به تعدادی اجرا می‌کند که در سقف حافظه‌اش جا شود، حداکثر ۴: تا وقتی سقف آن را به تعداد کمتری محدود می‌کند، سقف را بالا ببرید.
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
kubectl exec deploy/my-oneuptime-probe-one -- oneuptime in-container date
kubectl exec deploy/my-oneuptime-app -- oneuptime in-container date
```

همگام‌سازی زمان را روی گره‌ای که ساعتش نادرست است روشن کنید.
:::

### دسترسی پراب به اینترنت

یک پراب سراسری به اینترنت رسید و سپس دسترسی‌اش را از دست داد. هنگام راه‌اندازی، و هر ده دقیقه، از راه HTTPS و با تنظیمات پراکسی خودش به چند سایت شناخته‌شده درخواست می‌فرستد، و از زمانی که یافته نام می‌برد به هیچ‌کدام از آن‌ها نرسیده است. تا وقتی دوباره به آن‌ها برسد، نتیجهٔ بررسی‌های ناموفقش روی نشانی‌های عمومی را نگه می‌دارد، پس مانیتورهای آن‌ها به‌جای اینکه هر کدام حادثه‌ای باز کنند وضعیتشان را حفظ می‌کنند، و بررسی‌هایش روی نشانی‌های خصوصی را همچنان گزارش می‌دهد. اجرای **آزمایش مانیتور** هرگز نگه داشته نمی‌شود. راه خروج پراب به اینترنت را برگردانید: قواعد فایروال، پراکسی (`HTTP_PROXY`، `HTTPS_PROXY`)، تفکیک‌گر DNS و دروازهٔ NAT آن. پرابی که از زمان راه‌اندازی به آن سایت‌ها نرسیده است ایزوله در نظر گرفته می‌شود، و بررسی‌های ناموفقش را مانند قبل گزارش می‌دهد. پرابی که خودتان اجرا می‌کنید با `PROBE_HOLD_RESULTS_WHEN_OFFLINE=false` همهٔ آن‌ها را گزارش می‌دهد.

برای اینکه وقتی یک پراب سراسری آفلاین است هر بررسی ناموفق یک نشانی عمومی به‌جای نگه داشته شدن گزارش شود، با Docker Compose در `config.env` مقدار `GLOBAL_PROBE_1_HOLD_RESULTS_WHEN_OFFLINE=false` را بگذارید (`GLOBAL_PROBE_2_HOLD_RESULTS_WHEN_OFFLINE` برای `probe-2`) و `npm start` را اجرا کنید، یا در Kubernetes مقدار `probes.<name>.holdResultsWhenOffline: false` را در مقادیر Helm خود بگذارید و `helm upgrade` را اجرا کنید. در شبکه‌ای که عمداً از اینترنت جدا نگه داشته می‌شود، خود این بررسی را در همان جاها با `GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED=false` یا `probes.<name>.internetAccessCheckEnabled: false` خاموش کنید: آنگاه پراب از هیچ‌کدام از این سایت‌ها نمی‌پرسد، و این یافته برای آن نشان داده نمی‌شود.

لاگ پراب می‌گوید چه زمانی دسترسی‌اش را از دست داد، چرا، و چه زمانی دوباره به اینترنت رسید:

:::tabs
@tab Docker Compose
```bash
npm run logs -- probe-1 | grep -i internet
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
npm run logs -- probe-1
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```
:::

### یک پراب سراسری دیگر گزارش نمی‌دهد

یک پراب سراسری از زمانی که یافته نام می‌برد گزارشی نداده است، در حالی که پراب سراسری دیگری هنوز گزارش می‌دهد. مانیتورهایش فقط با پراب‌های دیگرشان بررسی می‌شوند، و مانیتوری که هیچ پراب دیگری بررسی‌اش نمی‌کند اصلاً بررسی نمی‌شود: یافته می‌گوید از هر کدام چند تا هست. علت‌های معمول: کانتینر یا پادش متوقف شده یا پیوسته دوباره راه‌اندازی می‌شود، نمی‌تواند به نشانی OneUptime برسد، یا سرور دیگر کلیدش را نمی‌شناسد. اگر دیگر آن را اجرا نمی‌کنید، مانیتورهایش را با **جابه‌جایی مانیتورها** زیر **تنظیمات ← پراب‌های سراسری** به پراب سراسری دیگری منتقل کنید، سپس همان‌جا آن را حذف کنید.

:::tabs
@tab Docker Compose
ببینید در حال اجراست یا نه، و بخوانید چرا متوقف شد:

```bash
npm run ps
npm run logs -- probe-1
```

سپس `npm start` را اجرا کنید تا دوباره راه‌اندازی شود. برای پراب دوم، `probe-2` را به کار ببرید.
@tab Kubernetes
ببینید در حال اجراست یا نه، و بخوانید چرا متوقف شد:

```bash
kubectl get pods | grep probe
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```

سپس آن را با `kubectl rollout restart deploy/my-oneuptime-probe-one` دوباره راه‌اندازی کنید. هر پراب از `probes` در مقادیر Helm با نام `my-oneuptime-probe-<key>` اجرا می‌شود.
:::

## نشانی و گواهی‌ها

**شبکه و دامنه‌ها**، زیر **سلامت OneUptime** در داشبورد مدیریت، آنچه را این بخش بررسی می‌کند در یک صفحه نشان می‌دهد، همراه با راه‌حل هر چیزی که ناموفق است: نشانی شما، همان‌گونه که بازدیدکنندگان بازش می‌کنند (نامش، نام میزبان و HTTPSی که با آن به OneUptime می‌رسد، WebSocketها، درخواست‌های ۵۰ مگابایتی، OTLP روی gRPC، HSTS و گواهی‌ای که افراد می‌گیرند)، اینکه OneUptime نشانی‌های بازدیدکنندگان را چگونه از هم تشخیص می‌دهد، اینکه پروژه‌ها چند دامنهٔ سفارشی دارند، چند تا از گواهی‌هایشان تمدید نمی‌شود یا منقضی می‌شود و چرا، و هر سرویس بیرون از سرور که تنظیمات آن به کار می‌برند، چه مستقیم و چه از راه پراکسی خروجی شما. فقط از میزبان‌هایی می‌پرسد که تنظیمات شما نام می‌برند. دامنه‌های سفارشی را می‌شمارد بی‌آنکه نام هیچ‌کدام را ببرد: هر دامنه متعلق به پروژهٔ خودش است، که **سلامت پیکربندی** آن می‌گوید چه مشکلی دارد. باز کردن صفحه نشان می‌دهد بررسی‌ها آخرین بار چه یافتند، و اگر در روز گذشته هیچ‌کدام اجرا نشده باشد، آن‌ها را اجرا می‌کند؛ **اجرای دوباره** همین حالا اجرایشان می‌کند. **کپی برای پشتیبانی** همهٔ آن را کپی می‌کند، و بستهٔ پشتیبانی همین را در `networkAndDomains` دارد.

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

`TRUSTED_PROXY_HOPS=2` پراکسی شما و ingress خود OneUptime را می‌شمارد: برای هر پراکسی دیگری که به `X-Forwarded-For` چیزی می‌افزاید، مانند یک CDN، یکی اضافه کنید. سپس `npm start` را اجرا کنید. اگر پراکسی روی ماشین دیگری است، با فایروال خود کاری کنید که فقط پراکسی به پورت‌های ۸۰ و ۴۴۳ برسد. [استفاده از پراکسی معکوس خودتان](/docs/installation/docker-compose#استفاده-از-پراکسی-معکوس-خودتان) هر گام را دارد. متعادل‌کننده باری که هر اتصال را خودش پایان می‌دهد، مانند متعادل‌کننده بار DigitalOcean یا Hetzner، هیچ سرآیند `X-Forwarded-For` اضافه نمی‌کند: کاری کنید که پروتکل PROXY را بفرستد، و همان‌طور که [پشت متعادل‌کننده باری که پروتکل PROXY می‌فرستد](/docs/installation/docker-compose#پشت-متعادلکننده-باری-که-پروتکل-proxy-میفرستد) نشان می‌دهد، `INGRESS_PROXY_PROTOCOL=true` را همراه با نشانی‌هایش در `INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES` تنظیم کنید.
@tab Kubernetes
اگر Service دروازهٔ چارت از نوع `LoadBalancer` یا `NodePort` است، نشانی هر بازدیدکننده را در راه رسیدن به دروازه نگه دارید. این را در مقادیر Helm خود تنظیم کنید، سپس `helm upgrade` را اجرا کنید:

```yaml title="values.yaml"
nginx:
  service:
    externalTrafficPolicy: Local
```

پشت کنترلر ingress خودتان (`ingress.enabled`)، به‌جای آن `externalTrafficPolicy: Local` را روی Service خود کنترلر تنظیم کنید. چارت Service دروازه را داخلی می‌کند تا کنترلر تنها راه ورود باشد، و `trustedProxyHops` را برای کلاس کنترلر تنظیم می‌کند.

متعادل‌کننده باری که اتصال را خودش پایان می‌دهد، مانند یک AWS Classic Load Balancer، هر سیاستی هم که تنظیم شده باشد نشانی خودش را نشان می‌دهد: کاری کنید که پروتکل PROXY را بفرستد، و همان‌طور که [پشت متعادل‌کننده باری که پروتکل PROXY می‌فرستد](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#behind-a-load-balancer-that-sends-the-proxy-protocol) در راهنمای چارت نشان می‌دهد، `nginx.proxyProtocol.enabled: true` را همراه با نشانی‌هایش در `nginx.proxyProtocol.trustedAddresses` تنظیم کنید؛ یا یک کنترلر ingress را که پروتکل PROXY را می‌خواند در جلو بگذارید، و افراد را از راه Ingress چارت وارد کنید. برای جبران یک نشانی مشترک، `trustedProxyHops` را بالا نبرید: فراتر از پراکسی‌هایی که بازدیدکننده واقعاً از آن‌ها می‌گذرد، مدخلی را می‌خواند که خود بازدیدکننده می‌نویسد.
:::

### به‌روزرسانی‌های زنده

صفحه‌ها از راه یک اتصال به `/realtime/socket` خودبه‌خود به‌روز می‌شوند. پراکسی‌ای جلوی OneUptime که سرآیندهای `Upgrade` و `Connection` را منتقل نکند، WebSocketها را متوقف می‌کند؛ پراکسی‌ای که اتصال‌های باز مانده را می‌بندد، آن‌ها را قطع می‌کند؛ و پراکسی‌ای که درخواست‌های long-polling یک صفحه را میان سرورهای App پخش می‌کند، راه جایگزین را از کار می‌اندازد. وقتی هیچ‌کدام از اتصال‌های یک روز کامل WebSocket نداشت، OneUptime می‌گوید پراکسی‌ای جلوی آن، WebSocketها را مسدود می‌کند، همراه با راه‌حل برای پراکسی‌ای که [بررسی نشانی](#پراکسی-جلوی-oneuptime) آخرین بار نام برد؛ یک اتصال WebSocket کافی است تا این یافته از بین برود.

:::tabs
@tab Docker Compose
پراکسی شما باید سرآیندهای `Upgrade` و `Connection` را برای `/realtime/socket` منتقل کند و اتصال‌ها را بیش از یک دقیقه باز نگه دارد. [پراکسی را پیکربندی کنید](/docs/installation/docker-compose#پراکسی-را-پیکربندی-کنید) تنظیمات Caddy، NGINX و Traefik را دارد.
@tab Kubernetes
دروازهٔ OneUptime اتصال‌های WebSocket را منتقل می‌کند. پشت کنترلر ingress خودتان، مهلت‌های خواندن و ارسال آن را به بیش از یک دقیقه برسانید و بگذارید اتصال‌های WebSocket را منتقل کند: [به‌روزرسانی‌های زنده به مرورگر نمی‌رسند](/docs/installation/kubernetes#بهروزرسانیهای-زنده-به-مرورگر-نمیرسند) را ببینید.
:::

### پراکسی جلوی OneUptime

`npm run doctor` و `diagnose.sh` کاری می‌کنند که OneUptime نشانی‌ای را که مردم باز می‌کنند، از راه هر چیزی که جلوی آن قرار دارد، همان‌گونه باز کند که مرورگرها و exporterها باز می‌کنند. هر چیزی که عبور نکند یک یافته است، همراه با خطی که باید در پراکسی‌ای که پاسخ داد تغییر کند:

- **نام میزبان.** OneUptime نشانی خودش، صفحه‌های وضعیت و دامنه‌های سفارشی را با سرآیند `Host` از هم تشخیص می‌دهد، پس پراکسی باید همانی را منتقل کند که مرورگر فرستاد. Nginx: `proxy_set_header Host $host;`. Apache: `ProxyPreserveHost On`.
- **HTTPS.** پراکسی‌ای که TLS را پایان می‌دهد باید `X-Forwarded-Proto: https` را بفرستد، وگرنه OneUptime پیوندهای `http://` می‌نویسد و کوکی‌های ورود را روی HTTPS نگه نمی‌دارد. Nginx: `proxy_set_header X-Forwarded-Proto $scheme;`.
- **WebSocketها.** به‌روزرسانی‌های زنده یک WebSocket روی `/realtime/` باز می‌کنند. بدون آن، صفحه‌ها به long-polling برمی‌گردند، که کندتر است و نیاز دارد درخواست‌های هر صفحه به همان سرور App برسند. Nginx: `proxy_http_version 1.1;`، `proxy_set_header Upgrade $http_upgrade;` و `proxy_set_header Connection "upgrade";`. Cloudflare: **WebSockets**، زیر **Network**.
- **درخواست‌های ۵۰ مگابایتی.** OneUptime درخواست‌هایی تا ۵۰ مگابایت را می‌پذیرد: پیوست‌ها، نماگرفت‌های پراب‌ها، دسته‌های تله‌متری. Nginx بیش از ۱ مگابایت را رد می‌کند، مگر آنکه طور دیگری تنظیم شود: `client_max_body_size 50M;`. ingress-nginx: حاشیه‌نویسی `nginx.ingress.kubernetes.io/proxy-body-size: 50m`.
- **OTLP روی gRPC.** چیزی برای تغییر نیست، مگر آنکه exporterها OTLP را روی gRPC به این نشانی بفرستند. آنگاه پراکسی باید HTTP/2 صحبت کند و همان‌طور تنظیم شده باشد که [از راه پراکسی خودتان](/docs/installation/docker-compose#از-راه-پراکسی-خودتان) می‌گوید.

OneUptime پراکسی را از پاسخ‌هایش تشخیص می‌دهد: سرآیندهای `Server` و `Via` آن، و صفحه‌های خطایش. Nginx، ingress-nginx، Apache، Caddy، Traefik، HAProxy، Cloudflare، و متعادل‌کننده‌های بار AWS و Google Cloud هر کدام خط خودشان را می‌گیرند؛ هر پراکسی دیگری خط‌های پراکسی‌های رایج را می‌گیرد. این بررسی حدود ۵۵ مگابایت از راه پراکسی می‌فرستد، که OneUptime هیچ‌چیز از آن را نگه نمی‌دارد. اگر `HOST` نشانی خود سرور باشد، مانند `localhost`، بررسی نمی‌شود.

:::tabs
@tab Docker Compose
```bash
npm run doctor
```

خطی را که یک یافته نام می‌برد در پراکسی خود تغییر دهید، پراکسی را دوباره بارگذاری کنید، سپس `npm run doctor` را دوباره اجرا کنید. [پراکسی را پیکربندی کنید](/docs/installation/docker-compose#پراکسی-را-پیکربندی-کنید) پیکربندی‌هایی برای Caddy و Nginx دارد که اجازه می‌دهند همه چیز عبور کند. بدون پراکسی خودتان، ingress خود OneUptime پاسخ می‌دهد، و اجازه می‌دهد همه چیز عبور کند.
@tab Kubernetes
```bash
bash diagnose.sh
```

`diagnose.sh` این بررسی را از یک پاد برنامه انجام می‌دهد، از راه هر چیزی که جلوی release قرار دارد: [نصب خود را بررسی کنید](/docs/installation/kubernetes#نصب-خود-را-بررسی-کنید) می‌گوید چگونه آن را به دست آورید. دروازهٔ چارت اجازه می‌دهد همه چیز عبور کند، و یک کنترلر ingress از کلاس `nginx` (`ingress.enabled`) نیز، با حاشیه‌نویسی‌هایی که چارت روی Ingress خود می‌گذارد، همین کار را می‌کند. برای کلاسی دیگر، آنچه کنترلرش نیاز دارد را به `ingress.annotations` در مقادیر Helm خود اضافه کنید، سپس `helm upgrade` و دوباره `diagnose.sh` را اجرا کنید. متعادل‌کننده بار یا CDN جلوی خوشه در کنسول خودش تنظیم می‌شود.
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

### گواهی‌های دامنه‌های سفارشی

OneUptime نمی‌تواند گواهی‌های دامنه‌های سفارشی برخی پروژه‌ها را تمدید کند و علت در همین سرور است: پورت ۸۰ به روی اینترنت بسته است، این سرور نمی‌تواند به Let's Encrypt برسد، یا حساب Let's Encrypt آن به سقفی رسیده است. این یافته وقتی باز می‌شود که تمدیدها یک روز ناموفق بوده‌اند و از یک گواهی کمتر از سه هفته مانده است، پس پیش از آنکه مرورگرها دامنه را رد کنند وقت هست. دامنه‌ای که به علتی از خودش، مانند رکورد DNS آن، ناموفق است شمرده نمی‌شود: به‌جای آن، به مالکان پروژه‌اش ایمیل فرستاده می‌شود.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep -A 5 CoreSSL
```

پورت ۸۰ را در فایروال سرور و نزد ارائه‌دهندهٔ ابری خود به روی اینترنت باز کنید و آن را به OneUptime برسانید: پروکسی جلوی آن باید `/.well-known/acme-challenge/` را عبور دهد. بگذارید سرور از راه HTTPS به `acme-v02.api.letsencrypt.org` برسد.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -A 5 CoreSSL
```

بگذارید Let's Encrypt به پورت ۸۰ متعادل‌کننده بار خوشه برسد، و پروکسی جلوی OneUptime `/.well-known/acme-challenge/` را عبور دهد. بگذارید پادهای OneUptime از راه HTTPS به `acme-v02.api.letsencrypt.org` برسند.
:::

نیازی به راه‌اندازی دوباره نیست: OneUptime خودش دوباره تلاش می‌کند، حداکثر شش ساعت پس از آخرین تلاش. **شبکه و دامنه‌ها** دامنه‌های سفارشی‌ای را که هنوز تمدید نمی‌شوند بر اساس علت می‌شمارد.

### اعتبارسنجی گواهی TLS

`NODE_TLS_REJECT_UNAUTHORIZED=0` بررسی گواهی را برای هر اتصال HTTPS که OneUptime برقرار می‌کند خاموش می‌کند، پس هر کسی در شبکه می‌تواند آنچه را می‌فرستد بخواند و تغییر دهد. به‌جای آن، با یک تنظیم، به مرجع صدور گواهی‌ای که شبکهٔ شما به کار می‌برد اعتماد کنید: [اعتماد به مرجع صدور گواهی خودتان](/docs/self-hosted/private-network-access#اعتماد-به-مرجع-صدور-گواهی-خودتان) هر گام را دارد.

:::tabs
@tab Docker Compose
`NODE_TLS_REJECT_UNAUTHORIZED` را از فایل `docker-compose.override.yml` که آن را تنظیم می‌کند حذف کنید: `config.env` نه آن را و نه `NODE_EXTRA_CA_CERTS` را به هیچ کانتینری نمی‌دهد. گواهی مرجع صدور گواهی خود را در یک فایل PEM روی سرور بگذارید، و آن را با `TRUSTED_CA_CERTIFICATES_FILE` در `config.env` نام ببرید. سپس `npm start` را اجرا کنید.
@tab Kubernetes
`ssl.skipVerification` را روی `false` تنظیم کنید، و `NODE_TLS_REJECT_UNAUTHORIZED` را از هر `extraEnv` حذف کنید. گواهی مرجع صدور گواهی خود را در `ssl.trustedCaBundle` بدهید، که آن را در هر پادی که کد OneUptime را اجرا می‌کند سوار می‌کند. سپس `helm upgrade` را اجرا کنید.
:::

### مرجع صدور گواهی خودتان

OneUptime علاوه بر مرجع‌های عمومی، به مرجع‌های صدور گواهی خودتان که به آن داده شده‌اند هم اعتماد می‌کند: برای یک رلهٔ SMTP، یک ارائه‌دهندهٔ SSO، یک وب‌هوک، یک سایت پایش‌شده یا پراکسی‌ای که TLS را بازرسی می‌کند. یافته می‌گوید که فایل آن‌ها خوانده نشد یا هیچ گواهی‌ای در خود ندارد، پس OneUptime سرورهایی را که آن‌ها امضا کرده‌اند رد می‌کند، یا اینکه یکی از آن‌ها به‌زودی منقضی می‌شود یا منقضی شده است.

:::tabs
@tab Docker Compose
```bash
grep TRUSTED_CA_CERTIFICATES_FILE config.env
openssl crl2pkcs7 -nocrl -certfile <that file> | openssl pkcs7 -print_certs -text -noout | grep -E 'Subject:|Not After'
```

فرمان دوم گواهی‌های فایلی را که `TRUSTED_CA_CERTIFICATES_FILE` نام می‌برد فهرست می‌کند: تاریخ انقضای هر کدام، سپس subject آن. گواهی‌های مرجع‌های صدور گواهی خود را، از جمله گواهی‌های تمدیدشده، به‌صورت PEM در آن فایل بگذارید، و اجازه دهید همه آن را بخوانند (`chmod 644`). سپس OneUptime را دوباره راه‌اندازی کنید: `npm stop`، سپس `npm start`. `npm run doctor` هم فایل را بررسی می‌کند.
@tab Kubernetes
```bash
helm get values my-oneuptime --all | grep -A 4 trustedCaBundle
kubectl get configmap <its existingConfigMap> -o jsonpath='{.data.ca\.crt}' > ca.pem
openssl crl2pkcs7 -nocrl -certfile ca.pem | openssl pkcs7 -print_certs -text -noout | grep -E 'Subject:|Not After'
```

فرمان آخر گواهی‌های بستهٔ CA را فهرست می‌کند: تاریخ انقضای هر کدام، سپس subject آن؛ با `ssl.trustedCaBundle.pem`، خودتان آن‌ها را در `ca.pem` بگذارید؛ با کلیدی جز `ca.crt`، آن را به‌جای `ca\.crt` نام ببرید. گواهی‌های مرجع‌های صدور گواهی خود را، از جمله گواهی‌های تمدیدشده، به‌صورت PEM در بستهٔ CA بگذارید. سپس `helm upgrade` را اجرا کنید، و وقتی بستهٔ CA یک ConfigMap یا Secret از خود شماست، پادهای OneUptime را دوباره راه‌اندازی کنید: آن‌ها هنگام راه‌اندازی آن را می‌خوانند.
:::

[اعتماد به مرجع صدور گواهی خودتان](/docs/self-hosted/private-network-access#اعتماد-به-مرجع-صدور-گواهی-خودتان) هر گام را دارد.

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
npm run logs -- app | grep -A 5 "Startup Migration Failed"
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

یک مدیر ارشد می‌تواند همهٔ تنظیمات این سرور را تغییر دهد و همهٔ پروژه‌ها و کاربران را مدیریت کند، پس یک رمز عبور دزدیده‌شده برای تصاحب سرور کافی است. یافته هر مدیر ارشدی را که فقط با رمز عبور وارد می‌شود نام می‌برد. هر کدام از آن‌ها احراز هویت دومرحله‌ای را در پروفایل خودش در داشبورد روشن می‌کند، همان‌طور که [احراز هویت دومرحله‌ای را روشن کنید](/docs/introduction/your-account#احراز-هویت-دومرحلهای-را-روشن-کنید) نشان می‌دهد. یا **الزامی‌کردن احراز هویت دومرحله‌ای برای همه مدیران ارشد** را در **Admin Dashboard > تنظیمات > احراز هویت** روشن کنید: آن‌گاه هر کدام از آن‌ها در ورود بعدی‌اش یک اپلیکیشن احراز هویت یا یک کلید امنیتی راه‌اندازی می‌کند. تا وقتی همه این کار را نکرده‌اند، یافته نام کسی را نمی‌برد: می‌گوید چند نفر هنوز مانده‌اند، و لازم نیست کاری بکنید. مدیران ارشدی که حسابشان را ورود یکپارچه ساخته است کنار گذاشته می‌شوند: ارائه‌دهنده هویتشان عامل دوم را می‌خواهد.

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
npm run logs -- app | grep -i license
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
npm run logs -- app | grep -i -E 'whatsapp|telegram'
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
sh Scripts/Install/WithConfig.sh docker compose exec -T app oneuptime in-container fetch '<channel URL>'
```
@tab Kubernetes
```bash
kubectl exec deploy/my-oneuptime-app -- oneuptime in-container fetch '<channel URL>'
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

وقتی ایمیل این سرور از کار بیفتد، OneUptime نمی‌تواند با ایمیل به مدیران ارشد خبر بدهد. به جای آن با پوش، روی هر دستگاهی که در آن وارد اپلیکیشن OneUptime شده‌اند، یا با پیامک، به شماره‌ای که در کارت **اعلان‌های قطعی** زیر **سلامت OneUptime** در داشبورد مدیریت داده شده، به آن‌ها خبر می‌دهد. یافته می‌گوید هیچ‌کدام به کسی نمی‌رسد: هیچ مدیر ارشدی دستگاهی ندارد که پوش به آن برسد، و به هیچ شماره‌ای پیامک فرستاده نمی‌شود. به‌عنوان مدیر ارشد وارد اپلیکیشن OneUptime شوید، یا در همان کارت شماره‌ای برای پیامک بدهید؛ پیامک از راه تنظیمات پیامک خود سرور فرستاده می‌شود. سپس همان‌جا **ارسال آزمایشی** را انتخاب کنید: می‌گوید هر راه چه کرد. [باخبر شدن وقتی ایمیل یا پراب‌ها از کار می‌افتند](/docs/emails/email-providers#باخبر-شدن-وقتی-ایمیل-یا-پرابها-از-کار-میافتند) را ببینید.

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

### فراخوان‌های آنکالی که تحویل داده نمی‌شوند

فراخوان‌های آنکال در ساعت گذشته، در همهٔ پروژه‌ها، تحویل داده نشدند: یافته می‌گوید چند تا، و ارائه‌دهندگان با چه کدهایی پاسخ دادند. **تحویل**، زیر **سلامت OneUptime** در داشبورد مدیریت، هر کد را با معنایش، تعداد پروژه‌هایی که درگیرشان کرده، و اینکه آن فراخوان‌ها از راه تنظیمات سرور رفتند یا از راه تنظیمات خود یک پروژه، فهرست می‌کند. تنظیمات یا حساب ارائه‌دهنده‌ای را که کد نام می‌برد اصلاح کنید: تنظیمات سرور را در صفحهٔ خودشان زیر **تنظیمات** در داشبورد مدیریت، و حساب Twilio، سرور SMTP یا اتصال فضای کاری خود یک پروژه را در همان پروژه. هر پیام، و آنچه ارائه‌دهنده پاسخ داد، در [گزارش‌های اعلان](/docs/notifications/notification-logs) پروژهٔ آن هست.

یافته یک ساعت پس از توقف این خطاها از بین می‌رود:

:::tabs
@tab Docker Compose
`npm run doctor` تا آن زمان آن را فهرست می‌کند:

```bash
npm run doctor
```
@tab Kubernetes
`helm test` تا آن زمان آن را فهرست می‌کند:

```bash
helm test my-oneuptime --logs
```
:::

### سیاست‌های آنکالی که شروع نمی‌شوند

اجراهایی از سیاست‌های آنکال در ساعت گذشته نتوانستند شروع شوند، پس کسی را فرا نخواندند: یافته می‌گوید چند تا. یک اجرا شروع نمی‌شود وقتی، برای نمونه، پایگاه داده در مهلت پاسخ نمی‌دهد یا سیاستش لحظه‌ای پیش‌تر حذف شده است. لاگ، در خطی با `could not be started`، سیاست هر اجرا، حادثه، هشدار یا اپیزودی که اجرا برای آن بود، و دلیلش را نام می‌برد. زبانهٔ آنکال آن رکورد اجراهایی را که شروع شدند نشان می‌دهد: هر کس دیگری را که لازم است دستی فرا بخوانید. یافته یک ساعت پس از آخرین اجرایی که شروع نشد از بین می‌رود.

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep "could not be started"
```

وقتی کانتینرهای `worker` اجرا می‌شوند، `npm run logs -- worker` را هم بخوانید.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=2000 | grep "could not be started"
```

با `worker.enabled`، `kubectl logs deploy/my-oneuptime-worker` را هم بخوانید.
:::

### برگشت‌های ایمیل و شکایت‌های هرزنامه

سرویس ایمیل خود سرور گزارش داد که سهم بیش از اندازه‌ای از ایمیل‌هایی که سرور در ۲۴ ساعت گذشته فرستاد برای همیشه برگشت خوردند، یا هرزنامه علامت خوردند: [خواندن ایمیل‌های برگشتی و شکایت‌های هرزنامه](/docs/emails/email-providers#خواندن-ایمیلهای-برگشتی-و-شکایتهای-هرزنامه) را ببینید. سرویس‌های ایمیل حسابی را که نرخ برگشتش به ۵٪ برسد یا نرخ شکایتش از ۰٫۱٪ بگذرد بازبینی می‌کنند، و Amazon SES ممکن است حسابی را در ۱۰٪ یا ۰٫۵٪ متوقف کند: آنگاه هر ایمیلی که سرور می‌فرستد ناموفق می‌شود. هر دو نرخ در کارت **برگشت‌ها و شکایت‌های هرزنامه**، در **تنظیمات ← اعلان‌ها ← ایمیل‌ها** در داشبورد مدیریت هستند.

- برگشت‌ها: **نشانی‌هایی که سرور ایمیل نپذیرفت**، در همان صفحه، هر نشانی‌ای را که برگشت خورد فهرست می‌کند، و **گزارش ایمیل** هر پروژه ایمیل‌هایی را که برگشت خوردند علامت می‌زند. آن نشانی‌ها را از مشترکان صفحهٔ وضعیت و روش‌های اعلان حذف کنید.
- شکایت‌های هرزنامه: ایمیل‌های صفحهٔ وضعیت را فقط برای مشترکانی بفرستید که آن‌ها را خواسته‌اند، و لغو اشتراک را همیشه با یک کلیک در دسترس نگه دارید.

این نرخ‌ها فقط رویدادهایی را می‌شمارند که سرور پذیرفت. درخواست POST که سرور رد کرد، و رویدادی که نتوانست ذخیره کند، در لاگ برنامه آمده‌اند:

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep -i "email event"
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=2000 | grep -i "email event"
```
:::

## از دید میزبان و خوشه

OneUptime خودش را از درون بررسی می‌کند، پس نمی‌تواند کانتینری از خودش را که پیوسته دوباره راه‌اندازی می‌شود، پر شدن دیسک سرور، یا پادی را که هرگز راه نمی‌افتد ببیند. doctor زمان‌بندی‌شده این‌ها را از بیرون بررسی می‌کند، و آنچه را می‌یابد به سلامت OneUptime گزارش می‌دهد: زیر **از دید میزبان** در Docker Compose، و **از دید خوشه** در Kubernetes، هر کدام با زمان آخرین گزارشش. یافته‌ای که باید رفع شود یک بار به مدیران ارشد اطلاع داده می‌شود، همان‌طور که یافته‌های خود OneUptime اطلاع داده می‌شوند. هر گزارش متن و راه‌حل هر یافته را در بر دارد، و هرگز یک خط لاگ یا یک تنظیم را.

- در Docker Compose، `npm start` اجرای `npm run doctor -- --report` را هر ۱۵ دقیقه زمان‌بندی می‌کند، با یک تایمر systemd، یا با یک خط cron در جایی که نمی‌تواند از systemd استفاده کند. `DOCTOR_SCHEDULE` در `config.env` می‌گوید هر چند وقت یک بار: `5m`، `10m`، `15m`، `30m` یا `1h`، یا `off`.
- در Kubernetes، CronJob مربوط به doctor در چارت Helm هر ۱۵ دقیقه `diagnose.sh` را در فضای نام OneUptime اجرا می‌کند. نقش آن پادها، رویدادها، Jobها، Deploymentها، PersistentVolumeClaimها و مقیاس‌دهنده‌های خودکار OneUptime را در آنجا می‌خواند، و نه به رازها دسترسی دارد، نه به لاگ‌ها و نه به shell. `doctor.schedule.everyMinutes` در مقادیر Helm خود می‌گوید هر چند وقت یک بار، و `doctor.schedule.enabled: false` آن را خاموش می‌کند.

### از دید میزبان یا خوشه

هر یافته می‌گوید doctor چه یافت، و راه‌حلش را. بررسی‌ای که نتوانسته اجرا شود زیر آن‌ها می‌آید، همراه با دلیل و کاری که باید کرد. وقتی doctor نتوانسته باشد چیزی را بررسی کند، یافته همین است، همراه با دلیل و آنچه لازم دارد. doctor را اجرا کنید تا هر کدام را کامل ببینید:

:::tabs
@tab Docker Compose
```bash
npm run doctor
```

آنچه را می‌گوید رفع کنید. گزارش بعدی آنچه را رفع شده کنار می‌گذارد، و یافته از بین می‌رود.
@tab Kubernetes
```bash
curl -fsSL http://oneuptime.example.com/install/diagnose -o diagnose.sh
bash diagnose.sh
```

آنچه را می‌گوید رفع کنید. گزارش بعدی CronJob آنچه را رفع شده کنار می‌گذارد، و یافته از بین می‌رود.
:::

### گزارشی از doctor زمان‌بندی‌شده نرسیده است

وقتی به اندازهٔ دو برابر بازهٔ زمان‌بندی هیچ گزارشی نرسد، سلامت OneUptime همین را می‌گوید: آنچه فقط میزبان یا خوشه می‌بیند تا رسیدن گزارشی بررسی نمی‌شود.

:::tabs
@tab Docker Compose
ببینید زمان‌بندی اجرا می‌شود یا نه، و چرا یک اجرا گزارش نداد:

```bash
systemctl status oneuptime-doctor.timer
journalctl -u oneuptime-doctor.service -n 50
npm run doctor -- --report
```

بدون systemd، `crontab -l` خط آن را نشان می‌دهد، یا به‌عنوان root، `/etc/cron.d/oneuptime-doctor`. `npm start` زمان‌بندی را دوباره برقرار می‌کند. برای متوقف کردنش، `DOCTOR_SCHEDULE=off` را در `config.env` تنظیم کنید و `npm start` را اجرا کنید.
@tab Kubernetes
آخرین اجراهای CronJob را ببینید، و لاگ یکی از آن‌ها را بخوانید:

```bash
kubectl get cronjob,jobs -l app.kubernetes.io/component=doctor
kubectl logs job/<job>
```

یک Job شکست‌خورده دلیلش را در لاگ خود می‌گوید. هنگام نصب یا ارتقای OneUptime، اجرایی که آن را هنوز آماده نمی‌یابد بدون خطا تمام می‌شود، و اجرای بعدی دوباره بررسی می‌کند. Kubernetes یک Job شکست‌خورده را یک روز پس از پایان آن حذف می‌کند.

برای متوقف کردنش، `doctor.schedule.enabled` را در مقادیر Helm خود روی `false` تنظیم کنید و `helm upgrade` را اجرا کنید. سلامت OneUptime ۷ روز پس از آخرین گزارش، دیگر منتظر گزارش‌هایش نمی‌ماند.
:::

## بررسی‌هایی که نتوانستند اجرا شوند

OneUptime وقتی نتواند آنچه را بررسی می‌کند بخواند، به جای آنکه آن را سالم بنامد، همین را می‌گوید: ساعت‌های مخزن‌های داده‌اش، اینکه آیا تله‌متری را رد می‌کند، یا اینکه آیا `ENCRYPTION_SECRET` همان کلیدی است که پایگاه داده با آن رمزنگاری شده است. دلیلش در لاگ سرویس app است، در خطی که `AdminHealth` را نام می‌برد. بیشتر وقت‌ها یک مخزن داده پاسخ نداده است: اول آن یافته را رفع کنید. سپس **بررسی دوباره** را انتخاب کنید.

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep AdminHealth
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
| نسخه، ارتقایی در حال انجام، و پایگاه داده‌ای که نسخه‌ای جدیدتر آن را مهاجرت داده است | [ارتقا](/docs/installation/upgrading)، و در شروع سریع مستقل [به‌روزرسانی شروع سریع](/docs/installation/docker-compose#بهروزرسانی-شروع-سریع) |
| نسخه‌های مخزن داده: قدیمی‌تر از آنچه OneUptime روی آن اجرا می‌شود، در پایان عمرشان، یا جدیدتر از آنچه OneUptime روی آن آزموده شده است | [نسخه‌های پایگاه داده](/docs/installation/upgrading#نسخههای-پایگاه-داده) |
