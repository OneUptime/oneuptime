# Docker Compose

با Docker Compose یک نمونهٔ کامل و رایگان OneUptime را روی یک سرور Linux اجرا کنید. این صفحه شما را از یک سرور تازه به یک نمونهٔ در حال اجرا می‌رساند و سپس HTTPS، مقاوم‌سازی برای محیط عملیاتی، پشتیبان‌گیری، به‌روزرسانی و حذف را پوشش می‌دهد. برای کار روی کد خود OneUptime، [توسعه محلی](/docs/installation/local-development) را ببینید.

:::cards
- [نصب OneUptime](#نصب-oneuptime): از یک سرور تازه تا نخستین حساب شما، در پنج گام.
- [راه‌اندازی HTTPS](#راهاندازی-https): بگذارید OneUptime گواهی بگیرد، یا پراکسی خودتان را جلوی آن بگذارید.
- [چک‌لیست محیط عملیاتی](#چکلیست-محیط-عملیاتی): آنچه پیش از رسیدن ترافیک واقعی باید روشن شود.
- [به‌روزرسانی OneUptime](#بهروزرسانی-oneuptime): رفتن به تازه‌ترین نسخه.
:::

## چگونه کار می‌کند

Docker Compose هر بخش از OneUptime را به‌صورت یک کانتینر روی سرور شما اجرا می‌کند. همهٔ ترافیک از کانتینر `ingress` وارد می‌شود و این کانتینر آن را به `app` می‌فرستد. برنامه داده‌هایش را در PostgreSQL و ClickHouse نگه می‌دارد. یک پراب همراه، بررسی‌های مانیتورهای شما را اجرا می‌کند و نتیجه را از راه ingress گزارش می‌دهد.

```mermaid title="استقرار با Docker Compose"
flowchart TB
    Users["کاربران و عامل‌ها"]
    Proxy["پراکسی معکوس<br/>شما، اختیاری"]
    Targets["سایت‌هایی که<br/>پایش می‌کنید"]
    subgraph Server["سرور شما"]
        Ingress["ingress"]
        App["app"]
        Probe["probe-1,<br/>browser-runner"]
        Runner["global-runner"]
        subgraph Data["مخازن داده"]
            direction LR
            PG[("postgres")]
            CH[("clickhouse")]
        end
    end
    Users -->|HTTPS| Proxy
    Proxy -->|HTTP| Ingress
    Users -.->|"بدون پراکسی"| Ingress
    Ingress --> App
    App --> PG
    App --> CH
    Probe -->|نتیجه‌ها| Ingress
    Runner -->|کارها| App
    Probe -->|بررسی‌ها| Targets
    Data ~~~ Probe
    Data ~~~ Runner
```

| سرویس | ایمیج | چه می‌کند |
| --- | --- | --- |
| `ingress` | `oneuptime/nginx` | همهٔ ترافیک را روی پورت‌های ۸۰ و ۴۴۳ می‌گیرد و به برنامه می‌فرستد. وقتی OneUptime گواهی را مدیریت می‌کند، HTTPS ارائه می‌دهد. |
| `app` | `oneuptime/app` | داشبورد، API، صفحه‌های وضعیت، دریافت تله‌متری و کارگرهای پس‌زمینه. |
| `probe-1` | `oneuptime/probe` | یک پراب سراسری که بررسی‌های مانیتورهای شما را اجرا می‌کند. از شبکهٔ میزبان استفاده می‌کند. |
| `browser-runner` | `oneuptime/browser-runner` | مرورگرهایی که `probe-1` مانیتورهای سینتتیک را در آن‌ها اجرا می‌کند: Chromium و Firefox. فقط `probe-1` به آن دسترسی دارد. پرابی که خودتان اجرا می‌کنید یکی برای خودش لازم دارد: [اجرای مانیتورهای سینتتیک](/docs/probe/custom-probe#اجرای-مانیتورهای-سینتتیک) را ببینید. |
| `global-runner` | `oneuptime/runner` | Runner سراسری همراه، که گام‌های JavaScript رانبوک‌ها و اصلاح‌های کد OneUptime AI را برای همه پروژه‌ها اجرا می‌کند. |
| `postgres` | `postgres:17` | پیکربندی و وضعیت: مانیتورها، رخدادها، کاربران. در ولوم `postgres` ذخیره می‌شود. |
| `clickhouse` | `clickhouse/clickhouse-server:26.8.80.15` | تله‌متری: لاگ‌ها، متریک‌ها، تریس‌ها و استثناها. در ولوم `clickhouse` ذخیره می‌شود. |
| `valkey` | `valkey/valkey:9.1-alpine` | حافظهٔ نهانی که چند سرور OneUptime با هم به کار می‌برند. یک `app` تنها حافظهٔ نهانش را در فرایند خودش نگه می‌دارد، پس این سرویس خودبه‌خود راه نمی‌افتد: پروفایل `ha` در `COMPOSE_PROFILES` آن را راه می‌اندازد، و هر پروفایل هم‌پوشان مقیاس هم همین‌طور. |

یک نصب تازه `postgres:17` را اجرا می‌کند: `npm start` پیش از نخستین راه‌اندازی PostgreSQL، `POSTGRES_VERSION=17` را در `config.env` تنظیم می‌کند. نصبی که `config.env` آن `POSTGRES_VERSION` ندارد، `postgres:15` را اجرا می‌کند تا وقتی `npm run upgrade-postgres` آن را به PostgreSQL 17 و ولوم `postgres-17` ببرد، همان‌طور که [PostgreSQL را به نسخهٔ اصلی جدیدتری منتقل کنید](#postgresql-را-به-نسخهٔ-اصلی-جدیدتری-منتقل-کنید) شرح می‌دهد. شروع سریع مستقل `postgres:15` را اجرا می‌کند.

بدون Valkey، `app` آنچه را Valkey نگه می‌داشت در حافظهٔ خودش نگه می‌دارد. هنگام توقف آن را در PostgreSQL می‌نویسد، پس با راه‌اندازی دوباره یا به‌روزرسانی OneUptime چیزی از دست نمی‌رود. اگر ناگهان کشته شود یا سرورش از کار بیفتد، همهٔ کسانی که قرار بود خبر شوند باز هم خبر می‌شوند: فقط چند ثانیهٔ آخر چند شمارش از دست می‌رود، و کسی که در آن لحظه در حال ورود بود از نو شروع می‌کند. اگر بعدتر به OneUptime یک Valkey بدهید، یا دوباره آن را خاموش کنید، آنچه شمرده شده است هم منتقل می‌شود و آنچه نباید از دست برود در PostgreSQL می‌ماند.

> [!NOTE]
> برای اجرای سرویس `valkey`، در `config.env` مقدار `ha` را به `COMPOSE_PROFILES` بیفزایید و `VALKEY_HOST=valkey` را تنظیم کنید. این سرویس برنامهٔ [Valkey](https://valkey.io) را اجرا می‌کند که انشعابی با پروانهٔ BSD از Redis 7.2 است و با تنظیمات `VALKEY_*` پیکربندی می‌شود. هر سروری که پروتکل Redis را پشتیبانی کند کار می‌کند: اگر ترجیح می‌دهید، `VALKEY_HOST` را به یک Redis مدیریت‌شده نشانه بروید. نام این تنظیمات تا نسخهٔ 13.0.0 `REDIS_*` بود؛ نام‌های قدیمی هنوز خوانده می‌شوند و کانتینر هنوز به نام میزبان `redis` پاسخ می‌دهد. یک `config.env` قدیمی‌تر به هیچ ویرایشی نیاز ندارد: وقتی `VALKEY_HOST` یا `REDIS_HOST` آن به سرویس `valkey` اشاره کند و چیزی آن را راه نیندازد، `npm start` آن تنظیم را خالی می‌کند و این را می‌گوید.

برای محیط عملیاتی در مقیاس بزرگ، یا وقتی به دسترس‌پذیری بالا نیاز دارید، به‌جای آن از [چارت Helm](https://artifacthub.io/packages/helm/oneuptime/oneuptime) روی Kubernetes استفاده کنید: Docker Compose از هر سرویس فقط یک نسخه را روی یک سرور اجرا می‌کند. برای انتقال یک نصب، همراه با داده‌ها و کلیدهایش، [انتقال OneUptime](/docs/installation/move) را ببینید.

## نیازمندی‌ها

اندازهٔ سرور را بر اساس آنچه روی آن اجرا می‌کنید انتخاب کنید. آنچه حافظه و دیسک را تعیین می‌کند تله‌متری (لاگ‌ها، متریک‌ها، تریس‌ها) است؛ وقتی حجم داده‌هایتان را دانستید، [تعیین اندازه و برنامه‌ریزی ظرفیت](/docs/installation/sizing) را ببینید.

| | پیشنهادی | حداقل برای هوم‌لب |
| --- | --- | --- |
| **حافظه** | ۱۶ GB | ۸ GB |
| **CPU** | ۸ هسته | ۴ هسته |
| **دیسک** | ۴۰۰ GB | ۲۰ GB |
| **سیستم** | Ubuntu 22.04، یا یک Linux دیگر بر پایهٔ Debian، Ubuntu یا RHEL | همان |
| **معماری** | x86-64 (`amd64`) یا ARM (`arm64`) | همان |

حداقل برای هوم‌لب مناسب استفادهٔ شخصی و آزمایشی است — برخی کاربران OneUptime را روی یک Raspberry Pi اجرا می‌کنند.

Docker پایگاه‌های دادهٔ OneUptime را زیر ریشهٔ داده‌اش، `/var/lib/docker`، روی دیسک سیستم نگه می‌دارد، مگر آنکه آن را جابه‌جا کنید. اگر دیسک بزرگ سرور دیسک دیگری است، پیش از نخستین اجرا [داده‌های OneUptime را روی دیسکی جداگانه بگذارید](#دادههای-oneuptime-را-روی-دیسکی-جداگانه-بگذارید) را ببینید.

به این‌ها هم نیاز دارید:

- **Docker** همراه افزونهٔ **Docker Compose v2** (فرمان `docker compose`).
- **Git**، برای دریافت OneUptime.
- **Node.js و npm**، که اسکریپت‌های `npm start` و `npm run update` را اجرا می‌کنند که Docker Compose را در بر می‌گیرند.
- **پورت‌های ۸۰، ۴۴۳ و ۴۳۱۷**، که روی سرور آزاد باشند. جدول زیر همهٔ پورت‌هایی را که OneUptime روی میزبان به کار می‌برد فهرست می‌کند.

| پورت میزبان | استفاده‌کننده | تنظیم | کاربرد |
| --- | --- | --- | --- |
| ۸۰ | `ingress` | `ONEUPTIME_HTTP_PORT` | داشبورد، API، دریافت تله‌متری و اعتبارسنجی Let's Encrypt. |
| ۴۴۳ | `ingress` | `STATUS_PAGE_HTTPS_PORT` | HTTPS برای نمونهٔ شما وقتی OneUptime گواهی را مدیریت می‌کند، و برای صفحه‌های وضعیت و داشبوردهای روی دامنه‌های سفارشی. |
| ۴۳۱۷ | `ingress` | `ONEUPTIME_OTLP_GRPC_PORT` | OTLP روی gRPC بدون TLS، از صادرکننده‌های OpenTelemetry و از پراکسی خودتان. برای بستن آن، این تنظیم را خالی بگذارید. [فرستادن OTLP روی gRPC](#فرستادن-otlp-روی-grpc) را ببینید. |
| ۵۴۰۰ | `postgres` | `DATABASE_PUBLISHED_PORT` | به `npm run backup` و `restore.sh` اجازه می‌دهد از خود سرور به PostgreSQL برسند. این پورت فقط روی `127.0.0.1` منتشر شده است. |
| ۳۸۷۴ | `probe-1` | `GLOBAL_PROBE_1_PORT` | سرور خود پراب. هیچ چیز بیرون از سرور به آن نیاز ندارد. |
| 4100 | `browser-runner` | `GLOBAL_PROBE_1_BROWSER_RUNNER_PORT` | جایی که `probe-1` بررسی‌های سینتتیک را به آن می‌سپارد، فقط روی `127.0.0.1`. وقتی برنامهٔ دیگری این پورت را گرفته باشد، `npm start` این را می‌گوید: این را روی یک پورت آزاد بگذارید. |
| ۵۱۴۰، UDP و TCP | `probe-1` | `GLOBAL_PROBE_1_SYSLOG_RECEIVER_PORT` | syslog از دستگاه‌های شبکهٔ شما. [رویدادهای شبکه](/docs/monitor/network-events) را ببینید. |
| ۲۰۵۵، ۴۷۳۹ و ۶۳۴۳، UDP | `probe-1` | `GLOBAL_PROBE_1_NETFLOW_RECEIVER_PORT`، `GLOBAL_PROBE_1_IPFIX_RECEIVER_PORT`، `GLOBAL_PROBE_1_SFLOW_RECEIVER_PORT` | NetFlow، IPFIX و sFlow از دستگاه‌های شبکهٔ شما. [ترافیک شبکه](/docs/monitor/network-traffic) را ببینید. |
| ۱۶۲، UDP | `probe-1` | `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_PORT` | SNMP trapها. اگر برنامهٔ دیگری روی سرور این پورت را در اختیار دارد، پورتی بالای ۱۰۲۴، مانند `1162`، تنظیم کنید و trapهای دستگاه‌هایتان را به آنجا بفرستید. [مانیتور دستگاه شبکه](/docs/monitor/network-device-monitor) را ببینید. |

`probe-1` از شبکهٔ میزبان استفاده می‌کند، پس روی همهٔ نشانی‌های سرور به syslog، رکوردهای جریان و SNMP trapها گوش می‌دهد. با فایروال خود بگذارید فقط دستگاه‌های شبکهٔ شما به آن پورت‌ها برسند. برای بستن یک گیرنده، تنظیم آن را در `config.env` روی `false` بگذارید و `npm start` را اجرا کنید: `GLOBAL_PROBE_1_SYSLOG_RECEIVER_ENABLED`، `GLOBAL_PROBE_1_NETFLOW_RECEIVER_ENABLED` (هر سه پورت جریان) یا `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_ENABLED`. پورت جریانی که روی `0` تنظیم شود فقط همان پورت را می‌بندد. هم‌پوشان کم‌حافظه، `docker-compose.low-ram.yml`، گیرندهٔ syslog و گردآورندهٔ جریان را خاموش نگه می‌دارد.

لازم نیست این پورت‌ها آزاد باشند. وقتی برنامهٔ دیگری یکی از آن‌ها را در اختیار دارد، آن گیرنده خاموش می‌ماند و بقیهٔ OneUptime اجرا می‌شود. لاگ پراب می‌گوید کدام پورت را نتوانست باز کند، و `npm run doctor` تنظیمی را که آن را جابه‌جا می‌کند نام می‌برد.

یک [ویدیوی گام‌به‌گام](https://youtu.be/j1SWmMW2oL4) از نصب هم وجود دارد.

## نصب OneUptime

روی یک سرور تازهٔ Ubuntu، Debian یا مبتنی بر RHEL، یک فرمان می‌تواند گام‌های زیر را برایتان انجام دهد. این فرمان Docker، Git و Node.js را اگر نباشند نصب می‌کند، شاخهٔ release را در پوشهٔ `oneuptime` کلون می‌کند، نشانی‌ای را که دیگران به کار خواهند برد می‌پرسد و `npm start` را اجرا می‌کند:

```bash
curl -fsSL https://oneuptime.com/install.sh | bash
```

همچنین ایمیل و گذرواژهٔ حساب مدیر و سرور ایمیل شما را می‌پرسد؛ از هر کدام می‌توانید با Enter بگذرید. وقتی OneUptime بالا آمد، `npm run finish-setup` را اجرا می‌کند. این فرمان حساب مدیر، HTTPS، ایمیل (با یک ایمیل آزمایشی به مدیر)، پراب و پشتیبان‌ها را بررسی می‌کند و چند دقیقه برای آنچه خودبه‌خود می‌رسد، مانند گواهی Let's Encrypt، صبر می‌کند. در پایان یک خلاصه می‌آورد که برای هر موردی که هنوز انجام نشده می‌گوید چه باید کرد. برای بررسی دوباره، `npm run finish-setup` را در پوشهٔ `oneuptime` اجرا کنید.

برای نصب بدون پرسش، مثلاً از cloud-init، پاسخ‌ها را به‌صورت متغیرهای محیطی بدهید. توضیحات بالای نصب‌کننده همهٔ آن‌ها را فهرست می‌کنند. این فرمان HTTPS با Let's Encrypt، حساب مدیر و ایمیل را راه‌اندازی می‌کند و ثبت‌نام را خاموش می‌کند:

```bash
curl -fsSL https://oneuptime.com/install.sh | \
  ONEUPTIME_HOST=oneuptime.example.com \
  ONEUPTIME_HTTPS_MODE=letsencrypt \
  ONEUPTIME_FIRST_ADMIN_EMAIL=admin@example.com \
  ONEUPTIME_FIRST_ADMIN_PASSWORD='a passphrase of 15 characters or more' \
  ONEUPTIME_SMTP_HOST=smtp.example.com \
  ONEUPTIME_SMTP_USERNAME=alerts@example.com \
  ONEUPTIME_SMTP_PASSWORD='your mail password' \
  ONEUPTIME_DISABLE_SIGNUP=true \
  bash
```

روی سروری با systemd، نصب‌کننده Docker را هم طوری تنظیم می‌کند که با هر بوت اجرا شود (`systemctl enable docker`)، پس OneUptime پس از راه‌اندازی دوبارهٔ سرور برمی‌گردد.

OneUptime را در محیط عملیاتی این‌گونه اجرا کنید: نصب‌کننده [نصب کامل از مخزن](#نصب-کامل-از-مخزن) را که در ادامه آمده راه می‌اندازد و `npm run update`، `npm run backup`، `npm run restore` و `npm run doctor` آن را در حال کار نگه می‌دارند. [شروع سریع مستقل](#شروع-سریع-مستقل-بدون-کلون-بدون-nodejs) برای امتحان کردن OneUptime است.

### شروع سریع مستقل (بدون کلون، بدون Node.js)

شروع سریع، OneUptime را از یک فایل اجرا می‌کند تا آن را امتحان کنید: برای سروری که به آن تکیه می‌کنید، از نصب‌کنندهٔ بالا استفاده کنید. شروع سریع هیچ‌یک از ابزارهای نصب کامل را ندارد:

- `npm run update`، که تنظیمات تازه را اضافه می‌کند، پیش‌فرض‌های تغییرکرده را اعمال می‌کند و پیش از آنکه به‌روزرسانی از یک نسخهٔ اصلی بگذرد می‌ایستد: به‌جای آن [به‌روزرسانی شروع سریع](#بهروزرسانی-شروع-سریع) فایل را دوباره دانلود می‌کند.
- `npm run backup` و `npm run restore`، و آنچه راه‌اندازی سرور در داشبورد مدیریت از پشتیبان‌های آن‌ها نشان می‌دهد: به‌جای آن [پشتیبان‌گیری از شروع سریع](#پشتیبانگیری-از-شروع-سریع) این کار را دستی انجام می‌دهد.
- `npm run doctor`، و بررسی‌هایی که `npm start` پیش و پس از راه‌اندازی OneUptime انجام می‌دهد: شروع سریع doctor مخصوص خودش را دارد که در ادامه آمده است.
- محدودیت‌های حافظه متناسب با سرور: با حافظهٔ کمتر از ۱۶ GB، همان‌طور که سرآیند فایل نشان می‌دهد، خودتان آن‌ها را در `.env` تنظیم کنید.
- هم‌پوشان‌های کم‌حافظه و مقیاس.
- OTLP روی gRPC در پورت ۴۳۱۷، که نصب کامل آن را باز می‌کند: شروع سریع فقط تا وقتی آن را باز می‌کند که `ONEUPTIME_OTLP_GRPC_PORT` در `.env` تنظیم شده باشد، همان‌طور که سرآیند فایل نشان می‌دهد.

اگر از قبل Docker را با افزونهٔ Compose v2 دارید و می‌خواهید OneUptime را بدون کلون کردن مخزن یا نصب Node.js روی میزبان اجرا کنید، فایل مستقل `compose.quickstart.yml` را همراه با پروفایل seccomp پراب در کنارش دریافت کنید و در همان پوشه اجرا کنید:

```bash
curl -fsSLO https://oneuptime.com/compose.quickstart.yml -O https://oneuptime.com/compose.quickstart.seccomp.json
docker compose -f compose.quickstart.yml up -d
```

در نخستین اجرا، `init-secrets` رازهای تصادفی ۲۵۶ بیتی را در ولوم‌های ماندگار Docker می‌سازد تا در راه‌اندازی‌های بعدی خودکار دوباره به کار بروند و پیکربندی ClickHouse مستقیماً در فایل Compose تعبیه شده است. سرویس `browser-runner` مرورگرهای مانیتورهای مصنوعی شما را مانند نصب کامل، محدودشده اجرا می‌کند و پروفایل seccomp آن در `compose.quickstart.seccomp.json` است: آن را در همان پوشه نگه دارید، وگرنه اجرا پیش از آنکه چیزی را تغییر دهد متوقف می‌شود.

برای تنظیم `HOST` دلخواه، HTTPS، پورت‌ها، ایمیل یا رازهای خودتان، یک فایل استاندارد `.env` کنار `compose.quickstart.yml` بگذارید و دوباره `docker compose -f compose.quickstart.yml up -d` را اجرا کنید. هر تنظیمی که [`config.example.env`](https://github.com/OneUptime/oneuptime/blob/release/config.example.env) برای برنامه، ingress، پراب و Runner دارد آنجا کار می‌کند، با همان پیش‌فرضی که در نصب کامل دارد. مقداری را که `$` یا `#` دارد در علامت نقل‌قول تکی بگذارید، مانند `GLOBAL_EMAIL_SMTP_PASSWORD='p@ss$word #1'`: بدون آن‌ها، Compose علامت `$` را آغاز یک متغیر و `#` را آغاز یک توضیح می‌خواند.

سپس حساب مدیر را با لینک ثبت‌نامی بسازید که برنامه پس از بالا آمدن در لاگ خود می‌نویسد: فقط همین لینک، که توکن راه‌اندازی سرور را در خود دارد، می‌تواند نخستین حساب را بسازد. این فرمان آن را پیدا می‌کند:

```bash
docker compose -f compose.quickstart.yml logs app | grep "Create the admin account at"
```

وقتی چیزی کار نمی‌کند، doctor شروع سریع را کنار `compose.quickstart.yml` اجرا کنید. روی ایمیج خود OneUptime و در شبکهٔ شروع سریع اجرا می‌شود، پس نه به مخزن نیاز دارد و نه به Node.js:

```bash
docker compose -f compose.quickstart.yml run --rm doctor
```

بررسی می‌کند که PostgreSQL و ClickHouse پاسخ دهند (و Valkey، اگر `.env` یکی را نام برده باشد) و برنامه آماده باشد، مانند `npm run doctor` از OneUptime می‌پرسد چه چیزی از خودش می‌بیند، و آنچه را ایراد دارد فهرست می‌کند، از بدترین به بعد و هر کدام با راه‌حلش، سپس آنچه دانستنش ارزش دارد اما ایراد نیست، با علامت •، مانند اینکه کدام محصولات خاموش‌اند. وقتی چیزی با علامت ✗ باید درست شود، با کد `1` تمام می‌شود، و `--json` و `--quiet` را مانند `npm run doctor` می‌پذیرد. خود کانتینرها را نمی‌بیند و می‌گوید برای آن‌ها `docker compose -f compose.quickstart.yml ps` را اجرا کنید، مگر اینکه سوکت Docker را، فقط برای خواندن، برای همان اجرا در اختیارش بگذارید:

```bash
docker compose -f compose.quickstart.yml run --rm -u root -v /var/run/docker.sock:/var/run/docker.sock:ro doctor
```

:::details اجرای شروع سریع مستقل روی Unraid با Compose Manager
افزونهٔ Compose Manager (یا Compose Manager Plus) را از زبانهٔ Apps در Unraid نصب کنید، سپس پوشه‌های ماندگار را روی اشتراک `appdata` مبتنی بر SSD یا کش بسازید تا PostgreSQL، ClickHouse و رازهای تولیدشده بیرون از `docker.img` بمانند:

```bash
mkdir -p /mnt/user/appdata/oneuptime/{postgres,clickhouse,server-secrets,agent-secrets}
```

در Unraid بخش Docker را باز کنید، روی Add Stack بزنید و نام استک را `oneuptime` بگذارید. محتوای `https://oneuptime.com/compose.quickstart.yml` را در زبانهٔ Compose بگذارید و بلوک `volumes:` در انتهای فایل را با این جایگزین کنید: داده‌ها و رازها به آن پوشه‌ها می‌روند و ولوم‌های دیگر در `docker.img` می‌مانند:

```yaml title="compose.quickstart.yml"
volumes:
  postgres:
    driver: local
    driver_opts:
      type: none
      o: bind
      device: /mnt/user/appdata/oneuptime/postgres
  clickhouse:
    driver: local
    driver_opts:
      type: none
      o: bind
      device: /mnt/user/appdata/oneuptime/clickhouse
  server-secrets:
    driver: local
    driver_opts:
      type: none
      o: bind
      device: /mnt/user/appdata/oneuptime/server-secrets
  agent-secrets:
    driver: local
    driver_opts:
      type: none
      o: bind
      device: /mnt/user/appdata/oneuptime/agent-secrets
  runner-secrets:
  postgres-secrets:
  clickhouse-secrets:
  valkey-secrets:
  ingress-secrets:
  valkey:
  clamav:
  browser-runner-key:
  telemetry-wal:
```

استک به `compose.quickstart.seccomp.json`، پروفایل امنیتی مرورگرهای پراب، در کنار فایل Compose خود هم نیاز دارد: بدون آن چیزی شروع نمی‌شود. آن را در ترمینال Unraid در پوشهٔ استک دانلود کنید (این پوشهٔ استکی با نام `oneuptime` است؛ اگر نام یا پوشهٔ دیگری انتخاب کرده‌اید، همان را به کار ببرید):

```bash
curl -fsSL https://oneuptime.com/compose.quickstart.seccomp.json -o /boot/config/plugins/compose.manager/projects/oneuptime/compose.quickstart.seccomp.json
```

رابط وب Unraid (WebGUI) پورت‌های ۸۰ و ۴۴۳ را در اختیار دارد؛ بنابراین در زبانهٔ ENV پورت‌های دیگری برای OneUptime تعیین کنید و `HOST` را روی نشانی و پورت Unraid بگذارید (یا پراکسی معکوس خود را با `HOST=oneuptime.example.com`، `HTTP_PROTOCOL=https`، `PROVISION_SSL=false` و `TRUSTED_PROXY_HOPS=2` جلو آن قرار دهید):

```ini title=".env"
HOST=192.168.1.50:8080
HTTP_PROTOCOL=http
ONEUPTIME_HTTP_PORT=8080
STATUS_PAGE_HTTPS_PORT=8443
```

در `compose.quickstart.yml`، سرویس `probe-1` از راه شبکهٔ bridge داخلی `oneuptime` به `ingress` می‌رسد، پس جابه‌جایی پورت‌های میزبان پراب همراه را قطع نمی‌کند. روی Compose Up بزنید و `http://192.168.1.50:8080` را باز کنید.
:::

### نصب کامل از مخزن

:::steps
### شاخهٔ release را کلون کنید

شاخهٔ `release` فایل‌های تازه‌ترین نسخه را دارد.

```bash
git clone --depth 1 --single-branch --branch release https://github.com/OneUptime/oneuptime.git
cd oneuptime
```

### فایل config.env را بسازید

همهٔ تنظیمات OneUptime در `config.env` قرار دارند. از نمونه شروع کنید:

```bash
cp config.example.env config.env
```

`config.env` همهٔ گذرواژه‌ها و کلیدهای نصب شما را نگه خواهد داشت. `npm start` پیش از نوشتن آن‌ها، این فایل را فقط برای شما خواندنی و نوشتنی می‌کند (حالت دسترسی `600`)، و وقتی کاربران دیگر سرور بتوانند `config.env` را بخوانند هشدار می‌دهد. [رازها را در انبار رازهای خود نگه دارید](/docs/self-hosted/hardening#رازها-را-در-انبار-رازهای-خود-نگه-دارید) را ببینید.

`config.example.env` تنظیماتی را فهرست می‌کند که بیشتر نصب‌ها تغییر می‌دهند. هر تنظیم دیگری که سرور OneUptime می‌خواند هم در `config.env` کار می‌کند، مانند `IDENTITY_LOGIN_RATE_LIMIT_PER_IP_PER_WINDOW=50` برای محدودیت نرخ ورود: `npm start` آن را به OneUptime می‌دهد، و تنظیمی که مقداری برایش نگذارید پیش‌فرض خودش را نگه می‌دارد.

[مرجع تنظیمات](/docs/self-hosted/settings-reference) همهٔ تنظیمات را فهرست می‌کند، هر کدام با پیش‌فرضش و مقداری از چارت Helm که آن را تنظیم می‌کند.

`npm start` دربارهٔ نامی در `config.env` که هیچ بخشی از OneUptime آن را نمی‌خواند هشدار می‌دهد، و تنظیمی را که احتمالاً منظورتان بوده نام می‌برد:

```text
  ! PORT in config.env is not a setting OneUptime reads, so it does nothing. Did you mean ONEUPTIME_HTTP_PORT?
```

این فقط یک هشدار است: OneUptime اجرا می‌شود. `npm run doctor` هم همین را می‌گوید، همراه با راه‌حل. پراب‌ها و Runner، که Docker Compose آن‌ها را اجرا می‌کند، تنظیمات `GLOBAL_PROBE_1_...`، `GLOBAL_PROBE_2_...` و `GLOBAL_RUNNER_...` خودشان را می‌گیرند؛ برای دادن تنظیمی دیگر به یکی از آن‌ها، آن را در یک `docker-compose.override.yml` به `environment` همان سرویس اضافه کنید.

### نام میزبان را تنظیم کنید

`config.env` را باز کنید و `HOST` را روی نام دامنه یا نشانی IP‌ای بگذارید که دیگران برای رسیدن به OneUptime به کار می‌برند، بدون `http://`. `localhost` را فقط برای امتحان OneUptime روی رایانهٔ خودتان نگه دارید. نشانی IPv6 مانند یک نشانی وب درون کروشه نوشته می‌شود و پورت، اگر باشد، پس از آن می‌آید: `HOST=[2001:db8::1]:8080`.

```ini title="config.env"
HOST=oneuptime.example.com
```

### OneUptime را اجرا کنید

:::tabs
@tab npm
```bash
npm start
```
@tab Docker CLI
```bash
sh Scripts/Install/WithConfig.sh docker compose up --remove-orphans -d
```
پیش از نخستین اجرا، رازهای جای‌نگهدار را خودتان جایگزین کنید، همان‌طور که [رازهای تصادفی بسازید](#رازهای-تصادفی-بسازید) نشان می‌دهد: فقط `npm start` این کار را برایتان انجام می‌دهد.

دستور سادهٔ `docker compose` فایل `.env` را می‌خواند، نه `config.env` را. برای اجرای آن بدون `WithConfig.sh`، یک بار یکی را به دیگری پیوند دهید: `ln -s config.env .env`. حتی در این حالت هم‌پوشان کم‌حافظه (`ONEUPTIME_COMPOSE_OVERLAY=low-ram`) را اضافه نمی‌کند و متغیرهایی را که شل شما export کرده بر متغیرهای `.env` مقدم می‌داند. اگر به یکی از این دو متکی هستید، از `npm start` یا `sh Scripts/Install/WithConfig.sh docker compose ...` استفاده کنید.
:::

`npm start` نخست سرور را بررسی می‌کند: Docker، حافظه، فضای دیسک، پورت‌هایی که OneUptime به کار می‌برد و `HOST`. در برابر هر چیزی که جلوی کار کردن OneUptime را بگیرد می‌ایستد و می‌گوید چه چیزی را باید تغییر دهید. سپس به هر راز جای‌نگهدار در `config.env` مقدار تصادفی مخصوص خودش را می‌دهد، OneUptime را اجرا می‌کند و منتظر می‌ماند تا هر بخش پاسخ دهد. نخستین اجرا چند دقیقه طول می‌کشد، چون Docker ایمیج‌ها را دانلود می‌کند و OneUptime پایگاه‌های داده‌اش را می‌سازد. در پایان **OneUptime is up!** و نشانی‌ای را که باید باز کنید نشان می‌دهد.

### نخستین حساب را بسازید

لینک ثبت‌نامی را که `npm start` پس از **OneUptime is up!** چاپ می‌کند، مانند `http://localhost/accounts/register?setup=...`، باز کنید و ثبت‌نام کنید. نخستین حساب یک نمونهٔ تازه، مدیر ارشد آن می‌شود و می‌تواند داشبورد مدیریت را در `/admin` باز کند. فقط لینکی که توکن راه‌اندازی سرور، یعنی `ONEUPTIME_SETUP_TOKEN` در `config.env`، را در خود دارد می‌تواند آن حساب را بسازد: ثبت‌نام بدون آن رد می‌شود، پس کسی که پیش از شما سرورتان را پیدا کند نمی‌تواند خودش را مدیر آن کند. `npm run status-check` لینک را دوباره چاپ می‌کند. وقتی سرور حسابی داشته باشد، دیگر از توکن استفاده نمی‌شود.

برای ساختن حساب بدون مرورگر، پیش از نخستین اجرا `ONEUPTIME_FIRST_ADMIN_EMAIL` و `ONEUPTIME_FIRST_ADMIN_PASSWORD` (۱۵ تا ۱۰۰ نویسه) را در `config.env` تنظیم کنید: OneUptime هنگام اجرا حساب را می‌سازد و سپس می‌توانید گذرواژه را از `config.env` پاک کنید. نصب‌کنندهٔ `https://oneuptime.com/install.sh` آن‌ها را می‌پرسد.

هر کسی که به این صفحه دسترسی داشته باشد می‌تواند پس از شما ثبت‌نام کند. برای جلوگیری از آن، داشبورد مدیریت را باز کنید، به **تنظیمات ← احراز هویت** بروید و **اجازه ثبت‌نام** را خاموش کنید. کسانی که به یک پروژه دعوت می‌کنید همچنان می‌توانند حساب خود را بسازند. برای اینکه ثبت‌نام از نخستین اجرا خاموش باشد، پیش از آن `DISABLE_SIGNUP=true` را در `config.env` تنظیم کنید: OneUptime آن را فقط یک بار، وقتی سرور تازه است، می‌خواند و از آن پس کلید تصمیم می‌گیرد.

سپس راه‌اندازی سرور را در `/admin/setup` تمام کنید، جایی که ایمیل، پیامک و تماس راه‌اندازی و آزمایش می‌شوند: [راه‌اندازی سرور را تمام کنید](/docs/installation/self-hosting-guide#راهاندازی-سرور-را-تمام-کنید) را ببینید.
:::

### رازهای تصادفی بسازید

`config.example.env` هر راز را به‌صورت یک جای‌نگهدار می‌آورد که روی GitHub عمومی است. `npm start` پیش از اجرای هر چیزی به هر کدام مقدار تصادفی مخصوص خودش را می‌دهد و نام تنظیماتی را که پر کرده است می‌گوید:

| تنظیم | از چه چیزی محافظت می‌کند |
| --- | --- |
| `ONEUPTIME_SECRET` | فراخوانی‌های میان سرویس‌های خود OneUptime. |
| `ENCRYPTION_SECRET` | رازهایی که OneUptime ذخیره می‌کند، مانند توکن‌های یکپارچه‌سازی و گذرواژه‌های SMTP، و توکن‌های ورودی که صادر می‌کند. |
| `DATABASE_PASSWORD`، `CLICKHOUSE_PASSWORD`، `VALKEY_PASSWORD` | سه مخزن داده. |
| `REGISTER_PROBE_KEY` | ثبت پراب‌ها در نمونهٔ شما. |
| `GLOBAL_PROBE_1_KEY`، `GLOBAL_PROBE_2_KEY` | پراب‌های سراسری‌ای که Docker Compose می‌تواند اجرا کند (`probe-1` به‌طور پیش‌فرض اجرا می‌شود). |
| `GLOBAL_RUNNER_KEY` | Runner سراسری همراه، که گام‌های JavaScript و اصلاح‌های کد هوش مصنوعی همه پروژه‌ها را اجرا می‌کند. |
| `ONEUPTIME_SETUP_TOKEN` | ساختن نخستین حساب یک سرور تازه، یعنی مدیر آن: فقط لینک ثبت‌نامی که آن را در خود دارد می‌تواند. وقتی سرور حسابی داشته باشد، دیگر به کار نمی‌رود. |

> [!IMPORTANT]
> پس از آنکه OneUptime اجرا شد، رازها را تغییر ندهید. PostgreSQL گذرواژه‌اش را فقط هنگام ساختن پایگاه داده‌اش می‌گیرد، و اگر بعداً فقط `ENCRYPTION_SECRET` را تغییر دهید، هر مقداری که با مقدار قبلی رمزگذاری شده ناخوانا می‌شود: به‌جای آن، آن را با `npm run rotate-encryption-secret` بچرخانید، که هر مقدار ذخیره‌شده را دوباره با کلید تازه رمزگذاری می‌کند. به همین دلیل `npm start` مقدار `DATABASE_PASSWORD` و `ENCRYPTION_SECRET` را فقط در یک نصب تازه تنظیم می‌کند، پیش از آنکه PostgreSQL پایگاه داده‌اش را بسازد.

با Docker CLI، پیش از نخستین اجرا `config.env` را فقط در دسترس خودتان بگذارید و جای‌نگهدارها را خودتان جایگزین کنید:

```bash
chmod 600 config.env
while grep -q "please-change-this-to-random-value" config.env; do
  sed -i "0,/please-change-this-to-random-value/{s/please-change-this-to-random-value/$(openssl rand -hex 32)/}" config.env
done
grep -c "please-change-this" config.env
```

فرمان آخر `0` را چاپ می‌کند: هیچ جای‌نگهداری باقی نمانده است. این حلقه از GNU `sed` استفاده می‌کند که هر سرور Linux آن را دارد و حالت دسترسی فایل را نگه می‌دارد.

## راه‌اندازی HTTPS

OneUptime تا وقتی یکی از سه راه افزودن HTTPS را انتخاب نکنید، HTTP ساده ارائه می‌دهد:

| | گذاشتن گرفتن گواهی به OneUptime | استفاده از گواهی خودتان | استفاده از پراکسی معکوس خودتان |
| --- | --- | --- | --- |
| **TLS کجا پایان می‌یابد** | در `ingress` خود OneUptime، با یک گواهی رایگان Let's Encrypt که خودش تمدید می‌کند | در `ingress` خود OneUptime، با گواهی‌ای که شما به آن می‌دهید: از مرجع صدور گواهی خودتان، یک گواهی wildcard، یا گواهی‌ای که خریده‌اید | پراکسی شما: Caddy، Nginx یا یک متعادل‌کننده بار |
| **به چه نیاز دارید** | یک نام دامنهٔ عمومی که به سرور اشاره کند، و پورت‌های ۸۰ و ۴۴۳ که از اینترنت در دسترس باشند | یک گواهی برای دامنهٔ شما و کلید خصوصی آن | یک پراکسی، و یک گواهی برای دامنهٔ شما |
| **تنظیمات** | `PROVISION_SSL=true`، `HTTP_PROTOCOL=https` | `SSL_CERTIFICATE_FILE`، `SSL_CERTIFICATE_KEY_FILE`، `HTTP_PROTOCOL=https` | `PROVISION_SSL=false`، `HTTP_PROTOCOL=https`، `TRUSTED_PROXY_HOPS=2` |
| **صفحه‌های وضعیت روی دامنه‌های سفارشی** | بدون هیچ راه‌اندازی اضافه‌ای کار می‌کنند | گواهی‌های رایگان با `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt`، یا گواهی‌ای که برای هر دامنه بارگذاری می‌کنید | پراکسی شما باید آن دامنه‌ها را هم ارائه دهد: [دامنه‌های سفارشی پشت پراکسی خودتان](#دامنههای-سفارشی-پشت-پراکسی-خودتان) را ببینید |

اگر صفحه‌های وضعیت یا داشبوردها را روی دامنه‌های سفارشی می‌گذارید، سپردن TLS به OneUptime ساده‌ترین راه است: ingress خودش گواهی آن دامنه‌ها را سفارش می‌دهد و ارائه می‌کند.

با `HTTP_PROTOCOL=https`، OneUptime پیوندهای HTTPS می‌سازد، کوکی‌های ورود را روی HTTPS نگه می‌دارد و به مرورگرها می‌گوید `HOST` شما را فقط از راه HTTPS باز کنند. مرورگر تا یک سال، روی همهٔ پورت‌های آن نام، به این قاعده پایبند می‌ماند؛ پس اگر روزی `HOST` باید دوباره از راه HTTP ساده پاسخ دهد، مدتی پیش از آن `HSTS_MAX_AGE_SECONDS=0` را در `config.env` تنظیم کنید: مرورگرها در بازدید بعدی‌شان این قاعده را فراموش می‌کنند.

### گذاشتن گرفتن گواهی به OneUptime

:::steps
#### دامنهٔ خود را به سرور اشاره دهید

برای دامنهٔ خود یک رکورد DNS از نوع `A` (یا `AAAA` برای IPv6) بسازید که مقدارش نشانی IP عمومی سرور باشد. با رکورد `AAAA`، IPv6 را هم برای OneUptime روشن کنید: [نشانی بازدیدکنندگان](#نشانی-بازدیدکنندگان) را ببینید.

#### گرفتن گواهی را روشن کنید

این مقادیر را در `config.env` تنظیم کنید:

```ini title="config.env"
HOST=oneuptime.example.com
PROVISION_SSL=true
HTTP_PROTOCOL=https
LETS_ENCRYPT_NOTIFICATION_EMAIL=ops@yourdomain.com
```

`HOST` باید یک نام دامنه باشد: OneUptime نمی‌تواند برای یک نشانی IP یا برای `localhost` گواهی بگیرد. اگر `LETS_ENCRYPT_ACCOUNT_KEY` خالی بماند، OneUptime کلید حساب Let's Encrypt خود را خودش می‌سازد و آن را رمزگذاری‌شده با `ENCRYPTION_SECRET` در پایگاه داده‌اش نگه می‌دارد، پس پشتیبان پایگاه داده هم آن را نگه می‌دارد: دستور `npm start` هیچ کلیدی در `config.env` نمی‌نویسد. `LETS_ENCRYPT_NOTIFICATION_EMAIL` اعلان‌های تمدید Let's Encrypt را دریافت می‌کند.

#### با تنظیمات تازه دوباره اجرا کنید

```bash
npm start
```

#### نمونهٔ خود را از راه HTTPS باز کنید

`https://oneuptime.example.com` را باز کنید. OneUptime هنگام اجرا گواهی را سفارش می‌دهد، سپس هر ساعت آن را بررسی می‌کند و وقتی کمتر از ۳۰ روز از اعتبارش مانده باشد، تمدیدش می‌کند. تا رسیدن نخستین گواهی، که معمولاً چند دقیقه طول می‌کشد، ingress یک گواهی موقت خودامضا ارائه می‌دهد و مرورگر به شما هشدار می‌دهد.
:::

### سفارش گواهی از سرور ACME دیگر، یا از راه DNS

OneUptime گواهی `HOST` و گواهی‌های دامنه‌های سفارشی را از Let's Encrypt سفارش می‌دهد، که هر نام را با وصل شدن به آن روی پورت ۸۰ از اینترنت بررسی می‌کند. تنظیماتی در `config.env` این را تغییر می‌دهند:

- **سرور ACME دیگر.** `ACME_DIRECTORY_URL` آن‌ها را از مرجع صدور گواهی خودتان که ACME را پشتیبانی می‌کند سفارش می‌دهد، مانند step-ca، HashiCorp Vault یا Active Directory Certificate Services، که سروری بدون دسترسی به اینترنت هم می‌تواند به آن برسد؛ یا از مرجعی عمومی که پیوند حساب خارجی (external account binding) می‌خواهد، مانند ZeroSSL یا Sectigo.
- **نام `HOST` از راه DNS (DNS-01).** `ACME_DNS_PROVIDER` نام `HOST` را با رکورد TXT به نام `_acme-challenge.<HOST>` اثبات می‌کند، که OneUptime آن را پیش از بررسی از راه API ارائه‌دهندهٔ DNS شما می‌افزاید و پس از آن برمی‌دارد، پس پورت ۸۰ می‌تواند به روی اینترنت بسته بماند. با Cloudflare و Amazon Route 53 کار می‌کند. دامنه‌های سفارشی نام‌هایی متعلق به صاحبان خودشان هستند، در زُن‌هایی که OneUptime نمی‌تواند در آن‌ها بنویسد: آن‌ها همچنان روی پورت ۸۰ بررسی می‌شوند.

آن‌ها را در کنار تنظیمات [گذاشتن گرفتن گواهی به OneUptime](#گذاشتن-گرفتن-گواهی-به-oneuptime) تنظیم کنید و با `npm start` دوباره اجرا کنید. یک `config.env` که از پیش از این تنظیمات مانده است خط‌های آن‌ها را ندارد: `npm run update` آن‌ها را می‌افزاید.

#### سرور ACME خودتان

برای نمونه با step-ca، روی شبکه‌ای که اینترنت به آن نمی‌رسد:

```ini title="config.env"
HOST=oneuptime.example.internal
PROVISION_SSL=true
HTTP_PROTOCOL=https
ACME_DIRECTORY_URL=https://ca.example.internal/acme/acme/directory
TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem
```

OneUptime از راه HTTPS به سرور ACME وصل می‌شود، پس باید به گواهی آن سرور اعتماد کند: گواهی ریشهٔ مرجع صدور گواهی خود را در فایلی بگذارید که `TRUSTED_CA_CERTIFICATES_FILE` نام می‌برد ([اعتماد به مرجع صدور گواهی خودتان](#اعتماد-به-مرجع-صدور-گواهی-خودتان) را ببینید). بدون آن، سفارش شکست می‌خورد و این را می‌گوید. سپس سرور ACME نام `HOST` را روی پورت ۸۰ سرور بررسی می‌کند، یا با `ACME_DNS_PROVIDER` از راه DNS. مرورگرها وقتی به گواهی اعتماد می‌کنند که دستگاه‌هایی که روی آن‌ها اجرا می‌شوند به مرجع صدور گواهی شما اعتماد داشته باشند، و `npm run doctor` هم آن را با همان فایل می‌سنجد.

برای سرور ACME که پیوند حساب خارجی می‌خواهد، شناسهٔ کلید و کلید HMAC را که به شما نشان می‌دهد تنظیم کنید، اینجا مقدارهای ZeroSSL:

```ini title="config.env"
ACME_DIRECTORY_URL=https://acme.zerossl.com/v2/DV90
ACME_EAB_KID=your-eab-key-id
ACME_EAB_HMAC_KEY=your-eab-hmac-key
```

OneUptime فقط وقتی از Let's Encrypt سفارش می‌دهد، سفارش‌هایش را با فاصله می‌فرستد تا در محدودیت‌های نرخ Let's Encrypt بماند. گواهی‌ای که کمتر از ۹۰ روز عمر دارد، مانند گواهی‌های step-ca (۲۴ ساعت، مگر آنکه تغییرش دهید)، درست مانند یک گواهی ۹۰ روزه در همان بخش از عمرش تمدید می‌شود و **سلامت OneUptime** و `npm run doctor` دربارهٔ آن هشدار می‌دهند: گواهی `HOST` در یک‌سوم پایانی عمرش تمدید می‌شود، یعنی ۸ ساعت پیش از انقضای یک گواهی ۲۴ ساعته.

#### اثبات نام HOST از راه DNS

با Cloudflare، در **My Profile > API Tokens** یک توکن API با مجوزهای **Zone > Zone > Read** و **Zone > DNS > Edit** برای زُنی که `HOST` در آن است بسازید:

```ini title="config.env"
ACME_DNS_PROVIDER=cloudflare
ACME_DNS_CLOUDFLARE_API_TOKEN=your-api-token
```

با Amazon Route 53، کلید دسترسی یک کاربر IAM را بدهید:

```ini title="config.env"
ACME_DNS_PROVIDER=route53
ACME_DNS_ROUTE53_ACCESS_KEY_ID=your-access-key-id
ACME_DNS_ROUTE53_SECRET_ACCESS_KEY=your-secret-access-key
# Optional: found by HOST's name when empty.
ACME_DNS_ROUTE53_HOSTED_ZONE_ID=Z0123456789ABCDEFGHIJ
```

روی یک نمونهٔ EC2، کلید دسترسی را خالی بگذارید تا به‌جای آن نقش پروفایل نمونه به کار رود، و محدودیت hop متادیتای نمونه را روی ۲ بگذارید تا کانتینرها به آن برسند. کاربر یا نقش IAM به این مجوزها نیاز دارد:

```json
{
  "Version": "2012-10-17",
  "Statement": [
    {
      "Effect": "Allow",
      "Action": "route53:ChangeResourceRecordSets",
      "Resource": "arn:aws:route53:::hostedzone/Z0123456789ABCDEFGHIJ"
    },
    {
      "Effect": "Allow",
      "Action": ["route53:GetChange", "route53:ListHostedZonesByName"],
      "Resource": "*"
    }
  ]
}
```

OneUptime صبر می‌کند تا Route 53 رکورد را روی همهٔ سرورهای نامش ارائه دهد، و سپس سرور ACME آن را بررسی می‌کند. وقتی سفارشی شکست می‌خورد، **سلامت OneUptime** در داشبورد مدیریت دلیلش را همان‌طور که ارائه‌دهندهٔ DNS پاسخ داده می‌گوید: توکن یا کلیدی که نمی‌پذیرد، مجوزی که کم است، یا نبودن زُنی که `HOST` در آن باشد. رکوردی که OneUptime پس از یک سفارش نتواند بردارد آسیبی نمی‌زند: لاگ آن را نام می‌برد، و می‌توانید خودتان دستی برش دارید.

### استفاده از گواهی خودتان

ingress در OneUptime، `HOST` را با گواهی‌ای که از قبل دارید از راه HTTPS ارائه می‌دهد: گواهی‌ای که مرجع صدور گواهی خودتان صادر کرده، یک گواهی wildcard، یا گواهی‌ای که خریده‌اید. هیچ پراکسی‌ای جلوی آن قرار نمی‌گیرد و چیزی از Let's Encrypt سفارش داده نمی‌شود.

:::steps
#### گواهی را در پوشهٔ certs بگذارید

گواهی را همراه با زنجیره‌اش در پی آن، و کلید خصوصی‌اش را در پوشهٔ `certs` از پوشهٔ OneUptime کپی کنید، و کلید را فقط در دسترس مالکش نگه دارید:

```bash
cp /path/to/fullchain.pem certs/oneuptime.crt
cp /path/to/privkey.pem certs/oneuptime.key
chmod 600 certs/oneuptime.key
```

هر دو فایل در قالب PEM هستند. فایل گواهی با `-----BEGIN CERTIFICATE-----` شروع می‌شود: نخست گواهی دامنهٔ شما، سپس گواهی‌های مرجع‌هایی که آن را صادر کرده‌اند، همان‌طور که `fullchain.pem` آن‌ها را نگه می‌دارد. فایل کلید با `-----BEGIN PRIVATE KEY-----`، یا خطی مانند آن، شروع می‌شود و عبارت عبور ندارد، چون ingress نمی‌تواند آن را وارد کند: `openssl pkey -in key.pem -out key-without-passphrase.pem` آن را بدون عبارت عبور می‌نویسد. یک فایل `.pfx` یا `.p12` هر دو را با `openssl pkcs12 -in cert.pfx -nokeys -out oneuptime.crt` و `openssl pkcs12 -in cert.pfx -nocerts -nodes -out oneuptime.key` می‌دهد. Git به فایل‌های شما در پوشهٔ `certs` دست نمی‌زند.

#### نام فایل‌ها را در config.env بنویسید

```ini title="config.env"
HOST=oneuptime.example.com
HTTP_PROTOCOL=https
PROVISION_SSL=false
SSL_CERTIFICATE_FILE=./certs/oneuptime.crt
SSL_CERTIFICATE_KEY_FILE=./certs/oneuptime.key
```

گواهی باید `HOST` را پوشش دهد: نام آن را، یا یک wildcard مانند `*.example.com`. هر دو مسیر با `./certs/` شروع می‌شوند: Docker Compose آن پوشه را، فقط برای خواندن، در ingress سوار می‌کند، و هیچ پوشهٔ دیگری از این سرور را نه. یک `config.env` که از پیش از این تنظیمات مانده است این خط‌ها را ندارد: `npm run update` آن‌ها را می‌افزاید.

#### با تنظیمات تازهٔ گواهی دوباره اجرا کنید

```bash
npm start
```

`npm start` نخست فایل‌ها را بررسی می‌کند، همان‌طور که ingress بررسی می‌کند. وقتی فایلی نباشد، وقتی کلید متعلق به گواهی نباشد، وقتی گواهی `HOST` را پوشش ندهد، منقضی شده باشد یا پس از زنجیره‌اش آمده باشد، و وقتی `PROVISION_SSL=true` گواهی دیگری هم برای `HOST` سفارش دهد، متوقف می‌شود. می‌گوید چه چیزی را تغییر دهید، و وقتی ایرادی نیست، اینکه `HOST` با کدام گواهی ارائه می‌شود. `npm run doctor` همین را می‌گوید.

#### نمونهٔ خود را باز کنید و گواهی‌تان را ببینید

`https://oneuptime.example.com` را باز کنید. مرورگرتان گواهی شما را نشان می‌دهد.
:::

برای تمدید گواهی، فایل‌های تازه را با همان نام‌ها روی فایل‌های قدیمی کپی کنید. ingress هر دقیقه آن‌ها را دوباره می‌خواند و ظرف یکی دو دقیقه، بدون راه‌اندازی دوباره، گواهی تازه را ارائه می‌دهد. فقط جفتی را ارائه می‌دهد که از بررسی‌هایش بگذرد: برای نمونه، گواهی تمدیدشده با کلید قدیمی ارائه نمی‌شود. در آن صورت ingress گواهی‌ای را که دارد نگه می‌دارد و دلیلش را در لاگ خود، `docker compose logs ingress`، می‌گوید.

**سلامت OneUptime** در داشبورد مدیریت ۱۴ روز پیش از انقضای گواهی‌ای که `HOST` با آن ارائه می‌شود هشدار می‌دهد و به مدیران سرور ایمیل می‌فرستد. همچنین اگر ingress به‌جای آن گواهی موقت خودش را ارائه دهد، که وقتی پیش می‌آید که هرگز نتوانسته گواهی شما را ارائه دهد، این را می‌گوید و اینکه کجا را باید بررسی کرد.

[شروع سریع مستقل](#شروع-سریع-مستقل-بدون-کلون-بدون-nodejs) پوشهٔ `certs` کنار `compose.quickstart.yml` را به همین شکل در ingress خود سوار می‌کند: فایل‌ها را آنجا کپی کنید، همان خط‌ها را در `.env` آن بگذارید و `docker compose -f compose.quickstart.yml up -d` را اجرا کنید. اگر پوشه نباشد، Docker وقتی شروع سریع راه می‌افتد آن را می‌سازد، و در لینوکس مالکش root است: برای کپی فایل‌ها در آن بدون `sudo`، اول خودتان آن را با `mkdir certs` بسازید. شروع سریع `npm start` ندارد که فایل‌ها را بررسی کند: وقتی ingress آن‌ها را ارائه نمی‌دهد، `docker compose -f compose.quickstart.yml logs ingress` دلیلش را می‌گوید.

### استفاده از پراکسی معکوس خودتان

این گام‌ها پراکسی را روی همان سروری اجرا می‌کنند که OneUptime روی آن است. اگر پراکسی شما روی ماشین دیگری اجرا می‌شود، گام نخست را رد کنید، پراکسی را به پورت ۸۰ این سرور نشانه بروید و با فایروال ارائه‌دهندهٔ ابری خود بگذارید فقط پراکسی به پورت‌های ۸۰ و ۴۴۳ برسد: بازدیدکننده‌ای که بدون گذر از پراکسی به OneUptime می‌رسد، می‌تواند نشانی‌ای را برگزیند که OneUptime او را با آن می‌شمارد.

:::steps
#### ingress را از پورت‌های ۸۰ و ۴۴۳ جابه‌جا کنید

پراکسی به پورت‌های ۸۰ و ۴۴۳ نیاز دارد، پس ingress را به پورت‌های دیگری ببرید و آن‌ها را فقط روی نشانی loopback این سرور، `127.0.0.1`، منتشر کنید تا بازدیدکنندگان فقط از راه پراکسی شما به OneUptime برسند:

```ini title="config.env"
ONEUPTIME_HTTP_PORT=127.0.0.1:8080
STATUS_PAGE_HTTPS_PORT=127.0.0.1:8443
ONEUPTIME_OTLP_GRPC_PORT=127.0.0.1:4317
```

خط آخر پورت OTLP روی gRPC را هم روی نشانی loopback نگه می‌دارد، جایی که [پراکسی شما به آن می‌رسد](#از-راه-پراکسی-خودتان).

پراب از شبکهٔ میزبان استفاده می‌کند و از راه `http://localhost` به OneUptime می‌رسد. `npm start` آن را به پورت تازهٔ ingress، یعنی `http://localhost:8080`، می‌برد و این را اعلام می‌کند.

#### به OneUptime بگویید پشت یک پراکسی است

```ini title="config.env"
HOST=oneuptime.example.com
HTTP_PROTOCOL=https
PROVISION_SSL=false
TRUSTED_PROXY_HOPS=2
```

`HTTP_PROTOCOL=https` باعث می‌شود پیوندهایی که OneUptime می‌سازد از HTTPS استفاده کنند. `TRUSTED_PROXY_HOPS=2` پراکسی شما و ingress در OneUptime را می‌شمارد، تا OneUptime نشانی واقعی بازدیدکننده را برای فهرست‌های مجاز IP و محدودیت‌های نرخ بخواند. برای هر پراکسی دیگری که چیزی به `X-Forwarded-For` می‌افزاید، مانند یک CDN یا یک متعادل‌کننده بار، یکی اضافه کنید.

#### OneUptime را روی پورت‌های تازه دوباره اجرا کنید

```bash
npm start
```

`npm start` OneUptime را همان‌جایی بررسی می‌کند که ingress اکنون به آن گوش می‌دهد، یعنی `127.0.0.1:8080`، و با **OneUptime is up!** تمام می‌شود.

اکنون فقط همین سرور به ingress می‌رسد. ingress درخواست‌ها را بر اساس نام میزبان هدایت می‌کند: فقط `HOST` و `localhost` به کل برنامه می‌رسند، و هر نام دیگری، حتی نشانی `127.0.0.1`، به‌عنوان دامنهٔ یک صفحهٔ وضعیت در نظر گرفته می‌شود. برای همین پراکسی شما `HOST` را، یعنی نامی که مرورگر خواسته است، منتقل می‌کند، پراب `http://localhost:8080` را فرا می‌خواند، و بررسی‌ای که `npm start` با آن تمام می‌شود، مانند `npm run doctor`، با نام میزبان `localhost:8080` به `127.0.0.1:8080` وصل می‌شود.

#### پراکسی را پیکربندی کنید

:::tabs
@tab Caddy
```text title="Caddyfile"
oneuptime.example.com {
	reverse_proxy localhost:8080
}
```
Caddy گواهی را خودش می‌گیرد و تمدید می‌کند، HTTP را به HTTPS هدایت می‌کند و اتصال‌های WebSocket را عبور می‌دهد. پس از تغییر فایل، Caddy را دوباره بارگذاری کنید، برای نمونه با `sudo systemctl reload caddy`.

`config.env` تنظیمات گام‌های بالا را نگه می‌دارد: `HTTP_PROTOCOL=https`، `PROVISION_SSL=false` و `TRUSTED_PROXY_HOPS=2`، که Caddy و ingress را می‌شمارد. سپس `npm run doctor -- --all` می‌گوید `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Nginx
```nginx title="/etc/nginx/conf.d/oneuptime.conf"
map $http_upgrade $oneuptime_connection_upgrade {
    default upgrade;
    ""      close;
}

server {
    listen 80;
    listen [::]:80;
    server_name oneuptime.example.com;
    return 301 https://$host$request_uri;
}

server {
    listen 443 ssl http2;
    listen [::]:443 ssl http2;
    server_name oneuptime.example.com;

    ssl_certificate     /etc/letsencrypt/live/oneuptime.example.com/fullchain.pem;
    ssl_certificate_key /etc/letsencrypt/live/oneuptime.example.com/privkey.pem;

    # The limits OneUptime's own ingress uses.
    client_max_body_size 50M;
    proxy_read_timeout 300s;
    proxy_send_timeout 300s;

    proxy_http_version 1.1;
    proxy_set_header Host $host;
    proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
    proxy_set_header X-Forwarded-Proto $scheme;
    proxy_set_header Upgrade $http_upgrade;
    proxy_set_header Connection $oneuptime_connection_upgrade;

    location / {
        proxy_pass http://127.0.0.1:8080;
    }

    # OpenTelemetry over gRPC.
    location /opentelemetry.proto.collector. {
        grpc_pass grpc://127.0.0.1:4317;
    }
}
```
مسیرهای گواهی همان جایی است که Certbot گواهی Let's Encrypt را می‌گذارد؛ اگر گواهی شما از جای دیگری آمده است، مسیرهای خودش را به کار ببرید. فایل را بررسی کنید و Nginx را با `sudo nginx -t && sudo systemctl reload nginx` دوباره بارگذاری کنید.

در Red Hat Enterprise Linux، سیستم‌های ساخته‌شده از آن مانند Rocky Linux و AlmaLinux، و Fedora، SELinux نمی‌گذارد Nginx به OneUptime وصل شود، و بازدیدکننده‌ها **502 Bad Gateway** می‌گیرند تا وقتی که `sudo setsebool -P httpd_can_network_connect on` را اجرا کنید.

`config.env` تنظیمات گام‌های بالا را نگه می‌دارد: `HTTP_PROTOCOL=https`، `PROVISION_SSL=false` و `TRUSTED_PROXY_HOPS=2`، که Nginx و ingress را می‌شمارد. سپس `npm run doctor -- --all` می‌گوید `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Traefik
Traefik را روی این سرور به‌صورت یک سرویس اجرا کنید، یا در کانتینری با `network_mode: host`، تا به `127.0.0.1:8080` برسد. پیکربندی ایستای آن نقطه‌های ورود، یک resolver گواهی و یک مهلت خواندن طولانی‌تر را تعیین می‌کند، و یک فایل پیکربندی پویا `HOST` را به OneUptime می‌فرستد:

```yaml title="/etc/traefik/traefik.yml"
entryPoints:
  web:
    address: ":80"
    http:
      redirections:
        entryPoint:
          to: websecure
          scheme: https
  websecure:
    address: ":443"
    transport:
      respondingTimeouts:
        readTimeout: 300s

certificatesResolvers:
  letsencrypt:
    acme:
      email: ops@example.com
      storage: /etc/traefik/acme.json
      httpChallenge:
        entryPoint: web

providers:
  file:
    directory: /etc/traefik/dynamic
```

```yaml title="/etc/traefik/dynamic/oneuptime.yml"
http:
  routers:
    oneuptime:
      rule: Host(`oneuptime.example.com`)
      entryPoints:
        - websecure
      service: oneuptime
      tls:
        certResolver: letsencrypt
  services:
    oneuptime:
      loadBalancer:
        servers:
          - url: http://127.0.0.1:8080
```
Traefik گواهی را خودش می‌گیرد و تمدید می‌کند، نام میزبان را منتقل می‌کند، `X-Forwarded-Proto` و `X-Forwarded-For` را به‌جای هر مقداری که بازدیدکننده بفرستد تنظیم می‌کند، و اتصال‌های WebSocket و جریان‌های MCP را عبور می‌دهد. از Traefik 3 به بعد، درخواستی را که ظرف ۶۰ ثانیه خوانده نشده باشد، مانند یک بارگذاری طولانی، پایان می‌دهد: `readTimeout` همان ۳۰۰ ثانیهٔ ingress خود OneUptime را به آن می‌دهد. هیچ بدنهٔ درخواستی را محدود نمی‌کند، و ingress در OneUptime بدنهٔ بزرگ‌تر از ۵۰ MB را رد می‌کند. پس از تغییر پیکربندی ایستای Traefik آن را دوباره راه‌اندازی کنید؛ فایل پویا را خودش دوباره می‌خواند.

برچسب‌های Docker روی ingress در OneUptime می‌توانند جای فایل پویا را بگیرند. برای این کار، در پیکربندی ایستا به‌جای `file`، Docker را به‌عنوان provider بنویسید، و وقتی Traefik در کانتینر اجرا می‌شود `/var/run/docker.sock` را در آن mount کنید:

```yaml title="/etc/traefik/traefik.yml"
providers:
  docker:
    exposedByDefault: false
```

`docker-compose.override.yml` را کنار `docker-compose.yml` بسازید، یا این را به فایلی که دارید بیفزایید؛ `npm start` و `npm run update` آن را می‌خوانند:

```yaml title="docker-compose.override.yml"
services:
  ingress:
    labels:
      - traefik.enable=true
      - traefik.http.routers.oneuptime.rule=Host(`oneuptime.example.com`)
      - traefik.http.routers.oneuptime.entrypoints=websecure
      - traefik.http.routers.oneuptime.tls.certresolver=letsencrypt
      - traefik.http.services.oneuptime.loadbalancer.server.port=7849
```

سپس `npm start` را اجرا کنید. نقطه‌های ورود، resolver گواهی و مهلت خواندن در پیکربندی ایستا می‌مانند، چون برچسب‌ها نمی‌توانند آن‌ها را تعیین کنند. `7849` پورتی است که ingress درون کانتینر خود HTTP را روی آن می‌پذیرد.

اگر پراکسی Cloudflare هم جلوی Traefik است، نشانی‌های Cloudflare را زیر `forwardedHeaders.trustedIPs` نقطهٔ ورود فهرست کنید تا Traefik نشانی بازدیدکننده‌ای را که Cloudflare می‌فرستد نگه دارد، و `TRUSTED_PROXY_HOPS=3` را تنظیم کنید: Cloudflare، Traefik و ingress.

`config.env` تنظیمات گام‌های بالا را نگه می‌دارد: `HTTP_PROTOCOL=https`، `PROVISION_SSL=false` و `TRUSTED_PROXY_HOPS=2`، که Traefik و ingress را می‌شمارد. سپس `npm run doctor -- --all` می‌گوید `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab HAProxy
HAProxy گواهی را همراه با زنجیره‌اش در پی آن، و کلیدش را از یک فایل می‌خواند: `cat fullchain.pem privkey.pem > /etc/haproxy/certs/oneuptime.example.com.pem`. بخش `global` فایل `/etc/haproxy/haproxy.cfg` را نگه دارید، و این بخش‌ها را پس از آن، به‌جای بقیه، بگذارید:

```text title="/etc/haproxy/haproxy.cfg"
defaults
    mode http
    option forwardfor
    timeout connect 5s
    timeout client  300s
    timeout server  300s
    # WebSocket connections stay open this long while quiet.
    timeout tunnel  1h

frontend oneuptime_http
    bind :::80 v4v6
    http-request redirect scheme https code 301

frontend oneuptime_https
    bind :::443 v4v6 ssl crt /etc/haproxy/certs/oneuptime.example.com.pem alpn h2,http/1.1
    http-request set-header X-Forwarded-Proto https
    default_backend oneuptime

backend oneuptime
    server ingress 127.0.0.1:8080
```
`:::443 v4v6` بازدیدکننده‌ها را روی IPv6 و IPv4 می‌پذیرد. HAProxy نام میزبان را همان‌طور که مرورگر فرستاده منتقل می‌کند، `option forwardfor` نشانی بازدیدکننده را به `X-Forwarded-For` می‌افزاید، و `timeout tunnel` اتصال‌های WebSocket را تا وقتی ساکت‌اند باز نگه می‌دارد. هیچ بدنهٔ درخواستی را محدود نمی‌کند، و ingress در OneUptime بدنهٔ بزرگ‌تر از ۵۰ MB را رد می‌کند. فایل را بررسی کنید و HAProxy را با `haproxy -c -f /etc/haproxy/haproxy.cfg && sudo systemctl reload haproxy` دوباره بارگذاری کنید.

`config.env` تنظیمات گام‌های بالا را نگه می‌دارد: `HTTP_PROTOCOL=https`، `PROVISION_SSL=false` و `TRUSTED_PROXY_HOPS=2`، که HAProxy و ingress را می‌شمارد. سپس `npm run doctor -- --all` می‌گوید `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Apache
روی Debian و Ubuntu، ماژول‌هایی را که سایت نیاز دارد روشن کنید:

```bash
sudo a2enmod ssl http2 proxy proxy_http headers
```

```apache title="/etc/apache2/sites-available/oneuptime.conf"
<VirtualHost *:80>
    ServerName oneuptime.example.com
    Redirect permanent / https://oneuptime.example.com/
</VirtualHost>

<VirtualHost *:443>
    ServerName oneuptime.example.com
    Protocols h2 http/1.1

    SSLEngine on
    SSLCertificateFile    /etc/letsencrypt/live/oneuptime.example.com/fullchain.pem
    SSLCertificateKeyFile /etc/letsencrypt/live/oneuptime.example.com/privkey.pem

    # The host name the browser sent, the scheme, and the limits OneUptime's own ingress uses.
    ProxyPreserveHost On
    RequestHeader set X-Forwarded-Proto "https"
    ProxyTimeout 300
    LimitRequestBody 52428800

    # Some page addresses hold a name with a slash in it, such as qemu%2F100.
    AllowEncodedSlashes NoDecode

    # Everything goes to OneUptime, WebSocket connections included.
    ProxyPass        / http://127.0.0.1:8080/ nocanon upgrade=websocket
    ProxyPassReverse / http://127.0.0.1:8080/
</VirtualHost>
```
Apache نشانی بازدیدکننده را خودش به `X-Forwarded-For` می‌افزاید. `upgrade=websocket` به Apache نسخهٔ ۲.۴.۴۷ یا جدیدتر نیاز دارد. مسیرهای گواهی همان جایی است که Certbot گواهی Let's Encrypt را می‌گذارد؛ اگر گواهی شما از جای دیگری آمده است، مسیرهای خودش را به کار ببرید. سایت را روشن کنید و Apache را با `sudo a2ensite oneuptime && sudo apachectl configtest && sudo systemctl reload apache2` دوباره بارگذاری کنید.

در Red Hat Enterprise Linux، سیستم‌های ساخته‌شده از آن مانند Rocky Linux و AlmaLinux، و Fedora، SELinux نمی‌گذارد Apache به OneUptime وصل شود، و بازدیدکننده‌ها **503 Service Unavailable** می‌گیرند تا وقتی که `sudo setsebool -P httpd_can_network_connect on` را اجرا کنید.

`config.env` تنظیمات گام‌های بالا را نگه می‌دارد: `HTTP_PROTOCOL=https`، `PROVISION_SSL=false` و `TRUSTED_PROXY_HOPS=2`، که Apache و ingress را می‌شمارد. سپس `npm run doctor -- --all` می‌گوید `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Cloudflare Tunnel
Cloudflare در لبهٔ شبکهٔ خود TLS را پایان می‌دهد، و `cloudflared` روی این سرور هر درخواست را به ingress می‌رساند، پس لازم نیست هیچ پورتی از این سرور به روی اینترنت باز باشد. تونل را با `cloudflared tunnel create oneuptime` بسازید، که فایل اعتبارنامه‌اش را می‌نویسد، و `HOST` را با `cloudflared tunnel route dns oneuptime oneuptime.example.com` به آن نشانه بروید. سپس فایل اعتبارنامه را به `/etc/cloudflared` ببرید، و `HOST` را به ingress بفرستید:

```yaml title="/etc/cloudflared/config.yml"
tunnel: <tunnel ID>
credentials-file: /etc/cloudflared/<tunnel ID>.json

ingress:
  - hostname: oneuptime.example.com
    service: http://localhost:8080
  - service: http_status:404
```
`cloudflared` را روی این سرور به‌صورت یک سرویس اجرا کنید، یا در کانتینری با `network_mode: host`، تا به `localhost:8080` برسد، و پس از تغییر فایل آن را دوباره راه‌اندازی کنید. اگر تونل را به‌جای آن از داشبورد Cloudflare مدیریت می‌کنید، `HOST` را همان‌جا به سرویس `http://localhost:8080` بفرستید.

Cloudflare نام میزبان را منتقل می‌کند، `X-Forwarded-Proto` را می‌فرستد، نشانی بازدیدکننده را به `X-Forwarded-For` می‌افزاید، و اتصال‌های WebSocket را عبور می‌دهد. وقتی پاسخ OneUptime به درخواستی بیش از ۱۰۰ ثانیه طول بکشد، Cloudflare آن را با خطای 524 پایان می‌دهد، در حالی که ingress خود OneUptime ۳۰۰ ثانیه صبر می‌کند. در پلن‌های Free و Pro خود، بدنهٔ درخواست تا ۱۰۰ MB را می‌پذیرد، بیشتر از ۵۰ MB که ingress در OneUptime می‌پذیرد.

Cloudflare فقط نام‌هایی را منتقل می‌کند که خودش ارائه می‌دهد: صفحه‌های وضعیت، داشبوردها و فرم‌هایی که روی دامنه‌های خودشان هستند فقط به‌صورت زُن‌های حساب Cloudflare شما به تونل می‌رسند، که هر کدام با قاعدهٔ جداگانه‌ای بالای قاعدهٔ آخر به تونل هدایت می‌شود، یا به‌صورت نام‌های میزبان سفارشی Cloudflare for SaaS.

`config.env` تنظیمات گام‌های بالا را نگه می‌دارد: `HTTP_PROTOCOL=https`، `PROVISION_SSL=false` و `TRUSTED_PROXY_HOPS=2`، که Cloudflare و ingress را می‌شمارد، چون `cloudflared` هیچ نشانی‌ای به `X-Forwarded-For` نمی‌افزاید. سپس `npm run doctor -- --all` می‌گوید `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab AWS ALB
در یک Application Load Balancer، TLS با گواهی‌ای از AWS Certificate Manager پایان می‌یابد و هر درخواست به پورت ۸۰ این سرور فرستاده می‌شود. مانند هر پراکسی روی ماشینی دیگر، گام نخست بالا را رد کنید: ingress روی پورت‌های ۸۰ و ۴۴۳ می‌ماند، و فقط گروه امنیتی متعادل‌کننده بار اجازه دارد به آن‌ها برسد. متعادل‌کننده بار را با این‌ها برپا کنید:

- یک گروه هدف با پروتکل `HTTP` و پورت `80`، با این سرور به‌عنوان هدفش، و بررسی‌های سلامت روی مسیر `/status/live`، که OneUptime با هر نام میزبانی به آن پاسخ می‌دهد.
- یک شنونده برای `HTTPS` روی پورت ۴۴۳، با گواهی شما، که به گروه هدف می‌فرستد، و یکی برای `HTTP` روی پورت ۸۰ که به HTTPS هدایت می‌کند.
- مهلت بی‌کاری ۳۰۰ ثانیه در ویژگی‌های متعادل‌کننده بار، به‌جای ۶۰، به اندازهٔ زمانی که ingress خود OneUptime برای کندترین پاسخ‌هایش صبر می‌کند.

متعادل‌کننده بار نام میزبان را منتقل می‌کند، `X-Forwarded-Proto` را می‌فرستد، نشانی بازدیدکننده را به `X-Forwarded-For` می‌افزاید، و اتصال‌های WebSocket را عبور می‌دهد. هیچ بدنهٔ درخواستی را محدود نمی‌کند، و ingress در OneUptime بدنهٔ بزرگ‌تر از ۵۰ MB را رد می‌کند.

`config.env` تنظیمات گامی را نگه می‌دارد که به OneUptime می‌گوید پشت یک پراکسی است: `HTTP_PROTOCOL=https`، `PROVISION_SSL=false` و `TRUSTED_PROXY_HOPS=2`، که متعادل‌کننده بار و ingress را می‌شمارد. سپس `npm run doctor -- --all` می‌گوید `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
:::

هر یک از این‌ها `X-Forwarded-Proto` را می‌فرستد، که به OneUptime می‌گوید بازدیدکننده از راه HTTPS آمده است. هر پراکسی دیگری هم باید آن را بفرستد، وگرنه کوکی‌های ورود صفحه‌های وضعیت و داشبوردهای روی دامنه‌های سفارشی شما روی HTTPS نگه داشته نمی‌شوند.

#### نمونهٔ خود را از راه پراکسی باز کنید

`https://oneuptime.example.com` را باز کنید. باید صفحهٔ ورود OneUptime را ببینید که با گواهی پراکسی شما ارائه شده است.
:::

> [!NOTE]
> OpenTelemetry هم از راه پراکسی شما به OneUptime می‌رسد: روی HTTP در `/otlp`، و روی gRPC همان‌طور که [از راه پراکسی خودتان](#از-راه-پراکسی-خودتان) می‌گوید.

### عبور دادن پراب‌ها، عامل‌ها و CLI از دیوار آتش

یک دیوار آتش برنامهٔ وب جلوی OneUptime، مانند آنِ Cloudflare یا AWS WAF، ممکن است درخواست‌هایی را که از مرورگر نمی‌آیند رد کند. برنامه‌های OneUptime در هدر `User-Agent` هر درخواست نام خود را می‌گویند، پس می‌توانید قاعده‌ای بنویسید که آن‌ها را عبور دهد:

| برنامه | `User-Agent` |
| --- | --- |
| [پراب‌ها](/docs/probe/custom-probe) | `OneUptime-Probe/19.0.0` |
| عامل‌ها روی [سرورها](/docs/monitor/server-monitor)، [میزبان‌های Docker](/docs/telemetry/docker-host) و [کلاسترهای Kubernetes](/docs/telemetry/kubernetes-agent) شما | `OneUptime-Agent/19.0.0` |
| عامل هوش مصنوعی Kubernetes | `oneuptime-kubernetes-ai-agent/19.0.0` |
| دیگر [عامل‌های هوش مصنوعی زیرساخت](/docs/ai/infrastructure-ai-agents) | `oneuptime-resource-ai-agent/19.0.0` |
| [Runnerها](/docs/runbooks/agents) | `OneUptime-Runner/19.0.0` |
| [CLI](/docs/cli/index) | `OneUptime-CLI/19.0.0` |
| [درگاه صوتی SIP](/docs/self-hosted/air-gapped-sms-and-calls) | `OneUptime-SipVoiceGateway/19.0.0` |
| `npm run doctor`, `oneuptime backup-check-in` | `OneUptime/19.0.0` |

هر نام را تا ممیز آن مقایسه کنید: نسخهٔ پس از آن با هر انتشار تغییر می‌کند. هر کسی می‌تواند این نام‌ها را بفرستد، پس بگذارید قاعده فقط بررسی‌های مربوط به ربات‌ها و مرورگرها را کنار بگذارد؛ کلید هر برنامه را خودِ OneUptime بررسی می‌کند. OpenTelemetry Collectorها و SDKها نام‌های خودشان را می‌فرستند، و آنچه یک پراب [برای سامانه‌های دیگر می‌گذراند](/docs/probe/incoming-request-ingress) همان `User-Agent` فرستنده‌اش را نگه می‌دارد.

### دامنه‌های سفارشی پشت پراکسی خودتان

صفحه‌های وضعیت، داشبوردها و فرم‌هایی که روی دامنه‌های خودشان هستند هم از راه پراکسی شما به OneUptime می‌رسند، پس پراکسی باید هر یک از آن دامنه‌ها را از راه HTTPS ارائه دهد. دو چیدمان این کار را انجام می‌دهند، بی‌آنکه وقتی کسی دامنه‌ای می‌افزاید پراکسی تغییری کند، و فقط برای دامنه‌ای که OneUptime رکورد CNAME آن را تأیید کرده است:

| | Caddy گواهی‌ها را سفارش می‌دهد | HAProxy دامنه‌ها را به OneUptime می‌سپارد |
| --- | --- | --- |
| **چه کسی گواهی یک دامنه را سفارش می‌دهد** | Caddy، نخستین باری که کسی دامنه را باز می‌کند | OneUptime، از Let's Encrypt، پس از آنکه دامنه تأیید شد |
| **گواهی HOST** | گواهی Caddy | گواهی پراکسی شما |
| **تنظیمات** | همان تنظیمات گام‌های بالا | `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt`، `INGRESS_PROXY_PROTOCOL=true`، `TRUSTED_PROXY_HOPS=1` |

Nginx هیچ‌کدام را انجام نمی‌دهد: گواهی سفارش نمی‌دهد، و وقتی TLS را برای `HOST` پایان می‌دهد نمی‌تواند هم‌زمان نام‌های دیگر را دست‌نخورده منتقل کند و همچنان نشانی هر بازدیدکننده را به OneUptime بگوید. پشت Nginx، برای هر دامنه زیر **فیلدهای بیشتر** آن یک گواهی بارگذاری کنید، یا به‌جای آن Caddy یا HAProxy را جلوی OneUptime بگذارید.

#### بگذارید Caddy گواهی‌ها را سفارش دهد

Caddy پیش از آنکه برای نامی که گواهی ندارد گواهی سفارش دهد، از OneUptime می‌پرسد. `GET /status-page-api/custom-domain-allowed?domain=<name>` برای دامنهٔ یک صفحهٔ وضعیت، یک داشبورد یا یک فرم که OneUptime رکورد CNAME آن را تأیید کرده است `200` پاسخ می‌دهد، و برای هر نام دیگری `404`، پس هیچ‌کس نمی‌تواند Caddy را وادار کند برای نام‌های دلخواه خودش گواهی سفارش دهد. Caddyfile گام‌های بالا را با این جایگزین کنید:

```text title="Caddyfile"
{
	on_demand_tls {
		ask http://localhost:8080/status-page-api/custom-domain-allowed
	}
}

oneuptime.example.com {
	reverse_proxy localhost:8080
}

https:// {
	tls {
		on_demand
	}
	reverse_proxy localhost:8080
}
```

Caddy را دوباره بارگذاری کنید، برای نمونه با `sudo systemctl reload caddy`. `config.env` تنظیمات گام‌های بالا را نگه می‌دارد، از جمله `TRUSTED_PROXY_HOPS=2`: Caddy هر `X-Forwarded-For` را که بازدیدکننده بفرستد با نشانی‌ای که خودش می‌بیند جایگزین می‌کند.

نخستین بازدید از دامنه‌ای که تازه تأیید شده چند ثانیه منتظر می‌ماند تا Caddy گواهی‌اش را سفارش دهد. دامنه‌ای که در دقیقهٔ گذشته تأیید شده ممکن است تا پایان آن دقیقه `404` پاسخ دهد، چون OneUptime هر پاسخ را یک دقیقه نگه می‌دارد. Caddy هر نام را همان‌طور که مرورگر فرستاده منتقل می‌کند، پس OneUptime صفحهٔ وضعیت، داشبورد یا فرم همان دامنه را ارائه می‌دهد.

#### دامنه‌ها را با HAProxy به OneUptime بسپارید

اینجا HAProxy با گواهی خودش TLS را برای `HOST` پایان می‌دهد، و هر نام دیگری را دست‌نخورده به ingress در OneUptime می‌سپارد، که گواهی هر دامنه را از Let's Encrypt سفارش می‌دهد و ارائه می‌کند، همان‌طور که بدون پراکسی جلویش می‌کند. اتصالی که دست‌نخورده سپرده می‌شود هیچ `X-Forwarded-For` ندارد که پراکسی بازدیدکننده را به آن بیفزاید، پس HAProxy به‌جای آن هر بازدیدکننده را با پروتکل PROXY نام می‌برد، روی هر اتصالی که به ingress باز می‌کند، از جمله اتصال‌های `HOST`. سپس ingress تنها مدخل `X-Forwarded-For` را که OneUptime می‌شمارد می‌افزاید، پس `TRUSTED_PROXY_HOPS` به `1` برمی‌گردد.

ingress می‌بیند که اتصال‌های HAProxy از درگاه شبکهٔ Docker مربوط به OneUptime می‌آیند. نشانی آن را چاپ کنید:

```bash
docker network ls --quiet --filter name=_oneuptime | xargs docker network inspect --format '{{range .IPAM.Config}}{{.Gateway}} {{end}}'
```

آن را در `config.env`، به‌جای `172.18.0.1`، کنار تنظیمات گام‌های بالا بگذارید:

```ini title="config.env"
TRUSTED_PROXY_HOPS=1
CUSTOM_DOMAIN_CERTIFICATES=letsencrypt
INGRESS_PROXY_PROTOCOL=true
INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES=172.18.0.1
```

HAProxy گواهی `HOST` را همراه با زنجیره‌اش در پی آن، و کلیدش را از یک فایل می‌خواند: `cat fullchain.pem privkey.pem > /etc/haproxy/certs/oneuptime.example.com.pem`.

```text title="/etc/haproxy/haproxy.cfg"
defaults
    timeout connect 5s
    timeout client  300s
    timeout server  300s
    timeout tunnel  1h

# Port 80: HOST goes to HTTPS. Every other name goes on to OneUptime,
# which answers Let's Encrypt's checks of the custom domains there.
frontend oneuptime_http
    bind :::80 v4v6
    mode http
    http-request redirect scheme https code 301 if { hdr(host) -i oneuptime.example.com }
    default_backend oneuptime_ingress_http

# Port 443: TLS for HOST ends at HAProxy. Every other name passes on whole.
frontend oneuptime_https
    bind :::443 v4v6
    mode tcp
    tcp-request inspect-delay 5s
    tcp-request content accept if { req.ssl_hello_type 1 }
    use_backend oneuptime_host_tls if { req.ssl_sni -i oneuptime.example.com }
    default_backend oneuptime_ingress_tls

backend oneuptime_host_tls
    mode tcp
    server host abns@oneuptime_host send-proxy-v2

frontend oneuptime_host
    bind abns@oneuptime_host accept-proxy ssl crt /etc/haproxy/certs/oneuptime.example.com.pem alpn h2,http/1.1
    mode http
    http-request set-header X-Forwarded-Proto https
    default_backend oneuptime_ingress_http

backend oneuptime_ingress_http
    mode http
    server ingress 127.0.0.1:8080 send-proxy-v2

backend oneuptime_ingress_tls
    mode tcp
    server ingress 127.0.0.1:8443 send-proxy-v2
```

فایل را بررسی کنید و HAProxy را با `haproxy -c -f /etc/haproxy/haproxy.cfg && sudo systemctl reload haproxy` دوباره بارگذاری کنید، سپس `npm start` را اجرا کنید. اکنون ingress روی پورت‌های ۸۰۸۰ و ۸۴۴۳ فقط اتصال‌هایی را می‌پذیرد که با پروتکل PROXY آغاز شوند، و `npm start`، `npm run doctor` و پراب همراه به‌جای آن از راه `127.0.0.1:7848` به آن می‌رسند ([پشت متعادل‌کننده باری که پروتکل PROXY می‌فرستد](#پشت-متعادلکننده-باری-که-پروتکل-proxy-میفرستد) را ببینید).

سپس `npm run doctor -- --all` می‌گوید `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.` هر دامنهٔ سفارشی ظرف ۱۵ دقیقه پس از تأیید شدن، با گواهی Let's Encrypt خودش ارائه می‌شود: ستون وضعیت آن می‌گوید چه وقت.

## فرستادن OTLP روی gRPC

ingress روی پورت ۴۳۱۷ سرور، که پیش‌فرض OpenTelemetry است، OTLP روی gRPC را بدون TLS می‌پذیرد، جایی که `ONEUPTIME_OTLP_GRPC_PORT` در `config.env` آن را منتشر می‌کند. صادرکننده را با TLS خاموش به `oneuptime.example.com:4317` نشانه بروید، و کلید دریافت داده‌تان را در سرآیند `x-oneuptime-token` بفرستید. در یک OpenTelemetry Collector:

```yaml title="otel-collector-config.yaml"
exporters:
  otlp:
    endpoint: oneuptime.example.com:4317
    tls:
      insecure: true
    headers:
      x-oneuptime-token: YOUR_ONEUPTIME_INGESTION_KEY
```

بدون TLS، هر کسی روی شبکهٔ میان صادرکننده و OneUptime می‌تواند کلید دریافت داده و تله‌متری را بخواند، پس پورت ۴۳۱۷ را روی شبکه‌ای به کار ببرید که به آن اعتماد دارید. از راه اینترنت، gRPC را روی TLS بفرستید: به پورت ۴۴۳ وقتی OneUptime نشانی‌اش را خودش از راه HTTPS ارائه می‌دهد، با یک گواهی Let's Encrypt (`PROVISION_SSL=true`) یا [گواهی خودتان](#استفاده-از-گواهی-خودتان) (`SSL_CERTIFICATE_FILE`)، یا از راه پراکسی خودتان.

### از راه پراکسی خودتان

پراکسی شما TLS را پایان می‌دهد، پس صادرکننده‌ها از راه TLS، بدون `insecure: true`، به `oneuptime.example.com:443` می‌فرستند. Caddy، Traefik، HAProxy و Apache، وقتی همان‌طور که [استفاده از پراکسی معکوس خودتان](#استفاده-از-پراکسی-معکوس-خودتان) نشان می‌دهد تنظیم شده باشند، gRPC را همراه با هر چیز دیگر منتقل می‌کنند. Nginx به‌طور پیش‌فرض trailerها را منتقل نمی‌کند، و gRPC در همان‌ها می‌گوید که OneUptime تله‌متری را پذیرفته است یا نه؛ پس پیکربندی آن gRPC را به‌صورت HTTP/2 بدون TLS به پورت ۴۳۱۷ می‌فرستد.

هر پراکسی دیگری باید HTTP/2 را از صادرکننده‌ها بپذیرد، و یا trailerها را منتقل کند یا مسیرهایی را که با `/opentelemetry.proto.collector.` آغاز می‌شوند هم به پورت ۴۳۱۷ بفرستد. اگر پراکسی روی ماشین دیگری است، این پورت ۴۳۱۷ همین سرور است، نه `127.0.0.1:4317`: بگذارید فقط پراکسی به آن برسد.

### پورت را ببندید

این تنظیم را در `config.env` خالی بگذارید و `npm start` را اجرا کنید:

```ini title="config.env"
ONEUPTIME_OTLP_GRPC_PORT=
```

OTLP روی HTTP همچنان روی `ONEUPTIME_HTTP_PORT` کار می‌کند. یک `config.env` که از پیش از این تنظیم مانده است خطی برای آن ندارد، پس پورت بسته می‌ماند تا `npm run update` آن خط را بیفزاید. `NGINX_HTTP2=off` هم gRPC را روی این پورت خاموش می‌کند.

`npm run doctor` یک درخواست بدون کلید به این پورت می‌فرستد، همان‌طور که یک صادرکننده می‌فرستد، و می‌گوید آیا OneUptime به آن پاسخ می‌دهد.

## نشانی بازدیدکنندگان

OneUptime هر بازدیدکننده را با نشانی‌ای که از آن وصل می‌شود می‌شمارد: محدودیت‌های ورود، دیگر محدودیت‌های هر نشانی، و فهرست‌های مجاز IP صفحه‌های وضعیت و داشبوردها همه آن را می‌خوانند. سه چیدمان به تنظیمی نیاز دارند تا آن نشانی، نشانی خود بازدیدکننده باشد:

| چیدمان | تنظیم |
| --- | --- |
| افراد از راه IPv6 به OneUptime می‌رسند، برای نمونه از راه یک رکورد `AAAA` | IPv6 روی شبکهٔ OneUptime، در `docker-compose.override.yml` |
| پراکسی معکوس خودتان جلوی OneUptime است | `TRUSTED_PROXY_HOPS=2`، با ingress منتشرشده روی `127.0.0.1` ([استفاده از پراکسی معکوس خودتان](#استفاده-از-پراکسی-معکوس-خودتان) را ببینید) |
| متعادل‌کننده باری که هر اتصال را خودش پایان می‌دهد جلوی OneUptime است: متعادل‌کننده بار DigitalOcean، متعادل‌کننده بار Hetzner، یک Linode NodeBalancer، یک AWS Classic Load Balancer، HAProxy | `INGRESS_PROXY_PROTOCOL=true`، با نشانی‌های متعادل‌کننده بار ([پشت متعادل‌کننده باری که پروتکل PROXY می‌فرستد](#پشت-متعادلکننده-باری-که-پروتکل-proxy-میفرستد) را ببینید) |

بدون IPv6 روی شبکهٔ OneUptime، Docker هر بازدیدکننده‌ای را که از راه IPv6 می‌آید از یک نشانی خودش به OneUptime می‌سپارد و OneUptime همهٔ آن‌ها را یک بازدیدکننده می‌شمارد: ورودهای ناموفق یک نفر می‌تواند دیگران را مسدود کند. روشن کردن IPv6 به Docker Engine ۲۷ یا تازه‌تر نیاز دارد (`docker version` نسخهٔ شما را نشان می‌دهد).

:::steps
### IPv6 را روشن کنید

`docker-compose.override.yml` را کنار `docker-compose.yml` بسازید، یا این را به فایلی که دارید بیفزایید؛ `npm start` و `npm run update` آن را می‌خوانند:

```yaml title="docker-compose.override.yml"
networks:
  oneuptime:
    enable_ipv6: true
```

### OneUptime را دوباره اجرا کنید

```bash
npm stop
npm start
```

OneUptime می‌ایستد و با IPv6 روی شبکه‌اش دوباره راه می‌افتد. داده‌های شما می‌مانند. Docker شبکه‌ای را که کانتینری از آن خودتان، مانند یک پراکسی معکوس، هنوز به آن وصل است نمی‌تواند پاک کند: نخست آن را از شبکهٔ OneUptime جدا کنید و پس از آن دوباره وصلش کنید. اگر `npm start` با `has active endpoints` متوقف شد، آن را جدا کنید و `npm stop` و `npm start` را دوباره اجرا کنید.

### شبکه را بررسی کنید

```bash
docker network ls --quiet --filter name=_oneuptime | xargs docker network inspect | grep EnableIPv6
```

خروجی آن `"EnableIPv6": true,` است.
:::

### پشت متعادل‌کننده باری که پروتکل PROXY می‌فرستد

متعادل‌کننده باری که هر اتصال را خودش پایان می‌دهد، هر بازدیدکننده را از نشانی خودش به OneUptime می‌سپارد، پس OneUptime همهٔ آن‌ها را یک بازدیدکننده می‌شمارد. بیشتر چنین متعادل‌کننده‌های باری می‌توانند پروتکل PROXY را بفرستند، که در آغاز هر اتصال بازدیدکننده را نام می‌برد: در تنظیمات متعادل‌کننده بار DigitalOcean و Hetzner کلیدی به نام **Proxy Protocol** است، و در یک Linode NodeBalancer گزینهٔ **Proxy Protocol** در پیکربندی هر پورت.

آن را هم‌زمان در متعادل‌کننده بار و در `config.env` روشن کنید. وقتی روشن باشد، ingress جایی که `ONEUPTIME_HTTP_PORT`، `STATUS_PAGE_HTTPS_PORT` و `ONEUPTIME_OTLP_GRPC_PORT` آن را منتشر می‌کنند فقط اتصال‌هایی را می‌پذیرد که با پروتکل PROXY آغاز شوند، و هر اتصال دیگری را دور می‌اندازد:

```ini title="config.env"
INGRESS_PROXY_PROTOCOL=true
INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES=10.0.0.0/8
```

`INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES` نشانی‌هایی است که متعادل‌کننده بار از آن‌ها به این سرور وصل می‌شود، جداشده با ویرگول: محدودهٔ شبکهٔ خصوصی آن، یا نشانی‌های خودش. OneUptime نشانی بازدیدکننده را فقط در اتصال‌هایی که از این نشانی‌ها می‌آیند از پروتکل PROXY می‌گیرد، و اتصالی که از هر جای دیگری بیاید نشانی خودش را نگه می‌دارد. سپس `npm start` را اجرا کنید، که اگر این کلید بدون نشانی روشن باشد می‌ایستد.

با دیوارهٔ آتش ارائه‌دهندهٔ ابری‌تان نگذارید چیزی جز متعادل‌کننده بار به آن پورت‌ها برسد: هر کسی که از نشانی‌ای که به آن اعتماد دارید به آن‌ها برسد می‌تواند هر نشانی‌ای را نشانی خود بخواند.

درخواست‌های خود این سرور، از پراب‌های همراه، از بررسی‌ای که `npm start` با آن تمام می‌شود و از `npm run doctor`، به `127.0.0.1:7848` می‌روند، جایی که ingress تا وقتی پروتکل PROXY روشن است آن‌ها را بدون آن می‌پذیرد؛ `npm start` پراب‌ها را به آنجا نشانه می‌رود، و همین را می‌گوید. `TRUSTED_PROXY_HOPS` را همان‌طور که هست نگه دارید: متعادل‌کننده باری که پروتکل PROXY می‌فرستد هیچ `X-Forwarded-For` نمی‌افزاید.

[شروع سریع مستقل](#شروع-سریع-مستقل-بدون-کلون-بدون-nodejs) هر دو تنظیم را در `.env` خود می‌گیرد. پراب آن از راه نام ingress روی شبکهٔ خود شروع سریع به آن می‌رسد، پس آنجا هم آن را به پورتی نشانه بروید که درخواست‌ها را بدون پروتکل PROXY می‌پذیرد، با `GLOBAL_PROBE_1_ONEUPTIME_URL=http://ingress:7848` در همان `.env`: وگرنه وضعیتش «قطع‌شده» نشان داده می‌شود و هیچ مانیتوری را اجرا نمی‌کند.

برای خاموش کردن آن، `INGRESS_PROXY_PROTOCOL` را در `config.env` خالی کنید، آن را در متعادل‌کننده بار خاموش کنید، و `npm start` را اجرا کنید.

وقتی چند نفر از یک نشانی شبکهٔ خصوصی وارد می‌شوند، صفحهٔ **سلامت OneUptime** در Admin Dashboard این را می‌گوید، همراه با تنظیمی که آن را تغییر می‌دهد.

## پشت یک پراکسی خروجی

وقتی این سرور فقط از راه یک پراکسی به اینترنت می‌رسد، سه بخش OneUptime به آن نیاز دارند. هر کدام آن را از جای خودش می‌گیرد:

| چه چیزی به اینترنت می‌رسد | پراکسی آن کجا تنظیم می‌شود |
| --- | --- |
| برنامه و Runner سراسری OneUptime، و کارگر، کارگر حیاتی و نویسندهٔ تله‌متری در هم‌پوشان مقیاس: ارائه‌دهندگان ایمیل و پیامک، Slack، Microsoft Teams، وب‌هوک‌ها، ارائه‌دهندگان LLM و Let's Encrypt | `HTTPS_PROXY`، `HTTP_PROXY` و `NO_PROXY` در `config.env` |
| پراب، برای سایت‌هایی که پایش می‌کند | `GLOBAL_PROBE_1_HTTPS_PROXY_URL`، `GLOBAL_PROBE_1_HTTP_PROXY_URL` و `GLOBAL_PROBE_1_NO_PROXY` در `config.env` |
| Docker، هنگام گرفتن ایمیج‌های OneUptime | پراکسی خود Docker daemon |

پیش از آنکه چیزی بگیرد، `npm start` هشدار می‌دهد وقتی پراکسی‌ای تنظیم شده اما Docker daemon پراکسی‌ای ندارد، و وقتی پوستهٔ شما پراکسی‌ای دارد که `config.env` آن را نام نمی‌برد.

:::steps
### پراکسی را در config.env تنظیم کنید

```bash title="config.env"
HTTPS_PROXY=http://proxy.corp.example:3128
HTTP_PROXY=http://proxy.corp.example:3128
NO_PROXY=.corp.example,10.0.0.0/8
```

نام کاربری و گذرواژه، با کدگذاری درصدی، در نشانی می‌آیند: `http://user:p%40ss@proxy.corp.example:3128` برای گذرواژهٔ `p@ss`. پراکسی را با نشانی‌ای نام ببرید که کانتینرها به آن می‌رسند. درون یک کانتینر، `127.0.0.1` و `localhost` خود آن کانتینرند، نه این سرور.

OneUptime همیشه مستقیم به سرویس‌های خودش وصل می‌شود. `NO_PROXY` میزبان‌های دیگری را نام می‌برد که باید مستقیم به آن‌ها وصل شد، جداشده با ویرگول: یک نام، پسوندی مانند `.corp.example`، یا محدوده‌ای مانند `10.0.0.0/8`. `config.env`ی که از پیش از این خط‌ها مانده آن‌ها را ندارد: `npm run update` آن‌ها را می‌افزاید.

### پراکسی را به Docker daemon بدهید

در Linux، یک فایل drop-in برای سرویس Docker باز کنید:

```bash
sudo systemctl edit docker
```

این خط‌ها را بیفزایید و ذخیره کنید:

```ini
[Service]
Environment="HTTPS_PROXY=http://proxy.corp.example:3128"
Environment="HTTP_PROXY=http://proxy.corp.example:3128"
Environment="NO_PROXY=localhost,127.0.0.1"
```

Docker را دوباره راه‌اندازی کنید. کانتینرهای OneUptime تا راه‌اندازی دوبارهٔ آن متوقف می‌مانند:

```bash
sudo systemctl restart docker
```

`docker info` اکنون پراکسی را به‌صورت `HTTP Proxy` و `HTTPS Proxy` نشان می‌دهد. در Docker Desktop، به‌جای آن، آن را در تنظیمات خود Docker Desktop، زیر Resources و سپس Proxies، تنظیم کنید.

### OneUptime را با پراکسی اجرا کنید

```bash
npm start
```

کانتینرها با پراکسی دوباره ساخته می‌شوند. `docker compose restart` فایل `config.env` را دوباره نمی‌خواند.
:::

برای دیدن آنچه سرور استفاده می‌کند، بستهٔ پشتیبانی را در داشبورد مدیریت باز کنید. `outboundProxy` آن پراکسی را با میزبان و پورت نام می‌برد، هرگز با نام کاربری یا گذرواژه‌اش، و میزبان‌هایی را فهرست می‌کند که هر چه `NO_PROXY` بگوید مستقیم به آن‌ها وصل می‌شود. برای اینکه کدام اتصال‌ها از پراکسی استفاده می‌کنند، [دسترسی به شبکه خصوصی](/docs/self-hosted/private-network-access#پشت-یک-پراکسی-خروجی) را ببینید.

## اعتماد به مرجع صدور گواهی خودتان

OneUptime به مرجع‌های عمومی صدور گواهی اعتماد دارد. سروری که گواهی‌اش را مرجع صدور گواهی خودتان امضا کرده است رد می‌شود تا وقتی OneUptime به آن مرجع هم اعتماد کند: یک رلهٔ SMTP، یک ارائه‌دهندهٔ SSO، یک وب‌هوک، سایتی که پایش می‌کنید، یا پراکسی‌ای که TLS را بازرسی می‌کند. یک تنظیم همهٔ بخش‌های OneUptime را به آن معتمد می‌کند.

:::steps
### گواهی‌ها را روی سرور بگذارید

گواهی مرجع صدور گواهی خود را در پوشهٔ `certs` پوشهٔ OneUptime کپی کنید، و بگذارید هر کاربر سرور آن را بخواند:

```bash
cp /path/to/corp-root-ca.pem certs/ca-certificates.pem
chmod 644 certs/ca-certificates.pem
```

فایل در قالب PEM است: با `-----BEGIN CERTIFICATE-----` شروع می‌شود. برای اعتماد به چند مرجع، گواهی‌هایشان را پشت سر هم در فایل بگذارید. گواهی‌ای در قالب DER با `openssl x509 -inform der -in ca.crt -out ca.pem` تبدیل می‌شود. Git به فایل‌های شما در پوشهٔ `certs` دست نمی‌زند.

### نام فایل را در config.env بنویسید

```bash title="config.env"
TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem
```

مسیری که با `/` شروع نشود از پوشهٔ OneUptime خوانده می‌شود. `config.env`ی که از پیش از این تنظیم مانده این خط را ندارد: `npm run update` آن را می‌افزاید.

### OneUptime را با مرجع صدور گواهی خودتان اجرا کنید

```bash
npm start
```

`npm start` ابتدا فایل را بررسی می‌کند. وقتی فایل نباشد یا هیچ گواهی‌ای در خود نداشته باشد می‌ایستد، و می‌گوید OneUptime به چند مرجع صدور گواهی اعتماد دارد.
:::

Docker Compose فایل را، فقط‌خواندنی، در برنامه، ingress، پراب‌ها و Runner سراسری سوار می‌کند، و در کارگر، کارگر حیاتی و نویسندهٔ تله‌متری در هم‌پوشان مقیاس. هر کدام افزون بر مرجع‌های عمومی صدور گواهی به آن اعتماد می‌کنند: برای ایمیل، ورود یکپارچه، وب‌هوک‌ها، ارائه‌دهندگان LLM، Let's Encrypt یا [سرور ACME خودتان](#سفارش-گواهی-از-سرور-acme-دیگر-یا-از-راه-dns)، و هر مانیتور. پراب‌ها هنگام شروع آن را به مرورگرهای مانیتورهای سینتتیک هم می‌دهند. [شروع سریع مستقل](#شروع-سریع-مستقل-بدون-کلون-بدون-nodejs) آن را به همین شکل در برنامه، ingress، پراب، Runner سراسری و doctor خود سوار می‌کند: آن را در `.env` آن، نسبت به پوشه‌ای که `compose.quickstart.yml` در آن است، نام ببرید، مانند `TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem`، سپس `docker compose -f compose.quickstart.yml up -d` را اجرا کنید. `npm start` ندارد که فایل را بررسی کند: وقتی فایل نباشد، شروع پیش از جایگزینی هر کانتینری متوقف می‌شود.

هر کانتینر فایل را هنگام شروع می‌خواند. پس از تغییر محتوای فایل، OneUptime را دوباره راه‌اندازی کنید:

```bash
npm stop
npm start
```

`NODE_EXTRA_CA_CERTS` و `NODE_TLS_REJECT_UNAUTHORIZED` در `config.env` به هیچ کانتینری نمی‌رسند، پس چیزی را تغییر نمی‌دهند: `npm run doctor` وقتی آن‌ها را بیابد همین را می‌گوید. برای رسیدن به چنین سروری بررسی گواهی را خاموش نکنید. آن‌گاه هر کسی در شبکه می‌تواند آنچه را OneUptime می‌فرستد بخواند و تغییر دهد.

`TWILIO_CA_BUNDLE`، وقتی تنظیم شده باشد، تنها مرجع‌های صدور گواهی را نام می‌برد که درخواست‌های OneUptime به Twilio به آن‌ها اعتماد می‌کنند: نه مرجع‌های عمومی، و نه مرجع‌های شما. آن را خالی بگذارید تا آن درخواست‌ها به هر دو اعتماد کنند.

**سلامت OneUptime** در داشبورد مدیریت ۳۰ روز پیش از انقضای یکی از مرجع‌های صدور گواهی شما هشدار می‌دهد، و می‌گوید کی یکی منقضی شده است یا فایل خوانده نمی‌شود. بستهٔ پشتیبانی آن‌ها را در `trustedCaCertificates` فهرست می‌کند: نام، صادرکننده، تاریخ انقضا و اثر انگشت هر کدام، هرگز خود فایل را.

## چک‌لیست محیط عملیاتی

Docker Compose از هر سرویس فقط یک نسخه را روی یک سرور اجرا می‌کند، که برای تیم‌های کوچک و هوم‌لب‌ها مناسب است. پیش از اینکه به آن تکیه کنید، این فهرست را مرور کنید.

| حوزه | چه باید کرد |
| --- | --- |
| **رازها** | هیچ مقداری در `config.env` هنوز جای‌نگهدار `please-change-this-to-random-value` نیست. [رازهای تصادفی بسازید](#رازهای-تصادفی-بسازید) را ببینید، و برای نصبی که با جای‌نگهدار در `DATABASE_PASSWORD` اجرا شده، [گذرواژهٔ پایگاه داده را عوض کنید](#گذرواژهٔ-پایگاه-داده-را-عوض-کنید) را هم ببینید. فقط شما می‌توانید `config.env` را بخوانید: `npm run doctor` می‌گوید چه وقت کاربران دیگر سرور هم می‌توانند، و `npm run doctor -- --fix` این را تغییر می‌دهد. [رازها را در انبار رازهای خود نگه دارید](/docs/self-hosted/hardening#رازها-را-در-انبار-رازهای-خود-نگه-دارید) را ببینید. |
| **HTTPS** | همه از راه HTTPS به OneUptime می‌رسند و `HTTP_PROTOCOL=https` تنظیم شده است. [راه‌اندازی HTTPS](#راهاندازی-https) را ببینید. |
| **ثبت‌نام‌ها** | وقتی همهٔ اعضای تیم حساب گرفتند، **اجازه ثبت‌نام** را زیر **تنظیمات** > **احراز هویت** در Admin Dashboard خاموش کنید. |
| **لینک‌های ورود** | صفحه ورود پیشنهاد می‌دهد لینکی به ایمیل افراد فرستاده شود که آن‌ها را وارد می‌کند، و این کار به سرور ایمیل نیاز دارد. اگر این را نمی‌خواهید، **اجازه ورود با لینک ارسال‌شده به ایمیل** را زیر **تنظیمات** > **احراز هویت** در Admin Dashboard خاموش کنید. [با لینک ارسال‌شده به ایمیل وارد شوید](/docs/introduction/your-account#با-لینک-ارسالشده-به-ایمیل-وارد-شوید) را ببینید. |
| **فایروال** | فقط پورت‌های ۸۰ و ۴۴۳ (و SSH) به روی اینترنت باز هستند. OneUptime پورت ۵۴۰۰ PostgreSQL را فقط روی `127.0.0.1` منتشر می‌کند. هر پورت دیگری را که منتشر می‌کنید با فایروال ارائه‌دهندهٔ ابری خود ببندید: قواعد `ufw` روی پورت‌هایی که Docker منتشر می‌کند اعمال نمی‌شوند. |
| **اجرا هنگام بوت** | Docker با هر بوت اجرا می‌شود، پس OneUptime پس از راه‌اندازی دوبارهٔ سرور برمی‌گردد. روی سروری با systemd، `systemctl is-enabled docker` مقدار `enabled` را چاپ می‌کند؛ اگر چاپ نکرد، `sudo systemctl enable docker` را اجرا کنید. نصب‌کننده این را روشن می‌کند، و `npm start` و `npm run doctor` وقتی خاموش باشد می‌گویند. |
| **نشانی بازدیدکنندگان** | صفحهٔ **سلامت OneUptime** در Admin Dashboard نمی‌گوید که چند نفر از یک نشانی وارد می‌شوند. [نشانی بازدیدکنندگان](#نشانی-بازدیدکنندگان) را ببینید. |
| **پشتیبان‌گیری** | از PostgreSQL هر روز پشتیبان گرفته می‌شود و نسخه‌ها از سرور بیرون می‌روند. [پشتیبان‌گیری و بازیابی](#پشتیبانگیری-و-بازیابی) را ببینید. یک بازیابی تمرین شده است: [بازیابی از فاجعه](/docs/installation/disaster-recovery#بازیابی-را-تمرین-کنید) را ببینید. |
| **ایمیل** | یک سرور ایمیل زیر **تنظیمات** > **اعلان‌ها** > **ایمیل‌ها** در Admin Dashboard راه‌اندازی شده است تا OneUptime بتواند دعوت‌نامه‌ها و اعلان‌ها را بفرستد. [SMTP](/docs/emails/smtp) را ببینید. |
| **دیسک** | فضای آزاد زیر نظر است. ClickHouse با تله‌متری‌ای که نگه می‌دارید بزرگ‌تر می‌شود ([تعیین اندازه و برنامه‌ریزی ظرفیت](/docs/installation/sizing) را ببینید)؛ لاگ هر کانتینر حداکثر ۵۰ MB (۳ فایل چرخشی) است. ریشهٔ دادهٔ Docker روی دیسکی است که جا برای بزرگ شدن دارد: [داده‌های OneUptime را روی دیسکی جداگانه بگذارید](#دادههای-oneuptime-را-روی-دیسکی-جداگانه-بگذارید) را ببینید. |
| **به‌روزرسانی‌ها** | OneUptime دست‌کم هفته‌ای یک بار به‌روز می‌شود. نسخه‌های تازه زیاد منتشر می‌شوند. [به‌روزرسانی OneUptime](#بهروزرسانی-oneuptime) را ببینید. |
| **پایش از بیرون** | وقتی OneUptime از کار بیفتد، کسی بیرون از آن باخبر می‌شود. [OneUptime را از بیرون پایش کنید](#oneuptime-را-از-بیرون-پایش-کنید) را ببینید. |
| **متریک‌های خود OneUptime** | OneUptime متریک‌ها، ترِیس‌ها و لاگ‌های خودش را به سامانه‌ای بیرون از خودش می‌فرستد که بر اساس آن‌ها هشدار می‌دهد. [پایش OneUptime](/docs/self-hosted/monitor-oneuptime) را ببینید. |
| **دسترس‌پذیری بالا** | اگر به آن نیاز دارید، به [چارت Helm](https://artifacthub.io/packages/helm/oneuptime/oneuptime) روی Kubernetes بروید. [انتقال OneUptime](/docs/installation/move) را ببینید. |

### گذرواژهٔ پایگاه داده را عوض کنید

PostgreSQL گذرواژه‌ای را که با آن ساخته شده نگه می‌دارد، پس اگر فقط `DATABASE_PASSWORD` را در `config.env` تغییر دهید، OneUptime دیگر به پایگاه داده‌اش راه ندارد. برای دادن یک گذرواژهٔ اختصاصی به نصبی که با جای‌نگهدار اجرا شده، آن را هم‌زمان در PostgreSQL و در `config.env` تغییر دهید و سپس OneUptime را دوباره اجرا کنید:

```bash
NEW_PASSWORD=$(openssl rand -hex 32) &&
  echo "ALTER USER CURRENT_USER PASSWORD '$NEW_PASSWORD';" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -v ON_ERROR_STOP=1 -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"' &&
  sed -i "s/^DATABASE_PASSWORD=.*/DATABASE_PASSWORD=$NEW_PASSWORD/" config.env
npm start
```

اگر `DATABASE_BACKUP_PASSWORD` و `DATABASE_RESTORE_PASSWORD` را تنظیم کرده‌اید، مقدار تازه را به آن‌ها هم بدهید.

## پشتیبان‌گیری و بازیابی

PostgreSQL هر چیزی را که پیکربندی می‌کنید نگه می‌دارد: مانیتورها، حوادث، صفحه‌های وضعیت، کاربران. `npm run backup` آن را در یک فایل درون پوشهٔ `Backups` تخلیه می‌کند، و `npm start` آن را برای هر شب زمان‌بندی می‌کند. Enterprise Edition همچنین می‌تواند از داشبورد مدیریت، طبق زمان‌بندی از PostgreSQL و ClickHouse در فضای ذخیره‌سازی خودتان پشتیبان بگیرد: [پشتیبان‌گیری](/docs/installation/backups) را ببینید. [بازیابی از فاجعه](/docs/installation/disaster-recovery) می‌گوید هر روش پشتیبان‌گیری تا چه اندازه ممکن است داده از دست بدهد، و چگونه بازیابی را تمرین کنید.

:::steps
### گذرواژهٔ پایگاه داده را به اسکریپت پشتیبان‌گیری بدهید

در `config.env` مقدار `DATABASE_BACKUP_PASSWORD` را خالی بگذارید تا به‌طور خودکار از `DATABASE_PASSWORD` استفاده شود (یا اگر PostgreSQL بیرونی است گذرواژهٔ جداگانه بگذارید).

### پشتیبان‌گیری را اجرا کنید

```bash
npm run backup
```

Docker را مستقیماً بدون `sudo` اجرا می‌کند و `Backups/db-<date>T<time>Z-v<version>.backup` را می‌نویسد، که نامش زمان شروع آن، به وقت UTC، و نسخهٔ OneUptime سازندهٔ آن است. پس از یک پشتیبان‌گیری موفق، پشتیبان‌هایی را که بیش از `BACKUP_KEEP_DAYS` روز پیش از آن ساخته شده‌اند پاک می‌کند (به‌طور پیش‌فرض ۱۴؛ ۰ همه را نگه می‌دارد)، و وقتی جای خالی پوشه از اندازهٔ آخرین پشتیبان به‌علاوهٔ یک‌پنجم آن کمتر باشد، به‌جای پر کردن دیسکی که پایگاه داده روی آن است، شروع نمی‌کند. از `config.env` (به‌ویژه `ENCRYPTION_SECRET`، یا فایلی که `ENCRYPTION_SECRET_FILE` نام می‌برد) جداگانه پشتیبان بگیرید. آن را با کاربری اجرا کنید که مالک `config.env` است، یا با root: هیچ کس دیگری نمی‌تواند یک `config.env` خصوصی را بخواند.

هر اجرا به OneUptime می‌گوید چطور پیش رفت، پس راه‌اندازی سرور در Admin Dashboard نشان می‌دهد آخرین پشتیبان کی تمام شد، و وقتی پشتیبانی شکست خورده یا آخرینش بیش از یک هفته پیش است، آن را می‌گوید. اجرایی که dump آن شکست خورده، این را می‌گوید و با خطا تمام می‌شود، تا یک کار cron هم بفهمد.

پشتیبان‌گیری‌ای که شکست بخورد، یا هفته‌ای که هیچ پشتیبانی ساخته نشود، در سلامت OneUptime مشکلی است که باید درست شود، و مدیران ارشد از راه [اعلان‌های قطعی](/docs/emails/email-providers#باخبر-شدن-وقتی-ایمیل-یا-پرابها-از-کار-میافتند) خود باخبر می‌شوند، و یک بار دیگر وقتی پشتیبان‌گیری دوباره کار کند.

### پشتیبان‌گیری شبانه را بررسی کنید

`npm start` اجرای `npm run backup` را برای هر روز ساعت ۰۳:۰۰ به وقت همین سرور زمان‌بندی می‌کند: اگر با root اجرا شود با یک تایمر systemd به نام `oneuptime-backup.timer`، وگرنه در `/etc/cron.d/oneuptime-backup`، وگرنه در crontab شما. هر اجرای زمان‌بندی‌شده کاری را که کرده در `Backups/backup.log` می‌نویسد، و افزون بر دامپ خود ۲ GB از دیسک را آزاد نگه می‌دارد (روی دیسکی کوچک‌تر از ۲۰ GB، یک‌دهم آن را): وقتی جای کمتری باشد، دامپی نمی‌سازد و راه‌اندازی سرور می‌گوید پشتیبان‌گیری به دلیل کمبود فضای دیسک شکست خورد. اگر تایمر systemd باشد، این فرمان می‌گوید اجرای بعدی کی است:

```bash
systemctl list-timers oneuptime-backup.timer
```

در crontab، `crontab -l` آن را نشان می‌دهد. برای پشتیبان‌گیری در ساعتی دیگر، `BACKUP_AT` را در `config.env` تنظیم کنید (مانند `BACKUP_AT=01:30`) و `npm start` را اجرا کنید. برای خاموش کردن زمان‌بندی، `BACKUP_SCHEDULE=off` را تنظیم کنید و `npm start` را اجرا کنید. `npm run doctor` می‌گوید چه وقت زمان‌بندی وجود ندارد یا به‌روز نیست، و `npm run doctor -- --fix` آن را برمی‌گرداند. تا وقتی پشتیبان‌گیری‌های زمان‌بندی‌شدهٔ Enterprise Edition روشن‌اند، یا یک کار cron از خودتان `npm run backup` را اجرا می‌کند، `npm start` چیزی را زمان‌بندی نمی‌کند. `backup.sh` و `restore.sh` از پوشهٔ خودشان اجرا می‌شوند، پس `bash /opt/oneuptime/backup.sh` از هر پوشه‌ای کار می‌کند.

### بررسی کنید که یک نسخهٔ پشتیبان بازیابی می‌شود

نوشته شدن یک پشتیبان هنوز به این معنا نیست که بازیابی هم می‌شود. برای بررسی آن، اجرا کنید:

```bash
npm run backup -- --verify
```

پس از پشتیبان‌گیری، دامپ را با `pg_restore --exit-on-error` در یک PostgreSQL موقت در Docker بازیابی می‌کند، پروژه‌هایش را می‌شمارد و PostgreSQL موقت را حذف می‌کند. هیچ چیزی که OneUptime به کار می‌برد تغییر نمی‌کند. وقتی دامپ بازیابی نشود، اجرا دلیلش را می‌گوید و با خطا تمام می‌شود، و دامپ نگه داشته می‌شود. `BACKUP_VERIFY=weekly` را در `config.env` تنظیم کنید تا پشتیبان‌گیری شبانه دامپ خود را هفته‌ای یک بار بررسی کند، و پس از بررسی‌ای که موفق نبود، هر شب.

بررسی، جایی که Docker داده‌هایش را نگه می‌دارد، برای رونوشت دومی از پایگاه داده به فضای آزاد دیسک نیاز دارد. وقتی جای کافی نباشد، یا Docker نتواند PostgreSQL موقت را راه بیندازد، بررسی اجرا نمی‌شود: اجرا دلیلش را می‌گوید و با خطا تمام می‌شود، و پشتیبان نگه داشته می‌شود. هر بررسی به OneUptime می‌گوید چطور پیش رفت، پس راه‌اندازی سرور نشان می‌دهد آخرین بار کی یک پشتیبان بازیابی شد و بازیابی چقدر طول کشید. با `BACKUP_VERIFY=weekly`، اگر در ۳۰ روز هیچ بررسی‌ای موفق نشده باشد، راه‌اندازی سرور می‌گوید بازیابی‌پذیر بودن پشتیبان‌ها ثابت نشده است.

### پشتیبان‌ها را به بیرون از سرور کپی کنید

پشتیبانی که روی همان دیسک پایگاه داده است، با از دست رفتن آن دیسک از بین می‌رود.

`BACKUP_OFFSITE_DESTINATION` را در `config.env` تنظیم کنید تا `npm run backup` هر پشتیبانی را که می‌سازد به آنجا کپی کند، بررسی کند که کپی هم‌اندازهٔ پشتیبان است، و کپی‌هایی را که بیش از `BACKUP_KEEP_DAYS` روز پیش از آن در آنجا ساخته شده‌اند پاک کند؛ کپی‌ای را که همین حالا ساخته هرگز پاک نمی‌کند. کپی کردن با rclone، درون ایمیج Docker به نام `rclone/rclone` انجام می‌شود، پس چیزی برای نصب نیست. اگر مانند پیش‌فرض خالی بماند، پشتیبان‌ها فقط روی همین سرور می‌مانند. `BACKUP_OFFSITE_DESTINATION` یکی از این‌هاست:

- `s3://my-bucket/oneuptime`: پوشه‌ای در یک باکت Amazon S3. منطقهٔ باکت را در `BACKUP_OFFSITE_REGION` بگذارید (اگر خالی باشد `us-east-1`)، و یک کلید دسترسی را در `BACKUP_OFFSITE_ACCESS_KEY_ID` و `BACKUP_OFFSITE_SECRET_ACCESS_KEY`، یا روی سروری که نقش نمونه‌اش اجازهٔ استفاده از باکت را دارد، هیچ‌کدام را.
- همین، در فضای ذخیره‌سازی‌ای که با S3 سازگار است، مانند MinIO، Cloudflare R2، Backblaze B2 یا Wasabi، با نشانی آن در `BACKUP_OFFSITE_ENDPOINT`، مانند `https://<account-id>.r2.cloudflarestorage.com`.
- `sftp://backup@nas.example.com/oneuptime`: پوشه‌ای روی سروری که از راه SSH به آن می‌رسید. مسیر از ریشهٔ همان سرور است، پس `sftp://backup@nas.example.com/~/oneuptime` پوشه‌ای در پوشهٔ خانگی `backup` است، و `nas.example.com:2222` به پورت ۲۲۲۲ وصل می‌شود. با کلید خصوصی‌ای که `BACKUP_OFFSITE_SSH_KEY` نام می‌برد وارد می‌شود، وگرنه با `~/.ssh/id_ed25519`، `id_ecdsa` یا `id_rsa`، و فقط به سروری که کلیدش در `~/.ssh/known_hosts` باشد: یک بار با `ssh` به آن وصل شوید تا کلیدش آنجا قرار گیرد. این‌ها فایل‌های کاربری هستند که پشتیبان‌گیری را اجرا می‌کند؛ پشتیبان‌گیری شبانه با همان کاربری اجرا می‌شود که `npm start` را اجرا کرد.
- `/mnt/nas/oneuptime`: پوشه‌ای روی همین سرور، مانند یک اشتراک فایل شبکه که آنجا مونت شده است.

```bash title="config.env"
BACKUP_OFFSITE_DESTINATION=s3://my-bucket/oneuptime
BACKUP_OFFSITE_REGION=eu-west-1
BACKUP_OFFSITE_ACCESS_KEY_ID=your-access-key-id
BACKUP_OFFSITE_SECRET_ACCESS_KEY=your-secret-access-key
```

کلید، یا حساب SSH، باید بتواند در آنجا فایل بنویسد، بخواند، فهرست کند و پاک کند. `npm run doctor` هر یک از این کارها را با یک فایل آزمایشی انجام می‌دهد و می‌گوید کدام شکست خورد، تا اشتباه پیش از پشتیبان‌گیری شبانه دیده شود. کلیدها و عبارت عبور هرگز نشان داده نمی‌شوند و در `Backups/backup.log` هم نوشته نمی‌شوند. برون‌بری ClickHouse که `--with-clickhouse` می‌نویسد و در ادامه آمده، همراه با دامپش کپی می‌شود: بررسی می‌شود که هر یک از فایل‌هایش آنجا همان اندازهٔ اینجا را داشته باشد، و آنجا همراه با دامپ حذف می‌شود. پشتیبان بومی ClickHouse در `File(...)` کپی نمی‌شود: در ولوم `oneuptime_clickhouse`، روی همین سرور، می‌ماند. برای اینکه آن هم بیرون از سرور باشد، آن را در `S3(...)` بنویسید، یا از `--with-clickhouse` استفاده کنید.

وقتی کپی شکست بخورد، پشتیبان در پوشهٔ `Backups` می‌ماند، اجرا دلیلش را می‌گوید و با خطا تمام می‌شود، و راه‌اندازی سرور پشتیبان‌گیری را ناموفق نشان می‌دهد: می‌گوید آخرین پشتیبان به بیرون از سرور کپی نشد. در غیر این صورت راه‌اندازی سرور می‌گوید آخرین پشتیبان به بیرون از سرور کپی شده یا فقط روی همین سرور است. برون‌بری ClickHouse که کامل کپی نشود هم کپی ناموفق است، و آنچه از آن کپی شده بود آنجا حذف می‌شود. وقتی بخش ClickHouse یک پشتیبان بومی در `File(...)` باشد، راه‌اندازی سرور می‌گوید پشتیبان به بیرون از سرور کپی شد، جز بخش ClickHouse آن.

برای کپی کردن `config.env` هم، همراه با `ENCRYPTION_SECRET` که بازیابی به آن نیاز دارد، `BACKUP_OFFSITE_INCLUDE_CONFIG=true` و یک عبارت عبور بلند را در `BACKUP_OFFSITE_PASSPHRASE` تنظیم کنید. کنار هر پشتیبان، `config.env` رمزگذاری‌شده با آن عبارت عبور، با نام `config-<date>T<time>Z-v<version>.env.enc` کپی می‌شود. برای خواندن آن، با OpenSSL 1.1.1 یا تازه‌تر، که عبارت عبور را می‌پرسد:

```bash
openssl enc -d -aes-256-cbc -md sha256 -pbkdf2 -iter 600000 -in config-<date>T<time>Z-v<version>.env.enc -out config.env
```

عبارت عبور را جایی جز این سرور نگه دارید، مانند یک مدیر گذرواژه: بدون آن، کپی `config.env` خواندنی نیست.
:::

فقط خود سرور به PostgreSQL می‌رسد: روی پورت ۵۴۰۰ از `127.0.0.1` پاسخ می‌دهد. برای پشتیبان‌گیری از آن از ماشینی دیگر، از آن ماشین یک تونل SSH باز کنید و سپس به پورت ۵۴۰۰ خود آن ماشین وصل شوید:

```bash
ssh -N -L 5400:127.0.0.1:5400 you@oneuptime.example.com
```

:::details انتشار PostgreSQL روی نشانی‌ای در یک شبکهٔ خصوصی
اگر ابزاری در شبکهٔ خصوصی شما باید بدون تونل به PostgreSQL برسد، آن را روی نشانی سرور در آن شبکه هم، روی پورتی جداگانه، منتشر کنید. فایل `docker-compose.override.yml` را کنار `docker-compose.yml` بسازید؛ `npm start` و `npm run update` آن را می‌خوانند:

```yaml title="docker-compose.override.yml"
services:
  postgres:
    ports:
      - "10.0.0.5:5401:5432"
```

به‌جای `10.0.0.5` نشانی خصوصی خود سرور را بگذارید، هرگز یک نشانی عمومی، و پیش از آن به PostgreSQL یک گذرواژهٔ اختصاصی بدهید ([گذرواژهٔ پایگاه داده را عوض کنید](#گذرواژهٔ-پایگاه-داده-را-عوض-کنید) را ببینید). سپس `npm start` را اجرا کنید تا PostgreSQL روی پورت ۵۴۰۱ آن نشانی هم پاسخ دهد.
:::

ClickHouse تله‌متری شما را در ولوم Docker به نام `oneuptime_clickhouse` نگه می‌دارد. برای پشتیبان‌گیری از ClickHouse در کنار PostgreSQL:

- **نصب‌های کوچک**: گزینهٔ `--with-clickhouse` را بدهید (`npm run backup -- --with-clickhouse` یا `BACKUP_CLICKHOUSE=true` را در `config.env` بگذارید) تا هر جدول ClickHouse به `Backups/clickhouse-<date>T<time>Z-v<version>/` برون‌بری شود.
- **حجم‌های بزرگ تله‌متری (`BACKUP DATABASE` بومی)**: مقدار `CLICKHOUSE_BACKUP_DESTINATION` را در `config.env` روی جایی بگذارید که ClickHouse پشتیبان را در آن می‌نویسد و `npm run backup -- --clickhouse-native-backup` را اجرا کنید (یا `CLICKHOUSE_NATIVE_BACKUP=true` را تنظیم کنید). `File('clickhouse-{BACKUP}/')` آن را در ولوم `oneuptime_clickhouse` نگه می‌دارد و به هیچ تنظیمی نیاز ندارد؛ `S3('https://my-bucket.s3.amazonaws.com/oneuptime/clickhouse-{BACKUP}', 'ACCESS_KEY', 'SECRET_KEY')` آن را بیرون از سرور نگه می‌دارد. ClickHouse آن را فشرده و بدون عبور دادن ردیف‌ها از اسکریپت می‌نویسد.

`--with-clickhouse` هر جدولی را که ردیف دارد فقط یک بار ذخیره می‌کند، نه جدول‌ها و نماهایی را که روی آن ساخته شده‌اند؛ OneUptime آن‌ها را خودش دوباره می‌سازد. ردیف‌ها بدون فشرده‌سازی نوشته می‌شوند و اگر پوشه جای کافی برای آن‌ها نداشته باشد، اجرا رد می‌شود. هیچ‌یک از دو روش، گاوصندوق‌های نشانی و کاربر رویدادهای امنیتی را ذخیره نمی‌کند؛ این‌ها فقط ۳۰ روز نگه می‌دارند که یک نشانی یا کاربر چه کسی بوده است.

در مقصد یک پشتیبان بومی، `{BACKUP}` به نام دامپ تبدیل می‌شود، بنابراین هر پشتیبان جای خودش را دارد: ClickHouse روی هیچ پشتیبانی بازنویسی نمی‌کند، پس مقصدی با `{DAY}` یک ماه بعد شکست می‌خورد، وقتی پشتیبان آن روز از قبل آنجا باشد. پشتیبان `File(...)` به فضای خالی روی دیسک ClickHouse نیاز دارد و اگر فضا کم باشد، اجرا رد می‌شود؛ این پشتیبان همراه با دامپش حذف می‌شود. پشتیبانی که در S3 است می‌ماند تا قوانین چرخهٔ عمر خود باکت آن را حذف کنند. کلیدها هرگز در خط فرمان یا در خروجی پشتیبان‌گیری دیده نمی‌شوند.

وقتی بخش ClickHouse یک اجرا شکست بخورد، اجرا با خطا تمام می‌شود و راه‌اندازی سرور پشتیبان‌گیری را ناموفق نشان می‌دهد: می‌گوید از PostgreSQL پشتیبان گرفته شد، اما پشتیبان‌گیری ClickHouse شکست خورد.

برای بازیابی ClickHouse همراه با PostgreSQL، دستور `npm run restore -- --with-clickhouse` را اجرا کنید. این دستور خروجی را در یک پایگاه دادهٔ تازهٔ ClickHouse بازیابی می‌کند و تنها پس از آن، آن را جای پایگاه دادهٔ OneUptime می‌گذارد و پایگاه قبلی را بدون نماهای مادی‌شده‌اش با نام `oneuptime_old_<time>` نگه می‌دارد. اگر گامی شکست بخورد، پایگاه دادهٔ ClickHouse همان‌طور که بود می‌ماند. وقتی از داده‌های بازیابی‌شده راضی بودید، پایگاه قدیمی را با فرمانی که بازیابی در پایان چاپ می‌کند حذف کنید.

برای بازیابی یک پشتیبان بومی به‌جای آن، `npm run restore -- --clickhouse-native-restore` را اجرا کنید: به همان روش بازیابی می‌شود. پشتیبان‌گیری جای پشتیبان را، بدون کلیدهایش، کنار دامپ در `Backups/clickhouse-<date>T<time>Z-v<version>/native-backup.txt` می‌نویسد، بنابراین پشتیبانی که در S3 است با کلیدهای `CLICKHOUSE_BACKUP_DESTINATION` بازیابی می‌شود. `--with-clickhouse` هم وقتی پشتیبان هیچ خروجی‌ای ندارد آن را بازیابی می‌کند. برای بازیابی پشتیبانی از جای دیگر، آن را نام ببرید: `npm run restore -- --clickhouse-native-restore="File('clickhouse-2026-12-01T0215Z-v18.3.0/')"`.

برای بازیابی PostgreSQL، آن را در حال اجرا نگه دارید و مقادیر `DATABASE_RESTORE_*` را در `config.env` تنظیم کنید (خالی گذاشتن `DATABASE_RESTORE_PASSWORD` از `DATABASE_PASSWORD` استفاده می‌کند). سپس `npm run restore` (یا `bash restore.sh`) را اجرا کنید: تازه‌ترین پشتیبان پوشهٔ `Backups` را بازیابی می‌کند، و پیش از آنکه تأیید بخواهد، نشان می‌دهد آن پشتیبان کی ساخته شده، چقدر از آن گذشته، اندازه‌اش و نسخه‌ای که آن را ساخته، و پنج پشتیبان آخر را فهرست می‌کند. برای بازیابی پشتیبانی دیگر، نامش را بدهید: `npm run restore -- db-2026-12-01T0215Z-v18.3.0.backup`، یا `DATABASE_RESTORE_FILENAME` را روی نام آن بگذارید. پشتیبان‌هایی که نسخه‌های قدیمی‌تر با نام `db-<day of the month>.backup` ساخته‌اند به همین روش بازیابی می‌شوند. پیش از آنکه تأیید بخواهد، همچنین بررسی می‌کند که `ENCRYPTION_SECRET` همان کلیدی باشد که پشتیبان با آن رمزگذاری شده، و اگر نباشد متوقف می‌شود: `ENCRYPTION_SECRET` را روی مقداری بگذارید که در نصبی داشت که پشتیبان را ساخت، سپس دوباره اجرا کنید. پشتیبانی که هنگام چرخش `ENCRYPTION_SECRET` ساخته شده، به هر دو کلید آن چرخش نیاز دارد، همان‌طور که نصبی که آن را ساخت داشت: کلید جدید به‌عنوان `ENCRYPTION_SECRET`، و کلیدی که جایگزینش شد به‌عنوان `ENCRYPTION_SECRET_PREVIOUS`.

بازیابی خودش OneUptime را متوقف می‌کند و در پایان دوباره اجرا می‌کند، پس آن را در حال اجرا بگذارید. پیش از آنکه چیزی را تغییر دهد، پایگاه داده را همان‌طور که هست در `Backups/before-restore-<date>T<time>Z-v<version>.backup` ذخیره می‌کند (`npm run restore -- --no-safety-backup` از این کار می‌گذرد). پشتیبان را در یک پایگاه دادهٔ تازه بازیابی می‌کند، آن را به نسخهٔ نصب‌شدهٔ OneUptime می‌رساند، و تنها پس از آن، آن را جای پایگاه دادهٔ OneUptime می‌گذارد و پایگاه دادهٔ قبلی را با نام `oneuptimedb_old_<time>` نگه می‌دارد. اگر گامی شکست بخورد، می‌گوید کدام، و پایگاه دادهٔ OneUptime همان‌طور که بود می‌ماند. وقتی از داده‌های بازیابی‌شده راضی بودید، پایگاه دادهٔ قدیمی را با فرمانی که بازیابی در پایان چاپ می‌کند حذف کنید.

پشتیبان روی همان نسخه‌ای از OneUptime که آن را ساخته، یا نسخه‌ای تازه‌تر، بازیابی می‌شود. برای بازگشت به نسخه‌ای قدیمی‌تر با پشتیبانی که آن نسخه ساخته، `ONEUPTIME_ROLLBACK_RESTORE=<backup> npm run rollback` را اجرا کنید: به تگ آن نسخه می‌رود و پیش از راه‌اندازی آن، پشتیبان را جای پایگاه داده می‌گذارد، همان‌طور که [بازگشت در Docker Compose](/docs/installation/upgrading#بازگشت-در-docker-compose) شرح می‌دهد. `npm run rollback` تا 14.0.94 به عقب برمی‌گردد: برای نسخه‌ای قدیمی‌تر، به تگ آن بروید و `APP_TAG` را روی آن بگذارید، همان‌طور که آن بخش می‌گوید، سپس پشتیبانی را بازیابی کنید که آن نسخه ساخته است. با PostgreSQL خودتان (`DATABASE_RESTORE_HOST`)، کاربر آن باید اجازهٔ ساختن پایگاه داده داشته باشد (`ALTER USER <user> CREATEDB;`)، و باید مالک پایگاه دادهٔ OneUptime یا ابرکاربر باشد.

> [!CAUTION]
> `restore.sh` کل پایگاه داده را با پشتیبان جایگزین می‌کند: هر چه از زمان ساختن پشتیبان تغییر کرده، از OneUptime پاک می‌شود. پیش از شروع می‌پرسد؛ پشتیبان و نام پایگاه داده‌ای را که نشان می‌دهد بررسی کنید.

## فقط آنچه را لازم دارید اجرا کنید

بسیاری از سرورها OneUptime را برای یک کار اجرا می‌کنند، مثلاً پایش وب‌سایت‌ها و انتشار یک صفحهٔ وضعیت. یک مدیر ارشد می‌تواند محصولاتی را که کسی از آن‌ها استفاده نمی‌کند، برای همهٔ پروژه‌های سرور به‌یک‌باره خاموش کند، زیر **تنظیمات > محصولات** در Admin Dashboard.

- **پیش‌تنظیم‌ها** همهٔ کلیدها را با یک کلیک تنظیم می‌کنند: **پایش و صفحات وضعیت** مانیتورها، حوادث، آنکال، صفحات وضعیت و تعمیر و نگهداری زمان‌بندی‌شده را نگه می‌دارد؛ **واکنش به حوادث** هشدارها، SLOها، گردش‌های کاری و رانبوک‌ها را اضافه می‌کند؛ **همه‌چیز** همهٔ محصولات را نگه می‌دارد. **انتخاب محصولات یکی‌یکی** یک محصول را به‌تنهایی روشن یا خاموش می‌کند. کاربران، تیم‌ها و تنظیمات پروژه همیشه روشن‌اند.
- محصولی که خاموش است از منوی **محصولات** هر پروژه، از «خانه» و از جستجو حذف می‌شود، و **تنظیمات پروژه > محصولات** آن را خاموش نشان می‌دهد. لینکی به یکی از صفحه‌های آن می‌گوید که این محصول در این سرور خاموش است و چه کسی می‌تواند آن را روشن کند.
- API، گردش‌های کاری و برنامه‌های Slack، Microsoft Teams، Mattermost و Matrix از ساختن، تغییر دادن یا حذف رکوردهای آن محصول خودداری می‌کنند، و پرسش از هوش مصنوعی آن را کنار می‌گذارد. خواندن همچنان کار می‌کند، چون محصولاتی که روشن می‌مانند رکوردهای محصولات دیگر را نشان می‌دهند: یک حادثه مانیتورهایش را نام می‌برد.
- OneUptime AI هیچ کاری روی محصول آغاز نمی‌کند: نه بررسی، نه پیش‌نویس گزارش پس از حادثه، نه رفع مشکل، نه رفع کد و نه بینش. تا وقتی محصول رانبوک‌ها خاموش است، یک رانبوک همچنان با زمان‌بندی، وب‌هوک و قواعد خودش اجرا می‌شود و هیچ چیز دیگری آن را آغاز نمی‌کند: نه یک شخص، نه رفع خودکار مشکل، نه OneUptime AI، نه یک پلی‌بوک امنیتی و نه یک گردش کار.
- چیزی حذف نمی‌شود، و آنچه از قبل اجرا می‌شود به اجرا ادامه می‌دهد: مانیتورها به بررسی ادامه می‌دهند، صفحه‌های وضعیت منتشرشده در دسترس می‌مانند، و تله‌متری همچنان می‌رسد، مگر اینکه دریافت آن را هم متوقف کنید. محصولی که دوباره روشن شود همان‌طور که بود برمی‌گردد.

برای تعیین محصولات به‌صورت کد، `SERVER_PRODUCTS` را در `config.env` (در Helm: `products.onThisServer`) روی `everything`، `monitoring-and-status-pages`، `incident-response` یا کلید محصولاتی که باید روشن بمانند بگذارید، مانند `monitors,incidents,on-call,status-pages`. این یک مقدار آغازین است: همین که یک مدیر **تنظیمات > محصولات** را ذخیره کند، آنچه او ذخیره کرده اعمال می‌شود.

### پروفایل پایش و صفحات وضعیت

برای سروری که فقط وب‌سایت‌ها و APIها را پایش می‌کند و صفحه‌های وضعیت منتشر می‌کند، این‌ها را در `config.env` تنظیم کنید و سپس `npm start` را اجرا کنید:

```bash
SERVER_PRODUCTS=monitoring-and-status-pages
DISABLE_TELEMETRY_INGESTION=true
GLOBAL_RUNNER_REPLICAS=0
MQTT_INGEST_ENABLED=false
```

| تنظیم | چه می‌کند |
| --- | --- |
| `SERVER_PRODUCTS=monitoring-and-status-pages` | هر پروژه مانیتورها، حوادث، آنکال، صفحات وضعیت و تعمیر و نگهداری زمان‌بندی‌شده را ارائه می‌کند. |
| `DISABLE_TELEMETRY_INGESTION=true` | OneUptime هیچ‌یک از لاگ‌ها، متریک‌ها، تریس‌ها یا پروفایل‌هایی را که برایش فرستاده می‌شود نگه نمی‌دارد. تله‌های SNMP که پراب‌ها می‌فرستند هم به‌صورت لاگ نگه داشته نمی‌شوند، ولی همچنان از راه مانیتورهایی که منتظرشان هستند حادثه و هشدار باز می‌کنند. لاگ‌ها، متریک‌ها، ترِیس‌ها، پروفایل‌های کارایی و استثناها خاموش نشان داده می‌شوند. |
| `GLOBAL_RUNNER_REPLICAS=0` | سرویس `global-runner` اجرا نمی‌شود. فقط رانبوک‌ها و اصلاح‌های کد OneUptime AI از آن استفاده می‌کنند. |
| `MQTT_INGEST_ENABLED=false` | شنونده‌های MQTT که دستگاه‌های IoT به آن‌ها داده می‌فرستند خاموش می‌شوند. |

شش سرویس همچنان اجرا می‌شوند: `ingress`، `app`، `probe-1`، `browser-runner`، `postgres` و `clickhouse`. ClickHouse می‌ماند، چون مانیتورها نتیجه‌ها و لاگ‌هایشان را در آن نگه می‌دارند. روی Kubernetes، `products.onThisServer: monitoring-and-status-pages`، `telemetry.disableIngestion: true` و `globalRunner.enabled: false` را در values Helm خود تنظیم کنید.

**چه چیزی لازم دارد.** روی نسخهٔ 18.3.0 با Docker Compose اندازه‌گیری شد، هر سرویس محدود به همان ۴ هستهٔ CPU، مانند سروری با ۴ هسته. حافظه همان است که `docker stats` گزارش می‌کند، میانگین پنج خوانش با فاصلهٔ ۳۰ ثانیه:

| سرویس | در حالت آرام | با ۱۰۰ مانیتور |
| --- | --- | --- |
| `ingress` | ۳۹۷ MiB | ۳۸۹ MiB |
| `app` | ۶۲۳ MiB | ۶۵۹ MiB |
| `probe-1` | ۱۹۶ MiB | ۱۷۳ MiB |
| `postgres` | ۱۸۶ MiB | ۱۹۸ MiB |
| `clickhouse` | ۵۵۰ MiB | ۵۷۴ MiB |
| `valkey` | ۱۲ MiB | ۱۳ MiB |
| مجموع | ۱٬۹۶۴ MiB | ۲٬۰۰۶ MiB |

حالت آرام یعنی ۱۰ دقیقه پس از آماده شدن OneUptime، بدون هیچ مانیتوری. با ۱۰۰ مانیتور یعنی ۳۰ دقیقه پس از افزودن ۱۰۰ مانیتور Website که هر دقیقه بررسی می‌کنند و یک صفحهٔ وضعیت عمومی که آن‌ها را نشان می‌دهد. هنگام راه‌اندازی OneUptime، سرویس‌ها یکی دو دقیقه بیشتر مصرف می‌کنند: روی هم تا ۳٬۶۳۹ MiB. در حالت آرام هیچ‌کدام بیش از یک‌دهم یک هستهٔ CPU مصرف نکرد.

پس از این ۳۰ دقیقه، داده‌های PostgreSQL ۱۸۹ MiB و داده‌های ClickHouse ۳۲۲ MiB جا گرفته بودند که تقریباً همه‌اش لاگ‌های خود ClickHouse بود: بررسی‌های مانیتورها کمتر از ۲ MiB جا گرفتند.

پس این پروفایل روی سروری با ۴ هستهٔ CPU و ۶ GB حافظه اجرا می‌شود و برای سیستم، Docker و یک به‌روزرسانی هم جا می‌ماند. nginx در `ingress` برای هر هسته یک worker راه می‌اندازد، پس روی سروری با هسته‌های بیشتر، بیشتر مصرف می‌کند: حدود ۶۵۵ MiB روی ۳۲ هسته.

یک پراب با تنظیمات پیش‌فرضش هم‌زمان حداکثر ۵۰ مانیتور را بررسی می‌کند: ۵ worker (`GLOBAL_PROBE_1_MONITORING_WORKERS`) که هر کدام ۱۰ مانیتور را بررسی می‌کند (`GLOBAL_PROBE_1_MONITOR_FETCH_LIMIT`). به محض اینکه جا داشته باشد مانیتورهای بیشتری می‌خواهد، و از این رو به ۵۰ مانیتور در دقیقه محدود نیست: در اندازه‌گیری با ۲۵۲ مانیتور وب‌سایت، API و پورت که هر دقیقه بررسی می‌شوند، همهٔ آن‌ها را هر دقیقه بررسی کرد. اندازه‌گیری بالا همین تنظیمات پیش‌فرض را نگه داشت: پراب هر یک از ۱۰۰ مانیتور را هر دقیقه بررسی کرد. پرابی که عقب بماند این را در سلامت OneUptime در داشبورد مدیریت نشان می‌دهد: یکی از این دو تنظیم را در `config.env` بالا ببرید تا هم‌زمان مانیتورهای بیشتری را بررسی کند.

## محدودیت‌های حافظه

روی سروری که Docker در آن کمتر از ۱۶ GB حافظه دارد، `npm start` به ClickHouse، Valkey و `probe-1` محدودیت حافظهٔ خودشان را می‌دهد و آن را در `config.env` می‌نویسد. سرویس‌های خود OneUptime دیگر Node.js اجرا نمی‌کنند و محدودیتی برای تنظیم ندارند: `npm start` به‌جای آن برای هر کدام سهمی از حافظه کنار می‌گذارد، به اندازهٔ هیپ Node.js آن. آن‌گاه در یک لحظهٔ پرکار، یک سرویس درون محدودیت خودش کار می‌کند، به جای اینکه حافظهٔ کل سرور را تمام کند. همراه با بافرهای مشترک PostgreSQL و سهم‌های کنار گذاشته، این محدودیت‌ها روی هم حدود چهار پنجم حافظه می‌شوند، و `npm start` آنچه را تنظیم کرده نشان می‌دهد.

| تنظیم | چه چیزی را محدود می‌کند | سهم از حافظه | دست‌کم |
| --- | --- | --- | --- |
| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE` | ClickHouse، بر حسب بایت | ۱/۳ | ۱۰۲۴ MB |
| `VALKEY_MAX_MEMORY` | Valkey | ۱/۱۶ | ۲۵۶ MB |
| `GLOBAL_PROBE_1_MEMORY_LIMIT` | `probe-1` و `browser-runner`، هر کدام جداگانه: خود پراب و مرورگرهای اجراهای مصنوعی‌اش | — | ۲۰۴۸ MB |

`GLOBAL_PROBE_1_MEMORY_LIMIT` روی هر سروری که تنظیم شود ۲۰۴۸ MB است: جا در `browser-runner` برای یک اجرای مصنوعی تا ۱٫۵ GiB، پس `probe-1` اجراهای مصنوعی‌اش را یکی‌یکی انجام می‌دهد، و لاگ `browser-runner` هنگام راه‌اندازی همین را می‌گوید. این محدودیت جزو آن چهار پنجم نیست، چون مرورگر هر اجرا، معمولاً ۶۰۰ تا ۹۰۰ MiB، فقط تا وقتی اجرا ادامه دارد حافظه می‌گیرد. تا وقتی `config.env` مقدار `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY` یا `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES` را تعیین کند، `npm start` هیچ محدودیتی به `probe-1` نمی‌دهد و در هر راه‌اندازی همین را می‌گوید: یک `config.env` از نسخهٔ 18.3.0 یا قدیمی‌تر آن‌ها را `4` و `1610612736` می‌گذارد، یعنی چهار اجرای همزمان هر کدام تا ۱٫۵ GiB، که در ۲۰۴۸ MB جا نمی‌شود. هر دو را خالی کنید تا محدودیت تنظیم شود.

`npm start` تنظیمی را که خالی است یا وجود ندارد پر می‌کند، و مقداری را که خودتان گذاشته‌اید نگه می‌دارد: تنظیمی که خالی‌اش کنید در اجرای بعدی دوباره اندازه‌گذاری می‌شود. با ۱۶ GB یا بیشتر هیچ‌کدام را تنظیم نمی‌کند، و هر سرویس پیش‌فرض خودش را نگه می‌دارد. با هم‌پوشان کم‌حافظه هم هیچ‌کدام را تنظیم نمی‌کند، چون آن هم‌پوشان خودش هر کانتینر را محدود می‌کند. نصبی که از پیش از این تنظیمات مانده، `VALKEY_MAX_MEMORY=2gb` را در `config.env` دارد، که `npm start` نگهش می‌دارد: وقتی می‌گوید محدودیت‌ها روی هم سهم زیادی از حافظه می‌شوند، آن تنظیم را خالی کنید.

`npm start` همچنین حافظه‌ای را که محدودیت‌ها را بر اساس آن محاسبه کرده، به‌صورت `ONEUPTIME_MEMORY_SIZED_FOR` در `config.env` می‌نویسد. وقتی حافظهٔ Docker بیش از ۵٪ تغییر کند، مثلاً وقتی اندازهٔ سرور را تغییر می‌دهید، هر محدودیتی را که هنوز همان مقدار نوشته‌شده را دارد دوباره محاسبه می‌کند. با ۱۶ GB یا بیشتر، و بدون هم‌پوشان مقیاس، آن‌ها را خالی می‌کند تا هر سرویس دوباره پیش‌فرض خودش را بگیرد. هر محدودیتی را که تغییر داده چاپ می‌کند. محدودیتی که خودتان تغییر داده‌اید همان‌طور که گذاشته‌اید می‌ماند؛ وقتی کمتر از نصف مقداری باشد که `npm start` به آن می‌داد، `npm start` در هر راه‌اندازی این را می‌گوید.

ClickHouse پرس‌وجویی را که آن را از محدودیتش فراتر ببرد رد می‌کند، و Valkey پر نوشتن‌ها را رد می‌کند که فرستندگان تله‌متری دوباره امتحانشان می‌کنند. یک `config.env` از پیش از نسخهٔ 19.0.0 ممکن است هنوز هیپ‌های Node.js را که `npm start` نوشته بود داشته باشد، مانند `APP_NODE_MAX_HEAP_MB`: `npm start` هر کدام را که هنوز همان مقداری است که خودش نوشته بود خالی می‌کند، چون دیگر چیزی آن‌ها را نمی‌خواند، و سرور تنظیمی را که خودتان گذاشته‌اید نام می‌برد.

با هم‌پوشان مقیاس، `npm start` محدودیت‌ها را روی هر سروری، ۱۶ GB یا بیشتر هم، محاسبه می‌کند، و برای هر رونوشت سرویس‌های `worker`، `critical-worker` و `telemetry-writer` این هم‌پوشان سهمی کنار می‌گذارد. Valkey این هم‌پوشان، به‌جای `VALKEY_MAX_MEMORY`، `SCALE_VALKEY_MAX_MEMORY` را می‌گیرد، که اگر خالی باشد ۴ GB است، و PostgreSQL آن ۱ GB برای بافرهای مشترک. این هم‌پوشان آن Valkey را فقط وقتی راه می‌اندازد که `COMPOSE_PROFILES` پروفایلی را نام ببرد، هر پروفایلی: با هم‌پوشان به‌تنهایی، `npm start` هیچ Valkeyای حساب نمی‌کند و آن ۴ GB را برای ClickHouse می‌گذارد. پس سهم سرویس‌ها کوچک‌تر است، و ClickHouse باقی‌ماندهٔ ۸۵٪ حافظه را می‌گیرد. برای هیچ سرویسی بیش از ۸۰۹۶ MB کنار گذاشته نمی‌شود.

| تنظیم | چه چیزی را محدود می‌کند | سهم از حافظه | دست‌کم |
| --- | --- | --- | --- |
| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE` | ClickHouse، بر حسب بایت | باقی‌ماندهٔ ۸۵٪ | ۱۰۲۴ MB |
| `GLOBAL_PROBE_1_MEMORY_LIMIT` | `probe-1` و `browser-runner`، هر کدام جداگانه: خود پراب و مرورگرهای اجراهای مصنوعی‌اش | ۱/۸ | ۲۰۴۸ MB |

روی سروری با ۱۶ GB که هر لایه با دو رونوشت خود اجرا می‌شود، محدودیت‌ها روی هم ۸۵٪ حافظه می‌شوند. `probe-1` روی سرور ۱۶ GB هر بار یک اجرای مصنوعی انجام می‌دهد، روی ۳۲ GB دو تا هم‌زمان، و روی ۶۴ GB چهار تا. وقتی `WORKER_REPLICAS`، `CRITICAL_WORKER_REPLICAS` یا `TELEMETRY_WRITER_REPLICAS` رونوشت‌های بیشتری اجرا کند و محدودیت‌ها را از نه‌دهم حافظه فراتر ببرد، `npm start` تنظیمی را که باید پایین بیاورید نام می‌برد. اگر روی سروری با ۱۶ GB یا بیشتر هم‌پوشان را بردارید، `npm start` محدودیت‌هایی را که نوشته بود خالی می‌کند.

## پروفایل‌های کم‌حافظه و مقیاس‌پذیری

دو فایل هم‌پوشان Compose کنار `docker-compose.yml` عرضه می‌شوند تا OneUptime را بدون ویرایش فایل پایه برای میزبان‌های محدود یا سرورهای چندهسته‌ای اندازه بگیرید.

### هم‌پوشان کم‌حافظه (سرورهای ۴–۸ GB)

فایل `docker-compose.low-ram.yml` را لایه‌گذاری کنید تا حافظهٔ کانتینرها محدود شود، PostgreSQL تنظیم شود (`shared_buffers=128MB`، `effective_cache_size=384MB`، `max_connections=100`)، حافظهٔ Valkey (`VALKEY_MAX_MEMORY=256mb`) و کش‌های نشانهٔ ClickHouse (`64 MiB` / `32 MiB`) محدود شوند، دریافت تله‌متری خاموش شود و `global-runner` اجرا نشود:

```ini title="config.env"
ONEUPTIME_COMPOSE_OVERLAY=low-ram
SERVER_PRODUCTS=monitoring-and-status-pages
```

```bash
npm start
```

این هم‌پوشان `ingress` را به ۵۱۲ MiB و nginx درون آن را به دو worker محدود می‌کند، به جای یک worker برای هر هسته، پس روی سروری با هسته‌های بیشتر حافظهٔ بیشتری لازم ندارد. برای تعداد دیگری، `NGINX_WORKER_PROCESSES` را در `config.env` تنظیم کنید و فرمان بالا را دوباره اجرا کنید: هر worker حدود ۷ MiB مصرف می‌کند و با چهار worker، مصرف `ingress` روی نسخهٔ 18.3.0 برابر ۳۵۹ MiB بود.

`npm start`، `npm run update` و دیگر اسکریپت‌های npm تا وقتی `config.env` این هم‌پوشان را نام ببرد آن را اضافه می‌کنند، و اگر `docker-compose.override.yml` دارید، آن را پس از آن. `SERVER_PRODUCTS=monitoring-and-status-pages` محصولاتی را که این هم‌پوشان برایشان اندازه گرفته شده به هر پروژه می‌دهد: پایش، صفحه‌های وضعیت، حوادث و آنکال. با این هم‌پوشان، دریافت تله‌متری خاموش می‌ماند، هر چه `SERVER_PRODUCTS` بگوید.

جایی که Docker کمتر از ۸ GB حافظه دارد، نصب‌کننده می‌پرسد که آیا این پروفایل اجرا شود، و `npm start` هم در ترمینال همین را می‌پرسد: پاسخ در `config.env` نوشته می‌شود، و `ONEUPTIME_COMPOSE_OVERLAY=none` یک «نه» را نگه می‌دارد تا هیچ‌کدام دوباره نپرسند. برای اجرای کل پشته، `ONEUPTIME_COMPOSE_OVERLAY=none` را تنظیم کنید، و `SERVER_PRODUCTS` را روی محصولاتی که می‌خواهید، سپس `npm start` را اجرا کنید. فایل `config.env` که هم‌پوشان را در `COMPOSE_FILE` نام می‌برد، همان‌طور که این راهنما پیش‌تر می‌گفت، همچنان کار می‌کند.

### هم‌پوشان مقیاس و پروفایل‌های اختیاری (سرورهای ۱۶+ GB)

فایل `docker-compose.scale.yml` را لایه‌گذاری کنید تا سقف حافظهٔ PostgreSQL، ClickHouse و Valkey بالاتر برود و در صورت نیاز لایه‌های اختصاصی `worker`، `critical-worker`، `telemetry-writer` و `pgbouncer` را با پروفایل‌های Docker Compose جدا کنید:

```ini title="config.env"
COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml
COMPOSE_PROFILES=worker,critical-worker,telemetry-writer,pgbouncer
DISABLE_QUEUE_WORKERS=true
WORKER_QUEUES=-critical
TELEMETRY_WRITER_URL=http://telemetry-writer:3002
DATABASE_HOST=pgbouncer
DATABASE_PORT=6432
```

این‌ها را در `config.env` بگذارید، و از جدول زیر فقط پروفایل‌هایی را که به کار می‌برید و تنظیمات آن‌ها را نگه دارید، سپس `npm start` را اجرا کنید. `npm start` و `npm run update` فرمان Compose را با `config.env` اجرا می‌کنند، پس هر دو هم‌پوشان و پروفایل‌هایش را نگه می‌دارند. `COMPOSE_PROFILES` همهٔ پروفایل‌هایی را که به کار می‌برید فهرست می‌کند: با ClamAV همراه، `COMPOSE_PROFILES=clamav,worker`. این دو یک `docker-compose.override.yml` را هم نگه می‌دارند: Compose فقط تا وقتی `COMPOSE_FILE` تنظیم نشده آن را خودش می‌خواند، پس آن را پس از فایل‌هایی که `COMPOSE_FILE` نام می‌برد اضافه می‌کنند.

| پروفایل | چه چیزی اضافه می‌کند | تنظیمات متناظر در `config.env` |
| --- | --- | --- |
| `worker` | پردازشگرهایی که کارهای پس‌زمینه را به‌جای `app` اجرا می‌کنند (`WORKER_REPLICAS`، پیش‌فرض `2`). | `DISABLE_QUEUE_WORKERS=true` را بگذارید تا `app` فقط API/UI/دریافت را پاسخ دهد. |
| `critical-worker` | کارگرهایی که فراخوانی آنکال و تشدیدها، نتیجه‌های پراب‌ها، ارزیابی‌های مانیتورهای تله‌متری و پیگیری‌های حوادث تازه را به‌تنهایی انجام می‌دهند، تا سیل تله‌متری نتواند سرعتشان را پایین بیاورد (`CRITICAL_WORKER_REPLICAS`، پیش‌فرض `2`). | `WORKER_QUEUES=-critical` را بگذارید تا `app` و `worker` آن صف‌ها را به آن‌ها بسپارند. |
| `telemetry-writer` | لایهٔ نویسندهٔ fan-in با اندازهٔ ثابت برای ClickHouse (`TELEMETRY_WRITER_REPLICAS`، پیش‌فرض `2`). | `TELEMETRY_WRITER_URL=http://telemetry-writer:3002` را بگذارید. |
| `pgbouncer` | استخر اتصال تراکنشی PgBouncer روی پورت داخلی `6432`. | `DATABASE_HOST=pgbouncer` و `DATABASE_PORT=6432` را بگذارید. |

تا وقتی `config.env` کاری را به لایه‌ای بسپارد که اجرا نمی‌شود، `npm start` پیش از اجرای هر چیزی متوقف می‌شود و می‌گوید چه چیزی اضافه کنید: `DISABLE_QUEUE_WORKERS=true` بدون سرویس `worker` صف‌ها را به هیچ‌کس نمی‌سپارد، پس هیچ اعلانی فرستاده نمی‌شود و هیچ کار زمان‌بندی‌شده‌ای اجرا نمی‌شود، و `WORKER_QUEUES=-critical` بدون سرویس `critical-worker` فراخوانی را به هیچ‌کس نمی‌سپارد. وقتی لایه‌ای روی سرور دیگری اجرا می‌شود، مانند کارگرهایی که کارهایشان را از PostgreSQL همین سرور می‌گیرند، آن را در `config.env` نام ببرید، مانند `ONEUPTIME_TIERS_ON_OTHER_HOSTS=worker`.

کانتینرهای `worker` فقط کارگرهای صف را راه‌اندازی می‌کنند (`APP_ROLE=worker`) و کانتینرهای `telemetry-writer` فقط نقاط پایانی تله‌متری را (`APP_ROLE=telemetry-writer`): هیچ‌کدام API، رابط کاربری یا مستندات را ارائه نمی‌دهند و به OTLP روی gRPC یا MQTT گوش نمی‌دهند. برای اینکه یکی از آن‌ها API، رابط کاربری و مستندات را هم راه‌اندازی کند، `WORKER_APP_ROLE=all` یا `TELEMETRY_WRITER_APP_ROLE=all` را در `config.env` بگذارید. کانتینرهای `critical-worker` فقط کارگرهای صف‌های بحرانی را راه‌اندازی می‌کنند (`APP_ROLE=critical-worker`، `WORKER_QUEUES=critical`)، هر چه `WORKER_QUEUES` در `config.env` به بقیه بدهد.

با این هم‌پوشان، `npm start` محدودیت‌های حافظه را متناسب با سرور تعیین می‌کند و برای هر `worker`، `critical-worker` و `telemetry-writer` سهمی از حافظه کنار می‌گذارد، همان‌طور که بخش محدودیت‌های حافظه در بالا می‌گوید.

همچنین می‌توانید محدودیت‌های پایگاه‌های داده را مستقیماً در `config.env` با `POSTGRES_SHARED_BUFFERS`، `POSTGRES_EFFECTIVE_CACHE_SIZE`، `POSTGRES_MAX_CONNECTIONS`، `POSTGRES_WORK_MEM`، `POSTGRES_MAINTENANCE_WORK_MEM`، `POSTGRES_AUTOVACUUM_WORK_MEM`، `POSTGRES_AUTOVACUUM_MAX_WORKERS`، `CLICKHOUSE_MAX_CONCURRENT_QUERIES`، `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE_RATIO`، `CLICKHOUSE_MARK_CACHE_SIZE`، `CLICKHOUSE_INDEX_MARK_CACHE_SIZE` و حافظهٔ Valkey تنظیم دقیق کنید: زیر این هم‌پوشان، حافظهٔ Valkey همان `SCALE_VALKEY_MAX_MEMORY` است (اگر خالی باشد `4gb`)، نه `VALKEY_MAX_MEMORY`.

با پروفایل `pgbouncer`، PostgreSQL فقط اتصال‌هایی را می‌بیند که استخر PgBouncer باز می‌کند: حداکثر `PGBOUNCER_DEFAULT_POOL_SIZE` (به‌طور پیش‌فرض ۲۰۰)، با سقف `PGBOUNCER_MAX_DB_CONNECTIONS`. وقتی همه در حال استفاده باشند، دستورها در PgBouncer منتظر می‌مانند و پس از `PGBOUNCER_QUERY_WAIT_TIMEOUT` (۳۰ ثانیه) رد می‌شوند. **سلامت > ظرفیت** استخر PgBouncer را می‌خواند: وقتی دستوری یک ثانیه در آن منتظر مانده باشد، یا در دو خوانش به فاصلهٔ یک ثانیه دستورهایی منتظر باشند، **اتصال‌های PostgreSQL** نزدیک به حد خود است و مدیران ارشد ایمیلی دریافت می‌کنند. استخری که پر است اما چیزی در آن منتظر نیست سالم است. `PGBOUNCER_DEFAULT_POOL_SIZE` را در `config.env` بالا ببرید، در محدودهٔ `PGBOUNCER_MAX_DB_CONNECTIONS` (به‌طور پیش‌فرض ۴۵۰) و `POSTGRES_MAX_CONNECTIONS` (به‌طور پیش‌فرض ۵۰۰)، و اگر بیشتر لازم شد آن‌ها را هم بالا ببرید، و `npm start` را اجرا کنید. یا به PostgreSQL پردازندهٔ بیشتری بدهید تا هر دستور اتصالش را مدت کمتری نگه دارد. جز اتصال‌های استخر، PostgreSQL برای هر سروری که کارهای پس‌زمینه را اجرا می‌کند یک اتصال دیگر هم دارد که سرور از راه آن از کارهای تازه باخبر می‌شود.

برای اینکه هم‌پوشان و پروفایل‌هایش در `npm start` و `npm run update` روشن بمانند، آن‌ها را در `config.env` تنظیم کنید: `COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml`، و `COMPOSE_PROFILES` با پروفایل‌هایی که اجرا می‌کنید، مانند `worker,pgbouncer`. `config.example.env` همهٔ تنظیماتی را که این هم‌پوشان می‌خواند فهرست می‌کند.

برای اینکه بدانید سروری به این هم‌پوشان نیاز دارد یا نه، **Admin Dashboard ← سلامت OneUptime ← ظرفیت** را باز کنید. **برنامه ظرفیت** می‌گوید آیا چیزی روی سرور کم است: حدی تقریباً پر شده، یا تله‌متری رد می‌شود. وقتی چنین باشد، خط‌های `config.env` را که سطح‌های پروفایل `medium` را اجرا می‌کنند، ادغام‌شده با فایل‌ها و پروفایل‌هایی که `config.env` از پیش نام می‌برد، و سپس `npm start` را چاپ می‌کند.

## داده‌های OneUptime را روی دیسکی جداگانه بگذارید

PostgreSQL، ClickHouse، Valkey و ClamAV داده‌هایشان را در ولوم‌های Docker نگه می‌دارند، زیر ریشهٔ دادهٔ Docker: `/var/lib/docker`، مگر آنکه آن را جابه‌جا کرده باشید. روی بیشتر سرورهای ابری این ریشه روی دیسک کوچک سیستم است، حتی وقتی دیسک بزرگ‌تری برای داده وصل شده باشد، پس OneUptime دیسک سیستم را پر می‌کند و دیسک بزرگ‌تر را خالی می‌گذارد. `npm start` وقتی ریشهٔ دادهٔ Docker روی دیسکی کوچک‌تر از ۱۰۰ GB باشد و دیسک بزرگ‌تری مونت شده باشد هشدار می‌دهد، و `npm start` و `npm run doctor` وقتی کمتر از یک‌پنجم دیسک آن آزاد باشد هشدار می‌دهند. برای دیدن اینکه Docker داده‌هایش را کجا نگه می‌دارد، و آن دیسک چقدر جا دارد:

```bash
df -h "$(docker info --format '{{.DockerRootDir}}')"
```

این گام‌ها ریشهٔ دادهٔ Docker، و داده‌های OneUptime را همراه آن، به دیسکی منتقل می‌کنند که در `/data` مونت شده است: نقطهٔ مونت دیسک خود را به‌جای آن بگذارید. OneUptime از گام نخست تا وقتی دوباره اجرا شود از دسترس خارج است، و هر چه داده بیشتر باشد، کپی بیشتر طول می‌کشد. اگر Docker از انبارهٔ ایمیج containerd استفاده کند، ایمیج‌ها در `/var/lib/containerd` روی دیسک سیستم می‌مانند: داده‌های OneUptime با این حال منتقل می‌شوند. روی یک سرور تازه چیزی برای کپی نیست: پیش از نخستین `npm start`، `data-root` را همان‌طور که گام سوم می‌گوید تنظیم کنید، سپس `sudo systemctl restart docker` را اجرا کنید.

:::steps
### OneUptime و Docker را متوقف کنید

در پوشهٔ `oneuptime`:

```bash
npm stop
sudo systemctl stop docker docker.socket
```

### داده‌های Docker را به دیسک کپی کنید

```bash
sudo mkdir -p /data/docker
sudo rsync -aHAX --numeric-ids /var/lib/docker/ /data/docker/
sudo mv /var/lib/docker /var/lib/docker.old
```

`rsync` مالک و مجوزهای هر فایل را نگه می‌دارد: اگر سرور آن را ندارد، نخست نصبش کنید. ریشهٔ دادهٔ قدیمی، با نامی تازه، می‌ماند تا OneUptime از ریشهٔ تازه اجرا شود.

### Docker را به دیسک تازه ببرید

`data-root` را در `/etc/docker/daemon.json` تنظیم کنید. اگر این فایل وجود ندارد، آن را با این محتوا بسازید:

```json title="/etc/docker/daemon.json"
{
  "data-root": "/data/docker"
}
```

اگر وجود دارد، خط `data-root` را درون آکولادهای آن اضافه کنید، با یک ویرگول میان آن و خط پیش از آن.

### Docker و OneUptime را اجرا کنید

```bash
sudo systemctl start docker
docker info --format '{{.DockerRootDir}}'
npm start
```

فرمان دوم `/data/docker` را چاپ می‌کند. اگر Docker یا OneUptime اجرا نشد، همه چیز را به حالت قبل برگردانید: `sudo systemctl stop docker docker.socket` را اجرا کنید، خط `data-root` را از `/etc/docker/daemon.json` بردارید، `sudo mv /var/lib/docker.old /var/lib/docker` و `sudo systemctl start docker` را اجرا کنید، سپس `npm start` را.

### کپی قدیمی را پاک کنید

وقتی OneUptime مانیتورها، حوادث و تله‌متری شما را مانند قبل نشان داد:

```bash
sudo rm -rf /var/lib/docker.old
```
:::

### دیسک را بزرگ‌تر کنید

وقتی دیسکی که Docker داده‌هایش را روی آن نگه می‌دارد پر شود، یک سرور ابری می‌تواند آن را در همان جا و در حالی که OneUptime اجرا می‌شود بزرگ‌تر کند. دیسک را در کنسول ارائه‌دهندهٔ خود بزرگ کنید، سپس پارتیشن و سامانهٔ فایل آن را روی سرور بزرگ‌تر کنید. برای دیدن اینکه کدام‌اند:

```bash
df -hT "$(docker info --format '{{.DockerRootDir}}')"
lsblk
```

برای سامانهٔ فایل ext4 روی پارتیشن ۱ از `/dev/nvme0n1`:

```bash
sudo growpart /dev/nvme0n1 1
sudo resize2fs /dev/nvme0n1p1
```

برای XFS، سامانهٔ فایل را به‌جای آن با `sudo xfs_growfs` و نقطهٔ مونت آن بزرگ کنید، مانند `sudo xfs_growfs /`. دیسکی که پارتیشن ندارد فقط باید سامانهٔ فایلش بزرگ شود. با LVM، پارتیشن را بزرگ کنید، سپس ولوم فیزیکی و ولوم منطقی را همراه سامانهٔ فایلش، مانند `sudo pvresize /dev/sda2` و `sudo lvextend -r -l +100%FREE /dev/mapper/rl-root`. `growpart` همراه بستهٔ `cloud-guest-utils` می‌آید (در سیستم‌های مبتنی بر RHEL، `cloud-utils-growpart`).

## اجرای کارهای روزمره

`./oneuptime`، در پوشه‌ای که OneUptime در آن نصب شده، کارهای روزمرهٔ یک نصب Docker Compose را انجام می‌دهد. هر کدام فقط روی پروژهٔ Compose همین نصب کار می‌کند: هیچ فرمانی کانتینرها، ایمیج‌ها یا ولوم‌های هیچ چیز دیگری روی سرور را متوقف یا حذف نمی‌کند.

```bash
./oneuptime start              # start OneUptime with config.env
./oneuptime stop               # stop it, and keep its data
./oneuptime restart worker     # restart one service
./oneuptime status             # its containers, then what needs attention
./oneuptime logs app           # the last 100 lines of the app's log
./oneuptime logs app -f        # and follow it
./oneuptime doctor             # check the installation
./oneuptime update             # update to the latest release
./oneuptime backup             # back up its data
./oneuptime help               # every command
```

`logs`، `ps`، `stop` و `restart` فقط به Docker نیاز دارند، پس روی سروری بدون Node.js یا npm هم کار می‌کنند. فرمان‌های دیگر همان اسکریپت‌های `npm start`، `npm run update` و بقیه را با Node.js و بدون npm اجرا می‌کنند، جز `upgrade`، که مانند `npm run upgrade` به npm نیاز دارد. اسکریپت‌های npm همچنان کار می‌کنند. سرویس را پس از `--` به `npm run logs` بدهید، مانند `npm run logs -- app`: npm هشدار می‌دهد که `--services=app` دیگر کار نخواهد کرد. وقتی `./oneuptime doctor` ابزار doctor را اجرا می‌کند، راه‌حل‌هایش فرمان‌های `./oneuptime` را نام می‌برند.

### نشانی، HTTPS یا محصولات را تغییر دهید

نصب‌کننده نشانی‌ای را که مردم OneUptime را با آن باز می‌کنند، چگونگی اتصالشان از راه HTTPS و محصولاتی را که اجرا می‌کند می‌پرسد، اما فقط روی سرور تازه. `./oneuptime configure` همین پرسش‌ها را روی نصبی که از قبل دارید می‌پرسد. هر پرسش مقدار فعلی را از `config.env` نشان می‌دهد، که با فشردن Enter نگهش می‌دارید. فقط تنظیماتی را که تغییر داده‌اید تغییر می‌دهد، سپس OneUptime را با آن‌ها اجرا می‌کند. Docker Compose فقط کانتینرهایی را که تنظیماتشان تغییر کرده دوباره می‌سازد.

```bash
./oneuptime configure
```

برای دادن پاسخ‌ها بی‌آنکه پرسیده شوند، مانند یک اسکریپت:

```bash
./oneuptime configure --host oneuptime.example.com --https letsencrypt --email ops@example.com --products everything
```

`--https` یکی از `http`، `letsencrypt` یا `proxy` (پراکسی معکوس خودتان) را می‌گیرد. `--products` یکی از `everything`، `monitoring-and-status-pages` یا `incident-response` را می‌گیرد. `--no-restart` را بیفزایید تا `config.env` بدون اجرای OneUptime تغییر کند.

برای خواندن یا تغییر یک تنظیم، و سپس اجرای OneUptime با آن:

```bash
./oneuptime config get HOST
./oneuptime config set SERVER_PRODUCTS monitoring-and-status-pages
./oneuptime start
```

`config set` می‌گوید کدام سرویس‌ها این تنظیم را می‌خوانند، که `./oneuptime start` آن‌ها را با آن دوباره می‌سازد. نامی را که هیچ بخشی از OneUptime نمی‌خواند رد می‌کند، و تنظیمی را که احتمالاً منظورتان بوده نام می‌برد.

### OneUptime را با روشن شدن سرور اجرا کنید

```bash
./oneuptime enable-boot
```

این کار باعث می‌شود systemd هنگام روشن شدن سرور Docker را اجرا کند. سپس Docker کانتینرهای OneUptime را دوباره اجرا می‌کند.

## به‌روزرسانی OneUptime

ابتدا پشتیبان بگیرید، سپس اجرا کنید:

```bash
git checkout release
npm run update
```

`npm run update` تنظیمات تازهٔ `config.example.env` را به `config.env` شما می‌افزاید (مقادیر خودتان می‌مانند)، ایمیج‌های تازه را می‌گیرد و نسخهٔ تازه را راه‌اندازی می‌کند. مانند `npm start`، با **OneUptime is up!** تمام می‌شود.

تنظیمات تازه به انتهای `config.env` می‌روند، زیر خطی که نسخه را نام می‌برد، هر کدام با توضیحی از `config.example.env` که آن را شرح می‌دهد، و `npm run update` نام‌هایشان را چاپ می‌کند. تنظیمی که دیگر هیچ نسخه‌ای آن را نمی‌خواند همان‌جا که هست می‌ماند: `npm run update` آن را نام می‌برد تا بتوانید خطش را پاک کنید.

نسخهٔ در حال اجرا هنگام راه افتادن نسخهٔ تازه به سرویس دادن ادامه می‌دهد. نخست مهاجرت‌های پایگاه دادهٔ نسخهٔ تازه در کانتینری جداگانه اجرا می‌شوند. بیشترشان چند ثانیه طول می‌کشند. مهاجرتی که روی یک جدول بزرگ ایندکس می‌سازد، یا منتظر یک قفل می‌ماند، ممکن است چندین دقیقه طول بکشد. بگذارید تمام شود: متوقف کردن آن مهاجرت را برمی‌گرداند و `npm start` بعدی آن را دوباره اجرا می‌کند. سپس برنامهٔ تازه در کنار برنامهٔ قدیمی راه می‌افتد و وقتی آماده شد جای آن را می‌گیرد. در این میان OneUptime حدود دو ثانیه پاسخ نمی‌دهد، در حالی که Docker سرویس `ingress` را جایگزین می‌کند. اگر برنامهٔ تازه آماده نشود، برنامهٔ قدیمی به سرویس دادن ادامه می‌دهد، و `npm run update` متوقف می‌شود و علت را همراه با آخرین خط‌های لاگ آن می‌گوید.

Docker یک دقیقه به برنامهٔ قدیمی فرصت می‌دهد تا متوقف شود. برنامه از این زمان برای تمام کردن کارهای پس‌زمینه‌ای که در حال اجرا دارد و ذخیرهٔ داده‌هایی که نگه داشته استفاده می‌کند. کاری که نزدیک پایان آن دقیقه هنوز در حال اجرا باشد متوقف می‌شود و صف پس از چند دقیقه آن را دوباره شروع می‌کند.

برنامهٔ دوم حدود یک دقیقه به ۵۱۲ MB حافظهٔ آزاد نیاز دارد. اگر کمتر باشد، `npm start` این را می‌گوید، برنامهٔ قدیمی نخست متوقف می‌شود، و OneUptime تا آماده شدن برنامهٔ تازه پاسخ نمی‌دهد. در این حالت مهاجرت‌ها هنگام راه افتادن برنامهٔ تازه اجرا می‌شوند و Docker به آن ۲۰ دقیقه فرصت می‌دهد. اگر بیشتر طول بکشند، `npm run update` با `dependency failed to start` متوقف می‌شود و `npm run doctor` مهاجرتی را که هنوز در حال اجراست نام می‌برد. وقتی تمام شد، `npm start` را اجرا کنید تا بقیه اجرا شوند.

پیش از گرفتن ایمیج‌ها، `npm run update` بررسی می‌کند که دیسکی که Docker ایمیج‌هایش را روی آن نگه می‌دارد برای ایمیج‌های تازه جا داشته باشد: تقریباً به اندازهٔ ایمیج‌های OneUptime که اکنون اجرا می‌شوند، و ۲ GB بیشتر برای پایگاه‌های داده. اگر جای کمتری باشد، پیش از هر تغییری متوقف می‌شود و می‌گوید چه مقدار باید آزاد کنید؛ `ONEUPTIME_SKIP_DISK_CHECK=true npm run update` با این حال به‌روزرسانی می‌کند. وقتی نسخهٔ تازه بالا آمد، ایمیج‌های نسخه‌های پیشین را که هیچ کانتینری از آن‌ها استفاده نمی‌کند حذف می‌کند تا دیسک با هر به‌روزرسانی پرتر نشود. فقط ایمیج‌هایی از OneUptime را که دیگر تگی ندارند و ایمیج‌هایی را که این نصب اجرا کرده است حذف می‌کند؛ هرگز ایمیجی را که کانتینری از آن استفاده می‌کند حذف نمی‌کند، و هرگز یک ولوم را. ایمیجی که تگ دارد، تا وقتی نصب دیگری روی سرور، مانند یک نسخهٔ staging متوقف‌شده، ممکن است هنوز به آن نیاز داشته باشد، می‌ماند: نامش برده می‌شود، همراه با `docker image rm` که وقتی دیگر چیزی به آن نیاز ندارد حذفش می‌کند. برای نگه داشتن آن‌ها، `npm run update -- --keep-old-images` را اجرا کنید یا `ONEUPTIME_KEEP_OLD_IMAGES=true` را در `config.env` بگذارید. `npm run cleanup` هر بار که اجرایش کنید آن‌ها را حذف می‌کند.

`npm run update` هم مانند `npm start`، پیش از آنکه چیزی را تغییر دهد، آنچه را گرفتن ایمیج‌ها لازم دارد بررسی می‌کند: وقتی این سرور از راه یک پراکسی به بیرون وصل می‌شود اما Docker daemon پراکسی‌ای ندارد، هشدار می‌دهد، و روی مقداری از `IMAGE_REGISTRY` که Docker Compose نمی‌پذیرد متوقف می‌شود. `ONEUPTIME_SKIP_PREFLIGHT=true npm run update` از این بررسی‌ها می‌گذرد. وقتی گرفتن ایمیج‌ها شکست می‌خورد، Docker دلیلش را می‌گوید، و `npm run update` می‌گوید کار به کجا رسیده است: نسخه‌ای که اجرا می‌شد هنوز اجرا می‌شود، و فایل‌های این پوشه و `config.env` اکنون از آنِ نسخهٔ تازه‌اند. وقتی Docker توانست ایمیج‌ها را بگیرد، `npm run update` را دوباره اجرا کنید.

پیش از آنکه چیزی را تغییر دهد، `npm run update` می‌پرسد که آیا `npm run backup` اجرا شود. وقتی پشتیبان‌گیری Enterprise Edition راه‌اندازی شده و پشتیبان‌گیری زمان‌بندی‌شده روشن است، اگر نسخهٔ تازه مهاجرت‌های پایگاه داده‌ای برای اجرا داشته باشد، به‌جای آن از برنامه‌ای که در حال اجراست می‌خواهد از PostgreSQL پشتیبان بگیرد، و منتظر آن پشتیبان می‌ماند: اگر شکست بخورد، به‌روزرسانی با خطای آن متوقف می‌شود و چیزی را تغییر نمی‌دهد. وقتی `npm run backup` برای هر شب زمان‌بندی شده و کسی پشت ترمینال نیست که پاسخ دهد، مانند یک کار cron، نخست `npm run backup` را اجرا می‌کند، مگر آنکه نسخهٔ تازه مهاجرتی برای اجرا نداشته باشد. `ONEUPTIME_SKIP_BACKUP=true npm run update` اصلاً پشتیبانی نمی‌گیرد، و `SKIP_PRE_UPGRADE_BACKUP=true npm run update` هیچ‌یک از پشتیبان‌های Enterprise Edition را نمی‌گیرد.

`npm run upgrade` همهٔ این کارها و بیشتر را انجام می‌دهد: وقتی `npm run doctor` چیزی برای درست کردن پیدا کند، پیش از تغییر هر چیزی متوقف می‌شود، و در پایان ارتقا می‌گوید چه چیزی آمد و چه چیزی رفت. [ارتقا با یک فرمان](/docs/installation/upgrading#ارتقا-با-یک-فرمان) را ببینید.

رفتن به یک نسخهٔ اصلی تازه (برای نمونه از ۱۳ به ۱۴) ممکن است کار بیشتری بخواهد: پیش از شروع، [ارتقای OneUptime](/docs/installation/upgrading) را بخوانید.

`APP_TAG=release` در `config.env` همیشه تازه‌ترین نسخهٔ Community Edition را می‌گیرد. برای ماندن روی یک نسخه، `APP_TAG` را روی شمارهٔ آن بگذارید، مانند `14.0.22`. برای Enterprise Edition، برچسب‌ها `enterprise-release` و `enterprise-14.0.22` هستند.

برای دنبال کردن کانال پایدار به‌جای آن، `APP_TAG=stable` را تنظیم کنید (`enterprise-stable` برای Enterprise Edition) و `npm run update` را اجرا کنید: آن‌گاه این پوشه شاخهٔ `stable` را دنبال می‌کند، که تازه‌ترین نسخه‌ای را دارد که یک هفته از انتشارش گذشته و نسخهٔ اصلاحی نداشته است. [کانال‌های انتشار](/docs/installation/upgrading#کانالهای-انتشار) بیشتر می‌گوید.

برای رفتن به یک نسخه و ماندن روی آن، `ONEUPTIME_UPDATE_TO=18.3.0 npm run update` را اجرا کنید: فایل‌های آن نسخه را می‌گیرد و `APP_TAG` را روی آن می‌گذارد، تا ایمیج‌های آن نسخه با فایل‌های خود همان نسخه اجرا شوند. اگر به‌روزرسانی از یک نسخهٔ اصلی بگذرد، `npm run update` پیش از تغییر دادن هر چیزی متوقف می‌شود و این فرمان را برای هر نسخهٔ اصلی به ترتیب چاپ می‌کند.

روی سروری بدون دسترسی به اینترنت، `npm run update` نسخه را از بسته‌ای می‌گیرد که `air-gap.sh` روی رایانه‌ای که به GitHub و Docker Hub دسترسی دارد ذخیره کرده است: `ONEUPTIME_UPDATE_BUNDLE=/path/to/oneuptime-air-gap-14.0.103 npm run update` آن را بررسی می‌کند، ایمیج‌هایش را بارگذاری می‌کند و فایل‌ها را به آن نسخه می‌برد، بدون `docker compose pull`. وقتی `npm run update` به GitHub دسترسی نداشته باشد و بسته‌ای هم نداشته باشد، همین را می‌گوید و چیزی را تغییر نمی‌دهد. `IMAGE_REGISTRY` در `config.env` همهٔ ایمیج‌ها را به‌جای Docker Hub از رجیستری خودتان می‌گیرد. [Docker Compose بدون دسترسی به اینترنت](/docs/installation/air-gapped#docker-compose) را ببینید.

تنظیمی که هنوز روی پیش‌فرضی است که نسخه‌ای بعدی عمداً تغییرش داده، مقدار انتخابی شما نیست: `npm run update` پیش‌فرض تازه را تنظیم می‌کند، یا جایی که پیش‌فرض تازه رفتار OneUptime را تغییر می‌دهد، می‌گوید چه چیزی تغییر کرد، همان‌طور که [تنظیماتی که پیش‌فرضشان تغییر کرد](/docs/installation/upgrading#تنظیماتی-که-پیشفرضشان-تغییر-کرد) فهرست می‌کند. `ONEUPTIME_KEEP_OLD_DEFAULTS` در `config.env` تنظیماتی را که نام می‌برد نگه می‌دارد.

پیش از پشتیبان‌گیری از هر چیزی یا گرفتن هر ایمیجی، `npm run update` تغییرهای ناسازگار میان نسخهٔ در حال اجرا و نسخه‌ای را که به آن می‌رود، با عنوانی که یادداشت‌های انتشار هر نسخه به آن‌ها می‌دهند، فهرست می‌کند و پشت ترمینال می‌پرسد که آیا ادامه دهد، همان‌طور که [تغییرهای ناسازگار میان نسخه‌ها](/docs/installation/upgrading#تغییرهای-ناسازگار-میان-نسخهها) می‌گوید.

### PostgreSQL را به نسخهٔ اصلی جدیدتری منتقل کنید

نصب تازه PostgreSQL 17 را اجرا می‌کند: `npm start` پیش از نخستین راه‌اندازی PostgreSQL، `POSTGRES_VERSION=17` را در `config.env` تنظیم می‌کند. نصبی که `config.env` آن `POSTGRES_VERSION` ندارد، مانند هر نصبی که پیش از آن ساخته شده، PostgreSQL 15 را اجرا می‌کند، که در ۱۱ نوامبر ۲۰۲۷ به پایان عمر خود می‌رسد: سلامت OneUptime از شش ماه پیش از آن روز هشدار می‌دهد. PostgreSQL روی داده‌هایی که نسخهٔ اصلی دیگری ساخته راه نمی‌افتد، پس ایمیج تازه کافی نیست: داده‌ها با یک دامپ و یک بازیابی منتقل می‌شوند، کاری که `npm run upgrade-postgres` انجام می‌دهد. نخست پشتیبان بگیرید، سپس آن را در پوشهٔ `oneuptime` اجرا کنید:

```bash
npm run backup
npm run upgrade-postgres
```

OneUptime را متوقف می‌کند، با PostgreSQL 15 از پایگاه داده در پوشهٔ پشتیبان‌ها دامپ می‌گیرد، PostgreSQL 17 را روی ولوم تازه‌ای به نام `oneuptime_postgres-17` راه می‌اندازد، دامپ را در آن بازیابی می‌کند و ردیف‌های هر جدول را در هر دو سو می‌شمارد. وقتی برابر باشند، `POSTGRES_VERSION=17` و `POSTGRES_VOLUME=postgres-17` را در `config.env` تنظیم می‌کند و OneUptime را روی PostgreSQL 17 اجرا می‌کند. وقتی مرحله‌ای شکست بخورد، ولوم تازه را حذف می‌کند و OneUptime را دوباره روی PostgreSQL 15 و ولوم `oneuptime_postgres` اجرا می‌کند، که داده‌های شما را مانند پیش نگه می‌دارند.

- تا وقتی اجرا می‌شود، OneUptime از دسترس خارج است، به اندازهٔ زمانی که دامپ و بازیابی طول می‌کشند.
- دیسک برای دامپ و برای رونوشت دومی از پایگاه داده جا لازم دارد.
- روی سروری که راهی به Docker Hub ندارد، نخست ایمیج `postgres:17` را با `docker load` بارگذاری کنید.
- با PostgreSQL خودتان (`DATABASE_HOST`)، چیزی را تغییر نمی‌دهد: PostgreSQL خود را همان‌طور که ارائه‌دهنده‌اش شرح می‌دهد ارتقا دهید.
- شروع سریع مستقل `npm run upgrade-postgres` ندارد: `compose.quickstart.yml` نسخهٔ PostgreSQL 15 را اجرا می‌کند.

ولوم `oneuptime_postgres` و دامپ می‌مانند. وقتی OneUptime روی PostgreSQL 17 کار کرد، ولوم را با `docker volume rm oneuptime_postgres` حذف کنید. پس از انتقال، بازگشت به نسخه‌ای از پیش از `POSTGRES_VERSION`، با `npm run rollback` یا `ONEUPTIME_UPDATE_TO`، بدون هیچ تغییری متوقف می‌شود: آن نسخه PostgreSQL 15 را روی ولوم قدیمی راه می‌انداخت، بدون آنچه از آن پس نوشته شده است.

## حذف OneUptime

OneUptime را متوقف کنید و کانتینرها و شبکهٔ آن را حذف کنید:

```bash
npm run down
```

داده‌های شما در ولوم‌های `oneuptime_postgres` و `oneuptime_clickhouse` می‌مانند، و پوشهٔ `oneuptime`، `config.env` و پشتیبان‌های شما را نگه می‌دارد. برای حذف داده‌ها هم:

```bash
sh Scripts/Install/WithConfig.sh docker compose down --volumes --remove-orphans
```

سپس پوشهٔ `oneuptime` را حذف کنید.

> [!CAUTION]
> `--volumes` همهٔ مانیتورها، رخدادها، کاربران و کل تله‌متری را برای همیشه حذف می‌کند. اگر ممکن است به چیزی از آن‌ها نیاز پیدا کنید، ابتدا پشتیبان بگیرید.

پس از `npm run upgrade-postgres`، داده‌های PostgreSQL در ولوم `oneuptime_postgres-17` است، و `oneuptime_postgres` داده‌های پیش از انتقال را تا وقتی حذفش کنید نگه می‌دارد.

## اجرای شروع سریع مستقل

این مراحل برای [شروع سریع مستقل](#شروع-سریع-مستقل-بدون-کلون-بدون-nodejs) است. آن‌ها را در پوشه‌ای اجرا کنید که `compose.quickstart.yml` در آن است. برای متوقف کردنش، `docker compose -f compose.quickstart.yml down` را اجرا کنید: داده‌هایش در ولوم‌هایش می‌ماند، مگر آنکه `--volumes` را اضافه کنید، که آن‌ها را برای همیشه پاک می‌کند.

### به‌روزرسانی شروع سریع

اول پشتیبان بگیرید. سپس هر دو فایل را دوباره در همان پوشه، جایی که `.env` شما می‌ماند، دانلود کنید، ایمیج‌های تازه را بگیرید و اجرایشان کنید:

```bash
curl -fsSLO https://oneuptime.com/compose.quickstart.yml -O https://oneuptime.com/compose.quickstart.seccomp.json
docker compose -f compose.quickstart.yml pull
docker compose -f compose.quickstart.yml up -d
```

فایل را هر بار دانلود کنید: تنظیمات هر نسخه و پیش‌فرض‌های آن‌ها در آن است و ایمیج‌های تازه به آن‌ها نیاز دارند. پیش از رفتن به یک نسخهٔ اصلی تازه، [ارتقای OneUptime](/docs/installation/upgrading) را بخوانید.

فایل تازه همچنین هر پیش‌فرضی را که تغییر کرده، برای هر تنظیمی که `.env` شما ندارد، با خود می‌آورد، بدون هشدارهایی که `npm run update` پیش از آن می‌دهد: [تنظیماتی که پیش‌فرضشان تغییر کرد](/docs/installation/upgrading#تنظیماتی-که-پیشفرضشان-تغییر-کرد) آن‌ها را فهرست می‌کند. اگر `.env` شما شروع سریع را از راه TLS به یک PostgreSQL متعلق به خودتان وصل می‌کند، OneUptime از نسخهٔ پس از 18.4.0 گواهی پایگاه داده را بررسی می‌کند (`DATABASE_SSL_REJECT_UNAUTHORIZED` برابر `true` است) و اگر گواهی از بررسی نگذرد وصل نمی‌شود. پیش از به‌روزرسانی، CA‌ای را که آن را امضا کرده در `DATABASE_SSL_CA` در `.env` بگذارید، مگر آنکه یک CA عمومی امضایش کرده باشد، یا `DATABASE_SSL_REJECT_UNAUTHORIZED=false` را همان‌جا تنظیم کنید تا مانند قبل بدون بررسی آن وصل شود.

مهاجرت‌های پایگاه دادهٔ نسخهٔ تازه هنگام شروع برنامه اجرا می‌شوند: `up -d` تا ۲۰ دقیقه منتظر آن‌ها می‌ماند، و وقتی برنامه آماده شد `ingress`، `probe-1` و `global-runner` را اجرا می‌کند. اگر با `dependency failed to start` متوقف شد در حالی که `docker compose -f compose.quickstart.yml logs app` هنوز `Still applying` می‌گوید، بگذارید مهاجرت تمام شود، سپس `docker compose -f compose.quickstart.yml up -d` را دوباره اجرا کنید.

تا نسخهٔ 18.7، شروع سریع یک Valkey اجرا می‌کرد که کارهای در صف و تأییدهای گردش‌های کاری را که هنوز کسی به آن‌ها پاسخ نداده بود نگه می‌داشت. نسخهٔ تازه به آن نیاز ندارد. وقتی از آنجا به‌روزرسانی می‌کنید، خودش آنچه را Valkey قدیمی هنوز نگه داشته است برمی‌دارد و `up -d` آن کانتینر را برای این کار در حال اجرا می‌گذارد. یک ساعت بعد کانتینر را حذف کنید:

```bash
docker compose -f compose.quickstart.yml rm --stop --force valkey
```

برای اینکه با این حال همراه شروع سریع یک Valkey اجرا کنید، `COMPOSE_PROFILES=ha` و `VALKEY_HOST=valkey` را در `.env` بگذارید، یا اگر ClamAV را هم اجرا می‌کنید `COMPOSE_PROFILES=clamav,ha` را. این Valkey چیزی روی دیسک نگه نمی‌دارد، پس وقتی دوباره راه‌اندازی شود شمارنده‌های محدودیت نرخ از نو آغاز می‌شوند. برای نگه داشتن آن‌ها در volume به نام `valkey`، `VALKEY_APPEND_ONLY=yes` را هم آنجا بگذارید. ClamAV همراه فقط وقتی اجرا می‌شود که `.env` مقدار `COMPOSE_PROFILES=clamav` را داشته باشد، و وقتی `CLAMAV_HOST=clamav` هم آنجا باشد، OneUptime فایل‌های بارگذاری‌شده را با آن بررسی می‌کند.

فایل تازه همچنین پوشهٔ `certs` کنار خودش را در ingress سوار می‌کند، و فایلی را که `TRUSTED_CA_CERTIFICATES_FILE` نام می‌برد در برنامه، ingress، پراب، Runner سراسری و doctor، همان‌طور که نصب کامل می‌کند: گواهی خودتان و مرجع صدور گواهی خودتان از `.env` کار می‌کنند. اگر پوشهٔ `certs` نباشد، Docker آن را خالی می‌سازد. اگر `.env` شما از قبل `TRUSTED_CA_CERTIFICATES_FILE` را تنظیم می‌کند، که پیش‌تر به هیچ کانتینری نمی‌رسید، پیش از به‌روزرسانی آن فایل را سر جایش بگذارید: تا وقتی نباشد، `up -d` با پیام Docker یعنی `bind source path does not exist` پیش از جایگزینی هر کانتینری متوقف می‌شود.

### پشتیبان‌گیری از شروع سریع

PostgreSQL هر چیزی را که پیکربندی می‌کنید نگه می‌دارد. شروع سریع کلیدهای آن را در ولوم‌های `server-secrets` و `agent-secrets` نگه می‌دارد: `ENCRYPTION_SECRET`، که گذرواژه‌هایی را که OneUptime ذخیره می‌کند رمزگذاری می‌کند، مانند گذرواژهٔ سرور SMTP شما، گذرواژهٔ پایگاه داده و کلید پراب. از پایگاه داده و کلیدها با هم، همراه با `.env` خود، پشتیبان بگیرید:

```bash
docker compose -f compose.quickstart.yml exec -T postgres sh -c 'pg_dump -Fc -U "$POSTGRES_USER" "$POSTGRES_DB"' > oneuptime.dump
docker compose -f compose.quickstart.yml run --rm -T init-secrets tar -C /run -cf - oneuptime-secrets oneuptime-agent-secrets > oneuptime-secrets.tar
```

هر کس `oneuptime-secrets.tar` را داشته باشد می‌تواند محتوای دامپ را بخواند: هر دو را بیرون از سرور، جایی که فقط خودتان می‌توانید بخوانید، نگه دارید. تله‌متری ClickHouse در آن‌ها نیست. هر روز پشتیبان بگیرید، مثلاً با cron، سپس در داشبورد مدیریت زیر راه‌اندازی سرور گزینهٔ **از این سرور پشتیبان گرفته می‌شود** را تأیید کنید.

### بازیابی شروع سریع

در شروع سریعی بازیابی کنید که هرگز اجرا نشده است: در پوشه‌ای روی سروری دیگر، یا در پوشه‌ای با نامی دیگر روی همین سرور، چون Docker Compose نام ولوم‌ها را از نام پوشه می‌گیرد. دو فایل را مانند [شروع سریع مستقل](#شروع-سریع-مستقل-بدون-کلون-بدون-nodejs) آنجا بگذارید، همراه با `.env`، `oneuptime.dump` و `oneuptime-secrets.tar`، سپس اجرا کنید:

```bash
docker compose -f compose.quickstart.yml run --rm -T init-secrets tar -C /run -xf - < oneuptime-secrets.tar
docker compose -f compose.quickstart.yml up -d postgres
docker compose -f compose.quickstart.yml exec -T postgres sh -c 'until pg_isready -q -h 127.0.0.1; do sleep 1; done; pg_restore -U "$POSTGRES_USER" -d "$POSTGRES_DB" --no-owner --no-acl --exit-on-error' < oneuptime.dump
docker compose -f compose.quickstart.yml up -d
```

کلیدها پیش از ساخته شدن PostgreSQL برمی‌گردند، پس PostgreSQL با گذرواژهٔ قدیمی پایگاه داده ساخته می‌شود و OneUptime آنچه را سرور قدیمی رمزگذاری کرده بود، از جمله گذرواژهٔ SMTP شما، می‌خواند. پشتیبان روی همان نسخه‌ای از OneUptime که آن را ساخته، یا نسخه‌ای جدیدتر، بازیابی می‌شود. برای بازیابی در شروع سریعی که پیش‌تر اجرا شده، نخست داده‌هایش را با `docker compose -f compose.quickstart.yml down --volumes` پاک کنید.

## نصب خود را بررسی کنید

وقتی چیزی کار نمی‌کند، در پوشهٔ `oneuptime` دستور doctor را اجرا کنید:

```bash
npm run doctor
```

این فرمان آنچه را درست نیست فهرست می‌کند، مهم‌ترین اول، هر خط با راه‌حل دقیق، و با **Everything looks right.** یا شمار مواردی که باید درست شوند تمام می‌شود. هر کانتینر را بررسی می‌کند و آخرین خط‌های لاگ هر کانتینری را که اجرا نمی‌شود نشان می‌دهد، و همچنین `config.env`، اینکه `HOST` به این سرور می‌رسد و پراکسیِ جلوی آن نام میزبان و `X-Forwarded-Proto` را منتقل می‌کند، گواهی را وقتی `PROVISION_SSL` روشن است، و فضای آزاد دیسک را بررسی می‌کند. از خود OneUptime هم می‌پرسد دربارهٔ خودش چه می‌بیند: PostgreSQL، ClickHouse و Valkey، مهاجرت‌ها، صف‌ها، تله‌متری‌ای که پذیرفت و سپس از دست داد و زمان‌هایی از روز گذشته که دریافت نمی‌کرد، تله‌متری‌ای که اکنون رد می‌کند چون بافر آن روی دیسک یا حافظهٔ Valkey تقریباً پر است، اینکه ساعت‌های PostgreSQL، ClickHouse و Valkey با ساعت خودش هم‌خوان‌اند یا نه، نسخه، و گام‌های راه‌اندازی سرور، مانند ایمیل و پراب‌ها. بررسی‌ای از OneUptime که نتوانست اجرا شود هرگز موفق شمرده نمی‌شود: بررسی‌ای که خواندن خودش شکست خورد، مانند پرس‌وجویی که مهلتش تمام شد، با ! و دلیلش علامت می‌خورد، و تا وقتی یکی از آن‌ها نتوانسته اجرا شود، doctor به‌جای **Everything looks right.** با شمار بررسی‌های سرور که چیزی پیدا نکردند و شمار آن‌هایی که نتوانستند اجرا شوند تمام می‌شود. هر یک از این بررسی‌ها چند ثانیه فرصت دارد، تا OneUptime در ۱۰ ثانیه‌ای که doctor منتظر می‌ماند پاسخ دهد: پایگاه داده‌ای که اتصال می‌پذیرد اما به‌موقع پاسخ نمی‌دهد با ✗ به‌عنوان بیش از حد کند علامت می‌خورد، و بررسی‌ای که مهلتش تمام شد با ! به‌عنوان بررسی‌ای که نتوانست اجرا شود. وقتی OneUptime اصلاً به doctor پاسخ ندهد، مانند وقتی یک پایگاه داده گیر کرده است، این هم با ✗ علامت می‌خورد، همراه با فرمانی که لاگ برنامه را نشان می‌دهد. خط‌هایی که با • علامت خورده‌اند دانستنی‌اند، نه خطا، و شمرده نمی‌شوند: اینکه کدام محصولات روی این سرور خاموش‌اند و این کجا تعیین شده است، و بررسی‌هایی که نتوانستند اجرا شوند چون پایگاه داده‌ای که لازم دارند پاسخ نمی‌دهد. نامی در `SERVER_PRODUCTS` که OneUptime نمی‌شناسد با ! علامت می‌خورد تا نگاهی به آن بیندازید. `npm start` هم با همین بررسی‌ها تمام می‌شود و فقط مواردی را که رسیدگی می‌خواهند می‌گوید. doctor همچنین وقتی Docker هنگام بوت اجرا نمی‌شود هشدار می‌دهد، چون در آن صورت OneUptime پس از راه‌اندازی دوبارهٔ سرور برنمی‌گردد، و سروری را که در آن نمی‌تواند این را تشخیص دهد با • علامت می‌زند.

وقتی اجرا شکست بخورد، چون Docker Compose نتوانسته کانتینری را اجرا کند یا OneUptime به‌موقع پاسخ نداده، `npm start` پیش از توقف doctor را اجرا می‌کند: آخرین چیزی که روی صفحه می‌ماند، مشکل است همراه با راه‌حل آن. با این حال با خطا تمام می‌شود، پس اسکریپتی که `npm start` را اجرا می‌کند هم متوقف می‌شود. `npm run update` با `npm start` تمام می‌شود، پس همین برای به‌روزرسانی هم صدق می‌کند.

وقتی OneUptime آماده نیست، doctor از درون کانتینر برنامه از آن می‌پرسد دربارهٔ خودش چه می‌بیند، پس پاسخ به ingress وابسته نیست. وقتی برنامه اجرا نمی‌شود، به‌جای آن هر پایگاه داده را از کانتینر خودش بررسی می‌کند: اینکه PostgreSQL مقدار `DATABASE_PASSWORD` در `config.env` را می‌پذیرد یا نه، و اگر نه چرا، اینکه Valkey پاسخ می‌دهد یا نه و چقدر پر است، و اینکه ClickHouse پاسخ می‌دهد یا نه.

فضای آزاد دیسک جایی بررسی می‌شود که Docker ایمیج‌هایش را نگه می‌دارد، و از درون کانتینر هر پایگاه داده، روی دیسکی که ولوم آن رویش است، پس ولومی روی دیسکی دیگر و ماشین مجازی Docker Desktop هم بررسی می‌شوند. وقتی دیسکی تقریباً پر است، راه‌حل `npm run cleanup` است که ایمیج‌های نسخه‌های قبلی OneUptime را که هیچ کانتینری از آن‌ها استفاده نمی‌کند پاک می‌کند، و هرگز ولومی را پاک نمی‌کند.

سرویسی که اکنون اجرا می‌شود ممکن است در طول شب متوقف شده و دوباره اجرا شده باشد. وقتی کانتینری در ۲۴ ساعت گذشته دوباره راه‌اندازی شده باشد، doctor می‌گوید چند بار، آخرین بار کی اجرا شد و آخرین اجرایش چگونه تمام شد، همراه با خط‌هایی که در دقیقهٔ پیش از آن چاپ کرد. وقتی به دلیل کمبود حافظه کشته شده باشد، تنظیمی را در `config.env` نام می‌برد که حافظهٔ آن را تعیین می‌کند. سرویسی که بیش از ۹۰٪ محدودیت حافظهٔ کانتینرش را مصرف می‌کند هم ارزش نگاه کردن دارد، پیش از آنکه کشته شود.

سرویس‌های خود OneUptime، یعنی برنامه، پراب‌ها، Runner و ingress، همه باید یک نسخه را اجرا کنند. وقتی این‌طور نیست، مانند پرابی که روی ایمیج پیش از `npm run pull` مانده، یا `docker-compose.override.yml` که به یک سرویس ایمیجی از خودش می‌دهد، doctor ایمیج، نسخه و شناسهٔ ایمیجی را که هر کدام اجرا می‌کند فهرست می‌کند و می‌گوید آیا `npm start` آن‌ها را درست می‌کند یا نه. همچنین وقتی Docker Compose یکی از آن‌ها را روی ایمیجی جز آنچه اکنون اجرا می‌کند راه‌اندازی خواهد کرد، این را می‌گوید: ایمیجی که پس از اجرای آن دریافت شده، یا `APP_TAG` دیگری در `config.env`.

برای دیدن خطاهای اخیر هر سرویس هم، هر کدام با نام سرویس:

```bash
npm run doctor -- --logs
```

خطاهای یک ساعت گذشته را نشان می‌دهد، هر کدام با زمانش. برای خواندن دورتر، بگویید تا کجا، مانند `--since 6h` یا `--since 2d`، یا یک تاریخ، مانند `--since 2026-12-01`. پیام خطایی در OneUptime که شناسه‌ای می‌دهد، فرمانی را که آن را پیدا می‌کند با همان شناسه در آن نام می‌برد. این فرمان هر خطی را که شناسه را نام می‌برد چاپ می‌کند، همراه با خط‌هایی که سرویسش درست پیش و پس از آن در لاگ نوشته، از ۲۴ ساعت گذشته، مگر آنکه `--since` چیز دیگری بگوید:

```bash
npm run doctor -- --logs --reference 1a2b3c4d
```

برای اینکه doctor راه‌حل‌هایی را که بی‌خطر می‌تواند اعمال کند، آن را با `--fix` اجرا کنید:

```bash
npm run doctor -- --fix
```

نخست `config.env` را همان‌طور که `npm start` می‌کرد درست می‌کند: هر کلید یا گذرواژهٔ پایگاه داده‌ای که هنوز همان جای‌نگهدار `config.example.env` است، مقدار تصادفی مخصوص خودش را می‌گیرد. فایل قدیمی را با نام `config.env.bak-<date>-<time>` نگه می‌دارد و فایل تازه را یا کامل می‌نویسد یا اصلاً نمی‌نویسد، پس دیسک پر هرگز آن را نیمه‌نوشته رها نمی‌کند. پس از بررسی‌هایش، هر راه‌حل دیگری را که می‌تواند اعمال کند با فرمانش نام می‌برد و فقط وقتی پاسخ بله بدهید اعمالش می‌کند:

- اجرای سرویسی که متوقف شده یا کانتینری ندارد؛
- ساختن دوبارهٔ سرویس‌هایی که مقداری را به کار می‌برند که در `config.env` تغییر داده؛
- نشانه رفتن پراب‌های همراه به سوی ingress، وقتی پورتی را صدا می‌زنند که ingress روی آن منتشر نشده است؛
- وقتی دیسکی تقریباً پر است، پاک کردن ایمیج‌های نسخه‌های قبلی OneUptime که هیچ کانتینری از آن‌ها استفاده نمی‌کند.

در یک اسکریپت، `npm run doctor -- --fix --yes` همهٔ آن‌ها را بی‌پرسش انجام می‌دهد. `--fix` هرگز `DATABASE_PASSWORD`، `ENCRYPTION_SECRET`، `ONEUPTIME_SECRET`، `HOST`، `PROVISION_SSL` یا `SERVER_PRODUCTS` را تغییر نمی‌دهد، هرگز ولوم یا داده‌ای را حذف نمی‌کند، هرگز مهاجرتی را اجرا نمی‌کند، از آن نمی‌گذرد یا آن را برنمی‌گرداند، هرگز OneUptime را به نسخهٔ قدیمی‌تری نمی‌برد، و هرگز به پروفایل کم‌حافظه نمی‌رود یا از آن بیرون نمی‌آید. برای این‌ها می‌گوید چه باید کرد.

وقتی چیزی با علامت ✗ باید درست شود، با کد `1` تمام می‌شود تا یک اسکریپت بتواند اجرایش کند. داشبورد مدیریت آنچه را OneUptime دربارهٔ خودش می‌بیند بالای **سلامت OneUptime** نشان می‌دهد، و در Kubernetes آن را `HelmChart/Public/diagnose.sh` چاپ می‌کند و سپس نشانی‌ای را که کاربران باز می‌کنند و گواهی آن را بررسی می‌کند. هر خطی که OneUptime در لاگ‌هایش می‌نویسد با زمان نوشته شدنش، به وقت UTC، و سطح آن شروع می‌شود. خطی که هنگام پاسخ دادن به یک درخواست نوشته شود، شناسهٔ آن درخواست را هم دارد، همان شناسه‌ای که پیام خطا به کسی که درخواستش شکست خورده نشان می‌دهد: لاگ‌ها را برای آن جستجو کنید تا همهٔ خط‌های آن درخواست را پیدا کنید.

### آن را از یک اسکریپت بخوانید

برای یک اسکریپت، یک بررسی زمان‌بندی‌شده یا یک تیکت پشتیبانی، doctor اجرای خود را به‌صورت یک سند JSON چاپ می‌کند و با همان کدی تمام می‌شود که بدون آن تمام می‌شد:

```bash
npm run --silent doctor -- --json
```

`--silent` نخستین خط‌های خود npm را از خروجی بیرون نگه می‌دارد. سند از `Scripts/Install/DoctorReport.schema.json` در پوشهٔ `oneuptime` پیروی می‌کند:

| فیلد | چه چیزی در آن است |
| --- | --- |
| `schemaVersion` | `1`. |
| `tool` | `npm-run-doctor`، `diagnose-sh` برای `diagnose.sh` در Kubernetes، یا `quickstart-doctor` برای doctor شروع سریع مستقل. |
| `version` | نسخه‌ای که OneUptime گفت اجرا می‌کند، یا `null` وقتی پاسخ نداد. |
| `checkedAt` | زمان اجرای doctor، به وقت UTC. |
| `target` | آنچه بررسی کرد: `kind` (`docker-compose`، `docker-compose-quickstart` یا `kubernetes`)، همراه با پوشه و `HOST`، یا کانتکست، فضای نام، release و میزبان. |
| `findings` | هر یافته: `id` آن، `level` آن (`fix`، `warn`، `note` یا `ok`)، `source` آن (`server` برای آنچه OneUptime دربارهٔ خودش یافت، `host` برای بررسی‌های خود doctor)، `component` آن، `title` آن، `fix` آن (یا `null`) و `details` آن. |
| `skipped` | هر بررسی‌ای که نتوانست اجرا شود، همراه با دلیلش: `id`، `source`، `component`، `title` و `fix` آن. |
| `summary` | خطی که doctor با آن تمام می‌شود. |
| `exitCode` | `0`، `1` یا `2`: کدی که با آن تمام می‌شود. |

`id` هر یافته، مانند `disk-low` یا `setup-email`، از نسخه‌ای به نسخهٔ دیگر یکسان می‌ماند، متنش هر چه باشد، پس تطبیق را بر اساس آن انجام دهید، هرگز بر اساس `title`. یافته‌های خود OneUptime همان شناسه‌ای را نگه می‌دارند که OneUptime به آن‌ها می‌دهد. تا وقتی `schemaVersion` برابر `1` است، ممکن است فیلدها و شناسه‌هایی اضافه شوند، و هیچ‌کدام تغییر نام نمی‌دهد یا حذف نمی‌شود.

برای یک کار cron که فقط وقتی چیزی درست نیست باید ایمیل بفرستد:

```bash
npm run --silent doctor -- --quiet
```

وقتی همه چیز درست است چیزی چاپ نمی‌کند، و در غیر این صورت آنچه را نیاز به توجه دارد، از بدترین به بعد، هر کدام با راه‌حلش. `--fix` با `--json` یا `--quiet` اجرا نمی‌شود، چون پیش از هر راه‌حل می‌پرسد، و `--bundle` هم با آن‌ها اجرا نمی‌شود، چون بایگانی‌اش گزارشی را در خود دارد که آن‌ها چاپ نمی‌کنند. در Kubernetes، `diagnose.sh --json` و `diagnose.sh --quiet` همین کار را می‌کنند، و در شروع سریع مستقل doctor آن، با `-T` تا Docker Compose به آن ترمینالی ندهد: `docker compose -f compose.quickstart.yml run --rm -T doctor --json`.

## OneUptime را از بیرون پایش کنید

OneUptime وقتی ایمیل، پراب‌ها یا پایگاه‌های داده‌اش از کار بیفتند به مدیران ارشدش خبر می‌دهد، اما این خبر را از درون می‌دهد. وقتی سرور متوقف شود، یا PostgreSQL، Valkey یا کارگرهای پس‌زمینه متوقف شوند، هیچ چیزی درون آن نمی‌تواند به کسی خبر دهد. پس آن را از جای دیگری هم پایش کنید: از OneUptime Cloud، از یک OneUptime دوم، یا از هر سرویس پایش آپتایم.

### ضربان بفرستید

ضربان درخواستی است که OneUptime تا وقتی سالم است هر دقیقه می‌فرستد: یعنی PostgreSQL، ClickHouse و Valkey پاسخ می‌دهند، و سروری کارهای پس‌زمینهٔ آن را انجام می‌دهد. وقتی هر یک از این‌ها متوقف شود، درخواست‌ها هم متوقف می‌شوند و هر کس آن‌ها را پایش می‌کند باخبر می‌شود.

1. در OneUptime Cloud یا OneUptime دیگری، [یک مانیتور درخواست ورودی بسازید](/docs/monitor/incoming-request-monitor#ساخت-مانیتور-درخواست-ورودی) که وقتی درخواستی نمی‌رسد آفلاین شود، مانند [هشدار وقتی پینگ‌ها قطع می‌شوند](/docs/monitor/incoming-request-monitor#اگر-۱۰-دقیقه-ضربان-قلبی-نرسید-آفلاین-علامت-بزن-یک-کلید-مرد-مرده). نشانی ضربان آن را کپی کنید.
2. نشانی را در `config.env` بگذارید:

   ```bash title="config.env"
   SELF_HEARTBEAT_URL=https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
   ```

3. `npm start` را اجرا کنید.

در شروع سریع مستقل، همین خط را در فایل `.env` کنار `compose.quickstart.yml` بگذارید و `docker compose -f compose.quickstart.yml up -d` را دوباره اجرا کنید.

هر درخواست یک POST است که فقط نسخهٔ OneUptime را که سرور اجرا می‌کند در خود دارد، و نه چیز دیگری. بالای **سلامت OneUptime** در داشبورد مدیریت نشان می‌دهد آخرین درخواست کی فرستاده شد و نشانی چه پاسخی داد. اگر `SELF_HEARTBEAT_URL` خالی باشد، OneUptime هیچ درخواستی نمی‌فرستد.

اگر پروژهٔ مانیتور [در هر درخواست راز را الزامی کند](/docs/monitor/incoming-request-monitor#الزامی-کردن-راز-در-هر-درخواست)، یا سرویس دیگری توکن bearer بخواهد، آن راز را هم تنظیم کنید:

```bash title="config.env"
SELF_HEARTBEAT_SECRET=YOUR_SECRET
```

از آن پس هر درخواست آن را به شکل `Authorization: Bearer` همراه دارد، و به هیچ نشانی دیگری فرستاده نمی‌شود. بدون راز، یا با رازی نادرست، چنین پروژه‌ای پاسخ `401` می‌دهد، و **سلامت OneUptime** آن را نشان می‌دهد.

### نشانی آن را بررسی کنید

`https://<HOST>/status/health` تا وقتی چیزی در **سلامت OneUptime** نیاز به درست شدن ندارد `200` پاسخ می‌دهد، و `503` وقتی چیزی نیاز دارد، یا وقتی OneUptime نمی‌تواند تشخیص دهد. به ورود نیازی ندارد، پس چیزی بیش از `ok`، `degraded` یا `unknown` نمی‌گوید. یک مانیتور HTTP را به آن نشانه بروید. برای پایش هر بخش جداگانه:

| نشانی | پاسخ `200` تا وقتی که |
| --- | --- |
| `/status/health` | چیزی در **سلامت OneUptime** نیاز به درست شدن ندارد. |
| `/status/ready` | برنامه آماده است و به PostgreSQL دسترسی دارد. |
| `/status/database` | PostgreSQL پاسخ می‌دهد. |
| `/status/global-cache` | Valkey پاسخ می‌دهد، یا OneUptime بدون آن اجرا می‌شود. |
| `/status/analytics-database` | ClickHouse پاسخ می‌دهد. |

یک نشانی فقط تا وقتی پاسخ می‌دهد که سرور پاسخ دهد: وقتی کل سرور از کار افتاده باشد، فقط سکوت ضربان این را می‌گوید. از هر دو استفاده کنید.

کارهای پس‌زمینهٔ OneUptime هر ۵ دقیقه آنچه را از خودش می‌بیند بررسی می‌کنند، و یافته‌هایشان را ۹۰ روز نگه می‌دارند. **سلامت OneUptime** آخرین بررسی را نشان می‌دهد، همراه با اینکه هر مشکل از کی وجود داشته و چه چیزی در ۲۴ ساعت گذشته برطرف شده است، و صفحهٔ تاریخچهٔ آن ۳۰ روز گذشته را نشان می‌دهد: هر مشکل کی شروع شد، کی برطرف شد، و سهم بررسی‌های هر روز که چیزی برای درست کردن پیدا نکردند. تاریخچه همچنین نشان می‌دهد چه چیزی روی سرور تغییر کرد: هر فرایند `app` یا `worker` که اجرا شد، همراه با نسخه‌ای که اجرا می‌کند، هر تغییر نسخه، هر اجرای مهاجرت، و هر ذخیرهٔ تنظیمات سرور، با نام تنظیمات و کسی که آن‌ها را ذخیره کرد، و هرگز مقدارهایشان. مشکلی که تا ۲ ساعت پس از یک تغییر نسخه، یک تغییر تنظیمات یا یک اجرای مهاجرت شروع شده باشد، همراه با آن نشان داده می‌شود. اگر آخرین بررسی بیش از ۱۵ دقیقه پیش انجام شده باشد، هر دو صفحه این را می‌گویند: بررسی کنید که سرویس `app`، یا سرویس `worker` هم‌پوشان مقیاس، در حال اجرا باشد. بررسی دوباره در صفحه، `npm run doctor` و `diagnose.sh` همیشه بی‌درنگ بررسی می‌کنند.

برنامه هنگام شروع، به‌جای راه‌اندازی دوباره، منتظر PostgreSQL می‌ماند تا پاسخ دهد. ClickHouse و، اگر از آن استفاده کند، Valkey چند ثانیه برای پاسخ دادن وقت دارند. سپس برنامه بدون آن‌ها شروع می‌کند: مانیتورها، حوادث و فراخوانی آنکال ادامه می‌یابند، و `/status/ready` و **سلامت OneUptime** می‌گویند کدام در دسترس نیست. هر بار که دوباره تلاش می‌کند، در لاگ خود می‌نویسد منتظر کدام است، چرا، و چه چیزی را باید بررسی کنید. doctor همان علت را نشان می‌دهد:

```text
Waiting for Valkey at valkey:6379: authentication failed (WRONGPASS). Check VALKEY_PASSWORD in config.env (Helm: valkey.auth.password, or externalValkey.password or its existingSecret). Trying again in 20 s.
```

آنچه را این خط نام می‌برد درست کنید، سپس `npm start` را اجرا کنید. اگر می‌خواهید برنامه به‌جای آن پس از مدتی متوقف شود، `DATASTORE_BOOT_WAIT_TIMEOUT_MS` را در `config.env` برابر آن مدت به میلی‌ثانیه قرار دهید.

خطایی که کد برنامه به آن رسیدگی نمی‌کند (یک panic) به همان درخواست یا کاری که در آن رخ داده پایان می‌دهد و برنامه به کار خود ادامه می‌دهد: درخواست با خطا پاسخ داده می‌شود و کار مانند هر کار ناموفق دیگری دوباره امتحان می‌شود. فقط وقتی به بخشی پایان دهد که برنامه بدون آن نمی‌تواند کار کند، مانند بخشی که کارهای در صف را برمی‌دارد، برنامه تا ۱۰ ثانیه آنچه را می‌تواند تمام می‌کند و با کد ۱ خارج می‌شود، و Docker آن را دوباره راه می‌اندازد. لاگ آن خطی با `panicked at` دارد که می‌گوید خطا در کجای کد رخ داده است. دستور `npm run doctor -- --logs` آن را نشان می‌دهد.

## عیب‌یابی

با `npm run doctor` شروع کنید: بیشتر مشکلات زیر را همراه با راه‌حلشان نام می‌برد.

وقتی کمک می‌خواهید، در یک issue در GitHub یا در [oneuptime.com/support](https://oneuptime.com/support)، تنها بایگانی‌ای را که `npm run doctor -- --bundle` در پوشهٔ `oneuptime` می‌نویسد پیوست کنید: `oneuptime-support-<host>-<UTC time>.tar.gz`. این بایگانی آنچه doctor می‌گوید، `docker compose ps`، وضعیت هر کانتینر از `docker inspect`، ۱۰۰۰ خط آخر لاگ هر سرویس، `config.env` با مقدار هر راز که با `[redacted]` جایگزین شده، و نسخه‌های OneUptime، Docker و ایمیج‌ها را در خود دارد؛ و وقتی OneUptime پاسخ دهد، بستهٔ پشتیبانی و بررسی‌های خود آن را هم. این بایگانی وقتی OneUptime از کار افتاده هم نوشته می‌شود، فقط خودتان می‌توانید آن را بخوانید، و به هیچ‌جا فرستاده نمی‌شود: خودتان پیوستش می‌کنید. لاگ‌ها همچنان ممکن است کاربران شما و آنچه پایش می‌کنند را نام ببرند، پس پیش از هم‌رسانی، آن را بخوانید.

:::details npm start پیش از اجرای OneUptime متوقف می‌شود
`npm start` نخست سرور را بررسی می‌کند و در برابر هر چیزی که جلوی کار کردن OneUptime را بگیرد متوقف می‌شود: نبودن Docker یا افزونهٔ Compose آن، اجرا نشدن Docker یا دسترسی نداشتن کاربر شما به آن، پورتی که برنامهٔ دیگری در اختیار دارد، یا نشانی‌ای در `HOST` که هیچ مرورگری نمی‌تواند باز کند. هر خطی که با ✗ نشانه‌گذاری شده می‌گوید چه چیزی را باید تغییر دهید. آن را اصلاح کنید و سپس `npm start` را دوباره اجرا کنید. اگر یکی از بررسی‌ها دربارهٔ سرور شما اشتباه می‌کند، بدون بررسی‌ها اجرا کنید:

```bash
ONEUPTIME_SKIP_PREFLIGHT=true npm start
```
:::

:::details هنگام اجرای npm start، Docker پیام "permission denied" می‌دهد
کاربر شما به سرویس Docker دسترسی ندارد. آن را به گروه `docker` بیفزایید، سپس خارج شوید و دوباره وارد شوید:

```bash
sudo usermod -aG docker $USER
```
:::

:::details ingress راه‌اندازی نمی‌شود چون پورت ۸۰ یا ۴۴۳ در حال استفاده است
برنامهٔ دیگری روی سرور، اغلب یک وب‌سرور، پورت را در اختیار دارد. `npm start` پیش از اجرای هر چیزی پورت‌ها را بررسی می‌کند و اگر پورت در اختیار کانتینری باشد که Docker اجرا می‌کند، نام آن را می‌گوید. آن برنامه را متوقف کنید، یا ingress را به پورت‌های دیگری ببرید و برنامه را مطابق [استفاده از پراکسی معکوس خودتان](#استفاده-از-پراکسی-معکوس-خودتان) جلوی OneUptime بگذارید.
:::

:::details npm start با "Maximum retries reached" تمام می‌شود
`npm start` وقتی این‌گونه تمام شود doctor را اجرا می‌کند و آنچه را پیدا می‌کند زیر پیام چاپ می‌کند: سرویسی که آماده نیست، آخرین خط‌های لاگ آن و راه‌حل. برای اجرای دوبارهٔ آن، در پوشهٔ `oneuptime`:

```bash
npm run doctor
```

بررسی پایانی `npm start` پیش از پاسخ دادن OneUptime دست کشید. نخستین اجرا، در حالی که ایمیج‌ها دانلود و پایگاه‌های داده ساخته می‌شوند، ممکن است بیشتر از زمان انتظار بررسی طول بکشد. یک ارتقا هم، وقتی مهاجرت‌های پایگاه داده اجرا می‌شوند، ممکن است بیشتر طول بکشد: لاگ برنامه می‌گوید کدام مهاجرت اجرا می‌شود، و وقتی یکی طولانی شود هر ۳۰ ثانیه دوباره می‌گوید، و اینکه آیا منتظر یک قفل است. بگذارید تمام شود، چون راه‌اندازی دوبارهٔ OneUptime مهاجرت در حال اجرا را برمی‌گرداند و اجرای بعدی آن را دوباره اجرا می‌کند. ببینید چه چیزهایی در حال اجرا هستند و لاگ‌ها را بخوانید:

```bash
npm run ps
npm run logs
```

وقتی همهٔ کانتینرها اجرا شدند، بررسی را با `npm run status-check` دوباره اجرا کنید. این بررسی ingress را همان‌جایی می‌سنجد که `ONEUPTIME_HTTP_PORT` آن را منتشر می‌کند، با نشانی و پورت، مانند `127.0.0.1:8080`، و با نام میزبان `localhost`، همان‌طور که مرورگری روی سرور می‌کرد. با `PROVISION_SSL=true` این بررسی `HOST` را روی HTTPS هم می‌سنجد، همان‌جایی که `STATUS_PAGE_HTTPS_PORT` ingress را منتشر می‌کند.
:::

:::details مرورگر پیام "OneUptime برای این نشانی راه‌اندازی نشده است" را نشان می‌دهد
OneUptime را با نشانی‌ای جز `HOST` آن باز کرده‌اید، مثلاً نشانی IP سرور در حالی که `HOST` هنوز `localhost` است. صفحه خط `HOST` را برای نشانی‌ای که باز کرده‌اید نشان می‌دهد، همراه با دکمه‌ای که آن را کپی می‌کند: این خط را در `config.env` بگذارید و سپس `npm start` را اجرا کنید. اگر نشانی موجود در `HOST` را باز کرده‌اید و صفحه می‌گوید پراکسی شما آن را منتقل نکرده است، پراکسی را طوری تنظیم کنید که همان نام میزبانی را که مرورگر درخواست کرده است منتقل کند: Caddy به‌طور پیش‌فرض این کار را می‌کند، Nginx با `proxy_set_header Host $host;` و Apache با `ProxyPreserveHost On`.
:::

:::details برخی صفحه‌ها بارگذاری می‌شوند، اما به‌روزرسانی‌های زنده یا بارگذاری فایل‌ها شکست می‌خورند
OneUptime را با نشانی موجود در `HOST` باز کنید. ingress درخواست‌ها را بر اساس نام میزبان هدایت می‌کند: فقط `HOST` و `localhost` به کل برنامه می‌رسند، و هر نام دیگری، مانند نشانی IP سرور، به‌عنوان دامنهٔ یک صفحهٔ وضعیت در نظر گرفته می‌شود. `HOST` را روی نامی بگذارید که دیگران به کار می‌برند، سپس `npm start` را اجرا کنید.
:::

:::details ثبت‌نام یا ورود با "Page not found" شکست می‌خورد
صفحهٔ ثبت‌نام بارگذاری می‌شود، اما ثبت‌نام با `Page not found - /identity/signup` و ورود با `Page not found - /identity/login` شکست می‌خورد. درخواست با نام میزبانی غیر از `HOST` به OneUptime رسیده است، پس ingress آن را مانند دامنهٔ اختصاصی یک صفحهٔ وضعیت هدایت کرده است، جایی که ثبت‌نام و ورود خود OneUptime ارائه نمی‌شوند. هر دو مورد را بررسی کنید:

- `HOST` همان نشانی‌ای است که دیگران باز می‌کنند، همراه با پورت آن اگر از پورتی استفاده می‌کنند، مانند `oneuptime.example.com:8080`. پس از تغییر آن `npm start` را اجرا کنید.
- پراکسی جلوی OneUptime همان نام میزبانی را که مرورگر درخواست کرده است منتقل می‌کند. Caddy به‌طور پیش‌فرض این کار را می‌کند، Nginx با `proxy_set_header Host $host;` مانند [استفاده از پراکسی معکوس خودتان](#استفاده-از-پراکسی-معکوس-خودتان)، و Apache با `ProxyPreserveHost On`.
:::

:::details پس از تنظیم PROVISION_SSL، مرورگر دربارهٔ گواهی هشدار می‌دهد
تا وقتی Let's Encrypt گواهی را صادر کند، ingress یک گواهی موقت خودامضا ارائه می‌دهد. اگر هشدار بیش از چند دقیقه ماند، بررسی کنید که:

- `HOST` یک نام دامنه باشد، نه یک نشانی IP یا `localhost`.
- رکورد DNS دامنه به این سرور اشاره کند.
- پورت ۸۰ از اینترنت در دسترس باشد تا Let's Encrypt بتواند دامنه را اعتبارسنجی کند.

وقتی سفارشی شکست بخورد، برنامه خطایی در لاگ می‌نویسد که با `CoreSSL:EnsurePrimaryHostCertificate` شروع می‌شود و در همان خط، دلیل خود Let's Encrypt و کاری که باید کرد پس از آن می‌آید:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep -A 5 CoreSSL
```
:::

:::details پس از جابه‌جایی پورت ingress، پراب همراه وضعیت قطع‌شده را نشان می‌دهد
Admin Dashboard پراب را زیر **تنظیمات** > **مشترک با همه پروژه‌ها** > **پراب‌های سراسری** فهرست می‌کند. پراب از راه `GLOBAL_PROBE_1_ONEUPTIME_URL` به OneUptime می‌رسد که به‌طور پیش‌فرض `http://localhost` (پورت ۸۰) است. تا وقتی این نشانی به `localhost` اشاره کند، `npm start` آن را به پورت ingress می‌برد. اگر آن را روی نشانی دیگری گذاشته‌اید، یا OneUptime را با Docker CLI اجرا کرده‌اید، آن را روی پورت تازهٔ ingress بگذارید، برای نمونه `http://localhost:8080`، و OneUptime را دوباره راه‌اندازی کنید.
:::

:::details سلامت OneUptime می‌گوید پرس‌وجوهای PostgreSQL منتظر یک قفل می‌مانند
**سلامت OneUptime** پرس‌وجوهایی را که بیش از ۳۰ ثانیه منتظر یک قفل مانده‌اند می‌شمارد، و نشستی را که آن قفل را نگه داشته نام می‌برد: شناسهٔ فرایند، برنامه، کاربر، نشانی و وضعیت آن، مانند `pid 4123 (psql, postgres@10.0.0.5, idle in transaction)`. پنج انتظار از این دست مشکلی است که باید درست شود، و انتظاری که بیش از ۵ دقیقه طول کشیده ارزش نگاه کردن دارد. انتظار برای یکی از قفل‌های مشورتی خود OneUptime هرگز شمرده نمی‌شود: یک رپلیکا تا وقتی رپلیکای دیگری مهاجرت‌ها را اجرا می‌کند منتظر یکی از آن‌ها می‌ماند، و نوشتن‌هایی که به محدودیت‌های یک پروژه پایبندند عمداً به نوبت انجام می‌شوند.

علت معمول، نشستی است که درون یک تراکنش رها شده، مانند یک `psql` که پس از `BEGIN` باز مانده است. آن را با شناسهٔ فرایندی که یافته نام می‌برد پایان دهید. تراکنش باز آن برگردانده می‌شود:

```bash
echo "SELECT pg_terminate_backend(4123);" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

هرگز نشستی را که مهاجرتی اجرا می‌کند پایان ندهید: یافته می‌گوید کی نشستی که قفل را نگه داشته یکی از مهاجرت‌های OneUptime را اجرا می‌کند، و پرس‌وجوها پس از تمام شدن آن ادامه می‌یابند.
:::

:::details سلامت OneUptime می‌گوید یک تراکنش PostgreSQL ساعت‌ها باز مانده است
نشست‌های خود OneUptime نمی‌توانند تراکنشی را مدت زیادی باز نگه دارند. کلاینت دیگری از پایگاه داده‌اش می‌تواند: یک `psql` که پس از `BEGIN` باز مانده، یک `pg_dump` طولانی، یک ابزار گزارش‌گیری، یک تراکنش آماده‌شده که کسی آن را commit نکرده، یا یک اسلات تکثیر که گره آماده‌به‌کار یا مصرف‌کننده‌اش عقب مانده است. vacuum نمی‌تواند ردیفی را که چنین تراکنشی ممکن است هنوز ببیند حذف کند، پس جدول‌ها و ایندکس‌هایشان بزرگ می‌شوند و پرس‌وجوها کند می‌شوند.

**سلامت OneUptime** آنچه را بیش از یک ساعت تراکنشی را باز نگه داشته نام می‌برد: نشست، با شناسهٔ فرایند، برنامه، کاربر، نشانی و وضعیتش؛ تراکنش آماده‌شده، با gid آن؛ یا اسلات تکثیر. پس از ۶ ساعت، یا وقتی vacuum را بیش از ۱۰۰ میلیون شناسهٔ تراکنش عقب نگه دارد، مشکلی است که باید درست شود. اگر یک پشتیبان‌گیری یا بازیابی باشد، مانند `pg_dump` در `npm run backup`، یافته همین را می‌گوید: بگذارید تمام شود مگر آنکه گیر کرده باشد. هرگز نشستی را که یک مهاجرت OneUptime را اجرا می‌کند پایان ندهید.

نشست را با شناسهٔ فرایندی که یافته نام می‌برد پایان دهید. تراکنش باز آن برگردانده می‌شود:

```bash
echo "SELECT pg_terminate_backend(4123);" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

سلامت OneUptime همچنین جدولی را نام می‌برد که بیش از یک میلیون ردیف مرده دارد، بیش از یک‌پنجم ردیف‌های زنده‌اش، و vacuum یک روز است آن را پاک نکرده. وقتی دیگر چیزی vacuum را عقب نگه نمی‌دارد، جدولی را که یافته نام می‌برد vacuum کنید:

```bash
echo 'VACUUM (VERBOSE, ANALYZE) public."MonitorProbe";' | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

اگر دوباره رخ داد، بررسی کنید که autovacuum روشن باشد، هم برای PostgreSQL و هم برای آن جدول.
:::

:::details سلامت OneUptime می‌گوید PostgreSQL، ClickHouse یا Valkey پاسخ نمی‌دهد
**سلامت OneUptime** دلیلش را با خط نخست خطا می‌گوید: اتصال رد شد، نام میزبان به نشانی‌ای ترجمه نمی‌شود، TLS شکست خورد، احراز هویت شکست خورد، پایگاه داده وجود ندارد، مخزن داده همهٔ کلاینت‌هایی را که اجازه می‌دهد دارد، هنوز در حال راه‌اندازی است، یا نمی‌تواند روی دیسکش بنویسد. راه‌حل، تنظیماتی را در `config.env` نام می‌برد که باید تغییر کنند، مانند `DATABASE_PASSWORD` برای گذرواژهٔ نادرست PostgreSQL، و سپس `npm start`. گذرواژه یا رشتهٔ اتصالی که در خطا باشد هرگز نشان داده نمی‌شود.

PostgreSQL ممکن است پاسخ دهد در حالی که پرس‌وجوهای OneUptime شکست می‌خورند: همهٔ اتصال‌های استخر خود OneUptime را پرس‌وجوهای کند یا مسدودشده گرفته‌اند، پس هر پرس‌وجو منتظر یک اتصال می‌ماند و شکست می‌خورد. آن‌گاه سلامت OneUptime یک اتصال مخصوص خودش، بیرون از استخر، باز می‌کند و می‌گوید استخر پر است در حالی که PostgreSQL پاسخ می‌دهد. یافته‌های انتظار قفل و تراکنش طولانی PostgreSQL در آن، نشست‌هایی را که سد راه‌اند نام می‌برند: نخست آن‌ها را پایان دهید. استخری که هنگام آغاز بررسی و هنگام پایان آن پر بوده، با پرس‌وجوهایی در انتظار، ارزش نگاه کردن دارد، حتی وقتی پرس‌وجوهایش هنوز انجام می‌شوند.

استخر هر کانتینر `DATABASE_MAX_OPEN_CONNECTIONS` اتصال نگه می‌دارد، به‌طور پیش‌فرض ۵۰. اگر OneUptime بیشتر لازم دارد، آن را در `config.env` در محدودهٔ `max_connections` مربوط به PostgreSQL (`POSTGRES_MAX_CONNECTIONS`، به‌طور پیش‌فرض ۵۰۰) بالا ببرید، با جا برای استخر همهٔ کانتینرها، سپس `npm start` را اجرا کنید.
:::

:::details دیسک PostgreSQL در حال پر شدن است
PostgreSQL همراه داده‌هایش را در ولوم `postgres` نگه می‌دارد، روی دیسک خود سرور، که بررسی دیسک ClickHouse از پیش آن را زیر نظر دارد. وقتی PostgreSQL دیسک مخصوص خودش را دارد، `POSTGRES_VOLUME_SIZE_BYTES` را در `config.env` برابر اندازهٔ آن بگذارید (`500G`، `500Gi` یا بر حسب بایت) و `npm start` را اجرا کنید: آن‌گاه **سلامت OneUptime** می‌گوید چقدر پر است، با شمردن همهٔ پایگاه‌های داده و WAL، از ۸۰٪ استفاده ارزش نگاه کردن دارد و از ۹۰٪ مشکلی است که باید درست شود، و **سلامت > ظرفیت** هم به مدیران ارشد ایمیل می‌زند. وقتی دیسک را بزرگ کردید، آن را دوباره تنظیم کنید.

اسلات تکثیری که چیزی از آن استفاده نمی‌کند - گره آماده‌به‌کاری که حذف شده، یا ابزار پشتیبان‌گیری یا ثبت تغییرات داده‌ای که متوقف شده - هر قطعهٔ WAL را از آخرین باری که استفاده شده نگه می‌دارد. سلامت OneUptime اسلاتی را که بیش از ۱ GB نگه می‌دارد، همراه با فرمانی که آن را حذف می‌کند، نام می‌برد. فقط وقتی دیگر چیزی به آن نیاز ندارد حذفش کنید:

```bash
echo "SELECT pg_drop_replication_slot('old_standby');" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

وقتی PostgreSQL نوشتنی را به این دلیل که دیسکش پر است رد کند، سلامت OneUptime تا ۱۰ دقیقه پس از آخرین مورد همین را می‌گوید، چه اندازه تنظیم شده باشد چه نه، و وقتی PostgreSQL دیگر پاسخ ندهد، می‌گوید دیسکش آن را متوقف کرده است.
:::

:::details خط‌های DEBUG یک سرویس را لازم دارید
در داشبورد مدیریت، **سلامت OneUptime ← لاگ‌های عیب‌یابی** را باز کنید و سطح لاگ یک سرویس را بالا ببرید: برنامه، کارگر (و کارگرهای بحرانی همراه آن)، نویسندهٔ تله‌متری، پراب‌های سراسری یا Runner سراسری. یک سطح و مدت آن را انتخاب کنید: ۱۵ دقیقه، ۱ ساعت یا ۴ ساعت. چیزی دوباره راه‌اندازی نمی‌شود، پس آنچه اشکال‌زدایی می‌کنید همان‌طور که هست می‌ماند. برنامه، کارگر و نویسندهٔ تله‌متری ظرف ۱۰ ثانیه در آن سطح لاگ می‌نویسند؛ پراب‌های همراه و Runner سراسری از اعلام حضور بعدی‌شان، ظرف یک دقیقه. هر کدام وقتی زمانش تمام شود، یا وقتی **بازگشت به LOG_LEVEL همین حالا** را انتخاب کنید، خودبه‌خود به `LOG_LEVEL` برمی‌گردد. **لاگ سلامت** ثبت می‌کند چه کسی کدام سطح را بالا برد، و کی برگشت. خط‌های DEBUG ممکن است دادهٔ حساس داشته باشند، پس سطح را فقط تا وقتی لازم دارید بالا نگه دارید.

برای نگه داشتن یک سرویس در سطحی مخصوص خودش، متغیر آن را در `config.env` تنظیم کنید و `npm start` را اجرا کنید: `APP_LOG_LEVEL`، `GLOBAL_PROBE_1_LOG_LEVEL`، `GLOBAL_PROBE_2_LOG_LEVEL` یا `GLOBAL_RUNNER_LOG_LEVEL`، و با `docker-compose.scale.yml`، `WORKER_LOG_LEVEL`، `CRITICAL_WORKER_LOG_LEVEL` و `TELEMETRY_WRITER_LOG_LEVEL`. اگر خالی باشد، هر کدام از `LOG_LEVEL` پیروی می‌کند.
:::

:::details پیام خطا یک شناسه می‌دهد
شناسه، مانند `1a2b3c4d`، آغاز شناسهٔ درخواستی است که شکست خورد، و پاسخ OneUptime به آن درخواست، شناسهٔ کامل درخواست را در سرآیند `X-Request-Id` خود می‌آورد. ingress و برنامه هر دو شناسهٔ درخواست را روی خط‌های خود از آن درخواست می‌نویسند: ingress در پایان خط دسترسی‌اش، به‌صورت `req=` و سپس شناسهٔ درخواست، و برنامه پس از زمان و سطح هر خطی که هنگام پاسخ دادن می‌نویسد، به‌صورت `[ref 1a2b3c4d]`. برنامه برای درخواستی که شکست خورده است، خطی هم می‌نویسد که می‌گوید کدام درخواست بود و چه چیزی اشتباه پیش رفت، پس جستجوی شناسه در هر دو لاگ نشان می‌دهد چه چیزی و چرا شکست خورد:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app ingress | grep -i 1a2b3c4d
```

با `LOG_FORMAT=json`، هر خط برنامه شناسه را در فیلد `reference` خود دارد، و شناسهٔ کامل درخواست را در `requestId`.

پراکسی جلوی OneUptime می‌تواند شناسهٔ درخواستی از خودش را در `X-Request-Id` بفرستد، تا لاگ‌هایش همان درخواست را نام ببرند. OneUptime شناسه‌ای را نگه می‌دارد که با هشت رقم هگزادسیمال شروع شود و با حداکثر ۱۲۰ حرف، رقم، نقطه، خط تیره، زیرخط یا دونقطه ادامه یابد، مانند یک UUID، و هر شناسهٔ دیگری را با شناسه‌ای از خودش جایگزین می‌کند.
:::

## گام‌های بعدی

:::cards
- [راه‌اندازی سرور را تمام کنید](/docs/installation/self-hosting-guide#راهاندازی-سرور-را-تمام-کنید): ایمیل، سپس پیامک و تماس، هر کدام با یک آزمایش.
- [شروع سریع](/docs/introduction/quickstart): نخستین مانیتور، نخستین سیاست آماده‌به‌کار و نخستین صفحهٔ وضعیت شما.
- [ارتقای OneUptime](/docs/installation/upgrading): آنچه هر نسخهٔ اصلی از شما می‌خواهد.
- [معماری خودمیزبان](/docs/self-hosted/architecture): اجزا چگونه کنار هم قرار می‌گیرند.
:::
