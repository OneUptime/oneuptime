# پشتیبان‌گیری

از OneUptime خودمیزبان، طبق زمان‌بندی، در فضای ذخیره‌سازی متعلق به خودتان پشتیبان بگیرید و آن را از Admin Dashboard بازیابی کنید. هر نسخهٔ پشتیبان شامل PostgreSQL است، با پروژه‌ها، مانیتورها، رخدادها، صفحه‌های وضعیت و کاربران شما، و ClickHouse، با لاگ‌ها، ردگیری‌ها و متریک‌های شما. نسخه‌های پشتیبان هر چند روز که بخواهید نگه داشته می‌شوند، قدیمی‌ترها برایتان حذف می‌شوند و هر نسخهٔ پشتیبان را می‌توان در همان جا بازیابی کرد. پشتیبان‌گیری بخشی از نسخه سازمانی است.

:::cards
- [راه‌اندازی پشتیبان‌گیری](#راهاندازی-پشتیبانگیری): یک مقصد انتخاب کنید، آن را آزمایش کنید و زمان‌بندی را تعیین کنید.
- [مقصدها](#مقصدها): آنچه هر مقصد پیشنهادی می‌خواهد.
- [بازیابی یک نسخهٔ پشتیبان](#بازیابی-یک-نسخهٔ-پشتیبان): چه چیزی جایگزین می‌شود و داده‌های فعلی چگونه امن می‌مانند.
- [انتقال به سرور جدید](#انتقال-به-سرور-جدید): نسخه‌های پشتیبان یک نصب را روی نصب دیگری بازیابی کنید.
:::

## پشتیبان‌گیری چگونه کار می‌کند

```mermaid title="یک پشتیبان‌گیری، مرحله به مرحله"
flowchart TB
    start["زمان زمان‌بندی رسیده<br/>یا اکنون پشتیبان بگیر"] --> check["بررسی مقصد"]
    check --> postgres["پشتیبان‌گیری از PostgreSQL"]
    postgres --> clickhouse["پشتیبان‌گیری از ClickHouse"]
    clickhouse --> verify["بررسی نسخهٔ پشتیبان"]
    verify --> retention["حذف نسخه‌های<br/>پشتیبان قدیمی"]
```

- **سازگار.** PostgreSQL در یک تراکنش دامپ می‌شود، پس دامپ همان پایگاه داده است که در یک لحظه بود، در حالی که OneUptime به کار خود ادامه می‌دهد. ClickHouse از هر جدول به همان صورتی پشتیبان می‌گیرد که هنگام خواندن بخش‌هایش بود.
- **مستقیم به مقصد.** خروجی `pg_dump` همزمان با نوشته شدن به فضای ذخیره‌سازی جریان می‌یابد، و ClickHouse نسخهٔ پشتیبان خودش را خودش در فضای ذخیره‌سازی می‌نویسد. هر قدر هم داده‌ها بزرگ باشند، چیزی روی دیسک سرور نوشته نمی‌شود.
- **Checked.** Before a backup counts, the dump at the destination must be the size that was written, `pg_restore` must read the dump's table of contents back from the destination, and ClickHouse's record of its backup must be there. This shows the dump is a whole `pg_dump` archive, not that its data restores: a [restore drill](#restore-drills) shows that. The dump's SHA-256 is kept with the backup, and a restore checks it before it replaces anything. A backup that fails or is cancelled deletes what it wrote, so the destination only holds whole backups.
- **رمزگذاری‌شده.** نسخه‌های پشتیبان از طریق HTTPS به فضای ذخیره‌سازی می‌روند، مگر اینکه یک نقطهٔ پایانی `http://` وارد کنید. Amazon S3، Google Cloud Storage، Azure Blob Storage و Cloudflare R2 هر چیزی را که ذخیره می‌کنند رمزگذاری می‌کنند؛ در فضای ذخیره‌سازی دیگر، رمزگذاری در حالت سکون را برای باکت روشن کنید. اطلاعات ورود مقصد رمزگذاری‌شده نگه داشته می‌شوند و دیگر هرگز نشان داده نمی‌شوند.
- **One at a time.** One backup, restore or restore drill runs on the whole installation at a time. The others wait their turn: a scheduled backup that falls due while another runs starts once that one finishes.
- **Run again after a restart.** When OneUptime restarts during a scheduled backup, as an upgrade does, what the backup had written is deleted and the backup runs again 10 minutes later. It runs again once: if that run is cut short too, the next backup runs on the schedule.

هر نسخهٔ پشتیبان پوشهٔ جداگانه‌ای درون پوشهٔ مقصد است (`oneuptime/backups/` مگر اینکه پوشهٔ دیگری انتخاب کنید)، که به نام زمان شروعش به UTC نام‌گذاری می‌شود:

```text
oneuptime/backups/20261024T020000Z-3f2a9c1b/manifest.json
oneuptime/backups/20261024T020000Z-3f2a9c1b/postgres.dump
oneuptime/backups/20261024T020000Z-3f2a9c1b/clickhouse/
```

`manifest.json` در آخر نوشته می‌شود: می‌گوید نسخهٔ پشتیبان چه چیزی دارد و کدام نسخهٔ OneUptime آن را ساخته است.

## پیش از شروع

- **نسخه سازمانی**، با پروانه‌ای که شامل پشتیبان‌گیری باشد. پشتیبان‌گیری در طول دورهٔ آزمایشی و مهلت اجرا می‌شود. بدون پروانه نسخهٔ پشتیبان جدیدی ساخته نمی‌شود، ولی بازیابی و حذف نسخه‌های پشتیبان همچنان کار می‌کند. [نسخه سازمانی](/docs/self-hosted/enterprise) را ببینید.
- **یک مدیر ارشد.** پشتیبان‌گیری در Admin Dashboard راه‌اندازی می‌شود.
- **یک باکت یا کانتینر فقط برای نسخه‌های پشتیبان**، و اطلاعات ورودی که بتواند در آن بخواند، بنویسد، فهرست کند و حذف کند.
- **مقصدی که ClickHouse هم به آن دسترسی دارد.** ClickHouse نسخهٔ پشتیبان خود را خودش در فضای ذخیره‌سازی می‌نویسد، پس شبکهٔ آن هم باید مانند شبکهٔ OneUptime به فضای ذخیره‌سازی برسد.
- **برای بازیابی PostgreSQL، یک کاربر پایگاه داده که بتواند پایگاه داده بسازد.** بازیابی در پایگاه دادهٔ جدیدی کنار پایگاه دادهٔ فعال می‌نویسد. PostgreSQL همراه OneUptime به‌عنوان ابرکاربر وصل می‌شود که این اجازه را دارد.

## راه‌اندازی پشتیبان‌گیری

:::steps
### صفحهٔ پشتیبان‌گیری را باز کنید

در Admin Dashboard به **تنظیمات** > **نسخه‌های پشتیبان** بروید و روی **راه‌اندازی پشتیبان‌گیری** کلیک کنید.

### انتخاب کنید نسخه‌های پشتیبان کجا بروند

یکی از مقصدهای پیشنهادی را انتخاب کنید. آنچه هر کدام می‌خواهد در [مقصدها](#مقصدها) آمده است.

### اتصال را پر کنید

آنچه مقصد می‌خواهد را پر کنید. پوشه، منطقه و تنظیماتی که بیشتر افراد دست نمی‌زنند زیر **فیلدهای بیشتر** هستند، و **راهنمای راه‌اندازی** بخش آن مقصد را در همین صفحه باز می‌کند.

### مقصد را آزمایش کنید

روی **آزمایش مقصد** کلیک کنید. OneUptime یک فایل آزمایشی کوچک را می‌نویسد، می‌خواند، فهرست می‌کند و حذف می‌کند، بررسی می‌کند که `pg_dump` بتواند از PostgreSQL شما پشتیبان بگیرد، و از ClickHouse می‌خواهد یک نسخهٔ پشتیبان آزمایشی از تعریف جدول‌هایش بنویسد. چیزی ذخیره نمی‌شود، و بررسی‌ای که ناموفق شود می‌گوید چه چیزی را تغییر دهید.

### انتخاب کنید پشتیبان‌گیری کی اجرا شود

**هر چند وقت** و زمان را در **ساعت (UTC)** انتخاب کنید، و برای پشتیبان‌گیری هفتگی **روز هفته** را هم انتخاب کنید. **نگهداری نسخه‌های پشتیبان (روز)** مقدار 30 دارد مگر اینکه تغییرش دهید. برای پشتیبان‌گیری فقط از PostgreSQL، **از ClickHouse هم پشتیبان بگیر** را خاموش کنید.

### پشتیبان‌گیری را شروع کنید

روی **شروع پشتیبان‌گیری** کلیک کنید. اولین پشتیبان‌گیری در زمان زمان‌بندی‌شدهٔ بعدی اجرا می‌شود، و **اکنون پشتیبان بگیر** بی‌درنگ یکی را شروع می‌کند.
:::

سپس صفحه نشان می‌دهد پشتیبان‌گیری‌ها چگونه پیش می‌روند: آخرین پشتیبان‌گیری کی اجرا شد، چه اندازه بود و چقدر طول کشید، و بعدی کی اجرا می‌شود. پشتیبان‌گیری در حال انجام، مرحله‌ای را که در آن است نشان می‌دهد، و **مشاهدهٔ مراحل** هر مرحله را در حین اجرا نشان می‌دهد.

## مقصدها

| مقصد | فضای ذخیره‌سازی | ورود با |
| --- | --- | --- |
| [Amazon S3](#amazon-s3) | Amazon S3 | یک کلید دسترسی |
| [Cloudflare R2](#cloudflare-r2) | فضای ذخیره‌سازی سازگار با S3 | یک توکن API از R2 |
| [Backblaze B2](#backblaze-b2) | فضای ذخیره‌سازی سازگار با S3 | یک کلید برنامه |
| [Wasabi](#wasabi) | فضای ذخیره‌سازی سازگار با S3 | یک کلید دسترسی |
| [MinIO](#minio) | فضای ذخیره‌سازی سازگار با S3 | یک کلید دسترسی |
| [Google Cloud Storage](#google-cloud-storage) | Google Cloud Storage | یک کلید HMAC |
| [Azure Blob Storage](#azure-blob-storage) | Azure Blob Storage | یک توکن SAS یا یک کلید دسترسی |
| [فضای ذخیره‌سازی سازگار با S3 دیگر](#فضای-ذخیرهسازی-سازگار-با-s3-دیگر) | فضای ذخیره‌سازی سازگار با S3 | یک کلید دسترسی |

کلید Amazon S3 یا هر فضای ذخیره‌سازی سازگار با S3 دیگر روی پوشه به `s3:PutObject`، `s3:GetObject`، `s3:ListBucket`، `s3:DeleteObject` و `s3:AbortMultipartUpload` نیاز دارد، و به هیچ چیز دیگری:

```json
{
  "Version": "2012-10-17",
  "Statement": [
    {
      "Effect": "Allow",
      "Action": "s3:ListBucket",
      "Resource": "arn:aws:s3:::my-backups"
    },
    {
      "Effect": "Allow",
      "Action": [
        "s3:PutObject",
        "s3:GetObject",
        "s3:DeleteObject",
        "s3:AbortMultipartUpload"
      ],
      "Resource": "arn:aws:s3:::my-backups/oneuptime/backups/*"
    }
  ]
}
```

### Amazon S3

| فیلد | چه وارد کنید |
| --- | --- |
| **باکت** | باکتی که نسخه‌های پشتیبان در آن نوشته می‌شوند. آن را فقط برای نسخه‌های پشتیبان نگه دارید. |
| **منطقه** | منطقهٔ باکت. در ابتدا `us-east-1` است. |
| **شناسه کلید دسترسی** | یک کلید دسترسی با مجوزهای بالا. |
| **کلید دسترسی مخفی** | رمز کلید. |
| **پوشه** | زیر **فیلدهای بیشتر**. اگر خالی بماند، نسخه‌های پشتیبان به `oneuptime/backups/` می‌روند. |

Amazon S3 هر فایلی را که نگه می‌دارد رمزنگاری می‌کند، و OneUptime برای هر فایلی که می‌نویسد این را (SSE-S3) از آن می‌خواهد.

### Cloudflare R2

نشانی S3 API حساب خود، `https://<account-id>.r2.cloudflarestorage.com`، را از تنظیمات باکت در R2 به‌عنوان **نقطه پایانی** وارد کنید. سپس **باکت** را وارد کنید، و **شناسه کلید دسترسی** و **کلید دسترسی مخفی** یک توکن API از R2 را که بتواند در آن اشیا را بخواند و بنویسد. خواندن دوبارهٔ نسخه‌های پشتیبان از R2 هزینه‌ای ندارد.

### Backblaze B2

نقطهٔ پایانی S3 باکت را که در صفحهٔ Buckets آن در Backblaze نمایش داده می‌شود، مانند `https://s3.us-west-004.backblazeb2.com`، به‌عنوان **نقطه پایانی** وارد کنید. سپس **باکت** را وارد کنید، و شناسه و خود کلید یک کلید برنامه را به‌عنوان **شناسه کلید دسترسی** و **کلید دسترسی مخفی**. منطقه از نقطهٔ پایانی خوانده می‌شود.

### Wasabi

نشانی سرویس منطقهٔ باکت، مانند `https://s3.us-east-1.wasabisys.com`، را به‌عنوان **نقطه پایانی** وارد کنید، سپس **باکت** و یک کلید دسترسی را. منطقه از نقطهٔ پایانی خوانده می‌شود.

### MinIO

نشانی S3 API سرور MinIO خود، مانند `https://minio.example.com:9000`، را به‌عنوان **نقطه پایانی** وارد کنید، سپس **باکت** و یک کلید دسترسی را که سیاستش اجازهٔ خواندن، نوشتن، فهرست کردن و حذف در آن را بدهد. OneUptime و ClickHouse هر دو باید به این نشانی دسترسی داشته باشند.

### Google Cloud Storage

**باکت** را وارد کنید، و **کلید دسترسی HMAC** و **رمز HMAC** یک حساب سرویس با نقش Storage Object Admin روی باکت را. کلید را در تنظیمات Cloud Storage، در زبانهٔ قابلیت همکاری بسازید. OneUptime و ClickHouse از طریق API سازگار با S3 در Cloud Storage به باکت دسترسی پیدا می‌کنند.

### Azure Blob Storage

**حساب ذخیره‌سازی** و **کانتینر** را وارد کنید، و در **ورود با** روش ورود را انتخاب کنید: یک **توکن SAS** با مجوزهای خواندن، افزودن، ایجاد، نوشتن، حذف و فهرست روی کانتینر، یا یک **کلید دسترسی** حساب ذخیره‌سازی. توکن SAS را می‌توان به کانتینر محدود کرد، پس انتخاب امن‌تری است. **ابر** و **پوشه** زیر **فیلدهای بیشتر** هستند.

### فضای ذخیره‌سازی سازگار با S3 دیگر

برای Ceph، DigitalOcean Spaces، Hetzner Object Storage و هر فضای ذخیره‌سازی دارای S3 API، نشانی S3 آن را به‌عنوان **نقطه پایانی** وارد کنید، سپس **باکت** و یک کلید دسترسی را. **منطقه** زیر **فیلدهای بیشتر** فقط وقتی لازم است که فضای ذخیره‌سازی آن را بخواهد. اگر خالی بماند، از نقطهٔ پایانی خوانده می‌شود، وگرنه `us-east-1` است.

## زمان‌بندی و نگهداری

| تنظیم | چه کاری می‌کند |
| --- | --- |
| **هر چند وقت** | **هر ساعت**، **هر 6 ساعت**، **هر 12 ساعت**، **هر روز** یا **هر هفته**. هر روز برای بیشتر نصب‌ها مناسب است. |
| **ساعت (UTC)** | ساعتی که پشتیبان‌گیری شروع می‌شود، به UTC، با زمان خودتان در کنارش. فاصله‌های 6 یا 12 ساعته از همین ساعت شمرده می‌شوند: با `02:00`، پشتیبان‌گیری هر 6 ساعت در 02:00، 08:00، 14:00 و 20:00 اجرا می‌شود. پشتیبان‌گیری ساعتی سر هر ساعت اجرا می‌شود. |
| **روز هفته** | روزی که پشتیبان‌گیری هفتگی اجرا می‌شود. |
| **نگهداری نسخه‌های پشتیبان (روز)** | از 1 تا 3650 روز. 30 مگر اینکه تغییرش دهید. |
| **از ClickHouse هم پشتیبان بگیر** | روشن، مگر اینکه خاموشش کنید. از PostgreSQL همیشه پشتیبان گرفته می‌شود. |
| **Weekly restore drill** | Under **فیلدهای بیشتر**. Off unless you turn it on. See [Restore drills](#restore-drills). |

پس از هر پشتیبان‌گیری، نسخه‌های پشتیبانی که بیش از **نگهداری نسخه‌های پشتیبان (روز)** پیش شروع شده‌اند، از مقصد و از فهرست حذف می‌شوند، به‌جز جدیدترین نسخهٔ پشتیبان موفق که هر قدر هم قدیمی باشد نگه داشته می‌شود. پس خاموش کردن پشتیبان‌گیری یا منقضی شدن پروانه، هرگز شما را بدون نسخهٔ پشتیبانی برای بازیابی نمی‌گذارد.

With scheduled backups on, an upgrade that has database migrations to run backs PostgreSQL up first, listed as **Before an upgrade**: see [The backup taken before an upgrade](/docs/installation/upgrading#the-backup-taken-before-an-upgrade). The newest of these is kept too, however old it is, until the next upgrade's backup succeeds.

**خاموش کردن پشتیبان‌گیری زمان‌بندی‌شده** در منوی کارت وضعیت، زمان‌بندی را متوقف می‌کند. **اکنون پشتیبان بگیر** همچنان کار می‌کند و هیچ نسخهٔ پشتیبانی حذف نمی‌شود. **روشن کردن** زمان‌بندی را دوباره شروع می‌کند.

## بازیابی یک نسخهٔ پشتیبان

:::warning بازیابی چه چیزی را جایگزین می‌کند
بازیابی، داده‌های فعلی را با داده‌های نسخهٔ پشتیبان جایگزین می‌کند. هر چیزی که از زمان ساخت نسخهٔ پشتیبان تغییر کرده از دست می‌رود، مگر اینکه ابتدا از داده‌های فعلی پشتیبان بگیرید.
:::

:::steps
### نسخهٔ پشتیبان را انتخاب کنید

در جدول **نسخه‌های پشتیبان**، روی **بازیابی** نسخهٔ پشتیبانی که می‌خواهید به آن برگردید کلیک کنید. OneUptime ابتدا نسخهٔ پشتیبان را بررسی می‌کند: اینکه فایل‌هایش در مقصد و بدون تغییر هستند، کدام نسخهٔ OneUptime آن را ساخته، و اینکه این سرور می‌تواند آن را بازیابی کند.

### انتخاب کنید چه چیزی بازیابی شود

**PostgreSQL: پروژه‌ها، مانیتورها، رخدادها، کاربران**، **ClickHouse: لاگ‌ها، ردگیری‌ها، متریک‌ها** یا هر دو را علامت بزنید. پنجره نشان می‌دهد نسخهٔ پشتیبان چند پروژه، کاربر و مانیتور دارد، و اکنون چند تا هست.

### داده‌های فعلی را امن نگه دارید

**ابتدا از داده‌های فعلی پشتیبان بگیر** علامت خورده است: بازیابی با یک پشتیبان‌گیری از داده‌هایی که جایگزین می‌کند شروع می‌شود، تا بتوانید به آن‌ها برگردید. فقط اگر نسخهٔ دیگری دارید علامت را بردارید، چون بدون آن بازیابی قابل برگشت نیست.

### تأیید کنید

`restore` را تایپ کنید و روی **بازیابی** کلیک کنید.
:::

بازیابی مرحله به مرحله اجرا می‌شود و صفحه هر مرحله را نشان می‌دهد:

| مرحله | چه اتفاقی می‌افتد |
| --- | --- |
| **بررسی نسخهٔ پشتیبان** | فایل‌های نسخهٔ پشتیبان موجودند و این نصب می‌تواند آن را بازیابی کند. |
| **پشتیبان‌گیری از داده‌های فعلی** | پشتیبان‌گیری از داده‌های فعلی، مگر اینکه علامتش را برداشته باشید. |
| **بازیابی PostgreSQL** | نسخهٔ پشتیبان در پایگاه دادهٔ جدیدی کنار پایگاه دادهٔ فعال بازیابی و بررسی می‌شود. |
| **بازیابی ClickHouse** | تله‌متری فعال کنار گذاشته می‌شود و تله‌متری نسخهٔ پشتیبان به جای آن بازیابی می‌شود. |
| **جابه‌جایی به داده‌های بازیابی‌شده** | پایگاه دادهٔ بازیابی‌شده در یک لحظه نام پایگاه دادهٔ فعال را می‌گیرد. |
| **به‌روزرسانی داده‌های بازیابی‌شده** | مهاجرت‌های پایگاه دادهٔ این نسخه روی داده‌های بازیابی‌شده اجرا می‌شوند، و این مرحله می‌گوید تنظیمات پشتیبان‌گیری کدام نصب نگه داشته شد. |
| **پاک‌سازی** | آنچه کنار گذاشته شده بود حذف می‌شود. |

OneUptime تا لحظهٔ جابه‌جایی با داده‌های فعلی کار می‌کند و پیش از آن هیچ چیزی که استفاده می‌کند تغییر نمی‌کند. بازیابی‌ای که پیش از جابه‌جایی ناموفق شود یا لغو شود همه چیز را همان‌طور که بود باقی می‌گذارد، و بازیابی‌ای که در حین جابه‌جایی ناموفق شود آنچه را کنار گذاشته بود سر جایش برمی‌گرداند. تله‌متری‌ای که در طول بازیابی ClickHouse می‌رسد ذخیره نمی‌شود. پس از بازیابی PostgreSQL ممکن است از حساب خارج شوید: با حسابی وارد شوید که در نسخهٔ پشتیبان وجود دارد.

تنظیمات پشتیبان‌گیری هم در PostgreSQL است. وقتی نسخهٔ پشتیبان در مقصد دیگری ساخته شده باشد، مثلاً پشتیبان نصب عملیاتی که روی یک نصب staging بازیابی می‌شود، بازیابی تنظیمات پشتیبان‌گیری خودِ این نصب را نگه می‌دارد: مقصد، اعتبارنامه‌ها، زمان‌بندی و مدت نگهداری آن. بازیابی‌ای که نتواند آن‌ها را نگه دارد، پشتیبان‌گیری زمان‌بندی‌شده را خاموش می‌کند و این را می‌گوید. نسخهٔ پشتیبانی که در مقصد همین نصب ساخته شده، مثل انتقال به سرور جدید، تنظیمات پشتیبان‌گیری‌ای را که با آن ساخته شده برمی‌گرداند. اعتبارنامه‌ها استثنا هستند: بازیابی اعتبارنامه‌های این نصب را نگه می‌دارد، همان‌هایی که همین حالا نسخهٔ پشتیبان را خواندند، پس کلیدی که پس از ساخت نسخهٔ پشتیبان عوض شده، عوض‌شده می‌ماند.

:::details بازیابی می‌گوید نسخهٔ پشتیبان با ENCRYPTION_SECRET دیگری ساخته شده است
اطلاعات ورودی که OneUptime ذخیره می‌کند، مانند کلید یک مقصد، با `ENCRYPTION_SECRET` رمزنگاری شده‌اند. پیش از بازیابی، همان `ENCRYPTION_SECRET` را که نسخهٔ پشتیبان با آن ساخته شده تنظیم کنید، وگرنه آن اطلاعات ورود بعداً قابل خواندن نیستند، ورود با رمز عبور ناموفق می‌شود، و ممکن است OneUptime تا وقتی این کار را نکنید دوباره راه نیفتد. برای اینکه با این حال بازیابی‌اش کنید، در پنجرهٔ بازیابی کادری را که همین را می‌گوید تیک بزنید.
:::

## Restore drills

A backup that was written is not yet a backup that restores. Turn on **Weekly restore drill**, under **فیلدهای بیشتر** where you choose when backups run, and once a week OneUptime restores the newest backup that succeeded, as a restore would, but into scratch databases beside the live ones. Nothing OneUptime uses changes, and the scratch databases are dropped whether the drill passes or fails.

| Step | What happens |
| --- | --- |
| **بررسی نسخهٔ پشتیبان** | The newest backup that succeeded is at the destination, unchanged, and this installation can restore it. |
| **بازیابی PostgreSQL** | The dump is restored into a scratch database, its SHA-256 is checked, and its projects, users, monitors and status pages are counted against the backup's. |
| **بازیابی ClickHouse** | The telemetry is restored into a scratch database, and its tables and rows are counted. |
| **پاک‌سازی** | The scratch databases are dropped. |

The drill runs at the backups' time on their **روز هفته**, Sunday unless you set weekly backups to another day. It waits for the backup that runs then, so it restores that backup. The Backups page shows when the drill runs, beside the schedule.

A drill needs room for a second copy of the data. PostgreSQL's scratch database takes as much disk on the PostgreSQL server as the database does. ClickHouse is restored only when its disk has about 1.25 times the backup's size free. Otherwise the step says why, and the drill restores and checks PostgreSQL alone.

The status card shows how the last drill went, **Restore Drills** lists every drill, and **مشاهدهٔ مراحل** shows what each step found. A drill that fails is emailed to every master admin. Server Setup, in the Admin Dashboard, shows when a drill last passed and how long the restore took. With drills on and none passed in 30 days, it says the backups are not proven restorable, and OneUptime Health warns.

A drill needs a license that includes backups, as a new backup does. When OneUptime restarts during a drill, its scratch databases are dropped, and the next drill runs a week later. Such a drill says it could not run, as one does that found no backup to restore or could not make its scratch database: it says nothing about the backup, and Server Setup does not count it as a failed restore.

## انتقال به سرور جدید

:::steps
### اول ENCRYPTION_SECRET را تنظیم کنید

پیش از آنکه سرور جدید برای نخستین بار راه بیفتد، `ENCRYPTION_SECRET` و کلیدهای دیگر نصب قدیمی را به آن بدهید: در Docker Compose در `config.env`، در Kubernetes در مقادیر چارت، همان‌طور که [انتقال OneUptime](/docs/installation/move) می‌گوید. یک نسخهٔ پشتیبان روی هر دو بازیابی می‌شود، پس این کار یک نصب را از Docker Compose به چارت Helm هم منتقل می‌کند. بدون `ENCRYPTION_SECRET` قدیمی، اطلاعات ورودی که نسخهٔ پشتیبان در خود دارد قابل خواندن نیستند، ورود با رمز عبور ناموفق می‌شود، و ممکن است OneUptime روی داده‌های بازیابی‌شده راه نیفتد.

### OneUptime را روی سرور جدید نصب کنید

نسخه سازمانی را نصب کنید، در همان نسخه‌ای که نسخه‌های پشتیبان را ساخته یا نسخه‌ای جدیدتر.

### همان مقصد را راه‌اندازی کنید

در **تنظیمات** > **نسخه‌های پشتیبان** مقصدی را که نسخه‌های پشتیبانتان در آن است راه‌اندازی کنید. صفحه نسخه‌های پشتیبانی را که از قبل آنجا هستند پیدا می‌کند و فهرست می‌کند، آمادهٔ بازیابی. **یافتن نسخه‌های پشتیبان** در منوی کارت وضعیت دوباره جست‌وجو می‌کند.

### جدیدترین نسخهٔ پشتیبان را بازیابی کنید

آن را مانند بالا بازیابی کنید. نسخهٔ پشتیبانی که نسخهٔ قدیمی‌تری از OneUptime ساخته به این نسخه به‌روز می‌شود. نسخهٔ پشتیبانی که نسخهٔ جدیدتری ساخته، پس از به‌روزرسانی قابل بازیابی است.
:::

## وقتی پشتیبان‌گیری ناموفق است

The status card says **آخرین پشتیبان‌گیری ناموفق بود**, with the error, and **مشاهدهٔ مراحل** shows the step it stopped on and why. Every master admin also receives an email, at most once every 12 hours while backups keep failing. A failed restore or restore drill is always emailed.

## عیب‌یابی

:::details ClickHouse به مقصد نمی‌رسد
ClickHouse خودش به فضای ذخیره‌سازی وصل می‌شود. اجازه دهید شبکهٔ آن مانند شبکهٔ OneUptime به نشانی مقصد برسد، سپس مقصد را دوباره آزمایش کنید.
:::

:::details pg_dump وجود ندارد یا خیلی قدیمی است
ایمیج سازمانی `pg_dump` و `pg_restore` نسخه‌های 16، 17 و 18 را دارد که از PostgreSQL 18 و همهٔ نسخه‌های پیش از آن پشتیبان می‌گیرند. روی ایمیج دیگری، ابزارهای کلاینت PostgreSQL را نصب کنید، یا `BACKUP_POSTGRES_BIN_DIR` را روی پوشه‌ای که آن‌ها را دارد تنظیم کنید. `pg_dump` باید دست‌کم به جدیدی سرور PostgreSQL شما باشد.
:::

:::details بازیابی PostgreSQL به یک تغییر نیاز دارد
A restore, and a restore drill, creates a database, which OneUptime's database user must be allowed to do. Run this on PostgreSQL as a superuser, with your `DATABASE_USERNAME` in place of `oneuptime`, then restore again:

```sql
ALTER USER oneuptime CREATEDB;
```
:::

:::details یک نسخهٔ پشتیبان در مقصد قبلی است
پس از تغییر مقصد، نسخه‌های پشتیبانی که در مقصد قبلی ساخته شده‌اند با علامت **در یک مقصد قبلی** در فهرست می‌مانند. برای بازیابی یکی از آن‌ها آن مقصد را دوباره راه‌اندازی کنید، یا آن را از فهرست حذف کنید: فایل‌هایش همان جایی که هستند می‌مانند.
:::

## گام‌های بعدی

:::cards
- [نسخه سازمانی](/docs/self-hosted/enterprise): پروانه‌ها، و آنچه نسخه سازمانی اضافه می‌کند.
- [ارتقا](/docs/installation/upgrading): پیش از هر ارتقا پشتیبان بگیرید.
- [Docker Compose](/docs/installation/docker-compose): OneUptime را روی یک سرور اجرا کنید.
- [بازیابی از فاجعه](/docs/installation/disaster-recovery): هر نسخهٔ پشتیبان چه چیزی را ممکن است از دست بدهد، و چگونه یک بازیابی را تمرین کنید.
:::
