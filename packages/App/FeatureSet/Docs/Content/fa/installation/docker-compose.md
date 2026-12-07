# Docker Compose

با Docker Compose یک نمونهٔ کامل و رایگان OneUptime را روی یک سرور Linux اجرا کنید. این صفحه شما را از یک سرور تازه به یک نمونهٔ در حال اجرا می‌رساند و سپس HTTPS، مقاوم‌سازی برای محیط عملیاتی، پشتیبان‌گیری، به‌روزرسانی و حذف را پوشش می‌دهد. برای کار روی کد خود OneUptime، [توسعه محلی](/docs/installation/local-development) را ببینید.

:::cards
- [نصب OneUptime](#نصب-oneuptime): از یک سرور تازه تا نخستین حساب شما، در پنج گام.
- [راه‌اندازی HTTPS](#راهاندازی-https): بگذارید OneUptime گواهی بگیرد، یا پراکسی خودتان را جلوی آن بگذارید.
- [چک‌لیست محیط عملیاتی](#چکلیست-محیط-عملیاتی): آنچه پیش از رسیدن ترافیک واقعی باید روشن شود.
- [به‌روزرسانی OneUptime](#بهروزرسانی-oneuptime): رفتن به تازه‌ترین نسخه.
:::

## چگونه کار می‌کند

Docker Compose هر بخش از OneUptime را به‌صورت یک کانتینر روی سرور شما اجرا می‌کند. همهٔ ترافیک از کانتینر `ingress` وارد می‌شود و این کانتینر آن را به `app` می‌فرستد. برنامه داده‌هایش را در PostgreSQL، ClickHouse و Valkey نگه می‌دارد. یک پراب همراه، بررسی‌های مانیتورهای شما را اجرا می‌کند و نتیجه را از راه ingress گزارش می‌دهد.

```mermaid title="استقرار با Docker Compose"
flowchart TB
    Users["کاربران و عامل‌ها"]
    Proxy["پراکسی معکوس<br/>شما، اختیاری"]
    Targets["سایت‌هایی که<br/>پایش می‌کنید"]
    subgraph Server["سرور شما"]
        Ingress["ingress"]
        App["app"]
        Probe["probe-1"]
        Runner["global-runner"]
        subgraph Data["مخازن داده"]
            direction LR
            PG[("postgres")]
            CH[("clickhouse")]
            VK[("valkey")]
        end
    end
    Users -->|HTTPS| Proxy
    Proxy -->|HTTP| Ingress
    Users -.->|"بدون پراکسی"| Ingress
    Ingress --> App
    App --> PG
    App --> CH
    App --> VK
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
| `global-runner` | `oneuptime/runner` | Runner سراسری همراه، که گام‌های JavaScript رانبوک‌ها و اصلاح‌های کد OneUptime AI را برای همه پروژه‌ها اجرا می‌کند. |
| `postgres` | `postgres:17` | پیکربندی و وضعیت: مانیتورها، رخدادها، کاربران. در ولوم `postgres` ذخیره می‌شود. |
| `clickhouse` | `clickhouse/clickhouse-server:26.7.38.18` | تله‌متری: لاگ‌ها، متریک‌ها، تریس‌ها و استثناها. در ولوم `clickhouse` ذخیره می‌شود. |
| `valkey` | `valkey/valkey:9.1-alpine` | حافظهٔ نهان و صف‌ها. چیزی روی دیسک نگه نمی‌دارد، مگر اینکه `VALKEY_APPEND_ONLY=yes` را تنظیم کنید؛ آن‌گاه کارهای در صف و تله‌متری پذیرفته‌شده را در ولوم `valkey` پس از راه‌اندازی دوباره نگه می‌دارد. |

A new install runs `postgres:17`: `npm start` sets `POSTGRES_VERSION=17` in `config.env` before PostgreSQL first starts. An install whose `config.env` has no `POSTGRES_VERSION` runs `postgres:15` until `npm run upgrade-postgres` moves it to PostgreSQL 17 and the `postgres-17` volume, as [Move PostgreSQL to a newer major version](#move-postgresql-to-a-newer-major-version) describes. The standalone quickstart runs `postgres:15`.

> [!NOTE]
> سرویس `valkey` برنامهٔ [Valkey](https://valkey.io) را اجرا می‌کند که انشعابی با پروانهٔ BSD از Redis 7.2 است و با تنظیمات `VALKEY_*` در `config.env` پیکربندی می‌شود. هر سروری که پروتکل Redis را پشتیبانی کند کار می‌کند — اگر ترجیح می‌دهید، `VALKEY_HOST` را به یک Redis مدیریت‌شده نشانه بروید. نام این تنظیمات تا نسخهٔ 13.0.0 `REDIS_*` بود؛ نام‌های قدیمی هنوز خوانده می‌شوند، کانتینر هنوز به نام میزبان `redis` پاسخ می‌دهد و `npm run update` آن‌ها را بازنویسی نمی‌کند، پس یک `config.env` قدیمی‌تر به هیچ ویرایشی نیاز ندارد.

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
- **Ports 80, 443 and 4317** free on the server. The table below lists every port OneUptime uses on the host.

| پورت میزبان | استفاده‌کننده | تنظیم | کاربرد |
| --- | --- | --- | --- |
| ۸۰ | `ingress` | `ONEUPTIME_HTTP_PORT` | داشبورد، API، دریافت تله‌متری و اعتبارسنجی Let's Encrypt. |
| ۴۴۳ | `ingress` | `STATUS_PAGE_HTTPS_PORT` | HTTPS برای نمونهٔ شما وقتی OneUptime گواهی را مدیریت می‌کند، و برای صفحه‌های وضعیت و داشبوردهای روی دامنه‌های سفارشی. |
| 4317 | `ingress` | `ONEUPTIME_OTLP_GRPC_PORT` | OTLP over gRPC without TLS, from OpenTelemetry exporters and from your own proxy. Leave the setting empty to close it. See [Send OTLP over gRPC](#send-otlp-over-grpc). |
| ۵۴۰۰ | `postgres` | `DATABASE_PUBLISHED_PORT` | به `npm run backup` و `restore.sh` اجازه می‌دهد از خود سرور به PostgreSQL برسند. این پورت فقط روی `127.0.0.1` منتشر شده است. |
| ۳۸۷۴ | `probe-1` | `GLOBAL_PROBE_1_PORT` | سرور خود پراب. هیچ چیز بیرون از سرور به آن نیاز ندارد. |
| 5140, UDP and TCP | `probe-1` | `GLOBAL_PROBE_1_SYSLOG_RECEIVER_PORT` | Syslog from your network devices. See [Network Events](/docs/monitor/network-events). |
| 2055, 4739 and 6343, UDP | `probe-1` | `GLOBAL_PROBE_1_NETFLOW_RECEIVER_PORT`, `GLOBAL_PROBE_1_IPFIX_RECEIVER_PORT`, `GLOBAL_PROBE_1_SFLOW_RECEIVER_PORT` | NetFlow, IPFIX and sFlow from your network devices. See [Network Traffic](/docs/monitor/network-traffic). |
| 162, UDP | `probe-1` | `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_PORT` | SNMP traps. The probe has no privilege for a port below 1024, so on most servers it cannot open this one: set a port above 1024, such as `1162`, and send your devices' traps there. See [Network Device Monitor](/docs/monitor/network-device-monitor). |

`probe-1` uses the host's network, so it listens for syslog, flow records and SNMP traps on every address of the server. Let only your network devices reach those ports through your firewall. To close a receiver, set its setting to `false` in `config.env` and run `npm start`: `GLOBAL_PROBE_1_SYSLOG_RECEIVER_ENABLED`, `GLOBAL_PROBE_1_NETFLOW_RECEIVER_ENABLED` (all three flow ports) or `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_ENABLED`. A flow port set to `0` closes that port alone. The low-RAM overlay, `docker-compose.low-ram.yml`, keeps the syslog receiver and the flow collector off.

These ports do not have to be free. When another program holds one, that receiver stays off and the rest of OneUptime runs. The probe's log says which port it could not open, and `npm run doctor` names the setting that moves it.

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
- هم‌پوشان‌های کم‌حافظه و مقیاس، ClamAV همراه، و فایل append-only مربوط به Valkey (`VALKEY_APPEND_ONLY`).
- OTLP over gRPC on port 4317, which the full install opens: the quickstart opens it only while `.env` sets `ONEUPTIME_OTLP_GRPC_PORT`, as the file's header shows.
- A certificate authority of your own (`TRUSTED_CA_CERTIFICATES_FILE`): the quickstart mounts no such file.

اگر از قبل Docker را با افزونهٔ Compose v2 دارید و می‌خواهید OneUptime را بدون کلون کردن مخزن یا نصب Node.js روی میزبان اجرا کنید، فایل مستقل `compose.quickstart.yml` را همراه با پروفایل seccomp پراب در کنارش دریافت کنید و در همان پوشه اجرا کنید:

```bash
curl -fsSLO https://oneuptime.com/compose.quickstart.yml -O https://oneuptime.com/compose.quickstart.seccomp.json
docker compose -f compose.quickstart.yml up -d
```

در نخستین اجرا، `init-secrets` رازهای تصادفی ۲۵۶ بیتی را در ولوم‌های ماندگار Docker می‌سازد تا در راه‌اندازی‌های بعدی خودکار دوباره به کار بروند و پیکربندی ClickHouse مستقیماً در فایل Compose تعبیه شده است. پراب مرورگرهای مانیتورهای مصنوعی شما را مانند نصب کامل، محدودشده اجرا می‌کند و پروفایل seccomp آن در `compose.quickstart.seccomp.json` است: آن را در همان پوشه نگه دارید، وگرنه اجرا پیش از آنکه چیزی را تغییر دهد متوقف می‌شود.

برای تنظیم `HOST` دلخواه، HTTPS، پورت‌ها، ایمیل یا رازهای خودتان، یک فایل استاندارد `.env` کنار `compose.quickstart.yml` بگذارید و دوباره `docker compose -f compose.quickstart.yml up -d` را اجرا کنید. هر تنظیمی که [`config.example.env`](https://github.com/OneUptime/oneuptime/blob/release/config.example.env) برای برنامه، ingress، پراب و Runner دارد آنجا کار می‌کند، با همان پیش‌فرضی که در نصب کامل دارد. مقداری را که `$` یا `#` دارد در علامت نقل‌قول تکی بگذارید، مانند `GLOBAL_EMAIL_SMTP_PASSWORD='p@ss$word #1'`: بدون آن‌ها، Compose علامت `$` را آغاز یک متغیر و `#` را آغاز یک توضیح می‌خواند.

سپس حساب مدیر را با لینک ثبت‌نامی بسازید که برنامه پس از بالا آمدن در لاگ خود می‌نویسد: فقط همین لینک، که توکن راه‌اندازی سرور را در خود دارد، می‌تواند نخستین حساب را بسازد. این فرمان آن را پیدا می‌کند:

```bash
docker compose -f compose.quickstart.yml logs app | grep "Create the admin account at"
```

وقتی چیزی کار نمی‌کند، doctor شروع سریع را کنار `compose.quickstart.yml` اجرا کنید. روی ایمیج خود OneUptime و در شبکهٔ شروع سریع اجرا می‌شود، پس نه به مخزن نیاز دارد و نه به Node.js:

```bash
docker compose -f compose.quickstart.yml run --rm doctor
```

It checks that PostgreSQL, Valkey and ClickHouse answer and that the app is ready, asks OneUptime what it sees of itself, as `npm run doctor` does, and lists what is wrong, worst first, each with its fix, then what is worth knowing but no fault, marked •, such as which products are switched off. It exits with `1` when something marked ✗ needs fixing, and takes `--json` and `--quiet` as `npm run doctor` does. It does not see the containers themselves, and says to run `docker compose -f compose.quickstart.yml ps` for them, unless you hand it the Docker socket, read-only, for that run:

```bash
docker compose -f compose.quickstart.yml run --rm -u root -v /var/run/docker.sock:/var/run/docker.sock:ro doctor
```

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

`config.env` همهٔ گذرواژه‌ها و کلیدهای نصب شما را نگه خواهد داشت. `npm start` پیش از نوشتن آن‌ها، این فایل را فقط برای شما خواندنی و نوشتنی می‌کند (حالت دسترسی `600`)، و وقتی کاربران دیگر سرور بتوانند `config.env` را بخوانند هشدار می‌دهد. [رازها را در انبار رازهای خود نگه دارید](/docs/self-hosted/hardening#keep-secrets-in-your-secret-store) را ببینید.

`config.example.env` تنظیماتی را فهرست می‌کند که بیشتر نصب‌ها تغییر می‌دهند. هر تنظیم دیگری که سرور OneUptime می‌خواند هم در `config.env` کار می‌کند، مانند `IDENTITY_LOGIN_RATE_LIMIT_PER_IP_PER_WINDOW=50` برای محدودیت نرخ ورود: `npm start` آن را به OneUptime می‌دهد، و تنظیمی که مقداری برایش نگذارید پیش‌فرض خودش را نگه می‌دارد.

The [Settings Reference](/docs/self-hosted/settings-reference) lists every setting, with its default and the Helm chart's value that sets it.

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

OneUptime serves plain HTTP until you choose one of three ways to add HTTPS:

| | Let OneUptime get a certificate | Use your own certificate | Use your own reverse proxy |
| --- | --- | --- | --- |
| **TLS ends at** | OneUptime's `ingress`, with a free Let's Encrypt certificate it renews itself | OneUptime's `ingress`, with a certificate you give it: from your own certificate authority, a wildcard, or one you bought | Your proxy: Caddy, Nginx or a load balancer |
| **You need** | A public domain name pointing at the server, and ports 80 and 443 reachable from the internet | A certificate for your domain and its private key | A proxy, and a certificate for your domain |
| **Settings** | `PROVISION_SSL=true`, `HTTP_PROTOCOL=https` | `SSL_CERTIFICATE_FILE`, `SSL_CERTIFICATE_KEY_FILE`, `HTTP_PROTOCOL=https` | `PROVISION_SSL=false`, `HTTP_PROTOCOL=https`, `TRUSTED_PROXY_HOPS=2` |
| **Status pages on custom domains** | Work with no extra setup | Free certificates with `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt`, or one you upload for each domain | Your proxy has to serve those domains too: see [Custom domains behind your own proxy](#custom-domains-behind-your-own-proxy) |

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

`HOST` باید یک نام دامنه باشد: OneUptime نمی‌تواند برای یک نشانی IP یا برای `localhost` گواهی بگیرد. دستور `npm start` هنگام خالی بودن `LETS_ENCRYPT_ACCOUNT_KEY` آن را به‌طور خودکار می‌سازد و `LETS_ENCRYPT_NOTIFICATION_EMAIL` اعلان‌های تمدید Let's Encrypt را دریافت می‌کند.

#### با تنظیمات تازه دوباره اجرا کنید

```bash
npm start
```

#### نمونهٔ خود را از راه HTTPS باز کنید

`https://oneuptime.example.com` را باز کنید. OneUptime هنگام اجرا گواهی را سفارش می‌دهد، سپس هر ساعت آن را بررسی می‌کند و وقتی کمتر از ۳۰ روز از اعتبارش مانده باشد، تمدیدش می‌کند. تا رسیدن نخستین گواهی، که معمولاً چند دقیقه طول می‌کشد، ingress یک گواهی موقت خودامضا ارائه می‌دهد و مرورگر به شما هشدار می‌دهد.
:::

### Order certificates from another ACME server, or over DNS

OneUptime orders `HOST`'s certificate and the custom domains' from Let's Encrypt, which checks each name by connecting to it on port 80 from the internet. Settings in `config.env` change that:

- **Another ACME server.** `ACME_DIRECTORY_URL` orders them from a certificate authority of your own that speaks ACME, such as step-ca, HashiCorp Vault or Active Directory Certificate Services, which a server without internet access can reach; or from a public one that asks for an external account binding, such as ZeroSSL or Sectigo.
- **`HOST`'s name over DNS (DNS-01).** `ACME_DNS_PROVIDER` proves `HOST`'s name with the TXT record `_acme-challenge.<HOST>`, which OneUptime adds through your DNS provider's API before the check and removes after it, so port 80 can stay closed to the internet. It works with Cloudflare and Amazon Route 53. Custom domains are their owners' names, in zones OneUptime cannot write to: they are still checked on port 80.

Set them besides the settings of [Let OneUptime get a certificate](#گذاشتن-گرفتن-گواهی-به-oneuptime), and restart with `npm start`. A `config.env` from before these settings does not have their lines: `npm run update` adds them.

#### Your own ACME server

With step-ca, for example, on a network the internet does not reach:

```ini title="config.env"
HOST=oneuptime.example.internal
PROVISION_SSL=true
HTTP_PROTOCOL=https
ACME_DIRECTORY_URL=https://ca.example.internal/acme/acme/directory
TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem
```

OneUptime connects to the ACME server over HTTPS, so it has to trust the server's certificate: put your certificate authority's root in the file `TRUSTED_CA_CERTIFICATES_FILE` names (see [Trust your own certificate authority](#trust-your-own-certificate-authority)). Without it, the order fails and says so. The ACME server then checks `HOST`'s name on port 80 of the server, or over DNS with `ACME_DNS_PROVIDER`. Browsers trust the certificate when the devices they run on trust your certificate authority, and `npm run doctor` checks it against that file too.

For an ACME server that asks for an external account binding, set the key ID and the HMAC key it shows you, here ZeroSSL's:

```ini title="config.env"
ACME_DIRECTORY_URL=https://acme.zerossl.com/v2/DV90
ACME_EAB_KID=your-eab-key-id
ACME_EAB_HMAC_KEY=your-eab-hmac-key
```

OneUptime spaces its orders to stay within Let's Encrypt's rate limits only when it orders from Let's Encrypt. A certificate that lives less than 90 days, as step-ca's do (24 hours unless you change it), is renewed, and warned about by **OneUptime Health** and `npm run doctor`, in the same share of its life as a 90-day one: `HOST`'s is renewed in its last third, 8 hours before a 24-hour certificate expires.

#### Prove HOST's name over DNS

With Cloudflare, create an API token in **My Profile > API Tokens** with the **Zone > Zone > Read** and **Zone > DNS > Edit** permissions for the zone that holds `HOST`:

```ini title="config.env"
ACME_DNS_PROVIDER=cloudflare
ACME_DNS_CLOUDFLARE_API_TOKEN=your-api-token
```

With Amazon Route 53, give the access key of an IAM user:

```ini title="config.env"
ACME_DNS_PROVIDER=route53
ACME_DNS_ROUTE53_ACCESS_KEY_ID=your-access-key-id
ACME_DNS_ROUTE53_SECRET_ACCESS_KEY=your-secret-access-key
# Optional: found by HOST's name when empty.
ACME_DNS_ROUTE53_HOSTED_ZONE_ID=Z0123456789ABCDEFGHIJ
```

On an EC2 instance, leave the access key empty to use the role of the instance's profile instead, and set the instance's metadata hop limit to 2, so that containers reach it. The IAM user or role needs these permissions:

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

OneUptime waits until Route 53 serves the record on all of its name servers before the ACME server checks it. When an order fails, **OneUptime Health** in the Admin Dashboard says why, as the DNS provider answered: a token or key it does not take, a missing permission, or no zone that holds `HOST`. A record OneUptime cannot remove after an order does no harm: the log names it, and you can remove it by hand.

### Use your own certificate

OneUptime's ingress serves `HOST` over HTTPS with a certificate you already have: one your own certificate authority issued, a wildcard certificate, or one you bought. No proxy goes in front, and nothing is ordered from Let's Encrypt.

:::steps
#### Put the certificate in the certs folder

Copy the certificate, followed by its chain, and its private key into the `certs` folder of the OneUptime folder, and keep the key to its owner:

```bash
cp /path/to/fullchain.pem certs/oneuptime.crt
cp /path/to/privkey.pem certs/oneuptime.key
chmod 600 certs/oneuptime.key
```

Both files are in PEM form. The certificate file starts with `-----BEGIN CERTIFICATE-----`: your domain's certificate first, then the certificates of the authorities that issued it, as `fullchain.pem` holds them. The key file starts with `-----BEGIN PRIVATE KEY-----`, or a line like it, and has no passphrase, which the ingress cannot type: `openssl pkey -in key.pem -out key-without-passphrase.pem` writes it without one. A `.pfx` or `.p12` file gives both with `openssl pkcs12 -in cert.pfx -nokeys -out oneuptime.crt` and `openssl pkcs12 -in cert.pfx -nocerts -nodes -out oneuptime.key`. Git leaves your files in the `certs` folder alone.

#### Name the files in config.env

```ini title="config.env"
HOST=oneuptime.example.com
HTTP_PROTOCOL=https
PROVISION_SSL=false
SSL_CERTIFICATE_FILE=./certs/oneuptime.crt
SSL_CERTIFICATE_KEY_FILE=./certs/oneuptime.key
```

The certificate has to cover `HOST`: its name, or a wildcard such as `*.example.com`. Both paths start with `./certs/`: Docker Compose mounts that folder, read-only, in the ingress, and no other folder of this server. A `config.env` from before these settings does not have the lines: `npm run update` adds them.

#### Restart with the new settings

```bash
npm start
```

`npm start` checks the files first, as the ingress does. It stops when a file is missing, when the key is not the certificate's, when the certificate does not cover `HOST`, has expired or comes after its chain, and when `PROVISION_SSL=true` would order another certificate for `HOST` besides. It says what to change, and which certificate `HOST` is served with when nothing is wrong. `npm run doctor` says the same.

#### Open your instance over HTTPS

Open `https://oneuptime.example.com`. Your browser shows your certificate.
:::

To renew the certificate, copy the new files over the old ones, under the same names. The ingress reads them again every minute and serves the new certificate within a minute or two, with no restart. It serves only a pair that passes its checks: a renewed certificate with the old key, for example, is not served. The ingress then keeps the certificate it has and says why in its log, `docker compose logs ingress`.

**OneUptime Health** in the Admin Dashboard warns 14 days before the certificate `HOST` is served with expires, and emails the server admins. It also says when the ingress serves its temporary certificate instead, which happens when it has never been able to serve yours, and where to look.

The [standalone quickstart](#شروع-سریع-مستقل-بدون-کلون-بدون-nodejs) mounts no `certs` folder: to use your own certificate, run OneUptime with the installer.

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

The last line keeps OTLP over gRPC on the loopback address too. [Through your own proxy](#through-your-own-proxy) passes it on from your proxy.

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

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts Caddy and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Nginx
```nginx title="/etc/nginx/conf.d/oneuptime.conf"
map $http_upgrade $oneuptime_connection_upgrade {
    default upgrade;
    ""      close;
}

server {
    listen 80;
    server_name oneuptime.example.com;
    return 301 https://$host$request_uri;
}

server {
    listen 443 ssl;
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

    # MCP clients keep a stream open.
    location /mcp {
        proxy_pass http://127.0.0.1:8080;
        proxy_buffering off;
        proxy_read_timeout 120s;
        proxy_send_timeout 120s;
    }
}
```
مسیرهای گواهی همان جایی است که Certbot گواهی Let's Encrypt را می‌گذارد؛ اگر گواهی شما از جای دیگری آمده است، مسیرهای خودش را به کار ببرید. فایل را بررسی کنید و Nginx را با `sudo nginx -t && sudo systemctl reload nginx` دوباره بارگذاری کنید.

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts Nginx and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Traefik
Run Traefik on this server as a service, or in a container with `network_mode: host`, so it reaches `127.0.0.1:8080`. Its static configuration names the entry points, a certificate resolver and a longer read timeout, and a file of dynamic configuration sends `HOST` to OneUptime:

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
Traefik gets and renews the certificate itself, passes on the host name, sets `X-Forwarded-Proto` and `X-Forwarded-For` in place of any a visitor sends, and passes WebSocket connections and MCP streams through. From Traefik 3 on, it ends a request it has not read within 60 seconds, such as a long upload: `readTimeout` gives it the 300 seconds of OneUptime's own ingress. It limits no request body, and OneUptime's ingress refuses one over 50 MB. Restart Traefik after you change its static configuration; it reads the dynamic file again by itself.

With Cloudflare's proxy in front of Traefik too, list Cloudflare's addresses under the entry point's `forwardedHeaders.trustedIPs`, so that Traefik keeps the visitor's address Cloudflare sends, and set `TRUSTED_PROXY_HOPS=3`: Cloudflare, Traefik and the ingress.

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts Traefik and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab HAProxy
HAProxy reads the certificate, followed by its chain, and its key from one file: `cat fullchain.pem privkey.pem > /etc/haproxy/certs/oneuptime.example.com.pem`. Keep the `global` section of `/etc/haproxy/haproxy.cfg`, and put these sections after it, in place of the rest:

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
    bind :80
    http-request redirect scheme https code 301

frontend oneuptime_https
    bind :443 ssl crt /etc/haproxy/certs/oneuptime.example.com.pem
    http-request set-header X-Forwarded-Proto https
    default_backend oneuptime

backend oneuptime
    server ingress 127.0.0.1:8080
```
HAProxy passes on the host name as the browser sent it, `option forwardfor` adds the visitor's address to `X-Forwarded-For`, and `timeout tunnel` keeps WebSocket connections open while they are quiet. It limits no request body, and OneUptime's ingress refuses one over 50 MB. Check the file and reload HAProxy with `haproxy -c -f /etc/haproxy/haproxy.cfg && sudo systemctl reload haproxy`.

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts HAProxy and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Apache
On Debian and Ubuntu, turn on the modules the site needs:

```bash
sudo a2enmod ssl proxy proxy_http proxy_wstunnel headers rewrite
```

```apache title="/etc/apache2/sites-available/oneuptime.conf"
<VirtualHost *:80>
    ServerName oneuptime.example.com
    Redirect permanent / https://oneuptime.example.com/
</VirtualHost>

<VirtualHost *:443>
    ServerName oneuptime.example.com

    SSLEngine on
    SSLCertificateFile    /etc/letsencrypt/live/oneuptime.example.com/fullchain.pem
    SSLCertificateKeyFile /etc/letsencrypt/live/oneuptime.example.com/privkey.pem

    # The host name the browser sent, the scheme, and the limits OneUptime's own ingress uses.
    ProxyPreserveHost On
    RequestHeader set X-Forwarded-Proto "https"
    ProxyTimeout 300
    LimitRequestBody 52428800

    # WebSocket connections.
    RewriteEngine On
    RewriteCond %{HTTP:Upgrade} =websocket [NC]
    RewriteRule ^/(.*)$ ws://127.0.0.1:8080/$1 [P,L]

    # MCP clients keep a stream open.
    ProxyPass        /mcp http://127.0.0.1:8080/mcp flushpackets=on
    ProxyPassReverse /mcp http://127.0.0.1:8080/mcp

    ProxyPass        / http://127.0.0.1:8080/
    ProxyPassReverse / http://127.0.0.1:8080/
</VirtualHost>
```
Apache adds the visitor's address to `X-Forwarded-For` itself. The certificate paths are where Certbot puts a Let's Encrypt certificate; use your own certificate's paths if it comes from elsewhere. Turn the site on and reload Apache with `sudo a2ensite oneuptime && sudo apachectl configtest && sudo systemctl reload apache2`.

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts Apache and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Cloudflare Tunnel
Cloudflare ends TLS at its edge, and `cloudflared` on this server brings each request to the ingress, so no port of this server has to be open to the internet. Create the tunnel with `cloudflared tunnel create oneuptime`, which writes its credentials file, and point `HOST` at it with `cloudflared tunnel route dns oneuptime oneuptime.example.com`. Then move the credentials file to `/etc/cloudflared`, and send `HOST` to the ingress:

```yaml title="/etc/cloudflared/config.yml"
tunnel: <tunnel ID>
credentials-file: /etc/cloudflared/<tunnel ID>.json

ingress:
  - hostname: oneuptime.example.com
    service: http://localhost:8080
  - service: http_status:404
```
Run `cloudflared` on this server as a service, or in a container with `network_mode: host`, so it reaches `localhost:8080`, and restart it after you change the file. In a tunnel you manage from Cloudflare's dashboard instead, route `HOST` to the service `http://localhost:8080` there.

Cloudflare passes on the host name, sends `X-Forwarded-Proto`, adds the visitor's address to `X-Forwarded-For`, and passes WebSocket connections through. It ends a request with error 524 when OneUptime takes more than 100 seconds to answer it, where OneUptime's own ingress waits 300 seconds. It takes request bodies of up to 100 MB on its Free and Pro plans, more than the 50 MB OneUptime's ingress takes.

Cloudflare passes on only the names it serves: status pages, dashboards and forms on their own domains reach the tunnel only as zones of your Cloudflare account, each routed to the tunnel with a rule of its own above the last one, or as custom hostnames of Cloudflare for SaaS.

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts Cloudflare and the ingress, as `cloudflared` adds no address to `X-Forwarded-For`. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab AWS ALB
An Application Load Balancer ends TLS with a certificate from AWS Certificate Manager, and forwards each request to port 80 of this server. As with any proxy on another machine, skip the first step above: the ingress stays on ports 80 and 443, and only the load balancer's security group may reach them. Set up the load balancer with:

- A target group with the protocol `HTTP` and the port `80`, this server as its target, and health checks on the path `/status/live`, which OneUptime answers whatever the host name.
- A listener for `HTTPS` on port 443, with your certificate, that forwards to the target group, and one for `HTTP` on port 80 that redirects to HTTPS.
- An idle timeout of 300 seconds in the load balancer's attributes, in place of 60, as long as OneUptime's own ingress waits for its slowest answers.

The load balancer passes on the host name, sends `X-Forwarded-Proto`, adds the visitor's address to `X-Forwarded-For`, and passes WebSocket connections through. It limits no request body, and OneUptime's ingress refuses one over 50 MB.

`config.env` keeps the settings of the step that tells OneUptime it is behind a proxy: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts the load balancer and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
:::

Each of them sends `X-Forwarded-Proto`, which tells OneUptime that a visitor came over HTTPS. Any other proxy has to send it too, or the sign-in cookies of status pages and dashboards on your custom domains are not kept on HTTPS.

#### نمونهٔ خود را از راه پراکسی باز کنید

`https://oneuptime.example.com` را باز کنید. باید صفحهٔ ورود OneUptime را ببینید که با گواهی پراکسی شما ارائه شده است.
:::

> [!NOTE]
> OTLP over HTTP (`/otlp`) reaches OneUptime through your proxy as it is. For OTLP over gRPC, have your proxy pass it on to port 4317: see [Through your own proxy](#through-your-own-proxy).

### Custom domains behind your own proxy

Status pages, dashboards and forms on their own domains reach OneUptime through your proxy as well, so the proxy has to serve each of those domains over HTTPS. Two setups do that with no change to the proxy when someone adds a domain, and only for a domain whose CNAME record OneUptime has verified:

| | Caddy orders the certificates | HAProxy passes the domains on to OneUptime |
| --- | --- | --- |
| **Who orders a domain's certificate** | Caddy, the first time someone opens the domain | OneUptime, from Let's Encrypt, once the domain is verified |
| **HOST's certificate** | Caddy's | Your proxy's |
| **Settings** | Those of the steps above | `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt`, `INGRESS_PROXY_PROTOCOL=true`, `TRUSTED_PROXY_HOPS=1` |

Nginx does neither: it orders no certificates, and while it ends TLS for `HOST` it cannot also pass other names on whole and still name each visitor to OneUptime. Behind Nginx, upload a certificate for each domain under its **فیلدهای بیشتر**, or put Caddy or HAProxy in front of OneUptime instead.

#### Let Caddy order the certificates

Before Caddy orders a certificate for a name it has none for, it asks OneUptime. `GET /status-page-api/custom-domain-allowed?domain=<name>` answers `200` for the domain of a status page, a dashboard or a form whose CNAME record OneUptime has verified, and `404` for any other name, so nobody can make Caddy order certificates for names of their own. Replace the Caddyfile of the steps above with:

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

Reload Caddy, for example with `sudo systemctl reload caddy`. `config.env` keeps the settings of the steps above, `TRUSTED_PROXY_HOPS=2` included: Caddy replaces any `X-Forwarded-For` a visitor sends with the address it sees.

The first visit to a newly verified domain waits a few seconds while Caddy orders its certificate. A domain verified in the last minute may answer `404` until the minute is over, as OneUptime keeps each answer a minute. Caddy passes each name on as the browser sent it, so OneUptime serves that domain's status page, dashboard or form.

#### Pass the domains on to OneUptime with HAProxy

Here HAProxy ends TLS for `HOST` with its own certificate, and passes every other name on whole to OneUptime's ingress, which orders each domain's certificate from Let's Encrypt and serves it, as it does with no proxy in front. A connection passed on whole has no `X-Forwarded-For` for the proxy to add the visitor to, so HAProxy names each visitor with the PROXY protocol instead, on every connection it opens to the ingress, `HOST`'s included. The ingress then adds the only `X-Forwarded-For` entry OneUptime counts, so `TRUSTED_PROXY_HOPS` goes back to `1`.

The ingress sees HAProxy's connections come from the gateway of OneUptime's Docker network. Print its address:

```bash
docker network ls --quiet --filter name=_oneuptime | xargs docker network inspect --format '{{range .IPAM.Config}}{{.Gateway}} {{end}}'
```

Put it in `config.env`, in place of `172.18.0.1`, next to the settings of the steps above:

```ini title="config.env"
TRUSTED_PROXY_HOPS=1
CUSTOM_DOMAIN_CERTIFICATES=letsencrypt
INGRESS_PROXY_PROTOCOL=true
INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES=172.18.0.1
```

HAProxy reads `HOST`'s certificate, followed by its chain, and its key from one file: `cat fullchain.pem privkey.pem > /etc/haproxy/certs/oneuptime.example.com.pem`.

```text title="/etc/haproxy/haproxy.cfg"
defaults
    timeout connect 5s
    timeout client  300s
    timeout server  300s
    timeout tunnel  1h

# Port 80: HOST goes to HTTPS. Every other name goes on to OneUptime,
# which answers Let's Encrypt's checks of the custom domains there.
frontend oneuptime_http
    bind :80
    mode http
    http-request redirect scheme https code 301 if { hdr(host) -i oneuptime.example.com }
    default_backend oneuptime_ingress_http

# Port 443: TLS for HOST ends at HAProxy. Every other name passes on whole.
frontend oneuptime_https
    bind :443
    mode tcp
    tcp-request inspect-delay 5s
    tcp-request content accept if { req.ssl_hello_type 1 }
    use_backend oneuptime_host_tls if { req.ssl_sni -i oneuptime.example.com }
    default_backend oneuptime_ingress_tls

backend oneuptime_host_tls
    mode tcp
    server host 127.0.0.1:4443 send-proxy-v2

frontend oneuptime_host
    bind 127.0.0.1:4443 ssl crt /etc/haproxy/certs/oneuptime.example.com.pem accept-proxy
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

Check the file and reload HAProxy with `haproxy -c -f /etc/haproxy/haproxy.cfg && sudo systemctl reload haproxy`, then run `npm start`. The ingress now takes only connections that open with the PROXY protocol on ports 8080 and 8443, and `npm start`, `npm run doctor` and the bundled probe reach it on `127.0.0.1:7848` instead (see [Behind a load balancer that sends the PROXY protocol](#behind-a-load-balancer-that-sends-the-proxy-protocol)).

`npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.` A custom domain is served with its own Let's Encrypt certificate within 15 minutes of being verified: its Status column says when.

## Send OTLP over gRPC

The ingress takes OTLP over gRPC without TLS on port 4317 of the server, the OpenTelemetry default, where `ONEUPTIME_OTLP_GRPC_PORT` in `config.env` publishes it. Point an exporter at `oneuptime.example.com:4317` with TLS off, and send your ingestion key in the `x-oneuptime-token` header. In an OpenTelemetry Collector:

```yaml title="otel-collector-config.yaml"
exporters:
  otlp:
    endpoint: oneuptime.example.com:4317
    tls:
      insecure: true
    headers:
      x-oneuptime-token: YOUR_ONEUPTIME_INGESTION_KEY
```

Without TLS, anyone on the network between the exporter and OneUptime can read the ingestion key and the telemetry, so use port 4317 on a network you trust. Over the internet, send gRPC over TLS: to port 443 when OneUptime serves its address over HTTPS itself, with a Let's Encrypt certificate (`PROVISION_SSL=true`) or [your own](#use-your-own-certificate) (`SSL_CERTIFICATE_FILE`), or through your own proxy.

### Through your own proxy

Your proxy ends TLS and passes gRPC on to port 4317 as HTTP/2 without TLS. With the proxy on this server, publish the port on the loopback address only, as [Use your own reverse proxy](#استفاده-از-پراکسی-معکوس-خودتان) does:

```ini title="config.env"
ONEUPTIME_OTLP_GRPC_PORT=127.0.0.1:4317
```

Then have the proxy send the OTLP gRPC services there, next to what it sends to OneUptime already:

:::tabs
@tab Caddy
```text title="Caddyfile"
oneuptime.example.com {
	@otlpGrpc path /opentelemetry.proto.collector.*
	reverse_proxy @otlpGrpc h2c://localhost:4317
	reverse_proxy localhost:8080
}
```
@tab Nginx
```nginx title="/etc/nginx/conf.d/oneuptime.conf"
server {
    listen 443 ssl;
    http2 on;
    server_name oneuptime.example.com;

    location /opentelemetry.proto.collector. {
        grpc_pass grpc://127.0.0.1:4317;
        # The limit OneUptime's own ingress uses for gRPC.
        client_max_body_size 4M;
    }

    location / {
        proxy_pass http://127.0.0.1:8080;
    }
}
```
Add the `location` and `http2 on;` to the server you already have, and keep its certificate and `proxy_set_header` lines. Nginx before 1.25.1 takes `listen 443 ssl http2;` instead of `http2 on;`.
@tab Traefik
```yaml title="traefik-dynamic.yaml"
http:
  routers:
    oneuptime-otlp-grpc:
      rule: Host(`oneuptime.example.com`) && PathPrefix(`/opentelemetry.proto.collector.`)
      service: oneuptime-otlp-grpc
      tls: {}
  services:
    oneuptime-otlp-grpc:
      loadBalancer:
        servers:
          - url: h2c://127.0.0.1:4317
```
:::

Exporters then send to `oneuptime.example.com:443` over TLS, without `insecure: true`. With the proxy on another machine, point it at port 4317 of this server rather than `127.0.0.1:4317`, and let only the proxy reach that port.

### Close the port

Leave the setting empty in `config.env`, and run `npm start`:

```ini title="config.env"
ONEUPTIME_OTLP_GRPC_PORT=
```

OTLP over HTTP keeps working on `ONEUPTIME_HTTP_PORT`. A `config.env` from before this setting has no line for it, so the port stays closed until `npm run update` adds the line. `NGINX_HTTP2=off` turns gRPC off on this port too.

`npm run doctor` sends the port a call with no key, as an exporter would, and says whether OneUptime answers it.

## نشانی بازدیدکنندگان

OneUptime counts each visitor by the address they connect from: the sign-in limits, the other limits per address, and the IP allowlists of status pages and dashboards all read it. Three setups need a setting for that address to be the visitor's own:

| چیدمان | تنظیم |
| --- | --- |
| افراد از راه IPv6 به OneUptime می‌رسند، برای نمونه از راه یک رکورد `AAAA` | IPv6 روی شبکهٔ OneUptime، در `docker-compose.override.yml` |
| پراکسی معکوس خودتان جلوی OneUptime است | `TRUSTED_PROXY_HOPS=2`، با ingress منتشرشده روی `127.0.0.1` ([استفاده از پراکسی معکوس خودتان](#استفاده-از-پراکسی-معکوس-خودتان) را ببینید) |
| A load balancer that ends each connection itself is in front: DigitalOcean's, Hetzner's, a Linode NodeBalancer, an AWS Classic Load Balancer, HAProxy | `INGRESS_PROXY_PROTOCOL=true`, with the load balancer's addresses (see [Behind a load balancer that sends the PROXY protocol](#behind-a-load-balancer-that-sends-the-proxy-protocol)) |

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

### Behind a load balancer that sends the PROXY protocol

A load balancer that ends each connection itself passes every visitor on to OneUptime from its own address, so OneUptime counts all of them as one visitor. Most such load balancers can send the PROXY protocol, which names the visitor at the start of each connection: in DigitalOcean's and Hetzner's load balancer settings it is a switch called **Proxy Protocol**, and on a Linode NodeBalancer the **Proxy Protocol** of each port's configuration.

Turn it on at the load balancer and in `config.env` at the same time. With it on, the ingress takes only connections that open with the PROXY protocol where `ONEUPTIME_HTTP_PORT`, `STATUS_PAGE_HTTPS_PORT` and `ONEUPTIME_OTLP_GRPC_PORT` publish it, and drops any other:

```ini title="config.env"
INGRESS_PROXY_PROTOCOL=true
INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES=10.0.0.0/8
```

`INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES` are the addresses the load balancer connects to this server from, separated by commas: the range of its private network, or its own addresses. OneUptime takes the visitor's address from the PROXY protocol only on connections from them, and a connection from anywhere else keeps its own. Then run `npm start`, which stops if the switch is on without an address.

Let nothing but the load balancer reach those ports, with your cloud provider's firewall: whoever reaches them from an address you trust can name any address as theirs.

This server's own requests, from the bundled probes, the check that ends `npm start` and `npm run doctor`, go to `127.0.0.1:7848`, where the ingress takes them without the PROXY protocol while it is on; `npm start` points the probes there, and says so. Keep `TRUSTED_PROXY_HOPS` as it is: a load balancer that sends the PROXY protocol adds no `X-Forwarded-For`.

The [standalone quickstart](#شروع-سریع-مستقل-بدون-کلون-بدون-nodejs) takes both settings in its `.env`. Its probe reaches the ingress by its name on the quickstart's own network, so point it at the port that takes requests without the PROXY protocol there too, with `GLOBAL_PROBE_1_ONEUPTIME_URL=http://ingress:7848` in the same `.env`: otherwise it shows Disconnected and runs no monitor.

To turn it off, empty `INGRESS_PROXY_PROTOCOL` in `config.env`, turn it off at the load balancer, and run `npm start`.

وقتی چند نفر از یک نشانی شبکهٔ خصوصی وارد می‌شوند، صفحهٔ **سلامت OneUptime** در Admin Dashboard این را می‌گوید، همراه با تنظیمی که آن را تغییر می‌دهد.

## Behind an outbound proxy

When this server reaches the internet only through a proxy, three parts of OneUptime need it. Each takes it from a place of its own:

| What reaches the internet | Where its proxy is set |
| --- | --- |
| OneUptime's app and global Runner, and the worker, critical worker and telemetry writer of the scale overlay: email and SMS providers, Slack, Microsoft Teams, webhooks, LLM providers and Let's Encrypt | `HTTPS_PROXY`, `HTTP_PROXY` and `NO_PROXY` in `config.env` |
| The probe, for the sites it monitors | `GLOBAL_PROBE_1_HTTPS_PROXY_URL`, `GLOBAL_PROBE_1_HTTP_PROXY_URL` and `GLOBAL_PROBE_1_NO_PROXY` in `config.env` |
| Docker, as it pulls OneUptime's images | The Docker daemon's own proxy |

Before it pulls anything, `npm start` warns when a proxy is set but the Docker daemon has none, and when your shell has a proxy that `config.env` does not name.

:::steps
### Set the proxy in config.env

```bash title="config.env"
HTTPS_PROXY=http://proxy.corp.example:3128
HTTP_PROXY=http://proxy.corp.example:3128
NO_PROXY=.corp.example,10.0.0.0/8
```

A user name and password go in the URL, percent-encoded: `http://user:p%40ss@proxy.corp.example:3128` for the password `p@ss`. Name the proxy by an address the containers reach. Inside a container, `127.0.0.1` and `localhost` are the container itself, not this server.

OneUptime's own services are always reached directly. `NO_PROXY` names the other hosts to reach directly, separated by commas: a name, a suffix such as `.corp.example`, or a range such as `10.0.0.0/8`. A `config.env` from before these lines does not have them: `npm run update` adds them.

### Give the Docker daemon the proxy

On Linux, open a drop-in for Docker's service:

```bash
sudo systemctl edit docker
```

Add these lines and save:

```ini
[Service]
Environment="HTTPS_PROXY=http://proxy.corp.example:3128"
Environment="HTTP_PROXY=http://proxy.corp.example:3128"
Environment="NO_PROXY=localhost,127.0.0.1"
```

Restart Docker. OneUptime's containers stop while it restarts:

```bash
sudo systemctl restart docker
```

`docker info` now shows the proxy as `HTTP Proxy` and `HTTPS Proxy`. On Docker Desktop, set it in Docker Desktop's own settings instead, under Resources, then Proxies.

### Start OneUptime with the proxy

```bash
npm start
```

The containers are created again with the proxy. `docker compose restart` does not read `config.env` again.
:::

To see what the server uses, open the Support Bundle in the Admin Dashboard. Its `outboundProxy` names the proxy by host and port, never its user name or password, and lists the hosts reached directly whatever `NO_PROXY` says. See [Private Network Access](/docs/self-hosted/private-network-access#behind-an-outbound-proxy) for which connections use the proxy.

## Trust your own certificate authority

OneUptime trusts the public certificate authorities. A server whose certificate your own certificate authority signed is refused until OneUptime trusts that authority too: an SMTP relay, an SSO provider, a webhook, a site you monitor, or a proxy that inspects TLS. One setting makes every part of OneUptime trust it.

:::steps
### Put the certificates on the server

Copy the certificate of your certificate authority into the `certs` folder of the OneUptime folder, and let every user of the server read it:

```bash
cp /path/to/corp-root-ca.pem certs/ca-certificates.pem
chmod 644 certs/ca-certificates.pem
```

The file is in PEM form: it starts with `-----BEGIN CERTIFICATE-----`. To trust several authorities, put their certificates one after another in the file. A certificate in DER form converts with `openssl x509 -inform der -in ca.crt -out ca.pem`. Git leaves your files in the `certs` folder alone.

### Name the file in config.env

```bash title="config.env"
TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem
```

A path that does not start with `/` is read from the OneUptime folder. A `config.env` from before this setting does not have the line: `npm run update` adds it.

### Start OneUptime with your certificate authority

```bash
npm start
```

`npm start` checks the file first. It stops when the file is missing or holds no certificate, and says how many certificate authorities OneUptime trusts.
:::

Docker Compose mounts the file, read-only, in the app, the ingress, the probes and the global Runner, and in the worker, the critical worker and the telemetry writer of the scale overlay. Each of them trusts it besides the public certificate authorities: for email, single sign-on, webhooks, LLM providers, Let's Encrypt or [your own ACME server](#order-certificates-from-another-acme-server-or-over-dns), and every monitor. As they start, the probes also give it to the browsers of synthetic monitors. The [standalone quickstart](#شروع-سریع-مستقل-بدون-کلون-بدون-nodejs) mounts no such file: to trust a certificate authority of your own, run OneUptime with the installer.

Each container reads the file as it starts. After you change what the file holds, restart OneUptime:

```bash
npm stop
npm start
```

`NODE_EXTRA_CA_CERTS` and `NODE_TLS_REJECT_UNAUTHORIZED` in `config.env` reach no container, so they change nothing: `npm run doctor` says so when it finds them. Do not turn certificate checks off to reach such a server. Anyone on the network could then read and change what OneUptime sends.

`TWILIO_CA_BUNDLE`, when set, names the only certificate authorities that OneUptime's requests to Twilio trust: not the public ones, and not yours. Leave it empty, and those requests trust both.

**OneUptime Health** in the Admin Dashboard warns 30 days before one of your certificate authorities expires, and says when one has expired or the file cannot be read. The Support Bundle lists them in `trustedCaCertificates`: the name, issuer, expiry date and fingerprint of each one, never the file itself.

## چک‌لیست محیط عملیاتی

Docker Compose از هر سرویس فقط یک نسخه را روی یک سرور اجرا می‌کند، که برای تیم‌های کوچک و هوم‌لب‌ها مناسب است. پیش از اینکه به آن تکیه کنید، این فهرست را مرور کنید.

| حوزه | چه باید کرد |
| --- | --- |
| **رازها** | هیچ مقداری در `config.env` هنوز جای‌نگهدار `please-change-this-to-random-value` نیست. [رازهای تصادفی بسازید](#رازهای-تصادفی-بسازید) را ببینید، و برای نصبی که با جای‌نگهدار در `DATABASE_PASSWORD` اجرا شده، [گذرواژهٔ پایگاه داده را عوض کنید](#گذرواژهٔ-پایگاه-داده-را-عوض-کنید) را هم ببینید. فقط شما می‌توانید `config.env` را بخوانید: `npm run doctor` می‌گوید چه وقت کاربران دیگر سرور هم می‌توانند، و `npm run doctor -- --fix` این را تغییر می‌دهد. [رازها را در انبار رازهای خود نگه دارید](/docs/self-hosted/hardening#keep-secrets-in-your-secret-store) را ببینید. |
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

### Check that a backup restores

A backup that was written is not yet a backup that restores. To check one, run:

```bash
npm run backup -- --verify
```

After the backup, it restores the dump into a scratch PostgreSQL in Docker, with `pg_restore --exit-on-error`, counts its projects, and removes the scratch PostgreSQL. Nothing OneUptime uses changes. When the dump does not restore, the run says why and ends with an error, and the dump is kept. Set `BACKUP_VERIFY=weekly` in `config.env`, and the nightly backup checks its dump once a week, and every night after a check that did not pass.

The check needs free disk space where Docker keeps its data, for a second copy of the database. When there is not enough, or Docker cannot start the scratch PostgreSQL, the check does not run: the run says why and ends with an error, and the backup is kept. Each check tells OneUptime how it went, so Server Setup shows when a backup last restored and how long the restore took. With `BACKUP_VERIFY=weekly` and no check passed in 30 days, Server Setup says the backups are not proven restorable.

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

کلید، یا حساب SSH، باید بتواند در آنجا فایل بنویسد، بخواند، فهرست کند و پاک کند. `npm run doctor` هر یک از این کارها را با یک فایل آزمایشی انجام می‌دهد و می‌گوید کدام شکست خورد، تا اشتباه پیش از پشتیبان‌گیری شبانه دیده شود. کلیدها و عبارت عبور هرگز نشان داده نمی‌شوند و در `Backups/backup.log` هم نوشته نمی‌شوند. فقط پشتیبان PostgreSQL کپی می‌شود: پشتیبان‌های ClickHouse که در ادامه آمده‌اند نه.

وقتی کپی شکست بخورد، پشتیبان در پوشهٔ `Backups` می‌ماند، اجرا دلیلش را می‌گوید و با خطا تمام می‌شود، و راه‌اندازی سرور پشتیبان‌گیری را ناموفق نشان می‌دهد: می‌گوید آخرین پشتیبان به بیرون از سرور کپی نشد. در غیر این صورت راه‌اندازی سرور می‌گوید آخرین پشتیبان به بیرون از سرور کپی شده یا فقط روی همین سرور است.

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

برای بازیابی PostgreSQL، آن را در حال اجرا نگه دارید و مقادیر `DATABASE_RESTORE_*` را در `config.env` تنظیم کنید (خالی گذاشتن `DATABASE_RESTORE_PASSWORD` از `DATABASE_PASSWORD` استفاده می‌کند). سپس `npm run restore` (یا `bash restore.sh`) را اجرا کنید: تازه‌ترین پشتیبان پوشهٔ `Backups` را بازیابی می‌کند، و پیش از آنکه تأیید بخواهد، نشان می‌دهد آن پشتیبان کی ساخته شده، چقدر از آن گذشته، اندازه‌اش و نسخه‌ای که آن را ساخته، و پنج پشتیبان آخر را فهرست می‌کند. برای بازیابی پشتیبانی دیگر، نامش را بدهید: `npm run restore -- db-2026-12-01T0215Z-v18.3.0.backup`، یا `DATABASE_RESTORE_FILENAME` را روی نام آن بگذارید. پشتیبان‌هایی که نسخه‌های قدیمی‌تر با نام `db-<day of the month>.backup` ساخته‌اند به همین روش بازیابی می‌شوند. پیش از آنکه تأیید بخواهد، همچنین بررسی می‌کند که `ENCRYPTION_SECRET` همان کلیدی باشد که پشتیبان با آن رمزگذاری شده، و اگر نباشد متوقف می‌شود: `ENCRYPTION_SECRET` را روی مقداری بگذارید که در نصبی داشت که پشتیبان را ساخت، سپس دوباره اجرا کنید.

بازیابی خودش OneUptime را متوقف می‌کند و در پایان دوباره اجرا می‌کند، پس آن را در حال اجرا بگذارید. پیش از آنکه چیزی را تغییر دهد، پایگاه داده را همان‌طور که هست در `Backups/before-restore-<date>T<time>Z-v<version>.backup` ذخیره می‌کند (`npm run restore -- --no-safety-backup` از این کار می‌گذرد). پشتیبان را در یک پایگاه دادهٔ تازه بازیابی می‌کند، آن را به نسخهٔ نصب‌شدهٔ OneUptime می‌رساند، و تنها پس از آن، آن را جای پایگاه دادهٔ OneUptime می‌گذارد و پایگاه دادهٔ قبلی را با نام `oneuptimedb_old_<time>` نگه می‌دارد. اگر گامی شکست بخورد، می‌گوید کدام، و پایگاه دادهٔ OneUptime همان‌طور که بود می‌ماند. وقتی از داده‌های بازیابی‌شده راضی بودید، پایگاه دادهٔ قدیمی را با فرمانی که بازیابی در پایان چاپ می‌کند حذف کنید.

پشتیبان روی همان نسخه‌ای از OneUptime که آن را ساخته، یا نسخه‌ای تازه‌تر، بازیابی می‌شود. برای بازگشت به نسخه‌ای قدیمی‌تر، نخست `APP_TAG` را در `config.env` روی آن بگذارید و `npm run update` را اجرا کنید، سپس پشتیبانی را بازیابی کنید که آن نسخه ساخته است. با PostgreSQL خودتان (`DATABASE_RESTORE_HOST`)، کاربر آن باید اجازهٔ ساختن پایگاه داده داشته باشد (`ALTER USER <user> CREATEDB;`)، و باید مالک پایگاه دادهٔ OneUptime یا ابرکاربر باشد.

> [!CAUTION]
> `restore.sh` کل پایگاه داده را با پشتیبان جایگزین می‌کند: هر چه از زمان ساختن پشتیبان تغییر کرده، از OneUptime پاک می‌شود. پیش از شروع می‌پرسد؛ پشتیبان و نام پایگاه داده‌ای را که نشان می‌دهد بررسی کنید.

## فقط آنچه را لازم دارید اجرا کنید

بسیاری از سرورها OneUptime را برای یک کار اجرا می‌کنند، مثلاً پایش وب‌سایت‌ها و انتشار یک صفحهٔ وضعیت. یک مدیر ارشد می‌تواند محصولاتی را که کسی از آن‌ها استفاده نمی‌کند، برای همهٔ پروژه‌های سرور به‌یک‌باره خاموش کند، زیر **تنظیمات > محصولات** در Admin Dashboard.

- **پیش‌تنظیم‌ها** همهٔ کلیدها را با یک کلیک تنظیم می‌کنند: **پایش و صفحات وضعیت** مانیتورها، حوادث، آنکال، صفحات وضعیت و تعمیر و نگهداری زمان‌بندی‌شده را نگه می‌دارد؛ **واکنش به حوادث** هشدارها، SLOها، گردش‌های کاری و رانبوک‌ها را اضافه می‌کند؛ **همه‌چیز** همهٔ محصولات را نگه می‌دارد. **انتخاب محصولات یکی‌یکی** یک محصول را به‌تنهایی روشن یا خاموش می‌کند. کاربران، تیم‌ها و تنظیمات پروژه همیشه روشن‌اند.
- محصولی که خاموش است از منوی **محصولات** هر پروژه، از «خانه» و از جستجو حذف می‌شود، و **تنظیمات پروژه > محصولات** آن را خاموش نشان می‌دهد. لینکی به یکی از صفحه‌های آن می‌گوید که این محصول در این سرور خاموش است و چه کسی می‌تواند آن را روشن کند.
- API، گردش‌های کاری و برنامه‌های Slack، Microsoft Teams و Mattermost از ساختن، تغییر دادن یا حذف رکوردهای آن محصول خودداری می‌کنند، و پرسش از هوش مصنوعی آن را کنار می‌گذارد. خواندن همچنان کار می‌کند، چون محصولاتی که روشن می‌مانند رکوردهای محصولات دیگر را نشان می‌دهند: یک حادثه مانیتورهایش را نام می‌برد.
- OneUptime AI هیچ کاری روی محصول آغاز نمی‌کند: نه بررسی، نه پیش‌نویس گزارش پس از حادثه، نه رفع مشکل، نه رفع کد و نه بینش. تا وقتی محصول رانبوک‌ها خاموش است، یک رانبوک همچنان با زمان‌بندی، وب‌هوک و قواعد خودش اجرا می‌شود و هیچ چیز دیگری آن را آغاز نمی‌کند: نه یک شخص، نه رفع خودکار مشکل، نه OneUptime AI و نه یک پلی‌بوک امنیتی.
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

شش سرویس همچنان اجرا می‌شوند: `ingress`، `app`، `probe-1`، `postgres`، `clickhouse` و `valkey`. ClickHouse می‌ماند، چون مانیتورها نتیجه‌ها و لاگ‌هایشان را در آن نگه می‌دارند. روی Kubernetes، `products.onThisServer: monitoring-and-status-pages`، `telemetry.disableIngestion: true` و `globalRunner.enabled: false` را در values Helm خود تنظیم کنید.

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

روی سروری که Docker در آن کمتر از ۱۶ GB حافظه دارد، `npm start` به هر سرویس محدودیت حافظهٔ خودش را می‌دهد و آن را در `config.env` می‌نویسد. آن‌گاه در یک لحظهٔ پرکار، یک سرویس درون محدودیت خودش کار می‌کند، به جای اینکه حافظهٔ کل سرور را تمام کند. همراه با بافرهای مشترک PostgreSQL، این محدودیت‌ها روی هم حدود چهار پنجم حافظه می‌شوند، و `npm start` آنچه را تنظیم کرده نشان می‌دهد.

| تنظیم | چه چیزی را محدود می‌کند | سهم از حافظه | دست‌کم |
| --- | --- | --- | --- |
| `APP_NODE_MAX_HEAP_MB` | heap مربوط به Node.js در `app`، بر حسب MB | ۱/۴ | ۱۵۳۶ MB |
| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE` | ClickHouse، بر حسب بایت | ۱/۳ | ۱۰۲۴ MB |
| `VALKEY_MAX_MEMORY` | Valkey | ۱/۱۶ | ۲۵۶ MB |
| `GLOBAL_PROBE_1_NODE_MAX_HEAP_MB` | heap مربوط به Node.js در `probe-1`، بر حسب MB | ۱/۱۶ | ۳۸۴ MB |
| `GLOBAL_PROBE_1_MEMORY_LIMIT` | کل `probe-1`: فرایند Node.js آن و مرورگرهای اجراهای مصنوعی‌اش | — | ۲۰۴۸ MB |
| `INGRESS_NODE_MAX_HEAP_MB` | heap مربوط به Node.js در `ingress`، بر حسب MB | ۱/۲۰ | ۳۸۴ MB |
| `GLOBAL_RUNNER_NODE_MAX_HEAP_MB` | heap مربوط به Node.js در `global-runner`، بر حسب MB | ۱/۲۰ | ۳۸۴ MB |

`GLOBAL_PROBE_1_MEMORY_LIMIT` روی هر سروری که تنظیم شود ۲۰۴۸ MB است: جا برای پراب و یک اجرای مصنوعی تا ۱٫۵ GiB، پس `probe-1` اجراهای مصنوعی‌اش را یکی‌یکی انجام می‌دهد، و لاگ آن هنگام راه‌اندازی همین را می‌گوید. این محدودیت جزو آن چهار پنجم نیست، چون مرورگر هر اجرا، معمولاً ۶۰۰ تا ۹۰۰ MiB، فقط تا وقتی اجرا ادامه دارد حافظه می‌گیرد. تا وقتی `config.env` مقدار `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY` یا `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES` را تعیین کند، `npm start` هیچ محدودیتی به `probe-1` نمی‌دهد و در هر راه‌اندازی همین را می‌گوید: یک `config.env` از نسخهٔ 18.3.0 یا قدیمی‌تر آن‌ها را `4` و `1610612736` می‌گذارد، یعنی چهار اجرای همزمان هر کدام تا ۱٫۵ GiB، که در ۲۰۴۸ MB جا نمی‌شود. هر دو را خالی کنید تا محدودیت تنظیم شود.

`npm start` fills a setting that is empty or missing, and keeps a value you set: a setting you empty is sized again at the next start. With 16 GB or more it sets none, and each service keeps its own default. It sets none with the low-RAM overlay either, which limits every container itself. An install from before these settings has `VALKEY_MAX_MEMORY=2gb` in `config.env`, which `npm start` keeps: when it says the limits come to too much of the memory, empty that setting.

`npm start` همچنین حافظه‌ای را که محدودیت‌ها را بر اساس آن محاسبه کرده، به‌صورت `ONEUPTIME_MEMORY_SIZED_FOR` در `config.env` می‌نویسد. وقتی حافظهٔ Docker بیش از ۵٪ تغییر کند، مثلاً وقتی اندازهٔ سرور را تغییر می‌دهید، هر محدودیتی را که هنوز همان مقدار نوشته‌شده را دارد دوباره محاسبه می‌کند. با ۱۶ GB یا بیشتر، و بدون هم‌پوشان مقیاس، آن‌ها را خالی می‌کند تا هر سرویس دوباره پیش‌فرض خودش را بگیرد. هر محدودیتی را که تغییر داده چاپ می‌کند. محدودیتی که خودتان تغییر داده‌اید همان‌طور که گذاشته‌اید می‌ماند؛ وقتی کمتر از نصف مقداری باشد که `npm start` به آن می‌داد، `npm start` در هر راه‌اندازی این را می‌گوید.

سرویس Node.js که به بیش از محدودیتش نیاز داشته باشد، با `JavaScript heap out of memory` در لاگ‌هایش متوقف می‌شود و دوباره راه می‌افتد. اگر پیوسته دوباره راه‌اندازی شود، `npm run doctor` تنظیمی را که باید بالا ببرید نام می‌برد. ClickHouse پرس‌وجویی را که آن را از محدودیتش فراتر ببرد رد می‌کند، و Valkey پر نوشتن‌ها را رد می‌کند که فرستندگان تله‌متری دوباره امتحانشان می‌کنند. `probe-2` از `GLOBAL_PROBE_2_NODE_MAX_HEAP_MB` استفاده می‌کند که `npm start` آن را به خودتان می‌سپارد.

با هم‌پوشان مقیاس، `npm start` محدودیت‌ها را روی هر سروری، ۱۶ GB یا بیشتر هم، محاسبه می‌کند، و همراه آن‌ها هیپ‌های سرویس‌های `worker`، `critical-worker` و `telemetry-writer` این هم‌پوشان را. Valkey این هم‌پوشان، به‌جای `VALKEY_MAX_MEMORY`، `SCALE_VALKEY_MAX_MEMORY` را می‌گیرد، که اگر خالی باشد ۴ GB است، و PostgreSQL آن ۱ GB برای بافرهای مشترک. پس بقیه سهم‌های کوچک‌تری می‌گیرند، هیپ هر رونوشت جداگانه حساب می‌شود، و ClickHouse باقی‌ماندهٔ ۸۵٪ حافظه را می‌گیرد. هیچ هیپی بیش از ۸۰۹۶ MB نمی‌گیرد، که پیش‌فرض خود ایمیج‌هاست.

| تنظیم | چه چیزی را محدود می‌کند | سهم از حافظه | دست‌کم |
| --- | --- | --- | --- |
| `APP_NODE_MAX_HEAP_MB` | هیپ Node.js در `app`، بر حسب MB | ۱/۸ | ۱۵۳۶ MB |
| `WORKER_NODE_MAX_HEAP_MB` | هیپ Node.js در هر `worker`، بر حسب MB | ۱/۲۸ | ۵۱۲ MB |
| `CRITICAL_WORKER_NODE_MAX_HEAP_MB` | هیپ Node.js در هر `critical-worker`، بر حسب MB | ۱/۲۸ | ۵۱۲ MB |
| `TELEMETRY_WRITER_NODE_MAX_HEAP_MB` | هیپ Node.js در هر `telemetry-writer`، بر حسب MB | ۱/۴۰ | ۳۸۴ MB |
| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE` | ClickHouse، بر حسب بایت | باقی‌ماندهٔ ۸۵٪ | ۱۰۲۴ MB |
| `GLOBAL_PROBE_1_NODE_MAX_HEAP_MB` | هیپ Node.js در `probe-1`، بر حسب MB | ۱/۳۲ | ۳۸۴ MB |
| `GLOBAL_PROBE_1_MEMORY_LIMIT` | کل `probe-1`: فرایند Node.js آن و مرورگرهای اجراهای مصنوعی‌اش | ۱/۸ | ۲۰۴۸ MB |
| `INGRESS_NODE_MAX_HEAP_MB` | هیپ Node.js در `ingress`، بر حسب MB | ۱/۴۰ | ۳۸۴ MB |
| `GLOBAL_RUNNER_NODE_MAX_HEAP_MB` | هیپ Node.js در هر `global-runner`، بر حسب MB | ۱/۴۰ | ۳۸۴ MB |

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
| `worker` | پردازشگرهای اختصاصی صف BullMQ (`WORKER_REPLICAS`، پیش‌فرض `2`). | `DISABLE_QUEUE_WORKERS=true` را بگذارید تا `app` فقط API/UI/دریافت را پاسخ دهد. |
| `critical-worker` | کارگرهایی که فراخوانی آنکال و تشدیدها، نتیجه‌های پراب‌ها، ارزیابی‌های مانیتورهای تله‌متری و پیگیری‌های حوادث تازه را به‌تنهایی انجام می‌دهند، تا سیل تله‌متری نتواند سرعتشان را پایین بیاورد (`CRITICAL_WORKER_REPLICAS`، پیش‌فرض `2`). | `WORKER_QUEUES=-critical` را بگذارید تا `app` و `worker` آن صف‌ها را به آن‌ها بسپارند. |
| `telemetry-writer` | لایهٔ نویسندهٔ fan-in با اندازهٔ ثابت برای ClickHouse (`TELEMETRY_WRITER_REPLICAS`، پیش‌فرض `2`). | `TELEMETRY_WRITER_URL=http://telemetry-writer:3002` را بگذارید. |
| `pgbouncer` | استخر اتصال تراکنشی PgBouncer روی پورت داخلی `6432`. | `DATABASE_HOST=pgbouncer` و `DATABASE_PORT=6432` را بگذارید. |

تا وقتی `config.env` کاری را به لایه‌ای بسپارد که اجرا نمی‌شود، `npm start` پیش از اجرای هر چیزی متوقف می‌شود و می‌گوید چه چیزی اضافه کنید: `DISABLE_QUEUE_WORKERS=true` بدون سرویس `worker` صف‌ها را به هیچ‌کس نمی‌سپارد، پس هیچ اعلانی فرستاده نمی‌شود و هیچ کار زمان‌بندی‌شده‌ای اجرا نمی‌شود، و `WORKER_QUEUES=-critical` بدون سرویس `critical-worker` فراخوانی را به هیچ‌کس نمی‌سپارد. وقتی لایه‌ای روی سرور دیگری اجرا می‌شود، مانند کارگرهایی که Valkey همین سرور را به کار می‌برند، آن را در `config.env` نام ببرید، مانند `ONEUPTIME_TIERS_ON_OTHER_HOSTS=worker`.

کانتینرهای `worker` فقط کارگرهای صف را راه‌اندازی می‌کنند (`APP_ROLE=worker`) و کانتینرهای `telemetry-writer` فقط نقاط پایانی تله‌متری را (`APP_ROLE=telemetry-writer`): هیچ‌کدام API، رابط کاربری یا مستندات را ارائه نمی‌دهند و به OTLP روی gRPC یا MQTT گوش نمی‌دهند. برای اینکه یکی از آن‌ها API، رابط کاربری و مستندات را هم راه‌اندازی کند، `WORKER_APP_ROLE=all` یا `TELEMETRY_WRITER_APP_ROLE=all` را در `config.env` بگذارید. کانتینرهای `critical-worker` فقط کارگرهای صف‌های بحرانی را راه‌اندازی می‌کنند (`APP_ROLE=critical-worker`، `WORKER_QUEUES=critical`)، هر چه `WORKER_QUEUES` در `config.env` به بقیه بدهد.

با این هم‌پوشان، `npm start` محدودیت حافظهٔ هر سرویس را متناسب با سرور تعیین می‌کند، هیپ‌های `worker` و `telemetry-writer` هم، همان‌طور که بخش محدودیت‌های حافظه در بالا می‌گوید.

همچنین می‌توانید محدودیت‌های پایگاه‌های داده را مستقیماً در `config.env` با `POSTGRES_SHARED_BUFFERS`، `POSTGRES_EFFECTIVE_CACHE_SIZE`، `POSTGRES_MAX_CONNECTIONS`، `POSTGRES_WORK_MEM`، `POSTGRES_MAINTENANCE_WORK_MEM`، `POSTGRES_AUTOVACUUM_WORK_MEM`، `POSTGRES_AUTOVACUUM_MAX_WORKERS`، `CLICKHOUSE_MAX_CONCURRENT_QUERIES`، `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE_RATIO`، `CLICKHOUSE_MARK_CACHE_SIZE`، `CLICKHOUSE_INDEX_MARK_CACHE_SIZE` و حافظهٔ Valkey تنظیم دقیق کنید: زیر این هم‌پوشان، حافظهٔ Valkey همان `SCALE_VALKEY_MAX_MEMORY` است (اگر خالی باشد `4gb`)، نه `VALKEY_MAX_MEMORY`.

With the `pgbouncer` profile, PostgreSQL sees only the connections PgBouncer's pool opens: at most `PGBOUNCER_DEFAULT_POOL_SIZE` (200 by default), capped by `PGBOUNCER_MAX_DB_CONNECTIONS`. Once they are all in use, statements wait in PgBouncer and, after `PGBOUNCER_QUERY_WAIT_TIMEOUT` (30 seconds), are refused. **Health > Capacity** reads PgBouncer's pool: once a statement has waited a second in it, or statements wait at two reads a second apart, **PostgreSQL connections** is near its limit and the master admins get an email. A pool that is full with nothing waiting is healthy. Raise `PGBOUNCER_DEFAULT_POOL_SIZE` in `config.env`, within `PGBOUNCER_MAX_DB_CONNECTIONS` (450 by default) and `POSTGRES_MAX_CONNECTIONS` (500 by default), raising those too when it needs more, and run `npm start`. Or give PostgreSQL more CPU, so each statement holds its connection for less time.

برای اینکه هم‌پوشان و پروفایل‌هایش در `npm start` و `npm run update` روشن بمانند، آن‌ها را در `config.env` تنظیم کنید: `COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml`، و `COMPOSE_PROFILES` با پروفایل‌هایی که اجرا می‌کنید، مانند `worker,pgbouncer`. `config.example.env` همهٔ تنظیماتی را که این هم‌پوشان می‌خواند فهرست می‌کند.

To know whether a server needs the overlay, open **Admin Dashboard → OneUptime Health → Capacity**. Under **Capacity plan**, it holds the telemetry the server took over the last 30 days to the [starting tiers](/docs/installation/sizing#سطحهای-آغازین), and prints the `config.env` lines that run the `medium` profile's tiers, merged with the files and profiles `config.env` already names, then `npm start`.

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

## Run everyday operations

`./oneuptime`, in the folder OneUptime is installed in, runs the everyday operations of a Docker Compose installation. Each one acts on this installation's Compose project only: no command stops or removes the containers, images or volumes of anything else on the server.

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

`logs`, `ps`, `stop` and `restart` need only Docker, so they work on a server without Node.js or npm. The other commands run the same scripts as `npm start`, `npm run update` and the rest, with Node.js and without npm, except `upgrade`, which needs npm as `npm run upgrade` does. The npm scripts still work. Give `npm run logs` the service after `--`, as in `npm run logs -- app`: npm warns that `--services=app` will stop working. When `./oneuptime doctor` runs the doctor, its fixes name `./oneuptime` commands.

### Change the address, HTTPS or products

The installer asks for the address people open OneUptime at, how they connect over HTTPS and which products it runs, but only on a new server. `./oneuptime configure` asks the same questions on an installation you already have. Each question shows the current value from `config.env`, which you keep by pressing Enter. It changes only the settings you changed, then starts OneUptime with them. Docker Compose recreates only the containers whose settings changed.

```bash
./oneuptime configure
```

To give the answers without being asked, as in a script:

```bash
./oneuptime configure --host oneuptime.example.com --https letsencrypt --email ops@example.com --products everything
```

`--https` takes `http`, `letsencrypt` or `proxy` (your own reverse proxy). `--products` takes `everything`, `monitoring-and-status-pages` or `incident-response`. Add `--no-restart` to change `config.env` without starting OneUptime.

To read or change one setting, then start OneUptime with it:

```bash
./oneuptime config get HOST
./oneuptime config set SERVER_PRODUCTS monitoring-and-status-pages
./oneuptime start
```

`config set` says which services read the setting, which `./oneuptime start` recreates with it. It refuses a name that no part of OneUptime reads, and names the setting you probably meant.

### Start OneUptime when the server boots

```bash
./oneuptime enable-boot
```

This makes systemd start Docker when the server boots. Docker then starts OneUptime's containers again.

## به‌روزرسانی OneUptime

ابتدا پشتیبان بگیرید، سپس اجرا کنید:

```bash
git checkout release
npm run update
```

`npm run update` تنظیمات تازهٔ `config.example.env` را به `config.env` شما می‌افزاید (مقادیر خودتان می‌مانند)، ایمیج‌های تازه را می‌گیرد و OneUptime را دوباره راه‌اندازی می‌کند. مانند `npm start`، با **OneUptime is up!** تمام می‌شود.

تنظیمات تازه به انتهای `config.env` می‌روند، زیر خطی که نسخه را نام می‌برد، هر کدام با توضیحی از `config.example.env` که آن را شرح می‌دهد، و `npm run update` نام‌هایشان را چاپ می‌کند. تنظیمی که دیگر هیچ نسخه‌ای آن را نمی‌خواند همان‌جا که هست می‌ماند: `npm run update` آن را نام می‌برد تا بتوانید خطش را پاک کنید.

هنگام راه‌اندازی دوباره، Docker یک دقیقه به برنامه فرصت می‌دهد تا متوقف شود. برنامه از این زمان برای تمام کردن کارهای پس‌زمینه‌ای که در حال اجرا دارد و ذخیرهٔ داده‌هایی که نگه داشته استفاده می‌کند. کاری که نزدیک پایان آن دقیقه هنوز در حال اجرا باشد متوقف می‌شود و صف پس از چند دقیقه آن را دوباره شروع می‌کند.

مهاجرت‌های پایگاه دادهٔ نسخهٔ تازه هنگام شروع برنامه، پیش از آنکه پاسخ دهد، اجرا می‌شوند. بیشترشان چند ثانیه طول می‌کشند. مهاجرتی که روی یک جدول بزرگ ایندکس می‌سازد، یا منتظر یک قفل می‌ماند، ممکن است چندین دقیقه طول بکشد. Docker به برنامه ۲۰ دقیقه فرصت می‌دهد تا آماده شود، و وقتی آماده شد `ingress`، `probe-1` و `global-runner` را اجرا می‌کند. در این میان `npm run doctor` مهاجرتی را که اجرا می‌شود، همراه با آخرین خط‌های برنامه، نام می‌برد، و `/status/ready` برنامه با `503` پاسخ می‌دهد، همراه با نام آن مهاجرت و اینکه از کی اجرا می‌شود. بگذارید تمام شود: راه‌اندازی دوبارهٔ برنامه مهاجرت را برمی‌گرداند و اجرای بعدی آن را دوباره اجرا می‌کند. اگر مهاجرت‌ها بیش از ۲۰ دقیقه طول بکشند، `npm run update` با `dependency failed to start` متوقف می‌شود و doctor می‌گوید کدام هنوز در حال اجراست. وقتی تمام شد، `npm start` را اجرا کنید تا بقیه اجرا شوند.

پیش از گرفتن ایمیج‌ها، `npm run update` بررسی می‌کند که دیسکی که Docker ایمیج‌هایش را روی آن نگه می‌دارد برای ایمیج‌های تازه جا داشته باشد: تقریباً به اندازهٔ ایمیج‌های OneUptime که اکنون اجرا می‌شوند، و ۲ GB بیشتر برای پایگاه‌های داده. اگر جای کمتری باشد، پیش از هر تغییری متوقف می‌شود و می‌گوید چه مقدار باید آزاد کنید؛ `ONEUPTIME_SKIP_DISK_CHECK=true npm run update` با این حال به‌روزرسانی می‌کند. وقتی نسخهٔ تازه بالا آمد، ایمیج‌های نسخه‌های پیشین را که هیچ کانتینری از آن‌ها استفاده نمی‌کند حذف می‌کند تا دیسک با هر به‌روزرسانی پرتر نشود. فقط ایمیج‌های OneUptime و ایمیج‌هایی را که این نصب اجرا کرده است حذف می‌کند؛ هرگز ایمیجی را که کانتینری از آن استفاده می‌کند حذف نمی‌کند، و هرگز یک ولوم را. برای نگه داشتن آن‌ها، `npm run update -- --keep-old-images` را اجرا کنید یا `ONEUPTIME_KEEP_OLD_IMAGES=true` را در `config.env` بگذارید. `npm run cleanup` هر بار که اجرایش کنید آن‌ها را حذف می‌کند.

Before it changes anything, `npm run update` asks whether to run `npm run backup`. With the Enterprise Edition's backups set up and scheduled backups on, it has the app that runs back PostgreSQL up instead, when the new release has database migrations to run, and waits for that backup: when it fails, the update stops with its error and changes nothing. With `npm run backup` scheduled every night and nobody at the terminal to answer, as in a cron job, it runs `npm run backup` first, unless the new release has no migration to run. `ONEUPTIME_SKIP_BACKUP=true npm run update` takes no backup at all, and `SKIP_PRE_UPGRADE_BACKUP=true npm run update` none of the Enterprise Edition's.

`npm run upgrade` does all of this, and more: it stops before it changes anything when `npm run doctor` finds something to fix, applies the new release's migrations while the release that runs still serves, so status pages keep answering, and says afterwards what came and what went. See [Upgrade with one command](/docs/installation/upgrading#upgrade-with-one-command).

رفتن به یک نسخهٔ اصلی تازه (برای نمونه از ۱۳ به ۱۴) ممکن است کار بیشتری بخواهد: پیش از شروع، [ارتقای OneUptime](/docs/installation/upgrading) را بخوانید.

`APP_TAG=release` در `config.env` همیشه تازه‌ترین نسخهٔ Community Edition را می‌گیرد. برای ماندن روی یک نسخه، `APP_TAG` را روی شمارهٔ آن بگذارید، مانند `14.0.22`. برای Enterprise Edition، برچسب‌ها `enterprise-release` و `enterprise-14.0.22` هستند.

To follow the stable channel instead, set `APP_TAG=stable` (`enterprise-stable` for the Enterprise Edition) and run `npm run update`: this folder then follows the `stable` branch, which holds the newest release that has been out for a week with no fix release. [Release channels](/docs/installation/upgrading#release-channels) says more.

برای رفتن به یک نسخه و ماندن روی آن، `ONEUPTIME_UPDATE_TO=18.3.0 npm run update` را اجرا کنید: فایل‌های آن نسخه را می‌گیرد و `APP_TAG` را روی آن می‌گذارد، تا ایمیج‌های آن نسخه با فایل‌های خود همان نسخه اجرا شوند. اگر به‌روزرسانی از یک نسخهٔ اصلی بگذرد، `npm run update` پیش از تغییر دادن هر چیزی متوقف می‌شود و این فرمان را برای هر نسخهٔ اصلی به ترتیب چاپ می‌کند.

On a server with no internet access, `npm run update` takes the release from a bundle that `air-gap.sh` saved on a machine that reaches GitHub and Docker Hub: `ONEUPTIME_UPDATE_BUNDLE=/path/to/oneuptime-air-gap-14.0.103 npm run update` checks it, loads its images and moves the files to it, with no `docker compose pull`. When `npm run update` cannot reach GitHub and has no bundle, it says so and changes nothing. `IMAGE_REGISTRY` in `config.env` pulls every image from your own registry instead of Docker Hub. See [Docker Compose without internet access](/docs/installation/air-gapped#docker-compose).

تنظیمی که هنوز روی پیش‌فرضی است که نسخه‌ای بعدی عمداً تغییرش داده، مقدار انتخابی شما نیست: `npm run update` پیش‌فرض تازه را تنظیم می‌کند، یا جایی که پیش‌فرض تازه رفتار OneUptime را تغییر می‌دهد، می‌گوید چه چیزی تغییر کرد، همان‌طور که [تنظیماتی که پیش‌فرضشان تغییر کرد](/docs/installation/upgrading#تنظیماتی-که-پیشفرضشان-تغییر-کرد) فهرست می‌کند. `ONEUPTIME_KEEP_OLD_DEFAULTS` در `config.env` تنظیماتی را که نام می‌برد نگه می‌دارد.

Before it backs anything up or pulls an image, `npm run update` lists the breaking changes between the release that runs and the one it moves to, with the title each release's notes give them, and at a terminal asks whether to go on, as [Breaking changes between releases](/docs/installation/upgrading#breaking-changes-between-releases) says.

### Move PostgreSQL to a newer major version

A new install runs PostgreSQL 17: `npm start` sets `POSTGRES_VERSION=17` in `config.env` before PostgreSQL first starts. An install whose `config.env` has no `POSTGRES_VERSION`, as every install made before it, runs PostgreSQL 15, which reaches its end of life on 11 November 2027: OneUptime Health warns from six months before that day. PostgreSQL does not start on data another major version made, so a new image is not enough: the data moves with a dump and a restore, which `npm run upgrade-postgres` does. Back up first, then run it in the `oneuptime` folder:

```bash
npm run backup
npm run upgrade-postgres
```

It stops OneUptime, dumps the database with PostgreSQL 15 into the backups folder, starts PostgreSQL 17 on a new volume, `oneuptime_postgres-17`, restores the dump into it and counts the rows of every table on both sides. When they match, it sets `POSTGRES_VERSION=17` and `POSTGRES_VOLUME=postgres-17` in `config.env` and starts OneUptime on PostgreSQL 17. When a step fails, it removes the new volume and starts OneUptime again on PostgreSQL 15 and the `oneuptime_postgres` volume, which hold your data as they did.

- OneUptime is down while it runs, for as long as the dump and the restore take.
- The disk needs room for the dump and for a second copy of the database.
- On a server with no way to Docker Hub, load the `postgres:17` image with `docker load` first.
- With a PostgreSQL of your own (`DATABASE_HOST`), it changes nothing: upgrade yours as its provider describes.
- The standalone quickstart has no `npm run upgrade-postgres`: `compose.quickstart.yml` runs PostgreSQL 15.

The `oneuptime_postgres` volume and the dump stay. Once OneUptime works on PostgreSQL 17, remove the volume with `docker volume rm oneuptime_postgres`. After the move, going back to a release from before `POSTGRES_VERSION`, with `npm run rollback` or `ONEUPTIME_UPDATE_TO`, stops with nothing changed: that release would start PostgreSQL 15 on the old volume, without what was written since.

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

After `npm run upgrade-postgres`, PostgreSQL's data is in the `oneuptime_postgres-17` volume, and `oneuptime_postgres` keeps the data from before the move until you remove it.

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

مانند `npm run update`، مهاجرت‌های پایگاه دادهٔ نسخهٔ تازه هنگام شروع برنامه اجرا می‌شوند: `up -d` تا ۲۰ دقیقه منتظر آن‌ها می‌ماند، و وقتی برنامه آماده شد `ingress`، `probe-1` و `global-runner` را اجرا می‌کند. اگر با `dependency failed to start` متوقف شد در حالی که `docker compose -f compose.quickstart.yml logs app` هنوز `Still applying` می‌گوید، بگذارید مهاجرت تمام شود، سپس `docker compose -f compose.quickstart.yml up -d` را دوباره اجرا کنید.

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

این فرمان آنچه را درست نیست فهرست می‌کند، مهم‌ترین اول، هر خط با راه‌حل دقیق، و با **Everything looks right.** یا شمار مواردی که باید درست شوند تمام می‌شود. هر کانتینر را بررسی می‌کند و آخرین خط‌های لاگ هر کانتینری را که اجرا نمی‌شود نشان می‌دهد، و همچنین `config.env`، اینکه `HOST` به این سرور می‌رسد و پراکسیِ جلوی آن نام میزبان و `X-Forwarded-Proto` را منتقل می‌کند، گواهی را وقتی `PROVISION_SSL` روشن است، و فضای آزاد دیسک را بررسی می‌کند. از خود OneUptime هم می‌پرسد دربارهٔ خودش چه می‌بیند: PostgreSQL، ClickHouse و Valkey، مهاجرت‌ها، صف‌ها، تله‌متری‌ای که پذیرفت و سپس از دست داد و زمان‌هایی از روز گذشته که دریافت نمی‌کرد، تله‌متری‌ای که اکنون رد می‌کند چون بیش از اندازه در صفش منتظر است، اینکه ساعت‌های PostgreSQL، ClickHouse و Valkey با ساعت خودش هم‌خوان‌اند یا نه، نسخه، و گام‌های راه‌اندازی سرور، مانند ایمیل و پراب‌ها. بررسی‌ای از OneUptime که نتوانست اجرا شود هرگز موفق شمرده نمی‌شود: بررسی‌ای که خواندن خودش شکست خورد، مانند پرس‌وجویی که مهلتش تمام شد، با ! و دلیلش علامت می‌خورد، و تا وقتی یکی از آن‌ها نتوانسته اجرا شود، doctor به‌جای **Everything looks right.** با شمار بررسی‌های سرور که چیزی پیدا نکردند و شمار آن‌هایی که نتوانستند اجرا شوند تمام می‌شود. هر یک از این بررسی‌ها چند ثانیه فرصت دارد، تا OneUptime در ۱۰ ثانیه‌ای که doctor منتظر می‌ماند پاسخ دهد: پایگاه داده‌ای که اتصال می‌پذیرد اما به‌موقع پاسخ نمی‌دهد با ✗ به‌عنوان بیش از حد کند علامت می‌خورد، و بررسی‌ای که مهلتش تمام شد با ! به‌عنوان بررسی‌ای که نتوانست اجرا شود. وقتی OneUptime اصلاً به doctor پاسخ ندهد، مانند وقتی یک پایگاه داده گیر کرده است، این هم با ✗ علامت می‌خورد، همراه با فرمانی که لاگ برنامه را نشان می‌دهد. خط‌هایی که با • علامت خورده‌اند دانستنی‌اند، نه خطا، و شمرده نمی‌شوند: اینکه کدام محصولات روی این سرور خاموش‌اند و این کجا تعیین شده است، و بررسی‌هایی که نتوانستند اجرا شوند چون پایگاه داده‌ای که لازم دارند پاسخ نمی‌دهد. نامی در `SERVER_PRODUCTS` که OneUptime نمی‌شناسد با ! علامت می‌خورد تا نگاهی به آن بیندازید. `npm start` هم با همین بررسی‌ها تمام می‌شود و فقط مواردی را که رسیدگی می‌خواهند می‌گوید. doctor همچنین وقتی Docker هنگام بوت اجرا نمی‌شود هشدار می‌دهد، چون در آن صورت OneUptime پس از راه‌اندازی دوبارهٔ سرور برنمی‌گردد، و سروری را که در آن نمی‌تواند این را تشخیص دهد با • علامت می‌زند.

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

In a script, `npm run doctor -- --fix --yes` makes them all without asking. `--fix` never changes `DATABASE_PASSWORD`, `ENCRYPTION_SECRET`, `ONEUPTIME_SECRET`, `HOST`, `PROVISION_SSL` or `SERVER_PRODUCTS`, never removes a volume or any data, never runs, skips or undoes a migration, never moves OneUptime to an older version, and never switches to or from the low-RAM profile. For those it says what to do.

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

It prints nothing when all is well, and otherwise what needs attention, worst first, each with its fix. `--fix` does not run with `--json` or `--quiet`, as it asks before each fix, nor does `--bundle`, whose archive holds the report they do not print. On Kubernetes, `diagnose.sh --json` and `diagnose.sh --quiet` do the same, and on the standalone quickstart its doctor does, with `-T` so Docker Compose gives it no terminal: `docker compose -f compose.quickstart.yml run --rm -T doctor --json`.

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

درخواست‌ها هیچ سرآیند رازی ندارند، پس مانیتور را در پروژه‌ای بسازید که [در هر درخواست راز را الزامی نمی‌کند](/docs/monitor/incoming-request-monitor#الزامی-کردن-راز-در-هر-درخواست): در پروژه‌ای که الزامی می‌کند، پاسخ آن‌ها `401` است.

### نشانی آن را بررسی کنید

`https://<HOST>/status/health` تا وقتی چیزی در **سلامت OneUptime** نیاز به درست شدن ندارد `200` پاسخ می‌دهد، و `503` وقتی چیزی نیاز دارد، یا وقتی OneUptime نمی‌تواند تشخیص دهد. به ورود نیازی ندارد، پس چیزی بیش از `ok`، `degraded` یا `unknown` نمی‌گوید. یک مانیتور HTTP را به آن نشانه بروید. برای پایش هر بخش جداگانه:

| نشانی | پاسخ `200` تا وقتی که |
| --- | --- |
| `/status/health` | چیزی در **سلامت OneUptime** نیاز به درست شدن ندارد. |
| `/status/ready` | برنامه آماده است و به PostgreSQL و Valkey دسترسی دارد. |
| `/status/database` | PostgreSQL پاسخ می‌دهد. |
| `/status/global-cache` | Valkey پاسخ می‌دهد. |
| `/status/analytics-database` | ClickHouse پاسخ می‌دهد. |

یک نشانی فقط تا وقتی پاسخ می‌دهد که سرور پاسخ دهد: وقتی کل سرور از کار افتاده باشد، فقط سکوت ضربان این را می‌گوید. از هر دو استفاده کنید.

کارهای پس‌زمینهٔ OneUptime هر ۵ دقیقه آنچه را از خودش می‌بیند بررسی می‌کنند، و یافته‌هایشان را ۹۰ روز نگه می‌دارند. **سلامت OneUptime** آخرین بررسی را نشان می‌دهد، همراه با اینکه هر مشکل از کی وجود داشته و چه چیزی در ۲۴ ساعت گذشته برطرف شده است، و صفحهٔ تاریخچهٔ آن ۳۰ روز گذشته را نشان می‌دهد: هر مشکل کی شروع شد، کی برطرف شد، و سهم بررسی‌های هر روز که چیزی برای درست کردن پیدا نکردند. تاریخچه همچنین نشان می‌دهد چه چیزی روی سرور تغییر کرد: هر فرایند `app` یا `worker` که اجرا شد، همراه با نسخه‌ای که اجرا می‌کند، هر تغییر نسخه، هر اجرای مهاجرت، و هر ذخیرهٔ تنظیمات سرور، با نام تنظیمات و کسی که آن‌ها را ذخیره کرد، و هرگز مقدارهایشان. مشکلی که تا ۲ ساعت پس از یک تغییر نسخه، یک تغییر تنظیمات یا یک اجرای مهاجرت شروع شده باشد، همراه با آن نشان داده می‌شود. اگر آخرین بررسی بیش از ۱۵ دقیقه پیش انجام شده باشد، هر دو صفحه این را می‌گویند: بررسی کنید که سرویس `app`، یا سرویس `worker` هم‌پوشان مقیاس، در حال اجرا باشد. بررسی دوباره در صفحه، `npm run doctor` و `diagnose.sh` همیشه بی‌درنگ بررسی می‌کنند.

برنامه هنگام شروع، به‌جای راه‌اندازی دوباره، منتظر PostgreSQL، Valkey و ClickHouse می‌ماند تا هر کدام پاسخ دهد. هر بار که دوباره تلاش می‌کند، در لاگ خود می‌نویسد منتظر کدام است، چرا، و چه چیزی را باید بررسی کنید. doctor همان علت را نشان می‌دهد:

```text
Waiting for Valkey at valkey:6379: authentication failed (WRONGPASS). Check VALKEY_PASSWORD in config.env (Helm: valkey.auth.password, or externalValkey.password or its existingSecret). Trying again in 20 s.
```

آنچه را این خط نام می‌برد درست کنید، سپس `npm start` را اجرا کنید. اگر می‌خواهید برنامه به‌جای آن پس از مدتی متوقف شود، `DATASTORE_BOOT_WAIT_TIMEOUT_MS` را در `config.env` برابر آن مدت به میلی‌ثانیه قرار دهید.

خطایی که کد برنامه آن را نمی‌گیرد، برنامه را متوقف می‌کند و Docker دوباره آن را اجرا می‌کند: برنامه نمی‌تواند بداند خطا چه چیزی را نیمه‌کاره گذاشته است. برنامه پیش از توقف تا ۱۰ ثانیه وقت می‌گذارد تا هر چه را می‌تواند تمام کند. سپس در لاگ آن خطی هست که با `Uncaught exception` شروع می‌شود و می‌گوید خطا در کجای کد رخ داده است. `npm run doctor -- --logs` آن را نشان می‌دهد. اگر می‌خواهید برنامه پس از چنین خطایی به‌جای آن به کار خود ادامه دهد، `EXIT_ON_UNCAUGHT_EXCEPTION=false` را در `config.env` قرار دهید.

## عیب‌یابی

با `npm run doctor` شروع کنید: بیشتر مشکلات زیر را همراه با راه‌حلشان نام می‌برد.

When you ask for help, in a GitHub issue or at [oneuptime.com/support](https://oneuptime.com/support), attach the one archive `npm run doctor -- --bundle` writes in the `oneuptime` folder, `oneuptime-support-<host>-<UTC time>.tar.gz`. It holds what the doctor says, `docker compose ps`, each container's state from `docker inspect`, the last 1,000 lines of each service's log, `config.env` with each secret's value replaced by `[redacted]`, and the versions of OneUptime, Docker and the images; when OneUptime answers, its own support bundle and checks too. It is written while OneUptime is down as well, only you can read it, and it is sent nowhere: you attach it yourself. The logs can still name your users and what they monitor, so read it before you share it.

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

:::details OneUptime Health says PostgreSQL queries wait for a lock
**OneUptime Health** counts the queries that have waited more than 30 seconds for a lock, and names the session holding it: its process ID, application, user, address and state, such as `pid 4123 (psql, postgres@10.0.0.5, idle in transaction)`. Five such waits are something to fix, and one that has waited more than 5 minutes is worth a look. A wait for one of OneUptime's own advisory locks never counts: a replica waits for one while another runs the migrations, and writes held to a project's limits take turns on purpose.

The usual cause is a session left in a transaction, such as a `psql` left open after `BEGIN`. End it with the process ID the finding names. Its open transaction is rolled back:

```bash
echo "SELECT pg_terminate_backend(4123);" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

Never end a session that runs a migration: the finding says when the session holding the lock runs one of OneUptime's, and the queries carry on once it is done.
:::

:::details OneUptime Health says a PostgreSQL transaction has been open for hours
OneUptime's own sessions cannot hold a transaction open for long. Another client of its database can: a `psql` left open after `BEGIN`, a long `pg_dump`, a reporting tool, a prepared transaction nobody committed, or a replication slot whose standby or consumer fell behind. Vacuum cannot remove a row such a transaction may still see, so tables and their indexes grow and queries slow down.

**OneUptime Health** names what has held a transaction open for more than an hour: the session, with its process ID, application, user, address and state; the prepared transaction, with its gid; or the replication slot. Past 6 hours, or once it holds vacuum back by more than 100 million transaction IDs, it is something to fix. A backup or a restore, such as `npm run backup`'s `pg_dump`, is said to be one: let it finish unless it is stuck. Never end a session that runs a OneUptime migration.

End a session with the process ID the finding names. Its open transaction is rolled back:

```bash
echo "SELECT pg_terminate_backend(4123);" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

OneUptime Health also names a table with more than a million dead rows, over a fifth of its live rows, that vacuum has not cleaned for a day. Once nothing holds vacuum back, vacuum the table the finding names:

```bash
echo 'VACUUM (VERBOSE, ANALYZE) public."MonitorProbe";' | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

If it happens again, check that autovacuum is on, for PostgreSQL and for that table.
:::

:::details OneUptime Health says PostgreSQL, ClickHouse or Valkey does not answer
**OneUptime Health** says why, with the first line of the error: the connection was refused, the host name does not resolve, TLS failed, authentication failed, the database does not exist, the datastore has all the clients it allows, it is still starting, or it cannot write to its disk. The fix names the settings in `config.env` to change, such as `DATABASE_PASSWORD` for a wrong PostgreSQL password, then `npm start`. A password or a connection string in the error is never shown.

PostgreSQL can answer while OneUptime's queries fail: every connection of OneUptime's own pool is held, by slow or blocked queries, so each query waits for one and fails. OneUptime Health then opens one connection of its own, outside the pool, and says the pool is full while PostgreSQL answers. Its PostgreSQL lock waits and long transactions name the sessions in the way: end those first. A pool that was full as the check began and as it ended, with queries waiting, is worth a look even while its queries still get through.

Each container's pool holds `DATABASE_MAX_OPEN_CONNECTIONS` connections, 50 by default. If OneUptime needs more, raise it in `config.env` within PostgreSQL's `max_connections` (`POSTGRES_MAX_CONNECTIONS`, 500 by default), with room for every container's pool, then run `npm start`.
:::

:::details PostgreSQL's disk is filling up
The bundled PostgreSQL keeps its data in the `postgres` volume, on the server's own disk, which the ClickHouse disk check already watches. When PostgreSQL has a disk of its own, set `POSTGRES_VOLUME_SIZE_BYTES` in `config.env` to its size (`500G`, `500Gi`, or bytes) and run `npm start`: **OneUptime Health** then says how full it is, counting every database and the WAL, worth a look from 80% used and something to fix from 90%, and **Health > Capacity** emails the master admins too. Set it again when you grow the disk.

A replication slot that nothing uses - a standby that was removed, a backup or change-data-capture tool that stopped - keeps every WAL segment since it was last used. OneUptime Health names one that keeps more than 1 GB, with the command that drops it. Drop it only when nothing needs it any more:

```bash
echo "SELECT pg_drop_replication_slot('old_standby');" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

When PostgreSQL refuses a write because its disk is full, OneUptime Health says so for 10 minutes after the last one, whether or not the size is set, and, once PostgreSQL no longer answers, says that its disk stopped it.
:::

:::details خط‌های DEBUG یک سرویس را لازم دارید
در داشبورد مدیریت، **سلامت OneUptime ← لاگ‌های عیب‌یابی** را باز کنید و سطح لاگ یک سرویس را بالا ببرید: برنامه، کارگر (و کارگرهای بحرانی همراه آن)، نویسندهٔ تله‌متری، پراب‌های سراسری یا Runner سراسری. یک سطح و مدت آن را انتخاب کنید: ۱۵ دقیقه، ۱ ساعت یا ۴ ساعت. چیزی دوباره راه‌اندازی نمی‌شود، پس آنچه اشکال‌زدایی می‌کنید همان‌طور که هست می‌ماند. برنامه، کارگر و نویسندهٔ تله‌متری ظرف ۱۰ ثانیه در آن سطح لاگ می‌نویسند؛ پراب‌های همراه و Runner سراسری از اعلام حضور بعدی‌شان، ظرف یک دقیقه. هر کدام وقتی زمانش تمام شود، یا وقتی **بازگشت به LOG_LEVEL همین حالا** را انتخاب کنید، خودبه‌خود به `LOG_LEVEL` برمی‌گردد. **لاگ‌های نمونه** ثبت می‌کند چه کسی کدام سطح را بالا برد، و کی برگشت. خط‌های DEBUG ممکن است دادهٔ حساس داشته باشند، پس سطح را فقط تا وقتی لازم دارید بالا نگه دارید.

برای نگه داشتن یک سرویس در سطحی مخصوص خودش، متغیر آن را در `config.env` تنظیم کنید و `npm start` را اجرا کنید: `APP_LOG_LEVEL`، `GLOBAL_PROBE_1_LOG_LEVEL`، `GLOBAL_PROBE_2_LOG_LEVEL` یا `GLOBAL_RUNNER_LOG_LEVEL`، و با `docker-compose.scale.yml`، `WORKER_LOG_LEVEL`، `CRITICAL_WORKER_LOG_LEVEL` و `TELEMETRY_WRITER_LOG_LEVEL`. اگر خالی باشد، هر کدام از `LOG_LEVEL` پیروی می‌کند.
:::

:::details پیام خطا یک شناسه می‌دهد
شناسه، مانند `1a2b3c4d`، آغاز شناسهٔ درخواستی است که شکست خورد، و پاسخ OneUptime به آن درخواست، شناسهٔ کامل درخواست را در سرآیند `X-Request-Id` خود می‌آورد. ingress و برنامه هر دو شناسهٔ درخواست را روی خط‌های خود از آن درخواست می‌نویسند: ingress در پایان خط دسترسی‌اش، به‌صورت `req=` و سپس شناسهٔ درخواست، و برنامه پس از زمان و سطح هر خطی که هنگام پاسخ دادن می‌نویسد، به‌صورت `[ref 1a2b3c4d]`. برنامه خطا را همراه با پشتهٔ آن، روی خطی جداگانه که شناسه را نام می‌برد می‌نویسد، پس جستجوی شناسه در هر دو لاگ نشان می‌دهد چه چیزی و کجا شکست خورد:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app ingress | grep -i -A 20 1a2b3c4d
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
