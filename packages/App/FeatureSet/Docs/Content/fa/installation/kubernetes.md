# Kubernetes و Helm

OneUptime را با چارت Helm روی خوشهٔ Kubernetes خودتان اجرا کنید. این صفحه را خود سرور OneUptime شما ارائه می‌دهد، پس بدون دسترسی به اینترنت هم باز می‌شود و چارتِ همان نسخه‌ای را توضیح می‌دهد که اجرا می‌کنید. هر مقداری که چارت می‌پذیرد در مستندات خود چارت، در [Artifact Hub](https://artifacthub.io/packages/helm/oneuptime/oneuptime)، آمده است.

:::cards
- [چارت را نصب کنید](#چارت-را-نصب-کنید): یک فایل مقادیر و دو فرمان.
- [از داده‌هایتان پشتیبان بگیرید](#از-دادههایتان-پشتیبان-بگیرید): PostgreSQL و ClickHouse، در فضای ذخیره‌سازی بیرون از خوشه.
- [کلیدهایتان را نگه دارید](#کلیدهایتان-را-نگه-دارید): آنچه نسخه‌های پشتیبان بدون آن خواندنی نیستند.
- [OneUptime را از بیرون زیر نظر بگیرید](#oneuptime-را-از-بیرون-زیر-نظر-بگیرید): وقتی از کار می‌افتد، از جای دیگری باخبر شوید.
:::

## چارت را نصب کنید

یک `values.yaml` با نام دامنه یا نشانی IP که دیگران به کار خواهند برد بسازید، بدون `http://`:

```yaml title="values.yaml"
host: oneuptime.example.com
```

سپس چارت را نصب کنید:

```bash
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install my-oneuptime oneuptime/oneuptime -f values.yaml
```

**درست کار کرده وقتی** `kubectl get pods` هر پاد را `Running` نشان دهد و آن نشانی OneUptime را باز کند. [راهنمای خودمیزبانی](/docs/installation/self-hosting-guide) از همین جا ادامه می‌دهد: HTTPS، حساب مدیر، و ایمیل، پیامک و تماس.

برای بررسی آن از درون خوشه، `helm test my-oneuptime --logs` را اجرا کنید. این فرمان از OneUptime می‌پرسد چه مشکلی در خودش هست، مانند پایگاه داده‌ای که به آن نمی‌رسد یا مهاجرتی که ناموفق شده است، و هر مشکل را با راه‌حلش چاپ می‌کند. گام‌های راه‌اندازی‌ای که روی یک سرور تازه هنوز مانده‌اند، مانند ایمیل و HTTPS، فهرست می‌شوند و آزمون را ناموفق نمی‌کنند.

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

با این زمان‌بندی، هر روز ساعت 03:00 از PostgreSQL پشتیبان گرفته می‌شود. CloudNativePG اسنپ‌شات‌های قدیمی حجم را پاک نمی‌کند، پس آن‌هایی را که دیگر لازم ندارید خودتان پاک کنید.

OneUptime پشتیبان‌هایی را که بیرون از آن گرفته می‌شوند نمی‌بیند. وقتی پشتیبان‌گیری شما راه افتاد، در صفحهٔ **راه‌اندازی سرور** در داشبورد مدیریت، روی **از این سرور پشتیبان گرفته می‌شود** در بخش پشتیبان‌گیری کلیک کنید. [بازیابی از فاجعه](/docs/installation/disaster-recovery) می‌گوید هر یک از این روش‌ها چقدر داده ممکن است از دست بدهد، و بازیابی را چگونه تمرین کنید.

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

هدف یک مانیتور HTTP را هم `https://<host>/status/health` بگذارید. تا وقتی در **سلامت OneUptime** چیزی به رفع نیاز ندارد `200` پاسخ می‌دهد، و تا وقتی چیزی نیاز دارد، یا OneUptime نمی‌تواند تشخیص دهد، `503`. به ورود نیازی ندارد، پس چیزی بیش از `ok`، `degraded` یا `unknown` نمی‌گوید. `/status/database`، `/status/global-cache` و `/status/analytics-database` تا وقتی PostgreSQL، Valkey و ClickHouse پاسخ می‌دهند `200` پاسخ می‌دهند.

## گام‌های بعدی

:::cards
- [راهنمای خودمیزبانی](/docs/installation/self-hosting-guide): از یک خوشهٔ خالی تا سروری که شما را فرا می‌خواند.
- [ارتقا](/docs/installation/upgrading): پیش از هر ارتقا پشتیبان بگیرید.
- [پشتیبان‌گیری](/docs/installation/backups): پشتیبان‌گیری زمان‌بندی‌شدهٔ نسخه سازمانی.
- [انتقال OneUptime](/docs/installation/move): از Docker Compose یا خوشه‌ای دیگر، همراه با داده‌ها و کلیدهایتان.
:::
