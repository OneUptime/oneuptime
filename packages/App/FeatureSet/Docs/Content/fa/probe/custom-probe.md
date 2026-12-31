# پراب‌های سفارشی

پراب سفارشی عامل کوچکی است که درون شبکهٔ خودتان اجرا می‌کنید. مانیتورهایی را که آن را به آن‌ها افزوده‌اید بررسی می‌کند، مانند وب‌سایت‌های داخلی، APIها و سرورهای پشت فایروال شما، و نتیجه‌ها را به OneUptime می‌فرستد. فقط اتصال‌های خروجی روی HTTPS باز می‌کند، پس هیچ چیز در شبکهٔ شما لازم نیست اتصال‌هایی از اینترنت را بپذیرد. برای انتخاب میان پراب، عامل، کالکتور و Runner، [کدام را به کار ببرم؟](/docs/introduction/which-one#پراب-عامل-کالکتور-یا-runner) را ببینید.

:::cards
- [چگونه کار می‌کند](#چگونه-کار-میکند): پراب چه می‌کند و OneUptime از کجا می‌داند که در حال اجراست.
- [نصب پراب](#نصب-پراب): آن را در OneUptime بسازید، با Docker، Docker Compose یا Kubernetes اجرا کنید و به مانیتورها بیفزایید.
- [متغیرهای محیطی](#متغیرهای-محیطی): هر تنظیمی که پراب می‌خواند، با مقدار پیش‌فرضش.
- [بررسی پراب قطع‌شده](#بررسی-پراب-قطعشده): پیدا کنید درخواست‌های پراب به OneUptime کجا متوقف می‌شوند.
:::

## چگونه کار می‌کند

```mermaid title="یک پراب سفارشی چه می‌کند"
sequenceDiagram
    participant P as پراب سفارشی
    participant O as OneUptime
    P->>O: در حال اجرا هستم<br/>(هر دقیقه)
    P->>O: نوبت کدام<br/>مانیتورهای من است؟
    O-->>P: مانیتورهایی که<br/>باید بررسی شوند
    Note over P: بررسی تک‌تک آن‌ها<br/>در شبکه شما
    P->>O: فرستادن نتیجه‌ها
    Note over O: به‌روزرسانی وضعیت، باز کردن<br/>رخداد یا هشدار
```

- **پراب به بیرون وصل می‌شود.** هر درخواست از پراب روی HTTPS به `ONEUPTIME_URL` می‌رود. لازم نیست چیزی از بیرون شبکهٔ شما به پراب برسد.
- **فقط مانیتورهای خودش را بررسی می‌کند.** پراب از OneUptime مانیتورهایی را که به آن‌ها افزوده شده می‌پرسد، هر کدام را در نوبتش بررسی می‌کند و نتیجه را برمی‌گرداند. اینکه وضعیت یک مانیتور تغییر کند یا نه را OneUptime بر پایهٔ نتیجه‌ها تعیین می‌کند.
- **OneUptime مراقب است که اجرا شود.** هر درخواست پراب نشانهٔ زنده بودن آن شمرده می‌شود و پراب دست‌کم هر دقیقه یکی می‌فرستد. پس از حدود سه دقیقه بی‌هیچ درخواستی، پراب **قطع‌شده** نشان داده می‌شود و به مالکانش خبر داده می‌شود. پرابی که مالکی ندارد به مالکان پروژه خبر می‌دهد. برای اینکه مانند هر قطعی دیگری خبردار شوید، با یک حادثه تا بازگشت پراب، یک [مانیتور وضعیت پراب](/docs/monitor/probe-status-monitor) اضافه کنید: **پایش این پراب** در صفحهٔ پراب یکی می‌سازد.

## پیش از شروع

- **پلن Growth، در OneUptime Cloud.** ساختن پراب به آن نیاز دارد. نصب خودمیزبان هیچ محدودیت پلنی ندارد.
- **اجازهٔ ساختن پراب.** مالکان پروژه، مدیران پروژه و عضو پروژه این اجازه را دارند، و هر کسی هم که نقشش اجازهٔ ساختن پراب را می‌دهد.
- **ماشینی در شبکه‌ای که می‌خواهید پایش کنید.** به Docker، Docker Compose یا Kubernetes، مسیری به سرویس‌هایی که پراب بررسی خواهد کرد، و HTTPS خروجی به `ONEUPTIME_URL` نیاز دارد. HTTPS خروجی به اینترنت اختیاری است: [وقتی یک پراب دسترسی‌اش به اینترنت را از دست می‌دهد](#وقتی-یک-پراب-دسترسیاش-به-اینترنت-را-از-دست-میدهد) را ببینید.

## نصب پراب

:::steps
### ساختن پراب

**مانیتورها** > **تنظیمات** > **پراب‌ها** را باز کنید و روی **ساخت پراب** کلیک کنید. به آن یک **نام** و یک **توضیحات** بدهید: هر دو الزامی‌اند. **فیلدهای بیشتر** شامل **لوگوی پراب**، **افزودن به مانیتورهای جدید**، که هر مانیتور تازه را با این پراب انتخاب‌شده شروع می‌کند، و **برچسب‌ها** است.

در یک OneUptime خودمیزبان، یک مدیر ارشد می‌تواند به‌جای آن یک پراب سراسری بسازد، که هر پروژه‌ای می‌تواند از آن استفاده کند، در داشبورد مدیریت زیر **تنظیمات > پراب‌های سراسری**. آنجا، **افزودن به مانیتورهای جدید**، زیر **فیلدهای بیشتر**، روشن آغاز می‌شود: مانیتورهای تازه با این پراب انتخاب‌شده شروع می‌شوند، جز در پروژه‌ای که **افزودن پراب‌های سراسری به مانیتورهای جدید** را در همین صفحه خاموش کرده باشد. برای گذاشتن پراب روی مانیتورهایی که از پیش هستند، در منوی آن **افزودن به مانیتورهای موجود** را برگزینید، که پیش از افزودن پراب می‌گوید این چند مانیتور است. پراب را به هر مانیتوری که پرابی بررسی‌اش می‌کند می‌افزاید، اما نه در آن پروژه‌ها، و نه به مانیتوری که برای یک دستگاه شبکه ساخته شده است، که پراب دستگاهش را نگه می‌دارد. مانیتوری که کسی پراب را از آن برداشته بود آن را دوباره می‌گیرد.

### کپی کردن شناسه و کلید

پراب برای وصل شدن به شناسه و کلیدش نیاز دارد. برای کپی کردن آن‌ها، منوی پراب را در جدول **پراب‌های سفارشی** باز کنید و **نمایش شناسه و کلید** را برگزینید. هر کسی که جدول را می‌بیند می‌تواند شناسهٔ پراب را کپی کند؛ کلید آن فقط به مالکان پروژه و مدیران پروژه نشان داده می‌شود، که **نمایش شناسه و کلید** را می‌بینند، در حالی که دیگران **نمایش شناسه** را می‌بینند.

مالکان پروژه و مدیران پروژه همچنین می‌توانند روی پراب کلیک کنند: کارت **پراب سفارشی خود را راه‌اندازی کنید** در صفحهٔ آن، فرمان Docker را با شناسه و کلید پرشده نشان می‌دهد.

### اجرای پراب

آن را روی ماشینی که برگزیده‌اید، با شناسه و کلید پراب اجرا کنید. اگر OneUptime را خودتان میزبانی می‌کنید، `ONEUPTIME_URL` را به‌جای `https://oneuptime.com` روی نشانی نصب خود بگذارید.

هر نمونهٔ OneUptime اسکریپت نصب نسخهٔ خودش را ارائه می‌دهد: فرمان زیر آن را از `https://oneuptime.com` دانلود می‌کند، بنابراین در OneUptime خودمیزبان آن را با نشانی خودتان جایگزین کنید. اسکریپت نصب اول با نام `install.sh` ذخیره می‌شود تا بتوانید پیش از اجرا آن را بخوانید.

:::tabs
@tab Docker
```bash
docker run --name oneuptime-probe --network host --restart unless-stopped \
  -e PROBE_KEY=<probe-key> \
  -e PROBE_ID=<probe-id> \
  -e ONEUPTIME_URL=https://oneuptime.com \
  -e PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false \
  -d oneuptime/probe:{{PROBE_IMAGE_TAG}}
```
@tab Docker Compose
```yaml title="docker-compose.yml"
services:
  oneuptime-probe:
    image: oneuptime/probe:{{PROBE_IMAGE_TAG}}
    container_name: oneuptime-probe
    environment:
      - PROBE_KEY=<probe-key>
      - PROBE_ID=<probe-id>
      - ONEUPTIME_URL=https://oneuptime.com
      - PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false
    network_mode: host
    restart: unless-stopped
```

سپس آن را با `docker compose up -d` راه بیندازید.
@tab Kubernetes
نخست کلید پراب را در یک Secret بگذارید، تا Deployment آن را در خود نگه ندارد:

```bash
kubectl create secret generic oneuptime-probe --from-literal=PROBE_KEY=<probe-key>
```

```yaml title="oneuptime-probe.yaml"
apiVersion: apps/v1
kind: Deployment
metadata:
  name: oneuptime-probe
spec:
  selector:
    matchLabels:
      app: oneuptime-probe
  template:
    metadata:
      labels:
        app: oneuptime-probe
    spec:
      enableServiceLinks: false
      containers:
        - name: oneuptime-probe
          image: oneuptime/probe:{{PROBE_IMAGE_TAG}}
          env:
            - name: PROBE_KEY
              valueFrom:
                secretKeyRef:
                  name: oneuptime-probe
                  key: PROBE_KEY
            - name: PROBE_ID
              value: "<probe-id>"
            - name: ONEUPTIME_URL
              value: "https://oneuptime.com"
            - name: PROBE_HOST_IP_ADDRESSES
              valueFrom:
                fieldRef:
                  fieldPath: status.hostIPs
          resources:
            requests:
              memory: 512Mi
            limits:
              memory: 2Gi
          livenessProbe:
            httpGet:
              path: /status/live
              port: 3874
            initialDelaySeconds: 30
            periodSeconds: 15
          readinessProbe:
            httpGet:
              path: /status/ready
              port: 3874
            periodSeconds: 10
```

سپس آن را با `kubectl apply -f oneuptime-probe.yaml` اعمال کنید.
@tab install.sh
```bash
curl -fsSL https://oneuptime.com/install/probe -o install.sh
ONEUPTIME_URL=https://oneuptime.com \
  PROBE_ID=<probe-id> \
  PROBE_KEY=<probe-key> \
  bash install.sh
```
:::

شبکهٔ میزبان (`--network host`، `network_mode: host`) به پراب امکان می‌دهد از شبکهٔ خود میزبان، از جمله IPv6، استفاده کند. پیش از اجرای آن بدون شبکهٔ میزبان، [پایش مقصدهای IPv6](#پایش-مقصدهای-ipv6) را بخوانید.

هر روش راه‌اندازی پراب را پس از از کار افتادنش و پس از راه‌اندازی دوبارهٔ میزبانش دوباره راه می‌اندازد: Docker و Docker Compose با سیاست راه‌اندازی دوبارهٔ `unless-stopped`، که اسکریپت نصب هم آن را تنظیم می‌کند، و Kubernetes با Deployment خود. پرابی که با فرمانی قدیمی‌تر، بدون `--restart`، راه‌اندازی شده باشد پس از راه‌اندازی دوبارهٔ میزبان متوقف می‌ماند: سیاست را با `docker update --restart unless-stopped oneuptime-probe` به آن بدهید.

هر روش راه‌اندازی پراب را از ایمیج نسخه‌ای که این OneUptime اجرا می‌کند، یعنی `oneuptime/probe:{{PROBE_IMAGE_TAG}}`، راه می‌اندازد، همان‌طور که اسکریپت نصب و فرمان صفحهٔ پراب می‌کنند، تا پراب هر بررسی‌ای را که OneUptime به آن می‌سپارد اجرا کند. این مستندات نسخهٔ OneUptimeی را نام می‌برند که آن‌ها را ارائه می‌کند: در OneUptime خودمیزبان، آن‌ها را همان‌جا باز کنید، یا فرمان را از صفحهٔ پراب کپی کنید.

بدون شبکهٔ میزبان، مانند Deployment کوبرنتیز بالا یا Docker روی یک شبکهٔ bridge، بررسی‌های پراب از نشانی خود میزبان از دستگاه بیرون می‌روند، نشانی‌ای که پراب از درون کانتینرش نمی‌بیند. `PROBE_HOST_IP_ADDRESSES` آن نشانی را به پراب می‌گوید تا [رویدادهای امنیتی](/docs/telemetry/security-events) نظرسنجی‌ها، کشف‌ها و بررسی‌های مانیتور پراب را کار خود آن بشناسد. Deployment کوبرنتیز آن را از `status.hostIPs` می‌گیرد که هر دو نشانی یک گرهٔ دوپشته‌ای را دارد؛ در کوبرنتیز قدیمی‌تر از 1.29 از `status.hostIP` استفاده کنید. روی یک شبکهٔ bridge در Docker، نشانی میزبان را خودتان بدهید، مانند `-e PROBE_HOST_IP_ADDRESSES=192.168.1.20`.

Deployment در Kubernetes همچنین `enableServiceLinks: false` را تنظیم می‌کند. در غیر این صورت Kubernetes برای هر Service در namespace پراب یک متغیر به آن می‌دهد، و Serviceی به نام `redis`، `database` یا `clickhouse` مقداری مانند `REDIS_PORT=tcp://10.96.12.7:6379` را با نام یکی از تنظیمات OneUptime به آن می‌دهد: پراب آن را نادیده می‌گیرد و این را در لاگش می‌گوید. Kubernetes وقتی `/status/live` دیگر پاسخ ندهد پراب را دوباره راه‌اندازی می‌کند، و وقتی `/status/ready` بگوید به OneUptime وصل شده است آن را آماده به شمار می‌آورد.

این روش همهٔ انواع مانیتور را به‌جز سینتتیک‌ها اجرا می‌کند. برای آن‌ها پراب به یک `browser-runner` در کنار خود نیاز دارد که اسکریپت نصب آن را هم راه می‌اندازد: [اجرای مانیتورهای سینتتیک](#اجرای-مانیتورهای-سینتتیک) را ببینید.

### بررسی اتصال

ظرف یکی دو دقیقه، **وضعیت** پراب در جدول **پراب‌های سفارشی** **متصل** نشان می‌دهد. اگر همچنان **قطع‌شده** است، دلیلش در لاگ پراب آمده است: [بررسی پراب قطع‌شده](#بررسی-پراب-قطعشده) را ببینید.

### بررسی یک مانیتور با پراب

پراب فقط مانیتورهایی را بررسی می‌کند که به آن‌ها افزوده شده است. یک مانیتور تازه پراب‌هایش را در گام **پراب‌ها و بازه** از **ساخت مانیتور** برمی‌گزیند. برای مانیتوری که از پیش هست، آن را باز کنید و به **پیکربندی** > **پراب‌ها و بازه** بروید. این صفحه سه کارت دارد:

- **بازه پایش**: هر کدام از پراب‌های مانیتور هر چند وقت یک بار آن را بررسی می‌کند. یک بازه را برگزینید و بی‌درنگ ذخیره می‌شود. برای مانیتورهای Synthetic، Custom Code و گواهی SSL بازه‌های ۵ دقیقه یا بیشتر پیشنهاد می‌شود؛ مانیتوری که از پیش روی بازهٔ کوتاه‌تری است، یا روی زمان‌بندی‌ای که از راه API گذاشته شده، آن را نگه می‌دارد و در فهرست نشانش می‌دهد.
- **پراب‌ها**: روی **افزودن پراب** کلیک کنید و پراب سفارشی خود را برگزینید. برای اینکه پرابی دیگر این مانیتور را بررسی نکند، آن را با **ویرایش** در منوی ردیف خاموش کنید، یا ردیف را حذف کنید.
- **توافق پراب‌ها**: چند پراب از پراب‌های مانیتور باید پیش از تغییر وضعیت آن یک نتیجه را ببینند، که در جملهٔ «وقتی ... پراب هم‌نظر باشند، وضعیت این مانیتور را تغییر بده» وارد می‌شود. برای همهٔ آن‌ها کادر را خالی بگذارید. فقط پراب‌های روشن و متصل شرکت دارند، پس عددی بزرگ‌تر از آن هم یعنی همهٔ آن‌ها. پرابی که ۱۵ دقیقه یا بیشتر نتوانسته این مانیتور را بررسی کند، مثل پراب بدون مرورگر در یک مانیتور Synthetic، تا وقتی مانیتور را دوباره بررسی نکند شرکت ندارد. عدد وقتی از کادر بیرون می‌روید یا **Enter** را می‌زنید ذخیره می‌شود.

مانیتورهایی که پراب‌ها بررسی‌شان نمی‌کنند (دستی، درخواست ورودی، ایمیل ورودی، سرور، دستگاه شبکه و مانیتورهای تله‌متری) صفحهٔ پراب‌ها و بازه ندارند.
:::

> [!TIP]
> پرابی که باید نشانی‌های خصوصی، مانند `http://10.0.0.5/health`، را بررسی کند به `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true` نیاز دارد. پراب‌ها نشانی‌های خصوصی را رد می‌کنند تا وقتی که اجازه‌شان را بدهید: [دسترسی به شبکه خصوصی](/docs/self-hosted/private-network-access) را ببینید. اگر به دریافت غیرفعال Syslog یا جریان روی پورت‌های میزبان نیاز ندارید، `PROBE_SYSLOG_RECEIVER_ENABLED=false` و `PROBE_NETFLOW_RECEIVER_ENABLED=false` را تنظیم کنید (یا از اسکریپت `/install/probe` سرور خود استفاده کنید که به‌طور پیش‌فرض آن‌ها را خاموش می‌کند).

## اجرای مانیتورهای سینتتیک

پراب مرورگری از خودش ندارد. [مانیتورهای سینتتیک](/docs/monitor/synthetic-monitor) در کانتینر دومی کنار آن اجرا می‌شوند، `browser-runner` (`oneuptime/browser-runner`)، که Chromium و Firefox را در خود دارد. بدون آن، پراب همهٔ انواع دیگر مانیتور را بررسی می‌کند، اما مانیتور سینتتیکی که هیچ پراب دیگری آن را بررسی نمی‌کند اصلاً بررسی نمی‌شود: صفحه‌اش این را می‌گوید و به مالکانش یک بار خبر داده می‌شود. اسکریپت نصب یک `browser-runner` کنار پراب راه می‌اندازد. در روش‌های دیگر، پراب را این‌گونه راه‌اندازی کنید:

:::tabs
@tab Docker
کانتینر `browser-runner` را راه بیندازید:

```bash
docker run --name oneuptime-browser-runner --network host --restart unless-stopped \
  --user 65532:65532 \
  -v oneuptime-browser-runner-key:/run/oneuptime-browser-runner \
  -d oneuptime/browser-runner:{{PROBE_IMAGE_TAG}}
```

سپس پراب را با `docker rm -f oneuptime-probe` حذف کنید و آن را با سه خط بیشتر دوباره اجرا کنید:

```bash
docker run --name oneuptime-probe --network host --restart unless-stopped \
  -v oneuptime-browser-runner-key:/run/oneuptime-browser-runner:ro \
  -e PROBE_BROWSER_RUNNER_URL=http://127.0.0.1:4100 \
  -e PROBE_BROWSER_RUNNER_KEY_FILE=/run/oneuptime-browser-runner/key \
  -e PROBE_KEY=<probe-key> \
  -e PROBE_ID=<probe-id> \
  -e ONEUPTIME_URL=https://oneuptime.com \
  -e PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false \
  -d oneuptime/probe:{{PROBE_IMAGE_TAG}}
```
@tab Docker Compose
```yaml title="docker-compose.yml"
services:
  oneuptime-probe:
    image: oneuptime/probe:{{PROBE_IMAGE_TAG}}
    container_name: oneuptime-probe
    environment:
      - PROBE_KEY=<probe-key>
      - PROBE_ID=<probe-id>
      - ONEUPTIME_URL=https://oneuptime.com
      - PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false
      - PROBE_BROWSER_RUNNER_URL=http://127.0.0.1:4100
      - PROBE_BROWSER_RUNNER_KEY_FILE=/run/oneuptime-browser-runner/key
    volumes:
      - browser-runner-key:/run/oneuptime-browser-runner:ro
    network_mode: host
    restart: unless-stopped

  browser-runner:
    image: oneuptime/browser-runner:{{PROBE_IMAGE_TAG}}
    user: "65532:65532"
    volumes:
      - browser-runner-key:/run/oneuptime-browser-runner
    network_mode: host
    restart: unless-stopped

volumes:
  browser-runner-key:
```

سپس هر دو را با `docker compose up -d` راه بیندازید.
@tab Kubernetes
کانتینر `browser-runner` را در `oneuptime-probe.yaml` به پاد پراب اضافه کنید، و این خط‌ها را به کانتینر خود پراب:

```yaml title="oneuptime-probe.yaml"
spec:
  template:
    spec:
      containers:
        - name: oneuptime-probe
          env:
            - name: PROBE_BROWSER_RUNNER_URL
              value: "http://127.0.0.1:4100"
            - name: PROBE_BROWSER_RUNNER_KEY_FILE
              value: "/run/oneuptime-browser-runner/key"
          volumeMounts:
            - name: browser-runner-key
              mountPath: /run/oneuptime-browser-runner
              readOnly: true
        - name: browser-runner
          image: oneuptime/browser-runner:{{PROBE_IMAGE_TAG}}
          securityContext:
            runAsUser: 65532
            runAsGroup: 65532
          resources:
            requests:
              memory: 256Mi
            limits:
              memory: 2Gi
          volumeMounts:
            - name: browser-runner-key
              mountPath: /run/oneuptime-browser-runner
      volumes:
        - name: browser-runner-key
          emptyDir:
            medium: Memory
```

سپس آن را با `kubectl apply -f oneuptime-probe.yaml` اعمال کنید. `browser-runner` با سقف حافظهٔ 2Gi خود، هر بار یک بررسی سینتتیک اجرا می‌کند: [مانیتور سینتتیک](/docs/monitor/synthetic-monitor#محدودیتها) می‌گوید بررسی‌های هم‌زمان بیشتر چه لازم دارند.
@tab install.sh
اسکریپت نصب هر دو را راه می‌اندازد. برای پرابی که پیش از OneUptime 18.8 نصب شده، `install.sh` را با همان شناسه و کلید دوباره اجرا کنید: `browser-runner` را اضافه می‌کند و تنظیمات `.env` پراب را نگه می‌دارد.
:::

کانتینر `browser-runner` فقط روی `127.0.0.1` گوش می‌دهد و بررسی را فقط با کلیدی می‌پذیرد که در هر راه‌اندازی در پوشهٔ مشترک می‌نویسد، پس فقط پراب از آن استفاده می‌کند. این کانتینر با کاربر پراب، `65532`، اجرا می‌شود تا پراب بتواند کلید را بخواند.

اگر برنامهٔ دیگری پورت 4100 را دارد، مثل سروری که خود OneUptime را اجرا می‌کند، `PORT` را روی `browser-runner` یک پورت آزاد بگذارید، و همان پورت را در `PROBE_BROWSER_RUNNER_URL`. اسکریپت نصب `PROBE_BROWSER_RUNNER_PORT` را می‌گیرد. اگر پراب [از راه پراکسی](#اتصال-از-راه-پراکسی) می‌رود، همان `HTTP_PROXY_URL`، `HTTPS_PROXY_URL` و `NO_PROXY` را به `browser-runner` بدهید: مرورگرهای آن هم از پراکسی می‌روند.

:::details پراب سراسری دوم با Docker Compose
در Docker Compose فقط یک `browser-runner` راه می‌افتد، برای `probe-1`. اگر `probe-2` از `docker-compose.base.yml` را هم اجرا می‌کنید، در `docker-compose.override.yml` یکی برای خودش به آن بدهید و سپس `npm start` را اجرا کنید:

```yaml title="docker-compose.override.yml"
services:
  probe-2:
    image: oneuptime/probe:${APP_TAG}
    extends:
      file: ./docker-compose.base.yml
      service: probe-2
    environment:
      PROBE_BROWSER_RUNNER_URL: http://127.0.0.1:4101
      PROBE_BROWSER_RUNNER_KEY_FILE: /run/oneuptime-browser-runner/key
    volumes:
      - browser-runner-2-key:/run/oneuptime-browser-runner

  browser-runner-2:
    image: oneuptime/browser-runner:${APP_TAG}
    extends:
      file: ./docker-compose.base.yml
      service: browser-runner
    environment:
      PORT: 4101
    volumes:
      - browser-runner-2-key:/run/oneuptime-browser-runner

volumes:
  browser-runner-2-key:
```
:::

## پراب برای پینگ به چه نیاز دارد

ایمیج پراب با کاربر `65532` اجرا می‌شود، نه با root. Docker، و Kubernetes با بیشتر محیط‌های اجرای کانتینر، قابلیت `NET_RAW` را به کانتینر می‌دهد، و ایمیج آن را به `ping`، کشف شبکه و ضبط بسته‌ها می‌سپارد. پرابی که با یکی از دستورهای بالا شروع شده به چیز دیگری نیاز ندارد.

پرابی که نتواند پینگ بفرستد این را در صفحهٔ خود، زیر **خودآزمایی‌ها**، با دلیلش می‌گوید. به یکی از این‌ها نیاز دارد:

- **قابلیت `NET_RAW`.** آن را در Docker با `--cap-add NET_RAW`، در Docker Compose با `cap_add` یا در Kubernetes با `securityContext.capabilities.add` بیفزایید. با نسخه‌ای از Docker پیش از 26، گزینهٔ `no-new-privileges` را کنار بگذارید: این گزینه قابلیت را از هر کاربری جز root دور نگه می‌دارد.
- **یک `net.ipv4.ping_group_range` که کاربرش را در بر بگیرد.** با شبکهٔ میزبان، مقدار میزبان به حساب می‌آید: `sudo sysctl -w net.ipv4.ping_group_range="0 2147483647"`. در Kubernetes آن را زیر `securityContext.sysctls` در پادِ پراب تنظیم کنید. این برای مانیتورهای Ping و IP و برای کشف کافی است، نه برای ضبط بسته‌ها.

گیرنده‌ای روی پورتی پایین‌تر از 1024، مانند UDP 162 برای تله‌های SNMP، به همین ترتیب به قابلیت `NET_BIND_SERVICE` نیاز دارد، یا به یک `net.ipv4.ip_unprivileged_port_start` که از آن پورت بالاتر نباشد.

## به‌روزرسانی پراب

پراب نسخهٔ ایمیجی را اجرا می‌کند که از آن راه‌اندازی شده است. برای به‌روزرسانی آن، آن را با همان شناسه و کلید پراب از ایمیج نسخه‌ای که OneUptime اجرا می‌کند، یعنی `oneuptime/probe:{{PROBE_IMAGE_TAG}}`، دوباره راه‌اندازی کنید. ایمیج `oneuptime/probe:release` همیشه تازه‌ترین نسخه است، که ممکن است از یک OneUptime خودمیزبان تازه‌تر باشد.

پراب سروری که کانال پایدار را دنبال می‌کند می‌تواند به‌جای آن `oneuptime/probe:stable`، تازه‌ترین نسخهٔ پایدار، را اجرا کند: [کانال‌های انتشار](/docs/installation/upgrading#کانالهای-انتشار) را ببینید.

کانتینر [`browser-runner`](#اجرای-مانیتورهای-سینتتیک) کنار یک پراب از همان نسخه است: `oneuptime/browser-runner` را همراه پراب و به همان روش به‌روز کنید. `update.sh` هر دو را به‌روز می‌کند.

:::tabs
@tab Docker
```bash
docker pull oneuptime/probe:{{PROBE_IMAGE_TAG}}
docker rm -f oneuptime-probe
```

سپس فرمان [اجرای پراب](#اجرای-پراب) را دوباره اجرا کنید.
@tab Docker Compose

`image` پراب را در `docker-compose.yml` روی `oneuptime/probe:{{PROBE_IMAGE_TAG}}` بگذارید، سپس:

```bash
docker compose pull oneuptime-probe
docker compose up -d oneuptime-probe
```
@tab Kubernetes
```bash
kubectl set image deployment/oneuptime-probe oneuptime-probe=oneuptime/probe:{{PROBE_IMAGE_TAG}}
```

همین ایمیج را در `oneuptime-probe.yaml` بنویسید، تا اعمال دوبارهٔ فایل آن را نگه دارد.
@tab install.sh
```bash
./oneuptime-probe/update.sh
```

`update.sh` در پوشهٔ پراب است، یعنی `./oneuptime-probe` مگر اینکه `ONEUPTIME_PROBE_DIR` را تنظیم کرده باشید. از OneUptime می‌پرسد چه نسخه‌ای را اجرا می‌کند، پراب را از ایمیج همان نسخه راه‌اندازی می‌کند و نسخه را در `.env` پراب می‌نویسد. وقتی دسترسی به OneUptime ممکن نباشد، چیزی را تغییر نمی‌دهد و همین را می‌گوید. برای پرابی که پیش از آنکه اسکریپت نصب `update.sh` را بنویسد نصب شده است، `install.sh` را دوباره با همان شناسه و کلید اجرا کنید.

برای اینکه پراب بدون اینکه کسی `update.sh` را اجرا کند روی نسخهٔ OneUptime بماند، هنگام اجرای `install.sh` مقدار `ONEUPTIME_PROBE_DAILY_UPDATE=true` را تنظیم کنید: این کار `update.sh` را به crontab کاربری که آن را اجرا می‌کند می‌افزاید، روزی یک بار.
:::

صفحهٔ پراب نسخه‌ای را که اجرا می‌کند زیر **وضعیت پراب** نشان می‌دهد. پرابی قدیمی‌تر از 17.1.0 نمی‌تواند کدهای یک [راز کد یک‌بارمصرف](/docs/monitor/monitor-secrets#ورود-با-کد-یکبارمصرف) را بسازد: صفحه‌اش این را می‌گوید، و فرم مانیتوری که بررسی‌اش می‌کند هم. همین دربارهٔ پرابی هم صدق می‌کند که قدیمی‌تر از آن است که بدنهٔ درخواست یک مانیتور API را بفرستد، وقتی یک آرایهٔ JSON، یک مقدار تنها یا متن است، یا [پاسخ LDAP](/docs/monitor/port-monitor#سرورهای-دایرکتوری) را بخواهد که یک مانیتور پورت لازم دارد.

پرابی که نسخه‌اش از OneUptime جلوتر است، مانند پرابی که پیش از ارتقای یک OneUptime خودمیزبان از `oneuptime/probe:release` راه‌اندازی شده است، این را هم در صفحه‌اش می‌گوید، همراه با ایمیج نسخهٔ OneUptime که باید از آن راه‌اندازی شود.

وقتی پرابی یک نسخهٔ اصلی یا بیشتر از OneUptime عقب بیفتد، به مالکانش یک بار خبر داده می‌شود، همراه با آنچه ندارد و پیوندی به این بخش؛ پرابی که مالکی ندارد به مالکان پروژه خبر می‌دهد. دوباره فقط وقتی خبر داده می‌شود که از یک نسخهٔ اصلی بعدی عقب بیفتد، یا پس از به‌روزرسانی دوباره عقب بیفتد. هر کس با **پراب یک نسخهٔ اصلی عقب است** در **تنظیمات کاربر** > **تنظیمات اعلان** انتخاب می‌کند که چگونه باخبر شود: در آغاز با ایمیل. پرابی که فقط چند نسخهٔ فرعی عقب است این را در صفحهٔ خودش نشان می‌دهد و به کسی خبر داده نمی‌شود.

## پراب هنگام اعلام حضور چه می‌فرستد

هر درخواست پراب شناسه و کلیدش، نسخه‌ای که اجرا می‌کند و کارهایی که از آن برمی‌آید را با خود دارد، و دقیقه‌ای یک بار با نشانی‌هایی که خودش را با آن‌ها می‌شناسد و آنچه از آخرین اعلام حضورش روی آن درست پیش نرفته است اعلام حضور می‌کند. جز نتیجهٔ بررسی‌هایش و آنچه هشدارها و خطاهایش می‌گویند، چیز دیگری دربارهٔ شبکهٔ شما فرستاده نمی‌شود.

هر درخواست پراب و نسخهٔ آن را هم در هدر `User-Agent` نام می‌برد، مانند `OneUptime-Probe/19.0.0`. دیوار آتشی جلوی یک OneUptime خودمیزبان می‌تواند پراب‌ها را با همین نام عبور دهد: [عبور دادن پراب‌ها، عامل‌ها و CLI از دیوار آتش](/docs/installation/docker-compose#عبور-دادن-پرابها-عاملها-و-cli-از-دیوار-آتش) را ببینید.

| فیلد | زمان ارسال | OneUptime با آن چه می‌کند |
| --- | --- | --- |
| `probeVersion` | با هر درخواست | نسخه‌ای را که پراب اجرا می‌کند نگه می‌دارد. صفحهٔ آن و **پراب‌های سفارشی** نشان می‌دهند کی از OneUptime قدیمی‌تر است، و وقتی یک نسخهٔ اصلی عقب بیفتد به مالکانش یک بار خبر داده می‌شود. |
| `probeCapabilities` | با هر درخواست | فقط کاری را به پراب می‌سپارد که از آن برمی‌آید. بررسی‌ای که به پراب تازه‌تری نیاز دارد، با جمله‌ای که می‌گوید پراب را به‌روزرسانی کنید، شکست می‌خورد. |
| `probeInterfaceAddresses` | دقیقه‌ای یک بار | نشانی‌های رابط‌های شبکهٔ پراب و نشانی‌هایی را که `PROBE_HOST_IP_ADDRESSES` به آن می‌دهد نگه می‌دارد. [رویدادهای امنیتی](/docs/telemetry/security-events) با این‌ها نظرسنجی‌ها، کشف‌ها و بررسی‌های مانیتور خود پراب را در جریان‌های شبکهٔ شما می‌شناسد و فهرست مسدودسازی هرگز آن‌ها را مسدود نمی‌کند. نشانی‌های loopback، link-local و multicast کنار گذاشته می‌شوند. |
| `recentProblems` | همراه یک اعلام حضور، وقتی چیز تازه‌ای باشد | هشدارها و خطاهایی را که پراب در لاگ ثبت کرد (حداکثر ۵۰ مورد آخر)، هر باری که نتوانست به OneUptime برسد، و تنظیماتی را که هنگام راه‌اندازی چاپ کرد، که یک بار و سپس هر ساعت فرستاده می‌شوند، ۲۴ ساعت و فقط در Valkey نگه می‌دارد. کلیدها و رمزهای عبور، مانند لاگش، پنهان می‌شوند. صفحهٔ پراب آن‌ها را زیر **مشکل‌های اخیر** و **تنظیمات راه‌اندازی** به مالکان پروژه و مدیران پروژه نشان می‌دهد. وقتی پراب با `PROBE_SEND_RECENT_LOGS=false` راه‌اندازی شده باشد فرستاده نمی‌شود. |

OneUptime همچنین نشانی‌ای را که پراب از آن اعلام حضور می‌کند، همان‌طور که می‌بیند، نگه می‌دارد: اگر شبکهٔ شما NAT داشته باشد، نشانی NAT. صفحهٔ پراب هر دو را زیر **وضعیت پراب**، با عنوان **نشانی اعلام حضور** و **نشانی‌های رابط‌ها**، به هر کسی که بتواند پراب را بخواند نشان می‌دهد، و برای پرابی که هنوز اعلام حضور نکرده هیچ‌کدام را.

آنچه پراب دربارهٔ نشانی‌های خودش می‌گوید فقط ادعای خود اوست، و هر کس کلیدش را داشته باشد می‌تواند هر نشانی‌ای را اعلام کند. پس رویدادهای امنیتی هرگز ترافیک را فقط به خاطر نشانی‌اش کنار نمی‌گذارد: هر میزبان و پورتی که به آن رسیده باید از همان‌هایی باشد که پراب برای رسیدن به آن‌ها تنظیم شده، و هرچه فراتر از آن باشد با نام پراب گزارش می‌شود.

## اتصال از راه پراکسی

اگر پراب برای رسیدن به OneUptime یا سایت‌هایی که بررسی می‌کند باید از پراکسی بگذرد، نشانی پراکسی را به آن بدهید:

| متغیر | چه می‌کند |
| --- | --- |
| `HTTPS_PROXY_URL` | پراکسی نشانی‌های HTTPS، از جمله خود OneUptime و بیشتر سایت‌ها. |
| `HTTP_PROXY_URL` | پراکسی نشانی‌های HTTP ساده. |
| `NO_PROXY` | میزبان‌هایی که پراب مستقیم به آن‌ها می‌رسد، جداشده با ویرگول. |

نشانی پراکسی را به شکل `http://proxy.example.com:8080` بنویسید، یا وقتی نام کاربری و گذرواژه می‌خواهد به شکل `http://username:password@proxy.example.com:8080`. بیشتر پراکسی‌ها هر دو گونه نشانی را پاسخ می‌دهند، پس هر دو متغیر را روی یک URL بگذارید.

:::tabs
@tab Docker
```bash
docker run --name oneuptime-probe --network host --restart unless-stopped \
  -e PROBE_KEY=<probe-key> \
  -e PROBE_ID=<probe-id> \
  -e ONEUPTIME_URL=https://oneuptime.com \
  -e PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false \
  -e HTTP_PROXY_URL=http://proxy.example.com:8080 \
  -e HTTPS_PROXY_URL=http://proxy.example.com:8080 \
  -e NO_PROXY=localhost,.internal.example.com \
  -d oneuptime/probe:{{PROBE_IMAGE_TAG}}
```
@tab Docker Compose
```yaml title="docker-compose.yml"
services:
  oneuptime-probe:
    image: oneuptime/probe:{{PROBE_IMAGE_TAG}}
    container_name: oneuptime-probe
    environment:
      - PROBE_KEY=<probe-key>
      - PROBE_ID=<probe-id>
      - ONEUPTIME_URL=https://oneuptime.com
      - PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false
      - HTTP_PROXY_URL=http://proxy.example.com:8080
      - HTTPS_PROXY_URL=http://proxy.example.com:8080
      - NO_PROXY=localhost,.internal.example.com
    network_mode: host
    restart: unless-stopped
```
@tab Kubernetes
```yaml title="oneuptime-probe.yaml"
apiVersion: apps/v1
kind: Deployment
metadata:
  name: oneuptime-probe
spec:
  selector:
    matchLabels:
      app: oneuptime-probe
  template:
    metadata:
      labels:
        app: oneuptime-probe
    spec:
      enableServiceLinks: false
      containers:
        - name: oneuptime-probe
          image: oneuptime/probe:{{PROBE_IMAGE_TAG}}
          env:
            - name: PROBE_KEY
              valueFrom:
                secretKeyRef:
                  name: oneuptime-probe
                  key: PROBE_KEY
            - name: PROBE_ID
              value: "<probe-id>"
            - name: ONEUPTIME_URL
              value: "https://oneuptime.com"
            - name: HTTP_PROXY_URL
              value: "http://proxy.example.com:8080"
            - name: HTTPS_PROXY_URL
              value: "http://proxy.example.com:8080"
            - name: NO_PROXY
              value: "localhost,.internal.example.com"
            - name: PROBE_HOST_IP_ADDRESSES
              valueFrom:
                fieldRef:
                  fieldPath: status.hostIPs
          resources:
            requests:
              memory: 512Mi
            limits:
              memory: 2Gi
          livenessProbe:
            httpGet:
              path: /status/live
              port: 3874
            initialDelaySeconds: 30
            periodSeconds: 15
          readinessProbe:
            httpGet:
              path: /status/ready
              port: 3874
            periodSeconds: 10
```
:::

آنچه از پراکسی می‌گذرد:

- **درخواست‌های خود پراب به OneUptime.**
- **بررسی‌های HTTP مانیتورها**: مانیتورهای Website، API، صفحه وضعیت خارجی، گواهی SSL، Synthetic و دامنه. مانیتورهای گواهی SSL و Synthetic از `HTTPS_PROXY_URL` استفاده می‌کنند، یا از `HTTP_PROXY_URL` وقتی فقط آن تنظیم شده باشد. درخواست‌های مانیتورهای Custom Code مستقیم و بدون پراکسی فرستاده می‌شوند.
- **نه بررسی‌های دیگر.** Ping، Port، DNS، SNMP و بررسی‌های دیگری که HTTP نیستند مستقیم وصل می‌شوند.

هر ورودی `NO_PROXY` یک نام میزبان است (`api.internal`)، دامنه‌ای با نقطه یا `*.` در آغاز برای هر نامی زیر آن (`.internal.example.com`)، هر کدام از این‌ها با یک `:port`، یک نشانی (`10.0.0.5`، `fd00::5`)، یک بازهٔ نشانی (`10.0.0.0/8`، `fd00::/8`)، یا `*` برای همه چیز. یک بازه با مانیتوری جور درمی‌آید که URL آن نشانی‌ای درون بازه دارد، نه با نام میزبانی که به نشانی‌ای درون آن تفکیک می‌شود: چنین نام‌هایی را هم بنویسید. همهٔ مانیتورها فهرست را به یک شکل می‌خوانند، و پراب هنگام راه‌اندازی برای هر ورودی‌ای که نمی‌تواند بخواند هشداری در لاگ ثبت می‌کند و آن را نادیده می‌گیرد. نام‌های با حروف کوچک `http_proxy`، `https_proxy` و `no_proxy`، و همچنین `HTTP_PROXY` و `HTTPS_PROXY` هم کار می‌کنند.

## پایش مقصدهای IPv6

پراب فقط وقتی می‌تواند یک مقصد IPv6 را پایش کند که شبکهٔ خودش IPv6 داشته باشد:

- **Docker با `--network host`، یا Compose با `network_mode: host`** (چیدمان‌های بالا): پراب شبکهٔ میزبان را به اشتراک می‌گذارد، پس دقیقاً وقتی IPv6 دارد که میزبان داشته باشد.
- **یک شبکهٔ bridge در Docker** (آنچه بدون شبکهٔ میزبان می‌گیرید): بدون IPv6، مگر اینکه IPv6 برای آن شبکه روشن باشد (پایین‌تر را ببینید).
- **Kubernetes**: پادها فقط روی کلاستر دوپشته‌ای یا فقط-IPv6 دارای IPv6 هستند.

برای بررسی، از درون پراب یک نشانی عمومی IPv6 را ping کنید:

:::tabs
@tab Docker
```bash
docker exec oneuptime-probe ping -6 -c 1 2001:4860:4860::8888
```
@tab Kubernetes
```bash
kubectl exec deploy/oneuptime-probe -- ping -6 -c 1 2001:4860:4860::8888
```
:::

`1 received` یعنی پراب می‌تواند به مقصدهای IPv6 برسد. اگر پراب IPv6 قابل‌استفاده‌ای نداشته باشد، `ping` بی‌درنگ شکست می‌خورد و خطا دلیلش را می‌گوید:

| خطا | چه معنایی دارد |
| --- | --- |
| `Network is unreachable` | شبکهٔ پراب هیچ مسیر IPv6 ندارد: یک شبکهٔ bridge در Docker بدون IPv6، یک کلاستر Kubernetes فقط-IPv4، یا میزبانی بدون اتصال IPv6. |
| `Cannot assign requested address` | IPv6 در فضای نام شبکهٔ پراب خاموش است. `net.ipv6.conf.all.disable_ipv6` و `net.ipv6.conf.lo.disable_ipv6` را بررسی کنید: در [کانتینری که شبکهٔ پراب را به اشتراک می‌گذارد](#آزمایش-از-درون-پراب)، `cat /proc/sys/net/ipv6/conf/all/disable_ipv6` وقتی خاموش است `1` چاپ می‌کند. با شبکهٔ میزبان، این‌ها تنظیمات میزبان‌اند. |
| `Address family not supported by protocol` | کرنل با `ipv6.disable=1` بوت شده، پس ماشین اصلاً IPv6 ندارد. آن را از خط فرمان کرنل بردارید و دوباره راه‌اندازی کنید، یا پراب را روی ماشین دیگری اجرا کنید. |

در هر یک از این حالت‌ها چیزی به مقصد فرستاده نشده، پس پراب نمی‌تواند بگوید مقصد بالاست یا نه. بررسی همچنان شکست می‌خورد، اما دلیل شکست یک مانیتور Ping به‌جای اینکه بگوید مقصد پاسخ نداد، پراب را نام می‌برد:

```text
This probe cannot send IPv6 traffic (ping6: connect: Cannot assign requested address), so 2001:db8::1 was never contacted. The probe has no usable IPv6 address or route; this says nothing about whether 2001:db8::1 is up. Monitor IPv6 destinations from a probe that has IPv6 connectivity.
```

مسیر شبکه‌ای که همراه شکست ثبت می‌شود می‌گوید `Traceroute could not run: this probe cannot send IPv6 traffic (...)`. شبکهٔ پراب را درست کنید، یا مانیتور را به پرابی ببرید که IPv6 دارد.

### IPv6 بدون شبکهٔ میزبان

اگر نمی‌توانید از شبکهٔ میزبان استفاده کنید، پراب را به یک شبکهٔ Docker با IPv6 روشن وصل کنید. خود میزبان همچنان به IPv6 نیاز دارد.

```bash
docker network create --ipv6 oneuptime-probe-ipv6
docker run --name oneuptime-probe --network oneuptime-probe-ipv6 --restart unless-stopped -e PROBE_KEY=<probe-key> -e PROBE_ID=<probe-id> -e ONEUPTIME_URL=https://oneuptime.com -d oneuptime/probe:{{PROBE_IMAGE_TAG}}
```

Docker Engine ۲۷ و نسخه‌های بعدی یک زیرشبکهٔ IPv6 برای شبکه برمی‌گزینند و IPv6 خروجی پراب را پشت نشانی میزبان masquerade می‌کنند. نسخه‌های قدیمی‌تر به یک زیرشبکهٔ IPv6 صریح (برای نمونه `docker network create --ipv6 --subnet fd00:0:0:1::/64 oneuptime-probe-ipv6`) و `"ip6tables": true` همراه با `"experimental": true` در `/etc/docker/daemon.json` نیاز دارند. با Docker Compose، `network_mode: host` را بردارید و `enable_ipv6: true` را روی شبکهٔ پراب بگذارید.

## جست‌وجوی نام NetBIOS در پویش‌های کشف

یک [پویش کشف شبکه](/docs/monitor/network-device-monitor) با **جست‌وجوی نام‌های Windows (NetBIOS)** روشن، از پراب پرس‌وجوهای نام NetBIOS (NBSTAT) را به هر میزبانی می‌فرستد که نام سامانهٔ SNMP ندارد. برای پویش‌هایی که از آن استفاده می‌کنند، این ترافیک را مجاز کنید:

- **از کدام میزبان‌ها پرسیده می‌شود:** همهٔ میزبان‌های کشف‌شده‌ای که نام سامانهٔ SNMP ندارند، و فقط در نشانی‌های خصوصی (`10.0.0.0/8`، `172.16.0.0/12`، `192.168.0.0/16`) یا نشانی‌های NAT در سطح اپراتور (`100.64.0.0/10`). هرگز از نشانی‌های عمومی پرسیده نمی‌شود. نخست از میزبان‌هایی پرسیده می‌شود که نام DNS معکوس (PTR) هم ندارند، و سپس از آن‌هایی که دارند.
- **خروجی:** UDP از یک پورت مبدأ موقت (تصادفی، با شمارهٔ بالا) روی پراب به پورت UDP شمارهٔ ۱۳۷ آن میزبان‌ها. تنظیمات پراکسی بالا روی آن اعمال نمی‌شوند.
- **ورودی:** پاسخ‌ها، از پورت UDP شمارهٔ ۱۳۷ هر میزبان به همان پورت موقت. یک فایروال stateful آن‌ها را خودکار مجاز می‌کند. بدون آن‌ها، میزبان‌ها همچنان با نشانی IP خود نام‌گذاری می‌شوند.

این جست‌وجو به هیچ قابلیت اضافه‌ای برای کانتینر نیاز ندارد و از شبکهٔ پاد Kubernetes هم کار می‌کند. در هر پویش حداکثر از ۲٬۰۰۰ میزبان پرس‌وجو می‌کند (`PROBE_DISCOVERY_NETBIOS_MAX_HOSTS` این عدد را تا ۴٬۰۰۰ بالا می‌برد)، برای هر میزبانی که پاسخ ندهد یک پرس‌وجوی دیگر می‌فرستد، آهنگ پرس‌وجوها را حدود ۱۰۰ در ثانیه نگه می‌دارد، و در سقف زمانی‌ای که از همین کار اندازه‌گیری می‌شود متوقف می‌شود - حدود ۵۴ ثانیه برای جست‌وجوی کامل ۲٬۰۰۰ میزبانی، و هرگز بیش از دو دقیقه. پراب‌های سراسری هرگز پرس‌وجوی NetBIOS نمی‌فرستند، پویش هر چه بگوید، پس پویش‌هایی را که به نام NetBIOS نیاز دارند از یک پراب سفارشی اجرا کنید. این گزینه برای پویش‌های تازه روشن است. پرس‌وجوهای NBSTAT به میزبان‌های بسیار می‌توانند قاعده‌های تشخیص نفوذ را برانگیزند، پس در پویش شبکه‌هایی که این مهم است خاموشش کنید، یا پیشاپیش به تیم امنیت خود خبر دهید.

## متغیرهای محیطی

پراب تنظیماتش را هنگام راه‌اندازی از محیط خود می‌خواند: یکی را تغییر دهید، سپس پراب را دوباره راه‌اندازی کنید. عددی که پراب نتواند بخواند، یا عددی بیرون از بازه‌ای که یک متغیر می‌پذیرد، نادیده گرفته می‌شود و مقدار پیش‌فرض به کار می‌رود؛ سقف‌های ضبط بسته به‌جای آن به درون بازهٔ خود آورده می‌شوند.

### الزامی

| متغیر | چیست |
| --- | --- |
| `PROBE_KEY` | کلید پراب، از **نمایش شناسه و کلید**. بدون آن، پراب هنگام راه‌اندازی متوقف می‌شود. |
| `PROBE_ID` | شناسهٔ پراب، از **نمایش شناسه و کلید**. بدون آن، پراب هنگام راه‌اندازی متوقف می‌شود. |
| `ONEUPTIME_URL` | جایی که OneUptime است: `https://oneuptime.com`، یا نشانی نصب خودتان. بدون آن، پراب هنگام راه‌اندازی متوقف می‌شود. |

### بررسی مانیتورها

| متغیر | پیش‌فرض | چه می‌کند |
| --- | --- | --- |
| `PROBE_MONITORING_WORKERS` | `10` | پراب هم‌زمان چند دسته مانیتور را بررسی می‌کند. |
| `PROBE_MONITOR_FETCH_LIMIT` | `50` | هر دسته چند مانیتور دارد. |
| `PROBE_MONITOR_RETRY_LIMIT` | `3` | تلاش‌های دوباره پس از نخستین تلاش یک بررسی ناموفق، وقتی یک گام شمار خودش را تعیین نکند، یعنی تا ۴ تلاش. `0` تلاش دوباره را خاموش می‌کند. |
| `PROBE_MONITOR_CHECK_TIMEOUT_IN_MS` | `900000` | مهلت بررسی یک مانیتور. بررسی‌ای که تا آن زمان تمام نشده باشد ناموفق است، و مانیتور در دور بعد دوباره بررسی می‌شود. وقتی مهلت اسکریپت‌های Synthetic بالا برود، پیش‌فرض هم بزرگ‌تر می‌شود تا هیچ اسکریپتی نیمه‌کاره قطع نشود. |
| `PROBE_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS` | `60000` | مهلت اسکریپت‌های مانیتور Synthetic، به میلی‌ثانیه. |
| `PROBE_BROWSER_RUNNER_URL` | ندارد | نشانی‌ای که `browser-runner` پراب در آن پاسخ می‌دهد، مانند `http://127.0.0.1:4100`. بدون آن، پراب هیچ مانیتور سینتتیکی اجرا نمی‌کند. [اجرای مانیتورهای سینتتیک](#اجرای-مانیتورهای-سینتتیک) را ببینید. |
| `PROBE_BROWSER_RUNNER_KEY_FILE` | ندارد | فایلی که `browser-runner` کلید خود را در آن می‌نویسد. پراب این کلید را با هر بررسی می‌فرستد. |
| `PROBE_BROWSER_RUNNER_KEY` | ندارد | خود کلید، برای یک پراب و یک `browser-runner` که پوشهٔ مشترکی ندارند: روی هر دو یک کلید بگذارید. |
| `PROBE_SYNTHETIC_MONITOR_CHROMIUM_SANDBOX_ENABLED` | `false` | تنظیمی برای `browser-runner`: آن را همان‌جا روی `true` بگذارید تا Chromium در مانیتورهای Synthetic درون سندباکس خودش اجرا شود. فقط وقتی روشنش کنید که کانتینر آن با یک پروفایل seccomp اجرا می‌شود که سندباکس را مجاز می‌کند، مانند پروفایل Playwright: بدون آن، Chromium نمی‌تواند شروع شود. تا وقتی خاموش است، `browser-runner` هنگام شروع یک هشدار در لاگ می‌نویسد. |
| `PROBE_SYNTHETIC_MONITOR_MAX_QUEUE_SIZE` | `16` | حداکثر تعداد اجراهای مانیتور Synthetic که روی این پراب در انتظار یک جایگاه مرورگر می‌مانند پیش از آنکه پراب دیگر بررسی جدیدی برندارد، حداقل 1. پیش‌فرض آن چهار برابر هم‌زمانی مانیتورهای Synthetic پراب است (حداقل 4). |
| `PROBE_CUSTOM_CODE_MONITOR_SCRIPT_TIMEOUT_IN_MS` | `60000` | مهلت اسکریپت‌های مانیتور Custom Code، به میلی‌ثانیه. |
| `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS` | `false` | روی `true` بگذارید تا مانیتورهای Website، API، صفحه وضعیت خارجی و Custom Code روی این پراب بتوانند به نشانی‌های خصوصی برسند. [دسترسی به شبکه خصوصی](/docs/self-hosted/private-network-access) را ببینید. |
| `PROBE_CERTIFICATE_REVOCATION_CHECK_ENABLED` | `true` | مانیتورهای گواهی SSL، Website و API روی این پراب، مانند مرورگرها، از صادرکنندهٔ یک گواهی می‌پرسند که آیا آن گواهی را لغو کرده است. برای توقف پرسیدن روی `false` بگذارید، مثلاً روی پرابی بدون دسترسی به اینترنت. صادرکننده‌ای که پراب به آن نمی‌رسد هرگز لغو به حساب نمی‌آید: پراب برای هر پاسخ‌دهنده‌ای که به آن نمی‌رسد چند ثانیه صبر می‌کند، تقریباً هر ۵ دقیقه یک بار. [مانیتور گواهی SSL](/docs/monitor/ssl-certificate-monitor) را ببینید. |
| `PROBE_CRL_CACHE_MAX_MB` | `64` | حافظه‌ای، به مگابایت، که این پراب فهرست‌های لغو گواهی (CRL) را در آن نگه می‌دارد، حداقل ۱. هر CRL تا به‌روزرسانی بعدی صادرکننده‌اش، حداکثر یک ساعت، نگه داشته می‌شود و پس از آن فقط اگر تغییر کرده باشد دوباره دانلود می‌شود. اگر CRLهایی که مانیتورهای شما استفاده می‌کنند جا نشوند، پراب برخی از آن‌ها را پیش از موعد دانلود می‌کند و حداکثر ساعتی یک بار هشداری در لاگ می‌نویسد. |
| `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` | `25` | پراب هم‌زمان چند دستگاه شبکه را پرس‌وجو می‌کند. برای پرابی که دستگاه‌های زیادی را پرس‌وجو می‌کند، آن را بالا ببرید. |
| `PROBE_MAX_CONCURRENT_TRACEROUTES` | `8` | حداکثر تعداد ردیابی مسیر شبکه که پراب پس از بررسی‌های ناموفق مانیتورهای شبکه به صورت هم‌زمان اجرا می‌کند، از 1 تا 64. |
| `PROBE_HOLD_RESULTS_WHEN_OFFLINE` | `true` | روی `false` بگذارید تا هر بررسی ناموفق یک نشانی عمومی، وقتی پراب دسترسی‌ای را که به اینترنت داشت از دست داده است، گزارش شود، به‌جای آنکه نتیجه‌اش تا برگشتن پراب نگه داشته شود. [وقتی یک پراب دسترسی‌اش به اینترنت را از دست می‌دهد](#وقتی-یک-پراب-دسترسیاش-به-اینترنت-را-از-دست-میدهد) را ببینید. |
| `PROBE_INTERNET_ACCESS_CHECK_ENABLED` | `true` | در شبکه‌ای بدون دسترسی به اینترنت روی `false` بگذارید: آنگاه پراب از هیچ سایتی در اینترنت نمی‌پرسد که آنلاین است یا نه، و هر بررسی ناموفق را همان‌طور که هست گزارش می‌کند. [وقتی یک پراب دسترسی‌اش به اینترنت را از دست می‌دهد](#وقتی-یک-پراب-دسترسیاش-به-اینترنت-را-از-دست-میدهد) را ببینید. |

محدودیت‌هایی که یک مانیتور Synthetic در آن‌ها اجرا می‌شود (چندتا هم‌زمان، حافظه و دیسکشان) در صفحهٔ [مانیتور سینتتیک](/docs/monitor/synthetic-monitor) آمده‌اند.

### گفت‌وگو با OneUptime

| متغیر | پیش‌فرض | چه می‌کند |
| --- | --- | --- |
| `HTTP_PROXY_URL`، `HTTPS_PROXY_URL`، `NO_PROXY` | ندارد | تنظیمات پراکسی: [اتصال از راه پراکسی](#اتصال-از-راه-پراکسی) را ببینید. |
| `PROBE_API_REQUEST_TIMEOUT_IN_MS` | `45000` | مهلت هر درخواستی که پراب به OneUptime می‌فرستد. |
| `PROBE_API_SLOW_REQUEST_THRESHOLD_IN_MS` | `10000` | برای درخواست‌هایی به OneUptime که از این کندترند هشدار ثبت کن. |
| `PROBE_HOST_IP_ADDRESSES` | ندارد | نشانی‌های IP میزبان، جدا شده با ویرگول، برای پرابی بدون شبکهٔ میزبان: هر بار که اعلام حضور می‌کند کنار نشانی‌های خود پراب فهرست می‌شوند. [اجرای پراب](#اجرای-پراب) را ببینید. |
| `PROBE_INGEST_BATCH_SIZE` | `50` | حداکثر تعداد نتایج بررسی که پراب در یک درخواست دسته‌ای به OneUptime می‌فرستد، از 1 تا 200. |
| `PROBE_INGEST_FLUSH_INTERVAL_MS` | `300` | حداکثر زمان انتظار به میلی‌ثانیه پیش از ارسال یک دسته ناقص از نتایج بررسی، از 0 تا 10000. |
| `PROBE_INGEST_MAX_QUEUE_SIZE` | `2000` | حداکثر نتایج بررسی ارسال‌نشده در حافظه پراب هنگام شلوغی یا در دسترس نبودن OneUptime، از 1 تا 50000. همه آن‌ها با هم حداکثر 256 MB جا می‌گیرند. |
| `PROBE_NETWORK_DEVICE_INGEST_BATCH_SIZE` | `25` | حداکثر تعداد نتایج پیمایش دستگاه‌های شبکه که پراب در یک درخواست دسته‌ای به OneUptime می‌فرستد، از 1 تا 100. |
| `PROBE_NETWORK_DEVICE_INGEST_FLUSH_INTERVAL_MS` | `500` | حداکثر زمان انتظار به میلی‌ثانیه پیش از ارسال یک دسته ناقص از نتایج دستگاه‌های شبکه، از 0 تا 10000. |
| `PROBE_NETWORK_DEVICE_INGEST_MAX_QUEUE_SIZE` | `1000` | حداکثر نتایج ارسال‌نشده دستگاه‌های شبکه در حافظه پراب هنگام شلوغی OneUptime، از 1 تا 20000. همه آن‌ها با هم حداکثر 256 MB جا می‌گیرند. |
| `PROBE_SEND_RECENT_LOGS` | `true` | روی `false` بگذارید تا هیچ‌کدام از هشدارها و خطاهایی که پراب در لاگ ثبت می‌کند، دفعاتی که نتوانست به OneUptime برسد، یا تنظیمات راه‌اندازی‌اش همراه اعلام حضورهایش فرستاده نشود: در لاگ خودش می‌مانند. [پراب هنگام اعلام حضور چه می‌فرستد](#پراب-هنگام-اعلام-حضور-چه-میفرستد) را ببینید. |

برای پراب‌هایی که یک OneUptime خودمیزبان اجرا می‌کند، `PROBE_SEND_RECENT_LOGS` با Docker Compose همان `GLOBAL_PROBE_1_SEND_RECENT_LOGS` در `config.env` است (`GLOBAL_PROBE_2_SEND_RECENT_LOGS` برای پرابی که نامش در `GLOBAL_PROBE_2_NAME` است)، یا `probes.<name>.sendRecentLogs` در مقادیر چارت Helm.

### کشف شبکه

| متغیر | پیش‌فرض | چه می‌کند |
| --- | --- | --- |
| `PROBE_DISCOVERY_SCAN_TIMEOUT_IN_MS` | `5400000` (۹۰ دقیقه) | مهلت یک جاروی کشف شبکه، که پس از آن رها و پویش شکست‌خورده گزارش می‌شود. |
| `PROBE_DISCOVERY_PROGRESS_INTERVAL_IN_MS` | `30000` | جاروی کشف در حال اجرا هر چند وقت میزبان‌هایی را که تا آن لحظه یافته بارگذاری می‌کند، تا پویش طولانی پیشرفت نشان دهد و دستگاه‌هایش پیش از پایان قابل واردکردن باشند. کمینه `5000`. |
| `PROBE_DISCOVERY_SCAN_CONCURRENCY` | `0` | شمار ثابت نشانی‌هایی که یک جاروی کشف هم‌زمان می‌آزماید. تنظیم‌نشده (یا `0`) رهایش کنید تا از هدف پویش اندازه‌گیری شود؛ همین را می‌خواهید، مگر اینکه کانتینر پراب به‌طور غیرعادی کوچک یا بزرگ باشد. |
| `PROBE_DISCOVERY_REVERSE_DNS_BUDGET_IN_MS` | `0` | سقف زمانی، به میلی‌ثانیه، برای یافتن نام‌های DNS معکوس (PTR) میزبان‌هایی که جارو یافته است. پایین‌تر را ببینید. |
| `PROBE_DISCOVERY_NETBIOS_MAX_HOSTS` | `0` | جست‌وجوی NetBIOS یک پویش از چند میزبان می‌تواند بپرسد. پایین‌تر را ببینید. |
| `PROBE_DISCOVERY_MAX_CONCURRENT_SCANS` | `4` | بیشینهٔ پویش‌های کشف مستقلی که هم‌زمان روی این پراب اجرا می‌شوند، از ۱ تا ۱۶. پایین‌تر را ببینید. |

`PROBE_DISCOVERY_REVERSE_DNS_BUDGET_IN_MS`: تنظیم‌نشده (یا `0`) رهایش کنید تا سقف از شمار میزبان‌ها اندازه‌گیری شود: ۶۰ ثانیه برای حداکثر حدود ۸۶۰ میزبان، که تا بیشینهٔ ۱۰ دقیقه رشد می‌کند. می‌توانید آن را از ۱۰۰۰ تا ۱۲۰۰۰۰۰ بگذارید. میزبان‌هایی که جست‌وجو به‌موقع به آن‌ها نرسد نام DNS معکوس نمی‌گیرند (و اگر SNMP یا NetBIOS نامشان را ندهد با نشانی IP فهرست می‌شوند)، و پیام وضعیت پویش می‌گوید چند میزبان از قلم افتاده‌اند. جست‌وجویی که زمانش سر برسد یا شکست بخورد، تا وقتی سقف زمانی باقی است یک بار دیگر تکرار می‌شود و به نوبت از هر کارساز نام پراب می‌پرسد. برای شبکه‌ای بزرگ پشت یک کارساز DNS کُند آن را بالا ببرید.

`PROBE_DISCOVERY_NETBIOS_MAX_HOSTS`: برای پویش‌هایی که نام NetBIOS برایشان روشن است، این جست‌وجو از هر میزبانی که نام سامانهٔ SNMP ندارد می‌پرسد، نخست از میزبان‌هایی که نام DNS معکوس ندارند. تنظیم‌نشده (یا `0`) رهایش کنید تا سقف درونی ۲٬۰۰۰ بماند؛ می‌توانید آن را از ۱ تا ۴۰۰۰ بگذارید. از میزبان‌های بالاتر از سقف پرسیده نمی‌شود، و پیام وضعیت پویش می‌گوید چندتا. بالا بردن آن جست‌وجو را طولانی‌تر هم می‌کند (سقف زمانی از همین عدد اندازه‌گیری می‌شود: حدود ۱۰۴ ثانیه در ۴٬۰۰۰ میزبان) و دیتاگرام‌های NBSTAT بیشتری روی شبکه می‌گذارد، که قاعده‌های تشخیص نفوذ مراقب آن‌اند.

`PROBE_DISCOVERY_MAX_CONCURRENT_SCANS`: تا وقتی ظرفیت هست، پراب هر دقیقه دنبال پویش منتظر دیگری می‌گردد، تا یک پویش طولانی جلوی همهٔ پویش‌های دیگر را نگیرد. وقتی همهٔ جاها پر باشند، پویش‌های بیشتر منتظر می‌مانند تا جایی آزاد شود. هر پویش هم‌روندی میزبان خودش را دارد، پس مصرف منابع با هر دو تنظیم بالا می‌رود؛ برای کانتینرهای کوچک یکی از دو سقف را پایین بیاورید. برای اجرای پویش‌ها پشت سر هم، آن را روی ۱ بگذارید.

پیش از ارتقای پراب‌های سفارشی برای استفاده از کشف هم‌زمان، کارساز OneUptime را ارتقا دهید. کارساز باید بتواند پویش‌هایی را که پراب هنوز اجرا می‌کند کنار بگذارد، تا ویرایش یک پویش در حال اجرا پیکربندی تازه‌اش را با اطمینان در صف بگذارد. هنگام وصل کردن یک پراب به‌روزشده به کارسازی قدیمی‌تر، تا ارتقای کارساز `PROBE_DISCOVERY_MAX_CONCURRENT_SCANS=1` را تنظیم کنید.

### ضبط بسته

| متغیر | پیش‌فرض | چه می‌کند |
| --- | --- | --- |
| `PROBE_PACKET_CAPTURE_ENABLED` | خاموش | روی `true` بگذارید تا کسانی که اجازه‌اش را دارند بتوانند از داشبورد روی این پراب ضبط بسته را آغاز کنند. ضبط‌ها به شبکهٔ میزبان و قابلیت `NET_RAW` هم نیاز دارند. [ضبط بسته](/docs/probe/packet-capture) را ببینید. |
| `PROBE_PACKET_CAPTURE_MAX_DURATION_IN_SECONDS` | `1800` | طولانی‌ترین ضبط بسته‌ای که این پراب اجرا می‌کند، از ۵ تا ۱۸۰۰. |
| `PROBE_PACKET_CAPTURE_MAX_FILE_SIZE_IN_MB` | `25` | بزرگ‌ترین فایل ضبطی که این پراب می‌سازد، از ۱ تا ۲۵. |

### پراب به چه گوش می‌دهد

پراب فقط اتصال‌های خروجی برقرار می‌کند، مگر اینکه یک شنونده را روشن کنید، یا شنونده‌ای را که به‌طور پیش‌فرض روشن است نگه دارید:

| شنونده | تنظیم | پیش‌فرض | بیشتر بخوانید |
| --- | --- | --- | --- |
| درخواست‌های ورودی و ضربان‌ها | `PROBE_INGRESS_PORT` | خاموش | [ورودی درخواست‌های دریافتی](/docs/probe/incoming-request-ingress) |
| SNMP trap | `PROBE_SNMP_TRAP_RECEIVER_ENABLED` | روشن، UDP ۱۶۲ | [مانیتور دستگاه شبکه](/docs/monitor/network-device-monitor) |
| Syslog | `PROBE_SYSLOG_RECEIVER_ENABLED` | روشن، UDP و TCP ۵۱۴۰ | [رویدادهای شبکه](/docs/monitor/network-events) |
| NetFlow، IPFIX و sFlow | `PROBE_NETFLOW_RECEIVER_ENABLED` | روشن، UDP ۲۰۵۵، ۴۷۳۹ و ۶۳۴۳ | [ترافیک شبکه](/docs/monitor/network-traffic) |
| بررسی سلامت | `PORT` | روشن، TCP ۳۸۷۴ | `/status/live` و `/status/ready` |

درون یک کانتینر، یک پورت فقط با شبکهٔ میزبان یا وقتی منتشرش کنید از ماشین‌های دیگر در دسترس است.

گیرندهٔ syslog در هر دقیقه حداکثر `PROBE_SYSLOG_RATE_LIMIT_PER_MINUTE` پیام را ارسال می‌کند، به‌طور پیش‌فرض `600`. پس از آن همچنان پیام‌های دستگاهی را که کمتر از یک‌دهم آن را فرستاده ارسال می‌کند، تا همان اندازهٔ دیگر، و پیام‌هایی را که به‌صورت رویداد شبکه می‌خواند، باز تا همان اندازهٔ دیگر. بقیه را دور می‌ریزد و در لاگ می‌نویسد چند پیام را دور ریخته و کدام نشانی بیشترین را فرستاده است.

تا وقتی OneUptime در دسترس نیست، و همچنین وقتی پراب پیش از OneUptime شروع به کار می‌کند، پراب تله‌های SNMP، پیام‌های syslog و رکوردهای جریانی را که می‌رسند نگه می‌دارد و همین که OneUptime پاسخ دهد آن‌ها را می‌فرستد، قدیمی‌ترین‌ها اول. تا ۲٬۰۰۰ تله، ۵٬۰۰۰ پیام و ۱۵٬۰۰۰ رکورد جریان نگه می‌دارد، و اگر بزرگ باشند کمتر؛ پس از آن قدیمی‌ترین‌ها را دور می‌ریزد و در لاگ می‌نویسد چند تا. این‌ها فقط در حافظهٔ پراب هستند، پس با راه‌اندازی دوبارهٔ پراب از دست می‌روند.

پراب آنچه را بررسی‌هایش در این مدت پیدا می‌کنند هم نگه می‌دارد و همراه با زمان هر بررسی می‌فرستد. هر نتیجه تا نوبت بررسی بعدی مانیتورش منتظر می‌ماند، حداکثر یک روز، و اگر نتیجهٔ تازه‌تری در پی آن بیاید کنار گذاشته می‌شود. حداکثر `PROBE_INGEST_MAX_QUEUE_SIZE` نتیجه منتظر می‌مانند، آن‌ها هم فقط در حافظهٔ پراب.

`PROBE_NAME` و `PROBE_DESCRIPTION` فقط توسط پراب‌هایی خوانده می‌شوند که خودشان را با `REGISTER_PROBE_KEY` ثبت می‌کنند، مانند پراب‌هایی که یک نصب خودمیزبان برای همهٔ پروژه‌ها اجرا می‌کند. چنین پرابی هر بار که راه‌اندازی می‌شود نام و توضیحاتش را دوباره تنظیم می‌کند؛ بنابراین آن‌ها در همین متغیرها تغییر داده می‌شوند، نه در Admin Dashboard. پراب سفارشی نام و توضیحاتش را از داشبورد می‌گیرد.

## عیب‌یابی

### بررسی پراب قطع‌شده

وقتی درخواست‌های پراب به OneUptime دیگر موفق نمی‌شوند، پراب `Disconnected` علامت‌گذاری می‌شود. لاگ پراب می‌گوید هر درخواست ناموفق کجا گیر کرده، پس به‌ندرت لازم است حدس بزنید.

وقتی پراب دوباره به OneUptime برسد، می‌توانید همین را بدون شِل روی میزبانش، در صفحهٔ آن بخوانید. **مشکل‌های اخیر** می‌گوید از کی تا کی نتوانست به OneUptime برسد، چند درخواست ناموفق شد، کجا گیر کردند و خودآزمایی اتصالش چطور پیش رفت، و هشدارها و خطاهایی را که در لاگ ثبت کرد فهرست می‌کند. **تنظیمات راه‌اندازی** بلوک محیطی را که هنگام راه‌اندازی چاپ کرد نشان می‌دهد. هر دو، به مدت ۲۴ ساعت، به مالکان پروژه و مدیران پروژه نشان داده می‌شوند؛ این‌ها برای یک پراب سراسری در داشبورد مدیریت زیر **سلامت OneUptime ← پراب‌های سراسری** هستند. تا وقتی پراب نمی‌تواند به OneUptime برسد هیچ چیزی نمی‌تواند بفرستد، پس لاگش را بخوانید.

:::steps
#### بلوک محیطی چاپ‌شده هنگام راه‌اندازی را بخوانید

هر پراب هنگام راه‌اندازی تنظیمات خود را در خطی که با `Settings of this probe` آغاز می‌شود چاپ می‌کند: نشانی OneUptime مورد استفاده، مهلت درخواست‌ها، تنظیمات پراکسی، حل‌کننده‌های DNS به‌ارث‌رسیده، نسخهٔ پراب و سیستم‌عاملی که روی آن اجرا می‌شود. صفحهٔ پراب آن‌ها را زیر **تنظیمات راه‌اندازی** نشان می‌دهد. هر بار که مشکلی را گزارش می‌کنید آن‌ها را هم بفرستید.

#### گزارش شکست را پیدا کنید

هر درخواست ناموفق به OneUptime خطی با `stalledAt` و معنای آن ثبت می‌کند. `stalledAt` مرحله‌ای است که درخواست هرگز از آن نگذشت:

| `stalledAt` | چه معنایی دارد |
| --- | --- |
| `SocketAssignment` | هیچ چیز از ماشین بیرون نرفت. استخر سوکت‌ها پر بود، یا پراکسی پیکربندی‌شده هرگز تونل CONNECT خود را کامل نکرد. |
| `TcpConnect` | ماشین SYN فرستاد و هیچ پاسخی نگرفت: یک فایروال یا دستگاه امنیتی بسته‌ها را دور می‌ریزد، یا میزبان در دسترس نیست. |
| `TlsHandshake` | TCP وصل شد، TLS هرگز تمام نشد. معمولاً یک دستگاه میانی که TLS را بازرسی می‌کند. |
| `RequestSend` | وصل شد، اما درخواست هرگز کامل نوشته نشد: طرف مقابل از خواندن بازایستاد. |
| `WaitingForServerResponse` | درخواست رسید و کارساز هیچ چیز برنگرداند. **شبکهٔ پراب سالم است**: کارساز OneUptime، متعادل‌کننده بار و پراکسی معکوسش را بررسی کنید. |
| `ResponseBody` | کارساز پاسخ دادن را آغاز کرد و در میانه متوقف شد. |
| `Unknown` | پراب نتوانست بفهمد درخواست کجا متوقف شد. پس از آن، خودآزمایی اتصال را در پایین بخوانید. |

#### خودآزمایی اتصال را بخوانید

پس از سه شکست پیاپی، پراب همان کارساز را لایه به لایه می‌آزماید (DNS، سپس TCP، سپس TLS، سپس یک رفت‌وبرگشت واقعی HTTP) و هر مرحله را با زمانش ثبت می‌کند. نخستین مرحله‌ای که شکست بخورد پاسخ شماست. وقتی پراکسی پیکربندی شده باشد، پراب گام تا پراکسی را می‌آزماید، چون این تنها گامی است که واقعاً برمی‌دارد. این آزمایش حداکثر هر پنج دقیقه یک بار اجرا می‌شود.

#### پیش از اینکه درخواست‌های کند شکست بخورند مراقبشان باشید

درخواست‌هایی که موفق می‌شوند ولی بیش از `PROBE_API_SLOW_REQUEST_THRESHOLD_IN_MS` طول می‌کشند، با زمان سپری‌شده‌شان ثبت می‌شوند. پرابی که شروع به ثبت درخواست‌های ۲۰ ثانیه‌ای کند، در راه گذشتن از مهلت ۴۵ ثانیه‌ای است.
:::

در سمت کارساز OneUptime هم، درخواستی از پراب که کند پاسخ داده شود، یا پیش از فرستاده شدن پاسخ پراب از آن دست بکشد، همراه شناسهٔ پراب ثبت می‌شود. این دو لاگ با هم می‌گویند ایراد در کدام سوی اتصال است.

### پرابی عقب مانده است

پراب وقتی **عقب‌مانده** است که مانیتورهایش بیش از یک دقیقه پس از زمان بررسی‌شان منتظر می‌مانند و به همین دلیل کمتر از مقدار تنظیم‌شده بررسی می‌شوند. آن‌وقت **وضعیت** پراب در جدول **پراب‌های سفارشی** نشان می‌دهد چقدر عقب است، مثلاً ۱۵ دقیقه: طولانی‌ترین انتظار مانیتورهایش پس از زمان بررسی‌شان. صفحهٔ پراب زیر **بررسی مانیتورها** همین را می‌گوید، و از کی. برای پراب‌هایی که یک OneUptime خودمیزبان خودش اجرا می‌کند، سلامت OneUptime در داشبورد مدیریت هم این را می‌گوید، با اینکه چقدر عقب است و از کی. دربارهٔ دستگاه‌های شبکه‌ای که سرکشی می‌کند هم همین است: وقتی بیش از یک دقیقه پس از زمان سرکشی‌شان منتظر بمانند، **وضعیت** آن هم **عقب‌مانده** نشان می‌دهد و صفحهٔ پراب **پرس‌وجوی دستگاه‌های شبکه** را با اینکه چقدر عقب است و از کی نشان می‌دهد. آن‌وقت دستگاهی که منتظر نوبتش است به‌جای آفلاین شدن وضعیت مانیتورهایش را نگه می‌دارد، و به مالکان پراب یک بار خبر داده می‌شود: ببینید [مانیتور دستگاه شبکه](/docs/monitor/network-device-monitor#یک-دستگاه-در-هر-بار). وقتی یک پراب سراسری عقب بماند به مدیران ارشد خبر داده می‌شود، و یک [مانیتور وضعیت پراب](/docs/monitor/probe-status-monitor) می‌تواند وقتی یکی از پراب‌های شما عقب بماند هشدار بدهد.

یک پراب ممکن است به این دلیل هم عقب بماند که OneUptime کارش را به آن نمی‌دهد: رونوشت‌های App در OneUptime به بیشتر درخواست‌های کار پراب‌ها پاسخ «مشغول» می‌دهند، و همهٔ پراب‌ها با هم عقب می‌مانند. آن‌وقت صفحهٔ پراب به‌جای اینکه بگوید چه چیزی را روی پراب تغییر دهید، همین را می‌گوید، و از کی. لازم نیست چیزی روی پراب تغییر کند، و به محض اینکه OneUptime دوباره کار را پخش کند، عقب‌ماندگی‌اش را جبران می‌کند. در یک OneUptime خودمیزبان، سلامت OneUptime در داشبورد مدیریت نام آن رونوشت‌های App را می‌آورد و می‌گوید چه باید کرد، اول از همه راه‌اندازی دوباره‌شان. [اعلان‌های قطعی](/docs/emails/email-providers#باخبر-شدن-وقتی-ایمیل-یا-پرابها-از-کار-میافتند) به مدیران ارشد خبر می‌دهند، و هر کدام از آن رونوشت‌ها خطی با `Probe alarm:` در گزارشش می‌نویسد.

یک پراب هم‌زمان حداکثر `PROBE_MONITORING_WORKERS` × `PROBE_MONITOR_FETCH_LIMIT` مانیتور را بررسی می‌کند، با تنظیمات پیش‌فرضش ۵۰۰ تا، و به محض اینکه جا داشته باشد مانیتورهای بیشتری می‌خواهد. هر دقیقه در همان لحظه مانیتورهایش را می‌خواهد، و وقتی رسیدگی به مانیتورهای سررسیدشده به دقیقهٔ بعد کشیده شود، از آن به بعد زودتر در دقیقه آن‌ها را می‌خواهد تا مانیتورهایش همچنان هر دقیقه بررسی شوند. وقتی مانیتورهای سررسیدشده بیشتر از توان بررسی‌اش باشند عقب می‌ماند، مثلاً وقتی بسیاری از بررسی‌هایشان تا مهلت زمانی‌شان طول می‌کشند. برای اینکه عقب‌ماندگی را جبران کند:

- پراب را به‌روز کنید. پراب قدیمی‌تر فقط دقیقه‌ای یک بار مانیتورهایش را می‌خواهد، پس در هر دقیقه حداکثر `PROBE_MONITORING_WORKERS` × `PROBE_MONITOR_FETCH_LIMIT` مانیتور را بررسی می‌کند.
- بگذارید هم‌زمان مانیتورهای بیشتری را بررسی کند: `PROBE_MONITORING_WORKERS` را افزایش دهید و سپس پراب را دوباره راه‌اندازی کنید. برای پراب‌هایی که یک OneUptime خودمیزبان اجرا می‌کند، این `GLOBAL_PROBE_1_MONITORING_WORKERS` در `config.env` با Docker Compose است (`GLOBAL_PROBE_2_MONITORING_WORKERS` برای پرابی که نامش در `GLOBAL_PROBE_2_NAME` است)، یا `monitoringWorkers` پراب در مقادیر چارت Helm.
- به آن CPU و حافظهٔ بیشتری بدهید، یا یک نسخهٔ دیگر از آن را با همان `PROBE_ID` و همان `PROBE_KEY` اجرا کنید: نسخه‌ها مانیتورهایش را بین خود تقسیم می‌کنند.

یک پراب هم‌زمان حداکثر `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` دستگاه شبکه را سرکشی می‌کند، با تنظیمات پیش‌فرضش ۲۵ تا، و به محض اینکه جا داشته باشد دستگاه‌های بیشتری می‌خواهد. وقتی دستگاه‌های سررسیدشده بیشتر از توان سرکشی‌اش باشند در آن‌ها عقب می‌ماند، مثلاً وقتی بسیاری از آن‌ها پاسخ نمی‌دهند و سرکشی‌شان تا مهلت زمانی طول می‌کشد. برای اینکه عقب‌ماندگی را جبران کند:

- پراب را به‌روز کنید. پراب قدیمی‌تر فقط دقیقه‌ای یک بار دستگاه‌هایش را می‌خواهد، پس در هر دقیقه حداکثر `NETWORK_DEVICE_POLL_FETCH_LIMIT` دستگاه را سرکشی می‌کند، به‌طور پیش‌فرض ۲۵۰ تا.
- بگذارید هم‌زمان دستگاه‌های بیشتری را سرکشی کند: `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` را افزایش دهید و پراب را دوباره راه‌اندازی کنید. برای پراب‌هایی که یک OneUptime خودمیزبان اجرا می‌کند، این `GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY` در `config.env` با Docker Compose است (`GLOBAL_PROBE_2_NETWORK_DEVICE_POLL_CONCURRENCY` برای پرابی که نامش در `GLOBAL_PROBE_2_NAME` است)، یا `networkDevicePollConcurrency` پراب در مقادیر چارت Helm.
- به آن CPU و حافظهٔ بیشتری بدهید، یا یک نسخهٔ دیگر از آن را با همان `PROBE_ID` و همان `PROBE_KEY` اجرا کنید: نسخه‌ها دستگاه‌هایش را بین خود تقسیم می‌کنند.
- برخی از دستگاه‌هایش را به پراب دیگری منتقل کنید.

تا وقتی در دستگاه‌هایش عقب است، صفحه‌اش می‌گوید در هر دقیقه از چند دستگاه سرکشی می‌کند، برای اینکه هر دستگاه به اندازهٔ تنظیم‌شده سرکشی شود باید از چند دستگاه سرکشی کند، و برای عقب نماندن `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` را روی چند نسخه و روی چه مقداری بگذارید. اعلانی که مالکانش دریافت می‌کنند هم همین را می‌گوید. برای پراب‌هایی که یک OneUptime خودمیزبان خودش اجرا می‌کند، سلامت OneUptime در داشبورد مدیریت می‌گوید چه چیزی را تنظیم کنید.

### وقتی یک پراب دسترسی‌اش به اینترنت را از دست می‌دهد

پرابی که به اینترنت دسترسی دارد، هنگام راه‌اندازی و هر ده دقیقه بررسی می‌کند که هنوز دسترسی دارد: از google.com، facebook.com، microsoft.com، youtube.com و apple.com از راه HTTPS و با تنظیمات پراکسی‌اش می‌پرسد. وقتی به یکی از آن‌ها رسیده بود و اکنون به هیچ‌کدام نمی‌رسد، راه بیرون رفتنش را از دست داده است (تغییری در فایروال یا پراکسی، از کار افتادن تفکیک‌گر DNS روی میزبانش، قطعی دروازه NAT)، و هر بررسی یک نشانی عمومی همراه آن ناموفق می‌شود. آنگاه پراب:

- یک خط در لاگ می‌نویسد که این را می‌گوید، و کی و چرا را همراه اعلام حضورهایش گزارش می‌کند: سلامت OneUptime در داشبورد مدیریت آن را نام می‌برد، و صفحهٔ یک پراب سفارشی این را زیر **دسترسی به اینترنت** می‌گوید؛
- نتیجهٔ بررسی‌های ناموفقش روی نشانی‌های عمومی را تا وقتی دوباره به آن سایت‌ها برسد نگه می‌دارد، همان‌طور که پراب‌های OneUptime Cloud می‌کنند، تا مانیتورهای آن‌ها وضعیتشان را حفظ کنند، به‌جای آنکه همه با هم از کار افتاده شوند. یک بررسی ناموفق دوباره از آن سایت‌ها می‌پرسد، پس نگه داشتن از نخستین بررسی آغاز می‌شود. بررسی‌های نشانی‌های خصوصی (نشانی‌های RFC 1918، CGNAT و IPv6 unique-local، نام‌های تک‌بخشی، نام‌هایی که به `.local` یا `.internal` ختم می‌شوند، و نام‌هایی که به چنین نشانی‌هایی تفکیک می‌شوند) همچنان گزارش می‌شوند، و هر اجرای آزمایش مانیتور هم همین‌طور. نتیجهٔ بررسی‌های ناموفق یک مانیتور سینتتیک یا کد سفارشی هم نگه داشته می‌شود، اگر همهٔ نشانی‌های نوشته‌شده در اسکریپت آن عمومی باشند.

`PROBE_HOLD_RESULTS_WHEN_OFFLINE=false` را تنظیم کنید تا هر بررسی ناموفق همان‌طور که هست گزارش شود. پرابی که از هنگام راه‌اندازی به هیچ‌کدام از این سایت‌ها نرسیده است، مانند پرابی در یک شبکهٔ ایزوله، هرگز نتیجه‌ای را نگه نمی‌دارد: هر بررسی را همان‌طور که همیشه گزارش می‌کرد گزارش می‌کند.

در شبکه‌ای که از اینترنت جدا نگه داشته می‌شود، `PROBE_INTERNET_ACCESS_CHECK_ENABLED=false` را تنظیم کنید تا فایروال شما هیچ تلاشی برای رسیدن به این سایت‌ها نبیند. آنگاه پراب از هیچ‌کدام از آن‌ها نمی‌پرسد: نه هنگام راه‌اندازی، نه هر ده دقیقه، و نه پس از یک بررسی ناموفق. سرورهای ایمیل Google، Microsoft و Apple را هم امتحان نمی‌کند، کاری که پرابی که نمی‌تواند پینگ بفرستد وقتی انجام می‌دهد که یک سرور ایمیل در اینترنت روی پورت 25 پاسخ ندهد. هر بررسی ناموفق را همان‌طور که هست گزارش می‌کند، و صفحهٔ یک پراب سفارشی زیر **دسترسی به اینترنت** می‌گوید **بررسی خاموش است**.

برای پراب‌هایی که یک OneUptime خودمیزبان اجرا می‌کند، با Docker Compose در `config.env` مقدار `GLOBAL_PROBE_1_HOLD_RESULTS_WHEN_OFFLINE=false` را بگذارید (`GLOBAL_PROBE_2_HOLD_RESULTS_WHEN_OFFLINE` برای پرابی که نامش در `GLOBAL_PROBE_2_NAME` است) و `npm start` را اجرا کنید، یا `probes.<name>.holdResultsWhenOffline: false` را در مقادیر چارت Helm بگذارید و `helm upgrade` را اجرا کنید. `GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED=false` و `probes.<name>.internetAccessCheckEnabled: false` این بررسی را به همین شیوه خاموش می‌کنند.

وقتی بیش از یک پراب همان مانیتورها را بررسی می‌کند، OneUptime پرابی را هم نام می‌برد که در آنچه پراب‌های دیگر موفق می‌شوند ناموفق می‌شود: بیش از ۸۰٪ بررسی‌هایش روی دست‌کم ۱۰ مانیتور که پراب دیگری در ۱۰ دقیقهٔ گذشته آن‌ها را بالا دیده است. سلامت OneUptime این را می‌گوید، و صفحهٔ یک پراب سفارشی زیر **پراب‌های دیگر**.

### آزمایش از درون پراب

پراب ممکن است به نشانی‌هایی برسد و نام‌هایی پیدا کند که با رایانهٔ شما فرق دارند. این دستورها را در کانتینر پراب اجرا کنید تا ببینید پراب چه می‌بیند:

| دستور | چه نشان می‌دهد |
| --- | --- |
| `ping -c 3 <address>` | اینکه یک نشانی به ping پاسخ می‌دهد یا نه. |
| `traceroute <address>` | مسیر تا یک نشانی. |
| `oneuptime lookup <name>` | نشانی‌های یک نام، همان‌طور که بررسی‌های پراب آن‌ها را پیدا می‌کنند. |
| `oneuptime lookup <address>` | نام یک نشانی، از هر یک از سرورهای DNS پراب. پویش‌های شبکه میزبان‌ها را با همین نام می‌نامند. |
| `oneuptime in-container fetch <URL>` | وضعیت HTTP که یک URL با آن پاسخ می‌دهد، یا اینکه چرا پاسخ نمی‌دهد. |
| `oneuptime in-container date` | ساعت پراب. |

:::tabs
@tab Docker
```bash
docker exec oneuptime-probe oneuptime lookup fileserver.example.com
```
@tab Kubernetes
```bash
kubectl exec deploy/oneuptime-probe -- oneuptime lookup fileserver.example.com
```
:::

پراب‌های پیش از 19.1 دستور `nslookup` را به‌جای `oneuptime lookup` دارند.

ایمیج پراب نه پوسته (shell) دارد و نه ابزار دیگری. برای استفاده از ابزارهای خودتان، کانتینری راه بیندازید که شبکهٔ پراب را به اشتراک می‌گذارد:

:::tabs
@tab Docker
```bash
docker run --rm -it --network container:oneuptime-probe alpine sh
```
@tab Kubernetes
```bash
kubectl debug -it <probe-pod> --image=alpine -- sh
```
:::

### مشکل‌های دیگر

:::details پراب درست پس از راه‌اندازی متوقف می‌شود
لاگ آن می‌گوید چه چیزی کم است: `PROBE_KEY is not set`، `Neither ONEUPTIME_URL nor PROBE_INGEST_URL is set` یا `PROBE_ID is not set`. وقتی هر سه تنظیم شده‌اند اما شناسه و کلید با هیچ پرابی جور نیستند، OneUptime آن‌ها را رد می‌کند و پراب بی‌درنگ متوقف می‌شود، با پاسخ OneUptime در لاگش: `No probe has this ID and key`. شناسه و کلید را دوباره با **نمایش شناسه و کلید** کپی کنید.

وقتی شناسه مال یک پراب است و کلید، کلید آن نیست، صفحهٔ پراب هم این را زیر وضعیت اتصالش می‌گوید: آخرین بار کی پراب رد شد، و از کدام نشانی، به مدت ۲۴ ساعت.
:::

:::details پراب وقتی راه‌اندازی شد که دسترسی به OneUptime ممکن نبود
به تلاش ادامه می‌دهد، و به محض آنکه OneUptime پاسخ دهد وصل می‌شود: ۳۰ ثانیه پس از نخستین شکست، سپس حدود هر دقیقه یک بار. هر شکست با آنچه نادرست بود و زمان تلاش بعدی پراب در لاگ ثبت می‌شود، با آغاز `Failed to register probe`. تا وقتی وصل نشده، `/status/ready` پاسخ می‌دهد که هنوز ثبت نشده است.
:::

:::details پراب پس از راه‌اندازی دوبارهٔ میزبانش قطع‌شده است
بدون سیاست راه‌اندازی دوباره راه‌اندازی شده بود، پس متوقف ماند. آن را با `docker start oneuptime-probe` راه‌اندازی کنید، سپس سیاست را با `docker update --restart unless-stopped oneuptime-probe` به آن بدهید، تا پس از راه‌اندازی دوبارهٔ بعدی خودش راه بیفتد.
:::

:::details پراب کار می‌کرد تا کسی کلیدش را بازنشانی کرد
**بازنشانی کلید پراب** در صفحهٔ پراب کلید تازه‌ای می‌سازد و کلید قدیمی بی‌درنگ از کار می‌افتد. کلید تازه را با **نمایش شناسه و کلید** کپی کنید، آن را به‌عنوان `PROBE_KEY` بگذارید و پراب را دوباره راه‌اندازی کنید.

تا آن زمان، صفحهٔ پراب این را زیر وضعیت اتصالش می‌گوید: آخرین بار کی پراب رد شد، از کدام نشانی، و اینکه کلیدی که می‌فرستد همان کلیدی است که پیش از بازنشانی داشت.
:::

:::details یک پراب سراسری خودمیزبان دو بار نشان داده می‌شود، و قدیمی قطع‌شده می‌ماند
یک پراب سراسری فقط با کلیدش شناخته می‌شود. اگر با کلید تازه‌ای راه‌اندازی شود، به‌عنوان یک پراب سراسری تازه با همان نام ثبت می‌شود، و همهٔ مانیتورها روی پراب قدیمی می‌مانند، که **قطع‌شده** می‌ماند. این وقتی رخ می‌دهد که کلید دوباره ساخته شود، برای نمونه با چارت Helm زیر Argo CD یا `helm template` بدون `gitops: argocd`. آنگاه لاگ سرور نام پراب تازه را می‌برد و می‌گوید چه باید کرد. OneUptime هرگز مانیتورها را خودش جابه‌جا نمی‌کند: هر کسی که `REGISTER_PROBE_KEY` را دارد می‌تواند پرابی با هر نامی ثبت کند، پس یک نام چیزی را ثابت نمی‌کند. پراب سراسری‌ای که بیش از یک روز **قطع‌شده** بوده است دیگر به مانیتورهای تازه داده نمی‌شود.

برای اینکه مانیتورها دوباره بررسی شوند، یکی از این کارها را در داشبورد مدیریت، زیر **تنظیمات ← پراب‌های سراسری**، انجام دهید:

- کلید قدیمی پراب را به آن برگردانید. در ردیف قدیمی **نمایش شناسه و کلید** را انتخاب کنید، آن کلید را به‌عنوان `PROBE_KEY` پراب تنظیم کنید (`key` پراب در مقادیر چارت Helm، یا `GLOBAL_PROBE_1_KEY` در `config.env`)، پراب را دوباره راه‌اندازی کنید، سپس ردیف تازه را حذف کنید.
- یا در ردیف قدیمی **جابه‌جایی مانیتورها** را انتخاب کنید و پراب تازه را برگزینید. هر مانیتور پراب قدیمی، در هر پروژه، در یک گام به آن منتقل می‌شود. مانیتوری که از پیش روی هر دو اجرا می‌شود هر دو را نگه می‌دارد. سپس ردیف قدیمی را حذف کنید.

کلید را ثابت کنید تا دوباره تغییر نکند: با چارت Helm، `key` یا `existingSecret` پراب را تنظیم کنید، یا `gitops: argocd` را (بخش [Argo CD and `helm template`](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#argo-cd-and-helm-template) چارت را ببینید).
:::

:::details یک مانیتور می‌گوید نمی‌تواند به نشانی خصوصی برسد
پراب‌ها نشانی‌های خصوصی را رد می‌کنند تا وقتی که اجازه‌شان را بدهید. `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true` را روی پراب بگذارید و آن را دوباره راه‌اندازی کنید: [دسترسی به شبکه خصوصی](/docs/self-hosted/private-network-access) را ببینید.
:::

اگر هنوز مشکل دارید، یک issue در [GitHub](https://github.com/oneuptime/oneuptime) بسازید یا [با پشتیبانی تماس بگیرید](https://oneuptime.com/support).

## گام‌های بعدی

:::cards
- [ساخت مانیتور](/docs/monitor/create-monitor): برگزینید چه چیزی بررسی شود و کدام پراب‌ها بررسی‌اش کنند.
- [ورودی درخواست‌های دریافتی](/docs/probe/incoming-request-ingress): بگذارید سرویس‌های بدون دسترسی به اینترنت ضربان‌هایشان را از راه پراب بفرستند.
- [ضبط بسته](/docs/probe/packet-capture): ترافیکی را که پراب می‌بیند از داشبورد ضبط کنید.
- [دسترسی به شبکه خصوصی](/docs/self-hosted/private-network-access): بگذارید یک پراب نشانی‌های خصوصی را بررسی کند.
:::
