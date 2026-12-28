# عامل Podman

عامل Podman در OneUptime یک کانتینر است که روی یک میزبان Podman اجرا می‌کنید. آمار و فایل‌های لاگ هر کانتینر روی میزبان را می‌خواند و آن‌ها را به OneUptime می‌فرستد، جایی که میزبان با کانتینرها، متریک‌ها و لاگ‌هایش دیده می‌شود. کانتینر دوم، یعنی عامل هوش مصنوعی Podman، به OneUptime AI اجازه می‌دهد میزبان را بررسی کند. [مانیتورهای Podman](/docs/monitor/podman-monitor) بر پایه آنچه عامل می‌فرستد هشدار می‌دهند.

:::cards
- [نصب عامل](#نصب-عامل): دو کانتینر، با `podman run` یا Podman Compose.
- [آنچه عامل گردآوری می‌کند](#آنچه-عامل-گردآوری-میکند): متریک‌ها و لاگ‌های هر کانتینر.
- [لاگ‌های کانتینر به k8s-file نیاز دارند](#لاگهای-کانتینر-به-درایور-لاگ-k8s-file-نیاز-دارند): Podman مگر آنکه عوضش کنید در journald لاگ می‌نویسد.
- [رفع اشکال](#رفع-اشکال): چرخه‌های راه‌اندازی دوباره، متریک‌های ناموجود، لاگ‌های ناموجود.
:::

## چگونه کار می‌کند

عامل یک OpenTelemetry Collector است که پیکربندی OneUptime درونش ساخته شده است. از راه سوکت API سازگار با Docker در Podman، آمار هر کانتینر را هر ۳۰ ثانیه می‌خواند. فایل‌های لاگ کانتینرها را دنبال می‌کند و همه چیز را با کلید دریافت داده‌ای که به آن می‌دهید از راه OTLP به نشانی OneUptime شما می‌فرستد.

```mermaid title="دو کانتینر روی میزبان Podman شما"
flowchart TB
    containers["کانتینرهای شما"] -->|"آمار و<br/>فایل‌های لاگ"| agent["عامل Podman"]
    agent -->|"OTLP روی HTTPS"| oneuptime["OneUptime"]
    oneuptime -->|"یک حادثه یا هشدار را<br/>بررسی می‌کند"| ai["عامل هوش مصنوعی Podman"]
    ai -->|"فرمان‌های docker<br/>فقط‌خواندنی"| containers
```

میزبان با نخستین داده‌هایش، با نامی که در `PODMAN_HOST_NAME` به آن می‌دهید، خود را ثبت می‌کند. عامل هوش مصنوعی اختیاری است: کنارش بگذارید و کالکتور همان‌طور کار می‌کند.

## پیش از شروع

- Podman 4.0 یا بعد از آن، و دسترسی root روی میزبان.
- سوکت API در Podman در `/run/podman/podman.sock`. آن را با `sudo systemctl enable --now podman.socket` روشن کنید.
- یک کلید دریافت داده. آن را زیر **تنظیمات پروژه** > **تله‌متری و APM** > **کلیدهای دریافت داده** بسازید و مقدارش را کپی کنید.
- HTTPS خروجی از میزبان به نشانی OneUptime شما.
- برای لاگ‌های کانتینر، کانتینرهایی که از درایور لاگ `k8s-file` استفاده می‌کنند. Podman در حالت rootful به‌طور پیش‌فرض در `journald` لاگ می‌نویسد که عامل نمی‌تواند بخواند. ببینید [لاگ‌های کانتینر به درایور لاگ k8s-file نیاز دارند](#لاگهای-کانتینر-به-درایور-لاگ-k8s-file-نیاز-دارند).

## نصب عامل

:::steps
### عامل را اجرا کنید

`YOUR_ONEUPTIME_URL` را با نشانی OneUptime خود، `YOUR_TELEMETRY_INGESTION_TOKEN` را با کلید دریافت داده، و `my-podman-host` را با نامی برای این میزبان مانند `prod-podman-01` جایگزین کنید. میزبان با همین نام در OneUptime دیده می‌شود، پس آن را ثابت نگه دارید: نام تازه یک میزبان تازه ثبت می‌کند.

:::tabs
@tab Podman CLI
```bash
podman run -d \
  --name oneuptime-podman-agent \
  --user 0:0 \
  --restart unless-stopped \
  --memory 640m \
  -v /run/podman/podman.sock:/run/podman/podman.sock:ro \
  -v /var/lib/containers/storage:/var/lib/containers/storage:ro \
  -e ONEUPTIME_URL="YOUR_ONEUPTIME_URL" \
  -e ONEUPTIME_INGESTION_KEY="YOUR_TELEMETRY_INGESTION_TOKEN" \
  -e PODMAN_HOST_NAME="my-podman-host" \
  oneuptime/podman-agent:release
```

سپس [عامل هوش مصنوعی](#عامل-هوش-مصنوعی) را با همان مقدارها کنار آن اجرا کنید. **بررسی‌های هوش مصنوعی به‌طور پیش‌فرض روشن‌اند**: هنگامی که OneUptime AI یک حادثه یا هشدار را روی این میزبان بررسی می‌کند، فرمان‌های فقط‌خواندنی `docker` را از راه عامل هوش مصنوعی و در برابر API سازگار با Docker در Podman اجرا می‌کند و تا اصلاح‌ها را مجاز نکنید هیچ چیزی را تغییر نمی‌دهد. برای نصب بدون بررسی‌های هوش مصنوعی، از این فرمان بگذرید.

```bash
podman run -d \
  --name oneuptime-podman-ai-agent \
  --user 0:0 \
  --restart unless-stopped \
  --read-only --tmpfs /tmp \
  -v /run/podman/podman.sock:/run/podman/podman.sock:ro \
  -e ONEUPTIME_URL="YOUR_ONEUPTIME_URL" \
  -e ONEUPTIME_INGESTION_KEY="YOUR_TELEMETRY_INGESTION_TOKEN" \
  -e ONEUPTIME_AI_AGENT_RESOURCE_TYPE=podman \
  -e PODMAN_HOST_NAME="my-podman-host" \
  oneuptime/resource-ai-agent:{{RESOURCE_AI_AGENT_IMAGE_TAG}}
```
@tab Podman Compose
این را با نام `docker-compose.yml` در پوشه‌ای روی میزبان ذخیره کنید. سرویس دوم [عامل هوش مصنوعی](#عامل-هوش-مصنوعی) است: برای اجرای کالکتور بدون بررسی‌های هوش مصنوعی آن را کنار بگذارید.

```yaml title="docker-compose.yml"
services:
  oneuptime-podman-agent:
    image: oneuptime/podman-agent:release
    container_name: oneuptime-podman-agent
    user: "0:0"
    mem_limit: 640m
    restart: unless-stopped
    depends_on:
      oneuptime-podman-agent-config-check:
        condition: service_completed_successfully
    volumes:
      - /run/podman/podman.sock:/run/podman/podman.sock:ro
      - /var/lib/containers/storage:/var/lib/containers/storage:ro
    environment: &collector-environment
      - ONEUPTIME_URL=YOUR_ONEUPTIME_URL
      - ONEUPTIME_INGESTION_KEY=YOUR_TELEMETRY_INGESTION_TOKEN
      - PODMAN_HOST_NAME=my-podman-host
      # Log operators of your own. Their values go into .env.
      - ONEUPTIME_LOG_OPERATOR_1
      - ONEUPTIME_LOG_OPERATOR_2
      - ONEUPTIME_LOG_OPERATOR_3
      - ONEUPTIME_LOG_OPERATOR_4
      - ONEUPTIME_LOG_OPERATOR_5
    logging:
      driver: json-file
      options:
        max-size: "10m"
        max-file: "3"
  oneuptime-podman-ai-agent:
    image: oneuptime/resource-ai-agent:{{RESOURCE_AI_AGENT_IMAGE_TAG}}
    container_name: oneuptime-podman-ai-agent
    user: "0:0"
    restart: unless-stopped
    read_only: true
    tmpfs:
      - /tmp
    volumes:
      - /run/podman/podman.sock:/run/podman/podman.sock:ro
    environment:
      - ONEUPTIME_URL=YOUR_ONEUPTIME_URL
      - ONEUPTIME_INGESTION_KEY=YOUR_TELEMETRY_INGESTION_TOKEN
      - ONEUPTIME_AI_AGENT_RESOURCE_TYPE=podman
      - PODMAN_HOST_NAME=my-podman-host
  # Checks the configuration, with your log operators, before the agent starts.
  oneuptime-podman-agent-config-check:
    image: oneuptime/podman-agent:release
    container_name: oneuptime-podman-agent-config-check
    command: ["validate", "--config=/etc/otelcol-contrib/config.yaml"]
    environment: *collector-environment
    restart: "no"
```

آن را در همان پوشه اجرا کنید:

```bash
podman compose up -d
```
:::

### بررسی کنید که عامل اجرا می‌شود

```bash
podman ps --filter name=oneuptime-podman-agent
podman logs -f oneuptime-podman-agent
```

پس از شروع کالکتور، لاگ‌ها باید این خط را نشان دهند:

```text
Everything is ready. Begin running and processing data.
```

### میزبان را در OneUptime پیدا کنید

به **محصولات** > **زیرساخت** > **Podman** > **همه میزبان‌ها** بروید. میزبان در حدود یک دقیقه با `PODMAN_HOST_NAME` خود، همراه با کانتینرها، متریک‌ها و لاگ‌هایش دیده می‌شود. عامل هوش مصنوعی در صفحه **عامل هوش مصنوعی** میزبان، و پایین **نمای کلی** آن، وصل‌شده نشان داده می‌شود. صفحهٔ **توپولوژی** میزبان پروژه‌های Compose و کانتینرهایش را روی یک نقشه می‌کشد: [توپولوژی](/docs/telemetry/topology#باز-کردن-نقشهٔ-خود-یک-منبع) را ببینید.
:::

## متغیرهای محیطی

| متغیر | الزامی | توضیح |
| --- | --- | --- |
| `ONEUPTIME_URL` | بله | نشانی OneUptime شما، مانند `https://oneuptime.com` یا نمونه خودمیزبان شما. اگر نمونه فقط HTTP دارد، از `http://` و پورتش استفاده کنید. |
| `ONEUPTIME_INGESTION_KEY` | بله | کلید دریافت داده از **تنظیمات پروژه** > **تله‌متری و APM** > **کلیدهای دریافت داده**. |
| `PODMAN_HOST_NAME` | خیر | نام میزبان در OneUptime. پیش‌فرض آن `podman-host` است، پس به هر میزبان نام خودش را بدهید. |
| `DOCKER_API_VERSION` | خیر | نسخه Docker API که عامل با سوکت Podman با آن سخن می‌گوید. به‌طور پیش‌فرض خالی است: عامل با سوکت بر سر آن مذاکره می‌کند. فقط برای ثابت کردن یک نسخه آن را تنظیم کنید (ببینید [رفع اشکال](#رفع-اشکال)). |
| `ONEUPTIME_LOG_OPERATOR_1` تا `ONEUPTIME_LOG_OPERATOR_5` | خیر | عملگرهای کالکتور خودتان، هر کدام یکی و به‌صورت JSON، برای قالب لاگی که عامل نمی‌خواند. [خواندن قالب لاگ خودتان](#خواندن-قالب-لاگ-خودتان) را ببینید. |

برای تغییر یک مقدار، عامل را بردارید و فرمانش را دوباره اجرا کنید (Podman CLI)، یا `docker-compose.yml` را ویرایش کنید و `podman compose up -d` را اجرا کنید (Podman Compose).

## آنچه عامل گردآوری می‌کند

| داده | چیست |
| --- | --- |
| متریک‌های کانتینر | CPU (مصرف، درصد، محدودسازی)، حافظه (مصرف، حد، درصد)، ورودی/خروجی شبکه و بلوک، مدت کارکرد، راه‌اندازی‌های دوباره و شمار فرایندها، برای هر کانتینر، هر ۳۰ ثانیه. |
| لاگ‌های کانتینر | stdout و stderr هر کانتینر، از فایل `ctr.log` که درایور لاگ `k8s-file` می‌نویسد. |

متریک‌ها و لاگ‌های هر کانتینر زیر سرویسی به نام همان کانتینر ثبت می‌شوند. هر خط لاگ شدتی را از سطحی که نام می‌برد می‌گیرد، مانند `[ERROR]`، `level=warn` یا `{"level":"info"}`، و traceback یک استثنا به‌عنوان `ERROR` شمرده می‌شود. خطی که هیچ سطحی نام نبرد در stdout برابر `INFO` است و در stderr، جایی که برنامه‌ها عیب‌یابی‌های هر سطحی را می‌نویسند، هیچ شدتی ندارد. خط‌هایی که با فاصله یا یک کروشه بسته آغاز شوند به خط پیشین می‌پیوندند، پس یک رد پشته به‌صورت یک رکورد می‌رسد. لاگ‌های خود عامل کنار گذاشته می‌شوند.

[مانیتور Podman](/docs/monitor/podman-monitor#متریکهای-جمعآوریشده) هر متریک و معنایش را فهرست می‌کند.

## آنچه صفحه‌های میزبان نشان می‌دهند

صفحه‌های میزبان هر کانتینر را با یک مجموعه قاعده می‌سنجند، پس نمای کلی، فهرست کانتینرها و صفحه خود یک کانتینر همیشه با هم هم‌خوان‌اند:

- **نمای کلی**: سلامت میزبان کنار اتصالش، و **نیاز به توجه**: کانتینرهایی که خراب‌اند یا نیاز به بررسی دارند، فوری‌ترین اول، هر کدام با دلیل. کانتینری که سیاست راه‌اندازی مجددش آن را در ۱۵ دقیقه بیش از ۳ بار دوباره راه‌اندازی کرده، در حلقه راه‌اندازی مجدد است؛ کانتینری که دوباره راه‌اندازی شده، بیش از ۸۵٪ حافظه‌اش را مصرف می‌کند یا ۱۰ دقیقه یا بیشتر اجرا شده و بعد گزارش‌دهی را متوقف کرده، نیاز به بررسی دارد.
- **کانتینرها**: وضعیت هر کانتینر با همان واژه‌ها و رنگ‌ها، با دلیل، راه‌اندازی‌های مجددش در ۱۵ دقیقه گذشته و زمان آخرین شروعش. کانتینری که متوقف شده تا ۱۵ دقیقه پس از آخرین خوانشش در فهرست می‌ماند: **گزارش‌دهی متوقف شد** برای کانتینری که ۱۰ دقیقه یا بیشتر اجرا شده، **بدون گزارش‌دهی** به رنگ خاکستری برای کاری یا اجرای یک‌باره‌ای که تمام شده است.
- صفحه خود یک کانتینر: آنچه در آن نیاز به بررسی دارد، CPU، حافظه و راه‌اندازی‌های مجددش، آنچه روی آن باز است، هشدارهای کانتینر با یک گام برای روشن کردنشان، و آنچه عامل درباره آن گزارش می‌دهد.

عامل فقط کانتینرهای در حال اجرا را می‌خواند، پس کانتینری که هنگام شروع عامل از پیش متوقف بوده، کد خروج و نتیجه بررسی سلامت نشان داده نمی‌شوند.

## لاگ‌های کانتینر به درایور لاگ k8s-file نیاز دارند

عامل `/var/lib/containers/storage/overlay-containers/*/userdata/ctr.log` را دنبال می‌کند، فایل‌هایی که درایور لاگ `k8s-file` در Podman می‌نویسد (`json-file` در Podman همان درایور است). درایور پیش‌فرض Podman در حالت rootful `journald` است که فایلی برای خواندن به جا نمی‌گذارد، و یک درایور دوردست مانند `syslog` هم همین‌طور. متریک‌های چنین کانتینری همچنان می‌رسند؛ لاگ‌هایش نه.

درایور لاگ یک کانتینر، و پیش‌فرض Podman، را بررسی کنید:

```bash
podman inspect <container> --format '{{.HostConfig.LogConfig.Type}}'
podman info --format '{{.Host.LogDriver}}'
```

یک کانتینر را با `k8s-file` اجرا کنید، یا یک سرویس Compose را به آن ببرید:

```bash
podman run --log-driver k8s-file --log-opt max-size=100m ... <image>
```

```yaml
services:
  my-app:
    image: my-app:latest
    logging:
      driver: "k8s-file"
      options:
        max-size: "100m"
```

یا آن را در `containers.conf` (برای rootful در `/etc/containers/containers.conf` و برای rootless در `~/.config/containers/containers.conf`) پیش‌فرض هر کانتینری کنید که پس از این ساخته می‌شود:

```toml title="containers.conf"
[containers]
log_driver = "k8s-file"
log_size_max = 104857600
```

سپس کانتینرها را دوباره بسازید. یک کانتینر درایور لاگی را که با آن ساخته شده نگه می‌دارد، پس راه‌اندازی دوباره‌اش کافی نیست.

## خواندن قالب لاگ خودتان

عامل سطح‌های قالب‌هایی را می‌خواند که بیشتر برنامه‌ها می‌نویسند. برای قالبی که نمی‌خواند، مانند یک قالب درون‌سازمانی، تا پنج عملگر کالکتور خودتان را به آن بدهید، هر کدام به‌صورت JSON در `ONEUPTIME_LOG_OPERATOR_1` تا `ONEUPTIME_LOG_OPERATOR_5`. این عملگرها روی هر خط لاگ کانتینر اجرا می‌شوند، پس از آنکه عامل کانتینر و جریان آن را خوانده است، و پیش از آنکه سطح خط را بخواند. برای تعیین سطح یک خط، آن را در `attributes.severity_text` به‌صورت واژه‌ای بنویسید که عامل می‌خواند، مانند `ERROR`، `warn` یا `critical`، و خط را به `severity-router`، نخستین گام عامل، بسپارید. عملگری که خودش شدت را تعیین می‌کند، مانند یک `severity_parser`، بازنویسی می‌شود: عامل سطح هر خط را پس از عملگرهای شما می‌خواند.

برای خط‌هایی مانند `<<E>> payment failed` که حرفشان همان سطح است:

```bash
export ONEUPTIME_LOG_OPERATOR_1='{"type":"regex_parser","id":"inhouse-level","if":"body matches \"^<<[DIWEF]>> \"","regex":"^<<(?P<severity_text>[DIWEF])>> "}'
```

کالکتور با عملگری که نمی‌تواند بسازد راه‌اندازی نمی‌شود، پس پیش از آنکه عامل آن‌ها را اجرا کند بررسی‌شان کنید:

- `install.sh`، اگر با این متغیرها اجرا شود، پیش از دست زدن به عامل کنونی‌تان آن‌ها را با `validate` خودِ کالکتور بررسی می‌کند. اگر کالکتور آن‌ها را نپذیرد، اسکریپت با پیام کالکتور متوقف می‌شود و عاملتان به کار ادامه می‌دهد.
- با Podman Compose، آن‌ها را در `.env` کنار `docker-compose.yml` بگذارید، هر مقدار میان تک‌نقل‌قول، و `podman compose up -d` را اجرا کنید. سرویس `oneuptime-podman-agent-config-check` نخست همان بررسی را انجام می‌دهد. وقتی `podman compose` خودِ Docker Compose را اجرا می‌کند، عامل تنها اگر از بررسی بگذرد راه‌اندازی می‌شود؛ podman-compose عامل را هرچه بررسی بگوید راه‌اندازی می‌کند، پس خروجی بررسی را با `podman compose logs oneuptime-podman-agent-config-check` بخوانید. یک `docker-compose.yml` بدون این سرویس آن‌ها را به عامل نمی‌رساند: فایل بخش [عامل را اجرا کنید](#عامل-را-اجرا-کنید) را با مقدارهای خودتان به کار ببرید.
- با Podman CLI، بررسی را خودتان با دیگر متغیرهای عامل اجرا کنید و سپس عامل را با همان پرچم‌های `-e` راه‌اندازی کنید:

```bash
podman run --rm \
  -e ONEUPTIME_URL="YOUR_ONEUPTIME_URL" \
  -e ONEUPTIME_INGESTION_KEY="YOUR_TELEMETRY_INGESTION_TOKEN" \
  -e PODMAN_HOST_NAME="my-podman-host" \
  -e ONEUPTIME_LOG_OPERATOR_1 \
  oneuptime/podman-agent:release validate --config=/etc/otelcol-contrib/config.yaml
```

[عامل Kubernetes](/docs/telemetry/kubernetes-agent#خواندن-قالب-لاگ-خودتان) عملگرهای این نمونه را توضیح می‌دهد که عامل Kubernetes هم آن‌ها را می‌پذیرد.

## به‌روزرسانی عامل

وقتی عامل از OneUptime شما قدیمی‌تر باشد، یک نشانه هشدار کنار **نسخه عامل** در **نمای کلی** میزبان دیده می‌شود. آن را برگزینید تا این فرمان‌ها را ببینید.

:::tabs
@tab Podman CLI
```bash
podman pull oneuptime/podman-agent:release
podman pull oneuptime/resource-ai-agent:{{RESOURCE_AI_AGENT_IMAGE_TAG}}
podman stop oneuptime-podman-agent oneuptime-podman-ai-agent
podman rm oneuptime-podman-agent oneuptime-podman-ai-agent
```

سپس هر دو فرمان `podman run` را از [عامل را اجرا کنید](#عامل-را-اجرا-کنید) دوباره اجرا کنید.
@tab Podman Compose
```bash
sed -i.bak 's|oneuptime/resource-ai-agent:[A-Za-z0-9._:${}-]*|oneuptime/resource-ai-agent:{{RESOURCE_AI_AGENT_IMAGE_TAG}}|g' docker-compose.yml && rm -f docker-compose.yml.bak
podman compose pull
podman compose up -d
```
:::

برچسب `release` همیشه به تازه‌ترین انتشار اشاره می‌کند. برای ثابت کردن یک نسخه، از `oneuptime/podman-agent:<version>` استفاده کنید، مانند `oneuptime/podman-agent:10.0.31`. همین ایمیج در GitHub Container Registry با نام `ghcr.io/oneuptime/podman-agent:release` هست.

## حذف عامل

:::tabs
@tab Podman CLI
```bash
podman rm -f oneuptime-podman-agent
podman rm -f oneuptime-podman-ai-agent
```
@tab Podman Compose
```bash
podman compose down
```
:::

میزبان با داده‌هایی که فرستاده در OneUptime می‌ماند. اگر دیگر به آن نیاز ندارید، آن را با **حذف میزبان** در منوی آن حذف کنید.

## عامل هوش مصنوعی

فرمان‌ها و فایل Compose بالا، [`install.sh`](https://oneuptime.com/install/podman-agent) عامل Podman و [`docker-compose.yml`](https://oneuptime.com/install/podman-agent/docker-compose.yml) آن، همه **عامل هوش مصنوعی Podman** را اجرا می‌کنند: کانتینر دومی به نام `oneuptime-podman-ai-agent` (ایمیج `oneuptime/resource-ai-agent:{{RESOURCE_AI_AGENT_IMAGE_TAG}}`) که فرمان‌های فقط‌خواندنی‌ای را که OneUptime AI هنگام بررسی یک حادثه یا هشدار روی این میزبان می‌خواهد اجرا می‌کند — از راه API سازگار با Docker در Podman و با CLI در `docker`: `docker ps -a`، `docker logs --tail 200 web`، `docker container inspect web` — و فقط اگر اجازه دهید اصلاح‌هایی مانند راه‌اندازی دوباره یک کانتینر نام‌برده را اعمال می‌کند. همان `ONEUPTIME_URL`، `ONEUPTIME_INGESTION_KEY` و `PODMAN_HOST_NAME` کالکتور را می‌خواند، پس دقیقاً به همین میزبان خدمت می‌کند و در صفحه **عامل هوش مصنوعی** میزبان در OneUptime دیده می‌شود.

- **بررسی‌های هوش مصنوعی به‌طور پیش‌فرض روشن‌اند.** همین که عامل وصل شود، OneUptime AI حادثه‌ها و هشدارهای این میزبان را با آن بررسی می‌کند و **نمای کلی** میزبان وضعیت عامل را نشان می‌دهد. برای توقف، `ONEUPTIME_AI_INVESTIGATION=false` را جایی که عامل اجرا می‌شود تنظیم کنید (**تغییر** زیر **کارهای مجاز هوش مصنوعی** در صفحه عامل هوش مصنوعی روشش را نشان می‌دهد)، یا عامل را کنار بگذارید.
- فقط‌خواندنی است مگر آنکه آن را با `ONEUPTIME_AI_ALLOW_WRITES=true` اجرا کنید؛ `ONEUPTIME_AI_WRITE_TARGETS` (برای نمونه `web-*,api-*`) محدود می‌کند که یک اصلاح به کدام کانتینرها دست بزند. آن را با `ONEUPTIME_AI_FIXES` هم اجرا کنید تا بگویید اصلاح‌ها چگونه اجرا شوند — `ask-for-approval` (یک نفر هر کدام را تأیید می‌کند)، `automatic` یا `bypass-approval` — و صفحه عامل هوش مصنوعی آن را فقط‌خواندنی نشان می‌دهد ([کارهای مجاز هوش مصنوعی، تنظیم‌شده به دست عامل](/docs/ai/infrastructure-ai-agents#کارهای-مجاز-هوش-مصنوعی-تعیینشده-بهدست-عامل)).
- به همان سوکتی نیاز دارد که کالکتور دارد و با آن سوکت سوارشده به‌عنوان root اجرا می‌شود، چون مالک سوکت root است — و در Podman با حالت rootful هر کس بتواند از سوکت استفاده کند روی این میزبان root است، چه با `:ro` چه بدون آن. مرز را سیاست فرمان عامل تعیین می‌کند: هرگز `exec`، `run`، `rm` یا `prune` را اجرا نمی‌کند و هرگز خودش، کالکتور یا هر چیزی در `ONEUPTIME_AI_PROTECTED_TARGETS` (الگوهای glob نام کانتینر) را تغییر نمی‌دهد.
- `install.sh --no-ai-agent` آن را کنار می‌گذارد؛ `podman rm -f oneuptime-podman-ai-agent` آن را برمی‌دارد. آن را مانند کالکتور به‌روز کنید: `podman pull oneuptime/resource-ai-agent:{{RESOURCE_AI_AGENT_IMAGE_TAG}}`، برش دارید و دوباره اجرایش کنید.

چه چیزی می‌تواند اجرا کند، اصلاح‌ها چگونه کار می‌کنند و چگونه اشکالش را رفع کنید: [عامل‌های AI زیرساخت](/docs/ai/infrastructure-ai-agents#میزبانهای-docker-و-podman).

## رفع اشکال

:::details عامل با "client version is too new" دوباره راه‌اندازی می‌شود
لاگ‌های عامل نشان می‌دهند:

```text
Error: cannot start pipelines: failed to start "docker_stats" receiver:
Error response from daemon: client version 1.44 is too new.
Maximum supported API version is 1.41
```

سرور Docker API که بیشینه‌ای برای نسخه کلاینت اعمال می‌کند، نسخه تازه‌تر را رد می‌کند، پس گیرنده هرگز شروع نمی‌شود و کالکتور هم با آن بیرون می‌رود. عامل نسخه را با سوکت مذاکره می‌کند (یک `HEAD /_ping`، سپس بیشینه‌ای که سوکت گزارش می‌کند) مگر آنکه `DOCKER_API_VERSION` نسخه‌ای را تعیین کند، و ایمیج قدیمی‌تر عامل `1.44` را ثابت کرده بود. [عامل را به‌روزرسانی کنید](#بهروزرسانی-عامل) و آن را بدون `-e DOCKER_API_VERSION` اجرا کنید (یا `DOCKER_API_VERSION` را از Compose بردارید).

اگر باز هم می‌خواهید نسخه‌ای را ثابت کنید، از نسخه API که سوکت Podman گزارش می‌کند بالاتر نروید:

```bash
curl -s -o /dev/null -D - --unix-socket /run/podman/podman.sock http://localhost/_ping | grep -i '^api-version'
```

سپس `-e DOCKER_API_VERSION=1.41` (یا مقداری که گرفتید) را به `podman run` بیفزایید، یا `DOCKER_API_VERSION` را در Compose تنظیم کنید. سرورهای تازه‌تر همچنان نسخه‌های قدیمی‌تر API را پشتیبانی می‌کنند، پس این تنظیم پس از به‌روزرسانی هم معتبر می‌ماند.
:::

:::details دسترسی به سوکت Podman رد می‌شود، یا سوکتی نیست
عامل برای خواندن `/run/podman/podman.sock` باید با root اجرا شود. بررسی کنید که `--user 0:0` در فرمان `podman run` شما، یا `user: "0:0"` در Compose، باشد و سوکت روشن باشد: `sudo systemctl enable --now podman.socket`. Podman در حالت rootless سوکتش را به‌جای آن در `/run/user/<uid>/podman/podman.sock` دارد (`systemctl --user enable --now podman.socket`) و فضای ذخیره‌سازی‌اش را در `~/.local/share/containers/storage`: این دو را به‌جای `/run/podman/podman.sock` و `/var/lib/containers/storage` سوار کنید. اسکریپت `install.sh` عامل، وقتی آن را با همان کاربر اجرا کنید، هر دو کار را انجام می‌دهد و اگر سوکت خاموش باشد، با فرمانی که باید اجرا شود متوقف می‌شود.
:::

:::details میزبان قطع‌شده نشان داده می‌شود
1. بررسی کنید که عامل اجرا می‌شود: `podman ps --filter name=oneuptime-podman-agent`
2. در لاگ‌هایش دنبال خطا بگردید: `podman logs oneuptime-podman-agent 2>&1 | grep -i error`
3. `ONEUPTIME_URL` و `ONEUPTIME_INGESTION_KEY` را بررسی کنید: کلید باید یک کلید دریافت داده معتبر باشد که غیرفعال نشده است.
4. بررسی کنید که میزبان از راه شبکه به نشانی OneUptime شما می‌رسد.
:::

:::details هیچ متریکی دیده نمی‌شود
1. بررسی کنید که سوکت Podman در عامل سوار شده است. ایمیج آن پوسته ندارد، پس از یک کانتینر یک‌بارمصرف که سوارشده‌های آن را به اشتراک می‌گیرد نگاه کنید: `podman run --rm --volumes-from oneuptime-podman-agent alpine:3.19 ls -la /run/podman/podman.sock`
2. در لاگ‌هایش دنبال خطاهای صدور بگردید: `podman logs oneuptime-podman-agent 2>&1 | tail -100`
3. بررسی کنید که کلید دریافت داده معتبر است و منقضی نشده.
:::

:::details CPU کانتینرها خطی صاف است
عامل قدیمی‌تر عدد CPU را که خودِ گیرنده `docker_stats` حساب می‌کند می‌فرستد؛ این عدد به خوانش آمارِ پیش از خوانش فعلی نیاز دارد و API سازگار با Docker در Podman هرگز آن را نمی‌فرستد: گیرنده کل CPU که یک کانتینر از زمان شروعش مصرف کرده را بر کل CPU که میزبان از زمان راه‌اندازی مصرف کرده تقسیم می‌کند. این خط به‌سختی تکان می‌خورد و همراه بار تغییر نمی‌کند، در حالی که `container.cpu.usage.total` تغییر می‌کند. [عامل را به‌روزرسانی کنید](#بهروزرسانی-عامل): از خوانش دوم به بعد، CPU مصرف‌شده هر کانتینر در هر بازه ۳۰ ثانیه‌ای را می‌فرستد. خوانش‌هایی که پیش‌تر ذخیره شده‌اند همان‌طور که بودند می‌مانند.
:::

:::details Container Restart Loop هرگز فعال نمی‌شود یا راه‌اندازی‌های دوباره را از دست می‌دهد
عامل قدیمی‌تر `container.restarts.increase` را نمی‌فرستد، یعنی راه‌اندازی‌های دوباره از نمونه قبلی‌اش از هر کانتینر که الگو جمعشان می‌زند. [عامل را به‌روزرسانی کنید](#بهروزرسانی-عامل): از نمونه دوم آن از هر کانتینر به بعد، هر راه‌اندازی دوباره شمرده می‌شود. مانیتوری که پیش از به‌روزرسانی از این الگو ساخته شده، به جای آن می‌خواند که `container.restarts` در هر دقیقه چقدر رشد کرده است و حدود نیمی از راه‌اندازی‌های دوباره یک حلقه را از دست می‌دهد: آن را حذف کنید و دوباره از روی الگو بسازید.
:::

:::details متریک‌ها می‌رسند ولی هیچ لاگ کانتینری نمی‌رسد
کانتینرهای شما به احتمال زیاد `journald` را به کار می‌برند که درایور لاگ پیش‌فرض Podman است. بررسی کنید عامل کدام فایل‌ها را می‌پاید و یک کانتینر کدام درایور را به کار می‌برد:

```bash
podman logs oneuptime-podman-agent 2>&1 | grep -E "Started watching file|no files match"
podman inspect <container> --format '{{.HostConfig.LogConfig.Type}}'
```

اگر عامل `no files match the configured criteria` را گزارش می‌کند، کانتینرها را به `k8s-file` ببرید و دوباره بسازید، همان‌طور که [لاگ‌های کانتینر به درایور لاگ k8s-file نیاز دارند](#لاگهای-کانتینر-به-درایور-لاگ-k8s-file-نیاز-دارند) نشان می‌دهد.
:::

:::details لاگ‌ها روی میزبان دیگری می‌نشینند، یا نام میزبان podman-host است
نام میزبان از `PODMAN_HOST_NAME` می‌آید. عاملی که بدون آن اجرا شود `podman-host` را گزارش می‌کند، پس هر میزبانی که این‌گونه راه‌اندازی شده مانند همان یکی دیده می‌شود؛ اگر بعداً نام را تغییر دهید، OneUptime میزبان دومی ثبت می‌کند که داده‌های تازه را دارد. `PODMAN_HOST_NAME` را روی هر میزبان نامی از آنِ خودش بگذارید و عامل را دوباره بسازید. برای بررسی نامی که عامل گزارش می‌کند:

```bash
podman inspect oneuptime-podman-agent --format '{{range .Config.Env}}{{println .}}{{end}}' | grep PODMAN_HOST_NAME
```
:::

## گام‌های بعدی

:::cards
- [مانیتور Podman](/docs/monitor/podman-monitor): هشدار بر پایه CPU، حافظه و راه‌اندازی‌های دوباره کانتینر.
- [پایگاه‌های داده](/docs/telemetry/databases): کانتینرهای پایگاه داده روی میزبان پیدا می‌شوند و صفحه‌های خودشان را می‌گیرند.
- [عامل Kubernetes](/docs/telemetry/kubernetes-agent): به‌جایش یک خوشه Kubernetes را پایش کنید.
- [کالکتور OpenTelemetry روی میزبان](/docs/telemetry/host-otel-collector): خود ماشین را پایش کنید: CPU، دیسک‌ها، فرایندها و لاگ‌ها.
:::
