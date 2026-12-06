# تعیین اندازه و برنامه‌ریزی ظرفیت

CPU، حافظه و دیسک را برای یک OneUptime خودمیزبان روی Kubernetes با [چارت Helm](https://artifacthub.io/packages/helm/oneuptime/oneuptime) برنامه‌ریزی کنید. اندازهٔ سه ذخیره‌گاه داده – **ClickHouse**، **PostgreSQL** و **Valkey** – و برنامه را جداگانه تعیین کنید، از یکی از سطح‌های پایین شروع کنید و وقتی اعداد واقعی دارید آن را تنظیم کنید.

> [!IMPORTANT]
> The chart's defaults are not production sizing. Without a `scale` profile, the services it runs request **little CPU and memory**, about 2 CPUs and 4 GiB in all, and PostgreSQL and ClickHouse get no memory limit and small **25 Gi** volumes, so that the chart installs on any cluster. For anything beyond a trial, set the `scale` profile and the volumes the [starting tiers](#starting-tiers) give for your telemetry.

به‌جای آن از نصب Docker Compose روی یک سرور استفاده می‌کنید؟ اندازه‌گذاری آن ساده‌تر است: [نیازمندی‌ها](/docs/installation/docker-compose#نیازمندیها) را ببینید (۱۶ گیگابایت حافظه، ۸ هسته و ۴۰۰ گیگابایت دیسک توصیه می‌شود).

:::cards
- [آنچه هر ذخیره‌گاه داده را بزرگ می‌کند](#آنچه-هر-ذخیرهگاه-داده-را-بزرگ-میکند): سه ذخیره‌گاه که با سه چیز متفاوت بزرگ می‌شوند.
- [Starting tiers](#starting-tiers): The `scale` profile and volumes for your telemetry.
- [دسترس‌پذیری بالا](#دسترسپذیری-بالا): رونوشت‌ها و جابه‌جایی هنگام خرابی برای هر ذخیره‌گاه.
- [مدت نگهداری](#مدت-نگهداری-و-اثر-آن-بر-فضای-ذخیرهسازی): تنظیمی که دیسک شما را چند برابر می‌کند.
:::

## اندازهٔ نصب خود را تعیین کنید

:::steps
1. دریابید چه مقدار تله‌متری می‌فرستید: چند گیگابایت لاگ، متریک و ردیابی در روز. اگر می‌توانید، آن را روی یک نصب کوچک اندازه بگیرید.
2. تصمیم بگیرید آن را چند روز نگه دارید. مدت نگهداری دیسک ClickHouse را چند برابر می‌کند ([مدت نگهداری](#مدت-نگهداری-و-اثر-آن-بر-فضای-ذخیرهسازی) را ببینید).
3. دیسک ClickHouse را با [فرمول ذخیره‌سازی](#فرمول-ذخیرهسازی) حساب کنید، سپس دیسک PostgreSQL و Valkey را از بخش‌های خودشان.
4. Find your telemetry and retention in the [starting tiers](#starting-tiers), and set the `scale` profile and the volumes it gives in your Helm values.
5. [دسترس‌پذیری بالا](#دسترسپذیری-بالا) را برای ذخیره‌گاه‌هایی که به آن نیاز دارند روشن کنید، سپس مصرف واقعی را زیر نظر بگیرید و تنظیم کنید.
:::

## آنچه هر ذخیره‌گاه داده را بزرگ می‌کند

OneUptime در محیط عملیاتی به سه ذخیره‌گاه داده نیاز دارد. هر کدام با چیز متفاوتی بزرگ می‌شود، پس اندازهٔ آن‌ها را مستقل از هم تعیین کنید.

```mermaid title="هر ذخیره‌گاه داده با چه چیزی بزرگ می‌شود"
flowchart TB
    Tel["لاگ‌ها،<br/>متریک‌ها،<br/>ردیابی‌ها"] -->|"نرخ دریافت ×<br/>مدت نگهداری"| CH[("ClickHouse")]
    State["مانیتورها،<br/>رخدادها، کاربران"] -->|"تعداد موجودیت‌ها<br/>و تاریخچه"| PG[("PostgreSQL")]
    Work["صف‌ها، کش،<br/>نشست‌ها"] -->|"عمق صف"| VK[("Valkey")]
```

| ذخیره‌گاه داده | چه چیزی را نگه می‌دارد | چه چیزی اندازه‌اش را تعیین می‌کند |
| --- | --- | --- |
| **ClickHouse** | همهٔ تله‌متری – لاگ‌ها، متریک‌ها، ردیابی‌ها، استثناها، پروفایل‌ها | تله‌متری: **نرخ دریافت × مدت نگهداری**. این حدود ۹۵٪ فضای ذخیره‌سازی شما و بزرگ‌ترین هزینه است. |
| **PostgreSQL** | پیکربندی و وضعیت – مانیتورها، رخدادها، هشدارها، کاربران، تیم‌ها، پروژه‌ها، گردش‌کارها، صفحه‌های وضعیت، داشبوردها | **تعداد موجودیت‌ها و تاریخچه**، نه حجم تله‌متری. آهسته بزرگ می‌شود. |
| **Valkey** | کش، صف‌های کار و نشست‌ها | **عمق صف و نشست‌های فعال**. وابسته به حافظه و کم‌حجم. منبع حقیقت نیست. |

OneUptime never needs object storage (S3, MinIO) to run. With the Helm chart, ClickHouse can keep older telemetry in an S3, GCS or Azure bucket of yours, as its cold tier: see [S3 / GCS / Azure Cold Tiering](https://github.com/OneUptime/oneuptime/blob/main/HelmChart/Public/oneuptime/docs/databases.md#s3--gcs--azure-cold-tiering). Object-store backups need a bucket too: the Barman Cloud plugin for CloudNativePG, or [clickhouse-backup](https://github.com/Altinity/clickhouse-backup) for ClickHouse. The chart's own CloudNativePG backup (`postgresOperator.cnpg.backup`) takes volume snapshots and needs no object store. CloudNativePG never deletes old snapshots: prune them yourself, or they keep growing.

## ClickHouse – بزرگ‌ترین عامل

تقریباً همهٔ فضای ذخیره‌سازی و بخش بزرگی از حافظهٔ شما صرف ClickHouse می‌شود، چون هر خط لاگ، هر نقطهٔ متریک، هر span ردیابی و هر استثنا آنجا نگه داشته می‌شود.

### فرمول ذخیره‌سازی

```text
ClickHouse disk ≈ (daily raw telemetry GB ÷ compression) × (retention days + 1) × replicas × 1.3 (headroom)
```

The day more is on disk before each midnight's deletion (see [Retention](#retention-and-how-it-affects-storage)). Compression depends on the signal; the [starting tiers](#starting-tiers) take 3, a mix of logs and metrics:

| سیگنال | فشرده‌سازی معمول | چه چیزی آن را تغییر می‌دهد |
| --- | --- | --- |
| لاگ‌ها | حدود ۵:۱ | لاگ‌ها خوب فشرده می‌شوند. |
| متریک‌ها | حدود ۲:۱ | **کاردینالیتی** بالای برچسب‌ها دیسک و حافظه را سریع‌تر از حجم خام بزرگ می‌کند. کاردینالیتی برچسب‌ها را پایین نگه دارید. |
| ردیابی‌ها | میان این دو | ویژگی‌های spanی که می‌فرستید. |

### نمونهٔ محاسبه

ناوگانی از **۱۰ خوشه**، که هر کدام حدود ۱۰ گره و ۱۰۰ پاد دارد که در سطح INFO لاگ می‌نویسند، تقریباً **۵۰ تا ۱۵۰ گیگابایت لاگ خام برای هر خوشه در ۳۰ روز** تولید می‌کند (حدود ۱٫۷ تا ۵ گیگابایت در روز برای هر خوشه). برای کل ناوگان، با افزودن متریک‌ها و ردیابی‌ها و پس از فشرده‌سازی، تقریباً **۵ تا ۱۵ گیگابایت تله‌متری فشرده در روز** در نظر بگیرید.

| مدت نگهداری | یک رونوشت | ۲ رونوشت + ۳۰٪ حاشیه |
| --- | --- | --- |
| ۳۰ روز | ~۱۵۰ تا ۴۵۰ GB | **~۰٫۴ تا ۱٫۲ TB** |
| ۹۰ روز | ~۰٫۴۵ تا ۱٫۳۵ TB | **~۱٫۲ تا ۳٫۵ TB** |

فضای ذخیره‌سازی **به‌طور خطی با مدت نگهداری** بزرگ می‌شود: یک بازهٔ ۹۰ روزه حدود سه برابر یک بازهٔ ۳۰ روزه هزینه دارد.

وقتی سرور اجرا شد، **Admin Dashboard ← سلامت OneUptime ← ظرفیت** نشان می‌دهد دیسک ClickHouse چقدر پر است، ۳۰ روز گذشته‌اش، و کی پر می‌شود، و مدیران ارشد در ۸۰٪، یا وقتی پیش‌بینی شود که ظرف ۱۴ روز پر می‌شود، و دوباره در ۹۰٪ ایمیل می‌گیرند. [دیسک ClickHouse](/docs/self-hosted/clickhouse-disk) را ببینید.

### حافظه و نوع دیسک

- **از NVMe یا SSD استفاده کنید.** تله‌متری پرنوشتن است و خواندن‌های تجمیعی به‌صورت انفجاری دارد؛ ClickHouse روی دیسک‌های چرخان به زحمت می‌افتد.
- **به ClickHouse حافظهٔ فراوان بدهید.** پرس‌وجوهای تجمیعی حافظهٔ زیادی می‌خواهند. به‌عنوان قاعدهٔ سرانگشتی، حافظه را برابر ۲۵ تا ۵۰٪ دادهٔ فشردهٔ *داغ* (اخیراً پرس‌وجوشده) در نظر بگیرید، با کف عملی ۱۶ گیگابایت برای هر ناوگان عملیاتی واقعی.
- **کاردینالیتی متریک‌ها را مهار کنید.** این بزرگ‌ترین اهرم منفرد بر حافظه و دیسک ClickHouse است. جایی که متریک‌ها را گردآوری می‌کنید، قراردادهای برچسب با کاردینالیتی پایین را اجرا کنید و تعداد سری‌های فعال را زیر نظر بگیرید.

## PostgreSQL – پیکربندی و وضعیت

PostgreSQL پیکربندی و وضعیت عملیاتی شما را نگه می‌دارد، نه تله‌متری را، پس آهسته بزرگ می‌شود و کنار ClickHouse کوچک می‌ماند. حتی استقرارهای بزرگ معمولاً در حد چند ده گیگابایت هستند. حجم پیش‌فرض **25 Gi** برای نصب‌های کوچک کافی است؛ برای نصب‌های بزرگ‌تر ۵۰ تا ۱۰۰ گیگابایت با حاشیه‌ای برای تاریخچهٔ رخدادها و هشدارها در نظر بگیرید.

حوادث و هشدارهای برطرف‌شده تا وقتی هر پروژه برگزیند چه مدت نگهشان دارد می‌مانند. برای پایبند کردن همهٔ پروژه‌ها به یک محدودیت، **حداکثر مدت نگهداری** را زیر **Admin Dashboard** > **تنظیمات** > **سرور** > **نگهداری داده** تنظیم کنید: [محدودیتی برای کل سرور](/docs/incidents/settings#محدودیتی-برای-کل-سرور) را ببینید.

با رونوشت‌های زیاد از برنامه، workerها و پراب‌ها، اتصال‌های پایگاه داده ممکن است پیش از فضای ذخیره‌سازی تمام شوند. هر پاد به‌طور پیش‌فرض تا ۵۰ اتصال باز می‌کند و PostgreSQL همراه چارت ۵۰۰ اتصال را مجاز می‌داند. چارت دقیقاً برای همین یک تجمیع‌کنندهٔ اتصال اختیاری به نام **PgBouncer** (`pgbouncer.enabled`) دارد: آن را برای استقرارهایی با رونوشت‌های زیاد روشن کنید.

## Valkey – کش، صف‌ها و نشست‌ها

لایهٔ کش [Valkey](https://valkey.io)، انشعاب دارای پروانهٔ BSD از Redis 7.2، را به‌عنوان کش، صف کار و ذخیره‌گاه نشست اجرا می‌کند. هر سروری با پروتکل Redis می‌تواند جایگزین آن شود و اندازه‌گذاری زیر در هر دو حالت صدق می‌کند. Valkey **وابسته به حافظه** است و ماندگاری **به‌طور پیش‌فرض خاموش** است: منبع حقیقت نیست و می‌توان آن را از نو ساخت. اندازهٔ آن را بر پایهٔ عمق صف و نشست‌های هم‌زمان تعیین کنید؛ ۲ تا ۸ گیگابایت حافظه برای بیشتر استقرارها کافی است. چارت به آن محدودیت حافظهٔ ۴ Gi می‌دهد و داده‌هایش را به ۷۵٪ آن، یعنی ۳ GiB (`valkey.maxmemory`)، محدود می‌کند و در این حد نوشتن را رد می‌کند. سیاست بیرون‌رانی آن `noeviction` است، پس اگر صف‌ها زیر بار پیوسته انباشته شوند حافظهٔ آن را زیر نظر بگیرید. با پروفایل `scale` از `medium` به بالا، نصب تازه یک Valkey دوم هم فقط برای صف‌ها اجرا می‌کند (`valkey.queue`) که روی یک ولوم نگه داشته می‌شود تا راه‌اندازی دوباره کار در صف را از دست ندهد. همان منابع کش را می‌گیرد مگر اینکه منابع خودش را تعیین کنید، و `valkey.queue.enabled` تعیین می‌کند که اجرا شود یا نه.

## توان پردازشی برنامه

افزون بر ذخیره‌گاه‌های داده، اندازهٔ بارهای کاری بی‌حالت را هم تعیین کنید. تا وقتی `resources` آن‌ها را تنظیم نکنید، هر کدام با **درخواست‌های کوچک و یک محدودیت حافظه** اجرا می‌شود: 4 Gi برای برنامه و هر پراب، 3 Gi برای workerها و telemetry writer، و 2 Gi برای درگاه ورودی، بدون محدودیت CPU. هر چه در `resources` یک بار کاری تنظیم کنید جای همهٔ این‌ها را می‌گیرد، پس درخواست‌ها و محدودیتش را با هم تنظیم کنید. هر کدام با یک رونوشت اجرا می‌شود، جز telemetry writer که دو رونوشت دارد.

| بار کاری | کلید values | با چه چیزی بزرگ می‌شود |
| --- | --- | --- |
| برنامه: داشبورد، API و دریافت | `app` | کاربران، فراخوانی‌های API و تله‌متری ورودی |
| workerها، وقتی از برنامه جدا شده‌اند | `worker` | تله‌متری و پردازش کارهای پس‌زمینه |
| پراب‌ها | `probes` | تعداد مانیتورهای فعال |
| درگاه ورودی | `nginx` | حجم درخواست‌ها |
| telemetry writer، وقتی روشن است | `telemetryWriter` | نه با بار: هر درج تله‌متری را به‌صورت دسته‌ای در ClickHouse می‌نویسد، پس اندازه‌اش بر پایهٔ ظرفیت ClickHouse تعیین می‌شود |

هر کدام با Node.js اجرا می‌شود که اندازهٔ heap خود را بر پایهٔ محدودیت حافظهٔ کانتینرش (`resources.limits.memory`) تعیین می‌کند: ۷۵٪ محدودیت، دست‌کم ۲۵۶ MB و حداکثر ۸۰۹۶ MB. بدون محدودیت، heap می‌تواند تا ۸۰۹۶ MB بزرگ شود. باقی محدودیت برای حافظه‌ای است که Node.js بیرون از heap خود به کار می‌برد. برای اینکه اندازهٔ heap را خودتان انتخاب کنید، `NODE_OPTIONS` را روی `--max-old-space-size=` و پس از آن اندازه‌ای بر حسب MB تنظیم کنید، در `extraEnv` سرویس (با Docker Compose، در `environment` سرویس در یک فایل override). این مقدار بر اندازه‌ای که محدودیت می‌دهد مقدم است.

چارت **KEDA** را همراه دارد تا برنامه، workerها، پراب‌ها و Runner سراسری بتوانند بر پایهٔ عقب‌ماندگی صف خود مقیاس بگیرند. `keda.enabled` را همراه `keda.enabled` خود هر سرویس روشن کنید (برای نمونه `app.keda.enabled`). با پروفایل `scale`، `keda.enabled` به‌تنهایی برای workerها، workerهای بحرانی، telemetry writer و لایهٔ دریافتی که پروفایل اجرا می‌کند کافی است: `keda.enabled` خود آن‌ها از ابتدا تنظیم نشده است و `false` هر کدام را بیرون از KEDA نگه می‌دارد. روی خوشه‌ای که هنوز KEDA ندارد، همان نصب آن را هم می‌آورد: [راهنمای KEDA](https://github.com/OneUptime/oneuptime/blob/main/HelmChart/Docs/Keda.md) چارت را ببینید. سرویس‌هایی که KEDA آن‌ها را مدیریت نمی‌کند می‌توانند به‌جای آن از مقیاس‌دهندهٔ خودکار مبتنی بر CPU یا حافظه (`autoscaling`) استفاده کنند.

لازم نیست برای رونوشت‌های برنامه نشست‌های چسبنده (sticky sessions) راه‌اندازی کنید. یک صفحه به‌روزرسانی‌های زندهٔ خود را به‌صورت یک WebSocket باز می‌کند: یک درخواست، که پس از آن اتصال نزد پاد برنامه‌ای می‌ماند که به آن پاسخ داده است. در شبکه‌ای که WebSocketها را مسدود می‌کند، مرورگر به HTTP long-polling روی می‌آورد که همهٔ درخواست‌هایش باید به همان پاد برنامه برسند، و درگاه ورودی آن‌ها را روی یک پاد نگه می‌دارد: پاسخ درگاه به نخستین درخواست کوکی `oneuptime_realtime_route` را تنظیم می‌کند که پاد برنامهٔ پاسخ‌دهنده را مشخص می‌کند، و درخواست‌های بعدی صفحه تا زمانی که آن پاد در حال اجراست به همان پاد می‌روند. این کار از راه مخزن‌های اتصال درگاه به برنامه انجام می‌شود: با `nginx.upstreamKeepalive.enabled: false`، درگاه هر درخواست را به هر پاد برنامه‌ای می‌فرستد و long-polling فقط با یک رونوشت برنامه کار می‌کند. اگر ingress controller خودتان به‌جای درگاه درخواست‌ها را به برنامه می‌فرستد (`nginx.enabled: false`)، در آن‌جا برای `/realtime` وابستگی مبتنی بر کوکی (cookie affinity) تنظیم کنید.

## اجرای مانیتورهای زیاد

هر worker از هر پراب، مانیتورهایی را که نوبت بررسی‌شان رسیده دسته‌دسته از پادهای برنامه می‌خواهد، و هر مانیتوری که نوبتش رسیده دقیقاً به یکی از آن‌ها داده می‌شود. همهٔ مانیتورهایی که هر دقیقه بررسی می‌شوند در آغاز هر دقیقه با هم نوبتشان می‌رسد، پس آنچه اهمیت دارد این است که مانیتورهای یک دقیقهٔ کامل با چه سرعتی پخش می‌شوند. اعداد زیر با ۳۹٬۷۰۰ مانیتور (۲۸٬۲۰۰ مانیتور با بررسی هر دقیقه و ۱۱٬۵۰۰ مانیتور با بررسی هر پنج دقیقه) روی یک پراب با ۲۰ رونوشت اندازه‌گیری شده‌اند، در حالی که هر دستور پایگاه داده ۵۰ یا ۱۰۰ میلی‌ثانیه کندتر از یک ماشین بیکار اجرا می‌شد، همانند یک پایگاه دادهٔ پرمشغله.

### مانیتورها را در دسته‌های بزرگ‌تر پخش کنید

حد دریافت هر پراب را (در چارت Helm کلید `monitorFetchLimit` و در جاهای دیگر `PROBE_MONITOR_FETCH_LIMIT`) از ۱۰ به ۵۰ برسانید. آن‌گاه هر درخواست با تقریباً همان هزینه پنج برابر مانیتور پخش می‌کند. با سه پاد برنامه و دستورهایی که ۵۰ میلی‌ثانیه کندتر بودند، ۲۸٬۲۰۰ مانیتورِ هر دقیقه در ۱۹ ثانیه پخش شدند، در برابر ۴۴ ثانیه با حد ۱۰، و ۳۹٬۷۰۰ مانیتوری که هر پنج دقیقه نوبتشان می‌رسد در ۱۹ ثانیه، در برابر ۵۷ ثانیه. آن‌گاه هر رونوشت پراب تا «تعداد workerها × حد دریافت» بررسی را هم‌زمان اجرا می‌کند، یعنی ۱۵۰ بررسی با ۳ worker: حافظهٔ لازم را به آن بدهید، یا رونوشت اضافه کنید.

```yaml
probes:
  one:
    monitoringWorkers: 3
    monitorFetchLimit: 50
```

### حد زمان‌بندی را روی مقدار پیش‌فرض نگه دارید

`PROBE_SCHEDULING_MAX_CONCURRENT_REQUESTS` (`app.probeSchedulingMaxConcurrentRequests`) تعداد درخواست‌های پراب است که هر پاد برنامه هم‌زمان اجرا می‌کند: یک‌پنجم مخزن اتصال پایگاه دادهٔ آن پاد، یعنی ۱۰ از ۵۰. هر پاد حد خودش را دارد، پس هر پاد برنامه‌ای که اضافه می‌کنید حد خودش را هم می‌آورد. وقتی نوبت هر ۳۹٬۷۰۰ مانیتور با هم رسیده بود و دستورها ۱۰۰ میلی‌ثانیه کندتر بودند، یک پراب از یک پاد برنامه ۳۱۳ مانیتور در ثانیه گرفت، از سه پاد ۶۵۹ و از شش پاد ۷۶۳، و بالا بردن حد به ۲۰، ۷٪ بیشتر داد. یک پراب تنها می‌تواند همهٔ جایگاه‌های یک پاد را به کار بگیرد و پراب‌هایی که با هم رقابت می‌کنند آن‌ها را منصفانه میان خود تقسیم می‌کنند. اجراهای Test Monitor دو جایگاه از آنِ خود دارند، پس هر قدر هم مانیتورها شلوغ باشند، یک آزمایش در همان تیک ده‌ثانیه‌ای پراب به آن می‌رسد. حد را تنها وقتی بالا ببرید که درخواست‌های پراب پیوسته منتظر جایگاه بمانند در حالی که پایگاه داده هنوز جا دارد، و مخزن اتصال پایگاه دادهٔ پاد را هم همراه آن بالا ببرید.

### یک پراب یا چند پراب

هر مانیتور را روی پراب‌هایی بگذارید که باید از آن‌ها بررسی شود. هر مانیتوری که نوبتش رسیده به یک رونوشت از پراب خودش داده می‌شود، هر قدر هم رونوشت هم‌زمان درخواست بدهند، پس یک پراب با رونوشت‌های زیاد به همان خوبیِ پراب‌های زیاد از پس کار برمی‌آید. وقتی مانیتورها دیر می‌شوند و هیچ درخواستی منتظر جایگاه نیست، کمبود از پراب‌هاست: رونوشت اضافه کنید، یا بگذارید KEDA هر پراب را بر پایهٔ مانیتورهایی که نوبتشان رسیده مقیاس دهد.

### بر پایهٔ آنچه پراب‌ها منتظرش هستند مقیاس دهید

نشانی `/metrics/probe-scheduling` روی پورت برنامه، دید همهٔ پادهای برنامه از دقیقهٔ گذشته را جمع می‌زند. پادهای برنامه را با KEDA بر پایهٔ `queueDepth` آن، در کنار CPU و حافظه، مقیاس دهید و وقتی مانیتورها دیر پخش می‌شوند هشدار بگیرید:

```yaml
keda:
  enabled: true
app:
  keda:
    enabled: true
    probeSchedulingQueueDepthThreshold: 5
```

| فیلد | معنای آن |
| --- | --- |
| `queueDepth` | درخواست‌های پراب که همین حالا روی همهٔ پادهای برنامه منتظر جایگاه‌اند. چند دقیقه بالای ۰: پاد برنامه اضافه کنید. |
| `slotWaitP95Ms` | مدتی که درخواست‌ها روی شلوغ‌ترین پاد برنامه منتظر جایگاه ماندند. |
| `refusalsPerMinute` | درخواست‌های پراب که پاسخ «مشغول» گرفتند. |
| `reconnectsAskedPerMinute` | پاسخ‌هایی که از اتصال یک پراب خواستند دوباره وصل شود تا درخواست بعدی‌اش بتواند به پاد دیگری از برنامه برود: تا وقتی یک پاد برنامه عقب است، چند تا در ثانیه. چند دقیقه بالای ۰: پاد برنامه اضافه کنید. |
| `dispatchLagP95Seconds` | تأخیر پخش مانیتورها، از لحظه‌ای که بازه‌شان نوبت بررسی‌شان را رساند. نزدیک به کوتاه‌ترین بازهٔ شما در حالی که هیچ درخواستی منتظر نیست: رونوشت پراب اضافه کنید. |
| `monitorsLateByAnIntervalPerMinute` | مانیتورهایی که یک بازهٔ کامل دیرتر پخش شدند: بررسی‌هایی که از دست رفتند. |
| `monitorTestWaitP95Seconds` | مدتی که اجراهای Test Monitor منتظر یک پراب ماندند. |

## سطح‌های آغازین

Find the telemetry you send a day and how long you keep it, then set the row's `scale` profile and volumes in your Helm values. A volume marked "the profile's" is the one the profile gives a new install; set the others yourself, as `clickhouse.persistence.size` and `postgresql.primary.persistence.size`. The Helm chart's [sizing page](https://github.com/OneUptime/oneuptime/blob/main/HelmChart/Public/oneuptime/docs/sizing.md) has the same table, with everything each profile runs.

| Telemetry a day, before compression | Kept for | `scale` | ClickHouse volume | PostgreSQL volume | Pods request, at least | Docker Compose |
| --- | --- | --- | --- | --- | --- | --- |
| Up to 7 GB | 15 days | `small` | 50Gi, the profile's | 25Gi, the profile's | 1.9 CPUs, 3.9 GiB | `docker-compose.yml` |
| Up to 7 GB | 30 days | `small` | 100Gi | 25Gi, the profile's | 1.9 CPUs, 3.9 GiB | `docker-compose.yml` |
| Up to 30 GB | 15 days | `medium` | 200Gi, the profile's | 100Gi, the profile's | 10.2 CPUs, 20.8 GiB | `docker-compose.yml` and `docker-compose.scale.yml` |
| Up to 30 GB | 30 days | `medium` | 400Gi | 100Gi, the profile's | 10.2 CPUs, 20.8 GiB | `docker-compose.yml` and `docker-compose.scale.yml` |
| Up to 30 GB | 90 days | `medium` | 1200Gi | 100Gi, the profile's | 10.2 CPUs, 20.8 GiB | `docker-compose.yml` and `docker-compose.scale.yml` |
| Up to 100 GB | 30 days | `large` | 1Ti on each of 2 shards, the profile's | 500Gi, the profile's | 45.3 CPUs, 147.3 GiB | None |
| Up to 100 GB | 90 days | `large` | 2Ti on each of 2 shards | 500Gi, the profile's | 45.3 CPUs, 147.3 GiB | None |
| Up to 400 GB | 90 days | `petabyte` | 4Ti on each of 4 shards, the profile's | 2Ti, the profile's | 121.0 CPUs, 380.0 GiB | None |

ClickHouse's volumes come from the [storage formula](#storage-formula), not from a measured install: watch your own disk and adjust, as [Measure before you commit](#measure-before-you-commit) says. The `large` and `petabyte` rows need `highAvailability: true` on a new install: it runs ClickHouse on the Altinity operator, with the profile's shards and two replicas of each. Their volumes are each replica's, set as `clickhouseOperator.altinity.persistence.size`, and PostgreSQL's as `postgresOperator.cnpg.persistence.size`.

The requests are what OneUptime's pods and the built-in databases request at their fewest pods, before autoscaling adds any. With `highAvailability`, the operators run the databases in more pods, each requesting its own: three PostgreSQL instances, two replicas of each ClickHouse shard, and three ClickHouse Keeper nodes. Docker Compose runs everything on one server, so it goes up to `medium`, with the files the row names (see [Docker Compose](/docs/installation/docker-compose)).

A profile sizes new volumes only. For an install that has its volumes, set the bigger size and run `helm upgrade`: the chart grows each volume in place, where its storage class allows.

این سطح‌ها اندازهٔ بک‌اند OneUptime را تعیین می‌کنند. عاملی که روی هر خوشهٔ پایش‌شده نصب می‌کنید در صفحهٔ [عامل Kubernetes](/docs/telemetry/kubernetes-agent) شرح داده شده است، که نشان می‌دهد چگونه حجم داده‌ای را که می‌فرستد کم کنید.

## دسترس‌پذیری بالا

ذخیره‌گاه‌های دادهٔ داخلی چارت به‌طور پیش‌فرض، زیر هر پروفایل `scale`، به‌صورت **نمونه‌های تکی** اجرا می‌شوند. در یک نصب تازه، `highAvailability: true` با یک تنظیم PostgreSQL و ClickHouse را دسترس‌پذیر بالا می‌کند:

| ذخیره‌گاه داده | برای دسترس‌پذیری بالا |
| --- | --- |
| **PostgreSQL** | `highAvailability: true` آن را روی اپراتور همراه [CloudNativePG](https://cloudnative-pg.io) (`postgresOperator.cnpg.enabled`) با **۳ نمونه** (`postgresOperator.cnpg.instances`) اجرا می‌کند: یک نمونهٔ اصلی و دو نمونهٔ آمادهٔ داغ، با جابه‌جایی خودکار هنگام خرابی. |
| **ClickHouse** | `highAvailability: true` آن را روی اپراتور همراه [Altinity](https://github.com/Altinity/clickhouse-operator) (`clickhouseOperator.altinity.enabled`) با **۲ رونوشت یا بیشتر برای هر شارد** (`clickhouseOperator.altinity.cluster.replicasCount`) اجرا می‌کند. ClickHouse Keeper همراه آن برای حد نصاب روی **۳ گره** اجرا می‌شود. وقتی دیسک یا حافظهٔ یک گره به حد رسید، شارد اضافه کنید (`shardsCount`). |
| **Valkey** | `highAvailability: true` به صف‌ها یک Valkey از آن خودشان، روی یک ولوم، می‌دهد، اما چارت از Valkey رونوشت نمی‌گیرد: کش یک **پاد تکی** می‌ماند. برای کشی که هنگام خرابی جابه‌جا شود، OneUptime را به یک Redis یا Valkey از آن خودتان با Sentinel (`externalValkey.sentinel`) وصل کنید، یا به نقطهٔ پایانی اصلی یک سرویس مدیریت‌شده (`externalValkey`)، نه نقطهٔ پایانی حالت خوشه‌ای. |

> [!WARNING]
> `highAvailability: true` هیچ داده‌ای را جابه‌جا نمی‌کند. در یک نصب موجود، پایگاه‌های دادهٔ تک‌نمونه‌ای همان‌جا که هستند می‌مانند، و یادداشت‌های نصب ارتقایی را چاپ می‌کنند که هر کدام را روی اپراتورش می‌برد، همان‌طور که راهنماهای چارت شرح می‌دهند – برای [PostgreSQL](https://github.com/OneUptime/oneuptime/blob/main/HelmChart/Docs/MigratePostgresStandaloneToOperator.md) و برای [ClickHouse](https://github.com/OneUptime/oneuptime/blob/main/HelmChart/Docs/MigrateClickhouseStandaloneToOperator.md). روشن کردن هر یک از این اپراتورها به دست خودتان یک پایگاه دادهٔ تازه و خالی راه می‌اندازد، پس چارت تا وقتی داده‌ها منتقل نشده‌اند آن را نمی‌پذیرد.

## مدت نگهداری و اثر آن بر فضای ذخیره‌سازی

مدت نگهداری تله‌متری یک **TTL در ClickHouse است که به روز شمرده می‌شود**. هر ویرایش مقدار پیش‌فرض پروژه را دارد، در **تنظیمات پروژه** > **تله‌متری و APM** > **نگهداری داده** (**نگهداری پیش‌فرض (روز)**)؛ وقتی چیزی تنظیم نشده باشد، ۱۵ روز است. [Enterprise Edition](/docs/self-hosted/enterprise) بازنویسی‌هایی می‌افزاید: بر پایهٔ سیگنال (لاگ‌ها، ردیابی‌ها، متریک‌ها، پروفایل‌ها)، بر پایهٔ شدت لاگ و وضعیت ردیابی، و برای هر سرویس یا منبع.

لاگ‌ها، متریک‌ها، ردیابی‌ها، استثناها و پروفایل‌ها روزبه‌روز حذف می‌شوند، در نخستین نیمه‌شب (به وقت سرور ClickHouse) پس از پایان مدت نگهداری‌شان؛ این کار ClickHouse را از بازنویسی هر روز از آن‌ها در فاصله‌های چندساعته تا زمان انقضا بی‌نیاز می‌کند. هر مدت نگهداری جداگانه پایان می‌یابد: ردیابی‌های دارای خطا که ۹۰ روز نگه داشته می‌شوند، بقیهٔ ردیابی‌های همان روز را روی دیسک نگه نمی‌دارند. درست پیش از نیمه‌شب، تا یک روز بیش از بازهٔ نگهداری هنوز روی دیسک است: اندازهٔ لاگ‌ها، متریک‌ها، ردیابی‌ها، استثناها و پروفایل‌ها را برای **روزهای نگهداری + ۱** تعیین کنید.

Because retention multiplies ClickHouse storage, decide it before you size disk. To keep older telemetry on cheaper storage, the Helm chart can move it to an S3, GCS or Azure bucket of yours as ClickHouse fills its volume: see [S3 / GCS / Azure Cold Tiering](https://github.com/OneUptime/oneuptime/blob/main/HelmChart/Public/oneuptime/docs/databases.md#s3--gcs--azure-cold-tiering). For multi-year compliance retention, extend the retention window and size ClickHouse storage, or its bucket, to match, or export to an external archive of your choosing.

## پیش از تصمیم، اندازه بگیرید

حجم تله‌متری با میزان جزئیات لاگ‌های برنامه، تعداد namespaceها، فاصلهٔ scrape و روشن بودن لاگ‌گیری DEBUG در هر جایی بسیار تغییر می‌کند. سطح‌های بالا را نقطهٔ شروع بدانید: **دست‌کم چهار هفته از محیط خود داده گردآوری کنید**، گیگابایت واقعی روزانهٔ هر سیگنال را اندازه بگیرید و سپس مدت نگهداری و فضای ذخیره‌سازی را بر پایهٔ دادهٔ واقعی تعیین کنید.

## گام‌های بعدی

:::cards
- [Docker Compose](/docs/installation/docker-compose): نیازمندی‌های نصب روی یک سرور.
- [معماری خودمیزبان](/docs/self-hosted/architecture): اجزا چگونه کنار هم قرار می‌گیرند.
- [عامل Kubernetes](/docs/telemetry/kubernetes-agent): گردآورنده‌ای که تله‌متری خوشه را می‌فرستد.
- [Enterprise Edition](/docs/self-hosted/enterprise): بازنویسی‌های مدت نگهداری و دیگر قابلیت‌های Enterprise.
:::
