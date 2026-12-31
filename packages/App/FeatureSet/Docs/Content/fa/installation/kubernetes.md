# Kubernetes و Helm

OneUptime را با چارت Helm روی خوشهٔ Kubernetes خودتان اجرا کنید. این صفحه را خود سرور OneUptime شما ارائه می‌دهد، پس بدون دسترسی به اینترنت هم باز می‌شود و چارتِ همان نسخه‌ای را توضیح می‌دهد که اجرا می‌کنید. هر مقداری که چارت می‌پذیرد در مستندات خود چارت، در [Artifact Hub](https://artifacthub.io/packages/helm/oneuptime/oneuptime)، آمده است.

:::cards
- [چارت را نصب کنید](#چارت-را-نصب-کنید): یک فایل مقادیر و دو فرمان.
- [از داده‌هایتان پشتیبان بگیرید](#از-دادههایتان-پشتیبان-بگیرید): PostgreSQL و ClickHouse، در فضای ذخیره‌سازی بیرون از خوشه.
- [کلیدهایتان را نگه دارید](#کلیدهایتان-را-نگه-دارید): آنچه نسخه‌های پشتیبان بدون آن خواندنی نیستند.
- [OneUptime را از بیرون زیر نظر بگیرید](#oneuptime-را-از-بیرون-زیر-نظر-بگیرید): وقتی از کار می‌افتد، از جای دیگری باخبر شوید.
- [عیب‌یابی](#عیبیابی): diagnose.sh، لاگ‌های پادها، سلامت OneUptime، و آنچه باید اول بررسی کنید.
:::

## چارت را نصب کنید

یک `values.yaml` بسازید، با نام دامنه یا نشانی IP که دیگران به کار خواهند برد، بدون `http://`، و اندازه‌ای که می‌خواهید با آن اجرا کنید:

```yaml title="values.yaml"
host: oneuptime.example.com
# One team: small.
# Production: medium.
scale: small
```

مقدار `scale` اندازهٔ هر پاد و هر حجم را تعیین می‌کند. `small` از هر سرویس یک پاد اجرا می‌کند، برای یک تیم یا یک نصب آزمایشی. `medium` از هر کدام دو پاد اجرا می‌کند، با مقیاس‌دهی خودکار، برای محیط عملیاتی. با `scale: auto`، چارت بر پایهٔ گره‌های خوشهٔ شما یکی از این دو را انتخاب می‌کند. [تعیین اندازه](/docs/installation/sizing) می‌گوید هر کدام چه مقدار تله‌متری نگه می‌دارد. بدون `scale`، هر سرویس یک پاد با CPU و حافظهٔ کم اجرا می‌کند، و یادداشت‌های نصب می‌گویند این کار چه چیزهایی را کنار می‌گذارد. یا بگذارید اسکریپتی خوشهٔ شما را بخواند و `values.yaml` را برایتان بنویسد: [یا بگذارید configure.sh آن را بنویسد](#یا-بگذارید-configuresh-آن-را-بنویسد) را ببینید.

سپس چارت را نصب کنید:

```bash
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install my-oneuptime oneuptime/oneuptime -f values.yaml
```

**درست کار کرده وقتی** `kubectl get pods` هر پاد را `Running` نشان دهد و آن نشانی OneUptime را باز کند. [راهنمای خودمیزبانی](/docs/installation/self-hosting-guide) از همین جا ادامه می‌دهد: HTTPS، حساب مدیر، و ایمیل، پیامک و تماس.

برای بررسی آن از درون خوشه، `helm test my-oneuptime --logs` را اجرا کنید. این فرمان از OneUptime می‌پرسد چه مشکلی در خودش هست، مانند پایگاه داده‌ای که به آن نمی‌رسد یا مهاجرتی که ناموفق شده است، و هر مشکل را با راه‌حلش چاپ می‌کند. گام‌های راه‌اندازی‌ای که روی یک سرور تازه هنوز مانده‌اند، مانند ایمیل و HTTPS، فهرست می‌شوند و آزمون را ناموفق نمی‌کنند.

### یا بگذارید configure.sh آن را بنویسد

اسکریپت `configure.sh` خوشهٔ شما را می‌خواند، همان پرسش‌هایی را می‌پرسد که نصب‌کنندهٔ Docker Compose می‌پرسد، و یک `values.yaml` همراه با توضیح برای چارت می‌نویسد:

```bash
curl -fsSLO https://helm-chart.oneuptime.com/configure.sh
bash configure.sh
```

این اسکریپت دربارهٔ نشانی‌ای که افراد باز می‌کنند، نحوهٔ دسترسی آن‌ها به OneUptime (متعادل‌کننده بار خود چارت، کنترلر ingress شما، Gateway شما، یا پورتی روی هر گره)، محل پایان یافتن HTTPS (در درگاه چارت با گواهی Let's Encrypt، در کنترلر ingress، Gateway یا پروکسی شما، یا هیچ‌جا)، اندازه، پایگاه‌های دادهٔ خودتان در صورت وجود، و اینکه آیا ابزاری از نوع GitOps چارت را نصب می‌کند می‌پرسد. هر پرسش پاسخی را پیشنهاد می‌دهد که با خوشهٔ خوانده‌شده سازگار است.

این اسکریپت خوشهٔ زمینهٔ کنونی `kubectl` را با `kubectl get` می‌خواند و هیچ تغییری در آن نمی‌دهد:

- گره‌ها، تا ببیند روی چه ابری اجرا می‌شوند و `scale: auto` از روی آن‌ها چه گزینه‌ای انتخاب می‌کند؛
- اینکه آیا یک Service از نوع `LoadBalancer` در آنجا نشانی می‌گیرد: متعادل‌کننده‌های بار ابری، MetalLB یا Cilium؛
- کلاس‌های ingress، Gatewayها و ClusterIssuerهای cert-manager؛
- StorageClassها: وقتی هیچ‌کدام پیش‌فرض نیست، همین را می‌گوید و موارد موجود را پیشنهاد می‌دهد؛
- سطح Pod Security فضای نام، و اینکه آیا خوشه OpenShift یا GKE Autopilot است؛
- اینکه آیا KEDA یا CloudNativePG از پیش در آنجا اجرا می‌شوند؛
- اینکه نشانی به چه چیزی ترجمه می‌شود.

مقادیری که می‌نویسد با یک واژه برای هر کدام، `exposure` و `tls`، نشان می‌دهند که افراد چگونه به OneUptime می‌رسند و TLS کجا پایان می‌یابد، و کنار هر تنظیم توضیحی می‌آورد. آن‌ها را با `helm template` در برابر چارت بررسی می‌کند و سپس فرمان `helm upgrade --install` را که OneUptime را با آن‌ها نصب می‌کند چاپ می‌کند. هیچ رمز عبوری نمی‌پرسد و هیچ رمزی در فایلی نمی‌نویسد. پایگاه‌های دادهٔ خودتان، و ابزار GitOpsای که چارت را با `helm template` رندر می‌کند، به Secret نیاز دارند و برای آن‌ها فایل `oneuptime-secrets.sh` را می‌نویسد که فرمان‌های `kubectl create secret` است و یک بار پیش از نخستین نصب اجرا می‌شود.

برای اجرای آن بدون پرسش، مثلاً در CI، متغیر `ONEUPTIME_HOST` و هر پاسخ دیگری را به‌صورت متغیر محیطی تنظیم کنید؛ `bash configure.sh --help` فهرست آن‌ها را نشان می‌دهد:

```bash
ONEUPTIME_HOST=oneuptime.example.com ONEUPTIME_EXPOSURE=ingress \
  ONEUPTIME_TLS=external ONEUPTIME_SCALE=medium bash configure.sh
```

به `kubectl` و `helm` و bash 3.2 یا جدیدتر، یعنی `/bin/bash` در macOS، نیاز دارد. بدون خوشه‌ای که بتواند به آن برسد، مقادیر را تنها از روی پاسخ‌های شما می‌نویسد.

### حساب مدیر را بسازید

نخستین حساب روی یک سرور تازه مدیر ارشد آن می‌شود، و فقط پیوند ثبت‌نامی که توکن راه‌اندازی سرور را در خود دارد می‌تواند آن را بسازد. چارت این توکن را در Secret `my-oneuptime-secrets` نگه می‌دارد، و `helm install` فرمانی را چاپ می‌کند که این پیوند را چاپ می‌کند:

```bash
echo "http://oneuptime.example.com/accounts/register?setup=$(kubectl get secret my-oneuptime-secrets -o jsonpath='{.data.setup-token}' | base64 -d)"
```

برای اینکه OneUptime این حساب را هنگام راه‌اندازی، بدون مرورگر، بسازد، رمز عبور آن را در یک Secret بگذارید و نام این Secret را در `values.yaml` بیاورید:

```bash
kubectl create secret generic oneuptime-first-admin --from-literal=password='<15 to 100 characters>'
```

```yaml title="values.yaml"
firstAdmin:
  email: you@example.com
  existingSecret:
    name: oneuptime-first-admin
```

وقتی سرور حسابی داشته باشد، هیچ‌کدام به کار نمی‌روند و می‌توانید آن Secret را حذف کنید. برای اینکه ثبت‌نام از نخستین راه‌اندازی خاموش باشد، تا فقط کسانی که به یک پروژه دعوت شده‌اند بتوانند حساب بسازند، `disableSignup: true` را هم تنظیم کنید. OneUptime آن را فقط یک بار، تا وقتی سرور تازه است، می‌خواند: از آن پس **اجازه ثبت‌نام** در **تنظیمات ← احراز هویت** در داشبورد مدیریت تصمیم می‌گیرد.

### نصب خود را بررسی کنید

وقتی چیزی کار نمی‌کند، `diagnose.sh` را روی رایانه‌ای اجرا کنید که `kubectl` آن به خوشه می‌رسد. این اسکریپت یک نصب Helm را همان‌طور بررسی می‌کند که doctor یک نصب Docker Compose را: هر پاد و اینکه چرا پادی راه‌اندازی نمی‌شود، ارتقایی که گیر کرده است، PostgreSQL، ClickHouse و Valkey، مشکلاتی که OneUptime دربارهٔ خودش گزارش می‌دهد، نشانی‌ای که افراد باز می‌کنند و گواهی آن، و ingress. فقط می‌خواند، و با آنچه یافته است تمام می‌شود، بدترین اول، هر کدام با راه‌حلش. هر OneUptime اسکریپت نسخهٔ خودش را ارائه می‌دهد:

```bash
curl -fsSL http://oneuptime.example.com/install/diagnose -o diagnose.sh
bash diagnose.sh
```

این اسکریپت release و فضای نام آن را خودش پیدا می‌کند؛ وقتی نمی‌تواند، آن‌ها را با `--namespace` و `--release` نام ببرید. تا وقتی OneUptime پاسخ نمی‌دهد، اسکریپت را از `https://oneuptime.com/install/diagnose` دانلود کنید، که اسکریپت آخرین نسخه است و نسخه‌های پیشین را هم بررسی می‌کند. وقتی چیزی نیاز به رفع دارد با کد `1` تمام می‌شود، و وقتی نتوانسته است بررسی‌ای را اجرا کند با کد `2`.

### آن را بدون bash بررسی کنید

روی رایانه‌ای بدون bash، از جمله Windows، [CLI OneUptime](/docs/cli/index) release را فقط با `kubectl` بررسی می‌کند:

```bash
oneuptime doctor --kubernetes
```

release و فضای نام آن را همان‌گونه پیدا می‌کند که `diagnose.sh` پیدا می‌کند، و `--namespace`، `--release`، `--context`، `--logs` و `--json` را همان‌گونه می‌پذیرد. آنچه را که اول از همه خراب می‌شود بررسی می‌کند، با همان شناسه‌هایی که `diagnose.sh` به یافته‌هایش می‌دهد و همان کدهای خروج: هر پاد و اینکه چرا یکی راه نمی‌افتد، گره‌ها، Job مهاجرت یک ارتقا، حجم‌ها، مقیاس‌دهی خودکار، آنچه چارت در مقادیر شما یافت، آنچه OneUptime می‌گوید در خودش ایراد دارد، و نشانی‌ای که مردم باز می‌کنند، از رایانهٔ شما. `diagnose.sh` همچنین پایگاه‌های داده را از درون پادهایشان، مصرف منابع و ingress را بررسی می‌کند، و بستهٔ پشتیبانی را می‌نویسد.

## از داده‌هایتان پشتیبان بگیرید

OneUptime داده‌هایش را روی حجم‌های پایدار خوشه نگه می‌دارد: PostgreSQL پروژه‌ها، مانیتورها، رخدادها، صفحه‌های وضعیت و کاربران شما را دارد، و ClickHouse لاگ‌ها، ردگیری‌ها و متریک‌های شما را. از هر دو، به یکی از این روش‌ها، در فضای ذخیره‌سازی بیرون از خوشه پشتیبان بگیرید:

- **پشتیبان‌گیری زمان‌بندی‌شدهٔ نسخه سازمانی.** آن را در Admin Dashboard در **تنظیمات** > **نسخه‌های پشتیبان** راه‌اندازی کنید. [پشتیبان‌گیری](/docs/installation/backups) را ببینید.
- **پشتیبان‌گیری ارائه‌دهندهٔ ابری شما از حجم‌های پایدار**، مانند اسنپ‌شات‌های زمان‌بندی‌شده از دیسک‌های PostgreSQL و ClickHouse.
- **پشتیبان‌گیری CloudNativePG با اسنپ‌شات حجم**، وقتی PostgreSQL روی اپراتور CloudNativePG اجرا می‌شود. آن را در `values.yaml` روشن کنید و سپس تغییر را اعمال کنید:

```yaml title="values.yaml"
postgresOperator:
  cnpg:
    enabled: true
    backup:
      enabled: true
      schedule: "0 0 3 * * *"
```

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```

با این زمان‌بندی، هر روز ساعت 03:00 از PostgreSQL پشتیبان گرفته می‌شود. CloudNativePG اسنپ‌شات‌های قدیمی حجم را پاک نمی‌کند، پس آن‌هایی را که دیگر لازم ندارید خودتان پاک کنید. [بازیابی از فاجعه](/docs/installation/disaster-recovery) می‌گوید هر روش ممکن است چقدر داده از دست بدهد و چگونه یک بازیابی را تمرین کنید.

### به OneUptime از نسخه‌های پشتیبانتان خبر دهید

OneUptime نمی‌تواند اسنپ‌شات‌های شما را ببیند، مگر آنکه به آن خبر دهند. ابزار پشتیبان‌گیری‌تان را طوری تنظیم کنید که هر بار پشتیبان‌گیری‌ای تمام می‌شود این فرمان را اجرا کند، و برای پشتیبان‌گیری‌ای که ناموفق ماند `failed` را به‌جای `succeeded` بگذارد:

```bash
kubectl exec deploy/my-oneuptime-app -- oneuptime backup-check-in succeeded
```

این فرمان در پاد برنامهٔ OneUptime اجرا می‌شود، که کلید خوشه را در خود دارد، و به OneUptime می‌گوید که همان لحظه یک پشتیبان‌گیری تمام شد. آن را هر جا که `kubectl` به خوشهٔ شما می‌رسد اجرا کنید.

این فرمان می‌تواند اندازهٔ پشتیبان را هم، با `--size-bytes`، و زمان پایانش را، با `--finished-at`، بگوید، مانند `--finished-at 2026-12-04T03:00:00Z`. بدون `--finished-at`، OneUptime زمان اجرای فرمان را در نظر می‌گیرد.

آن‌گاه بخش نسخه‌های پشتیبان در صفحهٔ **راه‌اندازی سرور** در Admin Dashboard نشان می‌دهد آخرین پشتیبان‌گیری کی تمام شد. اگر آخرین آن‌ها ناموفق بوده باشد این را می‌گوید، و اگر 7 روز هیچ‌کدام تمام نشده باشد، نسخه‌های پشتیبانتان را قدیمی نشان می‌دهد.

با روشن بودن پشتیبان‌گیری‌های CloudNativePG، چارت خودش از طرف شما به OneUptime خبر می‌دهد: هر ساعت یک CronJob کوچک گزارش می‌دهد که تازه‌ترین آن‌ها چطور پیش رفت. برای خاموش کردن این کار، `postgresOperator.cnpg.backup.reportToOneUptime.enabled: false` را تنظیم کنید.

با Velero، یک hook پس از پشتیبان‌گیری به Schedule خود اضافه کنید. Velero آن را در پاد app در OneUptime، که کلید خوشه را دارد، پس از پشتیبان‌گیری از همان پاد اجرا می‌کند. این hook به OneUptime می‌گوید که یک پشتیبان‌گیری انجام شد، اما نه اینکه همهٔ بخش‌هایش درست کار کرد:

```yaml title="velero-schedule.yaml"
apiVersion: velero.io/v1
kind: Schedule
metadata:
  name: oneuptime
  namespace: velero
spec:
  schedule: "0 3 * * *"
  template:
    includedNamespaces:
      - default # OneUptime's namespace
    hooks:
      resources:
        - name: tell-oneuptime
          labelSelector:
            matchLabels:
              app: my-oneuptime-app
          post:
            - exec:
                container: my-oneuptime-app
                command:
                  - /usr/local/bin/oneuptime
                  - backup-check-in
                  - succeeded
                onError: Continue
```

با هر ابزار دیگری، اسکریپتی را که پشتیبان‌گیری‌هایتان را اجرا می‌کند با این فرمان به پایان ببرید، تا پشتیبان‌گیری ناموفق هم همین را بگوید:

```bash
if <your backup command>; then outcome=succeeded; else outcome=failed; fi
kubectl exec deploy/my-oneuptime-app -- oneuptime backup-check-in "$outcome"
```

اگر پشتیبان‌گیری‌هایتان نمی‌توانند این فرمان را اجرا کنند، به‌جای آن در مورد نسخه‌های پشتیبان روی **از این سرور پشتیبان گرفته می‌شود** کلیک کنید، و OneUptime حرف شما را می‌پذیرد.

## کلیدهایتان را نگه دارید

آنچه OneUptime رمزنگاری می‌کند فقط با همان `encryptionSecret` خواندنی است که با آن رمزنگاری شده است. `oneuptimeSecret` و `encryptionSecret` را خودتان در `values.yaml` تعیین کنید تا هیچ ارتقایی آن‌ها را عوض نکند، و نسخه‌ای از آن‌ها را کنار نسخه‌های پشتیبانتان، بیرون از خوشه، نگه دارید:

```yaml title="values.yaml"
oneuptimeSecret: <random string>
encryptionSecret: <random string>
```

## OneUptime را از بیرون زیر نظر بگیرید

OneUptime وقتی ایمیل، پراب‌ها یا پایگاه‌های داده‌اش از کار بیفتند به مدیران ارشدش خبر می‌دهد، اما این خبر را از درون می‌دهد. وقتی خوشه، PostgreSQL، Valkey یا پادهای کارگر متوقف شوند، هیچ چیز در درون آن نمی‌تواند به کسی خبر دهد. پس آن را از جای دیگری هم زیر نظر بگیرید: از OneUptime Cloud، از یک OneUptime دوم، یا از هر سرویس پایش آپ‌تایم.

یک ضربان بفرستید: درخواستی که OneUptime تا وقتی سالم است هر دقیقه می‌فرستد، یعنی تا وقتی PostgreSQL، ClickHouse و Valkey پاسخ می‌دهند و سروری کارهای پس‌زمینه‌اش را برمی‌دارد. در OneUptime Cloud یا OneUptime دیگری، [یک مانیتور درخواست ورودی بسازید](/docs/monitor/incoming-request-monitor#ساخت-مانیتور-درخواست-ورودی) که وقتی درخواستی نرسد آفلاین شود، مانند [هشدار وقتی پینگ‌ها قطع می‌شوند](/docs/monitor/incoming-request-monitor#اگر-۱۰-دقیقه-ضربان-قلبی-نرسید-آفلاین-علامت-بزن-یک-کلید-مرد-مرده). نشانی ضربان آن را در `values.yaml` بگذارید، سپس تغییر را اعمال کنید:

```yaml title="values.yaml"
selfMonitoring:
  heartbeatUrl: https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
```

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```

هر درخواست یک POST است که نسخهٔ OneUptime را می‌فرستد و هیچ چیز دیگری را. بالای **سلامت OneUptime** در داشبورد مدیریت نشان می‌دهد آخرین درخواست کی فرستاده شد و آن نشانی چه پاسخی داد.

اگر پروژهٔ مانیتور [در هر درخواست راز را الزامی کند](/docs/monitor/incoming-request-monitor#الزامی-کردن-راز-در-هر-درخواست)، یا سرویس دیگری توکن bearer بخواهد، آن راز را هم تنظیم کنید. از آن پس هر درخواست آن را به شکل `Authorization: Bearer` همراه دارد، و به هیچ نشانی دیگری فرستاده نمی‌شود:

```yaml title="values.yaml"
selfMonitoring:
  heartbeatUrl: https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
  heartbeatSecret: YOUR_SECRET
```

بدون راز، یا با رازی نادرست، چنین پروژه‌ای پاسخ `401` می‌دهد، و **سلامت OneUptime** آن را نشان می‌دهد.

این URL کلید مانیتور را در خود دارد، پس چارت آن را، مانند راز، در یک Secret نگه می‌دارد، و پادهای OneUptime هر دو را از آنجا می‌خوانند. برای استفاده از یک Secret خودتان به‌جای آن، URL را زیر کلید `heartbeatUrl` و راز را، اگر هست، زیر `heartbeatSecret` در آن بگذارید. سپس فقط نام آن Secret را بنویسید:

```yaml title="values.yaml"
selfMonitoring:
  existingSecret:
    name: oneuptime-heartbeat
```

هدف یک مانیتور HTTP را هم `https://<host>/status/health` بگذارید. تا وقتی در **سلامت OneUptime** چیزی به رفع نیاز ندارد `200` پاسخ می‌دهد، و تا وقتی چیزی نیاز دارد، یا OneUptime نمی‌تواند تشخیص دهد، `503`. به ورود نیازی ندارد، پس چیزی بیش از `ok`، `degraded` یا `unknown` نمی‌گوید. `/status/database`، `/status/global-cache` و `/status/analytics-database` تا وقتی PostgreSQL، Valkey و ClickHouse پاسخ می‌دهند `200` پاسخ می‌دهند.

## عیب‌یابی

با [`diagnose.sh`](#نصب-خود-را-بررسی-کنید) شروع کنید، روی رایانه‌ای که `kubectl` آن به خوشه می‌رسد. این اسکریپت پادها، پایگاه‌های داده، حجم‌ها، ingress و نشانی‌ای را که افراد باز می‌کنند بررسی می‌کند، سپس مشکلاتی را که OneUptime دربارهٔ خودش گزارش می‌دهد چاپ می‌کند، هر کدام با راه‌حلش و پیوندی به راهنمای آن:

```bash
bash diagnose.sh
```

داشبورد مدیریت همین یافته‌ها را بالای **سلامت OneUptime** فهرست می‌کند، و [سلامت OneUptime](/docs/self-hosted/oneuptime-health) هر کدام را همراه با فرمان‌هایی که آن را تأیید و برطرف می‌کنند توضیح می‌دهد. `helm test my-oneuptime --logs` آن‌ها را از درون خوشه از OneUptime می‌پرسد، بی‌آنکه لازم باشد چیزی دانلود کنید.

برای اینکه خطاهایی را هم ببینید که هر یک از پادهای OneUptime در یک ساعت گذشته در لاگ نوشته است، هر خط با پاد و زمانش، `--logs` را اضافه کنید. `--since` دورتر را می‌خواند، و `--component` پادهای یک مؤلفه را می‌خواند، مانند پادهای nginx:

```bash
bash diagnose.sh --logs
bash diagnose.sh --logs --since 6h --component nginx
```

هر رونوشت و هر کانتینر را می‌خواند، کانتینرهای init را هم، و برای کانتینری که دوباره راه‌اندازی شده است، اجرای پیش از راه‌اندازی دوباره را، که لاگش می‌گوید چرا متوقف شد. هر مؤلفه ۱۰ خطای آخرش را نشان می‌دهد و اینکه روی هم چند خطا بود. بدون اسکریپت، `kubectl` همان لاگ‌ها را می‌خواند، چون هر پاد OneUptime برچسب `appname=oneuptime` را دارد:

```bash
kubectl logs -l appname=oneuptime --all-containers --prefix --timestamps --since=1h --tail=-1 --ignore-errors | grep -iwE 'error|fatal|exception|panic|failed|unhandled'
```

وقتی پادها را با برچسب انتخاب می‌کنید، `kubectl logs` فقط ۱۰ خط آخر هر لاگ را می‌خواند، مگر اینکه `--tail=-1` چیز دیگری بگوید، و در نخستین پادی که هنوز در حال راه‌اندازی است متوقف می‌شود، مگر اینکه `--ignore-errors` چیز دیگری بگوید.

### آنچه چارت دربارهٔ آن هشدار می‌دهد

فرمان‌های `helm install` و `helm upgrade` با هشدارهای چارت دربارهٔ مقادیر شما تمام می‌شوند: ایمیل ورودی‌ای که رد می‌شود، تنظیماتی که دیگر به کش نمی‌رسند، راه ورود دومی که کنترلر ingress شما را دور می‌زند، مقیاس‌دهی خودکاری که نمی‌تواند کار کند، و موارد دیگر. این هشدارها در لاگ CI از دید بیرون می‌روند، و Argo CD و Flux هرگز آن‌ها را نشان نمی‌دهند. چارت آن‌ها را در ConfigMap `<release>-chart-findings` هم رندر می‌کند، که پادهای برنامه آن را مانت می‌کنند: **سلامت OneUptime** هر هشدار را با راه‌حلش فهرست می‌کند، و `diagnose.sh` آن‌ها را پیش از هر چیز دیگری چاپ می‌کند.

```bash
kubectl get configmap my-oneuptime-chart-findings -o yaml
```

مقداری را که هر هشدار نام می‌برد در مقادیر Helm خود تغییر دهید و `helm upgrade` را اجرا کنید، یا اپلیکیشن را در Argo CD همگام‌سازی کنید: هشدار وقتی از میان می‌رود که چارت بدون آن رندر شود. وقتی **سلامت OneUptime** می‌گوید نتوانست آن‌ها را بخواند، `helm upgrade` یا همگام‌سازی را دوباره اجرا کنید، تا چارت ConfigMap را دوباره بنویسد.

### پادها آماده نیستند

```bash
kubectl get pods
kubectl describe pod <pod>
kubectl logs <pod> --previous --tail=200
```

- **Pending:** هیچ گره‌ای CPU یا حافظه‌ای را که پاد درخواست می‌کند ندارد، یا درخواست حجم آن به حجمی متصل نشده است. `kubectl describe pod` می‌گوید کدام‌یک.
- **Running، اما آماده نیست:** هنگام راه‌اندازی، هر پاد برنامه، کارگرها، نویسنده تله‌متری و دریافت صبر می‌کند تا PostgreSQL پاسخ دهد، پس Kubernetes آن را دوباره راه‌اندازی نمی‌کند. لاگ آن می‌گوید چرا منتظر است، مانند رمز عبوری که پایگاه داده نمی‌پذیرد. آنچه را خط لاگ نام می‌برد در مقادیر Helm خود درست کنید، سپس `helm upgrade` را اجرا کنید. هیچ پادی منتظر ClickHouse یا Valkey نمی‌ماند: وقتی یکی از آن‌ها پاسخ نمی‌دهد، لاگ پاد و **OneUptime Health** این را می‌گویند. پس از یک ارتقا، پادهای تازه منتظر مهاجرت‌های نسخهٔ تازه هم می‌مانند: [Job مهاجرت ناموفق شد](#job-مهاجرت-ناموفق-شد) را ببینید.
- **CrashLoopBackOff:** لاگ اجرای پیش از آخرین راه‌اندازی دوباره می‌گوید چرا متوقف شد، و `diagnose.sh` کانتینر را نام می‌برد، همراه با اینکه آخرین اجرای آن چگونه تمام شد و نخستین خط خطای لاگ آن اجرا. `OOMKilled` در `kubectl describe pod` یعنی به حافظهٔ بیشتری نیاز دارد: `resources.limits.memory` را در بخش آن در مقادیر Helm خود بالا ببرید، سپس `helm upgrade` را اجرا کنید.
- **ImagePullBackOff:** خوشه نمی‌تواند ایمیج را بگیرد. بررسی کنید که گره‌های آن به رجیستری برسند.

آنچه پادهای برنامه منتظرش هستند، در لاگ آن‌ها:

```bash
kubectl logs deployment/my-oneuptime-app | grep "Waiting for"
```

### Job مهاجرت ناموفق شد

با پیش‌فرض چارت، `migrate.hook: false`، فرمان `helm upgrade` بی‌درنگ برمی‌گردد: Job مهاجرت، مهاجرت‌های پایگاه دادهٔ نسخهٔ تازه را در پس‌زمینه اعمال می‌کند، و پادهای تازه، بی‌آنکه آماده باشند، منتظر آن‌ها می‌مانند، در حالی که پادهای قدیمی به سرویس‌دهی ادامه می‌دهند. با `migrate.hook: true`، `helm upgrade` منتظر Job می‌ماند، و اگر Job ناموفق شود، خودش هم ناموفق می‌شود. وقتی Job ناموفق شده باشد، همراه با انتهای لاگش، یا بیش از ۱۵ دقیقه اجرا شده باشد، `diagnose.sh` آن را می‌گوید. لاگ Job را بخوانید:

```bash
kubectl get jobs -l app=my-oneuptime-migrate
kubectl logs -l app=my-oneuptime-migrate --prefix --tail=-1
```

آنچه را لاگ نام می‌برد درست کنید، سپس مهاجرت‌ها را دوباره اجرا کنید، همان‌طور که [مهاجرت‌ها را دوباره اجرا کنید](/docs/installation/upgrading#مهاجرتها-را-دوباره-اجرا-کنید) نشان می‌دهد.

### نشانی باز نمی‌شود، یا گواهی آن مورد اعتماد نیست

اسکریپت `diagnose.sh` به نشانی‌ای که افراد باز می‌کنند، از درون خوشه و از رایانهٔ شما، درخواست می‌فرستد و می‌گوید چه یافت. سپس به آنچه جلوی OneUptime قرار دارد نگاه کنید:

```bash
kubectl get ingress,service
kubectl describe certificate -A
```

با کنترلر ingress خودتان (`ingress.enabled`)، بررسی کنید که Ingress یک نشانی داشته باشد و میزبان آن همان `host` شما باشد. با cert-manager، `kubectl describe certificate` می‌گوید چرا گواهی صادر یا تمدید نشد. [HTTPS را روشن کنید](/docs/installation/self-hosting-guide#https-را-روشن-کنید) هر روش را شرح می‌دهد.

### یک حجم پر شده است

```bash
kubectl get pvc
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- df -h /var/lib/postgresql/data
kubectl exec my-oneuptime-clickhouse-shard0-0 -c clickhouse -- df -h /var/lib/clickhouse
```

اندازهٔ حجم را در مقادیر Helm خود بالا ببرید، `postgresql.primary.persistence.size` یا `clickhouse.persistence.size`، سپس `helm upgrade` را اجرا کنید: وقتی کلاس ذخیره‌سازی آن اجازه دهد، چارت درخواست حجم را درجا بزرگ‌تر می‌کند. پاک‌سازی خودکار، در صفحهٔ **ClickHouse** در سلامت OneUptime، نمی‌گذارد دیسک ClickHouse پر شود.

### کارهای پس‌زمینه اجرا نمی‌شوند

پادهای `app` کارهای پس‌زمینه را اجرا می‌کنند، مگر اینکه `worker.enabled` آن‌ها را به پادهای `my-oneuptime-worker` ببرد. تا وقتی هیچ پادی کارهای یک صف را برنمی‌دارد، فراخوانی‌ها و اعلان‌ها منتظر می‌مانند:

```bash
kubectl get pods -l app=my-oneuptime-worker
kubectl logs deploy/my-oneuptime-worker --tail=200
```

[وقتی هیچ سروری صف‌ها را پردازش نمی‌کند](/docs/self-hosted/architecture#وقتی-هیچ-سروری-صفها-را-پردازش-نمیکند) می‌گوید چگونه کاری کنید که کارها دوباره برداشته شوند.

### به‌روزرسانی‌های زنده به مرورگر نمی‌رسند

صفحه‌ها خودبه‌خود از راه یک WebSocket به `/realtime/socket` به‌روز می‌شوند، یا با long-polling، جایی که WebSocket نمی‌تواند باز شود. درگاه چارت هر دو را به برنامه می‌رساند، و درخواست‌های long-polling هر صفحه را روی یک پاد برنامه نگه می‌دارد. پشت کنترلر ingress خودتان، بررسی کنید که:

- منبع Ingress به درگاه اشاره کند، که پیش‌فرض آن است مگر اینکه `ingress.serviceName` را تنظیم کنید؛
- کنترلر سرآیندهای `Upgrade` و `Connection` را منتقل کند: ingress-nginx و Traefik به‌طور پیش‌فرض این کار را می‌کنند؛
- کنترلر یک اتصال را بیش از یک دقیقه باز نگه دارد. با `ingress.className: nginx` چارت مهلت‌های ۳۰۰ ثانیه‌ای تنظیم می‌کند. برای کنترلری دیگر، مهلت‌های خواندن و ارسال آن را در `ingress.annotations` بیشتر از ۶۰ ثانیه تنظیم کنید، سپس `helm upgrade` را اجرا کنید.

بالای **سلامت OneUptime** به‌روزرسانی‌های زنده را از مرورگر شما می‌آزماید، و می‌گوید چه چیزی جلوی آن‌ها را گرفت.

## گام‌های بعدی

:::cards
- [راهنمای خودمیزبانی](/docs/installation/self-hosting-guide): از یک خوشهٔ خالی تا سروری که شما را فرا می‌خواند.
- [ارتقا](/docs/installation/upgrading): پیش از هر ارتقا پشتیبان بگیرید.
- [پشتیبان‌گیری](/docs/installation/backups): پشتیبان‌گیری زمان‌بندی‌شدهٔ نسخه سازمانی.
- [انتقال OneUptime](/docs/installation/move): از Docker Compose یا خوشه‌ای دیگر، همراه با داده‌ها و کلیدهایتان.
:::
