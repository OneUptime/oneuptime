# بازیابی از فاجعه

آنچه با از دست رفتن یک دیسک، یک ولوم یا کل یک سرور از دست می‌دهید، هر روش پشتیبان‌گیری چقدر داده ممکن است از دست بدهد، بازیابی چقدر طول می‌کشد، و چگونه پیش از آنکه به پشتیبان‌هایتان نیاز پیدا کنید بررسی کنید که بازیابی می‌شوند. دستورها مربوط به OneUptime 18.4، اسکریپت‌ها و چارت Helm آن هستند.

:::cards
- [آنچه هر ولوم نگه می‌دارد](#آنچه-هر-ولوم-نگه-میدارد): از دست دادنش چه هزینه‌ای دارد، چگونه بازیابی کنید، و آیا OneUptime به شما خبر می‌دهد.
- [با یک پشتیبان چقدر داده از دست می‌رود](#با-یک-پشتیبان-چقدر-داده-از-دست-میرود): نقطه بازیابی و زمان بازیابی تقریبی هر روش پشتیبان‌گیری.
- [بازیابی را تمرین کنید](#بازیابی-را-تمرین-کنید): یک پشتیبان را جایی بازیابی کنید که چیزی را جایگزین نکند، آن را بررسی کنید و زمانش را بسنجید.
- [این‌ها را بیرون از سرور نگه دارید](#اینها-را-بیرون-از-سرور-نگه-دارید): پشتیبان‌ها، کلیدها و پروانه.
- [چه وقت VALKEY_APPEND_ONLY را روشن کنید](#چه-وقت-valkey_append_only-را-روشن-کنید): به‌ندرت، و فقط جایی که یک Valkey اجرا می‌شود. راه‌اندازی دوبارهٔ آن هیچ کار در صفی را از بین نمی‌برد.
:::

## آنچه هر ولوم نگه می‌دارد

OneUptime داده‌هایش را در دو پایگاه داده نگه می‌دارد. PostgreSQL هر چیزی را که راه‌اندازی کرده‌اید نگه می‌دارد: اگر آن را بدون پشتیبان از دست بدهید، از صفر شروع می‌کنید. ClickHouse تله‌متری را نگه می‌دارد، که OneUptime بدون آن هم می‌تواند کار کند. جایی که یک Valkey هم اجرا می‌شود، مانند Kubernetes، کش‌ها، شمارنده‌ها و قفل‌هایی را نگه می‌دارد که OneUptime دوباره می‌سازد.

### ولوم‌ها در Docker Compose

Docker Compose هر پایگاه داده را در یک ولوم Docker نگه می‌دارد که به نام پروژه نام‌گذاری شده است: `oneuptime_` و پس از آن نام ولوم، مگر اینکه `COMPOSE_PROJECT_NAME` را تغییر داده باشید. `docker volume ls` آن‌ها را فهرست می‌کند.

| ولوم | چه چیزی را نگه می‌دارد | از دست دادنش چه هزینه‌ای دارد | چگونه بازیابی کنید | آیا OneUptime به شما خبر می‌دهد؟ |
| --- | --- | --- | --- | --- |
| `oneuptime_postgres` | هر چیزی که راه‌اندازی کرده‌اید: پروژه‌ها، مانیتورها، حوادث، سیاست‌های آنکال، صفحه‌های وضعیت، کاربران، فایل‌های بارگذاری‌شده و تنظیمات خود سرور. | همه چیز. OneUptime مانند یک سرور تازه و بدون هیچ حسابی دوباره شروع می‌شود. | آخرین پشتیبان را با `npm run restore` بازیابی کنید ([پشتیبان‌گیری و بازیابی](/docs/installation/docker-compose#پشتیبانگیری-و-بازیابی) را ببینید)، یا پشتیبان Enterprise Edition را ([بازیابی یک نسخهٔ پشتیبان](/docs/installation/backups#بازیابی-یک-نسخهٔ-پشتیبان) را ببینید). | نه: صفحه ثبت‌نامش را نشان می‌دهد، همان‌طور که یک سرور تازه نشان می‌دهد. تا وقتی PostgreSQL پاسخ نمی‌دهد، **سلامت OneUptime** یافته **PostgreSQL** (`postgres`) را نشان می‌دهد. |
| `oneuptime_postgres-17` | داده‌های PostgreSQL 17، پس از آنکه `npm run upgrade-postgres` هر چه را `oneuptime_postgres` نگه می‌داشت به آن منتقل کرد: آن‌گاه `config.env` می‌گوید `POSTGRES_VOLUME=postgres-17`. | همه چیز، همان‌طور که از دست دادن `oneuptime_postgres` پیش از انتقال بود. تا وقتی `oneuptime_postgres` را حذف نکنید، داده‌های پیش از انتقال را نگه می‌دارد، بدون آنچه از آن پس نوشته شده است. | آخرین پشتیبان را با `npm run restore` بازیابی کنید، مانند `oneuptime_postgres`. | نه، مانند `oneuptime_postgres`. |
| `oneuptime_clickhouse` | لاگ‌ها، متریک‌ها، ترِیس‌ها، استثناها و لاگ‌های مانیتور، و رکوردهای ClickHouse Keeper از جدول‌ها، که ClickHouse برای نوشتن در جدول‌ها به آن‌ها نیاز دارد. | تاریخچه تله‌متری. OneUptime هنگام شروع جدول‌های خالی می‌سازد و از آن پس تله‌متری تازه را نگه می‌دارد. | یک پشتیبان ClickHouse را بازیابی کنید ([بازیابی ClickHouse روی سرور جدید](/docs/installation/move#clickhouse-را-روی-سرور-جدید-بازیابی-کنید) را ببینید)، یا با جدول‌های خالی شروع کنید. | نه. تا وقتی ClickHouse پاسخ نمی‌دهد: **ClickHouse** (`clickhouse`). وقتی دیسکش پر می‌شود: **دیسک ClickHouse** (`clickhouse-disk`). |
| `oneuptime_valkey` | هیچ‌چیز، مگر آنکه یک Valkey با `ha` در `COMPOSE_PROFILES` اجرا شود و `VALKEY_APPEND_ONLY=yes` باشد: در آن صورت کش OneUptime. | حداکثر شمارنده‌هایی مانند شمارنده‌های محدودیت نرخ: کارهایی که منتظر اجرا هستند و هر چیز دیگری که نباید از دست برود در PostgreSQL قرار دارند. | چیزی برای بازیابی نیست. OneUptime کش خود را دوباره پر می‌کند. | نه. تا وقتی Valkey پاسخ نمی‌دهد: **Valkey** (`valkey`). وقتی نمی‌تواند در ولوم بنویسد: **ذخیره‌سازی پایدار Valkey** (`valkey-persistence-failed`). |
| `oneuptime_clamav` | امضاهای بدافزار ClamAV، وقتی `COMPOSE_PROFILES=clamav` آن را اجرا می‌کند. | دانلود دوباره امضاها. تا وقتی ClamAV پاسخ ندهد، بارگذاری‌ها رد می‌شوند. | چیزی برای بازیابی نیست: ClamAV هنگام شروع آن‌ها را دانلود می‌کند. | نه. |
| `oneuptime_sip-voice-gateway-voices` | صداهای Piper که برای درگاه صوتی SIP در آن گذاشته شده‌اند، وقتی `COMPOSE_PROFILES=sip-voice-gateway` آن را اجرا می‌کند. | همان صداها. درگاه تماس‌هایش را با eSpeak-NG، که در ایمیج آن هست، بیان می‌کند تا وقتی که صداها دوباره در آن گذاشته شوند. | فایل‌های `.onnx` مربوط به Piper و فایل‌های `.onnx.json` آن‌ها را دوباره در آن بگذارید ([پیامک و تماس در شبکه ایزوله](/docs/self-hosted/air-gapped-sms-and-calls) را ببینید). | نه. |
| `oneuptime_telemetry-wal` | The logs, metrics and traces the app accepted and has not yet written to ClickHouse, each app container's in a folder of its own. It is empty but for the time ClickHouse is away or busy. | That telemetry, though its senders were told it was received. While ClickHouse answers, nothing: the app writes what it accepts to ClickHouse within seconds. | Nothing to restore: Docker makes the volume again at the next `npm start`. A container that starts writes to ClickHouse what the containers that stopped left in it. | No. While ClickHouse does not answer: **ClickHouse** (`clickhouse`). |
| `oneuptime_browser-runner-key` | کلیدی که `probe-1` و `browser-runner` یکدیگر را با آن می‌شناسند و با هر راه‌اندازی از نو ساخته می‌شود. | هیچ‌چیز. | چیزی برای بازیابی نیست. | نه. |

بدون Valkey، `app` آنچه را Valkey نگه می‌داشت در حافظهٔ خودش نگه می‌دارد. هنگام توقف آن را در PostgreSQL می‌نویسد، پس با راه‌اندازی دوباره یا به‌روزرسانی OneUptime چیزی از دست نمی‌رود. اگر ناگهان کشته شود یا سرورش از کار بیفتد، همهٔ کسانی که قرار بود خبر شوند باز هم خبر می‌شوند: فقط چند ثانیهٔ آخر چند شمارش از دست می‌رود، و کسی که در آن لحظه در حال ورود بود از نو شروع می‌کند. اگر بعدتر به OneUptime یک Valkey بدهید، یا دوباره آن را خاموش کنید، آنچه شمرده شده است هم منتقل می‌شود و آنچه نباید از دست برود در PostgreSQL می‌ماند.

دو چیز در پوشهٔ `oneuptime` به همان اندازه مهم‌اند:

- **`config.env`** کلید `ENCRYPTION_SECRET` و کلیدهای دیگر را نگه می‌دارد، مگر اینکه OneUptime یکی از آن‌ها را از یک فایل بخواند، مانند فایلی که `ENCRYPTION_SECRET_FILE` نام می‌برد: آن فایل هم به همان اندازه مهم است. OneUptime روی پایگاه داده‌ای که با `ENCRYPTION_SECRET` دیگری رمزنگاری شده شروع نمی‌شود، و لاگ آن و `npm run doctor` دلیلش را می‌گویند. روی پایگاه داده‌ای از زمانی که OneUptime هنوز کلیدش را بررسی نمی‌کرد، شروع می‌شود، اطلاعات ورودی که ذخیره کرده خالی خوانده می‌شوند، ورود با گذرواژه ناموفق می‌شود، و **سلامت OneUptime** یافته **کلید رمزنگاری** (`encryption-secret-mismatch`) را نشان می‌دهد. [رازها](/docs/self-hosted/secrets) را ببینید.
- **`Backups`** پشتیبان‌هایی را که `npm run backup` می‌سازد نگه می‌دارد. دیسکی که از کار بیفتد آن‌ها را هم با خود می‌برد، مگر اینکه به بیرون از سرور کپی شده باشند.

### ولوم‌ها در Kubernetes

چارت هر پایگاه داده را روی یک PersistentVolumeClaim نگه می‌دارد، که در آن `<release>` نام release شماست. `kubectl get pvc -n <namespace>` آن‌ها را فهرست می‌کند.

| ولوم | چه چیزی را نگه می‌دارد | از دست دادنش چه هزینه‌ای دارد | چگونه بازیابی کنید | آیا OneUptime به شما خبر می‌دهد؟ |
| --- | --- | --- | --- | --- |
| `data-<release>-postgresql-0` | PostgreSQL داخلی: هر چیزی که راه‌اندازی کرده‌اید، مانند Docker Compose. | همه چیز. OneUptime مانند یک سرور تازه و بدون هیچ حسابی دوباره شروع می‌شود. | آخرین پشتیبان را بازیابی کنید: اسنپ‌شات ابرتان از ولوم، یک دامپ ([بازیابی PostgreSQL داخلی از یک دامپ](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-built-in-postgresql-from-a-dump) را ببینید)، یا پشتیبان Enterprise Edition ([بازیابی یک نسخهٔ پشتیبان](/docs/installation/backups#بازیابی-یک-نسخهٔ-پشتیبان) را ببینید). | نه، مانند Docker Compose. تا وقتی PostgreSQL پاسخ نمی‌دهد: **PostgreSQL** (`postgres`). |
| `data-<release>-clickhouse-shard0-0` | ClickHouse داخلی: تله‌متری، و رکوردهای Keeper آن از جدول‌ها. | تاریخچه تله‌متری. | یک پشتیبان ClickHouse را بازیابی کنید: پشتیبان Enterprise Edition، یا پشتیبان خود ClickHouse ([بازیابی ClickHouse روی Kubernetes](/docs/installation/move#clickhouse-را-روی-kubernetes-بازیابی-کنید) را ببینید). یا با جدول‌های خالی شروع کنید، که Job مهاجرت در `helm upgrade` بعدی آن‌ها را می‌سازد. | نه. تا وقتی ClickHouse پاسخ نمی‌دهد: **ClickHouse** (`clickhouse`). وقتی دیسکش پر می‌شود: **دیسک ClickHouse** (`clickhouse-disk`). |
| `data-<release>-valkey-0` | فقط با `valkey.master.persistence.enabled`: کش OneUptime. | حداکثر شمارنده‌هایی مانند شمارنده‌های محدودیت نرخ: کارهایی که منتظر اجرا هستند و هر چیز دیگری که نباید از دست برود در PostgreSQL قرار دارند. | چیزی برای بازیابی نیست. | نه. تا وقتی پاسخ نمی‌دهد: **Valkey** (`valkey`). |
| `<release>-postgresql-cnpg-1`، `-2`، `-3` | با CloudNativePG: یک کپی از PostgreSQL برای هر نمونه. | یکی: هیچ، چون بقیه همان داده را دارند. از دست رفتن ولوم نمونهٔ اصلی ممکن است آخرین نوشتن‌هایی را که نمونه‌های آماده‌به‌کار هنوز دریافت نکرده بودند از بین ببرد. همه: همه چیز. | یکی: CloudNativePG آن نمونه را از روی بقیه دوباره می‌سازد. همه: یک اسنپ‌شات ولوم را بازیابی کنید ([بازیابی خوشه CloudNativePG از یک اسنپ‌شات ولوم](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-cloudnativepg-cluster-from-a-volume-snapshot) را ببینید). | نه. تا وقتی PostgreSQL پاسخ نمی‌دهد: **PostgreSQL** (`postgres`). |
| `data-volume-template-chi-…`، یکی برای هر رونوشت ClickHouse | با اپراتور Altinity: یک کپی از تله‌متری برای هر رونوشت. | یکی: هیچ، تا وقتی رونوشت دیگر همان داده را دارد. همه: تاریخچه تله‌متری. | یکی: وقتی رونوشت روی ولوم تازه اجرا شد، در **سلامت OneUptime → ClickHouse** بررسی کنید که عقب‌ماندگی‌اش را جبران کرده است. همه: مانند ClickHouse داخلی. | **سلامت OneUptime → ClickHouse** رونوشتی را که عقب مانده یا وجود ندارد نشان می‌دهد (Enterprise Edition). |
| `data-<release>-clickhouse-keeper-0`، `-1`، `-2` | با اپراتور Altinity: ClickHouse Keeper، که رکوردهای جدول‌های تکثیرشده را نگه می‌دارد. | یکی: هیچ، چون دو تای دیگر همچنان با هم توافق دارند. بیش از یکی: جدول‌های ClickHouse ممکن است فقط‌خواندنی شوند، و تله‌متری تازه ذخیره نمی‌شود. | یکی: Keeper تازه از روی دو تای دیگر به‌روز می‌شود. بیش از یکی: وقتی Keeper اجرا شد، [`SYSTEM RESTORE REPLICA`](https://clickhouse.com/docs/sql-reference/statements/system#restore-replica) را روی هر جدولی که فقط‌خواندنی است اجرا کنید. | **سلامت OneUptime → ClickHouse** رونوشت‌های فقط‌خواندنی و اتصال Keeper را نشان می‌دهد (Enterprise Edition). |

کلیدها روی هیچ ولومی نیستند: چارت آن‌ها را در Secret `<release>-secrets` نگه می‌دارد، مگر اینکه آن‌ها را در مقادیر خودتان تعیین کرده باشید. `helm uninstall` آن Secret و ولوم‌ها را سر جایشان باقی می‌گذارد، و حذف فضای نام هر دو را حذف می‌کند. یک کپی از کلیدها را بیرون از خوشه نگه دارید: [کلیدهایتان را نگه دارید](/docs/installation/kubernetes#کلیدهایتان-را-نگه-دارید) را ببینید.

The telemetry the app's and the ingest's pods accepted and have not yet written to ClickHouse is on no volume either: a Deployment's pods keep no disk. As a pod stops while ClickHouse is away, it hands those rows to another pod of its Deployment, which keeps them in its own log and writes them to ClickHouse once it can. A pod that stops with no other running, or that is stopped before it is done, loses them.

## با یک پشتیبان چقدر داده از دست می‌رود

بازیابی، لحظه‌ای را برمی‌گرداند که پشتیبانش گرفته شده است، و آنچه پس از آن نوشته شده از دست می‌رود: فاصله میان دو پشتیبان همان مقداری است که ممکن است از دست بدهید، یعنی نقطه بازیابی شما. مدتی که بازیابی طول می‌کشد، یعنی زمان بازیابی شما، به اندازه داده‌ها و به دیسک‌هایتان بستگی دارد.

| روش پشتیبان‌گیری | نقطه بازیابی: آنچه بازیابی ممکن است از دست بدهد | زمان بازیابی، تقریبی |
| --- | --- | --- |
| `npm run backup`، هر شب (Docker Compose) | تا یک روز: ساعت 03:00 به وقت همین سرور اجرا می‌شود (`BACKUP_AT`). فقط PostgreSQL، مگر اینکه از ClickHouse هم پشتیبان بگیرید. وقتی سرور از دست برود، فقط پشتیبان‌هایی می‌مانند که به بیرون از آن کپی شده‌اند. | کپی کردن پشتیبان به سرور، بازیابی PostgreSQL (پایین‌تر)، و چند دقیقه برای متوقف کردن OneUptime و شروع دوباره آن. |
| پشتیبان‌های Enterprise Edition | تا فاصله میان دو پشتیبان، از یک ساعت تا یک هفته (**هر چند وقت**)، به‌علاوه زمانی که یک پشتیبان‌گیری طول می‌کشد. | دانلود پشتیبان از فضای ذخیره‌سازی شما، بازیابی PostgreSQL (پایین‌تر)، و بازیابی ClickHouse، که پشتیبانش را دوباره کپی می‌کند. |
| اسنپ‌شات‌های ولوم CloudNativePG (Kubernetes) | تا فاصله میان دو اسنپ‌شات: با زمان‌بندی [از داده‌هایتان پشتیبان بگیرید](/docs/installation/kubernetes#از-دادههایتان-پشتیبان-بگیرید)، یک روز. فقط PostgreSQL. | معمولاً چند دقیقه، هر اندازه که باشد: ولوم خوشه تازه از روی اسنپ‌شات ساخته می‌شود. |
| اسنپ‌شات‌های ابرتان از ولوم‌ها | تا فاصله میان دو اسنپ‌شات. | معمولاً چند دقیقه، هر اندازه که باشد: هر ولوم از روی اسنپ‌شات خودش ساخته می‌شود. |
| دامپی از PostgreSQL داخلی چارت که دستی گرفته شده | هر چیزی از آخرین باری که دامپ گرفتید. | کپی کردن دامپ به سرور، بازیابی PostgreSQL (پایین‌تر)، و زمان متوقف کردن OneUptime و شروع دوباره آن. |

برای مقایسه، با `pg_restore` در یک job، همان‌طور که `npm run restore` آن را اجرا می‌کند، روی یک سرور ابری پرمشغله با ذخیره‌سازی SSD و PostgreSQL 15: بازیابی ۱۲۰۰ جدول OneUptime و ۴۹۰۰ ایندکس آن‌ها، بدون هیچ ردیفی، یک دقیقه و نیم طول کشید، و بازیابی یک جدول ۲٫۵ GB با سه ایندکس، یعنی دامپی ۳۷۰ MB، یک دقیقه طول کشید. پس چند دقیقه در نظر بگیرید، و برای هر GB از پایگاه داده حدود نیم دقیقه بیشتر. جدول‌هایی با ایندکس‌های زیاد، و دیسک‌های کندتر، بیشتر طول می‌کشند. در برخی ابرها، ولومی که از روی اسنپ‌شات ساخته شده در ابتدا کند خوانده می‌شود، تا وقتی داده‌هایش از اسنپ‌شات واکشی شوند. اعداد خودتان از یک تمرین به دست می‌آیند: [بازیابی را تمرین کنید](#بازیابی-را-تمرین-کنید) را ببینید.

### بدون بازیابی به نقطه‌ای از زمان

هیچ نسخه‌ای از OneUptime بازیابی به نقطه‌ای از زمان (point-in-time recovery) ندارد. هر روش بالا لحظه‌ای را برمی‌گرداند که پشتیبان یا اسنپ‌شاتش گرفته شده است، هرگز لحظه‌ای میان دو پشتیبان را. برای بازیابی PostgreSQL به هر لحظه‌ای، لاگ پیش‌نویس آن (write-ahead log) باید همزمان با نوشته شدن بایگانی شود، که OneUptime آن را راه‌اندازی نمی‌کند:

- **PostgreSQL خودتان**، با [pgBackRest](https://pgbackrest.org) یا [WAL-G](https://github.com/wal-g/wal-g) که لاگ پیش‌نویس آن را در فضای ذخیره‌سازی بیرون از سرورش بایگانی می‌کند.
- **یک PostgreSQL مدیریت‌شده**، مانند Amazon RDS، Google Cloud SQL یا Azure Database for PostgreSQL، که بازیابی به نقطه‌ای از زمان را برای هر چند روز که بخواهید نگه می‌دارد. [انتقال به یک PostgreSQL مدیریت‌شده](/docs/installation/move#انتقال-به-یک-postgresql-مدیریتشده) را ببینید.
- **CloudNativePG با [افزونه Barman Cloud](https://cloudnative-pg.io/plugin-barman-cloud/)**، که لاگ پیش‌نویس را در فضای ذخیره‌سازی شیء بایگانی می‌کند. چارت آن را راه‌اندازی نمی‌کند.

ClickHouse هم بازیابی به نقطه‌ای از زمان ندارد: پشتیبان ClickHouse همان لحظه‌ای است که گرفته شده است.

### از PostgreSQL و ClickHouse در لحظه‌های متفاوتی پشتیبان گرفته می‌شود

`npm run backup` و Enterprise Edition اول از PostgreSQL پشتیبان می‌گیرند، سپس از ClickHouse. پشتیبان PostgreSQL همان لحظه‌ای است که دامپ آن شروع شد. پشتیبان ClickHouse پس از پایان دامپ شروع می‌شود، و هر جدول را همان‌طور دارد که هنگام خواندنش توسط ClickHouse بود. پس ClickHouse کمی بیشتر دارد: تله‌متری و لاگ‌های مانیتور در دقیقه‌هایی که دامپ طول کشید: نیم دقیقه برای جدول ۲٫۵ GB بالا. اسنپ‌شات‌های دو ولوم به همان اندازه از هم فاصله دارند که لحظه‌های گرفته شدنشان، مگر اینکه فضای ذخیره‌سازی شما آن‌ها را با هم بگیرد. Docker Compose معمولاً هر دو ولوم را روی یک دیسک نگه می‌دارد، و اسنپ‌شات آن دیسک هر دو را در یک لحظه می‌گیرد.

اگر با هم بازیابی شوند، این دو همچنان با هم کار می‌کنند: تله‌متری آن دقیقه‌ها ممکن است از مانیتورها، حوادث یا سرویس‌هایی نام ببرد که PostgreSQL بازیابی‌شده ندارد. اگر PostgreSQL را به‌تنهایی بازیابی کنید، ClickHouse تله‌متری نوشته‌شده از زمان پشتیبان را نگه می‌دارد، برای مانیتورها و سرویس‌هایی که ممکن است دیگر وجود نداشته باشند.

## بازیابی را تمرین کنید

تا پشتیبانی بازیابی نشده باشد، نمی‌دانید که بازیابی‌اش ممکن است. یکی را جایی بازیابی کنید که چیزی را جایگزین نکند، محتوایش را بررسی کنید و زمانش را بسنجید: آن زمان بخش عمده زمان بازیابی شماست. این کار را وقتی پشتیبان‌گیری‌تان راه افتاد، پس از هر ارتقای اصلی، و هر چند ماه یک بار انجام دهید.

### تمرین در Docker Compose

`npm run restore` در پایگاه داده‌ای با نام دیگر بازیابی می‌کند، در حالی که OneUptime روی پایگاه دادهٔ خودش به کار ادامه می‌دهد. آن را بدون `--with-clickhouse` اجرا کنید، که جدول‌های ClickHouse را جایگزین می‌کرد. میان تمرین‌ها، `npm run backup -- --verify`، یا `BACKUP_VERIFY=weekly` در `config.env`، دامپ را در یک PostgreSQL موقت بازیابی می‌کند و می‌گوید بازیابی می‌شود یا نه: [بررسی کنید که یک نسخهٔ پشتیبان بازیابی می‌شود](/docs/installation/docker-compose#بررسی-کنید-که-یک-نسخهٔ-پشتیبان-بازیابی-میشود) را ببینید.

:::steps
#### بازیابی را به یک پایگاه داده موقت هدایت کنید

در `config.env`، مقدار `DATABASE_RESTORE_NAME` را روی پایگاه داده‌ای بگذارید که وجود ندارد:

```bash title="config.env"
DATABASE_RESTORE_NAME=oneuptimedb_rehearsal
```

#### تازه‌ترین پشتیبان را در آن بازیابی کنید

```bash
time npm run restore
```

پیش از آنکه تأیید بخواهد، بررسی کنید که `oneuptimedb_rehearsal` را به‌عنوان پایگاه داده مقصد نام می‌برد. بررسی می‌کند که `ENCRYPTION_SECRET` در `config.env` همان کلیدی است که پشتیبان با آن ساخته شده (اگر `ENCRYPTION_SECRET_FILE` تنظیم شده باشد نمی‌تواند، و این را می‌گوید)، پشتیبان را در `oneuptimedb_rehearsal` بازیابی می‌کند، و OneUptime را در حال اجرا باقی می‌گذارد. برای تمرین با کپی‌ای که به بیرون از سرور رفته، اول آن را در پوشهٔ `Backups` بگذارید و نامش را به دستور بدهید: `npm run restore -- db-<date>T<time>Z-v<version>.backup`.

#### محتوای پایگاه داده موقت را بررسی کنید

```bash
echo 'SELECT (SELECT count(*) FROM "User") AS users, (SELECT count(*) FROM "Project") AS projects, (SELECT count(*) FROM "Monitor") AS monitors' | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d oneuptimedb_rehearsal'
```

این شمارش‌ها مربوط به روزی است که پشتیبان ساخته شد.

#### پایگاه داده موقت را حذف کنید

```bash
echo 'DROP DATABASE "oneuptimedb_rehearsal"' | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d postgres'
```

سپس `DATABASE_RESTORE_NAME` را در `config.env` دوباره روی `oneuptimedb` بگذارید، یا اگر `DATABASE_NAME` را تغییر داده‌اید، روی آن.
:::

سالی یک بار، از دست رفتن کل سرور را تمرین کنید: روی سروری دیگر، [از Docker Compose به Docker Compose](/docs/installation/move#از-docker-compose-به-docker-compose) را فقط با آنچه بیرون از سرور نگه می‌دارید دنبال کنید.

### تمرین با پشتیبان‌های Enterprise Edition

روی یک نصب staging تمرین کنید، هرگز روی نصب عملیاتی: بازیابی داده‌های نصبی را که روی آن اجرا می‌شود جایگزین می‌کند. نصب staging پشتیبان را از فضای ذخیره‌سازی جداگانهٔ خودش بازیابی می‌کند، پس تنظیمات پشتیبان‌گیری خودش را نگه می‌دارد و هرگز در فضای ذخیره‌سازی نصب عملیاتی شما پشتیبان نمی‌گیرد. میان تمرین‌ها، [تمرین بازیابی](/docs/installation/backups#تمرینهای-بازیابی) هفتگی تازه‌ترین پشتیبان را در پایگاه‌های دادهٔ موقتی کنار پایگاه‌های دادهٔ در حال کار بازیابی می‌کند، و راه‌اندازی سرور نشان می‌دهد آخرین بار کی یکی از آن‌ها موفق شد.

:::steps
#### یک پشتیبان را در فضای ذخیره‌سازی جداگانه‌ای کپی کنید

یک پشتیبان را روی نصب عملیاتی انتخاب کنید، مثلاً جدیدترین را در **تنظیمات ← نسخه‌های پشتیبان**، و پوشه‌اش را، یعنی `oneuptime/backups/<backup>/` با هر چه در آن است، از مقصدتان به باکت یا کانتینری که برای هیچ کار دیگری استفاده نمی‌شود، در همان مسیر کپی کنید. آن‌گاه نصب staging آنجا می‌خواند و می‌نویسد، هرگز در پشتیبان‌های نصب عملیاتی شما.

#### یک OneUptime برای staging نصب کنید

Enterprise Edition را روی سرور یا خوشه‌ای دیگر نصب کنید، با همان نسخه‌ای که پشتیبان را ساخته یا نسخه‌ای جدیدتر، و با `ENCRYPTION_SECRET` نصب عملیاتی ([انتقال OneUptime](/docs/installation/move) را ببینید). بازیابی به پروانه نیاز ندارد، پس یک نصب تازه در دوره آزمایشی‌اش هم بازیابی می‌کند.

#### پشتیبان را روی staging بازیابی کنید

در **تنظیمات ← نسخه‌های پشتیبان** روی staging، باکت جداگانه‌اش را به‌عنوان مقصد راه‌اندازی کنید. پشتیبان آنجا فهرست می‌شود: آن را همان‌طور که [بازیابی یک نسخهٔ پشتیبان](/docs/installation/backups#بازیابی-یک-نسخهٔ-پشتیبان) می‌گوید بازیابی کنید، و ببینید چقدر طول می‌کشد.

#### نصب staging را بررسی و سپس حذف کنید

با حسابی از نصب عملیاتی وارد شوید، مانیتورهایتان را پیدا کنید و **سلامت OneUptime** را باز کنید: هیچ یافته **کلید رمزنگاری** در آن نیست. بازیابی، تنظیمات پشتیبان‌گیری خودِ staging را نگه داشت، پس staging هرگز در فضای ذخیره‌سازی نصب عملیاتی شما پشتیبان نگرفت. نصب را حذف کنید، و باکتش را پاک کنید.
:::

### تمرین در Kubernetes

- **PostgreSQL داخلی:** یک دامپ را در پایگاه داده تازه‌ای کنار پایگاه داده OneUptime، که به کار ادامه می‌دهد، بازیابی کنید: گام‌های ۲ و ۳ [بازیابی PostgreSQL داخلی از یک دامپ](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-built-in-postgresql-from-a-dump) را اجرا کنید، ردیف‌ها را بررسی کنید، سپس پایگاه داده تازه را حذف کنید.
- **CloudNativePG:** یک اسنپ‌شات ولوم را در خوشه جداگانه‌ای، کنار خوشه OneUptime، بازیابی کنید: گام‌های ۱ و ۲ [بازیابی خوشه CloudNativePG از یک اسنپ‌شات ولوم](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-cloudnativepg-cluster-from-a-volume-snapshot) را اجرا کنید، داده‌هایش را با داده‌های OneUptime مقایسه کنید، سپس آن خوشه را حذف کنید: `kubectl delete cluster <release>-postgresql-check -n <namespace>`.

## این‌ها را بیرون از سرور نگه دارید

کپی‌ای که روی دیسک خود سرور است همراه آن دیسک از دست می‌رود. این‌ها را جای دیگری نگه دارید، مانند منطقه‌ای دیگر یا حساب ابری دیگری:

- **پشتیبان‌ها.** در Docker Compose، `BACKUP_OFFSITE_DESTINATION` هر کدام را به بیرون از سرور کپی می‌کند: [پشتیبان‌ها را به بیرون از سرور کپی کنید](/docs/installation/docker-compose#پشتیبانها-را-به-بیرون-از-سرور-کپی-کنید) را ببینید. Enterprise Edition پشتیبان‌هایش را در فضای ذخیره‌سازی‌ای که انتخاب می‌کنید می‌نویسد: فضایی را انتخاب کنید که روی همان سرور یا خوشه نباشد. اسنپ‌شات‌های ابرتان را، هر جا ابرتان اجازه می‌دهد، در منطقه یا حساب دیگری نگه دارید.
- **کلیدها.** در Docker Compose، `config.env`: `BACKUP_OFFSITE_INCLUDE_CONFIG=true` آن را کنار هر پشتیبان کپی می‌کند، رمزنگاری‌شده با عبارت عبوری که جای دیگری نگه می‌دارید، مانند یک مدیر گذرواژه. کلیدی که OneUptime از یک فایل می‌خواند ([خواندن رازها از فایل‌ها](/docs/self-hosted/hardening#خواندن-رازها-از-فایلها) را ببینید) در آن کپی نیست: فایل را هم نگه دارید. در Kubernetes، مقادیر شما و Secret `<release>-secrets`: [کپی مقادیر و کلیدها](/docs/installation/move#مقادیر-و-کلیدها-را-کپی-کنید) را ببینید. بدون `ENCRYPTION_SECRET`، OneUptime روی پایگاه داده بازیابی‌شده شروع نمی‌شود.
- **مقصد پشتیبان‌ها.** در Enterprise Edition، باکت، منطقه یا نقطه پایانی آن، و کلیدی که اجازه خواندنش را دارد. OneUptime این‌ها را در همان پایگاه داده‌ای نگه می‌دارد که پشتیبان‌ها بازیابی می‌کنند، پس یک نصب تازه برای پیدا کردن پشتیبان‌ها آن‌ها را از جای دیگری لازم دارد.
- **پروانه.** کلید پروانه‌تان را نگه دارید: پایگاه داده بازیابی‌شده پروانه‌اش را برمی‌گرداند، و یک پایگاه داده تازه و خالی برای فعال‌سازی به کلید نیاز دارد. توکن پروانه آفلاین فقط روی نصبی کار می‌کند که برای آن صادر شده است. [پروانه](/docs/self-hosted/enterprise#پروانه) را ببینید.

### Offline Enterprise license continuity during DR

An Enterprise installation's `instanceId` lives in PostgreSQL (`GlobalConfig`), and every signed offline license token is bound to that `instanceId`:

- Cold restore (PostgreSQL backup or snapshot): restoring PostgreSQL onto a replacement server or cluster restores the original `instanceId`. The production offline license token (whether restored in PostgreSQL or mounted via `enterpriseLicense.offlineToken.existingSecret` / `ENTERPRISE_LICENSE_TOKEN_FILE`) stays valid immediately after restore.
- Warm standby (separate empty PostgreSQL database): a standby initialized from scratch generates a different `instanceId`. Give a warm standby its own offline token if it runs before failover, or point it at a replicated/restored copy of production PostgreSQL so it inherits production's `instanceId` on promotion.
- See [Declarative GitOps offline licensing](/docs/self-hosted/enterprise#declarative-gitops-offline-licensing) for Kubernetes Secret rotation and non-production tokens.

## چه وقت VALKEY_APPEND_ONLY را روشن کنید

به‌ندرت، و فقط جایی که یک Valkey اجرا می‌شود: در Kubernetes، یا در Docker Compose با `ha` در `COMPOSE_PROFILES`. بدون آن، این تنظیم هیچ کاری نمی‌کند. Valkey کش OneUptime و شمارنده‌ها و قفل‌های کوتاه‌عمر را نگه می‌دارد. در حالت پیش‌فرض چیزی روی دیسک نگه نمی‌دارد، پس راه‌اندازی دوبارهٔ آن، به‌دلیل راه‌اندازی دوبارهٔ سرور، به‌روزرسانی ایمیج آن یا از کار افتادن، آن را خالی می‌کند و OneUptime به‌مرور دوباره پرش می‌کند. کارهایی که منتظر اجرا هستند در PostgreSQL قرار دارند، پس هیچ‌کدام از بین نمی‌رود.

آن را روشن کنید تا شمارنده‌ها، مانند شمارنده‌های محدودیت نرخ، پس از راه‌اندازی دوباره باقی بمانند. در Docker Compose، آن را در `config.env` تنظیم کنید و سپس `npm start` را اجرا کنید:

```bash title="config.env"
VALKEY_APPEND_ONLY=yes
```

Valkey در این حالت یک فایل فقط‌افزودنی در volume خود می‌نویسد، حداکثر با یک ثانیه تأخیر، که تا حدود `VALKEY_MAX_MEMORY` فضای دیسک می‌گیرد، و برای نسخه‌ای که هنگام بازنویسی فایل می‌سازد حافظه مصرف می‌کند. در Kubernetes، `valkey.master.persistence.enabled: true` همین کار را می‌کند.

وقتی Valkey نمی‌تواند فایلش را بنویسد، **سلامت OneUptime** یافته **ذخیره‌سازی پایدار Valkey** (`valkey-persistence-failed`) را نشان می‌دهد.

## گام‌های بعدی

:::cards
- [پشتیبان‌گیری و بازیابی](/docs/installation/docker-compose#پشتیبانگیری-و-بازیابی): `npm run backup` و `npm run restore` در Docker Compose.
- [پشتیبان‌گیری](/docs/installation/backups): پشتیبان‌گیری Enterprise Edition، طبق زمان‌بندی، در فضای ذخیره‌سازی متعلق به خودتان.
- [انتقال OneUptime](/docs/installation/move): یک نصب را روی سرور یا خوشه‌ای تازه بازیابی کنید.
:::
