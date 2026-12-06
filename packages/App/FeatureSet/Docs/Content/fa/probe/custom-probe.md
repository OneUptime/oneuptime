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
- **ماشینی در شبکه‌ای که می‌خواهید پایش کنید.** به Docker، Docker Compose یا Kubernetes، مسیری به سرویس‌هایی که پراب بررسی خواهد کرد، و HTTPS خروجی به `ONEUPTIME_URL` نیاز دارد. Outbound HTTPS to the internet is optional: see [When a probe loses its internet access](#when-a-probe-loses-its-internet-access).

## نصب پراب

:::steps
### ساختن پراب

**مانیتورها** > **تنظیمات** > **پراب‌ها** را باز کنید و روی **ساخت پراب** کلیک کنید. به آن یک **نام** و یک **توضیحات** بدهید: هر دو الزامی‌اند. **فیلدهای بیشتر** شامل **لوگوی پراب**، **افزودن به مانیتورهای جدید**، که هر مانیتور تازه را با این پراب انتخاب‌شده شروع می‌کند، و **برچسب‌ها** است.

On a self-hosted OneUptime, a master admin can create a global probe instead, which every project can use, in the Admin Dashboard under **Settings > Global Probes**. There, **Add to new monitors**, under **More fields**, starts on: new monitors start with the probe selected, except in a project that turned off **Add global probes to new monitors** on this page. To put the probe on the monitors there are already, pick **Add to Existing Monitors** in its menu, which says how many monitors that is before it adds the probe. It adds it to every monitor a probe checks, but not in those projects, and not to a monitor made for a network device, which keeps its device's probe. A monitor someone took the probe off gets it back.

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
Put the probe's key in a Secret first, so that the Deployment does not hold it:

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

Each setup starts the probe again after it crashes and after its host restarts: Docker and Docker Compose with the `unless-stopped` restart policy, which the install script sets too, and Kubernetes with its Deployment. A probe started with an older command, without `--restart`, stays stopped after a reboot: give it the policy with `docker update --restart unless-stopped oneuptime-probe`.

Each setup starts the probe from the image of the release this OneUptime runs, `oneuptime/probe:{{PROBE_IMAGE_TAG}}`, as the install script and the command on the probe's page do, so the probe runs every check OneUptime hands it. These docs name the release of the OneUptime that serves them: on a self-hosted OneUptime, open them there, or copy the command from the probe's page.

بدون شبکهٔ میزبان، مانند Deployment کوبرنتیز بالا یا Docker روی یک شبکهٔ bridge، بررسی‌های پراب از نشانی خود میزبان از دستگاه بیرون می‌روند، نشانی‌ای که پراب از درون کانتینرش نمی‌بیند. `PROBE_HOST_IP_ADDRESSES` آن نشانی را به پراب می‌گوید تا [رویدادهای امنیتی](/docs/telemetry/security-events) نظرسنجی‌ها، کشف‌ها و بررسی‌های مانیتور پراب را کار خود آن بشناسد. Deployment کوبرنتیز آن را از `status.hostIPs` می‌گیرد که هر دو نشانی یک گرهٔ دوپشته‌ای را دارد؛ در کوبرنتیز قدیمی‌تر از 1.29 از `status.hostIP` استفاده کنید. روی یک شبکهٔ bridge در Docker، نشانی میزبان را خودتان بدهید، مانند `-e PROBE_HOST_IP_ADDRESSES=192.168.1.20`.

The Kubernetes Deployment also sets `enableServiceLinks: false`. Otherwise Kubernetes gives the probe a variable for every Service in its namespace, and one called `redis`, `database` or `clickhouse` gives it a value such as `REDIS_PORT=tcp://10.96.12.7:6379` under the name of a OneUptime setting: the probe ignores it and says so in its log. With its 2Gi memory limit, the probe runs one synthetic check at a time: [Synthetic Monitor](/docs/monitor/synthetic-monitor) says what more checks at once need. Kubernetes restarts the probe when `/status/live` stops answering, and counts it ready once `/status/ready` says it has connected to OneUptime.

### بررسی اتصال

ظرف یکی دو دقیقه، **وضعیت** پراب در جدول **پراب‌های سفارشی** **متصل** نشان می‌دهد. اگر همچنان **قطع‌شده** است، دلیلش در لاگ پراب آمده است: [بررسی پراب قطع‌شده](#بررسی-پراب-قطعشده) را ببینید.

### بررسی یک مانیتور با پراب

پراب فقط مانیتورهایی را بررسی می‌کند که به آن‌ها افزوده شده است. یک مانیتور تازه پراب‌هایش را در گام **پراب‌ها و بازه** از **ساخت مانیتور** برمی‌گزیند. برای مانیتوری که از پیش هست، آن را باز کنید و به **پیکربندی** > **پراب‌ها و بازه** بروید. این صفحه سه کارت دارد:

- **بازه پایش**: هر کدام از پراب‌های مانیتور هر چند وقت یک بار آن را بررسی می‌کند. یک بازه را برگزینید و بی‌درنگ ذخیره می‌شود. برای مانیتورهای Synthetic، Custom Code و گواهی SSL بازه‌های ۵ دقیقه یا بیشتر پیشنهاد می‌شود؛ مانیتوری که از پیش روی بازهٔ کوتاه‌تری است، یا روی زمان‌بندی‌ای که از راه API گذاشته شده، آن را نگه می‌دارد و در فهرست نشانش می‌دهد.
- **پراب‌ها**: روی **افزودن پراب** کلیک کنید و پراب سفارشی خود را برگزینید. برای اینکه پرابی دیگر این مانیتور را بررسی نکند، آن را با **ویرایش** در منوی ردیف خاموش کنید، یا ردیف را حذف کنید.
- **توافق پراب‌ها**: چند پراب از پراب‌های مانیتور باید پیش از تغییر وضعیت آن یک نتیجه را ببینند، که در جملهٔ «وقتی ... پراب هم‌نظر باشند، وضعیت این مانیتور را تغییر بده» وارد می‌شود. برای همهٔ آن‌ها کادر را خالی بگذارید. فقط پراب‌های روشن و متصل شرکت دارند، پس عددی بزرگ‌تر از آن هم یعنی همهٔ آن‌ها. عدد وقتی از کادر بیرون می‌روید یا **Enter** را می‌زنید ذخیره می‌شود.

مانیتورهایی که پراب‌ها بررسی‌شان نمی‌کنند (دستی، درخواست ورودی، ایمیل ورودی، سرور، دستگاه شبکه و مانیتورهای تله‌متری) صفحهٔ پراب‌ها و بازه ندارند.
:::

> [!TIP]
> پرابی که باید نشانی‌های خصوصی، مانند `http://10.0.0.5/health`، را بررسی کند به `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true` نیاز دارد. پراب‌ها نشانی‌های خصوصی را رد می‌کنند تا وقتی که اجازه‌شان را بدهید: [دسترسی به شبکه خصوصی](/docs/self-hosted/private-network-access) را ببینید. اگر به دریافت غیرفعال Syslog یا جریان روی پورت‌های میزبان نیاز ندارید، `PROBE_SYSLOG_RECEIVER_ENABLED=false` و `PROBE_NETFLOW_RECEIVER_ENABLED=false` را تنظیم کنید (یا از اسکریپت `/install/probe` سرور خود استفاده کنید که به‌طور پیش‌فرض آن‌ها را خاموش می‌کند).

## به‌روزرسانی پراب

A probe runs the release of the image it was started from. To update it, start it again with the same probe ID and key from the image of the release OneUptime runs, `oneuptime/probe:{{PROBE_IMAGE_TAG}}`. The `oneuptime/probe:release` image is always the newest release, which can be newer than a self-hosted OneUptime.

:::tabs
@tab Docker
```bash
docker pull oneuptime/probe:{{PROBE_IMAGE_TAG}}
docker rm -f oneuptime-probe
```

سپس فرمان [اجرای پراب](#اجرای-پراب) را دوباره اجرا کنید.
@tab Docker Compose

Set the probe's `image` in `docker-compose.yml` to `oneuptime/probe:{{PROBE_IMAGE_TAG}}`, then:

```bash
docker compose pull oneuptime-probe
docker compose up -d oneuptime-probe
```
@tab Kubernetes
```bash
kubectl set image deployment/oneuptime-probe oneuptime-probe=oneuptime/probe:{{PROBE_IMAGE_TAG}}
```

Write the same image in `oneuptime-probe.yaml`, so that applying the file again keeps it.
@tab install.sh
```bash
./oneuptime-probe/update.sh
```

`update.sh` is in the probe's folder, `./oneuptime-probe` unless you set `ONEUPTIME_PROBE_DIR`. It asks OneUptime which release it runs, starts the probe from that release's image and writes the release into the probe's `.env`. When OneUptime cannot be reached, it changes nothing and says so. For a probe installed before the install script wrote `update.sh`, run `install.sh` again with the same ID and key.

To keep the probe on OneUptime's release with nobody running `update.sh`, set `ONEUPTIME_PROBE_DAILY_UPDATE=true` when you run `install.sh`: it adds `update.sh` to the crontab of the user who runs it, once a day.
:::

صفحهٔ پراب نسخه‌ای را که اجرا می‌کند زیر **وضعیت پراب** نشان می‌دهد. پرابی قدیمی‌تر از 17.1.0 نمی‌تواند کدهای یک [راز کد یک‌بارمصرف](/docs/monitor/monitor-secrets#ورود-با-کد-یکبارمصرف) را بسازد: صفحه‌اش این را می‌گوید، و فرم مانیتوری که بررسی‌اش می‌کند هم. همین دربارهٔ پرابی هم صدق می‌کند که قدیمی‌تر از آن است که بدنهٔ درخواست یک مانیتور API را بفرستد، وقتی یک آرایهٔ JSON، یک مقدار تنها یا متن است.

A probe on a later release than OneUptime, such as one started from `oneuptime/probe:release` before a self-hosted OneUptime was upgraded to it, says so on its page too, with the image of OneUptime's release to start it from.

وقتی پرابی یک نسخهٔ اصلی یا بیشتر از OneUptime عقب بیفتد، به مالکانش یک بار خبر داده می‌شود، همراه با آنچه ندارد و پیوندی به این بخش؛ پرابی که مالکی ندارد به مالکان پروژه خبر می‌دهد. دوباره فقط وقتی خبر داده می‌شود که از یک نسخهٔ اصلی بعدی عقب بیفتد، یا پس از به‌روزرسانی دوباره عقب بیفتد. هر کس با **پراب یک نسخهٔ اصلی عقب است** در **تنظیمات کاربر** > **تنظیمات اعلان** انتخاب می‌کند که چگونه باخبر شود: در آغاز با ایمیل. پرابی که فقط چند نسخهٔ فرعی عقب است این را در صفحهٔ خودش نشان می‌دهد و به کسی خبر داده نمی‌شود.

## پراب هنگام اعلام حضور چه می‌فرستد

Every request the probe sends carries its ID and key, the release it runs and what it can do, and once a minute it checks in with the addresses it knows itself by and what went wrong on it since its last check-in. Nothing else about your network is sent, beyond the results of its checks and what its warnings and errors say.

| فیلد | زمان ارسال | OneUptime با آن چه می‌کند |
| --- | --- | --- |
| `probeVersion` | با هر درخواست | نسخه‌ای را که پراب اجرا می‌کند نگه می‌دارد. صفحهٔ آن و **پراب‌های سفارشی** نشان می‌دهند کی از OneUptime قدیمی‌تر است، و وقتی یک نسخهٔ اصلی عقب بیفتد به مالکانش یک بار خبر داده می‌شود. |
| `probeCapabilities` | با هر درخواست | فقط کاری را به پراب می‌سپارد که از آن برمی‌آید. بررسی‌ای که به پراب تازه‌تری نیاز دارد، با جمله‌ای که می‌گوید پراب را به‌روزرسانی کنید، شکست می‌خورد. |
| `probeInterfaceAddresses` | دقیقه‌ای یک بار | نشانی‌های رابط‌های شبکهٔ پراب و نشانی‌هایی را که `PROBE_HOST_IP_ADDRESSES` به آن می‌دهد نگه می‌دارد. [رویدادهای امنیتی](/docs/telemetry/security-events) با این‌ها نظرسنجی‌ها، کشف‌ها و بررسی‌های مانیتور خود پراب را در جریان‌های شبکهٔ شما می‌شناسد و فهرست مسدودسازی هرگز آن‌ها را مسدود نمی‌کند. نشانی‌های loopback، link-local و multicast کنار گذاشته می‌شوند. |
| `recentProblems` | With a check-in, when there is something new | Keeps for 24 hours, in Valkey only, the warnings and errors the probe logged (the last 50 at most), each time it could not reach OneUptime, and the settings it printed at startup, sent once and then every hour. Keys and passwords are hidden, as in its log. Its page shows them under **Recent Problems** and **Startup Settings** to Project Owners and Project Admins. Not sent when the probe was started with `PROBE_SEND_RECENT_LOGS=false`. |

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
- **بررسی‌های HTTP مانیتورها**: مانیتورهای Website، API، صفحه وضعیت خارجی، Custom Code، گواهی SSL، Synthetic و دامنه. مانیتورهای گواهی SSL و Synthetic از `HTTPS_PROXY_URL` استفاده می‌کنند، یا از `HTTP_PROXY_URL` وقتی فقط آن تنظیم شده باشد.
- **نه بررسی‌های دیگر.** Ping، Port، DNS، SNMP و بررسی‌های دیگری که HTTP نیستند مستقیم وصل می‌شوند.

A `NO_PROXY` entry is a host name (`api.internal`), a domain with a leading dot or `*.` for every name under it (`.internal.example.com`), either of them with a `:port`, an address (`10.0.0.5`, `fd00::5`), an address range (`10.0.0.0/8`, `fd00::/8`), or `*` for everything. A range matches a monitor whose URL holds an address in it, not a host name that resolves into it: list such names too. Every monitor reads the list the same way, and the probe logs a warning at startup for each entry it cannot read, which it ignores. The lowercase names `http_proxy`, `https_proxy` and `no_proxy`, and `HTTP_PROXY` and `HTTPS_PROXY`, work too.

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
| `Cannot assign requested address` | IPv6 در فضای نام شبکهٔ پراب خاموش است. `net.ipv6.conf.all.disable_ipv6` و `net.ipv6.conf.lo.disable_ipv6` را بررسی کنید: `cat /proc/sys/net/ipv6/conf/all/disable_ipv6` درون پراب وقتی خاموش است `1` چاپ می‌کند. با شبکهٔ میزبان، این‌ها تنظیمات میزبان‌اند. |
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

- **از کدام میزبان‌ها پرسیده می‌شود:** میزبان‌های کشف‌شده‌ای که نه نام سامانهٔ SNMP دارند نه نام DNS معکوس (PTR)، و فقط در نشانی‌های خصوصی (`10.0.0.0/8`، `172.16.0.0/12`، `192.168.0.0/16`) یا نشانی‌های NAT در سطح اپراتور (`100.64.0.0/10`). هرگز از نشانی‌های عمومی پرسیده نمی‌شود، و به میزبانی که جست‌وجوی DNS معکوسش از پراب نامی برگرداند هرگز پرس‌وجویی فرستاده نمی‌شود. از میزبانی که جست‌وجویش شکست خورد، زمانش سر رسید، یا وقتی بودجهٔ زمانی جست‌وجو تمام شد کنار گذاشته شد، همچنان ممکن است پرسیده شود، حتی اگر رکورد PTR داشته باشد.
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
| `PROBE_MONITOR_CHECK_TIMEOUT_IN_MS` | `900000` | مهلت بررسی یک مانیتور، که پس از آن بررسی رها و در دور بعد دوباره انجام می‌شود. وقتی مهلت اسکریپت‌های Synthetic بالا برود، پیش‌فرض هم بزرگ‌تر می‌شود تا هیچ اسکریپتی نیمه‌کاره قطع نشود. |
| `PROBE_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS` | `60000` | مهلت اسکریپت‌های مانیتور Synthetic، به میلی‌ثانیه. |
| `PROBE_SYNTHETIC_MONITOR_CHROMIUM_SANDBOX_ENABLED` | `false` | روی `true` بگذارید تا Chromium در مانیتورهای Synthetic درون سندباکس خودش اجرا شود. فقط وقتی روشنش کنید که کانتینر پراب با یک پروفایل seccomp اجرا می‌شود که سندباکس را مجاز می‌کند، مانند پروفایل Playwright: بدون آن، Chromium نمی‌تواند شروع شود. تا وقتی خاموش است، پراب هنگام شروع یک هشدار در لاگ می‌نویسد. |
| `PROBE_SYNTHETIC_MONITOR_MAX_QUEUE_SIZE` | `16` | حداکثر تعداد اجراهای مانیتور Synthetic که روی این پراب در انتظار یک جایگاه مرورگر می‌مانند پیش از آنکه پراب دیگر بررسی جدیدی برندارد، حداقل 1. پیش‌فرض آن چهار برابر هم‌زمانی مانیتورهای Synthetic پراب است (حداقل 4). |
| `PROBE_CUSTOM_CODE_MONITOR_SCRIPT_TIMEOUT_IN_MS` | `60000` | مهلت اسکریپت‌های مانیتور Custom Code، به میلی‌ثانیه. |
| `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS` | `false` | روی `true` بگذارید تا مانیتورهای Website، API، صفحه وضعیت خارجی و Custom Code روی این پراب بتوانند به نشانی‌های خصوصی برسند. [دسترسی به شبکه خصوصی](/docs/self-hosted/private-network-access) را ببینید. |
| `PROBE_CERTIFICATE_REVOCATION_CHECK_ENABLED` | `true` | مانیتورهای گواهی SSL، Website و API روی این پراب، مانند مرورگرها، از صادرکنندهٔ یک گواهی می‌پرسند که آیا آن گواهی را لغو کرده است. برای توقف پرسیدن روی `false` بگذارید، مثلاً روی پرابی بدون دسترسی به اینترنت. صادرکننده‌ای که پراب به آن نمی‌رسد هرگز لغو به حساب نمی‌آید: پراب برای هر پاسخ‌دهنده‌ای که به آن نمی‌رسد چند ثانیه صبر می‌کند، تقریباً هر ۵ دقیقه یک بار. [مانیتور گواهی SSL](/docs/monitor/ssl-certificate-monitor) را ببینید. |
| `PROBE_CRL_CACHE_MAX_MB` | `64` | حافظه‌ای، به مگابایت، که این پراب فهرست‌های لغو گواهی (CRL) را در آن نگه می‌دارد، حداقل ۱. هر CRL تا به‌روزرسانی بعدی صادرکننده‌اش، حداکثر یک ساعت، نگه داشته می‌شود و پس از آن فقط اگر تغییر کرده باشد دوباره دانلود می‌شود. اگر CRLهایی که مانیتورهای شما استفاده می‌کنند جا نشوند، پراب برخی از آن‌ها را پیش از موعد دانلود می‌کند و حداکثر ساعتی یک بار هشداری در لاگ می‌نویسد. |
| `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` | `25` | پراب هم‌زمان چند دستگاه شبکه را پرس‌وجو می‌کند. برای پرابی که دستگاه‌های زیادی را پرس‌وجو می‌کند، آن را بالا ببرید. |
| `PROBE_MAX_CONCURRENT_TRACEROUTES` | `8` | حداکثر تعداد ردیابی مسیر شبکه که پراب پس از بررسی‌های ناموفق مانیتورهای شبکه به صورت هم‌زمان اجرا می‌کند، از 1 تا 64. |
| `PROBE_HOLD_RESULTS_WHEN_OFFLINE` | `true` | Set to `false` to report every failed check of a public address while the probe has lost the internet access it had, instead of holding its result until the probe is back. See [When a probe loses its internet access](#when-a-probe-loses-its-internet-access). |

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
| `PROBE_INGEST_MAX_QUEUE_SIZE` | `2000` | حداکثر نتایج بررسی ارسال‌نشده در حافظه پراب هنگام شلوغی OneUptime، از 1 تا 50000. |
| `PROBE_NETWORK_DEVICE_INGEST_BATCH_SIZE` | `25` | حداکثر تعداد نتایج پیمایش دستگاه‌های شبکه که پراب در یک درخواست دسته‌ای به OneUptime می‌فرستد، از 1 تا 100. |
| `PROBE_NETWORK_DEVICE_INGEST_FLUSH_INTERVAL_MS` | `500` | حداکثر زمان انتظار به میلی‌ثانیه پیش از ارسال یک دسته ناقص از نتایج دستگاه‌های شبکه، از 0 تا 10000. |
| `PROBE_NETWORK_DEVICE_INGEST_MAX_QUEUE_SIZE` | `1000` | حداکثر نتایج ارسال‌نشده دستگاه‌های شبکه در حافظه پراب هنگام شلوغی OneUptime، از 1 تا 20000. |
| `PROBE_SEND_RECENT_LOGS` | `true` | Set to `false` to send none of the warnings and errors the probe logs, the times it could not reach OneUptime, or its startup settings with its check-ins: they stay in its own log. See [What a probe sends when it checks in](#پراب-هنگام-اعلام-حضور-چه-میفرستد). |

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

گیرندهٔ syslog در هر دقیقه حداکثر `PROBE_SYSLOG_RATE_LIMIT_PER_MINUTE` پیام را ارسال می‌کند، به‌طور پیش‌فرض `600`. پس از آن همچنان پیام‌هایی را که به‌صورت رویداد شبکه می‌خواند ارسال می‌کند، تا همان اندازهٔ دیگر، بقیه را دور می‌ریزد و در لاگ می‌نویسد چند پیام را دور ریخته است.

`PROBE_NAME` و `PROBE_DESCRIPTION` فقط توسط پراب‌هایی خوانده می‌شوند که خودشان را با `REGISTER_PROBE_KEY` ثبت می‌کنند، مانند پراب‌هایی که یک نصب خودمیزبان برای همهٔ پروژه‌ها اجرا می‌کند. پراب سفارشی نام و توضیحاتش را از داشبورد می‌گیرد.

## عیب‌یابی

### بررسی پراب قطع‌شده

وقتی درخواست‌های پراب به OneUptime دیگر موفق نمی‌شوند، پراب `Disconnected` علامت‌گذاری می‌شود. لاگ پراب می‌گوید هر درخواست ناموفق کجا گیر کرده، پس به‌ندرت لازم است حدس بزنید.

Once the probe reaches OneUptime again, you can read the same on its page, without a shell on its host. **Recent Problems** says from when to when it could not reach OneUptime, how many requests failed, where they stalled and how its connectivity self-test went, and lists the warnings and errors it logged. **Startup Settings** shows the environment block it printed at startup. Both are shown to Project Owners and Project Admins, for 24 hours; a global probe's are under **OneUptime Health > Global Probes** in the Admin Dashboard. While the probe cannot reach OneUptime it can send nothing, so read its log.

:::steps
#### بلوک محیطی چاپ‌شده هنگام راه‌اندازی را بخوانید

Every probe prints one JSON block at boot with the OneUptime URL it is using, its request deadline, its proxy settings, the DNS resolvers it inherited, the Node/OS version, and whether TLS verification has been disabled. Its page shows it under **Startup Settings**. Include this block whenever you report a problem.

#### گزارش شکست را پیدا کنید

هر درخواست ناموفق به OneUptime بلوکی شامل `stalledAt` و `whatThisMeans` ثبت می‌کند. `stalledAt` مرحله‌ای است که درخواست هرگز از آن نگذشت:

| `stalledAt` | چه معنایی دارد |
| --- | --- |
| `SocketAssignment` | هیچ چیز از ماشین بیرون نرفت. استخر سوکت‌ها پر بود، یا پراکسی پیکربندی‌شده هرگز تونل CONNECT خود را کامل نکرد. |
| `TcpConnect` | ماشین SYN فرستاد و هیچ پاسخی نگرفت: یک فایروال یا دستگاه امنیتی بسته‌ها را دور می‌ریزد، یا میزبان در دسترس نیست. |
| `TlsHandshake` | TCP وصل شد، TLS هرگز تمام نشد. معمولاً یک دستگاه میانی که TLS را بازرسی می‌کند. |
| `RequestSend` | وصل شد، اما درخواست هرگز کامل نوشته نشد: طرف مقابل از خواندن بازایستاد. |
| `WaitingForServerResponse` | درخواست رسید و کارساز هیچ چیز برنگرداند. **شبکهٔ پراب سالم است**: کارساز OneUptime، متعادل‌کننده بار و پراکسی معکوسش را بررسی کنید. |
| `ResponseBody` | کارساز پاسخ دادن را آغاز کرد و در میانه متوقف شد. |
| `Unknown` | پراب نتوانست بفهمد درخواست کجا متوقف شد. پس از آن، خودآزمایی اتصال را در پایین بخوانید. |

همین بلوک `deadlineOverrunInMs` را هم گزارش می‌کند. اگر مهلتی ۴۵۰۰۰ میلی‌ثانیه‌ای در زمان واقعی بسیار بیشتر از ۴۵۰۰۰ میلی‌ثانیه طول کشید، خود فرایند پراب مسدود بوده است: پیش از بررسی شبکه، `probeProcess.eventLoopMaxDriftInMs` را در بلوک بررسی کنید.

#### خودآزمایی اتصال را بخوانید

پس از سه شکست پیاپی، پراب همان کارساز را لایه به لایه می‌آزماید (DNS، سپس TCP، سپس TLS، سپس یک رفت‌وبرگشت واقعی HTTP) و هر مرحله را با زمانش ثبت می‌کند. نخستین مرحله‌ای که شکست بخورد پاسخ شماست. وقتی پراکسی پیکربندی شده باشد، پراب گام تا پراکسی را می‌آزماید، چون این تنها گامی است که واقعاً برمی‌دارد. این آزمایش حداکثر هر پنج دقیقه یک بار اجرا می‌شود.

#### پیش از اینکه درخواست‌های کند شکست بخورند مراقبشان باشید

درخواست‌هایی که موفق می‌شوند ولی بیش از `PROBE_API_SLOW_REQUEST_THRESHOLD_IN_MS` طول می‌کشند، با زمان سپری‌شده‌شان ثبت می‌شوند. پرابی که شروع به ثبت درخواست‌های ۲۰ ثانیه‌ای کند، در راه گذشتن از مهلت ۴۵ ثانیه‌ای است.
:::

در سمت کارساز OneUptime هم، درخواستی از پراب که کند پاسخ داده شود، یا پیش از فرستاده شدن پاسخ پراب از آن دست بکشد، همراه شناسهٔ پراب ثبت می‌شود. این دو لاگ با هم می‌گویند ایراد در کدام سوی اتصال است.

### پرابی عقب مانده است

پراب وقتی **عقب‌مانده** است که مانیتورهایش بیش از یک دقیقه پس از زمان بررسی‌شان منتظر می‌مانند و به همین دلیل کمتر از مقدار تنظیم‌شده بررسی می‌شوند. آن‌وقت **وضعیت** پراب در جدول **پراب‌های سفارشی** نشان می‌دهد چقدر عقب است، مثلاً ۱۵ دقیقه: طولانی‌ترین انتظار مانیتورهایش پس از زمان بررسی‌شان. صفحهٔ پراب زیر **بررسی مانیتورها** همین را می‌گوید، و از کی. برای پراب‌هایی که یک OneUptime خودمیزبان خودش اجرا می‌کند، سلامت OneUptime در داشبورد مدیریت هم این را می‌گوید، با اینکه چقدر عقب است و از کی. دربارهٔ دستگاه‌های شبکه‌ای که سرکشی می‌کند هم همین است: وقتی بیش از یک دقیقه پس از زمان سرکشی‌شان منتظر بمانند، **وضعیت** آن هم **عقب‌مانده** نشان می‌دهد و صفحهٔ پراب **پرس‌وجوی دستگاه‌های شبکه** را با اینکه چقدر عقب است و از کی نشان می‌دهد. آن‌وقت دستگاهی که منتظر نوبتش است به‌جای آفلاین شدن وضعیت مانیتورهایش را نگه می‌دارد، و به مالکان پراب یک بار خبر داده می‌شود: ببینید [مانیتور دستگاه شبکه](/docs/monitor/network-device-monitor#یک-دستگاه-در-هر-بار). وقتی یک پراب سراسری عقب بماند به مدیران ارشد خبر داده می‌شود، و یک [مانیتور وضعیت پراب](/docs/monitor/probe-status-monitor) می‌تواند وقتی یکی از پراب‌های شما عقب بماند هشدار بدهد.

یک پراب ممکن است به این دلیل هم عقب بماند که OneUptime کارش را به آن نمی‌دهد: رونوشت‌های App در OneUptime به بیشتر درخواست‌های کار پراب‌ها پاسخ «مشغول» می‌دهند، و همهٔ پراب‌ها با هم عقب می‌مانند. آن‌وقت صفحهٔ پراب به‌جای اینکه بگوید چه چیزی را روی پراب تغییر دهید، همین را می‌گوید، و از کی. لازم نیست چیزی روی پراب تغییر کند، و به محض اینکه OneUptime دوباره کار را پخش کند، عقب‌ماندگی‌اش را جبران می‌کند. در یک OneUptime خودمیزبان، سلامت OneUptime در داشبورد مدیریت نام آن رونوشت‌های App را می‌آورد و می‌گوید چه باید کرد، اول از همه راه‌اندازی دوباره‌شان. [اعلان‌های قطعی](/docs/emails/email-providers#باخبر-شدن-وقتی-ایمیل-یا-پرابها-از-کار-میافتند) به مدیران ارشد خبر می‌دهند، و هر کدام از آن رونوشت‌ها خطی با `Probe alarm:` در گزارشش می‌نویسد.

یک پراب هم‌زمان حداکثر `PROBE_MONITORING_WORKERS` × `PROBE_MONITOR_FETCH_LIMIT` مانیتور را بررسی می‌کند، با تنظیمات پیش‌فرضش ۱۰ تا، و به محض اینکه جا داشته باشد مانیتورهای بیشتری می‌خواهد. هر دقیقه در همان لحظه مانیتورهایش را می‌خواهد، و وقتی رسیدگی به مانیتورهای سررسیدشده به دقیقهٔ بعد کشیده شود، از آن به بعد زودتر در دقیقه آن‌ها را می‌خواهد تا مانیتورهایش همچنان هر دقیقه بررسی شوند. وقتی مانیتورهای سررسیدشده بیشتر از توان بررسی‌اش باشند عقب می‌ماند، مثلاً وقتی بسیاری از بررسی‌هایشان تا مهلت زمانی‌شان طول می‌کشند. برای اینکه عقب‌ماندگی را جبران کند:

- پراب را به‌روز کنید. پراب قدیمی‌تر فقط دقیقه‌ای یک بار مانیتورهایش را می‌خواهد، پس در هر دقیقه حداکثر `PROBE_MONITORING_WORKERS` × `PROBE_MONITOR_FETCH_LIMIT` مانیتور را بررسی می‌کند.
- بگذارید هم‌زمان مانیتورهای بیشتری را بررسی کند: `PROBE_MONITORING_WORKERS` را افزایش دهید و سپس پراب را دوباره راه‌اندازی کنید. برای پراب‌هایی که یک OneUptime خودمیزبان اجرا می‌کند، این `GLOBAL_PROBE_1_MONITORING_WORKERS` در `config.env` با Docker Compose است (`GLOBAL_PROBE_2_MONITORING_WORKERS` برای پرابی که نامش در `GLOBAL_PROBE_2_NAME` است)، یا `monitoringWorkers` پراب در مقادیر چارت Helm.
- به آن CPU و حافظهٔ بیشتری بدهید، یا یک نسخهٔ دیگر از آن را با همان `PROBE_ID` و همان `PROBE_KEY` اجرا کنید: نسخه‌ها مانیتورهایش را بین خود تقسیم می‌کنند.

یک پراب هم‌زمان حداکثر `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` دستگاه شبکه را سرکشی می‌کند، با تنظیمات پیش‌فرضش ۲۵ تا، و به محض اینکه جا داشته باشد دستگاه‌های بیشتری می‌خواهد. وقتی دستگاه‌های سررسیدشده بیشتر از توان سرکشی‌اش باشند در آن‌ها عقب می‌ماند، مثلاً وقتی بسیاری از آن‌ها پاسخ نمی‌دهند و سرکشی‌شان تا مهلت زمانی طول می‌کشد. برای اینکه عقب‌ماندگی را جبران کند:

- پراب را به‌روز کنید. پراب قدیمی‌تر فقط دقیقه‌ای یک بار دستگاه‌هایش را می‌خواهد، پس در هر دقیقه حداکثر `NETWORK_DEVICE_POLL_FETCH_LIMIT` دستگاه را سرکشی می‌کند، به‌طور پیش‌فرض ۲۵۰ تا.
- بگذارید هم‌زمان دستگاه‌های بیشتری را سرکشی کند: `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` را افزایش دهید و پراب را دوباره راه‌اندازی کنید. برای پراب‌هایی که یک OneUptime خودمیزبان اجرا می‌کند، این `GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY` در `config.env` با Docker Compose است (`GLOBAL_PROBE_2_NETWORK_DEVICE_POLL_CONCURRENCY` برای پرابی که نامش در `GLOBAL_PROBE_2_NAME` است)، یا `networkDevicePollConcurrency` پراب در مقادیر چارت Helm.
- به آن CPU و حافظهٔ بیشتری بدهید، یا یک نسخهٔ دیگر از آن را با همان `PROBE_ID` و همان `PROBE_KEY` اجرا کنید: نسخه‌ها دستگاه‌هایش را بین خود تقسیم می‌کنند.
- برخی از دستگاه‌هایش را به پراب دیگری منتقل کنید.

تا وقتی در دستگاه‌هایش عقب است، صفحه‌اش می‌گوید در هر دقیقه از چند دستگاه سرکشی می‌کند، برای اینکه هر دستگاه به اندازهٔ تنظیم‌شده سرکشی شود باید از چند دستگاه سرکشی کند، و برای عقب نماندن `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` را روی چند نسخه و روی چه مقداری بگذارید. اعلانی که مالکانش دریافت می‌کنند هم همین را می‌گوید. برای پراب‌هایی که یک OneUptime خودمیزبان خودش اجرا می‌کند، سلامت OneUptime در داشبورد مدیریت می‌گوید چه چیزی را تنظیم کنید.

### When a probe loses its internet access

A probe that reaches the internet checks that it still does when it starts and every ten minutes: it asks google.com, facebook.com, microsoft.com, youtube.com and apple.com over HTTPS, through its proxy settings. When it reached one of them and now reaches none, it has lost its way out (a firewall or proxy change, a DNS resolver failing on its host, a NAT gateway outage), and every check of a public address fails with it. The probe then:

- logs one line saying so, and reports when and why with its check-ins: OneUptime Health in the Admin Dashboard names it, and a custom probe's page says so under **Internet Access**;
- holds the results of its failed checks of public addresses until it reaches the sites again, as OneUptime Cloud's probes do, so their monitors keep their status instead of all going down at once. A failed check asks the sites again, so holding starts with the first one. Checks of private addresses (RFC 1918, CGNAT and IPv6 unique-local addresses, single-label names, names ending in `.local` or `.internal`, and names that resolve to such addresses) are still reported, and so is every Test Monitor run.

Set `PROBE_HOLD_RESULTS_WHEN_OFFLINE=false` to report every failed check as it is. A probe that has not reached any of these sites since it started, such as one in an air-gapped network, never holds a result: it reports every check as it always did.

When more than one probe checks the same monitors, OneUptime also names a probe that fails what the others pass: more than 80% of its checks of at least 10 monitors that another probe saw up in the last 10 minutes. OneUptime Health says so, and a custom probe's page under **Other Probes**.

### مشکل‌های دیگر

:::details پراب درست پس از راه‌اندازی متوقف می‌شود
Its log names what is missing: `PROBE_KEY is not set`, `Neither ONEUPTIME_URL nor PROBE_INGEST_URL is set`, or `PROBE_ID is not set`. When all three are set but the ID and key do not match a probe, OneUptime refuses them and the probe stops at once, with OneUptime's answer in its log: `No probe has this ID and key`. Copy the ID and key again with **Show ID and Key**.

When the ID is a probe's and the key is not its key, the probe's page says so too, under its connection status: when the probe was last refused, and from which address, for 24 hours.
:::

:::details The probe started while OneUptime could not be reached
It keeps trying, and connects as soon as OneUptime answers: 30 seconds after the first failure, then twice as long after each one, up to every 5 minutes. Each failure is logged with what went wrong and when the probe tries again, starting `Failed to register probe`. Until it connects, `/status/ready` answers that it is not registered yet.
:::

:::details The probe is Disconnected after its host restarted
It was started without a restart policy, so it stayed stopped. Start it with `docker start oneuptime-probe`, then give it the policy with `docker update --restart unless-stopped oneuptime-probe`, so that it starts by itself after the next restart.
:::

:::details پراب کار می‌کرد تا کسی کلیدش را بازنشانی کرد
**بازنشانی کلید پراب** در صفحهٔ پراب کلید تازه‌ای می‌سازد و کلید قدیمی بی‌درنگ از کار می‌افتد. کلید تازه را با **نمایش شناسه و کلید** کپی کنید، آن را به‌عنوان `PROBE_KEY` بگذارید و پراب را دوباره راه‌اندازی کنید.

Until then, the probe's page says so under its connection status: when the probe was last refused, from which address, and that the key it sends is the one it had before the reset.
:::

:::details A self-hosted global probe shows twice, and the old one stays Disconnected
A global probe is known by its key alone. Started with a new key, it registers as a new global probe of the same name, and every monitor stays on the old one, which stays **Disconnected**. This happens when the key is generated again, for example by the Helm chart under Argo CD or `helm template` without `gitops: argocd`. The server's log then names the new probe and says what to do. OneUptime never moves the monitors on its own: anyone with `REGISTER_PROBE_KEY` can register a probe of any name, so a name proves nothing. New monitors are no longer given a global probe that has been **Disconnected** for more than a day.

To get the monitors checked again, do one of these in the Admin Dashboard, under **Settings > Global Probes**:

- Give the probe its old key back. Pick **Show ID and Key** on the old row, set that key as the probe's `PROBE_KEY` (the probe's `key` in the Helm chart's values, or `GLOBAL_PROBE_1_KEY` in `config.env`), restart the probe, then delete the new row.
- Or pick **Move Monitors** on the old row and choose the new probe. Every monitor of the old probe, in every project, moves to it in one step. A monitor that already runs on both keeps both. Then delete the old row.

Pin the key so it does not change again: with the Helm chart, set the probe's `key` or `existingSecret`, or `gitops: argocd` (see the chart's [Argo CD and `helm template`](https://github.com/OneUptime/oneuptime/blob/main/HelmChart/Public/oneuptime/docs/configuration.md#argo-cd-and-helm-template)).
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
