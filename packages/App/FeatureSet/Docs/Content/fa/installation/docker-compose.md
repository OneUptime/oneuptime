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
| `postgres` | `postgres:15` | پیکربندی و وضعیت: مانیتورها، رخدادها، کاربران. در ولوم `postgres` ذخیره می‌شود. |
| `clickhouse` | `clickhouse/clickhouse-server:26.7.38.18` | تله‌متری: لاگ‌ها، متریک‌ها، تریس‌ها و استثناها. در ولوم `clickhouse` ذخیره می‌شود. |
| `valkey` | `valkey/valkey:9.1-alpine` | حافظهٔ نهان و صف‌ها. چیزی روی دیسک نگه نمی‌دارد، مگر اینکه `VALKEY_APPEND_ONLY=yes` را تنظیم کنید؛ آن‌گاه کارهای در صف و تله‌متری پذیرفته‌شده را در ولوم `valkey` پس از راه‌اندازی دوباره نگه می‌دارد. |

> [!NOTE]
> سرویس `valkey` برنامهٔ [Valkey](https://valkey.io) را اجرا می‌کند که انشعابی با پروانهٔ BSD از Redis 7.2 است و با تنظیمات `VALKEY_*` در `config.env` پیکربندی می‌شود. هر سروری که پروتکل Redis را پشتیبانی کند کار می‌کند — اگر ترجیح می‌دهید، `VALKEY_HOST` را به یک Redis مدیریت‌شده نشانه بروید. نام این تنظیمات تا نسخهٔ 13.0.0 `REDIS_*` بود؛ نام‌های قدیمی هنوز خوانده می‌شوند، کانتینر هنوز به نام میزبان `redis` پاسخ می‌دهد و `npm run update` آن‌ها را بازنویسی نمی‌کند، پس یک `config.env` قدیمی‌تر به هیچ ویرایشی نیاز ندارد.

برای محیط عملیاتی در مقیاس بزرگ، یا وقتی به دسترس‌پذیری بالا نیاز دارید، به‌جای آن از [چارت Helm](https://artifacthub.io/packages/helm/oneuptime/oneuptime) روی Kubernetes استفاده کنید: Docker Compose از هر سرویس فقط یک نسخه را روی یک سرور اجرا می‌کند. See [Move OneUptime](/docs/installation/move) to carry an installation over, with its data and its keys.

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

Docker keeps OneUptime's databases under its data root, `/var/lib/docker`, on the system disk unless you move it. When the server's large disk is another one, see [Put OneUptime's data on its own disk](#put-oneuptimes-data-on-its-own-disk) before the first start.

به این‌ها هم نیاز دارید:

- **Docker** همراه افزونهٔ **Docker Compose v2** (فرمان `docker compose`).
- **Git**، برای دریافت OneUptime.
- **Node.js و npm**، که اسکریپت‌های `npm start` و `npm run update` را اجرا می‌کنند که Docker Compose را در بر می‌گیرند.
- **پورت‌های آزاد ۸۰ و ۴۴۳** روی سرور. جدول زیر همهٔ پورت‌هایی را که OneUptime روی میزبان استفاده می‌کند فهرست می‌کند.

| پورت میزبان | استفاده‌کننده | تنظیم | کاربرد |
| --- | --- | --- | --- |
| ۸۰ | `ingress` | `ONEUPTIME_HTTP_PORT` | داشبورد، API، دریافت تله‌متری و اعتبارسنجی Let's Encrypt. |
| ۴۴۳ | `ingress` | `STATUS_PAGE_HTTPS_PORT` | HTTPS برای نمونهٔ شما وقتی OneUptime گواهی را مدیریت می‌کند، و برای صفحه‌های وضعیت و داشبوردهای روی دامنه‌های سفارشی. |
| ۵۴۰۰ | `postgres` | `DATABASE_PUBLISHED_PORT` | به `npm run backup` و `restore.sh` اجازه می‌دهد از خود سرور به PostgreSQL برسند. این پورت فقط روی `127.0.0.1` منتشر شده است. |
| ۳۸۷۴ | `probe-1` | `GLOBAL_PROBE_1_PORT` | سرور خود پراب. هیچ چیز بیرون از سرور به آن نیاز ندارد. |

یک [ویدیوی گام‌به‌گام](https://youtu.be/j1SWmMW2oL4) از نصب هم وجود دارد.

## نصب OneUptime

روی یک سرور تازهٔ Ubuntu، Debian یا مبتنی بر RHEL، یک فرمان می‌تواند گام‌های زیر را برایتان انجام دهد. این فرمان Docker، Git و Node.js را اگر نباشند نصب می‌کند، شاخهٔ release را در پوشهٔ `oneuptime` کلون می‌کند، نشانی‌ای را که دیگران به کار خواهند برد می‌پرسد و `npm start` را اجرا می‌کند:

```bash
curl -fsSL https://oneuptime.com/install.sh | bash
```

همچنین ایمیل و گذرواژهٔ حساب مدیر و سرور ایمیل شما را می‌پرسد؛ از هر کدام می‌توانید با Enter بگذرید. وقتی OneUptime بالا آمد، `npm run finish-setup` را اجرا می‌کند. این فرمان حساب مدیر، HTTPS، ایمیل (با یک ایمیل آزمایشی به مدیر)، پراب و پشتیبان‌ها را بررسی می‌کند و چند دقیقه برای آنچه خودبه‌خود می‌رسد، مانند گواهی Let's Encrypt، صبر می‌کند. در پایان یک خلاصه می‌آورد که برای هر موردی که هنوز انجام نشده می‌گوید چه باید کرد. برای بررسی دوباره، `npm run finish-setup` را در پوشهٔ `oneuptime` اجرا کنید.

برای نصب بدون پرسش، مثلاً از cloud-init، پاسخ‌ها را به‌صورت متغیرهای محیطی بدهید. توضیحات بالای اسکریپت نصب همهٔ آن‌ها را فهرست می‌کند. این فرمان HTTPS با Let's Encrypt، حساب مدیر و ایمیل را راه‌اندازی می‌کند و ثبت‌نام را خاموش می‌کند:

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

On a server with systemd, the installer also has Docker start at every boot (`systemctl enable docker`), so OneUptime comes back after a reboot.

OneUptime را در محیط تولید این‌گونه اجرا کنید: نصب‌کننده [نصب کامل از مخزن](#نصب-کامل-از-مخزن) را که در ادامه آمده راه می‌اندازد و `npm run update`، `npm run backup`، `npm run restore` و `npm run doctor` آن را در حال کار نگه می‌دارند. [شروع سریع مستقل](#شروع-سریع-مستقل-بدون-کلون-بدون-nodejs) برای امتحان کردن OneUptime است.

### شروع سریع مستقل (بدون کلون، بدون Node.js)

شروع سریع، OneUptime را از یک فایل اجرا می‌کند تا آن را امتحان کنید: برای سروری که به آن تکیه می‌کنید، از نصب‌کنندهٔ بالا استفاده کنید. شروع سریع هیچ‌یک از ابزارهای نصب کامل را ندارد:

- `npm run update`، که تنظیمات تازه را اضافه می‌کند، پیش‌فرض‌های تغییرکرده را اعمال می‌کند و پیش از آنکه به‌روزرسانی از یک نسخهٔ اصلی بگذرد می‌ایستد: به‌جای آن [به‌روزرسانی شروع سریع](#بهروزرسانی-شروع-سریع) فایل را دوباره دانلود می‌کند.
- `npm run backup` و `npm run restore`، و آنچه راه‌اندازی سرور در Admin Dashboard از پشتیبان‌های آن‌ها نشان می‌دهد: به‌جای آن [پشتیبان‌گیری از شروع سریع](#پشتیبانگیری-از-شروع-سریع) این کار را دستی انجام می‌دهد.
- `npm run doctor`، و بررسی‌هایی که `npm start` پیش و پس از راه‌اندازی OneUptime انجام می‌دهد.
- محدودیت‌های حافظه متناسب با سرور: با حافظهٔ کمتر از ۱۶ GB، همان‌طور که سرآیند فایل نشان می‌دهد، خودتان آن‌ها را در `.env` تنظیم کنید.
- لایه‌های low-RAM و scale، ClamAV همراه، و فایل append-only مربوط به Valkey (`VALKEY_APPEND_ONLY`).

اگر از قبل Docker را با افزونهٔ Compose v2 دارید و می‌خواهید OneUptime را بدون کلون کردن مخزن یا نصب Node.js روی میزبان اجرا کنید، فایل مستقل `compose.quickstart.yml` را همراه با پروفایل seccomp مربوط به probe در کنارش دریافت کنید و در همان پوشه اجرا کنید:

```bash
curl -fsSLO https://oneuptime.com/compose.quickstart.yml -O https://oneuptime.com/compose.quickstart.seccomp.json
docker compose -f compose.quickstart.yml up -d
```

در نخستین اجرا، `init-secrets` رازهای تصادفی ۲۵۶ بیتی را در ولوم‌های ماندگار Docker می‌سازد تا در راه‌اندازی‌های بعدی خودکار دوباره به کار بروند و پیکربندی ClickHouse مستقیماً در فایل Compose تعبیه شده است. probe مرورگرهای مانیتورهای مصنوعی شما را مانند نصب کامل، محدودشده اجرا می‌کند و پروفایل seccomp آن در `compose.quickstart.seccomp.json` است: آن را در همان پوشه نگه دارید، وگرنه اجرا پیش از آنکه چیزی را تغییر دهد متوقف می‌شود.

برای تنظیم `HOST` دلخواه، HTTPS، پورت‌ها، ایمیل یا رازهای خودتان، یک فایل استاندارد `.env` کنار `compose.quickstart.yml` بگذارید و دوباره `docker compose -f compose.quickstart.yml up -d` را اجرا کنید. هر تنظیمی که [`config.example.env`](https://github.com/OneUptime/oneuptime/blob/release/config.example.env) برای برنامه، ingress، probe و runner دارد آنجا کار می‌کند، با همان پیش‌فرضی که در نصب کامل دارد. مقداری را که `$` یا `#` دارد در علامت نقل‌قول تکی بگذارید، مانند `GLOBAL_EMAIL_SMTP_PASSWORD='p@ss$word #1'`: بدون آن‌ها، Compose علامت `$` را آغاز یک متغیر و `#` را آغاز یک توضیح می‌خواند.

Then create the admin account with the sign-up link the app writes to its log once it is up: only that link, which holds the server's setup token, can create the first account. This finds it:

```bash
docker compose -f compose.quickstart.yml logs app | grep "Create the admin account at"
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

Open the sign-up link `npm start` prints after **OneUptime is up!**, such as `http://localhost/accounts/register?setup=...`, and sign up. نخستین حساب یک نمونهٔ تازه، مدیر اصلی آن می‌شود و می‌تواند Admin Dashboard را در `/admin` باز کند. Only a link that holds the server's setup token, `ONEUPTIME_SETUP_TOKEN` in `config.env`, can create that account: a sign-up without it is refused, so nobody who finds your server first can make themselves its admin. `npm run status-check` prints the link again. Once the server has an account, the token is not used.

To create the account without a browser, set `ONEUPTIME_FIRST_ADMIN_EMAIL` and `ONEUPTIME_FIRST_ADMIN_PASSWORD` (15 to 100 characters) in `config.env` before the first start: OneUptime creates the account as it starts, and you can then delete the password from `config.env`. The installer at `https://oneuptime.com/install.sh` asks for them.

هر کسی که به این صفحه دسترسی داشته باشد می‌تواند پس از شما ثبت‌نام کند. برای جلوگیری از آن، Admin Dashboard را باز کنید، به **تنظیمات** > **احراز هویت** بروید و **اجازه ثبت‌نام** را خاموش کنید. کسانی که به یک پروژه دعوت می‌کنید همچنان می‌توانند حساب خود را بسازند. To have sign-up off from the first start, set `DISABLE_SIGNUP=true` in `config.env` before it: OneUptime reads it once, while the server is new, and the switch decides from then on.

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
| `ONEUPTIME_SETUP_TOKEN` | Creating a new server's first account, its admin: only a sign-up link that holds it can. Not used once the server has an account. |

> [!IMPORTANT]
> Keep the secrets once OneUptime has started. PostgreSQL takes its password only when it creates its database, and changing `ENCRYPTION_SECRET` alone later makes every value encrypted with the old one unreadable: rotate it with `npm run rotate-encryption-secret` instead, which encrypts every stored value again with the new key. That is why `npm start` sets `DATABASE_PASSWORD` and `ENCRYPTION_SECRET` only on a new install, before PostgreSQL creates its database.

با Docker CLI، پیش از نخستین اجرا جای‌نگهدارها را خودتان جایگزین کنید:

```bash
while grep -q "please-change-this-to-random-value" config.env; do
  sed -i "0,/please-change-this-to-random-value/{s/please-change-this-to-random-value/$(openssl rand -hex 32)/}" config.env
done
grep -c "please-change-this" config.env
```

فرمان آخر `0` را چاپ می‌کند: هیچ جای‌نگهداری باقی نمانده است. این حلقه از GNU `sed` استفاده می‌کند که هر سرور Linux آن را دارد.

## راه‌اندازی HTTPS

OneUptime تا وقتی یکی از دو راه افزودن HTTPS را برنگزینید، HTTP ساده ارائه می‌کند:

| | گذاشتن گرفتن گواهی به OneUptime | استفاده از پراکسی معکوس خودتان |
| --- | --- | --- |
| **TLS در کجا پایان می‌یابد** | `ingress` در OneUptime، با یک گواهی رایگان Let's Encrypt که خودش تمدید می‌کند | پراکسی شما: Caddy، Nginx یا یک متعادل‌کننده بار |
| **به چه نیاز دارید** | یک نام دامنهٔ عمومی که به سرور اشاره کند، و پورت‌های ۸۰ و ۴۴۳ که از اینترنت در دسترس باشند | یک پراکسی، و یک گواهی برای دامنهٔ شما |
| **تنظیمات** | `PROVISION_SSL=true`، `HTTP_PROTOCOL=https` | `PROVISION_SSL=false`، `HTTP_PROTOCOL=https`، `TRUSTED_PROXY_HOPS=2` |
| **صفحه‌های وضعیت روی دامنه‌های سفارشی** | بدون تنظیم اضافه کار می‌کنند | پراکسی شما باید آن دامنه‌ها را هم ارائه کند |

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

### استفاده از پراکسی معکوس خودتان

این گام‌ها پراکسی را روی همان سروری اجرا می‌کنند که OneUptime روی آن است. اگر پراکسی شما روی ماشین دیگری اجرا می‌شود، گام نخست را رد کنید، پراکسی را به پورت ۸۰ این سرور نشانه بروید و با فایروال ارائه‌دهندهٔ ابری خود بگذارید فقط پراکسی به پورت‌های ۸۰ و ۴۴۳ برسد: بازدیدکننده‌ای که بدون گذر از پراکسی به OneUptime می‌رسد، می‌تواند نشانی‌ای را برگزیند که OneUptime او را با آن می‌شمارد.

:::steps
#### ingress را از پورت‌های ۸۰ و ۴۴۳ جابه‌جا کنید

پراکسی به پورت‌های ۸۰ و ۴۴۳ نیاز دارد، پس ingress را به پورت‌های دیگری ببرید و آن‌ها را فقط روی نشانی loopback این سرور، `127.0.0.1`، منتشر کنید تا بازدیدکنندگان فقط از راه پراکسی شما به OneUptime برسند:

```ini title="config.env"
ONEUPTIME_HTTP_PORT=127.0.0.1:8080
STATUS_PAGE_HTTPS_PORT=127.0.0.1:8443
```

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
:::

هر دو `X-Forwarded-Proto` را می‌فرستند که به OneUptime می‌گوید بازدیدکننده از راه HTTPS آمده است. هر پراکسی دیگری هم باید آن را بفرستد، وگرنه کوکی‌های ورود صفحه‌های وضعیت و داشبوردهای روی دامنه‌های سفارشی شما روی HTTPS نگه داشته نمی‌شوند.

#### نمونهٔ خود را از راه پراکسی باز کنید

`https://oneuptime.example.com` را باز کنید. باید صفحهٔ ورود OneUptime را ببینید که با گواهی پراکسی شما ارائه شده است.
:::

> [!NOTE]
> پشت پراکسی خودتان، تله‌متری را از راه OTLP/HTTP (`/otlp`) بفرستید. OTLP روی gRPC فقط وقتی به OneUptime می‌رسد که ingress خود آن TLS را پایان دهد (`PROVISION_SSL=true`).

## نشانی بازدیدکنندگان

OneUptime هر بازدیدکننده را با نشانی‌ای می‌شمارد که از آن وصل می‌شود: محدودیت‌های ورود، دیگر محدودیت‌های هر نشانی و فهرست‌های مجاز IP صفحه‌های وضعیت و داشبوردها همه همین نشانی را می‌خوانند. دو چیدمان به یک تنظیم نیاز دارند تا این نشانی، نشانی خود بازدیدکننده باشد:

| چیدمان | تنظیم |
| --- | --- |
| افراد از راه IPv6 به OneUptime می‌رسند، برای نمونه از راه یک رکورد `AAAA` | IPv6 روی شبکهٔ OneUptime، در `docker-compose.override.yml` |
| پراکسی معکوس خودتان جلوی OneUptime است | `TRUSTED_PROXY_HOPS=2`، با ingress منتشرشده روی `127.0.0.1` ([استفاده از پراکسی معکوس خودتان](#استفاده-از-پراکسی-معکوس-خودتان) را ببینید) |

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

وقتی چند نفر از یک نشانی شبکهٔ خصوصی وارد می‌شوند، صفحهٔ **سلامت OneUptime** در Admin Dashboard این را می‌گوید، همراه با تنظیمی که آن را تغییر می‌دهد.

## چک‌لیست محیط عملیاتی

Docker Compose از هر سرویس فقط یک نسخه را روی یک سرور اجرا می‌کند، که برای تیم‌های کوچک و هوم‌لب‌ها مناسب است. پیش از اینکه به آن تکیه کنید، این فهرست را مرور کنید.

| حوزه | چه باید کرد |
| --- | --- |
| **رازها** | هیچ مقداری در `config.env` هنوز جای‌نگهدار `please-change-this-to-random-value` نیست. [رازهای تصادفی بسازید](#رازهای-تصادفی-بسازید) را ببینید، و برای نصبی که با جای‌نگهدار در `DATABASE_PASSWORD` اجرا شده، [گذرواژهٔ پایگاه داده را عوض کنید](#گذرواژهٔ-پایگاه-داده-را-عوض-کنید) را هم ببینید. |
| **HTTPS** | همه از راه HTTPS به OneUptime می‌رسند و `HTTP_PROTOCOL=https` تنظیم شده است. [راه‌اندازی HTTPS](#راهاندازی-https) را ببینید. |
| **ثبت‌نام‌ها** | وقتی همهٔ اعضای تیم حساب گرفتند، **اجازه ثبت‌نام** را زیر **تنظیمات** > **احراز هویت** در Admin Dashboard خاموش کنید. |
| **لینک‌های ورود** | صفحه ورود پیشنهاد می‌دهد لینکی به ایمیل افراد فرستاده شود که آن‌ها را وارد می‌کند، و این کار به سرور ایمیل نیاز دارد. اگر این را نمی‌خواهید، **اجازه ورود با لینک ارسال‌شده به ایمیل** را زیر **تنظیمات** > **احراز هویت** در Admin Dashboard خاموش کنید. [با لینک ارسال‌شده به ایمیل وارد شوید](/docs/introduction/your-account#با-لینک-ارسالشده-به-ایمیل-وارد-شوید) را ببینید. |
| **فایروال** | فقط پورت‌های ۸۰ و ۴۴۳ (و SSH) به روی اینترنت باز هستند. OneUptime پورت ۵۴۰۰ PostgreSQL را فقط روی `127.0.0.1` منتشر می‌کند. هر پورت دیگری را که منتشر می‌کنید با فایروال ارائه‌دهندهٔ ابری خود ببندید: قواعد `ufw` روی پورت‌هایی که Docker منتشر می‌کند اعمال نمی‌شوند. |
| **Start at boot** | Docker starts at every boot, so OneUptime comes back after a reboot. On a server with systemd, `systemctl is-enabled docker` prints `enabled`; if it does not, run `sudo systemctl enable docker`. The installer turns this on, and `npm start` and `npm run doctor` say when it is off. |
| **نشانی بازدیدکنندگان** | صفحهٔ **سلامت OneUptime** در Admin Dashboard نمی‌گوید که چند نفر از یک نشانی وارد می‌شوند. [نشانی بازدیدکنندگان](#نشانی-بازدیدکنندگان) را ببینید. |
| **پشتیبان‌گیری** | از PostgreSQL هر روز پشتیبان گرفته می‌شود و نسخه‌ها از سرور بیرون می‌روند. [پشتیبان‌گیری و بازیابی](#پشتیبانگیری-و-بازیابی) را ببینید. A restore has been rehearsed: see [Disaster Recovery](/docs/installation/disaster-recovery#rehearse-a-restore). |
| **ایمیل** | یک سرور ایمیل زیر **تنظیمات** > **اعلان‌ها** > **ایمیل‌ها** در Admin Dashboard راه‌اندازی شده است تا OneUptime بتواند دعوت‌نامه‌ها و اعلان‌ها را بفرستد. [SMTP](/docs/emails/smtp) را ببینید. |
| **دیسک** | فضای آزاد زیر نظر است. ClickHouse با تله‌متری‌ای که نگه می‌دارید بزرگ‌تر می‌شود ([تعیین اندازه و برنامه‌ریزی ظرفیت](/docs/installation/sizing) را ببینید)؛ لاگ هر کانتینر حداکثر ۵۰ MB (۳ فایل چرخشی) است. Docker's data root is on a disk with room to grow: see [Put OneUptime's data on its own disk](#put-oneuptimes-data-on-its-own-disk). |
| **به‌روزرسانی‌ها** | OneUptime دست‌کم هفته‌ای یک بار به‌روز می‌شود. نسخه‌های تازه زیاد منتشر می‌شوند. [به‌روزرسانی OneUptime](#بهروزرسانی-oneuptime) را ببینید. |
| **دسترس‌پذیری بالا** | اگر به آن نیاز دارید، به [چارت Helm](https://artifacthub.io/packages/helm/oneuptime/oneuptime) روی Kubernetes بروید. See [Move OneUptime](/docs/installation/move). |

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

PostgreSQL holds everything you configure: monitors, incidents, status pages, users. `npm run backup` dumps it to a file in the `Backups` folder, and `npm start` schedules it every night. The Enterprise Edition can also back up PostgreSQL and ClickHouse on a schedule, to storage you own, from the Admin Dashboard: see [Backups](/docs/installation/backups). [Disaster Recovery](/docs/installation/disaster-recovery) says how much each way of backing up can lose, and how to rehearse a restore.

:::steps
### گذرواژهٔ پایگاه داده را به اسکریپت پشتیبان‌گیری بدهید

در `config.env` مقدار `DATABASE_BACKUP_PASSWORD` را خالی بگذارید تا به‌طور خودکار از `DATABASE_PASSWORD` استفاده شود (یا اگر PostgreSQL بیرونی است گذرواژهٔ جداگانه بگذارید).

### پشتیبان‌گیری را اجرا کنید

```bash
npm run backup
```

It runs Docker directly without `sudo` and writes `Backups/db-<date>T<time>Z-v<version>.backup`, named for when it started, in UTC, and the OneUptime version that made it. After a good backup it deletes the ones made more than `BACKUP_KEEP_DAYS` days before it (14 by default; 0 keeps them all), and it refuses to start when the folder has less room than the last backup's size and a fifth more, rather than fill the disk the database lives on. Back up `config.env` (especially `ENCRYPTION_SECRET`) separately.

هر اجرا به OneUptime می‌گوید چطور پیش رفت، پس راه‌اندازی سرور در Admin Dashboard نشان می‌دهد آخرین پشتیبان کی تمام شد، و وقتی پشتیبانی شکست خورده یا آخرینش بیش از یک هفته پیش است، آن را می‌گوید. اجرایی که dump آن شکست خورده، این را می‌گوید و با خطا تمام می‌شود، تا یک کار cron هم بفهمد.

### Check the nightly backup

`npm start` schedules `npm run backup` every day at 03:00, this server's time: with a systemd timer, `oneuptime-backup.timer`, when it runs as root, else in `/etc/cron.d/oneuptime-backup`, else in your crontab. Each scheduled run writes what it did to `Backups/backup.log`, and leaves 2 GB free on the disk besides its dump (a tenth of a disk smaller than 20 GB): when there is less room, it makes no dump, and Server Setup says the backup failed for lack of disk space. Where it is a systemd timer, this says when it runs next:

```bash
systemctl list-timers oneuptime-backup.timer
```

In a crontab, `crontab -l` shows it. To back up at another time, set `BACKUP_AT` in `config.env` (such as `BACKUP_AT=01:30`) and run `npm start`. To turn the schedule off, set `BACKUP_SCHEDULE=off` and run `npm start`. `npm run doctor` says when the schedule is missing or out of date, and `npm run doctor -- --fix` puts it back. `npm start` schedules nothing while the Enterprise Edition's scheduled backups are on, or while a cron job of your own runs `npm run backup`. `backup.sh` and `restore.sh` run from their own folder, so `bash /opt/oneuptime/backup.sh` works from any folder.

### Check that a backup restores

A backup that was written is not yet a backup that restores. To check one, run:

```bash
npm run backup -- --verify
```

After the backup, it restores the dump into a scratch PostgreSQL in Docker, with `pg_restore --exit-on-error`, counts its projects, and removes the scratch PostgreSQL. Nothing OneUptime uses changes. When the dump does not restore, the run says why and ends with an error, and the dump is kept. Set `BACKUP_VERIFY=weekly` in `config.env`, and the nightly backup checks its dump once a week, and every night after a check that did not pass.

The check needs free disk space where Docker keeps its data, for a second copy of the database. When there is not enough, or Docker cannot start the scratch PostgreSQL, the check does not run: the run says why and ends with an error, and the backup is kept. Each check tells OneUptime how it went, so Server Setup shows when a backup last restored and how long the restore took. With `BACKUP_VERIFY=weekly` and no check passed in 30 days, Server Setup says the backups are not proven restorable.

### پشتیبان‌ها را به بیرون از سرور کپی کنید

پشتیبانی که روی همان دیسک پایگاه داده است، با از دست رفتن آن دیسک از بین می‌رود.

Set `BACKUP_OFFSITE_DESTINATION` in `config.env`, and `npm run backup` copies each backup it makes there, checks that the copy is the backup's size, and deletes the copies there made more than `BACKUP_KEEP_DAYS` days before it, never the one it just made. It copies with rclone, in the `rclone/rclone` Docker image, so there is nothing to install. Left empty, as it ships, the backups stay on this server only. `BACKUP_OFFSITE_DESTINATION` is one of:

- `s3://my-bucket/oneuptime`: a folder in an Amazon S3 bucket. Put the bucket's region in `BACKUP_OFFSITE_REGION` (`us-east-1` when empty), and an access key in `BACKUP_OFFSITE_ACCESS_KEY_ID` and `BACKUP_OFFSITE_SECRET_ACCESS_KEY`, or neither on a server whose instance role may use the bucket.
- The same in storage that speaks S3, such as MinIO, Cloudflare R2, Backblaze B2 or Wasabi, with its address in `BACKUP_OFFSITE_ENDPOINT`, such as `https://<account-id>.r2.cloudflarestorage.com`.
- `sftp://backup@nas.example.com/oneuptime`: a folder on a server you reach over SSH. The path is from the root of that server, so `sftp://backup@nas.example.com/~/oneuptime` is a folder in the home folder of `backup`, and `nas.example.com:2222` connects to port 2222. It signs in with the private key `BACKUP_OFFSITE_SSH_KEY` names, else `~/.ssh/id_ed25519`, `id_ecdsa` or `id_rsa`, and only to a server whose key is in `~/.ssh/known_hosts`: connect to it once with `ssh` to put it there. These are the files of the user that runs the backup; the nightly backup runs as the user that ran `npm start`.
- `/mnt/nas/oneuptime`: a folder on this server, such as a network share mounted there.

```bash title="config.env"
BACKUP_OFFSITE_DESTINATION=s3://my-bucket/oneuptime
BACKUP_OFFSITE_REGION=eu-west-1
BACKUP_OFFSITE_ACCESS_KEY_ID=your-access-key-id
BACKUP_OFFSITE_SECRET_ACCESS_KEY=your-secret-access-key
```

The key, or the SSH account, needs to write, read, list and delete files there. `npm run doctor` does each of these with a test file, and says which failed, so a mistake shows before the night's backup. The keys and the passphrase are never shown, or written to `Backups/backup.log`. Only the PostgreSQL backup is copied: the ClickHouse backups described below are not.

When a copy fails, the backup stays in the `Backups` folder, the run says why and ends with an error, and Server Setup shows the backup as failing: it says the last backup was not copied off the server. Otherwise Server Setup says whether the last backup was copied off the server, or is on this server only.

To copy `config.env` too, with the `ENCRYPTION_SECRET` a restore needs, set `BACKUP_OFFSITE_INCLUDE_CONFIG=true` and a long passphrase in `BACKUP_OFFSITE_PASSPHRASE`. Beside each backup, `config.env` is copied encrypted with that passphrase, as `config-<date>T<time>Z-v<version>.env.enc`. To read it, with OpenSSL 1.1.1 or later, which asks for the passphrase:

```bash
openssl enc -d -aes-256-cbc -md sha256 -pbkdf2 -iter 600000 -in config-<date>T<time>Z-v<version>.env.enc -out config.env
```

Keep the passphrase somewhere other than this server, such as a password manager: without it, the copy of `config.env` cannot be read.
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
- **حجم‌های بزرگ تله‌متری (`BACKUP DATABASE` بومی)**: مقدار `CLICKHOUSE_BACKUP_DESTINATION` را در `config.env` روی جایی بگذارید که ClickHouse پشتیبان را در آن می‌نویسد و `npm run backup -- --clickhouse-native-backup` را اجرا کنید (یا `CLICKHOUSE_NATIVE_BACKUP=true` را تنظیم کنید). `File('clickhouse-{BACKUP}/')` آن را در حجم `oneuptime_clickhouse` نگه می‌دارد و به هیچ تنظیمی نیاز ندارد؛ `S3('https://my-bucket.s3.amazonaws.com/oneuptime/clickhouse-{BACKUP}', 'ACCESS_KEY', 'SECRET_KEY')` آن را بیرون از سرور نگه می‌دارد. ClickHouse آن را فشرده و بدون عبور دادن ردیف‌ها از اسکریپت می‌نویسد.

`--with-clickhouse` هر جدولی را که ردیف دارد فقط یک بار ذخیره می‌کند، نه جدول‌ها و نماهایی را که روی آن ساخته شده‌اند؛ OneUptime آن‌ها را خودش دوباره می‌سازد. ردیف‌ها بدون فشرده‌سازی نوشته می‌شوند و اگر پوشه جای کافی برای آن‌ها نداشته باشد، اجرا رد می‌شود. هیچ‌یک از دو روش، گاوصندوق‌های نشانی و کاربر Security Events را ذخیره نمی‌کند؛ این‌ها فقط ۳۰ روز نگه می‌دارند که یک نشانی یا کاربر چه کسی بوده است.

در مقصد یک پشتیبان بومی، `{BACKUP}` به نام دامپ تبدیل می‌شود، بنابراین هر پشتیبان جای خودش را دارد: ClickHouse روی هیچ پشتیبانی بازنویسی نمی‌کند، پس مقصدی با `{DAY}` یک ماه بعد شکست می‌خورد، وقتی پشتیبان آن روز از قبل آنجا باشد. پشتیبان `File(...)` به فضای خالی روی دیسک ClickHouse نیاز دارد و اگر فضا کم باشد، اجرا رد می‌شود؛ این پشتیبان همراه با دامپش حذف می‌شود. پشتیبانی که در S3 است می‌ماند تا قوانین چرخهٔ عمر خود باکت آن را حذف کنند. کلیدها هرگز در خط فرمان یا در خروجی پشتیبان‌گیری دیده نمی‌شوند.

When the ClickHouse part of a run fails, the run ends with an error, and Server Setup shows the backup as failing: it says PostgreSQL was backed up but the ClickHouse backup failed.

برای بازگردانی ClickHouse همراه با PostgreSQL، دستور `npm run restore -- --with-clickhouse` را اجرا کنید. این دستور خروجی را در یک پایگاه دادهٔ تازهٔ ClickHouse بازمی‌گرداند و تنها پس از آن، آن را جای پایگاه دادهٔ OneUptime می‌گذارد و پایگاه قبلی را بدون نماهای مادی‌شده‌اش با نام `oneuptime_old_<time>` نگه می‌دارد. اگر مرحله‌ای شکست بخورد، پایگاه دادهٔ ClickHouse همان‌طور که بود می‌ماند. وقتی از داده‌های بازگردانده‌شده راضی بودید، پایگاه قدیمی را با فرمانی که بازگردانی در پایان چاپ می‌کند حذف کنید.

برای بازگردانی یک پشتیبان بومی به جای آن، `npm run restore -- --clickhouse-native-restore` را اجرا کنید: به همان روش بازگردانده می‌شود. پشتیبان‌گیری جای پشتیبان را، بدون کلیدهایش، کنار دامپ در `Backups/clickhouse-<date>T<time>Z-v<version>/native-backup.txt` می‌نویسد، بنابراین پشتیبانی که در S3 است با کلیدهای `CLICKHOUSE_BACKUP_DESTINATION` بازگردانده می‌شود. `--with-clickhouse` هم وقتی پشتیبان هیچ خروجی‌ای ندارد آن را بازمی‌گرداند. برای بازگردانی از جای دیگر، آن را نام ببرید: `npm run restore -- --clickhouse-native-restore="File('clickhouse-2026-12-01T0215Z-v18.3.0/')"`.

To restore PostgreSQL, keep PostgreSQL running and set `DATABASE_RESTORE_*` in `config.env` (leaving `DATABASE_RESTORE_PASSWORD` empty reuses `DATABASE_PASSWORD`). Then run `npm run restore` (or `bash restore.sh`): it restores the newest backup in the `Backups` folder, and before it asks, it shows when that backup was made, how old it is, its size and the version that made it, and lists the five newest. To restore another one, name it: `npm run restore -- db-2026-12-01T0215Z-v18.3.0.backup`, or set `DATABASE_RESTORE_FILENAME` to its name. Backups an older release named `db-<day of the month>.backup` restore the same way. Before it asks, it also checks that `ENCRYPTION_SECRET` is the key the backup was encrypted with, and stops when it is not: set `ENCRYPTION_SECRET` to the value it had on the installation that made the backup, then run it again.

The restore stops OneUptime itself, and starts it again at the end, so leave it running. Before it changes anything, it saves the database as it is to `Backups/before-restore-<date>T<time>Z-v<version>.backup` (`npm run restore -- --no-safety-backup` skips this). It restores the backup into a new database, brings that up to the version of OneUptime installed, and only then puts it in the place of OneUptime's database, which it keeps as `oneuptimedb_old_<time>`. If a step fails, it says which, and OneUptime's database stays as it was. Once you are happy with the restored data, drop the old database with the command the restore prints at the end.

A backup restores onto the version of OneUptime that made it, or a newer one. To go back to an older version, set `APP_TAG` in `config.env` to it and run `npm run update` first, then restore a backup that version made. With PostgreSQL of your own (`DATABASE_RESTORE_HOST`), its user needs the right to create databases (`ALTER USER <user> CREATEDB;`), and has to own OneUptime's database or be a superuser.

> [!CAUTION]
> `restore.sh` replaces the whole database with the backup: whatever changed since the backup was made is gone from OneUptime. It asks before it starts; check the backup and the database name it shows.

## فقط آنچه را لازم دارید اجرا کنید

بسیاری از سرورها OneUptime را برای یک کار اجرا می‌کنند، مثلاً پایش وب‌سایت‌ها و انتشار یک صفحهٔ وضعیت. یک مدیر اصلی می‌تواند محصولاتی را که کسی از آن‌ها استفاده نمی‌کند، برای همهٔ پروژه‌های سرور به‌یک‌باره خاموش کند، زیر **تنظیمات > محصولات** در Admin Dashboard.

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

`npm start` fills a setting that is empty or missing, and keeps a value you set: a setting you empty is sized again at the next start. با ۱۶ GB یا بیشتر هیچ‌کدام را تنظیم نمی‌کند و هر سرویس پیش‌فرض خودش را نگه می‌دارد. با هم‌پوشان کم‌حافظه هم هیچ‌کدام را تنظیم نمی‌کند، چون آن هم‌پوشان خودش هر کانتینر را محدود می‌کند. نصبی که از پیش از این تنظیم‌ها مانده، `VALKEY_MAX_MEMORY=2gb` را در `config.env` دارد که `npm start` آن را نگه می‌دارد: وقتی گفت محدودیت‌ها روی هم بخش بیش از اندازه‌ای از حافظه می‌شوند، آن تنظیم را خالی کنید.

`npm start` also writes the memory it sized the limits for into `config.env`, as `ONEUPTIME_MEMORY_SIZED_FOR`. When Docker's memory moves by more than 5%, as when you resize the server, it sizes again each limit that still has the value it wrote. With 16 GB or more, and without the scale overlay, it empties them, so each service takes its own default again. It prints each limit it changed. A limit you changed stays as you set it; when it is less than half of what `npm start` would give it, `npm start` says so at every start.

سرویس Node.js که به بیش از محدودیتش نیاز داشته باشد، با `JavaScript heap out of memory` در لاگ‌هایش متوقف می‌شود و دوباره راه می‌افتد. اگر پیوسته دوباره راه‌اندازی شود، `npm run doctor` تنظیمی را که باید بالا ببرید نام می‌برد. ClickHouse پرس‌وجویی را که آن را از محدودیتش فراتر ببرد رد می‌کند، و Valkey پر نوشتن‌ها را رد می‌کند که فرستندگان تله‌متری دوباره امتحانشان می‌کنند. `probe-2` takes `GLOBAL_PROBE_2_NODE_MAX_HEAP_MB`, which `npm start` leaves to you.

With the scale overlay, `npm start` sizes the limits on every server, 16 GB or more too, and the heaps of the overlay's `worker` and `telemetry-writer` services with them. Its Valkey takes `SCALE_VALKEY_MAX_MEMORY`, 4 GB when empty, instead of `VALKEY_MAX_MEMORY`, and PostgreSQL 1 GB of shared buffers. So the others take smaller shares, a heap once for each replica, and ClickHouse takes what is left of 85% of the memory. No heap gets more than 8096 MB, the images' own default.

| Setting | What it limits | Share of the memory | At least |
| --- | --- | --- | --- |
| `APP_NODE_MAX_HEAP_MB` | The Node.js heap of `app`, in MB | 1/8 | 1536 MB |
| `WORKER_NODE_MAX_HEAP_MB` | The Node.js heap of each `worker`, in MB | 1/28 | 512 MB |
| `CRITICAL_WORKER_NODE_MAX_HEAP_MB` | The Node.js heap of each `critical-worker`, in MB | 1/28 | 512 MB |
| `TELEMETRY_WRITER_NODE_MAX_HEAP_MB` | The Node.js heap of each `telemetry-writer`, in MB | 1/40 | 384 MB |
| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE` | ClickHouse, in bytes | The rest of 85% | 1024 MB |
| `GLOBAL_PROBE_1_NODE_MAX_HEAP_MB` | The Node.js heap of `probe-1`, in MB | 1/32 | 384 MB |
| `GLOBAL_PROBE_1_MEMORY_LIMIT` | All of `probe-1`: its Node.js process and its synthetic checks' browsers | 1/8 | 2048 MB |
| `INGRESS_NODE_MAX_HEAP_MB` | The Node.js heap of `ingress`, in MB | 1/40 | 384 MB |
| `GLOBAL_RUNNER_NODE_MAX_HEAP_MB` | The Node.js heap of each `global-runner`, in MB | 1/40 | 384 MB |

On a 16 GB server with both tiers at their two replicas, the limits come to 85% of the memory. `probe-1` runs one synthetic check at a time on a 16 GB server, two at once on 32 GB, and four on 64 GB. When `WORKER_REPLICAS` or `TELEMETRY_WRITER_REPLICAS` runs more replicas and takes the limits past nine tenths of the memory, `npm start` names the setting to lower. Take the overlay out on a server of 16 GB or more, and `npm start` empties the limits it wrote.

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

`npm start`, `npm run update` and the other npm scripts add the overlay while `config.env` names it, with a `docker-compose.override.yml` after it when you keep one. `SERVER_PRODUCTS=monitoring-and-status-pages` gives every project the products the overlay is sized for: monitoring, status pages, incidents and on-call. Telemetry ingestion stays off with the overlay, whatever `SERVER_PRODUCTS` says.

Where Docker has less than 8 GB, the installer asks whether to run this profile, and so does `npm start` in a terminal: the answer goes in `config.env`, and `ONEUPTIME_COMPOSE_OVERLAY=none` keeps a no, so neither asks again. To run the full stack, set `ONEUPTIME_COMPOSE_OVERLAY=none`, and `SERVER_PRODUCTS` to the products you want, then run `npm start`. A `config.env` that names the overlay in `COMPOSE_FILE`, as this guide used to say, keeps working.

### هم‌پوشان مقیاس و پروفایل‌های اختیاری (سرورهای ۱۶+ GB)

فایل `docker-compose.scale.yml` را لایه‌گذاری کنید تا سقف حافظهٔ PostgreSQL، ClickHouse و Valkey بالاتر برود و در صورت نیاز لایه‌های اختصاصی `worker`، `telemetry-writer` و `pgbouncer` را با پروفایل‌های Docker Compose جدا کنید:

```ini title="config.env"
COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml
COMPOSE_PROFILES=worker,telemetry-writer,pgbouncer
DISABLE_QUEUE_WORKERS=true
TELEMETRY_WRITER_URL=http://telemetry-writer:3002
DATABASE_HOST=pgbouncer
DATABASE_PORT=6432
```

Put these in `config.env`, keeping only the profiles you use and their settings from the table below, then run `npm start`. `npm start` and `npm run update` run Compose with `config.env`, so both keep the overlay and its profiles. `COMPOSE_PROFILES` lists every profile you use: with the bundled ClamAV, `COMPOSE_PROFILES=clamav,worker`. They keep a `docker-compose.override.yml` too: Compose reads it by itself only while `COMPOSE_FILE` is unset, so they add it after the files `COMPOSE_FILE` names.

| پروفایل | چه چیزی اضافه می‌کند | تنظیمات متناظر در `config.env` |
| --- | --- | --- |
| `worker` | پردازشگرهای اختصاصی صف BullMQ (`WORKER_REPLICAS`، پیش‌فرض `2`). | `DISABLE_QUEUE_WORKERS=true` را بگذارید تا `app` فقط API/UI/دریافت را پاسخ دهد. |
| `telemetry-writer` | لایهٔ نویسندهٔ fan-in با اندازهٔ ثابت برای ClickHouse (`TELEMETRY_WRITER_REPLICAS`، پیش‌فرض `2`). | `TELEMETRY_WRITER_URL=http://telemetry-writer:3002` را بگذارید. |
| `pgbouncer` | استخر اتصال تراکنشی PgBouncer روی پورت داخلی `6432`. | `DATABASE_HOST=pgbouncer` و `DATABASE_PORT=6432` را بگذارید. |

`npm start` stops before it starts anything while `config.env` hands work to a tier that would not run, and says what to add: `DISABLE_QUEUE_WORKERS=true` with no `worker` service would leave the queues to nobody, so no notification would be sent and no scheduled job run. When a tier runs on another server, such as workers that share this server's Valkey, name it in `config.env`, as in `ONEUPTIME_TIERS_ON_OTHER_HOSTS=worker`.

کانتینرهای `worker` فقط پردازشگرهای صف را راه‌اندازی می‌کنند (`APP_ROLE=worker`) و کانتینرهای `telemetry-writer` فقط endpointهای تله‌متری را (`APP_ROLE=telemetry-writer`): هیچ‌کدام API، رابط کاربری یا مستندات را ارائه نمی‌دهند و به OTLP روی gRPC یا MQTT گوش نمی‌دهند. برای اینکه یکی از آن‌ها API، رابط کاربری و مستندات را هم راه‌اندازی کند، `WORKER_APP_ROLE=all` یا `TELEMETRY_WRITER_APP_ROLE=all` را در `config.env` بگذارید.

With the overlay, `npm start` sizes each service's memory limit to the server, the heaps of `worker` and `telemetry-writer` included, as the memory limits section above says.

You can also fine-tune datastore limits directly in `config.env` via `POSTGRES_SHARED_BUFFERS`, `POSTGRES_EFFECTIVE_CACHE_SIZE`, `POSTGRES_MAX_CONNECTIONS`, `POSTGRES_WORK_MEM`, `POSTGRES_MAINTENANCE_WORK_MEM`, `POSTGRES_AUTOVACUUM_WORK_MEM`, `POSTGRES_AUTOVACUUM_MAX_WORKERS`, `CLICKHOUSE_MAX_CONCURRENT_QUERIES`, `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE_RATIO`, `CLICKHOUSE_MARK_CACHE_SIZE`, `CLICKHOUSE_INDEX_MARK_CACHE_SIZE`, and Valkey's memory: under this overlay that is `SCALE_VALKEY_MAX_MEMORY` (`4gb` when empty), not `VALKEY_MAX_MEMORY`.

To keep the overlay and its profiles on through `npm start` and `npm run update`, set them in `config.env`: `COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml`, and `COMPOSE_PROFILES` with the profiles you run, such as `worker,pgbouncer`. `config.example.env` lists every setting the overlay reads.

## Put OneUptime's data on its own disk

PostgreSQL, ClickHouse, Valkey and ClamAV keep their data in Docker volumes, under Docker's data root: `/var/lib/docker` unless you moved it. On most cloud servers that is on the small system disk, even when a larger disk is attached for data, so OneUptime fills the system disk and leaves the larger one empty. `npm start` warns when Docker's data root is on a disk under 100 GB while a larger one is mounted, and `npm start` and `npm run doctor` warn when less than a fifth of its disk is free. To see where Docker keeps its data, and how much room that disk has:

```bash
df -h "$(docker info --format '{{.DockerRootDir}}')"
```

These steps move Docker's data root, and OneUptime's data with it, to a disk mounted at `/data`: put your disk's mount point in its place. OneUptime is down from the first step until it starts again, and the copy takes longer the more data there is. If Docker uses the containerd image store, images stay in `/var/lib/containerd`, on the system disk: OneUptime's data moves all the same. On a new server there is nothing to copy: before the first `npm start`, set `data-root` as the third step says, then run `sudo systemctl restart docker`.

:::steps
### Stop OneUptime and Docker

In the `oneuptime` folder:

```bash
npm stop
sudo systemctl stop docker docker.socket
```

### Copy Docker's data to the disk

```bash
sudo mkdir -p /data/docker
sudo rsync -aHAX --numeric-ids /var/lib/docker/ /data/docker/
sudo mv /var/lib/docker /var/lib/docker.old
```

`rsync` keeps each file's owner and permissions: install it first if the server lacks it. The old data root stays, renamed, until OneUptime runs from the new one.

### Point Docker at it

Set `data-root` in `/etc/docker/daemon.json`. If the file is not there, create it with this:

```json title="/etc/docker/daemon.json"
{
  "data-root": "/data/docker"
}
```

If it is, add the `data-root` line inside its braces, with a comma between it and the line before it.

### Start Docker and OneUptime

```bash
sudo systemctl start docker
docker info --format '{{.DockerRootDir}}'
npm start
```

The second command prints `/data/docker`. If Docker or OneUptime does not start, put things back as they were: run `sudo systemctl stop docker docker.socket`, take the `data-root` line out of `/etc/docker/daemon.json`, run `sudo mv /var/lib/docker.old /var/lib/docker` and `sudo systemctl start docker`, then `npm start`.

### Delete the old copy

Once OneUptime shows your monitors, incidents and telemetry as before:

```bash
sudo rm -rf /var/lib/docker.old
```
:::

### Grow the disk

When the disk Docker keeps its data on fills, a cloud server can grow it in place while OneUptime runs. Enlarge the disk in your provider's console, then grow its partition and its file system on the server. To see which they are:

```bash
df -hT "$(docker info --format '{{.DockerRootDir}}')"
lsblk
```

For an ext4 file system on partition 1 of `/dev/nvme0n1`:

```bash
sudo growpart /dev/nvme0n1 1
sudo resize2fs /dev/nvme0n1p1
```

For XFS, grow the file system with `sudo xfs_growfs` and its mount point instead, such as `sudo xfs_growfs /`. A disk with no partitions needs only its file system grown. With LVM, grow the partition, then the physical volume and the logical volume with its file system, such as `sudo pvresize /dev/sda2` and `sudo lvextend -r -l +100%FREE /dev/mapper/rl-root`. `growpart` comes with the `cloud-guest-utils` package (`cloud-utils-growpart` on RHEL-based systems).

## به‌روزرسانی OneUptime

ابتدا پشتیبان بگیرید، سپس اجرا کنید:

```bash
git checkout release
npm run update
```

`npm run update` تنظیمات تازهٔ `config.example.env` را به `config.env` شما می‌افزاید (مقادیر خودتان می‌مانند)، ایمیج‌های تازه را می‌گیرد و OneUptime را دوباره راه‌اندازی می‌کند. مانند `npm start`، با **OneUptime is up!** تمام می‌شود.

هنگام راه‌اندازی دوباره، Docker یک دقیقه به برنامه فرصت می‌دهد تا متوقف شود. برنامه از این زمان برای تمام کردن کارهای پس‌زمینه‌ای که در حال اجرا دارد و ذخیرهٔ داده‌هایی که نگه داشته استفاده می‌کند. کاری که نزدیک پایان آن دقیقه هنوز در حال اجرا باشد متوقف می‌شود و صف پس از چند دقیقه آن را دوباره شروع می‌کند.

پیش از گرفتن ایمیج‌ها، `npm run update` بررسی می‌کند که دیسکی که Docker ایمیج‌هایش را روی آن نگه می‌دارد برای ایمیج‌های تازه جا داشته باشد: تقریباً به اندازهٔ ایمیج‌های OneUptime که اکنون اجرا می‌شوند، و ۲ GB بیشتر برای پایگاه‌های داده. اگر جای کمتری باشد، پیش از هر تغییری متوقف می‌شود و می‌گوید چه مقدار باید آزاد کنید؛ `ONEUPTIME_SKIP_DISK_CHECK=true npm run update` با این حال به‌روزرسانی می‌کند. وقتی نسخهٔ تازه بالا آمد، ایمیج‌های نسخه‌های پیشین را که هیچ کانتینری از آن‌ها استفاده نمی‌کند حذف می‌کند تا دیسک با هر به‌روزرسانی پرتر نشود. فقط ایمیج‌های OneUptime و ایمیج‌هایی را که این نصب اجرا کرده است حذف می‌کند؛ هرگز ایمیجی را که کانتینری از آن استفاده می‌کند حذف نمی‌کند، و هرگز یک ولوم را. برای نگه داشتن آن‌ها، `npm run update -- --keep-old-images` را اجرا کنید یا `ONEUPTIME_KEEP_OLD_IMAGES=true` را در `config.env` بگذارید. `npm run cleanup` هر بار که اجرایش کنید آن‌ها را حذف می‌کند.

رفتن به یک نسخهٔ اصلی تازه (برای نمونه از ۱۳ به ۱۴) ممکن است کار بیشتری بخواهد: پیش از شروع، [ارتقای OneUptime](/docs/installation/upgrading) را بخوانید.

`APP_TAG=release` در `config.env` همیشه تازه‌ترین نسخهٔ Community Edition را می‌گیرد. برای ماندن روی یک نسخه، `APP_TAG` را روی شمارهٔ آن بگذارید، مانند `14.0.22`. برای Enterprise Edition، برچسب‌ها `enterprise-release` و `enterprise-14.0.22` هستند.

To move to one release and stay on it, run `ONEUPTIME_UPDATE_TO=18.3.0 npm run update`: it checks out that release's files and sets `APP_TAG` to it, so the release's images run with its own files. `npm run update` stops before it changes anything when the update would skip a major version, and prints this command for each major version in turn.

A setting still at a default a later release changed on purpose is no value of yours: `npm run update` sets the new default, or says what changed where the new default changes what OneUptime does, as [Settings whose default changed](/docs/installation/upgrading#settings-whose-default-changed) lists. `ONEUPTIME_KEEP_OLD_DEFAULTS` in `config.env` keeps the settings it names.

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

## اجرای شروع سریع مستقل

این مراحل برای [شروع سریع مستقل](#شروع-سریع-مستقل-بدون-کلون-بدون-nodejs) است. آن‌ها را در پوشه‌ای اجرا کنید که `compose.quickstart.yml` در آن است. برای متوقف کردنش، `docker compose -f compose.quickstart.yml down` را اجرا کنید: داده‌هایش در volumeهایش می‌ماند، مگر آنکه `--volumes` را اضافه کنید، که آن‌ها را برای همیشه پاک می‌کند.

### به‌روزرسانی شروع سریع

اول پشتیبان بگیرید. سپس هر دو فایل را دوباره در همان پوشه، جایی که `.env` شما می‌ماند، دانلود کنید، imageهای تازه را بگیرید و اجرایشان کنید:

```bash
curl -fsSLO https://oneuptime.com/compose.quickstart.yml -O https://oneuptime.com/compose.quickstart.seccomp.json
docker compose -f compose.quickstart.yml pull
docker compose -f compose.quickstart.yml up -d
```

فایل را هر بار دانلود کنید: تنظیمات هر نسخه و پیش‌فرض‌های آن‌ها در آن است و imageهای تازه به آن‌ها نیاز دارند. پیش از رفتن به یک نسخهٔ اصلی تازه، [ارتقا](/docs/installation/upgrading) را بخوانید.

### پشتیبان‌گیری از شروع سریع

PostgreSQL هر چیزی را که پیکربندی می‌کنید نگه می‌دارد. شروع سریع کلیدهای آن را در volumeهای `server-secrets` و `agent-secrets` نگه می‌دارد: `ENCRYPTION_SECRET`، که گذرواژه‌هایی را که OneUptime ذخیره می‌کند رمزگذاری می‌کند، مانند گذرواژهٔ سرور SMTP شما، گذرواژهٔ پایگاه داده و کلید probe. از پایگاه داده و کلیدها با هم، همراه با `.env` خود، پشتیبان بگیرید:

```bash
docker compose -f compose.quickstart.yml exec -T postgres sh -c 'pg_dump -Fc -U "$POSTGRES_USER" "$POSTGRES_DB"' > oneuptime.dump
docker compose -f compose.quickstart.yml run --rm -T init-secrets tar -C /run -cf - oneuptime-secrets oneuptime-agent-secrets > oneuptime-secrets.tar
```

هر کس `oneuptime-secrets.tar` را داشته باشد می‌تواند محتوای dump را بخواند: هر دو را بیرون از سرور، جایی که فقط خودتان می‌توانید بخوانید، نگه دارید. تله‌متری ClickHouse در آن‌ها نیست. هر روز پشتیبان بگیرید، مثلاً با cron، سپس در Admin Dashboard زیر راه‌اندازی سرور گزینهٔ **از این سرور پشتیبان گرفته می‌شود** را تأیید کنید.

### بازیابی شروع سریع

در شروع سریعی بازیابی کنید که هرگز اجرا نشده است: در پوشه‌ای روی سروری دیگر، یا در پوشه‌ای با نامی دیگر روی همین سرور، چون Docker Compose نام volumeها را از نام پوشه می‌گیرد. دو فایل را مانند [شروع سریع مستقل](#شروع-سریع-مستقل-بدون-کلون-بدون-nodejs) آنجا بگذارید، همراه با `.env`، `oneuptime.dump` و `oneuptime-secrets.tar`، سپس اجرا کنید:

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

این دستور آنچه را درست نیست فهرست می‌کند، مهم‌ترین اول، هر خط با راه‌حل دقیق، و با **Everything looks right.** یا شمار مواردی که باید درست شوند تمام می‌شود. هر کانتینر را بررسی می‌کند و آخرین خط‌های گزارش هر کانتینری را که اجرا نمی‌شود نشان می‌دهد، و همچنین `config.env`، رسیدن `HOST` به این سرور و این‌که پراکسیِ جلوی آن نام میزبان و `X-Forwarded-Proto` را منتقل کند، گواهی را وقتی `PROVISION_SSL` روشن است، و فضای آزاد دیسک را بررسی می‌کند. از خود OneUptime هم می‌پرسد دربارهٔ خودش چه می‌بیند: PostgreSQL، ClickHouse و Valkey، مهاجرت‌ها، صف‌ها، نسخه، و مراحل راه‌اندازی سرور مانند ایمیل و پراب‌ها. خط‌هایی که با • علامت خورده‌اند دانستنی‌اند، نه خطا، و شمرده نمی‌شوند: این‌که کدام محصولات روی این سرور خاموش‌اند و این کجا تعیین شده است. نامی در `SERVER_PRODUCTS` که OneUptime نمی‌شناسد با ! علامت می‌خورد تا نگاهی به آن بیندازید. `npm start` هم با همین بررسی‌ها تمام می‌شود و فقط مواردی را که رسیدگی می‌خواهند می‌گوید. The doctor also warns when Docker does not start at boot, so OneUptime would not come back after a reboot, and marks with • a server where it cannot tell.

When a start fails, because Docker Compose could not start a container or OneUptime did not answer in time, `npm start` runs the doctor before it stops: the last thing on screen is what is wrong, with the fix. It still ends with an error, so a script that runs `npm start` stops too. `npm run update` ends with `npm start`, so the same goes for an update.

When OneUptime is not ready, the doctor asks the app what it sees of itself from inside its container, so the answer does not depend on the ingress. When the app is not running, it checks each database from its own container instead: whether PostgreSQL accepts the `DATABASE_PASSWORD` in `config.env`, and if not why, whether Valkey answers and how full it is, and whether ClickHouse answers.

Free disk is checked where Docker keeps its images and, from inside each database's container, on the disk its volume is on, so a volume on another disk and Docker Desktop's virtual machine are checked too. When a disk is nearly full, the fix is `npm run cleanup`, which removes the images of earlier OneUptime releases that no container uses, and never a volume.

برای دیدن خطاهای اخیر هر سرویس هم، هر کدام با نام سرویس:

```bash
npm run doctor -- --logs
```

It shows the errors of the last hour, each with its time. To read further back, add how far, such as `--since 6h` or `--since 2d`, or a date, such as `--since 2026-12-01`. An error message in OneUptime that gives a reference names the command that finds it, with the reference filled in. It prints each line that names the reference, with the lines its service logged just before and after, from the last 24 hours unless `--since` says otherwise:

```bash
npm run doctor -- --logs --reference 1a2b3c4d
```

To let the doctor make the fixes it safely can, run it with `--fix`:

```bash
npm run doctor -- --fix
```

It first fixes `config.env` as `npm start` would: a key or datastore password still at the placeholder from `config.example.env` gets a random value of its own. It keeps the old file as `config.env.bak-<date>-<time>` and writes the new one whole or not at all, so a full disk never leaves it half written. After its checks it names each other fix it can make, with its command, and makes it only when you answer yes:

- start a service that stopped, or has no container;
- recreate the services that use a value it changed in `config.env`;
- point the bundled probes at the ingress, when they call a port it is not published on;
- when a disk is nearly full, remove the images of earlier OneUptime versions that no container uses.

In a script, `npm run doctor -- --fix --yes` makes them all without asking. `--fix` never changes `DATABASE_PASSWORD`, `ENCRYPTION_SECRET`, `ONEUPTIME_SECRET`, `HOST`, `PROVISION_SSL` or `SERVER_PRODUCTS`, never removes a volume or any data, never runs, skips or undoes a migration, never moves OneUptime to an older version, and never switches to or from the low-RAM override. For those it says what to do.

وقتی چیزی با علامت ✗ باید درست شود، با کد `1` تمام می‌شود تا یک اسکریپت بتواند اجرایش کند. Admin Dashboard آنچه OneUptime دربارهٔ خودش می‌بیند را بالای **سلامت OneUptime** نشان می‌دهد و در Kubernetes آن را `HelmChart/Public/diagnose.sh` چاپ می‌کند و سپس نشانی‌ای را که کاربران باز می‌کنند و گواهی آن را بررسی می‌کند.

OneUptime's background jobs check what it sees of itself every 5 minutes, and keep what they find for 90 days. **سلامت OneUptime** shows the last check, with since when each problem has been there and what cleared in the last 24 hours, and its History page shows the last 30 days: when each problem began, when it cleared, and each day's share of checks that found nothing to fix. The History also shows what changed on the server: each `app` or `worker` process that started, with the version it runs, each version change, each migration run, and each save of the server settings, with the names of the settings and who saved them, never their values. A problem that began within 2 hours after a version change, a settings change or a migration run is shown with it. If the last check is more than 15 minutes old, both pages say so: check that the `app` service, or the `worker` service of the scale overlay, is running. Re-check on the page, `npm run doctor` and `diagnose.sh` always check right away.

برنامه هنگام شروع، به‌جای راه‌اندازی دوباره، منتظر PostgreSQL، Valkey و ClickHouse می‌ماند تا هر کدام پاسخ دهد. هر بار که دوباره تلاش می‌کند، در لاگ خود می‌نویسد منتظر کدام است، چرا، و چه چیزی را باید بررسی کنید. doctor همان علت را نشان می‌دهد:

```text
Waiting for Valkey at valkey:6379: authentication failed (WRONGPASS). Check VALKEY_PASSWORD in config.env (Helm: valkey.auth.password, or externalValkey.password or its existingSecret). Trying again in 20 s.
```

آنچه را این خط نام می‌برد درست کنید، سپس `npm start` را اجرا کنید. اگر می‌خواهید برنامه به‌جای آن پس از مدتی متوقف شود، `DATASTORE_BOOT_WAIT_TIMEOUT_MS` را در `config.env` برابر آن مدت به میلی‌ثانیه قرار دهید.

خطایی که کد برنامه آن را نمی‌گیرد، برنامه را متوقف می‌کند و Docker دوباره آن را اجرا می‌کند: برنامه نمی‌تواند بداند خطا چه چیزی را نیمه‌کاره گذاشته است. برنامه پیش از توقف تا ۱۰ ثانیه وقت می‌گذارد تا هر چه را می‌تواند تمام کند. سپس در گزارش آن خطی هست که با `Uncaught exception` شروع می‌شود و می‌گوید خطا در کجای کد رخ داده است. `npm run doctor -- --logs` آن را نشان می‌دهد. اگر می‌خواهید برنامه پس از چنین خطایی به‌جای آن به کار خود ادامه دهد، `EXIT_ON_UNCAUGHT_EXCEPTION=false` را در `config.env` قرار دهید.

### Read it from a script

For a script, a scheduled check or a support ticket, the doctor prints its run as one JSON document, and exits with the code it exits with without it:

```bash
npm run --silent doctor -- --json
```

`--silent` keeps npm's own first lines out of the output. The document follows `Scripts/Install/DoctorReport.schema.json` in the `oneuptime` folder:

| Field | What it holds |
| --- | --- |
| `schemaVersion` | `1`. |
| `tool` | `npm-run-doctor`, `diagnose-sh` for `diagnose.sh` on Kubernetes, or `quickstart-doctor` for the standalone quickstart's doctor. |
| `version` | The version OneUptime said it runs, or `null` when it did not answer. |
| `checkedAt` | When the doctor ran, in UTC. |
| `target` | What it checked: `kind` (`docker-compose`, `docker-compose-quickstart` or `kubernetes`), with the folder and `HOST`, or the context, namespace, release and host. |
| `findings` | Each finding: its `id`, its `level` (`fix`, `warn`, `note` or `ok`), its `source` (`server` for what OneUptime found of itself, `host` for the doctor's own checks), its `component`, its `title`, its `fix` (or `null`) and its `details`. |
| `skipped` | Each check that could not run, with why: its `id`, `source`, `component`, `title` and `fix`. |
| `summary` | The line the doctor ends with. |
| `exitCode` | `0`, `1` or `2`: the code it exits with. |

Each finding's `id`, such as `disk-low` or `setup-email`, stays the same from version to version, whatever its words say, so match on it, never on `title`. OneUptime's own findings keep the id OneUptime gives them. While `schemaVersion` is `1`, fields and ids may be added, and none is renamed or removed.

For a cron job that should mail only when something is wrong:

```bash
npm run --silent doctor -- --quiet
```

It prints nothing when all is well, and otherwise what needs attention, worst first, each with its fix. `--fix` does not run with `--json` or `--quiet`, as it asks before each fix. On Kubernetes, `diagnose.sh --json` and `diagnose.sh --quiet` do the same, and on the standalone quickstart its doctor does, with `-T` so Docker Compose gives it no terminal: `docker compose -f compose.quickstart.yml run --rm -T doctor --json`.

## Watch OneUptime from outside

OneUptime tells its master admins when its email, its probes or its databases fail, but it tells them from inside. When the server stops, or PostgreSQL, Valkey or the background workers do, nothing inside it can tell anyone. So watch it from somewhere else too: from OneUptime Cloud, from a second OneUptime, or from any uptime service.

### Send a heartbeat

A heartbeat is a request OneUptime sends every minute while it is well: PostgreSQL, ClickHouse and Valkey answer, and a server takes its background jobs. When any of them stops, so do the requests, and whoever watches them is told.

1. On OneUptime Cloud or another OneUptime, [create an Incoming Request monitor](/docs/monitor/incoming-request-monitor#creating-an-incoming-request-monitor) that goes offline when no request comes in, as in [Alert when pings stop](/docs/monitor/incoming-request-monitor#mark-as-offline-if-no-heartbeat-in-10-minutes-a-dead-mans-switch). Copy its heartbeat URL.
2. Put the URL in `config.env`:

   ```bash title="config.env"
   SELF_HEARTBEAT_URL=https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
   ```

3. Run `npm start`.

On the standalone quickstart, put the same line in the `.env` file beside `compose.quickstart.yml`, and run `docker compose -f compose.quickstart.yml up -d` again.

Each request is a POST of the OneUptime version the server runs, and nothing else. The top of **OneUptime Health** in the Admin Dashboard shows when the last one was sent and what the URL answered. With `SELF_HEARTBEAT_URL` empty, OneUptime sends none.

The requests carry no secret header, so create the monitor in a project that does not [require a secret on every request](/docs/monitor/incoming-request-monitor#require-a-secret-on-every-request): one that does answers them `401`.

### Check its address

`https://<HOST>/status/health` answers `200` while nothing on **OneUptime Health** needs fixing, and `503` while something does, or while OneUptime cannot tell. It needs no sign-in, so it says no more than `ok`, `degraded` or `unknown`. Point an HTTP monitor at it. To watch one part at a time:

| Address | Answers `200` while |
| --- | --- |
| `/status/health` | Nothing on **OneUptime Health** needs fixing. |
| `/status/ready` | The app is ready, and reaches PostgreSQL and Valkey. |
| `/status/database` | PostgreSQL answers. |
| `/status/global-cache` | Valkey answers. |
| `/status/analytics-database` | ClickHouse answers. |

An address answers only while the server does: when the whole server is down, only the heartbeat's silence says so. Use both.

OneUptime's background jobs check what it sees of itself every 5 minutes, and keep what they find for 90 days. **OneUptime Health** shows the last check, with since when each problem has been there and what cleared in the last 24 hours, and its History page shows the last 30 days: when each problem began, when it cleared, and each day's share of checks that found nothing to fix. The History also shows what changed on the server: each `app` or `worker` process that started, with the version it runs, each version change, each migration run, and each save of the server settings, with the names of the settings and who saved them, never their values. A problem that began within 2 hours after a version change, a settings change or a migration run is shown with it. If the last check is more than 15 minutes old, both pages say so: check that the `app` service, or the `worker` service of the scale overlay, is running. Re-check on the page, `npm run doctor` and `diagnose.sh` always check right away.

As it starts, the app waits for PostgreSQL, Valkey and ClickHouse until each one answers, instead of restarting. Each time it tries again, its log says which one it waits for, why, and what to check. The doctor shows the same cause:

```text
Waiting for Valkey at valkey:6379: authentication failed (WRONGPASS). Check VALKEY_PASSWORD in config.env (Helm: valkey.auth.password, or externalValkey.password or its existingSecret). Trying again in 20 s.
```

Fix what the line names, then run `npm start`. To have the app stop after a time instead, set `DATASTORE_BOOT_WAIT_TIMEOUT_MS` in `config.env` to that time in milliseconds.

An error that the app's code does not catch stops the app, and Docker starts it again: the app cannot know what the error left half done. Before it stops, it takes up to 10 seconds to finish what it can. Its log then has a line that starts with `Uncaught exception` and says where in the code the error happened. `npm run doctor -- --logs` shows it. To keep the app running after such an error instead, set `EXIT_ON_UNCAUGHT_EXCEPTION=false` in `config.env`.

## عیب‌یابی

با `npm run doctor` شروع کنید: بیشتر مشکلات زیر را همراه با راه‌حلشان نام می‌برد.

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
`npm start` runs the doctor when it ends this way, and prints what it finds below the message: the service that is not ready, the last lines of its log, and the fix. To run it again, in the `oneuptime` folder:

```bash
npm run doctor
```

بررسی پایانی `npm start` پیش از پاسخ دادن OneUptime دست کشید. نخستین اجرا، در حالی که ایمیج‌ها دانلود و پایگاه‌های داده ساخته می‌شوند، ممکن است بیشتر از زمان انتظار بررسی طول بکشد. ببینید چه چیزهایی در حال اجرا هستند و لاگ‌ها را بخوانید:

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

وقتی سفارشی شکست بخورد، برنامه خطایی ثبت می‌کند که با `CoreSSL:EnsurePrimaryHostCertificate` شروع می‌شود و پس از آن دلیلش می‌آید:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep -A 5 CoreSSL
```
:::

:::details پس از جابه‌جایی پورت ingress، پراب همراه وضعیت قطع‌شده را نشان می‌دهد
Admin Dashboard پراب را زیر **تنظیمات** > **مشترک با همه پروژه‌ها** > **پراب‌های سراسری** فهرست می‌کند. پراب از راه `GLOBAL_PROBE_1_ONEUPTIME_URL` به OneUptime می‌رسد که به‌طور پیش‌فرض `http://localhost` (پورت ۸۰) است. تا وقتی این نشانی به `localhost` اشاره کند، `npm start` آن را به پورت ingress می‌برد. اگر آن را روی نشانی دیگری گذاشته‌اید، یا OneUptime را با Docker CLI اجرا کرده‌اید، آن را روی پورت تازهٔ ingress بگذارید، برای نمونه `http://localhost:8080`، و OneUptime را دوباره راه‌اندازی کنید.
:::

:::details You need one service's DEBUG lines
In the Admin Dashboard, open **سلامت OneUptime > لاگ‌های عیب‌یابی** and raise the log level of one service: the app, the worker, the telemetry writer, the global probes or the global Runner. Choose a level and for how long: 15 minutes, 1 hour or 4 hours. Nothing restarts, so what you are debugging stays as it is. The app, the worker and the telemetry writer log at that level within 10 seconds; the bundled probes and the global Runner do from their next check-in, within a minute. Each goes back to `LOG_LEVEL` by itself when the time is up, or when you choose **Back to LOG_LEVEL now**. **لاگ‌های نمونه** records who raised which level, and when it went back. DEBUG lines can hold sensitive data, so raise the level only as long as you need it.

To keep one service at a level of its own, set its variable in `config.env` and run `npm start`: `APP_LOG_LEVEL`, `GLOBAL_PROBE_1_LOG_LEVEL`, `GLOBAL_PROBE_2_LOG_LEVEL` or `GLOBAL_RUNNER_LOG_LEVEL`, and with `docker-compose.scale.yml`, `WORKER_LOG_LEVEL` and `TELEMETRY_WRITER_LOG_LEVEL`. Empty, each follows `LOG_LEVEL`.
:::

:::details An error message gives a reference
The reference, such as `1a2b3c4d`, is the start of the id of the request that failed, and OneUptime's answer to that request names the whole id in its `X-Request-Id` header. The ingress and the app both write the id on their lines of the request: the ingress at the end of its access line, as `req=` and the id, and the app after the time and level of each line it writes while answering, as `[ref 1a2b3c4d]`. The app writes an error with its stack, on a line of its own that names the reference, so a search of both logs for the reference shows what failed and where:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app ingress | grep -i -A 20 1a2b3c4d
```

With `LOG_FORMAT=json`, each of the app's lines holds the reference in its `reference` field, and the whole id in `requestId`.

A proxy in front of OneUptime can send an id of its own in `X-Request-Id`, so that its logs name the same request. OneUptime keeps an id that starts with eight hexadecimal digits and goes on with up to 120 letters, digits, dots, dashes, underscores or colons, such as a UUID, and replaces any other id with one of its own.
:::

## گام‌های بعدی

:::cards
- [راه‌اندازی سرور را تمام کنید](/docs/installation/self-hosting-guide#راهاندازی-سرور-را-تمام-کنید): ایمیل، سپس پیامک و تماس، هر کدام با یک آزمایش.
- [شروع سریع](/docs/introduction/quickstart): نخستین مانیتور، نخستین سیاست آماده‌به‌کار و نخستین صفحهٔ وضعیت شما.
- [ارتقای OneUptime](/docs/installation/upgrading): آنچه هر نسخهٔ اصلی از شما می‌خواهد.
- [معماری خودمیزبان](/docs/self-hosted/architecture): اجزا چگونه کنار هم قرار می‌گیرند.
:::
