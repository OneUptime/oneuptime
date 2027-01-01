# Prometheus, Loki, Splunk, Datadog & Sentry

Prometheus، یک کلاینت Loki، یک فورواردر Splunk، Datadog Agent یا یک SDK Sentry را از پیش اجرا می‌کنید؟ همان را نگه دارید. OneUptime آنچه هرکدام از این ابزارها می‌فرستد را در همان مسیرهایی که خود ابزار از پیش به کار می‌برد می‌پذیرد و آن را به‌صورت دادهٔ OpenTelemetry ذخیره می‌کند. امتحان کردن OneUptime یعنی عوض کردن یک نشانی و یک کلید، نه ابزارگذاری دوباره، و فیلترهای حذف، قواعد پالایش، خط‌لوله‌های لاگ، نگهداری داده و بودجه‌های دریافت دادهٔ شما روی این داده هم مانند هر دادهٔ دیگری اعمال می‌شوند.

:::cards
- [Prometheus remote write](#prometheus-remote-write): متریک‌ها از Prometheus، Grafana Alloy یا هر فرستندهٔ remote write.
- [Loki](#loki): لاگ‌ها از Promtail، Grafana Alloy، Fluent Bit یا Vector.
- [Splunk HTTP Event Collector](#splunk-http-event-collector): لاگ‌ها و رویدادهای متریک از هر کلاینت HEC.
- [Datadog Agent](#datadog-agent): متریک‌ها، لاگ‌ها و ترِیس‌های APM از Datadog Agent.
- [SDKهای Sentry](#sdkهای-sentry): خطاها، تراکنش‌ها، لاگ‌ها، check-inهای cron، بازخوردها و پروفایل‌ها از هر SDK Sentry.
:::

## چگونه کار می‌کند

```mermaid title="از ابزارهایی که اجرا می‌کنید تا OneUptime"
flowchart TB
    subgraph tools["عامل‌ها و SDKهایی که از پیش اجرا می‌کنید"]
        direction LR
        prometheus["Prometheus"]
        loki["کلاینت‌های Loki"]
        splunk["کلاینت‌های Splunk HEC"]
        datadog["Datadog Agent"]
        sentry["SDKهای Sentry"]
    end
    tools -->|"پروتکل خودشان + کلید دریافت داده"| endpoint["نقطه‌های پایانی سازگار OneUptime"]
    endpoint --> otlp["ذخیره به‌صورت دادهٔ OpenTelemetry"]
    otlp --> signals["لاگ‌ها، متریک‌ها، ترِیس‌ها، استثناها و پروفایل‌ها"]
```

هر نقطهٔ پایانی به زبان ابزار خودش پاسخ می‌دهد — `204` برای Prometheus و Loki، `{"text": "Success", "code": 0}` برای HEC، `202` برای Datadog و شناسهٔ رویداد برای Sentry — پس ابزار موفقیت و شکست را همان‌طور گزارش می‌کند که همیشه کرده است. سپس داده دقیقاً مانند داده‌ای که از یک SDK OpenTelemetry می‌رسد پردازش می‌شود.

## پیش از شروع

- **یک پروژهٔ OneUptime** – در OneUptime Cloud هزینهٔ تله‌متری بر پایهٔ هر گیگابایت دریافت‌شده محاسبه می‌شود، و پروژه‌ای که روی پلن Free است پیش از ارسال تله‌متری به یک روش پرداخت نیاز دارد.
- **کلید دریافت دادهٔ تله‌متری** – یک کلید **سرور** در **محصولات ← تنظیمات پروژه ← تله‌متری و APM ← کلیدهای دریافت داده** بسازید و **کلید محرمانه** آن را کپی کنید. هر ابزار آن را همان جایی می‌فرستد که اعتبارنامهٔ خودش را می‌فرستد. برای DSN Sentry در یک برنامهٔ مرورگری، به‌جای آن یک کلید **مرورگر** با مبداهای سایت‌تان به کار ببرید.
- **میزبان شما** – نمونه‌ها از `oneuptime.com` استفاده می‌کنند. اگر OneUptime را خودتان میزبانی می‌کنید، از میزبان خودتان استفاده کنید.

> [!TIP]
> زبانهٔ راهنمای راه‌اندازی در لاگ‌ها، متریک‌ها، ترِیس‌ها و استثناها این ابزارها را میان راه‌های ارسال خودش آورده است، و میزبان شما و کلیدی را که برمی‌گزینید از پیش پر کرده است.

## نقطه‌های پایانی

| ابزار | نشانی مقصد | کلید کجا می‌رود |
| --- | --- | --- |
| Prometheus remote write | `https://oneuptime.com/telemetry/prometheus/api/v1/write` | یک توکن bearer، یا احراز هویت basic با کلید به‌عنوان گذرواژه. |
| Loki | `https://oneuptime.com/telemetry/loki/api/v1/push` | احراز هویت basic با کلید به‌عنوان گذرواژه، یا یک توکن bearer. |
| Splunk HTTP Event Collector | `https://oneuptime.com/telemetry/services/collector` | توکن HEC: `Authorization: Splunk <key>`. |
| Datadog Agent | `https://oneuptime.com/telemetry/datadog` | کلید API: `DD-API-KEY`. |
| SDKهای Sentry | DSN برابر `https://<key>@oneuptime.com/telemetry/sentry/1` | کلید عمومی DSN. |

هر نقطهٔ پایانی کلید را در سرآیند `x-oneuptime-token` هم می‌پذیرد، و سرآیند `x-oneuptime-service-name` سرویسی را نام می‌برد که همهٔ آنچه فرستاده می‌شود به آن تعلق دارد. کلید را می‌توان به‌صورت ۳۲ نویسهٔ هگزادسیمال و بدون خط تیره نوشت؛ DSN در Sentry و کلید API در Datadog باید به همین شکل نوشته شوند.

## Prometheus remote write

OneUptime را به‌عنوان یک مقصد remote write اضافه کنید. Prometheus مانند اکنون به برداشت ادامه می‌دهد و از هر نمونه یک رونوشت می‌فرستد:

```yaml title="prometheus.yml"
remote_write:
  - url: https://oneuptime.com/telemetry/prometheus/api/v1/write
    authorization:
      credentials: YOUR_TELEMETRY_KEY
    send_exemplars: true
```

در Grafana Alloy، یک مؤلفهٔ `prometheus.remote_write` اضافه کنید و برداشت‌هایتان را به آن بفرستید:

```text title="config.alloy"
prometheus.remote_write "oneuptime" {
  endpoint {
    url          = "https://oneuptime.com/telemetry/prometheus/api/v1/write"
    bearer_token = "YOUR_TELEMETRY_KEY"
  }
}

prometheus.scrape "app" {
  targets    = [{"__address__" = "localhost:8080"}]
  forward_to = [prometheus.remote_write.oneuptime.receiver]
}
```

هر دو نسخهٔ 1.0 و 2.0 از remote write پذیرفته می‌شوند، فشرده‌شده با snappy، همان‌طور که همهٔ فرستنده‌ها آن‌ها را می‌فرستند. برای فرستادن نسخهٔ 2.0، که نوع، واحد و توضیح هر سری را همراه دارد، `protobuf_message: io.prometheus.write.v2.Request` (Prometheus 3) یا `protobuf_message = "io.prometheus.write.v2.Request"` (Alloy) را تنظیم کنید. Prometheus با `send_exemplars: true` exemplarها را می‌فرستد، به شرطی که آن‌ها را نگه دارد (`--enable-feature=exemplar-storage`)؛ Alloy آن‌ها را به‌طور پیش‌فرض می‌فرستد.

تا وقتی OneUptime هنوز در حال ذخیرهٔ متریک‌هایی است که یک پروژه پیش‌تر فرستاده، درخواست‌های remote write آن پیش از خوانده شدن بدنه‌شان با `503` همراه با `Retry-After` پاسخ داده می‌شوند و Prometheus آن‌ها را دوباره می‌فرستد. درخواستی که از یک نرخ بیشتر شود با `429` همراه با `Retry-After` پاسخ داده می‌شود، که Prometheus آن را دور می‌ریزد، مگر اینکه `retry_on_http_429` در `queue_config` تنظیم شده باشد.

### یک سری به چه تبدیل می‌شود

- **نام و برچسب‌هایش می‌مانند.** `http_requests_total{job="checkout", code="500"}` متریک `http_requests_total` با attributeهای `job` و `code` است، پس کوئری‌ای که از Grafana منتقل شده باشد آن را پیدا می‌کند.
- **job همان سرویس است.** هر `job` به یک سرویس تبدیل می‌شود، و هر `instance` به نمونهٔ آن سرویس، همان‌طور که قواعد Prometheus در OpenTelemetry آن‌ها را نگاشت می‌کنند.
- **نوع‌ها حفظ می‌شوند.** شمارنده‌ها، و باکت‌ها و شمارش‌های یک هیستوگرام، مجموع‌های تجمعی‌اند، پس نرخشان درست در نمودار نشان داده می‌شود. نوع از فراداده‌ای می‌آید که فرستنده همراه داده می‌فرستد؛ بدون آن، نامی که به `_total` ختم شود شمارنده است و یک `_bucket` با برچسب `le` یک باکت هیستوگرام. نسخهٔ 1.0 از remote write فراداده را حدود دقیقه‌ای یک بار و جدا از نمونه‌ها می‌فرستد، و OneUptime آن را به خاطر می‌سپارد: شمارنده‌ای که نامش به `_total` ختم نشود ممکن است در نخستین دقیقه‌اش gauge باشد.
- **هیستوگرام‌های کلاسیک صدک‌هایشان را نشان می‌دهند.** یک هیستوگرام کلاسیک سری‌های `_bucket`، `_count` و `_sum` خود را نگه می‌دارد. متریک `_bucket` آن را با P50 تا P99 در [کاوشگر متریک](/docs/telemetry/metrics-explorer) رسم کنید، یا آن را با یک [مانیتور متریک‌ها](/docs/monitor/metrics-monitor) زیر نظر بگیرید، تا مقداری که باکت‌ها از یک برداشت تا برداشت بعدی رشد کرده‌اند به‌صورت یک هیستوگرام خوانده شود، فارغ از این‌که هر باکت با کدام درخواست رسیده است. در [PromQL](/docs/telemetry/promql)، `histogram_quantile(0.95, sum by (le) (rate(<name>_bucket[5m])))` همان پاسخی را می‌دهد که در Prometheus.
- **هیستوگرام‌های بومی** به هیستوگرام‌های نمایی تبدیل می‌شوند، و هیستوگرام‌های بومی با باکت‌های سفارشی به هیستوگرام.
- **exemplarها به trace پیوند می‌دهند.** یک exemplar با برچسب `trace_id` (یا `traceID`) نقطهٔ دادهٔ خود را به آن trace و span پیوند می‌دهد: در نمودار متریک روی نقطهٔ آن کلیک کنید تا trace یا لاگ‌هایش را ببینید. مقدار آن و برچسب‌های دیگرش نگه داشته نمی‌شوند، و exemplarی هم که نقطهٔ داده‌اش با درخواست دیگری رسیده باشد نگه داشته نمی‌شود.
- **نگه داشته نمی‌شوند:** نشانگرهای staleness و دیگر مقدارهای NaN یا بی‌نهایت، و سری‌های `_created` شمارنده‌ها. با این حال نوشته‌شده شمرده می‌شوند، تا فرستنده هیچ نمونهٔ ناموفقی گزارش نکند.
- **رد می‌شوند:** داده‌هایی که هیچ نسخه‌ای از remote write اجازه نمی‌دهد، مثل سری‌ای بدون نام متریک یا نمونه‌ای با مُهر زمانی منفی، و نمونه‌های مربوط به بیش از ۴۰۰ روز پیش (`TELEMETRY_MAX_AGE_DAYS` در نصب خودمیزبان). بقیهٔ درخواست ذخیره می‌شود، و فرستنده پاسخ `400` را همراه با آنچه رد شده دریافت می‌کند.

## Loki

OneUptime، push API در Loki را در همان مسیر خود Loki می‌پذیرد، به‌صورت JSON یا به‌صورت protobuf فشرده با snappy که Promtail و Grafana Alloy می‌فرستند. آن را به‌عنوان یک کلاینت اضافه کنید:

```yaml title="promtail.yaml"
clients:
  - url: https://oneuptime.com/telemetry/loki/api/v1/push
    bearer_token: YOUR_TELEMETRY_KEY
```

خروجی `loki` در Fluent Bit، میزبان و مسیر را جدا از هم می‌گیرد:

```text title="fluent-bit.conf"
[OUTPUT]
    Name         loki
    Match        *
    Host         oneuptime.com
    Port         443
    Tls          On
    Uri          /telemetry/loki/api/v1/push
    Http_User    oneuptime
    Http_Passwd  YOUR_TELEMETRY_KEY
    Labels       job=fluent-bit
```

OneUptime همان‌طور پاسخ می‌دهد که Loki: `204` وقتی یک push ذخیره شد، `400` برای pushی که نمی‌تواند بخواند، `413` برای pushی که از محدودیت‌های پایین‌تر بیشتر است، `401` برای کلیدی که نیست یا شناخته نمی‌شود، `403` برای بودجهٔ روزانه‌ای که تمام شده، `429` همراه با `Retry-After` وقتی از یک نرخ بیشتر شود، و `503` وقتی همین حالا نمی‌تواند آن را بپذیرد. Promtail، Alloy و Vector یک `429` یا یک `503` را دوباره امتحان می‌کنند و هر دستهٔ ردشدهٔ دیگری را با ثبت دلیلش دور می‌ریزند؛ Fluent Bit یک `400` را دور می‌ریزد و هر چیز دیگری را تا `Retry_Limit` خودش دوباره امتحان می‌کند.

### یک جریان به چه تبدیل می‌شود

- **هر ورودی یک لاگ است**، با مُهر زمانی خودش تا دقت نانوثانیه و خطش به‌عنوان بدنه.
- **برچسب‌ها و فرادادهٔ ساختاریافته attribute هستند**، با همان نام‌هایی که در Loki دارند.
- **سرویس** از نخستین مورد از میان `service_name`، `service`، `app`، `application`، `name`، `app_kubernetes_io_name`، `container`، `container_name`، `component`، `workload` و `job` می‌آید که یک جریان داشته باشد، همان‌طور که Loki آن را پیدا می‌کند. برچسب `host` یا `hostname` میزبان را نام می‌برد.
- **سطح** از یک برچسب یا فرادادهٔ `level`، `detected_level` یا `severity` می‌آید، وگرنه از `level=` در logfmt یا از فیلد `level` یک خط JSON.
- **زمینهٔ ترِیس:** `trace_id` و `span_id` در فرادادهٔ ساختاریافته، لاگ را به ترِیس آن پیوند می‌دهند.

## Splunk HTTP Event Collector

OneUptime را به‌عنوان HTTP Event Collector به کار ببرید، با کلید دریافت داده‌تان به‌عنوان توکن HEC. درایور لاگ‌گیری Docker برای Splunk مسیر را خودش اضافه می‌کند، پس فقط میزبان را می‌گیرد:

```bash
docker run \
  --log-driver=splunk \
  --log-opt splunk-url=https://oneuptime.com \
  --log-opt splunk-token=YOUR_TELEMETRY_KEY \
  --log-opt splunk-format=json \
  your-image
```

هر کلاینت HEC دیگری درخواست POST را به `/services/collector/event` یا `/services/collector/raw` می‌فرستد. برای فرستادن یک رویداد:

```bash
curl https://oneuptime.com/telemetry/services/collector/event \
  -H "Authorization: Splunk YOUR_TELEMETRY_KEY" \
  -d '{"event": "Payment failed for order 42", "sourcetype": "app", "fields": {"service": "checkout"}}'
```

پاسخ `200` همراه با `{"text": "Success", "code": 0}` یعنی رویداد پذیرفته شده است. نقطهٔ پایانی با کدهای خود HEC هم پاسخ می‌دهد — `No data` (5)، `Invalid data format` (6) همراه با شمارهٔ رویدادی که معتبر نبود، و `Event field is required` (12) — و بدون توکن به `GET /services/collector/health` پاسخ می‌دهد.

### یک رویداد به چه تبدیل می‌شود

- **یک لاگ**، با `time` آن به‌عنوان مُهر زمانی. رویداد رشته‌ای خودش بدنه است؛ در رویداد شیء، `message`، `msg`، `log`، `line` یا `text` بدنه است و فیلدهای دیگرش attribute هستند. یک خط JSON از یک کانتینر، که درایور Docker آن را به‌صورت شیء در `line` می‌گذارد، همین‌گونه خوانده می‌شود: پیام خودش بدنه است، `level` آن سطح لاگ است و فیلدهای دیگرش attributeهایی مانند `line.order` هستند.
- **فراداده‌اش می‌ماند:** `host` میزبان است، و `source`، `sourcetype` و `index` به‌صورت `com.splunk.source`، `com.splunk.sourcetype` و `com.splunk.index` نگه داشته می‌شوند. `host`، `source`، `sourcetype` و `index` در رشتهٔ پرس‌وجو، آنچه را رویداد نیاورده پر می‌کنند.
- **فیلدهایش attribute هستند.** فیلد `service.name` سرویس را نام می‌برد، و فیلد `service` یک لاگ نیز همین‌طور.
- **رویدادهای متریک** (`"event": "metric"`، با `metric_name` و `_value`، یا فیلدهای `metric_name:<name>`) به‌صورت متریک ذخیره می‌شوند، هرگز به‌صورت لاگ.
- **ارائه نمی‌شود:** تأیید ایندکسر (indexer acknowledgement). کلاینتی که آن را بخواهد هیچ `ackId` دریافت نمی‌کند.

## Datadog Agent

متریک‌ها، لاگ‌ها و ترِیس‌های APM در Agent را به سمت OneUptime بفرستید، با کلید دریافت داده‌تان به‌عنوان کلید API آن:

```yaml title="datadog.yaml"
api_key: YOUR_TELEMETRY_KEY_WITHOUT_HYPHENS
dd_url: https://oneuptime.com/telemetry/datadog
logs_enabled: true
logs_config:
  use_http: true
  logs_dd_url: oneuptime.com:443
apm_config:
  enabled: true
  apm_dd_url: https://oneuptime.com/telemetry/datadog
process_config:
  process_collection:
    enabled: false
```

Agent مسیرهای خودش را به `dd_url` و `apm_dd_url` اضافه می‌کند، و لاگ‌ها را به `/api/v2/logs` روی میزبان و پورتی می‌فرستد که `logs_dd_url` نام می‌برد. OneUptime فقط برای درخواستی که سرآیند `DD-API-KEY` داشته باشد، روی ریشه به آن مسیرها پاسخ می‌دهد. پس از تغییر، Agent را دوباره راه‌اندازی کنید؛ وقتی OneUptime کلید API را بپذیرد، `datadog-agent status` آن را معتبر نشان می‌دهد.

### دادهٔ Agent به چه تبدیل می‌شود

- **متریک‌ها** نامشان را نگه می‌دارند. gaugeها gauge می‌مانند، countها به sum تبدیل می‌شوند، و rateها به gauge مقدارِ در ثانیهٔ خودشان.
- **توزیع‌ها** به summary با شمارش، مجموع، کمینه و بیشینهٔ خودشان تبدیل می‌شوند.
- **بررسی‌های سرویس** به متریکی هم‌نام با بررسی تبدیل می‌شوند که مقدارش وضعیت بررسی است: ۰ یعنی OK، ۱ هشدار، ۲ بحرانی، ۳ ناشناخته.
- **لاگ‌ها** پیام، وضعیت، میزبان و سرویس خود را نگه می‌دارند، و بقیهٔ فیلدهایشان را به‌صورت attribute.
- **ترِیس‌های APM** در «ترِیس‌ها» نمایش داده می‌شوند. هر span با منبعش نام‌گذاری می‌شود (`GET /users/:id`، یک کوئری) و به سرویس خودش تعلق دارد؛ spanی که یک یکپارچه‌سازی نام سرویس جداگانه‌ای به آن داده است، مانند `checkout-postgres`، به سرویسی تعلق دارد که فراخوانی را انجام داده است. نام عملیات و نوع آن به‌صورت `datadog.operation_name` و `datadog.span_type` نگه داشته می‌شوند.
- **خطاهای** یک span در «استثناها» نمایش داده می‌شوند، همراه با ردپای پشته‌ای که tracer ثبت کرده است.
- **تگ‌ها attribute هستند**، و تگ‌های `service`، `env` و `version` سرویس، محیط آن و نسخهٔ آن را نام می‌برند. تگ‌های HTTP و پایگاه دادهٔ یک span با نام‌های OpenTelemetry خود هم نوشته می‌شوند: `http.status_code` به‌صورت `http.response.status_code`، و `db.type` به‌صورت `db.system.name`.
- **هنوز خوانده نمی‌شوند:** پردازه‌ها، کانتینرها، دادهٔ شبکه و پروفایل‌ها. آن‌ها را مانند بالا در `datadog.yaml` خاموش بگذارید. آمار APM در Agent پذیرفته می‌شود و نگه داشته نمی‌شود: OneUptime آمار خودش را از spanها محاسبه می‌کند.

کلاینت‌های HTTP API در Datadog — یک کتابخانهٔ لاگ که به `/api/v2/logs` درخواست POST می‌فرستد، یا اسکریپتی که سری‌ها را می‌فرستد — می‌توانند با سرآیند `DD-API-KEY` به همین نقطهٔ پایانی بفرستند.

### بدون Agent

dd-trace-go می‌تواند ترِیس‌هایش را خودش به OneUptime بفرستد، با کلید دریافت داده‌تان به‌عنوان گذرواژهٔ URL مربوط به Agent:

```bash
DD_TRACE_AGENT_URL=https://oneuptime:YOUR_TELEMETRY_KEY@oneuptime.com/telemetry/datadog
```

tracerهای Python و Node.js مسیر و گذرواژهٔ URL را کنار می‌گذارند، پس ترِیس‌های آن‌ها را از راه Agent بفرستید.

## SDKهای Sentry

DSN را همان جایی که Sentry را راه‌اندازی می‌کنید جایگزین کنید. بقیهٔ کد Sentry شما همان‌طور که هست می‌ماند:

```javascript
Sentry.init({
  dsn: "https://YOUR_TELEMETRY_KEY_WITHOUT_HYPHENS@oneuptime.com/telemetry/sentry/1",
  release: "checkout@1.4.2",
  environment: "production",
});
```

```python
sentry_sdk.init(
    dsn="https://YOUR_TELEMETRY_KEY_WITHOUT_HYPHENS@oneuptime.com/telemetry/sentry/1",
    release="checkout@1.4.2",
    environment="production",
)
```

`1` در انتهای DSN را SDKهای Sentry لازم دارند و خوانده نمی‌شود. DSN یک برنامهٔ مرورگری عمومی است، پس در آنجا از یک کلید دریافت دادهٔ **مرورگر** با مبداهای سایت‌تان استفاده کنید. آن‌گاه هر چه این کلید بفرستد به‌عنوان تله‌متری RUM همان برنامهٔ مرورگری ثبت می‌شود و هرگز به‌عنوان سرویس بک‌اند ثبت نمی‌شود.

### یک پاکت به چه تبدیل می‌شود

- **خطاها** در «استثناها» نمایش داده می‌شوند، همراه با ردپای پشته‌شان و استثناهایی که سببشان شده‌اند، و مانند هر استثنای دیگری گروه‌بندی می‌شوند. هرکدام یک span روی ترِیس خودش است، زیر spanی که فعال بوده است.
- **تراکنش‌ها** و spanهایشان در «ترِیس‌ها» نمایش داده می‌شوند.
- **لاگ‌های Sentry** و پیام‌هایی که با `capture_message` ثبت شده‌اند در «لاگ‌ها» نمایش داده می‌شوند.
- **check-inهای cron** در «لاگ‌ها» نمایش داده می‌شوند، برای هر check-in یک رکورد، با slug مانیتور در `sentry.monitor.slug` و وضعیت آن در `sentry.check_in.status`. check-inی که شکست خورده، زمانش تمام شده یا از دست رفته باشد در سطح Error ثبت می‌شود. برای اینکه بدانید یک کار کی شکست می‌خورد یا اجرا نمی‌شود، روی slug آن یک [مانیتور لاگ‌ها](/docs/monitor/logs-monitor) بسازید.
- **بازخورد کاربران**، از ویجت بازخورد Sentry یا `capture_user_feedback`، در «لاگ‌ها» نمایش داده می‌شود، در ترِیسی که از آن فرستاده شده است. `sentry.feedback.associated_event_id` آن همان `sentry.event_id` خطایی است که به آن مربوط است.
- **پروفایل‌ها**، چه از تراکنش‌ها و چه از پروفایل‌گیری پیوسته، به‌صورت پروفایل‌های زمان واقعی (wall time) در «پروفایل‌ها» نمایش داده می‌شوند و به ترِیس تراکنششان پیوند دارند. پروفایل‌های Android هنوز خوانده نمی‌شوند.
- **سرویس** یک تگ `service` است، وگرنه بخشی از نام release که پیش از `@` می‌آید: `checkout@1.4.2` یعنی `checkout`. release همان نسخهٔ سرویس است، و محیط نگه داشته می‌شود.
- **نگه داشته نمی‌شوند:** نشست‌ها، بازپخش‌ها و پیوست‌ها. SDK همچنان آن‌ها را می‌فرستد؛ OneUptime آن‌ها را می‌پذیرد و دور می‌ریزد.

## محدودیت‌ها و بودجه‌های دریافت داده

- **اندازهٔ درخواست** – ingress در OneUptime درخواست‌هایی تا ۴ مگابایت را زیر `/telemetry` می‌پذیرد، و بدنهٔ هر درخواست پس از رفع فشرده‌سازی حداکثر ۵۰ مگابایت می‌تواند باشد، هر کلاینتی که آن را بفرستد.
- **رکوردهای یک درخواست** – رکوردهای یک درخواست پس از خوانده شدن حداکثر ۲۵۶ مگابایت از حافظهٔ سرور را می‌توانند بگیرند، تا هیچ درخواستی به‌تنهایی نتواند آن را تمام کند. هر نمونه، لاگ، رویداد و span دست‌کم ۱ کیلوبایت شمرده می‌شود، به‌علاوهٔ متن و برچسب‌هایش، از جمله برچسب‌های سری یا جریانش. پس درخواستی با رکوردهای کوچک فراوان بسیار پیش از آنکه پس از رفع فشرده‌سازی به ۵۰ مگابایت برسد رد می‌شود: حداکثر حدود ۲۶۰٬۰۰۰ رکورد جا می‌شود، و هرچه برچسب‌های بیشتری داشته باشند کمتر. در یک بدنهٔ JSON هر شیء، آرایه و رشته، از جمله نام‌ها، ۲۵۶ بایت شمرده می‌شود، و یک بدنهٔ MessagePack حداکثر ۱٬۰۰۰٬۰۰۰ مقدار می‌تواند داشته باشد.
- **درخواستی که با `413` رد می‌شود** – از یکی از این محدودیت‌ها بیشتر است، پس در هر درخواست رکوردهای کمتری بفرستید: در Prometheus و Alloy مقدار `max_samples_per_send` را در `queue_config` کم کنید، و در کلاینتی که لاگ می‌فرستد اندازهٔ دسته را. مقدارهای پیش‌فرض بسیار کمتر از این محدودیت‌ها هستند: Prometheus و Alloy در هر درخواست ۲٬۰۰۰ نمونه می‌فرستند، و Promtail و Alloy دسته‌هایی با ۱ مگابایت لاگ.
- **بودجه‌های دریافت داده** – Prometheus remote write و Loki پیش از خوانده شدن بدنه‌شان با بودجهٔ متریک‌ها یا لاگ‌ها سنجیده می‌شوند، و وقتی آن بودجه تمام شده باشد با `403` رد می‌شوند. سپس هر درخواست با اندازه‌ای که ذخیره می‌شود شمرده می‌شود، همان‌طور که یک درخواست OTLP، از بودجه‌های یک تیم یا یک برچسب هم. یک دستهٔ HEC، یک payload در Datadog یا یک پاکت Sentry می‌تواند چند سیگنال را با خود داشته باشد، پس هر سیگنال هنگام ذخیره شدن از بودجهٔ خودش شمرده می‌شود، و وقتی آن بودجه تمام شده باشد دور ریخته می‌شود: لاگ‌ها و رویدادهای متریک یک دستهٔ HEC و هر آیتم یک پاکت Sentry از سیگنال خودشان شمرده می‌شوند — پروفایل‌هایش از بودجهٔ پروفایل‌ها، check-inها و بازخوردهایش از بودجهٔ لاگ‌ها — در حالی که پیوست‌ها، بازپخش‌ها و نشست‌هایش، که نگه داشته نمی‌شوند، از هیچ بودجه‌ای شمرده نمی‌شوند.

## عیب‌یابی

### همهٔ درخواست‌ها با 401 رد می‌شوند

کلید به جایی که نقطهٔ پایانی دنبالش می‌گردد نرسیده است، یا کلیدی از این پروژه نیست. تنظیم اعتبارنامهٔ ابزار را با جدول [نقطه‌های پایانی](#نقطههای-پایانی) مقایسه کنید، و بررسی کنید که کلید خاموش یا منقضی نشده باشد.

### یک SDK Sentry می‌گوید DSN نامعتبر است

SDKهای Sentry، DSNی را که کلیدش خط تیره دارد رد می‌کنند. کلید را به‌صورت ۳۲ نویسهٔ هگزادسیمال و بدون خط تیره بنویسید.

### متریک‌های Datadog می‌رسند، اما لاگ‌ها نه

بررسی کنید که `logs_config.use_http` برابر `true` باشد و `logs_config.logs_dd_url` یک میزبان و پورت باشد، نه یک URL. وقتی `use_http` تنظیم نشده باشد، Agent لاگ‌ها را از راه TCP می‌فرستد.

### یک لاگ Datadog به ترِیسش پیوند ندارد

tracer فقط ۶۴ بیت پایینی شناسهٔ ترِیس را در لاگ نوشته است. `DD_TRACE_128_BIT_TRACEID_LOGGING_ENABLED=true` را روی tracer تنظیم کنید تا کل شناسه را بنویسد.

### Prometheus خطای 415 گزارش می‌کند

فرستنده پروتکلی از remote write را خواسته است که OneUptime نمی‌خواند. remote write 1.0 یا 2.0 بفرستید.
