# پایش OneUptime

OneUptime هنگام اجرا ثبت می‌کند که چگونه کار می‌کند: درخواست‌هایی که پاسخ می‌دهد، کارهایی که در صف می‌گذارد و اجرا می‌کند، پایگاه‌های داده‌اش، حلقه رویدادش، تله‌متری‌ای که دریافت می‌کند و اعلان‌هایی که می‌فرستد، همراه با ترِیس‌ها و لاگ‌های همین کارها. آن‌ها را به یک پروژهٔ OneUptime، یک OpenTelemetry Collector، Datadog، یا Prometheus و Grafana بفرستید تا یک صف کند یا کاری را که ناموفق می‌شود پیش از کسانی ببینید که به OneUptime متکی‌اند.

:::cards
- [فرستادن آن به همین OneUptime](#فرستادن-آن-به-همین-oneuptime): یک سوئیچ در داشبورد مدیریت، با یک پروژه، یک داشبورد و هشدارها.
- [روشن کردن آن](#روشن-کردن-آن): تنظیمات اکسپورتر، و سوئیچ هر سرویس Docker Compose.
- [به کجا بفرستید](#به-کجا-بفرستید): یک پروژهٔ OneUptime، یک کالکتور، Datadog، Prometheus.
- [هشدارهایی برای شروع](#هشدارهایی-برای-شروع): هفت هشدار، هر کدام با پرس‌وجوی خودش.
- [متریک‌ها](#متریکها): همهٔ متریک‌ها، با واحد و ویژگی‌هایشان.
:::

## چگونه کار می‌کند

```mermaid title="دو راه خروج"
flowchart TB
    oneuptime["سرویس‌های OneUptime:<br/>app، worker، پراب‌ها، Runner"]
    otlp["OTLP روی HTTP:<br/>ترِیس‌ها، متریک‌ها، لاگ‌ها"]
    scrape["GET /metrics<br/>روی پورتی از هر سرویس"]
    backend["یک پروژهٔ OneUptime،<br/>یک کالکتور، Datadog،<br/>Prometheus"]
    prometheus["Prometheus<br/>و سپس Grafana"]
    oneuptime -->|"می‌فرستد"| otlp
    otlp --> backend
    oneuptime -->|"ارائه می‌دهد"| scrape
    prometheus -->|"اسکرپ می‌کند"| scrape
```

OneUptime ترِیس‌ها، متریک‌ها و لاگ‌هایش را از راه OTLP به نقطه پایانی‌ای که تنظیم می‌کنید می‌فرستد، و می‌تواند همین متریک‌ها را در قالب Prometheus هم ارائه دهد تا یک Prometheus آن‌ها را اسکرپ کند. هر کدام را، یا هر دو را، به کار ببرید: هر دو همان متریک‌ها را می‌خوانند.

## پیش از شروع

- **هر جا می‌توانید، آن را به OneUptime دیگری بفرستید.** OneUptime Cloud، یا یک نصب دوم، تا وقتی این یکی کند یا از کار افتاده است همچنان به شما خبر می‌دهد. نصبی که خودش را زیر نظر دارد، همان‌طور که [فرستادن آن به همین OneUptime](#فرستادن-آن-به-همین-oneuptime) راه می‌اندازد، وقتی متوقف شود به هیچ کس خبر نمی‌دهد، و تا وقتی زیر بار بیش از حد است، تله‌متری خودش به این بار می‌افزاید.
- **وقتی به خودش می‌فرستد، سطح لاگ را روی INFO نگه دارید.** در سطح DEBUG، OneUptime هنگام دریافت تله‌متری لاگ می‌نویسد، پس لاگ‌هایی که برای خودش می‌فرستد لاگ‌های بیشتری می‌سازند، و آن‌ها باز هم بیشتر. سوئیچ داشبورد مدیریت لاگ‌هایی را که می‌فرستد در سطح INFO و بالاتر نگه می‌دارد. اگر نقطه پایانی خودتان همین OneUptime است، `LOG_LEVEL` را در `config.env`، یا `logLevel` را در چارت Helm، روی `INFO` یا بالاتر نگه دارید.
- **آن را از بیرون هم زیر نظر بگیرید.** تله‌متری خودش با توقف آن متوقف می‌شود. بگذارید با `SELF_HEARTBEAT_URL` در Docker Compose یا `selfMonitoring.heartbeatUrl` در چارت Helm یک ضربان به OneUptime Cloud بفرستد، تا وقتی متوقف می‌شود باخبر شوید. راهنماهای [Docker Compose](/docs/installation/docker-compose) و [Kubernetes و Helm](/docs/installation/kubernetes) زیر «OneUptime را از بیرون زیر نظر بگیرید» روش آن را می‌گویند.

## فرستادن آن به همین OneUptime

روی یک OneUptime خودمیزبان، یک سوئیچ تله‌متری آن را به پروژه‌ای مخصوص خودش می‌فرستد، بدون هیچ تغییری در `config.env` یا مقادیر Helm، و بدون راه‌اندازی دوباره. یک مدیر ارشد **داشبورد مدیریت ← تنظیمات ← سرور ← پایش همین OneUptime** را باز می‌کند، که سطر **پایش OneUptime** در پایین **سلامت OneUptime** هم آن را باز می‌کند، و **ارسال تله‌متری خود OneUptime** را روشن می‌کند. این کار موارد زیر را می‌سازد، یا همان‌هایی را که پیش‌تر ساخته بود دوباره پیدا می‌کند:

- یک پروژه، **OneUptime (this instance)**، که مالکش مدیر ارشدی است که آن را روشن کرد.
- یک [کلید دریافت داده](/docs/telemetry/ingestion-keys) از نوع سرور در آن، که سرویس‌های OneUptime با آن می‌فرستند.
- یک داشبورد، **OneUptime**: درخواست‌ها و پاسخ‌های 5xx بر اساس مسیر، کارهای منتظر در هر صف، اتصال‌های پایگاه داده، آنچه دریافت تله‌متری پذیرفت و رد کرد، حلقه رویداد و حافظهٔ هر سرویس، و اعلان‌های فرستاده‌شده و ناموفق.
- یک [مانیتور متریک‌ها](/docs/monitor/metrics-monitor) برای هر یک از [هشدارهای زیر](#هشدارهایی-برای-شروع) به‌جز `OneUptimeMetricsDown`، که سری‌ای را می‌خواند که فقط Prometheus ثبت می‌کند. هر کدام یک هشدار باز می‌کند.

ظرف یک دقیقه، هر فرایند سرور OneUptime شروع به فرستادن متریک‌ها، ترِیس‌ها و لاگ‌هایش به آنجا می‌کند، با نام سرویس `api`، و هر پراب سراسری هم در اعلام حضور بعدی‌اش همین کار را می‌کند، با نام `probe`. آن صفحه هر سرویس را به محض رسیدنش فهرست می‌کند، همراه با زمان آخرین خبر از آن. پراب‌های یک پروژه، Runner و ingress چیزی به آنجا نمی‌فرستند.

تا وقتی روشن است:

- **سوئیچ‌های خود سرویس‌ها کنار می‌روند.** مقدار `true` برای `DISABLE_TELEMETRY_FOR_APP` یا `DISABLE_TELEMETRY_FOR_PROBE`، یا مقدار `true` برای `disableTelemetryCollection` در چارت Helm، دیگر تله‌متری سرور و پراب‌های سراسری را خاموش نگه نمی‌دارد.
- **نقطه پایانی خودتان مقدم است.** سرویسی که محیطش با `OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT` یا `openTelemetryExporter.endpoint` نقطه پایانی‌ای را نام می‌برد، مانند قبل به آنجا می‌فرستد، نه به این پروژه. آن صفحه این را می‌گوید.
- **از خودش تغذیه نمی‌کند.** لاگ‌هایی که می‌فرستد، هر چه `LOG_LEVEL` بگوید، از INFO پایین‌تر نمی‌روند. درخواست‌هایی که تله‌متری خودش را به آن می‌رسانند نه ترِیس می‌شوند و نه در سطح DEBUG لاگ می‌شوند، و هر چه می‌فرستد ویژگی منبع `oneuptime.self` را با مقدار `true` دارد.

سوئیچ را خاموش کنید تا هر سرویس ظرف یک دقیقه فرستادن را متوقف کند. پروژه، داشبورد آن، مانیتورهایش و داده‌هایشان می‌مانند، و روشن کردن دوبارهٔ سوئیچ به همان پروژه می‌فرستد. داشبورد یا مانیتوری که حذف کرده‌اید دوباره ساخته نمی‌شود. پروژه‌ای که حذف شده باشد با همهٔ آنچه در آن بود دوباره ساخته می‌شود، و کلیدی که حذف شده، خاموش شده یا منقضی شده باشد جایگزین می‌شود.

پروژه روی همان OneUptime است که آن را زیر نظر دارد، پس وقتی OneUptime متوقف شود ساکت می‌شود. همان‌طور که [پیش از شروع](#پیش-از-شروع) می‌گوید، ضربانی را هم پیوسته به OneUptime دیگری بفرستید: آن صفحه نشان می‌دهد که آیا به آن ضربان پاسخ داده می‌شود. OneUptime Cloud چنین سوئیچی ندارد، چون تیم خودش آن را زیر نظر دارد.

## روشن کردن آن

OneUptime را به یک نقطه پایانی نشانه بگیرید که OTLP را روی HTTP می‌پذیرد:

:::tabs
@tab Kubernetes
```yaml
openTelemetryExporter:
  endpoint: https://oneuptime.example.com/otlp
  headers: x-oneuptime-token=YOUR_INGESTION_KEY
```
هر پادی که کد OneUptime را اجرا می‌کند آن را می‌فرستد: `app`، `worker`، پراب‌ها، `nginx`، Runner سراسری و بقیه. بار کاری‌ای که `disableTelemetryCollection` آن `true` باشد چیزی نمی‌فرستد؛ هر کدام به‌طور پیش‌فرض `false` است.
@tab Docker Compose
```bash
OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT=https://oneuptime.example.com/otlp
OPENTELEMETRY_EXPORTER_OTLP_HEADERS=x-oneuptime-token=YOUR_INGESTION_KEY
DISABLE_TELEMETRY_FOR_APP=false
DISABLE_TELEMETRY_FOR_PROBE=false
DISABLE_TELEMETRY_FOR_RUNNER=false
DISABLE_TELEMETRY_FOR_INGRESS=false
```
آن‌ها را در `config.env` تنظیم کنید، سپس `npm start` را اجرا کنید. هر سرویس سوئیچ خودش را دارد، و هر کدام در `config.example.env` روی `true` است، پس یک سرویس تا وقتی سوئیچش `false` نشود چیزی نمی‌فرستد.
:::

| سوئیچ | سرویس‌های Docker Compose که پوشش می‌دهد |
| --- | --- |
| `DISABLE_TELEMETRY_FOR_APP` | `app`، و `worker`، `critical-worker` و `telemetry-writer` که `docker-compose.scale.yml` اضافه می‌کند |
| `DISABLE_TELEMETRY_FOR_PROBE` | `probe-1` و `probe-2` |
| `DISABLE_TELEMETRY_FOR_RUNNER` | `global-runner`، که رانبوک‌ها و اصلاح‌های کد را اجرا می‌کند |
| `DISABLE_TELEMETRY_FOR_INGRESS` | `ingress`، همان nginx جلوی OneUptime |

OneUptime خودش `/v1/traces`، `/v1/metrics` و `/v1/logs` را به نقطه پایانی اضافه می‌کند. بدون سرآیند چیزی نمی‌فرستد: هر سرآیند را به شکل `name=value` بنویسید، و چند سرآیند را با `;` از هم جدا کنید. برای کالکتوری که سرآیندی نمی‌خواهد، مانند یک OpenTelemetry Collector، Datadog Agent یا Prometheus، سرآیندها را روی `none` بگذارید. OneUptime هنگام راه‌اندازی، وقتی چیزی نمی‌فرستد، هشداری در لاگ می‌نویسد و دلیلش را می‌گوید.

### تنظیمات

| Docker Compose (`config.env`) | چارت Helm | چه می‌کند |
| --- | --- | --- |
| `OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT` | `openTelemetryExporter.endpoint` | جایی که ترِیس‌ها، متریک‌ها و لاگ‌ها از راه OTLP و HTTP به آن فرستاده می‌شوند |
| `OPENTELEMETRY_EXPORTER_OTLP_HEADERS` | `openTelemetryExporter.headers` | سرآیندهایی که همراه آن‌ها فرستاده می‌شوند، یا `none` |
| — | `openTelemetryExporter.existingSecret.name` | یک Secret از خودتان که سرآیندها را نگه می‌دارد، تا هیچ مشخصات پادی آن‌ها را در خود نداشته باشد |
| `OPENTELEMETRY_EXPORTER_OTLP_METRICS_TEMPORALITY` | `openTelemetryExporter.metricsTemporality` | `delta` برای یک پروژهٔ OneUptime؛ خالی، یعنی مجموع‌های جاری، برای Prometheus و بیشتر بک‌اندهای دیگر |
| `OPENTELEMETRY_TRACES_SAMPLE_RATIO` | `openTelemetryExporter.tracesSampleRatio` | سهم درخواست‌ها، کارها و اجراهای زمان‌بندی‌شده‌ای که ترِیس‌هایشان فرستاده می‌شود، از `0` تا `1` |
| `OPENTELEMETRY_PROMETHEUS_PORT` | `metrics.prometheus.port` | پورت نقطه پایانی Prometheus: [Prometheus و Grafana](#prometheus-و-grafana) را ببینید |

## به کجا بفرستید

### یک پروژهٔ OneUptime

آن را به پروژه‌ای روی OneUptime Cloud، با `https://oneuptime.com/otlp` به‌عنوان نقطه پایانی، یا روی نصب دومی از خودتان بفرستید. در آن پروژه یک [کلید دریافت داده](/docs/telemetry/ingestion-keys) از نوع سرور بسازید، و آن را به شکل `x-oneuptime-token=YOUR_INGESTION_KEY` بفرستید. برای پروژه‌ای روی همین OneUptime، سوئیچ داشبورد مدیریت پروژه و کلید آن را برایتان می‌سازد: [فرستادن آن به همین OneUptime](#فرستادن-آن-به-همین-oneuptime) را ببینید.

زمان‌مندی متریک‌ها را روی `delta` بگذارید: نمودارهای پروژه نقطه‌های هر گام را با هم جمع می‌زنند، پس شمارش‌ها و صدک‌های یک بازهٔ زمانی را فقط از دلتاها دقیق می‌خوانند. سرویس‌ها زیر **تله‌متری** ظاهر می‌شوند، هر کدام با نام خودش. هر متریکی را در [کاوشگر متریک](/docs/telemetry/metrics-explorer) رسم کنید، یا با [PromQL](/docs/telemetry/promql) پرس‌وجو کنید، که در آن نام‌های [هشدارهای زیر](#هشدارهایی-برای-شروع) همان‌طور که هستند کار می‌کنند. برای اینکه باخبر شوید، یک [مانیتور متریک‌ها](/docs/monitor/metrics-monitor) بسازید که یک عبارت PromQL را زیر نظر دارد.

### یک OpenTelemetry Collector

یک کالکتور OTLP را روی HTTP در پورت ۴۳۱۸ می‌پذیرد، و آن را به هر بک‌اندی که اکسپورترهایش به آن می‌رسند می‌فرستد:

```yaml title="otel-collector.yaml"
receivers:
  otlp:
    protocols:
      http:
        endpoint: 0.0.0.0:4318
```

نقطه پایانی OneUptime را روی کالکتور، مانند `http://otel-collector:4318`، و سرآیندهایش را روی `none` بگذارید.

### Datadog

Datadog Agent وقتی گیرنده‌اش روشن باشد OTLP را می‌پذیرد. Agent را با `DD_OTLP_CONFIG_RECEIVER_PROTOCOLS_HTTP_ENDPOINT=0.0.0.0:4318`، و برای لاگ‌ها با `DD_LOGS_ENABLED=true` و `DD_OTLP_CONFIG_LOGS_ENABLED=true`، اجرا کنید. سپس نقطه پایانی OneUptime را روی Agent، مانند `http://datadog-agent:4318`، و سرآیندهایش را روی `none` بگذارید.

### Prometheus و Grafana

Prometheus متریک‌های OneUptime را به یکی از دو روش می‌خواند:

- **آن‌ها را اسکرپ می‌کند.** هر سرویس OneUptime متریک‌هایش را در قالب Prometheus در `/metrics` ارائه می‌دهد، روی پورتی که `OPENTELEMETRY_PROMETHEUS_PORT` نام می‌برد (`metrics.prometheus` در چارت Helm). چارت می‌تواند یک ServiceMonitor، هشدارهای زیر و یک داشبورد Grafana اضافه کند. این روش به هیچ نقطه پایانی OTLP نیاز ندارد.
- **OneUptime آن‌ها را می‌فرستد.** Prometheus 3 را با `--web.enable-otlp-receiver` اجرا کنید، و نقطه پایانی OneUptime را روی `http://prometheus:9090/api/v1/otlp`، سرآیندهایش را روی `none` و زمان‌مندی متریک‌ها را خالی بگذارید. آن‌گاه Prometheus واحد هر متریک را به نامش اضافه می‌کند، `http_server_request_duration_milliseconds_bucket` برای `http.server.request.duration`، و نام گِیجی با واحد `1` به `_ratio` ختم می‌شود. برچسب `job` هر متریک نام سرویس است. هشدارها و داشبورد زیر نام‌های اسکرپ‌شده را می‌خوانند: برای خواندن آن‌ها به این روش، واحد را به هر نام اضافه کنید.

نام‌های اسکرپ‌شده همان نام‌های متریک‌ها هستند با `_` به‌جای هر `.`. نام یک شمارنده به `_total` ختم می‌شود، یک هیستوگرام `_bucket`، `_sum` و `_count` است، و واحد در نام نیست: `worker.job.count` همان `worker_job_count_total` است، و `http.server.request.duration` همان `http_server_request_duration_bucket`. ویژگی‌های هر متریک برچسب‌های آن هستند، آن‌ها هم با `_` به‌جای `.`. `target_info` ویژگی‌های خود سرویس را نگه می‌دارد، مانند `service_name`. شمارنده‌ها و هیستوگرام‌ها، هر چه زمان‌مندی متریک‌ها بگوید، مجموع‌های جاری‌اند. هر متریک در هر سرویس حداکثر ۵٬۰۰۰ سری نگه می‌دارد، همان‌طور که ارسال OTLP نگه می‌دارد.

این پورت هرگز عمومی نیست. چارت Helm آن را از راه یک Service از نوع ClusterIP مخصوص هر بار کاری، `<release>-<workload>-metrics`، ارائه می‌دهد که هیچ ingress، مسیر Gateway یا LoadBalancer آن را ارائه نمی‌دهد. Docker Compose هیچ پورتی برای آن منتشر نمی‌کند.

#### در Kubernetes

با kube-prometheus-stack، که Prometheus و Grafana آن هر چیزی را پیدا می‌کنند که با نام release آن برچسب خورده است:

```yaml
metrics:
  serviceMonitor:
    enabled: true
    labels:
      release: kube-prometheus-stack
  prometheusRule:
    enabled: true
    labels:
      release: kube-prometheus-stack
  grafanaDashboard:
    enabled: true
```

- `serviceMonitor` یک ServiceMonitor به نام `<release>-metrics` اضافه می‌کند که پادهای `app`، `worker`، `critical-worker`، `telemetry-writer`، `ingest` و پراب را اسکرپ می‌کند، یعنی هر بار کاری که روشن است و تله‌متری می‌فرستد. پورت متریک‌ها را هم روشن می‌کند.
- `prometheusRule` [هشدارهای زیر](#هشدارهایی-برای-شروع) را به‌صورت یک PrometheusRule به نام `<release>-metrics` اضافه می‌کند.
- `grafanaDashboard` یک ConfigMap به نام `<release>-grafana-dashboard` با برچسب `grafana_dashboard: "1"` اضافه می‌کند که sidecar مربوط به Grafana آن را بارگذاری می‌کند. `metrics.grafanaDashboard.namespace` آن را به‌جای فضای نام release در فضای نام Grafana می‌گذارد.

هر کدام به‌طور پیش‌فرض خاموش است. ServiceMonitor و PrometheusRule فقط جایی ساخته می‌شوند که خوشه CRDهای Prometheus Operator را داشته باشد؛ در جاهای دیگر، `helm install` باز هم موفق می‌شود، و یادداشت‌هایش می‌گویند چه چیزی کنار گذاشته شد. اگر به‌جای آن پیکربندی اسکرپ خودتان را به کار می‌برید، فقط `metrics.prometheus.enabled: true` را تنظیم کنید، و پورت `metrics` از Serviceهای `<release>-<workload>-metrics` را اسکرپ کنید.

#### در Docker Compose

در `config.env`، پورت را انتخاب کنید، سپس تله‌متری سرویس app را روشن کنید:

```bash
OPENTELEMETRY_PROMETHEUS_PORT=9464
DISABLE_TELEMETRY_FOR_APP=false
```

`npm start` را اجرا کنید. پورت منتشر نمی‌شود: Prometheus را روی شبکهٔ Docker مربوط به OneUptime اجرا کنید، و سرویس را با نامش اسکرپ کنید. `worker`، `critical-worker` و `telemetry-writer` در `docker-compose.scale.yml` متریک‌هایشان را روی همان پورت ارائه می‌دهند.

```yaml title="prometheus.yml"
scrape_configs:
  - job_name: oneuptime-app
    static_configs:
      - targets: ["app:9464"]
  - job_name: oneuptime-worker
    dns_sd_configs:
      - names: ["worker"]
        type: A
        port: 9464
```

پراب‌ها از شبکهٔ خود سرور استفاده می‌کنند، پس هر کدام متریک‌هایش را فقط روی `127.0.0.1`، روی پورتی مخصوص خودش، ارائه می‌دهد: `GLOBAL_PROBE_1_PROMETHEUS_PORT` را تنظیم کنید، و برای پراب دوم `GLOBAL_PROBE_2_PROMETHEUS_PORT` را، و برای روشن کردن تله‌متری آن‌ها `DISABLE_TELEMETRY_FOR_PROBE=false` را تنظیم کنید. یک Prometheus روی همان سرور، `127.0.0.1` را روی آن پورت‌ها اسکرپ می‌کند.

#### داشبورد Grafana

داشبورد چارت، `HelmChart/Public/oneuptime/files/grafana-dashboard.json` در مخزن OneUptime، به هر Grafana وارد می‌شود: **Dashboards** را باز کنید، روی **New** و سپس **Import** کلیک کنید، و آن را جای‌گذاری کنید. منبع داده Prometheus را که OneUptime را اسکرپ می‌کند می‌پرسد، و برای درخواست‌ها، کارها و صف‌ها، فرایندها، پایگاه داده، دریافت تله‌متری و اعلان‌ها یک ردیف دارد. پنل‌هایش از این پرس‌وجوها شروع می‌شوند:

```text title="PromQL"
# Requests per second
sum by (job) (rate(http_server_request_count_total[5m]))

# Share of 5xx answers
sum by (job) (rate(http_server_request_count_total{status_class="5xx"}[5m])) / sum by (job) (rate(http_server_request_count_total[5m]))

# Request duration (p95)
histogram_quantile(0.95, sum by (job, le) (rate(http_server_request_duration_bucket[5m])))

# Jobs waiting, by queue
max by (messaging_destination_name) (queue_size{state="waiting"})

# Wait before a job starts (p95), by queue
histogram_quantile(0.95, sum by (messaging_destination_name, le) (rate(worker_job_wait_duration_bucket[5m])))

# Failed scheduled runs
sum by (job, cron_job) (increase(oneuptime_cron_run_count_total{outcome="error"}[5m])) > 0

# Event-loop lag (p99)
max by (pod) (process_runtime_nodejs_eventloop_lag{quantile="p99"})

# Queries waiting for a connection
max by (pod, db_pool_role) (db_client_connection_count{state="pending"})

# Records ingested per second
sum by (telemetry_signal) (rate(telemetry_ingest_records_total[5m]))

# Failed notifications, by channel and provider
sum by (notification_channel, notification_provider) (increase(notification_send_count_total{outcome="failure"}[5m])) > 0
```

## هشدارهایی برای شروع

هفت هشداری که بیشتر نصب‌ها می‌خواهند، با آستانه‌هایی که PrometheusRule چارت Helm به کار می‌برد. هر پرس‌وجو نام‌های اسکرپ‌شده را می‌خواند. چارت `namespace="oneuptime", job=~"oneuptime-.+-metrics"` را در هر انتخابگر می‌گذارد، برای یک release به نام `oneuptime` در فضای نام `oneuptime`، تا فقط پادهای همان release را بخوانند. با Prometheus خودتان، انتخابگر jobهای اسکرپ OneUptime خودتان را به‌جای آن بگذارید، مانند `job=~"oneuptime-.+"`.

در یک پروژهٔ OneUptime، یک [مانیتور متریک‌ها](/docs/monitor/metrics-monitor) بسازید که این عبارت را بدون انتخابگر زیر نظر دارد، و مقایسهٔ آن را به **چه وقت هشدار داده شود** منتقل کنید.

### OneUptimeCriticalJobFailing

یک کار از صف `WorkerCritical` در ۱۵ دقیقه ۳ بار یا بیشتر ناموفق شد یا مهلتش به پایان رسید. این صف فراخوانی آنکال، تشدیدها، و بررسی‌های ضربان، وضعیت آنلاین و SLA را اجرا می‌کند، پس ممکن است فراخوان‌ها و حوادث فرستاده نشوند. پس از ۵ دقیقه، با شدت بحرانی، فعال می‌شود.

```text title="PromQL"
sum by (namespace, messaging_operation_name) (
  increase(worker_job_count_total{namespace="oneuptime", job=~"oneuptime-.+-metrics", messaging_destination_name="WorkerCritical", outcome=~"failure|timeout"}[15m])
) >= 3
```

خطاهای کار زیر نام آن در لاگ‌های کارگر هستند، یا در لاگ‌های کارگرهای بحرانی، جایی که آن‌ها این صف را برمی‌دارند.

### OneUptimeCronFailing

یک کار زمان‌بندی‌شده در ۱۵ دقیقه ۳ بار یا بیشتر ناموفق شد. در یک پراب، این کارها مانیتورهایی را که پراب بررسی می‌کند می‌گیرند و زنده بودن آن را گزارش می‌دهند. پس از ۵ دقیقه فعال می‌شود.

```text title="PromQL"
sum by (namespace, job, cron_job) (
  increase(oneuptime_cron_run_count_total{namespace="oneuptime", job=~"oneuptime-.+-metrics", outcome="error"}[15m])
) >= 3
```

خطاهای کار در لاگ‌های سرویسی هستند که آن را اجرا می‌کند.

### OneUptimeQueueBacklogGrowing

بیش از ۱٬۰۰۰ کار در یک صف منتظرند، و شمارشان از ۳۰ دقیقه پیش بیشتر است: کارگرها آن‌ها را کندتر از آنچه می‌رسند برمی‌دارند. پس از ۱۵ دقیقه فعال می‌شود.

```text title="PromQL"
max by (namespace, messaging_destination_name) (
  queue_size{namespace="oneuptime", job=~"oneuptime-.+-metrics", state="waiting"}
) > 1000
and
(
  max by (namespace, messaging_destination_name) (
    queue_size{namespace="oneuptime", job=~"oneuptime-.+-metrics", state="waiting"}
  )
  -
  max by (namespace, messaging_destination_name) (
    queue_size{namespace="oneuptime", job=~"oneuptime-.+-metrics", state="waiting"} offset 30m
  )
) > 0
```

کارگر اضافه کنید، یا کار کند را در ترِیس‌های کارگر پیدا کنید: `worker.job.duration` و `worker.job.wait.duration` نشان می‌دهند در کدام صف است.

### OneUptimeEventLoopLagHigh

حلقه رویداد یک فرایند به مدت ۱۰ دقیقه بیش از ۵۰۰ میلی‌ثانیه (p99) عقب بود: هر درخواست، کار و تایمر در آن فرایند به همان اندازه منتظر می‌ماند. یک محدودیت CPU که پاد را مهار می‌کند، یا یک وظیفهٔ طولانی که هرگز نوبت را واگذار نمی‌کند، این را پدید می‌آورد.

```text title="PromQL"
max by (namespace, job, pod) (
  process_runtime_nodejs_eventloop_lag{namespace="oneuptime", job=~"oneuptime-.+-metrics", quantile="p99"}
) > 500
```

هر خوانش تأخیر، زمان پس از خوانش قبلی را پوشش می‌دهد. وقتی هم ارسال OTLP و هم نقطه پایانی Prometheus روشن باشند، به نوبت می‌خوانند، پس هر کدام بخشی از زمان را می‌بیند، و یک جهش کوتاه ممکن است فقط در یکی از آن‌ها دیده شود.

### OneUptimeDatabaseConnectionsWaiting

پرس‌وجوهای یک فرایند ۱۰ دقیقه منتظر یک اتصال PostgreSQL ماندند: استخر اتصال آن پر است.

```text title="PromQL"
max by (namespace, job, pod, db_pool_role) (
  db_client_connection_count{namespace="oneuptime", job=~"oneuptime-.+-metrics", state="pending"}
) > 0
```

پرس‌وجوهای کند را در `db.client.operation.duration` و ترِیس‌ها پیدا کنید، یا در حدی که PostgreSQL اجازه می‌دهد، به استخر اتصال‌های بیشتری بدهید.

### OneUptimeServerErrors

بیش از ۵٪ درخواست‌هایی که یک سرویس در ۵ دقیقه پاسخ داد خطای 5xx بودند، در حالی که بیش از یک درخواست در هر ۱۰ ثانیه پاسخ می‌داد، به مدت ۱۰ دقیقه.

```text title="PromQL"
(
  sum by (namespace, job) (
    rate(http_server_request_count_total{namespace="oneuptime", job=~"oneuptime-.+-metrics", status_class="5xx"}[5m])
  )
  /
  sum by (namespace, job) (
    rate(http_server_request_count_total{namespace="oneuptime", job=~"oneuptime-.+-metrics"}[5m])
  )
) > 0.05
and
sum by (namespace, job) (
  rate(http_server_request_count_total{namespace="oneuptime", job=~"oneuptime-.+-metrics"}[5m])
) > 0.1
```

علت خطاها در لاگ‌ها و ترِیس‌های سرویس است. `http.route` می‌گوید کدام مسیر آن‌ها را پاسخ می‌دهد.

### OneUptimeMetricsDown

Prometheus به مدت ۵ دقیقه نتوانست یک پاد OneUptime را اسکرپ کند: پاد از کار افتاده است، در حال راه‌اندازی دوباره است، یا متریک‌هایش را ارائه نمی‌دهد، و در این مدت هشدارهای دیگر نمی‌توانند آن را ببینند.

```text title="PromQL"
up{namespace="oneuptime", job=~"oneuptime-.+-metrics"} == 0
```

این هشدار `up` را می‌خواند که Prometheus برای هر اسکرپ ثبت می‌کند، پس یک پروژهٔ OneUptime چنین سری‌ای ندارد. آنجا، بگذارید یک مانیتور وقتی متریک‌ها دیگر نمی‌رسند هشدار دهد، و OneUptime را با یک ضربان از بیرون زیر نظر بگیرید.

## متریک‌ها

همهٔ متریک‌هایی که OneUptime دربارهٔ خودش ثبت می‌کند، بر اساس آنچه می‌سنجند. نام‌ها نام‌های OpenTelemetry هستند؛ در نام‌های اسکرپ‌شده، هر `.` یک `_` است، مانند [Prometheus و Grafana](#prometheus-و-grafana). یک شمارنده فقط بالا می‌رود: نرخ آن را بخوانید. یک هیستوگرام مقدارها را در باکت‌ها می‌شمارد: صدک‌هایش را بخوانید. یک گِیج، و یک شمارنده بالا-پایین، مقداری است همان‌طور که اکنون هست؛ در قالب Prometheus، یک شمارنده بالا-پایین یک گِیج است.

هر ویژگی یکی از چند مقدار معدود را می‌گیرد، مانند نام یک صف یا الگوی یک مسیر، و هرگز یک شخص یا یک رکورد را. استثناها `oneuptime.telemetry.ingest.dropped.count` هستند، که پروژه و فیلتر حذف را نام می‌برد، و متریک‌های اعلان، که یک کانال سفارشی را نام می‌برند. هر متریک ویژگی‌های خود سرویس را هم دارد: `service.name`، و در Kubernetes پاد، فضای نام و گره آن.

یک متریک وقتی ظاهر می‌شود که OneUptime نخستین بار آن را ثبت کند: متریک یک پراب فقط در پراب‌ها، و متریک یک کار وقتی کاری اجرا شود.

This release records the tables of HTTP requests; background jobs and queues; scheduled jobs; Valkey, caches and locks; health checks, logs and faults; telemetry ingestion; probes; notifications and on-call; live updates; workflows, runbooks, the runner and AI; and sign-ins, limits, billing and integrations, but for what the note above each leaves out. It does not record the other tables yet, so their metrics, and the panels and alerts that read them, stay empty: databases. The Node.js processes table is the Node.js server's: a Rust server has no event loop or JavaScript heap to measure, so `OneUptimeEventLoopLagHigh` never fires.

### درخواست‌های HTTP

هر درخواستی که یک سرور OneUptime پاسخ می‌دهد، و هر درخواستی که به سرور دیگری می‌فرستد. `http.route` الگوی مسیر است، مانند `/api/monitor/:id`، یا `unmatched` برای درخواستی که هیچ مسیری آن را نگرفت: هرگز خود نشانی نیست. This release records the requests a server answers, and not yet those it makes to other servers: `http.client.request.count` and `http.client.request.duration`.

| متریک | نوع | واحد | ویژگی‌ها | آنچه می‌سنجد |
| --- | --- | --- | --- | --- |
| `http.server.request.count` | شمارنده | `1` | `http.request.method`، `http.route`، `http.response.status_code`، `status_class` | درخواست‌های پاسخ‌داده‌شده |
| `http.server.request.duration` | هیستوگرام | `ms` | `http.request.method`، `http.route`، `http.response.status_code`، `status_class` | پاسخ دادن به هر درخواست چقدر طول کشید |
| `http.server.active_requests` | شمارنده بالا-پایین | `1` | `http.request.method` | درخواست‌هایی که هم‌اکنون پاسخ داده می‌شوند |
| `http.server.request.body.size` | هیستوگرام | `By` | `http.request.method`، `http.route` | اندازهٔ بدنهٔ هر درخواست |
| `http.server.response.body.size` | هیستوگرام | `By` | `http.request.method`، `http.route`، `status_class` | اندازهٔ بدنهٔ هر پاسخ |
| `http.client.request.count` | شمارنده | `1` | `http.request.method`، `http.response.status_code`، `http.response.status_class`، `http.client.target`، `http.client.library` | درخواست‌هایی که OneUptime به سرورهای دیگر فرستاد: `http.client.target` برای سرویس‌های خودش `internal` است، و برای بقیه `external` |
| `http.client.request.duration` | هیستوگرام | `ms` | `http.request.method`، `http.response.status_class`، `http.client.target`، `http.client.library` | هر یک از آن درخواست‌ها چقدر طول کشید |

### کارهای پس‌زمینه و صف‌ها

کارهایی که OneUptime در PostgreSQL در صف می‌گذارد و در پس‌زمینه اجرا می‌کند: دریافت تله‌متری، اعلان‌ها، فراخوانی آنکال، نتایج مانیتورها و بقیه. `messaging.destination.name` صف است، و `messaging.operation.name` کار.

| متریک | نوع | واحد | ویژگی‌ها | آنچه می‌سنجد |
| --- | --- | --- | --- | --- |
| `worker.job.count` | شمارنده | `1` | `messaging.system`، `messaging.destination.name`، `messaging.operation.name`، `outcome` | کارهای اجراشده، بر اساس `outcome`: `success`، `failure`، `timeout`، یا `delayed` برای کاری که دوباره در صفش گذاشته شد تا بعداً اجرا شود |
| `worker.job.duration` | هیستوگرام | `ms` | `messaging.system`، `messaging.destination.name`، `messaging.operation.name`، `outcome` | هر کار چقدر اجرا شد |
| `worker.job.active` | شمارنده بالا-پایین | `1` | `messaging.system`، `messaging.destination.name`، `messaging.operation.name` | کارهایی که اکنون در حال اجرا هستند |
| `worker.job.wait.duration` | هیستوگرام | `ms` | `messaging.system`، `messaging.destination.name`، `messaging.operation.name` | هر کار پیش از آنکه کارگری آن را شروع کند چقدر در صفش منتظر ماند |
| `worker.job.retry.count` | شمارنده | `1` | `messaging.system`، `messaging.destination.name`، `messaging.operation.name` | کارهایی که پس از تلاشی ناموفق دوباره شروع شدند |
| `worker.job.stalled.count` | شمارنده | `1` | `messaging.system`، `messaging.destination.name` | کارهایی که کارگرشان پیش از پایان آن‌ها تمدید قفلشان را متوقف کرد |
| `worker.error.count` | شمارنده | `1` | `messaging.system`، `messaging.destination.name` | خطاهای خود کارگر یک صف، مانند از دست رفتن اتصال به PostgreSQL |
| `queue.enqueue.count` | شمارنده | `1` | `messaging.system`، `messaging.destination.name`، `outcome` | کارهایی که به یک صف اضافه شدند، بر اساس `outcome`: `enqueued`، `deduplicated`، یا `error` برای کاری که نتوانست اضافه شود، مانند کاری که وقتی Valkey صف‌ها در دسترس نیست رد می‌شود |
| `queue.size` | گِیج | `1` | `messaging.system`، `messaging.destination.name`، `state` | کارهایی که اکنون در هر صف هستند، بر اساس `state`: `waiting`، `active`، `delayed`، `failed` و بقیه |

### کارهای زمان‌بندی‌شده

کارهایی که OneUptime طبق زمان‌بندی اجرا می‌کند، مانند گرفتن مانیتورها توسط پراب‌ها، یا پاک‌سازی داده‌های قدیمی. `cron.job` نام کار است.

| متریک | نوع | واحد | ویژگی‌ها | آنچه می‌سنجد |
| --- | --- | --- | --- | --- |
| `oneuptime.cron.run.count` | شمارنده | `1` | `cron.job`، `cron.runner`، `outcome` | اجراها، بر اساس `outcome`: `success`، `error` یا `skipped` |
| `oneuptime.cron.run.duration` | هیستوگرام | `ms` | `cron.job`، `cron.runner`، `outcome` | هر اجرا چقدر طول کشید |
| `oneuptime.cron.skipped.count` | شمارنده | `1` | `cron.job`، `reason` | اجراهای نادیده‌گرفته‌شده، مانند وقتی اجرای قبلی هنوز قفل کار را نگه داشته بود |

### پایگاه‌های داده

PostgreSQL، ClickHouse و Valkey خود OneUptime. `db.system.name` پایگاه داده را نام می‌برد، و `db.pool.role` استخر PostgreSQL را: `primary` یا `replica`.

| متریک | نوع | واحد | ویژگی‌ها | آنچه می‌سنجد |
| --- | --- | --- | --- | --- |
| `db.client.operation.count` | شمارنده | `1` | `db.system.name`، `db.operation.name`، `db.pool.role`، `outcome` | پرس‌وجوها و فرمان‌های اجراشده |
| `db.client.operation.duration` | هیستوگرام | `ms` | `db.system.name`، `db.operation.name`، `db.pool.role`، `outcome` | هر کدام چقدر طول کشید |
| `db.client.error.count` | شمارنده | `1` | `db.system.name`، `db.operation.name`، `db.pool.role`، `error.type` | پرس‌وجوها و عملیات استخر که ناموفق شدند، بر اساس `error.type` |
| `db.client.slow_query.count` | شمارنده | `1` | `db.system.name`، `cause` | پرس‌وجوهای کندتر از آستانهٔ پرس‌وجوی کند، بر اساس `cause`: `database`، یا `event_loop` خود فرایند |
| `db.client.lock_contention.count` | شمارنده | `1` | `db.system.name`، `db.response.status_code` | پایان مهلت قفل در PostgreSQL (55P03) و بن‌بست‌ها (40P01) |
| `db.client.timeout.count` | شمارنده | `1` | `db.system.name`، `reason` | پرس‌وجوها، و انتظارها برای یک اتصال، که مهلتشان به پایان رسید |
| `db.client.connection.count` | گِیج | `1` | `db.system.name`، `db.pool.role`، `state` | اتصال‌های PostgreSQL هر استخر، بر اساس `state`: `used`، `idle`، یا `pending` برای پرس‌وجویی که منتظر یک اتصال است |
| `oneuptime.db.read_replica.read.count` | شمارنده | `1` | `db.system.name`، `outcome` | خواندن‌هایی که رونوشت خواندنی به آن‌ها پاسخ داد، یا روی پایگاه داده اصلی ماندند، بر اساس `outcome` |
| `oneuptime.db.queue_job_connections.running` | گِیج | `1` | — | اتصال‌های PostgreSQL که کارهای پس‌زمینه اکنون در دست دارند، در چارچوب سهمشان از استخر |
| `oneuptime.db.queue_job_connections.waiting` | گِیج | `1` | — | کارهای پس‌زمینه‌ای که اکنون منتظر یک اتصال PostgreSQL از سهم خود هستند |

### Valkey، کش‌ها و قفل‌ها

این نسخه اتصال‌های دوباره به Valkey و وصل بودن یا نبودن به آن، جستجوهای کشی که همهٔ سرورها در آن شریک‌اند، و قفل‌ها و مجوزها را ثبت می‌کند، و هنوز جستجوهای کش‌های درون‌حافظه‌ای و `oneuptime.cache.eviction.count` را ثبت نمی‌کند. `oneuptime.cache.rule_set.generation.count` خالی می‌ماند: یک سرور Rust قواعد هیچ پروژه‌ای را میان حادثه‌ها و هشدارهایی که می‌سازد نگه نمی‌دارد و هر بار آن‌ها را می‌خواند، پس هیچ نسلی از آن‌ها آغاز نمی‌شود.

| متریک | نوع | واحد | ویژگی‌ها | آنچه می‌سنجد |
| --- | --- | --- | --- | --- |
| `oneuptime.redis.reconnect.count` | شمارنده | `1` | `redis.client` | اتصال‌های دوباره به Valkey، بر اساس `redis.client`: `primary`، `bullmq` برای صف‌ها، `bullmq-fail-fast` برای کارهایی که بیرون از یک کار صف افزوده می‌شوند و تا وقتی Valkey صف در دسترس نیست رد می‌شوند، یا `job-data` برای داده‌هایی که کارهای صف‌شده از یک Valkey صف جداگانه می‌خوانند |
| `oneuptime.redis.connected` | گِیج | `1` | `redis.client` | `1` تا وقتی کلاینت به Valkey وصل است، `0` تا وقتی وصل نیست |
| `oneuptime.cache.request.count` | شمارنده | `1` | `cache.tier`، `outcome` | جستجوهای کش، بر اساس `cache.tier` و `outcome`: `hit`، `miss` یا `error` |
| `oneuptime.cache.eviction.count` | شمارنده | `1` | `cache.tier`، `reason` | ورودی‌هایی که یک کش درون‌حافظه‌ای کنار گذاشت یا نپذیرفت، بر اساس `reason` |
| `oneuptime.cache.rule_set.generation.count` | شمارنده | `1` | `scope`، `cause` | دفعاتی که قواعد نگه‌داشته‌شدهٔ پروژه‌ها تغییر کرد، پس هر فرایند آن‌ها را دوباره خواند |
| `oneuptime.semaphore.acquire.count` | شمارنده | `1` | `semaphore.kind`، `semaphore.namespace`، `outcome` | تلاش‌ها برای گرفتن یک قفل یا مجوزی که از راه Valkey مشترک است، بر اساس `outcome` |
| `oneuptime.semaphore.acquire.duration` | هیستوگرام | `ms` | `semaphore.kind`، `semaphore.namespace`، `outcome` | هر تلاش چقدر طول کشید |
| `oneuptime.semaphore.lock_lost.count` | شمارنده | `1` | `semaphore.kind`، `semaphore.namespace` | قفل‌ها و مجوزهایی که پیش از آزاد شدن از دست رفتند |

### فرایندهای Node.js

هر فرایند OneUptime این‌ها را ثبت می‌کند. در قالب Prometheus، `process.runtime.nodejs.eventloop.lag` به‌جای ویژگی خودش یک برچسب `quantile` دارد: `mean`، `p99` یا `max`.

| متریک | نوع | واحد | ویژگی‌ها | آنچه می‌سنجد |
| --- | --- | --- | --- | --- |
| `process.runtime.nodejs.eventloop.lag` | گِیج | `ms` | `quantile` | حلقه رویداد کارهایی را که موعدشان رسیده بود چقدر دیر اجرا کرد، از آخرین خوانش تاکنون: نخستین عددی که وقتی OneUptime کند است باید خواند |
| `process.runtime.nodejs.eventloop.utilization` | گِیج | `1` | — | سهمی از زمان که حلقه رویداد از آخرین خوانش تاکنون مشغول بود، از ۰ تا ۱ |
| `process.runtime.nodejs.cpu.utilization` | گِیج | `1` | — | سهمی از یک هسته CPU که فرایند از آخرین خوانش تاکنون مصرف کرد؛ روی چند هسته بیش از ۱ |
| `process.runtime.nodejs.memory.heap.used` | گِیج | `By` | — | هیپ JavaScript که در حال استفاده است |
| `process.runtime.nodejs.memory.heap.total` | گِیج | `By` | — | هیپ JavaScript که تخصیص یافته است |
| `process.runtime.nodejs.memory.heap.limit` | گِیج | `By` | — | بیشترین هیپی که فرایند می‌تواند مصرف کند |
| `process.runtime.nodejs.memory.heap.utilization` | گِیج | `1` | — | هیپ در حال استفاده، به‌صورت سهمی از آن سقف، از ۰ تا ۱ |
| `process.runtime.nodejs.memory.rss` | گِیج | `By` | — | همهٔ حافظه‌ای که فرایند در اختیار دارد |
| `process.runtime.nodejs.memory.external` | گِیج | `By` | — | حافظهٔ اشیایی بیرون از هیپ که اشیای JavaScript نگهشان می‌دارند |
| `process.runtime.nodejs.memory.array_buffers` | گِیج | `By` | — | حافظهٔ بافرها، از جمله بافرهای خود Node.js |
| `process.runtime.nodejs.gc.duration` | هیستوگرام | `ms` | `gc.type` | هر جمع‌آوری زباله فرایند را چه مدت متوقف کرد، بر اساس `gc.type` |
| `process.runtime.nodejs.active_resources` | گِیج | `1` | — | هندل‌ها و درخواست‌هایی که فرایند را در حال اجرا نگه می‌دارند: سوکت‌ها، تایمرها، فایل‌ها |
| `process.runtime.nodejs.uptime` | گِیج | `s` | — | فرایند چه مدت اجرا شده است |

### بررسی‌های سلامت، لاگ‌ها و خطاها

This release records the answers to the status checks and the lines OneUptime logs, and not yet the errors it met: `oneuptime.fault.count`. It sends no log lines over OTLP yet, so it records none of `otel.sdk.processor.log.processed`, `otel.sdk.processor.log.queue.size` and `otel.sdk.processor.log.queue.capacity`.

| متریک | نوع | واحد | ویژگی‌ها | آنچه می‌سنجد |
| --- | --- | --- | --- | --- |
| `status.check.success` | شمارنده | `1` | — | پاسخ‌ها به `/status` |
| `status.ready.success` | شمارنده | `1` | — | پاسخ‌هایی به `/status/ready` که گفتند آماده است |
| `status.ready.failed` | شمارنده | `1` | — | پاسخ‌هایی به `/status/ready` که گفتند آماده نیست |
| `status.live.success` | شمارنده | `1` | — | پاسخ‌هایی به `/status/live` که گفتند زنده است |
| `status.live.failed` | شمارنده | `1` | — | پاسخ‌هایی به `/status/live` که گفتند زنده نیست |
| `status.dependency.check.count` | شمارنده | `1` | `dependency`، `outcome` | پاسخ‌ها به `/status/database`، `/status/analytics-database` و `/status/global-cache`، بر اساس `dependency` و `outcome` |
| `oneuptime.log.count` | شمارنده | `1` | `severity` | خط‌هایی که OneUptime در لاگ نوشت، بر اساس `severity` |
| `oneuptime.fault.count` | شمارنده | `1` | `error.class`، `error.type` | خطاهایی که OneUptime با آن‌ها روبه‌رو شد، بر اساس `error.class` و `error.type`، از جمله آن‌هایی که از فهرست مسائل آن کنار گذاشته می‌شوند |
| `otel.sdk.processor.log.processed` | شمارنده | `1` | `error.type` | خط‌های لاگ فرستاده‌شده از راه OTLP؛ `error.type` برای آن‌هایی که از دست رفتند `queue_full` یا `export_failed` را می‌گوید |
| `otel.sdk.processor.log.queue.size` | گِیج | `1` | — | خط‌های لاگی که منتظر فرستاده شدن‌اند |
| `otel.sdk.processor.log.queue.capacity` | گِیج | `1` | — | بیشترین تعداد خطی که آن صف پیش از دور انداختن خط‌های تازه نگه می‌دارد |

### دریافت تله‌متری

لاگ‌ها، متریک‌ها، ترِیس‌ها و بقیهٔ داده‌هایی که OneUptime برای پروژه‌هایش دریافت می‌کند. `telemetry.signal` نوع آن است، مانند `logs` یا `traces`، و `telemetry.surface` راهی که از آن رسید: OTLP، یک نقطه پایانی سازگار، یک بارگذاری. This release records the requests each route and protocol takes in, the MQTT clients connected, the records kept and dropped, the rows written to ClickHouse, the batches the write-ahead log hands on and what it holds, and the telemetry writer's work; decoded sizes are those of OTLP's own payloads, over HTTP and gRPC. Of the requests and batches refused, it counts those refused for their key, a budget or the telemetry queue, those over OTLP's size, the publishes MQTT drops, those answered while ingestion is switched off and the batches ClickHouse refuses once they were taken in. The rows waiting to be written are those still in memory: once in the write-ahead log on disk, they are counted in the bytes waiting until ClickHouse has them. A Rust server decodes each payload while it answers its request and keeps none waiting in a queue, so it records none of `oneuptime.telemetry.body_store.operation.count`, `oneuptime.telemetry.body_store.operation.duration`, `oneuptime.telemetry.body_store.bytes`, `oneuptime.telemetry.decode_budget.wait.duration`, `oneuptime.telemetry.decode_budget.inflight_bytes` and `oneuptime.telemetry.decode_budget.waiting`. It refuses a write when its buffer is full rather than holding it, so it records no `oneuptime.telemetry.fanin.capacity_waiters`, and it keeps no address or user a scrub rule hid for Security Events, so it records neither `oneuptime.security.address_vault.write.count` nor `oneuptime.security.user_vault.write.count`.

| متریک | نوع | واحد | ویژگی‌ها | آنچه می‌سنجد |
| --- | --- | --- | --- | --- |
| `telemetry.ingest.request.count` | شمارنده | `1` | `telemetry.signal`، `telemetry.surface`، `outcome`، `drop.reason` | درخواست‌های دریافت داده، بر اساس `outcome`: `accepted`، `rejected` یا `error` |
| `telemetry.ingest.request.duration` | هیستوگرام | `ms` | `telemetry.signal`، `telemetry.surface`، `outcome` | پاسخ دادن به هر درخواست چقدر طول کشید |
| `telemetry.ingest.request.payload.size` | هیستوگرام | `By` | `telemetry.signal`، `telemetry.surface` | اندازهٔ بدنهٔ هر درخواست همان‌طور که رسید، پیش از آنکه از حالت فشرده خارج شود |
| `telemetry.ingest.bytes` | شمارنده | `By` | `telemetry.signal`، `telemetry.surface` | بایت‌های دریافت‌شده، پیش از آنکه از حالت فشرده خارج شوند |
| `telemetry.ingest.decoded.bytes` | شمارنده | `By` | `telemetry.signal` | بایت‌های خوانده‌شده، پس از خارج شدن از حالت فشرده و رمزگشایی |
| `telemetry.ingest.decoded.size` | هیستوگرام | `By` | `telemetry.signal` | اندازهٔ هر محموله، پس از خارج شدن از حالت فشرده و رمزگشایی |
| `telemetry.ingest.records` | شمارنده | `1` | `telemetry.signal` | رکوردهای دریافت‌شده: خط‌های لاگ، اسپن‌ها، نقطه‌های متریک و بقیه |
| `telemetry.ingest.persisted.rows` | شمارنده | `1` | `db.collection.name` | سطرهای نوشته‌شده در ClickHouse، بر اساس `db.collection.name`، یعنی جدول |
| `telemetry.ingest.persisted.bytes` | شمارنده | `By` | `db.collection.name` | بایت‌های نوشته‌شده در ClickHouse |
| `telemetry.ingest.rejected.count` | شمارنده | `1` | `telemetry.signal`، `telemetry.surface`، `reason` | درخواست‌ها و دسته‌هایی که پیش از ذخیره شدن رد، کنار گذاشته یا دور انداخته شدند، بر اساس `reason` |
| `oneuptime.telemetry.ingest.dropped.count` | شمارنده | `1` | `telemetry.signal`، `oneuptime.drop_filter.action`، `oneuptime.project.id`، `oneuptime.drop_filter.id` | رکوردهایی که فیلترهای حذف یک پروژه دور انداختند، بر اساس پروژه و فیلتر: یک سری برای هر فیلتری که حذف می‌کند |
| `oneuptime.telemetry.mqtt.active_connections` | شمارنده بالا-پایین | `1` | — | کلاینت‌های MQTT که اکنون متصل‌اند |
| `oneuptime.telemetry.fanin.flush.count` | شمارنده | `1` | `db.collection.name`، `outcome` | دسته‌هایی که در ClickHouse نوشته شدند یا به نویسنده تله‌متری سپرده شدند، بر اساس `outcome` |
| `oneuptime.telemetry.fanin.flush.duration` | هیستوگرام | `ms` | `db.collection.name`، `outcome` | نوشتن هر دسته چقدر طول کشید |
| `oneuptime.telemetry.fanin.batch.rows` | هیستوگرام | `1` | `db.collection.name` | سطرهای هر دسته |
| `oneuptime.telemetry.fanin.batch.bytes` | هیستوگرام | `By` | `db.collection.name` | اندازهٔ هر دسته |
| `oneuptime.telemetry.fanin.retry.count` | شمارنده | `1` | `db.collection.name`، `oneuptime.fanin.held` | دسته‌هایی که پس از یک شکست گذرا دوباره نوشته شدند |
| `oneuptime.telemetry.fanin.too_many_partitions.rows` | شمارنده | `1` | `db.collection.name` | سطرهایی که ClickHouse رد کرد چون در پارتیشن‌های بیش از حد می‌افتادند، و یکی‌یکی دوباره نوشته شدند |
| `oneuptime.telemetry.fanin.buffered_rows` | گِیج | `1` | `db.collection.name` | سطرهایی که اکنون منتظر نوشته شدن‌اند |
| `oneuptime.telemetry.fanin.pending_bytes` | گِیج | `By` | — | بایت‌هایی که اکنون منتظرند یا در حال نوشته شدن‌اند |
| `oneuptime.telemetry.fanin.active_inserts` | گِیج | `1` | — | دسته‌هایی که اکنون در حال نوشته شدن‌اند |
| `oneuptime.telemetry.fanin.capacity_waiters` | گِیج | `1` | — | نوشتن‌هایی که اکنون منتظر جا در بافرند |
| `oneuptime.telemetry.writer.request.count` | شمارنده | `1` | `db.collection.name`، `outcome` | دسته‌هایی که نویسنده تله‌متری گرفت، بر اساس `outcome` |
| `oneuptime.telemetry.writer.request.duration` | هیستوگرام | `ms` | `db.collection.name`، `outcome` | کار نویسنده تله‌متری با هر کدام چقدر طول کشید |
| `oneuptime.telemetry.writer.shed.count` | شمارنده | `1` | — | دسته‌هایی که نویسنده تله‌متری چون پر بود با 429 برگرداند |
| `oneuptime.telemetry.writer.forward.bytes` | شمارنده | `By` | `db.collection.name`، `encoding` | بایت‌هایی که پادهای دیگر به نویسنده تله‌متری فرستادند، بر اساس `encoding`: `raw` یا `gzip` |
| `oneuptime.telemetry.writer.forward.splits.count` | شمارنده | `1` | `db.collection.name` | دسته‌هایی که برای نویسنده تله‌متری بیش از حد بزرگ بودند و به دو نیم تقسیم شدند |
| `oneuptime.telemetry.writer.inflight` | گِیج | `1` | — | دسته‌هایی که نویسنده تله‌متری اکنون در حال نوشتنشان است |
| `oneuptime.telemetry.writer.inflight_bytes` | گِیج | `By` | — | بایت‌هایی که اکنون در حال نوشتنشان است |
| `oneuptime.telemetry.body_store.operation.count` | شمارنده | `1` | `operation`، `outcome` | محموله‌هایی که در مدت انتظارشان در صف ذخیره، خوانده و حذف شدند، بر اساس `operation` و `outcome` |
| `oneuptime.telemetry.body_store.operation.duration` | هیستوگرام | `ms` | `operation` | هر کدام چقدر طول کشید |
| `oneuptime.telemetry.body_store.bytes` | شمارنده | `By` | `operation` | بایت‌های ذخیره‌شده و خوانده‌شده، بر اساس `operation` |
| `oneuptime.telemetry.decode_budget.wait.duration` | هیستوگرام | `ms` | — | یک کار چقدر منتظر حافظه ماند تا محموله‌اش را رمزگشایی کند |
| `oneuptime.telemetry.decode_budget.inflight_bytes` | گِیج | `By` | — | حافظه‌ای که محموله‌های در حال رمزگشایی اکنون در اختیار دارند |
| `oneuptime.telemetry.decode_budget.waiting` | گِیج | `1` | — | کارهایی که اکنون منتظر آن حافظه‌اند |
| `oneuptime.security.address_vault.write.count` | شمارنده | `1` | `oneuptime.telemetry.signal`، `oneuptime.security.address_vault.outcome` | نشانی‌هایی که یک قاعده پالایش پنهان کرد و برای رویدادهای امنیتی نگه داشته شدند، بر اساس نتیجه |
| `oneuptime.security.user_vault.write.count` | شمارنده | `1` | `oneuptime.telemetry.signal`، `oneuptime.security.user_vault.outcome` | کاربرانی که یک قاعده پالایش پنهان کرد و برای رویدادهای امنیتی نگه داشته شدند، بر اساس نتیجه |

### پراب‌ها

پراب‌ها این‌ها را ثبت می‌کنند، به‌جز متریک‌های `probe.scheduling.*`، `probe.dispatch.lag` و `probe.monitor_test.wait`، که سرورهای `app`، همان‌هایی که کار پراب‌ها را به آن‌ها می‌سپارند، ثبتشان می‌کنند.

| متریک | نوع | واحد | ویژگی‌ها | آنچه می‌سنجد |
| --- | --- | --- | --- | --- |
| `probe.monitor.check.count` | شمارنده | `1` | `monitor.type`، `outcome` | بررسی‌های مانیتور که اجرا شدند، بر اساس `monitor.type` و `outcome` |
| `probe.monitor.check.duration` | هیستوگرام | `ms` | `monitor.type`، `outcome` | هر بررسی چقدر طول کشید |
| `probe.monitor.check.overlap.count` | شمارنده | `1` | `monitor.type`، `outcome` | مانیتورهایی که دوباره سپرده شدند در حالی که بررسی‌ای از آن‌ها هنوز در حال اجرا بود، بر اساس `outcome`: `deferred` یا `superseded` |
| `probe.network_device.poll.count` | شمارنده | `1` | `poll_mode`، `outcome` | پرس‌وجوهای دوره‌ای دستگاه‌های شبکه، بر اساس `poll_mode` (`ping` یا `snmp`) و `outcome` |
| `probe.network_device.poll.duration` | هیستوگرام | `ms` | `poll_mode`، `outcome` | هر پرس‌وجوی دوره‌ای چقدر طول کشید |
| `probe.network_device.poll.slots.in_use` | گِیج | `1` | — | پرس‌وجوهای دوره‌ای دستگاه‌های شبکه که اکنون در حال اجرایند |
| `probe.network_device.poll.slots.capacity` | گِیج | `1` | — | بیشترین تعدادی که می‌توانند هم‌زمان اجرا شوند (`PROBE_NETWORK_DEVICE_POLL_CONCURRENCY`) |
| `probe.network_device.poll.slots.waiting` | گِیج | `1` | — | پرس‌وجوهای دوره‌ای که اکنون منتظر یک اسلات‌اند |
| `probe.certificate_revocation.cache.lookup.count` | شمارنده | `1` | `cache`، `result` | جست‌وجوها در کش‌های ابطال گواهی، بر اساس `cache` (`ocsp` یا `crl`) و `result` |
| `probe.certificate_revocation.crl_cache.size` | گِیج | `1` | — | فهرست‌های ابطال گواهی که اکنون نگه داشته شده‌اند |
| `probe.certificate_revocation.crl_cache.bytes` | گِیج | `By` | — | حافظه‌ای که این فهرست‌ها می‌گیرند، محدود به `PROBE_CRL_CACHE_MAX_MB` |
| `probe.ingest.batch.count` | شمارنده | `1` | `outcome` | دسته‌های نتایج بررسی که به OneUptime فرستاده شدند، بر اساس `outcome` |
| `probe.ingest.batch.duration` | هیستوگرام | `ms` | `outcome` | فرستادن هر دسته چقدر طول کشید |
| `probe.ingest.batch.size` | هیستوگرام | `1` | `outcome` | نتایج بررسی در هر دسته |
| `probe.ingest.batch.bytes` | شمارنده | `By` | `outcome` | بایت‌های فرستاده‌شده |
| `probe.ingest.dropped.count` | شمارنده | `1` | `reason` | نتایج بررسی که رد شدند یا هرگز تحویل نشدند، بر اساس `reason` |
| `probe.ingest.queue.size` | گِیج | `1` | — | نتایج بررسی که اکنون منتظر فرستاده شدن‌اند |
| `probe.ingest.queue.bytes` | گِیج | `By` | — | بایت‌هایی که اکنون منتظرند |
| `probe.network_device.ingest.batch.count` | شمارنده | `1` | `outcome` | دسته‌های نتایج پرس‌وجوی دوره‌ای که به OneUptime فرستاده شدند، بر اساس `outcome` |
| `probe.network_device.ingest.batch.duration` | هیستوگرام | `ms` | `outcome` | فرستادن هر دسته چقدر طول کشید |
| `probe.network_device.ingest.batch.size` | هیستوگرام | `1` | `outcome` | نتایج پرس‌وجوی دوره‌ای در هر دسته |
| `probe.network_device.ingest.batch.bytes` | شمارنده | `By` | `outcome` | بایت‌های فرستاده‌شده |
| `probe.network_device.ingest.dropped.count` | شمارنده | `1` | `reason` | نتایج پرس‌وجوی دوره‌ای که رد شدند یا هرگز تحویل نشدند، بر اساس `reason` |
| `probe.network_device.ingest.queue.size` | گِیج | `1` | — | نتایج پرس‌وجوی دوره‌ای که اکنون منتظر فرستاده شدن‌اند |
| `probe.network_device.ingest.queue.bytes` | گِیج | `By` | — | بایت‌هایی که اکنون منتظرند |
| `probe.synthetic.slots.running` | گِیج | `1` | — | بررسی‌های مانیتور سینتتیک که اکنون در حال اجرایند |
| `probe.synthetic.slots.waiting` | گِیج | `1` | — | بررسی‌های مانیتور سینتتیک که اکنون منتظر یک اسلات‌اند |
| `probe.synthetic.rejected.count` | شمارنده | `1` | `reason` | بررسی‌های مانیتور سینتتیک که چون صف پر بود برگردانده شدند |
| `probe.traceroute.skipped.count` | شمارنده | `1` | — | Tracerouteهایی که پس از یک بررسی ناموفق اجرا نشدند، چون از قبل تعداد زیادی در حال اجرا بود |
| `probe.scheduling.waiting` | گِیج | `1` | `lane` | درخواست‌های پراب‌ها برای کار که اکنون منتظر یک اسلات روی این سرور `app` هستند، بر اساس `lane`: `work` یا `monitor-tests` |
| `probe.scheduling.running` | گِیج | `1` | `lane` | درخواست‌های پراب‌ها برای کار که اکنون روی این سرور `app` در حال اجرایند |
| `probe.scheduling.slot_wait` | هیستوگرام | `ms` | `lane` | هر درخواست پراب چقدر منتظر یک اسلات ماند |
| `probe.scheduling.refused.count` | شمارنده | `1` | `lane`، `reason` | درخواست‌های پراب که پاسخ «مشغول» گرفتند، بر اساس `reason`: `queue-full` یا `waited-too-long` |
| `probe.scheduling.reconnect.count` | شمارنده | `1` | `lane` | پاسخ‌هایی که از یک پراب خواستند دوباره وصل شود، چون درخواست‌ها منتظر یک اسلات روی این سرور `app` بودند، تا درخواست‌های بعدی‌اش به سروری برسند که جا دارد، بر اساس `lane` |
| `probe.dispatch.lag` | هیستوگرام | `ms` | — | هر مانیتور چقدر دیرتر از موعدش به پرابش سپرده شد: یک بازهٔ کامل یا بیشتر یعنی یک بررسی جا افتاده است |
| `probe.monitor_test.wait` | هیستوگرام | `ms` | — | هر اجرای آزمایش مانیتور چقدر منتظر یک پراب ماند |

### اعلان‌ها و آنکال

اینکه هر متریک `notification.*` چه چیزی را می‌شمارد، و مقادیر ویژگی‌هایش، در [متریک‌های تحویل اعلان](/docs/self-hosted/notification-delivery-metrics) آمده است.

This release records the incidents, alerts and episodes that call for notifications, the notifications handed to providers and how the providers said they ended, the on-call policies that could not start and the maintenance events that could not move on time, the on-call shift reminders and calendar feeds, and not yet how long after their trigger or the time they were due they went out: `notification.time_to_send` and `notification.send.lag`. `oneuptime.create_chain.unfinished_at_shutdown.count` stays empty: before a Rust server answers a create, it has run the record's rules, written its on-call policies' runs and queued the job that opens its channels, which runs even if that server stops, so nothing a create sets off is lost when a server stops. A post into a Slack, Microsoft Teams, Mattermost or Matrix channel is counted but not timed, and an on-call page sent to a custom channel does not say which channel it went to.

| متریک | نوع | واحد | ویژگی‌ها | آنچه می‌سنجد |
| --- | --- | --- | --- | --- |
| `notification.trigger.count` | شمارنده | `1` | `notification.trigger.type`، `notification.trigger.source`، `monitor.type` | حوادث، هشدارها و اپیزودهای ایجادشده‌ای که به افراد اعلان می‌دهند |
| `notification.send.count` | شمارنده | `1` | `notification.channel`، `notification.provider`، `notification.provider.config`، `notification.on_call_page`، `outcome`، `notification.destination`، `notification.custom_channel.id`، `notification.custom_channel.name` | اعلان‌هایی که به یک ارائه‌دهنده سپرده شدند، بر اساس `outcome`: `success`، `failure` یا `not_sent` |
| `notification.send.duration` | هیستوگرام | `ms` | `notification.channel`، `notification.provider`، `notification.provider.config`، `notification.on_call_page`، `outcome`، `notification.destination`، `notification.custom_channel.id`، `notification.custom_channel.name` | چقدر طول کشید تا ارائه‌دهنده هر کدام را بگیرد |
| `notification.time_to_send` | هیستوگرام | `ms` | `notification.channel`، `notification.page.start`، `notification.trigger.type`، `notification.custom_channel.id`، `notification.custom_channel.name` | یک فراخوان آنکال چقدر پس از محرکش به ارائه‌دهنده‌اش رسید |
| `notification.send.lag` | هیستوگرام | `ms` | `notification.channel`، `notification.schedule`، `notification.trigger.type`، `notification.custom_channel.id`، `notification.custom_channel.name` | اعلانی که بعداً فرستاده می‌شود چقدر پس از موعدش به ارائه‌دهنده‌اش رسید |
| `notification.delivery.count` | شمارنده | `1` | `notification.channel`، `notification.provider`، `notification.provider.config`، `notification.on_call_page`، `outcome` | اعلان‌هایی که ارائه‌دهندگان پذیرفتند چگونه به پایان رسیدند، همان‌طور که خودشان گزارش می‌دهند |
| `notification.delivery.duration` | هیستوگرام | `ms` | `notification.channel`، `notification.provider`، `notification.provider.config`، `notification.on_call_page`، `outcome` | هر کدام چقدر پس از پذیرفته شدن توسط ارائه‌دهنده‌اش به پایان رسید |
| `oneuptime.on_call.policy_start.failure.count` | شمارنده | `1` | `on_call.page.role`, `notification.trigger.type` | سیاست‌های آنکالی که یک حادثه، هشدار یا اپیزود تازه قرار بود فرابخواند و نتوانستند آغاز شوند، پس هیچ‌کس فراخوانده نشد |
| `oneuptime.create_chain.unfinished_at_shutdown.count` | شمارنده | `1` | `notification.trigger.type` | حوادث، هشدارها و اپیزودهایی که قواعد، فراخوان‌ها و کانال‌هایشان هنوز در حال اجرا بودند که یک سرور متوقف شد |
| `oneuptime.scheduled_maintenance.state_change.failure.count` | شمارنده | `1` | `scheduled_maintenance.state_change` | رویدادهای تعمیر و نگهداری که نتوانستند سر وقت آغاز شوند یا پایان یابند؛ هر کدام دوباره امتحان می‌شود |
| `oncall_shift_reminders` | شمارنده | `1` | `oneuptime.oncall_shift_reminder.outcome` | یادآوری‌های شیفت آنکال و اطلاعیه‌های تغییر، بر اساس نتیجه |
| `oncall_calendar_render_duration_ms` | هیستوگرام | `ms` | `oneuptime.oncall_calendar.feed_kind` | ساختن یک فید تقویم آنکال چقدر طول کشید |
| `oncall_calendar_render_events` | هیستوگرام | `1` | `oneuptime.oncall_calendar.feed_kind` | رویدادهای هر فید تقویم ساخته‌شده |

### به‌روزرسانی‌های زنده

صفحه‌هایی که افراد باز کرده‌اند، رکوردهایی را که نشان می‌دهند از راه به‌روزرسانی‌های زنده دنبال می‌کنند.

This release records the pages connected and what they follow, the requests to follow records, the connections by transport, the changes queued, told and dropped, and how long a write waited to learn who could read its records before it. `oneuptime.realtime.cluster.rpc.duration` and `oneuptime.realtime.cluster.rpc.timeout.count` stay empty: a Rust server does not look for the pages listening on the other servers. It sends each change to them all, and each tells its own pages; before a write that may take a record away from someone, it asks them all who among their own pages could read it.

| متریک | نوع | واحد | ویژگی‌ها | آنچه می‌سنجد |
| --- | --- | --- | --- | --- |
| `oneuptime.realtime.connections.active` | گِیج | `1` | — | مرورگرهایی که اکنون متصل‌اند |
| `oneuptime.realtime.rooms.active` | گِیج | `1` | — | انواع رکوردهایی که اکنون دنبال می‌کنند |
| `oneuptime.realtime.pending_events` | گِیج | `1` | — | تغییراتی که اکنون منتظر فرستاده شدن‌اند |
| `oneuptime.realtime.join.count` | شمارنده | `1` | `oneuptime.realtime.outcome` | درخواست‌ها برای دنبال کردن رکوردها، بر اساس نتیجه |
| `oneuptime.realtime.connection.count` | شمارنده | `1` | `oneuptime.realtime.transport` | اتصال‌های به‌روزرسانی‌های زنده، بر اساس روشی که با آن باز شدند (`websocket`، `polling`)، و اتصال‌های long-polling که به WebSocket رفتند (`upgraded`) |
| `oneuptime.realtime.event.count` | شمارنده | `1` | `oneuptime.realtime.table`، `oneuptime.realtime.event_type`، `oneuptime.realtime.outcome` | تغییراتی که در صف گذاشته، فرستاده یا دور انداخته شدند، بر اساس جدول، نوع تغییر و نتیجه |
| `oneuptime.realtime.cluster.rpc.duration` | هیستوگرام | `ms` | `oneuptime.realtime.outcome` | چقدر طول کشید تا سرورها از یکدیگر بفهمند چه کسی یک تغییر را دنبال می‌کند |
| `oneuptime.realtime.cluster.rpc.timeout.count` | شمارنده | `1` | — | از میان آن‌ها، آن‌هایی که مهلتشان به پایان رسید |
| `oneuptime.realtime.before_write.decision.duration` | هیستوگرام | `ms` | `oneuptime.realtime.table`، `oneuptime.realtime.event_type`، `oneuptime.realtime.outcome` | یک تغییر چقدر منتظر ماند تا معلوم شود چه کسی می‌تواند رکوردهایی را که به آن‌ها دست می‌زند بخواند |
| `oneuptime.realtime.before_write.decision.skipped.count` | شمارنده | `1` | `oneuptime.realtime.table`، `oneuptime.realtime.event_type` | تغییراتی که لازم نبود برایشان دسترسی خواندن هیچ‌کس بررسی شود |

### گردش‌های کاری، رانبوک‌ها، Runner و هوش مصنوعی

This release records the workflow runs and components, the runbook runs and steps, the calls to AI models and the tools OneUptime AI and its MCP server ran, and not yet the jobs a runner ran, which a runner records itself: `oneuptime.runner.job.count`, `oneuptime.runner.job.duration` and `oneuptime.runner.job.active`.

| متریک | نوع | واحد | ویژگی‌ها | آنچه می‌سنجد |
| --- | --- | --- | --- | --- |
| `oneuptime.workflow.run.count` | شمارنده | `1` | `outcome`، `mode` | اجراهای گردش کار، بر اساس `outcome` و `mode` |
| `oneuptime.workflow.run.duration` | هیستوگرام | `ms` | `outcome`، `mode` | هر اجرا چقدر طول کشید |
| `oneuptime.workflow.component.count` | شمارنده | `1` | `workflow.component.id`، `outcome` | اجزای گردش کار که اجرا شدند، بر اساس `workflow.component.id` و `outcome` |
| `oneuptime.workflow.component.duration` | هیستوگرام | `ms` | `workflow.component.id`، `outcome` | هر کدام چقدر طول کشید |
| `oneuptime.runbook.execution.count` | شمارنده | `1` | `outcome` | اجراهای رانبوک، بر اساس `outcome` |
| `oneuptime.runbook.execution.duration` | هیستوگرام | `ms` | `outcome` | هر کدام چقدر طول کشید |
| `oneuptime.runbook.step.count` | شمارنده | `1` | `runbook.step.type`، `outcome` | گام‌های رانبوک که اجرا شدند، بر اساس `runbook.step.type` و `outcome` |
| `oneuptime.runbook.step.duration` | هیستوگرام | `ms` | `runbook.step.type`، `outcome` | هر گام چقدر طول کشید |
| `oneuptime.runner.job.count` | شمارنده | `1` | `job.kind`، `job.subtype`، `outcome` | کارهایی که یک Runner اجرا کرد، بر اساس `job.kind` (`runbook` یا `code_fix`) و `outcome` |
| `oneuptime.runner.job.duration` | هیستوگرام | `ms` | `job.kind`، `job.subtype`، `outcome` | هر کار چقدر طول کشید |
| `oneuptime.runner.job.active` | شمارنده بالا-پایین | `1` | `job.kind` | کارهایی که اکنون روی یک Runner در حال اجرایند |
| `gen_ai.client.operation.count` | شمارنده | `1` | `gen_ai.provider.name`، `gen_ai.request.model`، `gen_ai.operation.name`، `outcome` | فراخوانی‌های یک مدل هوش مصنوعی، بر اساس ارائه‌دهنده، مدل و `outcome` |
| `gen_ai.client.operation.duration` | هیستوگرام | `ms` | `gen_ai.provider.name`، `gen_ai.request.model`، `gen_ai.operation.name`، `outcome` | هر فراخوانی چقدر طول کشید |
| `gen_ai.client.token.usage` | شمارنده | `1` | `gen_ai.provider.name`، `gen_ai.request.model`، `gen_ai.token.type` | توکن‌های مصرف‌شده، بر اساس ارائه‌دهنده، مدل و `gen_ai.token.type` |
| `oneuptime.ai.tool.call.count` | شمارنده | `1` | `ai.tool.name`، `outcome` | ابزارهایی که OneUptime AI اجرا کرد، بر اساس `ai.tool.name` و `outcome` |
| `oneuptime.ai.tool.call.duration` | هیستوگرام | `ms` | `ai.tool.name`، `outcome` | هر کدام چقدر طول کشید |
| `oneuptime.mcp.tool.call.count` | شمارنده | `1` | `mcp.tool.name`، `outcome` | فراخوانی‌های ابزار که سرور MCP خود OneUptime به آن‌ها پاسخ داد، بر اساس `mcp.tool.name` و `outcome` |
| `oneuptime.mcp.tool.call.duration` | هیستوگرام | `ms` | `mcp.tool.name`، `outcome` | هر کدام چقدر طول کشید |

### ورودها، محدودیت‌ها، صورت‌حساب و یکپارچه‌سازی‌ها

This release records the sign-in attempts, the requests the rate limits refused and the integrations a minute's run left due for a read, and not yet `oneuptime.license.sync.count`, `oneuptime.billing.webhook.count`, `oneuptime.billing.metered_report.count`, `oneuptime.billing.metered_report.pass.count`, `oneuptime.billing.metered_report.pass.duration`, `oneuptime.billing.metered_report.pass.projects_left` and `oneuptime.marketplace.usage_report.count`.

| متریک | نوع | واحد | ویژگی‌ها | آنچه می‌سنجد |
| --- | --- | --- | --- | --- |
| `oneuptime.auth.attempt.count` | شمارنده | `1` | `auth.method`، `outcome` | تلاش‌های ورود، بر اساس `auth.method` و `outcome` |
| `oneuptime.rate_limit.rejected.count` | شمارنده | `1` | `rate_limit.scope`، `rate_limit.granularity` | درخواست‌هایی که یک محدودیت نرخ رد کرد، بر اساس `rate_limit.scope` |
| `oneuptime.rate_limit.unavailable.count` | شمارنده | `1` | — | بررسی‌های محدودیت نرخ که نتوانستند اجرا شوند، چون Valkey پاسخ نمی‌داد |
| `oneuptime.connection_read.due_unclaimed` | هیستوگرام | `1` | `connection.kind`، `reason` | یکپارچه‌سازی‌هایی که موعد خواندن زمان‌بندی‌شده‌شان رسیده بود و اجرای یک دقیقه آن‌ها را به اجرای بعدی واگذاشت، بر اساس `connection.kind` و `reason` |
| `oneuptime.license.sync.count` | شمارنده | `1` | `outcome` | بررسی‌های پروانهٔ Enterprise، بر اساس `outcome` |
| `oneuptime.billing.webhook.count` | شمارنده | `1` | `billing.event.type`، `outcome` | رویدادهای ارائه‌دهنده صورت‌حساب که رسیدگی شدند، بر اساس `billing.event.type` و `outcome` |
| `oneuptime.billing.metered_report.count` | شمارنده | `1` | `billing.product`، `outcome` | گزارش‌های مصرف که به سامانهٔ صورت‌حساب فرستاده شدند، بر اساس `billing.product` و `outcome` |
| `oneuptime.billing.metered_report.pass.count` | شمارنده | `1` | `event` | دورهای گزارش مصرف روزانه روی همهٔ پروژه‌ها، بر اساس `event`: `started` یا `finished` |
| `oneuptime.billing.metered_report.pass.duration` | هیستوگرام | `s` | — | یک دور چقدر طول کشید |
| `oneuptime.billing.metered_report.pass.projects_left` | گِیج | `1` | — | پروژه‌هایی که دورِ در جریان هنوز باید گزارششان کند |
| `oneuptime.marketplace.usage_report.count` | شمارنده | `1` | `marketplace.provider`، `outcome` | گزارش‌های مصرف که به یک مارکت‌پلیس ابری فرستاده شدند، بر اساس `marketplace.provider` و `outcome` |

## عیب‌یابی

:::details هیچ چیزی نمی‌رسد
بررسی کنید که نقطه پایانی و سرآیندها، یا `none`، هر دو تنظیم شده باشند، و در Docker Compose اینکه سوئیچ `DISABLE_TELEMETRY_FOR_*` هر سرویس `false` باشد. سپس OneUptime را دوباره راه‌اندازی کنید. هنگام راه‌اندازی، وقتی نتواند سرآیندی را بخواند یا هیچ چیزی نفرستد، یک هشدار در لاگ ثبت می‌کند و دلیلش را می‌گوید.
:::

:::details پایش همین OneUptime روشن است و هیچ چیزی نمی‌رسد
صفحهٔ آن در داشبورد مدیریت، هر وقت بتواند تشخیص دهد، دلیلش را می‌گوید: محیط، نقطه پایانی خودش را تعیین کرده است که سرویس‌ها به‌جای این پروژه به آن می‌فرستند؛ `DISABLE_TELEMETRY_INGESTION` برابر `true` است، پس این سرور هیچ تله‌متری‌ای دریافت نمی‌کند؛ یا کلید دریافت داده پروژه حذف یا غیرفعال شده یا منقضی شده است، و اگر سوئیچ را خاموش و دوباره روشن کنید، کلید دریافت داده تازه‌ای ساخته می‌شود. یک پراب سراسری در اعلام حضور بعدی‌اش به OneUptime، ظرف یک دقیقه، شروع به فرستادن می‌کند.
:::

:::details پورت متریک‌ها پاسخ نمی‌دهد
OneUptime هنگام راه‌اندازی یک خط در لاگ می‌نویسد که دلیلش را می‌گوید: مقدار تنظیم یک پورت نیست، فرایند دیگری آن پورت را در اختیار دارد، یا تله‌متری خود سرویس خاموش است. در Docker Compose پورت منتشر نمی‌شود: آن را از شبکهٔ Docker خود OneUptime اسکرپ کنید، و پورت یک پراب را روی `127.0.0.1` سرور خودش.
:::

:::details نه ServiceMonitor ساخته شد و نه PrometheusRule
خوشه هیچ CRD مربوط به Prometheus Operator ندارد، و یادداشت‌هایی که `helm install` چاپ کرد همین را می‌گویند. Prometheus Operator را نصب کنید، که kube-prometheus-stack آن را نصب می‌کند، سپس `helm upgrade` را دوباره اجرا کنید.
:::

:::details Prometheus آن ServiceMonitor را اسکرپ نمی‌کند
Prometheus شما ServiceMonitorها و قواعد را بر اساس برچسب‌هایشان انتخاب می‌کند. برچسب آن را در `metrics.serviceMonitor.labels` و `metrics.prometheusRule.labels` بگذارید، مانند `release: kube-prometheus-stack`.
:::

:::details یک شمارش در یک پروژهٔ OneUptime فقط بالا می‌رود
متریک‌ها به‌صورت مجموع‌های جاری می‌رسند. زمان‌مندی متریک‌ها را روی `delta` بگذارید، همان‌طور که در [یک پروژهٔ OneUptime](#یک-پروژهٔ-oneuptime) آمده است.
:::

## گام‌های بعدی

:::cards
- [متریک‌های تحویل اعلان](/docs/self-hosted/notification-delivery-metrics): آنچه متریک‌های اعلان می‌شمارند، و SLOهایی که می‌توان روی آن‌ها تعیین کرد.
- [PromQL](/docs/telemetry/promql): هر یک از این متریک‌ها را در یک پروژه نمودار و پرس‌وجو کنید.
- [مانیتور متریک‌ها](/docs/monitor/metrics-monitor): برای هر کدام از آن‌ها هشدار بگذارید.
- [معماری](/docs/self-hosted/architecture): سرویس‌هایی که این متریک‌ها از آن‌ها می‌آیند.
:::
