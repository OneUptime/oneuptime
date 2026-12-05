# Kubernetes و Helm

OneUptime را با چارت Helm روی خوشهٔ Kubernetes خودتان اجرا کنید. این صفحه را خود سرور OneUptime شما ارائه می‌دهد، پس بدون دسترسی به اینترنت هم باز می‌شود و چارتِ همان نسخه‌ای را توضیح می‌دهد که اجرا می‌کنید. هر مقداری که چارت می‌پذیرد در مستندات خود چارت، در [Artifact Hub](https://artifacthub.io/packages/helm/oneuptime/oneuptime)، آمده است.

:::cards
- [چارت را نصب کنید](#چارت-را-نصب-کنید): یک فایل مقادیر و دو فرمان.
- [از داده‌هایتان پشتیبان بگیرید](#از-دادههایتان-پشتیبان-بگیرید): PostgreSQL و ClickHouse، در فضای ذخیره‌سازی بیرون از خوشه.
- [کلیدهایتان را نگه دارید](#کلیدهایتان-را-نگه-دارید): آنچه نسخه‌های پشتیبان بدون آن خواندنی نیستند.
- [OneUptime را از بیرون زیر نظر بگیرید](#oneuptime-را-از-بیرون-زیر-نظر-بگیرید): از جای دیگری بفهمید کی از کار می‌افتد.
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

برای بررسی آن از درون خوشه، `helm test my-oneuptime --logs` را اجرا کنید. این فرمان از OneUptime می‌پرسد چه مشکلی دارد، مثلاً پایگاه داده‌ای که به آن دسترسی ندارد یا مهاجرتی که شکست خورده، و هر مشکل را با راه‌حلش چاپ می‌کند. گام‌های راه‌اندازی که یک سرور تازه هنوز انجام نداده، مثل ایمیل و HTTPS، فهرست می‌شوند و باعث شکست آزمون نمی‌شوند.

### حساب مدیر را بسازید

نخستین حساب روی یک سرور تازه مدیر اصلی آن می‌شود، و فقط پیوند ثبت‌نامی که توکن راه‌اندازی سرور را دارد می‌تواند آن را بسازد. چارت توکن را در Secret به نام `my-oneuptime-secrets` نگه می‌دارد، و `helm install` فرمانی را چاپ می‌کند که پیوند را چاپ می‌کند:

```bash
echo "http://oneuptime.example.com/accounts/register?setup=$(kubectl get secret my-oneuptime-secrets -o jsonpath='{.data.setup-token}' | base64 -d)"
```

برای اینکه OneUptime هنگام شروع، بدون مرورگر، حساب را بسازد، گذرواژهٔ آن را در یک Secret بگذارید و نام آن را در `values.yaml` بیاورید:

```bash
kubectl create secret generic oneuptime-first-admin --from-literal=password='<15 to 100 characters>'
```

```yaml title="values.yaml"
firstAdmin:
  email: you@example.com
  existingSecret:
    name: oneuptime-first-admin
```

وقتی سرور حسابی داشت، هیچ‌کدام دیگر به کار نمی‌روند و می‌توانید آن Secret را پاک کنید. برای اینکه ثبت‌نام از همان شروع اول خاموش باشد، تا فقط کسانی که به یک پروژه دعوت شده‌اند بتوانند حساب بسازند، `disableSignup: true` را هم تنظیم کنید. OneUptime آن را یک بار می‌خواند، تا وقتی سرور تازه است: از آن پس **اجازه ثبت‌نام** در **تنظیمات > احراز هویت** در Admin Dashboard تصمیم می‌گیرد.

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

### به OneUptime از نسخه‌های پشتیبانتان خبر دهید

OneUptime cannot see your snapshots unless they tell it. Have your backup tool run this command each time a backup finishes, with `failed` in place of `succeeded` for one that failed:

```bash
kubectl exec deploy/my-oneuptime-app -- node scripts/backup-check-in.js succeeded
```

The command runs in the OneUptime app pod, which holds the cluster key, and tells OneUptime that a backup finished just then. Run it wherever `kubectl` reaches your cluster.

The command can also say how big the backup was, with `--size-bytes`, and when it finished, with `--finished-at`, such as `--finished-at 2026-12-04T03:00:00Z`. Without `--finished-at`, OneUptime takes the time the command runs.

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
                  - node
                  - /usr/src/app/scripts/backup-check-in.js
                  - succeeded
                onError: Continue
```

With any other tool, end the script that runs your backups with the command, so that a failed backup says so too:

```bash
if <your backup command>; then outcome=succeeded; else outcome=failed; fi
kubectl exec deploy/my-oneuptime-app -- node scripts/backup-check-in.js "$outcome"
```

If your backups cannot run the command, click **This server is backed up** on the Backups item instead, and OneUptime takes your word for it.

## کلیدهایتان را نگه دارید

آنچه OneUptime رمزنگاری می‌کند فقط با همان `encryptionSecret` خواندنی است که با آن رمزنگاری شده است. `oneuptimeSecret` و `encryptionSecret` را خودتان در `values.yaml` تعیین کنید تا هیچ ارتقایی آن‌ها را عوض نکند، و نسخه‌ای از آن‌ها را کنار نسخه‌های پشتیبانتان، بیرون از خوشه، نگه دارید:

```yaml title="values.yaml"
oneuptimeSecret: <random string>
encryptionSecret: <random string>
```

## OneUptime را از بیرون زیر نظر بگیرید

OneUptime وقتی ایمیل، پراب‌ها یا پایگاه‌های داده‌اش از کار بیفتند به مدیران اصلی‌اش خبر می‌دهد، اما این خبر را از درون می‌دهد. وقتی خوشه، PostgreSQL، Valkey یا پادهای worker از کار بیفتند، هیچ چیز در درون آن نمی‌تواند به کسی خبر دهد. پس آن را از جای دیگری هم زیر نظر بگیرید: از OneUptime Cloud، از یک OneUptime دوم، یا از هر سرویس پایش دسترس‌پذیری.

یک heartbeat بفرستید: درخواستی که OneUptime تا وقتی سالم است هر دقیقه می‌فرستد، یعنی تا وقتی PostgreSQL، ClickHouse و Valkey پاسخ می‌دهند و یک سرور کارهای پس‌زمینهٔ آن را برمی‌دارد. در OneUptime Cloud یا یک OneUptime دیگر، [یک مانیتور درخواست ورودی بسازید](/docs/monitor/incoming-request-monitor#ساخت-مانیتور-درخواست-ورودی) که وقتی هیچ درخواستی نمی‌رسد آفلاین شود، مانند [هشدار وقتی پینگ‌ها قطع می‌شوند](/docs/monitor/incoming-request-monitor#اگر-۱۰-دقیقه-ضربان-قلبی-نرسید-آفلاین-علامت-بزن-یک-کلید-مرد-مرده). نشانی heartbeat آن را در `values.yaml` بگذارید و سپس تغییر را اعمال کنید:

```yaml title="values.yaml"
selfMonitoring:
  heartbeatUrl: https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
```

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```

هر درخواست یک POST از نسخهٔ OneUptime است و چیز دیگری نیست. بالای **سلامت OneUptime** در Admin Dashboard نشان می‌دهد آخرین درخواست کی فرستاده شد و نشانی چه پاسخی داد.

یک مانیتور HTTP را هم به `https://<host>/status/health` نشانه بگیرید. این نشانی تا وقتی چیزی در **سلامت OneUptime** نیاز به رفع ندارد `200` پاسخ می‌دهد، و تا وقتی چیزی نیاز دارد، یا تا وقتی OneUptime نمی‌تواند بگوید، `503`. به ورود نیازی ندارد، پس بیش از `ok`، `degraded` یا `unknown` نمی‌گوید. `/status/database`، `/status/global-cache` و `/status/analytics-database` تا وقتی PostgreSQL، Valkey و ClickHouse پاسخ می‌دهند `200` پاسخ می‌دهند.

## گام‌های بعدی

:::cards
- [راهنمای خودمیزبانی](/docs/installation/self-hosting-guide): از یک خوشهٔ خالی تا سروری که شما را فرا می‌خواند.
- [ارتقا](/docs/installation/upgrading): پیش از هر ارتقا پشتیبان بگیرید.
- [پشتیبان‌گیری](/docs/installation/backups): پشتیبان‌گیری زمان‌بندی‌شدهٔ نسخه سازمانی.
:::
