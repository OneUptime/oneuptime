# نصب ایزوله (air-gapped)

روی یک خوشهٔ Kubernetes که هیچ مسیری به اینترنت ندارد، یا روی سروری اختصاصی با [Docker Compose](#docker-compose)، OneUptime را نصب کنید. ایمیج‌های یک نسخه و چارت Helm امضاشدهٔ آن را به شبکهٔ ایزوله می‌برید، چارت را به رجیستری خودتان ارجاع می‌دهید و پروانهٔ Enterprise Edition را به‌صورت آفلاین فعال می‌کنید. ایمیج‌ها و چارت همان‌هایی هستند که هر نصب دیگری به کار می‌برد: نسخهٔ جداگانه‌ای برای شبکه‌های ایزوله وجود ندارد.

:::cards
- [نسخه را به شبکهٔ ایزوله ببرید](#نسخه-را-به-شبکهٔ-ایزوله-ببرید): یک اسکریپت همهٔ ایمیج‌ها و چارت را ذخیره می‌کند و آن‌ها را در رجیستری شما بارگذاری می‌کند.
- [از رجیستری خود نصب کنید](#از-رجیستری-خود-نصب-کنید): مقادیری که چارت را به منابع درون شبکه هدایت می‌کنند.
- [پروانهٔ Enterprise Edition را آفلاین فعال کنید](#پروانهٔ-enterprise-edition-را-آفلاین-فعال-کنید): یک توکن امضاشده که درون خود نصب بررسی می‌شود.
- [آنچه هنوز به بیرون وصل می‌شود](#آنچه-هنوز-به-بیرون-وصل-میشود): هر اتصالی که باقی مانده، و آنچه به‌جای آن به کار ببرید.
- [Docker Compose](#docker-compose): یک سرور تکی را از یک بسته، یا از رجیستری خودتان، نصب و به‌روزرسانی کنید.
:::

## پیش از شروع

- **یک رایانهٔ متصل** که به اینترنت دسترسی دارد، با [Helm 3](https://helm.sh/docs/intro/install/) و یکی از `crane`، `skopeo` یا `docker` برای کپی کردن ایمیج‌ها.
- **یک رجیستری درون شبکهٔ ایزوله** که خوشهٔ شما ایمیج‌ها را از آن می‌کشد، و اگر اطلاعات ورود بخواهد، یک راز Kubernetes برای کشیدن ایمیج (pull secret) از آن.
- **یک رایانه درون شبکهٔ ایزوله** که به آن رجیستری دسترسی دارد، با همان ابزار ایمیج، و `helm` و `kubectl` برای خوشه.

## نسخه را به شبکهٔ ایزوله ببرید

:::steps
### اسکریپت را دانلود کنید

روی رایانهٔ متصل، اسکریپتی را دانلود کنید که هر OneUptime، از جمله OneUptime Cloud، ارائه می‌دهد:

```bash
curl -fsSL https://oneuptime.com/install/air-gapped -o air-gap.sh
```

### ببینید نسخه چه چیزهایی را اجرا می‌کند

```bash
bash air-gap.sh images --version 14.0.102
```

این فرمان چارت نسخه را دانلود می‌کند و هر ایمیجی را که نسخه اجرا می‌کند چاپ می‌کند: ایمیج‌های خود OneUptime، و ایمیج‌های PostgreSQL، ClickHouse و Valkey که چارت مستقر می‌کند. `--values values.yaml` را اضافه کنید تا ایمیج‌های هر چیزی که مقادیر شما روشن می‌کنند، مانند PgBouncer، vLLM یا اپراتورهای پایگاه داده، هم فهرست شوند، و برای Enterprise Edition، `--edition enterprise` را.

### امضاها را بررسی کنید

تا وقتی هنوز به Sigstore دسترسی دارید، بررسی کنید که هر ایمیج و چارت همان‌هایی باشند که OneUptime منتشر کرده است: [امنیت زنجیرهٔ تأمین](/docs/self-hosted/supply-chain-security) را ببینید.

### بسته را ذخیره کنید

```bash
bash air-gap.sh save --version 14.0.102 --values values.yaml
```

این فرمان پوشهٔ `oneuptime-air-gap-14.0.102` را می‌نویسد: هر ایمیج به‌صورت یک فایل، چارت همراه با امضایش، `diagnose.sh` که نصب را پس از راه‌افتادن بررسی می‌کند، و `SHA256SUMS`، یک checksum برای هر فایل. ایمیج‌های `linux/amd64` را ذخیره می‌کند؛ برای یک خوشهٔ Arm، `--platform linux/arm64` را اضافه کنید.

### پوشه را منتقل کنید

کل پوشه را به هر روشی که شبکهٔ شما اجازه می‌دهد به درون شبکهٔ ایزوله کپی کنید. در آن سو، هیچ چیز درون آن به اینترنت نیاز ندارد.

### آن را به رجیستری خود بفرستید

روی رایانهٔ درون شبکهٔ ایزوله:

```bash
bash air-gap.sh push --bundle oneuptime-air-gap-14.0.102 --registry registry.example.com
```

این فرمان نخست هر فایل را با `SHA256SUMS` مقایسه می‌کند و اگر یکی متفاوت باشد، بی‌آنکه چیزی بفرستد متوقف می‌شود. سپس هر ایمیج را با همان نام و تگ زیر رجیستری شما می‌فرستد و مقادیری را چاپ می‌کند که چارت را به آن هدایت می‌کنند. اگر `crane` یا `skopeo` باید به رجیستری‌ای برسند که گواهی‌اش را معتبر نمی‌دانند، `--insecure` را اضافه کنید.
:::

## از رجیستری خود نصب کنید

این مقادیر با یک تنظیم، `global.imageRegistry`، همهٔ ایمیج‌ها را به رجیستری شما منتقل می‌کنند و هر اتصالی را که OneUptime خودبه‌خود برقرار می‌کند خاموش می‌کنند:

```yaml title="values.yaml"
global:
  imageRegistry: registry.example.com
image:
  tag: "14.0.102"
imagePullSecrets:
  - name: internal-registry
updateCheck:
  disabled: true
instanceCheckIn:
  disabled: true
dnsConfig:
  nameservers: []
probes:
  one:
    allowPrivateNetworkMonitors: true
    internetAccessCheckEnabled: false
webhooks:
  allowPrivateNetwork: true
```

| تنظیم | چه می‌کند |
| --- | --- |
| `global.imageRegistry` | ایمیج‌های OneUptime (از جمله ایمیج Runner، که جاب‌های kubectl چارت هم آن را اجرا می‌کنند) و ایمیج‌های PostgreSQL، ClickHouse، Valkey، PgBouncer و vLLM را با نام‌هایی که `air-gap.sh push` به کار برده است از رجیستری شما می‌گیرد. |
| `image.tag` | نسخه‌ای را که منتقل کرده‌اید ثابت نگه می‌دارد. |
| `imagePullSecrets` | به هر پادی که چارت اجرا می‌کند، راز کشیدن ایمیج رجیستری شما را می‌دهد. |
| `updateCheck.disabled` | بررسی روزانهٔ نسخه‌های تازه و اطلاعیه‌های امنیتی را، که با API مربوط به GitHub انجام می‌شود، متوقف می‌کند. [بررسی‌های به‌روزرسانی و امنیت](/docs/self-hosted/update-checks) را ببینید. |
| `instanceCheckIn.disabled` | تماس روزانه با `oneuptime.com` را متوقف می‌کند، و همچنین پیشنهاد فرم ثبت‌نام برای دریافت ایمیل‌های اطلاع‌رسانی نسخه‌ها از آن را. |
| `dnsConfig.nameservers` | سرورهای DNS عمومی را که پراب‌ها به‌عنوان جایگزین به سراغشان می‌روند کنار می‌گذارد، تا هر جست‌وجوی DNS روی DNS خود شما بماند. |
| `probes.one.internetAccessCheckEnabled` | نمی‌گذارد پراب از سایت‌های شناخته‌شده، مانند `google.com`، بپرسد که هنوز به اینترنت می‌رسد یا نه: هر بررسی ناموفق را همان‌طور که هست گزارش می‌کند. روی یک [پراب سفارشی](/docs/probe/custom-probe) درون شبکهٔ ایزوله، `PROBE_INTERNET_ACCESS_CHECK_ENABLED=false` را تنظیم کنید. |
| `probes.one.allowPrivateNetworkMonitors`، `webhooks.allowPrivateNetwork` | به مانیتورها و وب‌هوک‌ها اجازه می‌دهد به نشانی‌های خصوصی برسند، و هر نشانی درون شبکهٔ ایزوله خصوصی است. [دسترسی به شبکه خصوصی](/docs/self-hosted/private-network-access) را ببینید. |

برای Enterprise Edition، `type: enterprise-edition` را زیر `image` اضافه کنید. سپس از چارت درون بسته نصب کنید:

```bash
helm install oneuptime oneuptime-air-gap-14.0.102/chart/oneuptime-14.0.102.tgz \
  --namespace oneuptime --create-namespace -f values.yaml
```

> [!NOTE]
> مقدار `global.imageRegistry` ایمیجی را که نامش از پیش یک رجیستری دارد، مانند `ghcr.io/cloudnative-pg/postgresql` از CloudNativePG، همان‌طور که هست رها می‌کند. فرمان `air-gap.sh push` این ایمیج‌ها را فهرست می‌کند: مقداری را که هر کدام را نام می‌برد، مانند `postgresOperator.cnpg.imageName`، روی رونوشت آن در رجیستری خودتان بگذارید. اپراتورهایی که چارت می‌تواند نصب کند (KEDA، CloudNativePG و اپراتور ClickHouse ساخت Altinity) رجیستری خود را از مقادیر خودشان می‌گیرند.

## پروانهٔ Enterprise Edition را آفلاین فعال کنید

نصبی از Enterprise Edition که هیچ مسیری به بیرون ندارد، به‌جای کلید پروانه با یک توکن پروانهٔ امضاشده فعال می‌شود. یک مدیر ارشد **شناسهٔ نمونه** را در **Admin Dashboard** > **تنظیمات** > **پروانه** می‌خواند، و OneUptime برای همان نمونه توکنی صادر می‌کند. نصب، توکن را با کلیدهای امضایی که درون نسخه ساخته شده‌اند بررسی می‌کند و هرگز با OneUptime تماس نمی‌گیرد. [فعال‌سازی آفلاین](/docs/self-hosted/enterprise#فعالسازی-آفلاین-نصبهای-جدا-از-شبکه) را ببینید.

## ارتقا

ارتقاها از همین مسیر می‌گذرند. بستهٔ نسخهٔ بعدی را با `air-gap.sh save --version` ذخیره کنید، آن را منتقل کنید، به رجیستری بفرستید، `image.tag` را تغییر دهید، و پیش از اجرای `helm upgrade` با چارت تازه، یادداشت‌های آن نسخه را در [ارتقا](/docs/installation/upgrading) بخوانید. چارت مهاجرت‌های پایگاه داده را در جابی مخصوص خودش، درون خوشهٔ شما، اجرا می‌کند.

## Docker Compose

سروری که OneUptime را با [Docker Compose](/docs/installation/docker-compose) اجرا می‌کند، هر نسخه را در بسته‌ای مخصوص خودش منتقل می‌کند: هر ایمیجی که فایل‌های compose آن اجرا می‌کنند، از جمله ایمیج‌های پایگاه‌های داده و پشتیبان‌گیری، و فایل‌های نسخه، که `npm start` و `npm run update` آن‌ها را اجرا می‌کنند. همان اسکریپت آن را روی رایانهٔ متصل ذخیره و روی سرور بارگذاری می‌کند. روی رایانهٔ متصل به git و یک ابزار ایمیج نیاز دارد، نه Helm؛ سرور همان چیزی را لازم دارد که هر نصب Docker Compose لازم دارد: Docker همراه با Docker Compose، git و Node.js.

:::steps
### نسخه را ذخیره کنید

روی رایانهٔ متصل:

```bash
bash air-gap.sh save --compose --version 14.0.102
```

این فرمان پوشهٔ `oneuptime-air-gap-14.0.102` را می‌نویسد: هر ایمیج به‌صورت یک فایل، فایل‌های نسخه به‌صورت یک مخزن git که فقط همان یک نسخه را در خود دارد، و `SHA256SUMS`. برای Enterprise Edition، `--edition enterprise` را اضافه کنید، و برای یک سرور Arm، `--platform linux/arm64` را. گزینهٔ `--source` فایل‌های نسخه را به‌جای GitHub از رونوشت خودتان از مخزن OneUptime می‌گیرد.

### آن را منتقل کنید

کل پوشه را به هر روشی که شبکهٔ شما اجازه می‌دهد به سرور کپی کنید.

### آن را نصب کنید

روی سرور:

```bash
bash air-gap.sh load --bundle oneuptime-air-gap-14.0.102 --install oneuptime
```

این فرمان نخست هر فایل را با `SHA256SUMS` مقایسه می‌کند، و اگر یکی متفاوت باشد، بی‌آنکه چیزی را تغییر دهد متوقف می‌شود. سپس هر ایمیج را با نامی که فایل‌های compose آن را با آن اجرا می‌کنند در Docker بارگذاری می‌کند، فایل‌های نسخه را در پوشهٔ تازهٔ `oneuptime` قرار می‌دهد و `config.env` آن را می‌نویسد، با `APP_TAG` که روی همان نسخه تنظیم شده است. `HOST` و تنظیمات زیر را در آن تنظیم کنید، سپس OneUptime را راه بیندازید: `cd oneuptime && npm start`.
:::

این تنظیمات در `config.env` هر اتصالی را که OneUptime خودبه‌خود برقرار می‌کند خاموش می‌کنند، همان‌طور که مقادیر چارت در بالا این کار را می‌کنند:

```bash title="config.env"
DISABLE_UPDATE_CHECK=true
DISABLE_INSTANCE_CHECK_IN=true
GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED=false
PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true
ALLOW_PRIVATE_NETWORK_WEBHOOKS=true
```

اتصال‌هایی که باقی می‌مانند همان‌هایی هستند که در [آنچه هنوز به بیرون وصل می‌شود](#آنچه-هنوز-به-بیرون-وصل-میشود) آمده‌اند. تنظیمات آن‌ها هم در `config.env` است: `DISABLE_MCP_OAUTH_CLIENT_ID_METADATA_DOCUMENTS=true` برای ورود MCP، `GLOBAL_PROBE_1_CERTIFICATE_REVOCATION_CHECK_ENABLED=false` برای بررسی‌های لغو گواهی، و `CLAMAV_PRIVATE_MIRROR`، `CLAMAV_DISABLE_FRESHCLAM=true` یا `CLAMAV_HOST` برای ClamAV.

### به‌روزرسانی از یک بسته

نسخهٔ بعدی را به همان روش ذخیره کنید، پوشه‌اش را منتقل کنید و در پوشهٔ نصب اجرا کنید:

```bash
ONEUPTIME_UPDATE_BUNDLE=/path/to/oneuptime-air-gap-14.0.103 npm run update
```

پیش از آنکه چیزی را تغییر دهد، `npm run update` هر فایل بسته را با `SHA256SUMS` مقایسه می‌کند، و بررسی می‌کند که بسته همان نسخه‌ای را دارد که این نصب اجرا می‌کند، برای پردازندهٔ این سرور. سپس فایل‌های نسخه را به‌جای GitHub از بسته می‌گیرد، با همان بررسی‌هایی که هر به‌روزرسانی انجام می‌دهد: بررسی نسخهٔ اصلی، پشتیبان‌گیری و فضای آزاد دیسک. ایمیج‌ها را پیش از جابه‌جا شدن فایل‌ها در Docker بارگذاری می‌کند، `docker compose pull` را اجرا نمی‌کند، `APP_TAG` را روی نسخه می‌گذارد و آن را راه می‌اندازد. نخست یادداشت‌های نسخه را در [ارتقا](/docs/installation/upgrading) بخوانید، و هر بار فقط یک نسخهٔ اصلی جلو بروید، با یک بسته برای هر کدام. فرمان `npm run rollback` به همان روش، از بستهٔ نسخه‌ای که به آن برمی‌گردد، به عقب برمی‌گردد: `ONEUPTIME_UPDATE_BUNDLE=/path/to/oneuptime-air-gap-14.0.102 npm run rollback`.

وقتی `npm run update` به GitHub دسترسی ندارد و بسته‌ای هم ندارد، همین را می‌گوید، و اینکه چگونه از یک بسته به‌روزرسانی کنید، و چیزی را تغییر نمی‌دهد.

### از رجیستری خودتان استفاده کنید

برای اینکه ایمیج‌ها به‌جای آن از رجیستری‌ای درون شبکهٔ ایزوله کشیده شوند، بسته را مانند چارت به آن بفرستید:

```bash
bash air-gap.sh push --bundle oneuptime-air-gap-14.0.102 --registry registry.example.com
```

سپس `IMAGE_REGISTRY` را در `config.env` روی رجیستری بگذارید، همان‌طور که `push` آن را چاپ می‌کند:

```bash title="config.env"
IMAGE_REGISTRY=registry.example.com
```

آن‌گاه Docker Compose هر ایمیج را، از جمله ایمیج‌های پایگاه‌های داده، با نام‌هایی که Docker Hub به آن‌ها می‌دهد از آن می‌کشد، مانند `registry.example.com/oneuptime/app:14.0.102` و `registry.example.com/postgres:15`. اسکریپت‌های `backup.sh` و `restore.sh` و کپی پشتیبان‌ها به بیرون از سرور هم ایمیج‌های خود را از آن می‌گیرند. رجیستری‌ای که مسیر دارد، مانند `registry.example.com:5000/oneuptime`، به همان شکل کار می‌کند. اگر خالی باشد، ایمیج‌ها از Docker Hub می‌آیند.

فایل‌های نسخه همچنان در بستهٔ آن منتقل می‌شوند: `ONEUPTIME_UPDATE_BUNDLE=<folder> npm run update` آن‌ها را از بسته می‌گیرد و ایمیج‌هایش را هم با نام‌های رجیستری شما بارگذاری می‌کند، پس هیچ ایمیجی کشیده نمی‌شود. اگر آینه‌ای از مخزن OneUptime درون شبکهٔ ایزوله `origin` نصب باشد، `npm run update` فایل‌ها را از آینه می‌گیرد و ایمیج‌ها را از رجیستری شما می‌کشد، به شرط آنکه نسخه را پیش‌تر به آنجا فرستاده باشید.

## آنچه هنوز به بیرون وصل می‌شود

با مقادیر بالا، OneUptime خودبه‌خود هیچ اتصالی به بیرون از شبکهٔ شما برقرار نمی‌کند. آنچه باقی می‌ماند فقط وقتی به بیرون وصل می‌شود که کسی آن را راه‌اندازی کند یا به کار ببرد:

| اتصال | چه زمانی | درون شبکهٔ ایزوله |
| --- | --- | --- |
| پوش برنامهٔ موبایل | کسی با برنامهٔ موبایل OneUptime به این سرور وارد می‌شود: پوش از راه رلهٔ پوش OneUptime در `oneuptime.com` می‌رود، یا از راه Expo با توکن خودتان. | به‌جای آن، افراد را با ایمیل، وب‌هوک یا یک سرور چت در شبکهٔ خودتان فرا بخوانید. [اعلان‌های پوش](/docs/self-hosted/push-notifications) را ببینید. برنامه روی گوشی Android می‌تواند فراخوان‌هایش را از راه سرور پوشی که خودتان راه می‌اندازید بگیرد: [به گوشی‌های بدون Google فراخوان بفرستید](/docs/self-hosted/push-notifications#پوش-در-شبکهٔ-ایزوله-با-unifiedpush) را ببینید. برای رساندن هشدارها به موبایل در شبکهٔ ایزوله، بدون APNs/FCM، می‌توانید با [کانال‌های اعلان سفارشی](/docs/self-hosted/custom-notification-channels#انتقال-با-بروکر-mqtt) در Enterprise Edition مستقیماً در یک بروکر MQTT داخلی هم منتشر کنید. برای هشدار دادن روی دستگاه‌های Android مدیریت‌شده با MDM، آن را با [قالب Android MQTT On-Call Companion](https://github.com/OneUptime/oneuptime/tree/{{RELEASE_GIT_REF}}/Examples/android-mqtt-oncall-companion) همراه کنید که قابل ممیزی، بدون GMS و کاملاً به زبان Kotlin است. |
| بررسی‌های DNSSEC مانیتورهای DNS | مانیتور DNS که سرور DNS مخصوص خودش را ندارد، DNSSEC را با `8.8.8.8` بررسی می‌کند. | به هر مانیتور DNS، سرور DNS خودتان را بدهید. |
| مانیتورهای دامنه | داده‌های ثبت را از سرورهای RDAP رجیستری‌های دامنه می‌خوانند، که از راه IANA پیدا می‌شوند. | از مانیتورهای دامنه استفاده نکنید. |
| بررسی‌های لغو گواهی | برای مانیتور یک نشانی `https`، پراب از صادرکنندهٔ گواهی، در نشانی‌ای که گواهی نام می‌برد، می‌پرسد که آیا آن را لغو کرده است. | برای گواهی‌های مرجع صدور گواهی خودتان، که درون شبکهٔ ایزوله پاسخ می‌دهد، آن‌ها را روشن بگذارید. برای گواهی‌های یک مرجع عمومی، `probes.one.certificateRevocationCheckEnabled: false` را تنظیم کنید: وگرنه پراب برای هر صادرکننده‌ای که به آن نمی‌رسد چند ثانیه صبر می‌کند. |
| ورود MCP | فرادادهٔ کلاینت MCP که آن را با یک نشانی معرفی می‌کند، از همان نشانی خوانده می‌شود. | `mcpOAuth.disableClientIdMetadataDocuments: true` را تنظیم کنید. |
| گواهی‌ها | وقتی `ssl.provision` را روشن می‌کنید، نصب برای نشانی خودش از Let's Encrypt گواهی سفارش می‌دهد، و همچنین برای دامنهٔ اختصاصی صفحه وضعیتی که گواهی‌ای برایش بارگذاری نشده است. | نشانی خود نصب را با گواهی خودتان، از `ssl.certificate.existingSecret`، ارائه کنید ([از گواهی خودتان استفاده کنید](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#use-your-own-certificate) را ببینید)، و برای دامنهٔ هر صفحه وضعیت یک گواهی بارگذاری کنید. برای اعتماد به CAهای PKI داخلی در OneUptime، پشتیبان‌گیری‌ها و لایه‌بندی سرد S3/Ceph/MinIO در ClickHouse و دروازه صوتی SIP بدون غیرفعال کردن بررسی TLS، مقدار `ssl.trustedCaBundle` را در Helm یا `TRUSTED_CA_CERTIFICATES_FILE` را در Docker Compose تنظیم کنید. |
| اسکن بدافزار | وقتی `clamav.enabled` روشن است، ClamAV چارت هنگام شروع امضاهایش را از `database.clamav.net` دانلود می‌کند و آن‌ها را به‌روز نگه می‌دارد. | `clamav.privateMirror` را روی یک آینهٔ داخلی امضاهای CVD بگذارید (برای آینه‌های HTTPS با CA داخلی، همراه با `ssl.trustedCaBundle`)، یا `clamav.disableFreshclam: true` را با امضاهای از پیش بارگذاری‌شده در `clamav.existingSignaturesPvc` تنظیم کنید، یا سرویس ClamAV خودتان را اجرا کنید و `clamav.host` را برابر نشانی آن بگذارید. در Docker Compose، `CLAMAV_PRIVATE_MIRROR` یا `CLAMAV_DISABLE_FRESHCLAM=true` را تنظیم کنید. |
| یکپارچه‌سازی‌ها | ایمیل، پیامک و تماس، Slack و Microsoft Teams، مدل‌های هوش مصنوعی میزبانی‌شده: هر کدام فقط وقتی که آن را راه‌اندازی کنید. | از سرور ایمیل خودتان، یک [درگاه پیامک و تماس](/docs/self-hosted/sms-and-call-gateway) و [مدلی که خودتان اجرا می‌کنید](/docs/ai/llm-provider) استفاده کنید. |

[اتصال‌های رو به بیرون از شبکهٔ شما](/docs/self-hosted/architecture#اتصالهای-رو-به-بیرون-از-شبکهٔ-شما) هر اتصالی را که یک نصب خودمیزبان برقرار می‌کند، همراه با صفحهٔ مربوط به هر کدام، فهرست می‌کند.

## عیب‌یابی

:::details فرمان push با "does not match SHA256SUMS" متوقف می‌شود
فایلی در مسیر انتقال تغییر کرده است. پوشه را دوباره کپی کنید؛ `push` تا وقتی همهٔ فایل‌ها مطابقت نداشته باشند چیزی نمی‌فرستد. فرمان‌های `load` و `npm run update` هم به همین شکل، پیش از بارگذاری هر ایمیج یا تغییر هر فایل، متوقف می‌شوند.
:::

:::details پادها در ImagePullBackOff می‌مانند
بررسی کنید که `imagePullSecrets` رازی را نام ببرد که در فضای نام نصب وجود دارد، و اینکه `kubectl describe pod` ایمیجی را زیر رجیستری شما نشان دهد. ایمیجی که هنوز رجیستری دیگری را نام می‌برد، از همان‌هایی است که `global.imageRegistry` دست‌نخورده رها می‌کند: یادداشت زیر [از رجیستری خود نصب کنید](#از-رجیستری-خود-نصب-کنید) را ببینید.
:::

:::details چیز دیگری کار نمی‌کند
اسکریپت `diagnose.sh` بسته را روی رایانه‌ای اجرا کنید که `kubectl` آن به خوشه دسترسی دارد: `bash oneuptime-air-gap-14.0.102/diagnose.sh --namespace oneuptime`. این اسکریپت پادها، پایگاه‌های داده و نشانی‌ای را که افراد باز می‌کنند بررسی می‌کند و می‌گوید چه چیزی را باید درست کنید. [نصب خود را بررسی کنید](/docs/installation/kubernetes#نصب-خود-را-بررسی-کنید) را ببینید.
:::

## گام‌های بعدی

:::cards
- [امنیت زنجیرهٔ تأمین](/docs/self-hosted/supply-chain-security): هر ایمیج و چارت را پیش از انتقال بررسی کنید.
- [راهنمای سخت‌سازی](/docs/self-hosted/hardening): نصب را برای شبکه‌ای مشمول مقررات محکم کنید.
- [نگاشت کنترل‌های NIST SP 800-53](/docs/self-hosted/nist-800-53): آنچه OneUptime پوشش می‌دهد، و آنچه بر عهدهٔ شما می‌ماند.
- [نسخه سازمانی](/docs/self-hosted/enterprise): نسخه‌ها، صدور پروانه و فعال‌سازی آفلاین.
:::
