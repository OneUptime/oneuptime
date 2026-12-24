# انتقال OneUptime

یک OneUptime خودمیزبان را، با کاربران، مانیتورها، حوادث، اطلاعات ورود ذخیره‌شده و پراب‌هایش، به یک سرور Docker Compose جدید، از Docker Compose به Kubernetes، به یک خوشهٔ Kubernetes جدید، یا از PostgreSQL همراه OneUptime به PostgreSQL ارائه‌دهندهٔ ابری خود منتقل کنید. فرمان‌های این صفحه فرمان‌های OneUptime 18.4، اسکریپت‌ها و چارت Helm آن هستند.

:::cards
- [پیش از انتقال](#پیش-از-انتقال): ترتیبی که هر انتقال نگه می‌دارد، و چرا.
- [از Docker Compose به Docker Compose](#از-docker-compose-به-docker-compose): همان نصب، روی یک سرور جدید.
- [از Docker Compose به Kubernetes](#از-docker-compose-به-kubernetes): از `config.env` تا چارت Helm.
- [از Kubernetes به Kubernetes](#از-kubernetes-به-kubernetes): یک release روی یک خوشهٔ جدید.
- [انتقال به یک PostgreSQL مدیریت‌شده](#انتقال-به-یک-postgresql-مدیریتشده): Amazon RDS، Cloud SQL یا Azure Database for PostgreSQL به جای PostgreSQL همراه OneUptime.
- [تنظیمات و مقادیر چارت](#تنظیمات-و-مقادیر-چارت): هر تنظیم `config.env` به کدام مقدار چارت تبدیل می‌شود.
:::

## پیش از انتقال

هر انتقال همین گام‌ها را، به همین ترتیب، طی می‌کند:

1. **اول کلیدها.** پیش از آنکه نصب جدید برای نخستین بار راه‌اندازی شود، `ENCRYPTION_SECRET` نصب قدیمی و کلیدهای دیگرش را به آن بدهید. OneUptime اطلاعات ورودی را که ذخیره می‌کند با `ENCRYPTION_SECRET` رمزنگاری می‌کند، و روی پایگاه داده‌ای که با کلید دیگری رمزنگاری شده راه‌اندازی نمی‌شود. PostgreSQL رمز عبورش را فقط هنگام ساختن پایگاه داده‌اش می‌گیرد، و یک پراب مانیتورهایش را فقط با کلید خودش نگه می‌دارد.
2. **نسخهٔ یکسان روی هر دو.** اول نصب قدیمی را به‌روز کنید، سپس همان نسخه را روی نصب جدید نصب کنید. پشتیبان روی نسخهٔ جدیدتر هم بازیابی می‌شود، ولی انتقال و ارتقا با هم، برای یک مشکل دو علت به جا می‌گذارند.
3. **وقتی OneUptime متوقف است پشتیبان بگیرید.** OneUptime را متوقف کنید، پایگاه‌های داده‌اش را در حال اجرا نگه دارید، و از آن‌ها پشتیبان بگیرید: پس از پشتیبان‌گیری چیزی نوشته نمی‌شود.
4. **در یک پایگاه دادهٔ خالی بازیابی کنید.** OneUptime هرگز روی پایگاه دادهٔ نصب جدید راه‌اندازی نشده است.
5. **ClickHouse را منتقل کنید، یا بدون تله‌متری‌تان شروع کنید.** ClickHouse لاگ‌ها، ترِیس‌ها و متریک‌های شما را نگه می‌دارد. `BACKUP` و `RESTORE` خود ClickHouse آن‌ها را منتقل می‌کنند. اگر هر دو را کنار بگذارید، نصب جدید بدون هیچ‌کدام از آن‌ها شروع به کار می‌کند.
6. **راه‌اندازی کنید، و بررسی کنید.** OneUptime فقط وقتی راه‌اندازی می‌شود که `ENCRYPTION_SECRET` همان کلیدی باشد که داده‌هایش با آن رمزنگاری شده‌اند. وارد شوید، مانیتورهایتان را پیدا کنید، و **سلامت OneUptime** را در داشبورد مدیریت باز کنید: چیزی برای رفع فهرست نمی‌کند.
7. **DNS را تغییر دهید، و پراب‌هایتان را به نصب جدید وصل کنید.** نصب قدیمی را متوقف نگه دارید: دو نصب با داده‌های یکسان، هر دو تیم شما را فرا می‌خوانند.

جایی که یک Valkey اجرا می‌شود، مانند Kubernetes، کش‌ها، شمارنده‌ها، قفل‌ها و تأییدهای گردش‌های کاری را نگه می‌دارد که هنوز کسی به آن‌ها پاسخ نداده است، و چیزی از آن منتقل نمی‌شود: ابتدا بخواهید به آن تأییدها پاسخ داده شود. بدون آن، مانند Docker Compose، تأییدها در PostgreSQL هستند و همراه آن منتقل می‌شوند. نصب قدیمی، ولوم‌ها و پشتیبان‌هایش را نگه دارید تا نصب جدید چند روز همان‌طور که انتظار دارید کار کرده باشد.

در Enterprise Edition، پشتیبان‌هایی که داشبورد مدیریت می‌سازد روی نصب جدید، چه روی Docker Compose و چه روی Kubernetes، بازیابی می‌شوند، پس یک نصب را از Docker Compose به چارت Helm هم منتقل می‌کنند: [انتقال به سرور جدید](/docs/installation/backups#انتقال-به-سرور-جدید) را ببینید. نخستین گام آن همان نخستین گام این صفحه است: کلیدها.

## از Docker Compose به Docker Compose

هر فرمان را در پوشهٔ `oneuptime` سروری که نام می‌برد اجرا کنید.

:::steps
### فایل config.env را به سرور جدید کپی کنید

روی سرور جدید، شاخهٔ release را همان‌طور که [نصب OneUptime](/docs/installation/docker-compose#نصب-oneuptime) می‌گوید کلون کنید، و `config.env` سرور قدیمی را در پوشهٔ جدید کپی کنید. نشانی و پوشهٔ سرور قدیمی خود را به جای `you@old-server:oneuptime` بگذارید:

```bash
git clone --depth 1 --single-branch --branch release https://github.com/OneUptime/oneuptime.git
scp you@old-server:oneuptime/config.env oneuptime/config.env
chmod 600 oneuptime/config.env
```

هنوز `npm start` را اجرا نکنید: نخستین راه‌اندازی، پایگاه‌های داده را با رمزهای عبور `config.env` می‌سازد. `HOST` را همان‌طور که هست نگه دارید: لینک‌های داخل ایمیل‌ها، صفحات وضعیت، پراب‌ها و عامل‌ها همه از آن استفاده می‌کنند. کلیدی که OneUptime از یک فایل می‌خواند ([خواندن رازها از فایل‌ها](/docs/self-hosted/hardening#خواندن-رازها-از-فایلها) را ببینید) در `config.env` نیست: آن فایل و `docker-compose.override.yml` خود را هم در همان مسیرها کپی کنید.

### سرور قدیمی را به‌روز کنید

سرور قدیمی را، همان‌طور که [به‌روزرسانی OneUptime](/docs/installation/docker-compose#بهروزرسانی-oneuptime) می‌گوید، به آخرین نسخه به‌روز کنید تا هر دو یک نسخه را اجرا کنند:

```bash
git checkout release
npm run update
```

سپس بررسی کنید که نسخه‌ای که سرور قدیمی اجرا می‌کند همان نسخه‌ای باشد که پوشهٔ جدید دارد:

```bash
curl -s https://oneuptime.example.com/version
grep '"version"' package.json
```

خط اول را هر جایی، با نشانی خودتان، اجرا کنید، و خط دوم را در پوشهٔ `oneuptime` سرور جدید.

### سرور قدیمی را متوقف کنید و از آن پشتیبان بگیرید

روی سرور قدیمی، OneUptime را متوقف کنید، PostgreSQL و ClickHouse را به‌تنهایی راه‌اندازی کنید، و از آن‌ها پشتیبان بگیرید:

```bash
npm stop
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres clickhouse
npm run backup -- --clickhouse-native-backup="File('move')"
sh Scripts/Install/WithConfig.sh docker compose cp clickhouse:/var/lib/clickhouse/backups/move ./move-clickhouse
```

`npm run backup` پشتیبان PostgreSQL را در `Backups/db-<date>T<time>Z-v<version>.backup` می‌نویسد، و از ClickHouse می‌خواهد پشتیبان خودش، `move`، را در ولومش بنویسد. خط آخر آن را در پوشهٔ `move-clickhouse` کپی می‌کند. پشتیبان ClickHouse به اندازهٔ داده‌هایش دو بار جا لازم دارد: یک بار در ولومش، و یک بار در `move-clickhouse`. برای جا گذاشتن تله‌متری‌تان، `npm run backup` را به‌تنهایی اجرا کنید، و [ClickHouse را روی سرور جدید بازیابی کنید](#clickhouse-را-روی-سرور-جدید-بازیابی-کنید) را کنار بگذارید.

سپس پایگاه‌های دادهٔ سرور قدیمی را هم متوقف کنید:

```bash
npm stop
```

### پشتیبان‌ها را به سرور جدید کپی کنید

از سرور قدیمی:

```bash
scp -r Backups/db-<date>T<time>Z-v<version>.backup move-clickhouse you@new-server:oneuptime/
```

### پایگاه‌های دادهٔ سرور جدید را راه‌اندازی کنید

روی سرور جدید، فقط PostgreSQL و ClickHouse را راه‌اندازی کنید. PostgreSQL پایگاه داده‌اش را با رمز عبور `config.env` می‌سازد، و پایگاه داده خالی است:

```bash
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres clickhouse
```

### ClickHouse را روی سرور جدید بازیابی کنید

پشتیبان ClickHouse را در ولومش کپی کنید، مالکیتش را به ClickHouse بدهید، و آن را بازیابی کنید:

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse mkdir -p /var/lib/clickhouse/backups
sh Scripts/Install/WithConfig.sh docker compose cp move-clickhouse clickhouse:/var/lib/clickhouse/backups/move
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse chown -R clickhouse:clickhouse /var/lib/clickhouse/backups/move
echo "RESTORE DATABASE oneuptime FROM File('move')" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T clickhouse clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

خط آخر شناسهٔ بازیابی و `RESTORED` را چاپ می‌کند. `oneuptime` همان `CLICKHOUSE_DATABASE` در `config.env` است: اگر آن را تغییر داده‌اید، مقدار خودتان را به‌جایش بگذارید. ClickHouse پیش از PostgreSQL می‌آید، چون OneUptime پس از بازیابی PostgreSQL، با `npm start` پایین، راه‌اندازی می‌شود.

### PostgreSQL را روی سرور جدید بازیابی کنید

```bash
npm run restore -- --no-safety-backup ./db-<date>T<time>Z-v<version>.backup
npm start
```

`npm run restore` بررسی می‌کند که `ENCRYPTION_SECRET` همان کلیدی باشد که پشتیبان با آن رمزنگاری شده، و اگر نباشد متوقف می‌شود. پشتیبان را در یک پایگاه دادهٔ جدید بازیابی می‌کند، آن را به این نسخه می‌رساند، و به جای پایگاه دادهٔ خالی می‌گذارد. `--no-safety-backup` پشتیبان‌گیری از پایگاه دادهٔ خالی را کنار می‌گذارد. OneUptime در حال اجرا نبود، پس بازیابی راه‌اندازی آن را به `npm start` می‌سپارد، که با **OneUptime is up!** تمام می‌شود. برای آنچه بازیابی در هر مرحله انجام می‌دهد، [پشتیبان‌گیری و بازیابی](/docs/installation/docker-compose#پشتیبانگیری-و-بازیابی) را ببینید.

### سرور جدید را بررسی کنید

OneUptime راه‌اندازی شد، پس `ENCRYPTION_SECRET` همان کلیدی است که داده‌هایتان با آن رمزنگاری شده‌اند: OneUptime روی پایگاه داده‌ای که با کلید دیگری رمزنگاری شده راه‌اندازی نمی‌شود. با یکی از حساب‌های سرور قدیمی وارد شوید، و پروژه‌ها، مانیتورها و حوادث خود را پیدا کنید. در داشبورد مدیریت، **سلامت OneUptime** چیزی برای رفع فهرست نمی‌کند. سپس کپی‌های پشتیبان ClickHouse را روی هر دو سرور حذف کنید:

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse rm -rf /var/lib/clickhouse/backups/move
rm -rf move-clickhouse
```

روی سرور قدیمی، `move` در ولوم `clickhouse` است، که تا ولوم را حذف نکنید همان‌طور می‌ماند.

### DNS را به سرور جدید اشاره دهید

رکورد DNS مربوط به `HOST` را به سرور جدید اشاره دهید. پراب و Runner سرور جدید با کلیدهای قدیمی اجرا می‌شوند، پس همان پراب و Runner سرور قدیمی‌اند، با همهٔ مانیتورهایشان. پراب‌ها، عامل‌ها و کالکتورهایی که جای دیگری اجرا می‌کنید به `HOST` وصل می‌شوند، و از رکورد DNS پیروی می‌کنند. سرور قدیمی را، با ولوم‌هایش، متوقف نگه دارید تا سرور جدید چند روز همان‌طور که انتظار دارید کار کرده باشد.
:::

## از Docker Compose به Kubernetes

`npm run export-helm-values` فایل `config.env` را به مقادیر چارت Helm تبدیل می‌کند، و داده‌ها به‌صورت پشتیبان منتقل می‌شوند. اول این‌ها را روی رایانه‌ای که `helm` و `kubectl` را روی آن اجرا می‌کنید تنظیم کنید:

```bash
RELEASE=my-oneuptime     # the release to install
NAMESPACE=oneuptime      # and its namespace
```

:::steps
### فایل config.env را به مقادیر Helm تبدیل کنید

روی سرور Docker Compose، در پوشهٔ `oneuptime`:

```bash
npm run export-helm-values
```

فایل `oneuptime-values.yaml` را می‌نویسد: مقادیر چارت برای هر تنظیمی که `config.env` نسبت به `config.example.env` تغییر داده، و همیشه برای نشانی، `ENCRYPTION_SECRET`، `ONEUPTIME_SECRET`، کلیدهای پراب و Runner و رمزهای عبور پایگاه داده. تنظیمی که OneUptime می‌خواند و چارت مقدار مخصوص خودش را برای آن ندارد به `extraEnv` می‌رود. مقداری را که هر تنظیم به آن تبدیل شد چاپ می‌کند، و هر تنظیمی را که منتقل نکرد، با دلیلش، نام می‌برد: آن فهرست را بخوانید. این فایل کلیدهای شما را دارد، پس آن را به اندازهٔ `config.env` امن نگه دارید. آن را به رایانه‌ای که `helm` را روی آن اجرا می‌کنید کپی کنید.

تنظیمی که هنوز روی مقدار پیش‌فرضی است که یک `config.example.env` قدیمی‌تر عرضه کرده بود، مانند `VAPID_SUBJECT=mailto:support@oneuptime.com`، انتخاب شما نبوده است. اگر `npm run update` آن مقدار پیش‌فرض را خودش تغییر می‌دهد، خروجی آن تنظیم را به مقدار پیش‌فرض چارت می‌سپارد. اگر `npm run update` تصمیم را به شما واگذار می‌کند، خروجی آن را منتقل می‌کند. در هر دو حالت، خروجی نام تنظیم را می‌برد و دلیلش را می‌گوید. تنظیمی که `ONEUPTIME_KEEP_OLD_DEFAULTS` نامش را می‌برد، به‌عنوان تنظیم شما منتقل می‌شود.

PostgreSQL، ClickHouse یا Valkey خودتان، که `DATABASE_HOST`، `CLICKHOUSE_HOST` یا `VALKEY_HOST` آن را نام می‌برد، به `externalPostgres`، `externalClickhouse` یا `externalValkey` می‌رود، و نمونهٔ خود چارت خاموش می‌شود. داده‌های شما از قبل آنجاست: پشتیبان‌گیری و بازیابی آن را در گام‌های زیر کنار بگذارید.

### چارت را با همان نسخه نصب کنید

نسخه‌ای را که سرور Docker Compose اجرا می‌کند پیدا کنید، سپس چارت همان نسخه را نصب کنید، در حالی که پادهای خود OneUptime فعلاً خاموش‌اند: `deployment.disableDeployments` فقط PostgreSQL، ClickHouse و Valkey را راه‌اندازی می‌کند.

```bash
curl -s https://oneuptime.example.com/version
VERSION=18.4.0           # the version it answered
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install $RELEASE oneuptime/oneuptime -n $NAMESPACE --create-namespace --version $VERSION \
  -f oneuptime-values.yaml --set deployment.disableDeployments=true
```

`-f values.yaml` را با آنچه خوشه لازم دارد و Docker Compose لازم نداشت، مانند ingress آن، اضافه کنید: [چارت را نصب کنید](/docs/installation/kubernetes#چارت-را-نصب-کنید) را ببینید. صبر کنید تا `kubectl get pods -n $NAMESPACE` پادهای PostgreSQL، ClickHouse و Valkey را `Running` نشان دهد.

### Docker Compose را متوقف کنید و از آن پشتیبان بگیرید

روی سرور Docker Compose، OneUptime را متوقف کنید، PostgreSQL و ClickHouse را به‌تنهایی راه‌اندازی کنید، و از آن‌ها پشتیبان بگیرید:

```bash
npm stop
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres clickhouse
npm run backup -- --clickhouse-native-backup="File('move')"
sh Scripts/Install/WithConfig.sh docker compose cp clickhouse:/var/lib/clickhouse/backups/move ./move-clickhouse
npm stop
```

`Backups/db-<date>T<time>Z-v<version>.backup` و پوشهٔ `move-clickhouse` را به رایانه‌ای که `kubectl` را روی آن اجرا می‌کنید کپی کنید. برای جا گذاشتن تله‌متری‌تان، `npm run backup` را به‌تنهایی اجرا کنید، و [ClickHouse را روی Kubernetes بازیابی کنید](#clickhouse-را-روی-kubernetes-بازیابی-کنید) را کنار بگذارید.

### PostgreSQL را روی Kubernetes بازیابی کنید

پشتیبان را در پاد PostgreSQL کپی کنید، و بررسی کنید که پایگاه داده خالی باشد:

```bash
DUMP=db-<date>T<time>Z-v<version>.backup
POD=$RELEASE-postgresql-0
kubectl cp --retries=5 -c postgresql ./$DUMP $NAMESPACE/$POD:/var/lib/postgresql/data/$DUMP
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  psql -U postgres -d oneuptimedb -Atc "SELECT count(*) FROM pg_tables WHERE schemaname = 'public'"
```

`0` را چاپ می‌کند: OneUptime روی آن راه‌اندازی نشده است. پشتیبان را با همان گزینه‌هایی که `npm run restore` به کار می‌برد در آن بازیابی کنید، سپس کپی را حذف کنید:

```bash
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  pg_restore -U postgres -d oneuptimedb --no-owner --no-acl --no-comments \
    --no-publications --no-subscriptions --no-security-labels --exit-on-error \
    /var/lib/postgresql/data/$DUMP
kubectl exec -n $NAMESPACE $POD -c postgresql -- rm /var/lib/postgresql/data/$DUMP
```

`oneuptimedb` پایگاه دادهٔ چارت است، یعنی `postgresql.auth.database`، که اگر `DATABASE_NAME` خودتان را داشتید، در همین مقدار نوشته شده است. این گام‌ها برای PostgreSQL خود چارت هستند. برای CloudNativePG، اول به همین PostgreSQL خود چارت منتقل شوید، سپس [مهاجرت به CloudNativePG](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/MigratePostgresStandaloneToOperator.md) را دنبال کنید.

### ClickHouse را روی Kubernetes بازیابی کنید

پشتیبان ClickHouse را در پادش کپی کنید، مالکیتش را به ClickHouse بدهید، آن را بازیابی کنید، سپس کپی را حذف کنید:

```bash
CLICKHOUSE_POD=$RELEASE-clickhouse-shard0-0
kubectl exec -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- mkdir -p /var/lib/clickhouse/backups
kubectl cp -c clickhouse ./move-clickhouse $NAMESPACE/$CLICKHOUSE_POD:/var/lib/clickhouse/backups/move
kubectl exec -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- chown -R clickhouse:clickhouse /var/lib/clickhouse/backups/move
echo "RESTORE DATABASE oneuptime FROM File('move')" | kubectl exec -i -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- \
  sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl exec -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- rm -rf /var/lib/clickhouse/backups/move
```

بازیابی، شناسهٔ خود و `RESTORED` را چاپ می‌کند. این گام‌ها برای ClickHouse خود چارت هستند، که داده‌هایش را روی ولوم پاد نگه می‌دارد: کنار داده‌ها برای پشتیبان هم جا لازم دارد.

### OneUptime را روی Kubernetes راه‌اندازی کنید

release را بدون `deployment.disableDeployments`، با همان نسخه و همان فایل‌های مقادیر، ارتقا دهید:

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION -f oneuptime-values.yaml
```

اول Job مهاجرت اجرا می‌شود، که روی داده‌های این نسخه کاری برای انجام ندارد، سپس پادهای OneUptime راه‌اندازی می‌شوند. وقتی `kubectl get pods -n $NAMESPACE` همهٔ پادها را `Running` و آماده نشان داد، `helm test $RELEASE -n $NAMESPACE --logs` از OneUptime می‌پرسد چه ایرادی در خودش دارد. با یکی از حساب‌های سرور Docker Compose وارد شوید، مانیتورهایتان را پیدا کنید، و **سلامت OneUptime** را در داشبورد مدیریت باز کنید.

### DNS را به خوشه اشاره دهید

رکورد DNS مربوط به `HOST` را به ingress خوشه اشاره دهید. پراب چارت، `probes.one`، کلید `GLOBAL_PROBE_1_KEY` را دارد: همان `probe-1` سرور Docker Compose است، با همهٔ مانیتورهایش. سرور Docker Compose را، با ولوم‌هایش، متوقف نگه دارید تا خوشه چند روز همان‌طور که انتظار دارید کار کرده باشد.
:::

## از Kubernetes به Kubernetes

هر فرمان را با `kubectl` و `helm` روی خوشه‌ای اجرا کنید که گام آن نام می‌برد: `kubectl config use-context` خوشهٔ هر دو را عوض می‌کند. اول این‌ها را تنظیم کنید:

```bash
RELEASE=my-oneuptime     # the release, the same on both clusters
NAMESPACE=oneuptime      # and its namespace
```

:::steps
### مقادیر و کلیدها را کپی کنید

روی خوشهٔ قدیمی، مقادیر release را ذخیره کنید، و کلیدها و رمزهای عبوری را که چارت ساخته چاپ کنید:

```bash
helm get values $RELEASE -n $NAMESPACE -o yaml > values.yaml
for name in secrets postgresql clickhouse valkey; do
  kubectl get secret "$RELEASE-$name" -n $NAMESPACE \
    -o go-template='{{range $k, $v := .data}}{{$k}}: {{$v | base64decode}}{{"\n"}}{{end}}'
done
```

هر کلیدی را که چاپ می‌کند، با نامش در چارت، در `values.yaml` تنظیم کنید:

| نام در خروجی | نام در چارت |
| --- | --- |
| `oneuptime-secret` | `oneuptimeSecret` |
| `encryption-secret` | `encryptionSecret` |
| `register-probe-key` | `registerProbeKey` |
| `probe-<name>` | `probes.<name>.key` |
| `global-runner-key` | `globalRunner.key` |
| `postgres-password` | `postgresql.auth.postgresPassword` |
| `admin-password` | `clickhouse.auth.password` |
| `valkey-password` | `valkey.auth.password` |

کلیدهایی که در Secretهای خودتان نگه می‌دارید، که مقادیر `existingSecret` یا `externalSecrets` نامشان را می‌برند، همان‌جا می‌مانند: آن Secretها را روی خوشهٔ جدید هم بسازید. `values.yaml` اکنون کلیدهای شما را دارد: آن را به همان اندازهٔ خود کلیدها امن نگه دارید.

### همان نسخه را روی خوشهٔ جدید نصب کنید

`helm list -n $NAMESPACE` روی خوشهٔ قدیمی چارتی را که release اجرا می‌کند نشان می‌دهد، مانند `oneuptime-18.4.0`. همان نسخه را روی خوشهٔ جدید نصب کنید، در حالی که پادهای خود OneUptime فعلاً خاموش‌اند:

```bash
VERSION=18.4.0
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install $RELEASE oneuptime/oneuptime -n $NAMESPACE --create-namespace --version $VERSION \
  -f values.yaml --set deployment.disableDeployments=true
```

### خوشهٔ قدیمی را متوقف کنید و از آن پشتیبان بگیرید

روی خوشهٔ قدیمی، پادهای OneUptime را متوقف کنید و پایگاه‌های داده‌اش را در حال اجرا نگه دارید:

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION \
  --reset-then-reuse-values --set deployment.disableDeployments=true
```

از PostgreSQL در پادش دامپ بگیرید، دامپ را بیرون کپی کنید، و بررسی کنید که کپی یکسان باشد:

```bash
DUMP=oneuptime-move.dump
POD=$RELEASE-postgresql-0
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  pg_dump -U postgres -d oneuptimedb -Fc -f /var/lib/postgresql/data/$DUMP
kubectl cp --retries=5 -c postgresql $NAMESPACE/$POD:/var/lib/postgresql/data/$DUMP ./$DUMP
kubectl exec -n $NAMESPACE $POD -c postgresql -- sha256sum /var/lib/postgresql/data/$DUMP
sha256sum ./$DUMP
```

سپس از ClickHouse بخواهید از خودش پشتیبان بگیرد، و آن را بیرون کپی کنید:

```bash
CLICKHOUSE_POD=$RELEASE-clickhouse-shard0-0
echo "BACKUP DATABASE oneuptime TO File('move')" | kubectl exec -i -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- \
  sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl cp --retries=5 -c clickhouse $NAMESPACE/$CLICKHOUSE_POD:/var/lib/clickhouse/backups/move ./move-clickhouse
```

`BACKUP` شناسهٔ خود و `BACKUP_CREATED` را چاپ می‌کند. برای جا گذاشتن تله‌متری‌تان، آن را کنار بگذارید.

### روی خوشهٔ جدید بازیابی کنید

روی خوشهٔ جدید، PostgreSQL و ClickHouse را با فرمان‌های [PostgreSQL را روی Kubernetes بازیابی کنید](#postgresql-را-روی-kubernetes-بازیابی-کنید) و [ClickHouse را روی Kubernetes بازیابی کنید](#clickhouse-را-روی-kubernetes-بازیابی-کنید)، با `DUMP=oneuptime-move.dump`، بازیابی کنید.

### OneUptime را روی خوشهٔ جدید راه‌اندازی کنید

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION -f values.yaml
```

آن را مانند [OneUptime را روی Kubernetes راه‌اندازی کنید](#oneuptime-را-روی-kubernetes-راهاندازی-کنید) بررسی کنید.

### DNS را به خوشهٔ جدید اشاره دهید

رکورد DNS مربوط به `HOST` را به ingress خوشهٔ جدید اشاره دهید. پراب‌ها کلیدهای قدیمی خود را دارند، پس همان پراب‌های خوشهٔ قدیمی‌اند، با همهٔ مانیتورهایشان. release قدیمی را، با ولوم‌هایش، متوقف نگه دارید تا خوشهٔ جدید چند روز همان‌طور که انتظار دارید کار کرده باشد.
:::

## انتقال به یک PostgreSQL مدیریت‌شده

PostgreSQL مربوط به OneUptime را به PostgreSQL ارائه‌دهندهٔ ابری خود منتقل کنید، مانند Amazon RDS، Google Cloud SQL یا Azure Database for PostgreSQL. OneUptime، ClickHouse و کلیدها همان‌جا که هستند می‌مانند.

:::steps
### پایگاه داده را بسازید

روی PostgreSQL مدیریت‌شده یک کاربر برای OneUptime بسازید، و پایگاه داده‌ای که مالکش آن کاربر باشد. این کاربر می‌تواند پایگاه داده هم بسازد: `npm run restore` در یک پایگاه دادهٔ جدید بازیابی می‌کند، سپس نامش را تغییر می‌دهد.

```sql
CREATE USER oneuptime WITH PASSWORD '<password>' CREATEDB;
CREATE DATABASE oneuptimedb OWNER oneuptime;
```

در Docker Compose، همان نسخهٔ اصلی‌ای را به کار ببرید که نصب شما اجرا می‌کند، یعنی `POSTGRES_VERSION` در `config.env` (17 در نصب تازه، و 15 وقتی تنظیم نشده باشد): `npm run backup` با `pg_dump` همان نسخه دامپ می‌گیرد، که نمی‌تواند از سرور جدیدتری دامپ بگیرد.

### OneUptime را متوقف کنید و از PostgreSQL پشتیبان بگیرید

:::tabs
@tab Docker Compose
```bash
npm stop
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres
npm run backup
```
@tab Kubernetes
پادهای OneUptime را متوقف کنید و از PostgreSQL در پادش دامپ بگیرید، همان‌طور که [خوشهٔ قدیمی را متوقف کنید و از آن پشتیبان بگیرید](#خوشهٔ-قدیمی-را-متوقف-کنید-و-از-آن-پشتیبان-بگیرید) انجام می‌دهد، بدون کپی کردن دامپ به بیرون. `VERSION` نسخهٔ چارتی است که release اجرا می‌کند، و `helm list -n $NAMESPACE` آن را نشان می‌دهد.
:::

### OneUptime را به PostgreSQL مدیریت‌شده وصل کنید

:::tabs
@tab Docker Compose
این‌ها را با نشانی پایگاه دادهٔ خودتان در `config.env` تنظیم کنید. تنظیمات `DATABASE_BACKUP_*` پشتیبان‌گیری شبانه را روی آن نگه می‌دارند، و تنظیمات `DATABASE_RESTORE_*` می‌گویند گام بعد در کجا بازیابی می‌کند:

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

اگر ارائه‌دهندهٔ شما TLS می‌خواهد، `DATABASE_SSL_ENABLED=true` و `DATABASE_SSL_REJECT_UNAUTHORIZED=true` را تنظیم کنید تا OneUptime گواهی پایگاه داده را بررسی کند. CA‌ای را که آن را امضا کرده در `DATABASE_SSL_CA` بگذارید، مگر آنکه یک CA عمومی امضایش کرده باشد، مانند Azure Database for PostgreSQL: Amazon RDS و Google Cloud SQL CA خودشان را دارند ([CA‌ای که هر ارائه‌دهنده لازم دارد](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/databases.md#tls-to-a-database-of-yours)). `DATABASE_SSL_CERT` و `DATABASE_SSL_KEY` را فقط وقتی تنظیم کنید که گواهی کلاینت بخواهد.
@tab Kubernetes
در همان `values.yaml` که release با آن اجرا می‌شود، PostgreSQL چارت را خاموش کنید و PostgreSQL خودتان را نام ببرید:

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

اگر ارائه‌دهندهٔ شما TLS می‌خواهد، `externalPostgres.ssl.enabled: true` و `externalPostgres.ssl.verify: true` را تنظیم کنید تا OneUptime گواهی پایگاه داده را بررسی کند، با CA‌ای که آن را امضا کرده در `externalPostgres.ssl.ca`، مگر آنکه یک CA عمومی امضایش کرده باشد ([CA‌ای که هر ارائه‌دهنده لازم دارد](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/databases.md#tls-to-a-database-of-yours)). `externalPostgres.ssl.cert` و `externalPostgres.ssl.key` را فقط وقتی تنظیم کنید که گواهی کلاینت بخواهد.
:::

### در PostgreSQL مدیریت‌شده بازیابی کنید

:::tabs
@tab Docker Compose
```bash
npm run restore -- --no-safety-backup
npm start
```
بازیابی جدیدترین پشتیبان را، همانی که الان ساختید، به یک پایگاه دادهٔ جدید روی PostgreSQL مدیریت‌شده می‌برد، و آن را به جای پایگاه دادهٔ خالی می‌گذارد. سپس `npm start`، OneUptime را روی آن راه‌اندازی می‌کند.
@tab Kubernetes
دامپ را از پاد PostgreSQL در PostgreSQL مدیریت‌شده بازیابی کنید؛ پاد باید به آن دسترسی داشته باشد:

```bash
kubectl exec -n $NAMESPACE $POD -c postgresql -- env PGPASSWORD='<password>' \
  pg_restore -h oneuptime.abc123.eu-west-1.rds.amazonaws.com -U oneuptime -d oneuptimedb \
    --no-owner --no-acl --no-comments --no-publications --no-subscriptions \
    --no-security-labels --exit-on-error /var/lib/postgresql/data/$DUMP
```

سپس OneUptime را با مقادیر جدید راه‌اندازی کنید:

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION -f values.yaml
```
:::

### OneUptime را روی PostgreSQL مدیریت‌شده بررسی کنید

وارد شوید، مانیتورهایتان را پیدا کنید، و **سلامت OneUptime** را در داشبورد مدیریت باز کنید. داده‌های PostgreSQL همراه OneUptime همان‌جا که بودند می‌مانند: روی Docker Compose در ولوم `postgres`، که کانتینر `postgres` همچنان روی آن اجرا می‌شود، و روی Kubernetes در `PersistentVolumeClaim` مربوط به `$RELEASE-postgresql`. وقتی OneUptime چند روز روی PostgreSQL مدیریت‌شده همان‌طور که انتظار دارید کار کرد، آن‌ها را حذف کنید.
:::

## تنظیمات و مقادیر چارت

`npm run export-helm-values` برای هر تنظیم `config.env` که در چارت مقداری دارد، به چارت آن مقدار را می‌دهد، و بقیه را نام می‌برد. آن‌هایی که یک انتقال بیش از همه لازم دارد:

| `config.env` | مقدار چارت |
| --- | --- |
| `HOST`, `HTTP_PROTOCOL` | `host`, `httpProtocol` |
| `ENCRYPTION_SECRET` | `encryptionSecret` |
| `ONEUPTIME_SECRET` | `oneuptimeSecret` |
| `REGISTER_PROBE_KEY` | `registerProbeKey` |
| `GLOBAL_PROBE_1_KEY`, `GLOBAL_PROBE_1_NAME`, `GLOBAL_PROBE_1_DESCRIPTION` | `probes.one.key`, `probes.one.name`, `probes.one.description` |
| `GLOBAL_RUNNER_KEY` | `globalRunner.key` |
| `DATABASE_PASSWORD` | `postgresql.auth.postgresPassword`, or `externalPostgres.password` |
| `DATABASE_HOST`, `DATABASE_PORT`, `DATABASE_USERNAME`, `DATABASE_NAME` | `externalPostgres.host`, `externalPostgres.port`, `externalPostgres.username`, `externalPostgres.database` |
| `DATABASE_SSL_CA`, `DATABASE_SSL_CERT`, `DATABASE_SSL_KEY` | `externalPostgres.ssl.ca`, `externalPostgres.ssl.cert`, `externalPostgres.ssl.key` |
| `DATABASE_SSL_ENABLED`, `DATABASE_SSL_REJECT_UNAUTHORIZED` | `externalPostgres.ssl.enabled`, `externalPostgres.ssl.verify` |
| `CLICKHOUSE_PASSWORD` | `clickhouse.auth.password`, or `externalClickhouse.password` |
| `CLICKHOUSE_HOST`, `CLICKHOUSE_PORT`, `CLICKHOUSE_USER`, `CLICKHOUSE_DATABASE` | `externalClickhouse.host`, `externalClickhouse.port`, `externalClickhouse.username`, `externalClickhouse.database` |
| `VALKEY_PASSWORD` | `valkey.auth.password`, or `externalValkey.password` |
| `VALKEY_HOST`, `VALKEY_PORT`, `VALKEY_USERNAME`, `VALKEY_DB` | `externalValkey.host`, `externalValkey.port`, `externalValkey.username`, `externalValkey.database` |
| `VALKEY_TLS_ENABLED`, `VALKEY_TLS_CA` | `externalValkey.tls.enabled`, `externalValkey.tls.ca` |
| `APP_TAG` مربوط به Enterprise Edition، یا `IS_ENTERPRISE_EDITION` | `image.type: enterprise-edition` |
| `PROVISION_SSL`, `LETS_ENCRYPT_NOTIFICATION_EMAIL`, `LETS_ENCRYPT_ACCOUNT_KEY` | `ssl.provision`, `letsEncrypt.email`, `letsEncrypt.accountKey` |
| `GLOBAL_EMAIL_*` | `email.*` |
| `GLOBAL_TWILIO_*` | `twilio.*` |
| تنظیمی که OneUptime می‌خواند و چارت مقداری برای آن ندارد، مانند `HSTS_MAX_AGE_SECONDS` | `extraEnv` |

وقتی `DATABASE_HOST`، `CLICKHOUSE_HOST` یا `VALKEY_HOST` سروری از خودتان را نام می‌برد، نمونهٔ خود چارت خاموش می‌شود: `postgresql.enabled`، `clickhouse.enabled` یا `valkey.enabled` برابر `false` است. نسخهٔ چارت ایمیج‌ها را انتخاب می‌کند، پس نسخهٔ `APP_TAG` همان `--version` است که نصب می‌کنید.

## عیب‌یابی

:::details RESTORE می‌گوید جدولی از قبل داده دارد
OneUptime پیش از بازیابی روی ClickHouse جدید راه‌اندازی شد و در آن نوشت. OneUptime را دوباره متوقف کنید و پایگاه‌های داده را در حال اجرا نگه دارید، سپس پایگاه دادهٔ ClickHouse نصب جدید را، که هنوز چیزی از شما در آن نیست، حذف کنید و دوباره بازیابی کنید. روی Docker Compose:

```bash
echo "DROP DATABASE oneuptime ON CLUSTER 'oneuptime' SYNC" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T clickhouse clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

روی Kubernetes، همین خط را مانند فرمان بازیابی به `clickhouse-client` در پاد ClickHouse بفرستید.
:::

:::details RESTORE خطای Permission denied می‌دهد
کپی پشتیبان مال کاربری است که آن را کپی کرده، و ClickHouse نمی‌تواند آن را بخواند. خط `chown` بازیابی را دوباره اجرا کنید، سپس خود بازیابی را.
:::

:::details پشتیبان‌گیری می‌گوید پشتیبان File از قبل وجود دارد
تلاش قبلی پشتیبانش را در ولوم ClickHouse جا گذاشته است. آن را حذف کنید، سپس دوباره پشتیبان بگیرید. روی Docker Compose:

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse rm -rf /var/lib/clickhouse/backups/move
```

روی Kubernetes، `rm -rf /var/lib/clickhouse/backups/move` را در پاد ClickHouse اجرا کنید.
:::

:::details pg_restore متوقف می‌شود چون چیزی از قبل وجود دارد
OneUptime پیش از بازیابی روی پایگاه دادهٔ چارت راه‌اندازی شد و جدول‌هایش را ساخت. روی نصب جدید، که پایگاه داده هنوز چیزی از شما ندارد، آن را حذف کنید، دوباره بسازید، و دوباره بازیابی کنید:

```bash
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  psql -U postgres -v ON_ERROR_STOP=1 -c 'DROP DATABASE "oneuptimedb"' -c 'CREATE DATABASE "oneuptimedb"'
```
:::

:::details OneUptime راه‌اندازی نمی‌شود: ENCRYPTION_SECRET کلید درست نیست
نصب جدید `ENCRYPTION_SECRET` دیگری دارد، نه آنی که داده‌هایتان با آن رمزنگاری شده‌اند. مقدار قدیمی را همان‌طور که [وقتی ENCRYPTION_SECRET با پایگاه داده جور درنمی‌آید](/docs/self-hosted/secrets#وقتی-encryption_secret-با-پایگاه-داده-جور-درنمیآید) می‌گوید تنظیم کنید، و OneUptime را دوباره راه‌اندازی کنید.
:::

## گام‌های بعدی

:::cards
- [پشتیبان‌گیری](/docs/installation/backups): پشتیبان‌های زمان‌بندی‌شدهٔ Enterprise Edition، که یک نصب را هم منتقل می‌کنند.
- [Kubernetes و Helm](/docs/installation/kubernetes): OneUptime را روی خوشهٔ خودتان اجرا کنید.
- [رازها](/docs/self-hosted/secrets): همهٔ کلیدهای یک نصب، و اینکه تغییر هر کدام چه چیزی را خراب می‌کند.
:::
