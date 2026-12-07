# دیسک ClickHouse

ClickHouse همه تله‌متری یک سرور را نگه می‌دارد: لاگ‌ها، متریک‌ها، ترِیس‌ها، استثناها و پروفایل‌هایش. وقتی یکی از دیسک‌هایش پر شود، ClickHouse دیگر تله‌متری ذخیره نمی‌کند. OneUptime هر پنج دقیقه همه دیسک‌های ClickHouse را بررسی می‌کند، و پیش از آنکه یکی پر شود به مدیران ارشد خبر می‌دهد.

:::cards
- [آنچه به شما اطلاع داده می‌شود](#آنچه-به-شما-اطلاع-داده-میشود): یک ایمیل، سپس یک اعلان قطعی.
- [چه وقت پر می‌شود](#چه-وقت-پر-میشود): پیش‌بینی، و ۳۰ روز گذشته هر دیسک.
- [اعلان را تغییر دهید یا خاموش کنید](#اعلان-را-تغییر-دهید-یا-خاموش-کنید): یک کلید روشن/خاموش در صفحه ClickHouse.
- [به ClickHouse جای بیشتری بدهید](#به-clickhouse-جای-بیشتری-بدهید): دیسکی بزرگ‌تر، یا تله‌متری کمتر.
- [پاک‌سازی خودکار](#پاکسازی-خودکار): قدیمی‌ترین تله‌متری را حذف کنید تا جا باز شود.
- [آن‌ها را از پیکربندی‌تان تنظیم کنید](#آنها-را-از-پیکربندیتان-تنظیم-کنید): مقادیر Helm یا `config.env`، برای یک سرور تازه.
- [وقتی ClickHouse تله‌متری را رد می‌کند](#وقتی-clickhouse-تلهمتری-را-رد-میکند): جدول‌های فقط‌خواندنی، و Keeper.
- [تله‌متری فراتر از دوره نگهداری](#تلهمتری-فراتر-از-دوره-نگهداری): آنچه ClickHouse باید حذف می‌کرد، و چگونه فضایش را آزاد کنید.
:::

## آنچه به شما اطلاع داده می‌شود

پرترین دیسک ملاک است: در یک خوشه، یعنی پرترین دیسک در میان همه شاردها و رونوشت‌ها. دیسکی هم که پیش‌بینی می‌شود ظرف ۱۴ روز پر شود ملاک است، هر قدر هم پر باشد: [چه وقت پر می‌شود](#چه-وقت-پر-میشود) را ببینید.

| میزان استفاده از دیسک | چه اتفاقی می‌افتد |
| --- | --- |
| ۸۰٪، آستانه اعلان | در **سلامت OneUptime ← ظرفیت**، **دیسک ClickHouse** نزدیک سقفش نشان داده می‌شود، همراه با تنظیمی که به آن جای بیشتری می‌دهد. هر مدیر ارشد یک ایمیل دریافت می‌کند. |
| پیش‌بینی پر شدن ظرف ۱۴ روز | همان چیزی که در آستانه رخ می‌دهد. ایمیل می‌گوید دیسک کی پر می‌شود. |
| پیش‌بینی پر شدن ظرف ۳ روز | هر مدیر ارشد ایمیل دوم را با علامت بحرانی دریافت می‌کند. |
| 90% | Every master admin gets the second email, marked critical, and an outage notification by push and SMS, through the channels chosen under **Settings > Notifications > Emails** in the Admin Dashboard. |
| ۵ واحد درصد زیر آستانه (۷۵٪) | دوباره سالم. دفعه بعد که دیسک پر شود، دوباره به شما اطلاع داده می‌شود. |
| زیر ۸۵٪ پس از یک اعلان قطعی | یک اعلان قطعی می‌گوید دیسک دوباره جا دارد. |

هر ایمیل یک بار فرستاده می‌شود. اعلان قطعی‌ای که می‌گوید دیسک دوباره جا دارد ظرف ۵ دقیقه فرستاده می‌شود، و هر اعلان قطعی دیگر حداکثر ساعتی یک بار.

این برای هر سروری روشن است، چه تازه و چه ارتقایافته. سروری که از نسخه‌ای ارتقا یابد که در آن خاموش بود، روشنش می‌کند: [ارتقا](/docs/installation/upgrading#تغییرات-دیگر-در-18) را ببینید.

## چه وقت پر می‌شود

OneUptime زمان پر شدن هر دیسک ClickHouse را از روی آنچه ClickHouse از پیش می‌داند پیش‌بینی می‌کند: اینکه یک روز تله‌متری، در هفت روز کامل گذشته، چقدر از دیسک را می‌گیرد، و هر روز از آن چه مدت می‌ماند تا دوره نگهداری‌اش آن را حذف کند. پس برای دیسکی که فقط تا اندازه‌ای که دوره نگهداری‌اش نگه می‌دارد پر می‌شود، پر شدنی پیش‌بینی نمی‌شود: تله‌متری‌ای که ۱۵ روز نگه داشته می‌شود، وقتی نخستین روزش حذف شد دیگر به مصرف دیسک اضافه نمی‌کند.

- **سلامت OneUptime ← ظرفیت** و **سلامت OneUptime → ClickHouse** وضعیت ۳۰ روز گذشته هر دیسک را نشان می‌دهند و می‌گویند کی پر می‌شود، مانند «با روزی ۴۰ GB، حدود ۵ روز دیگر پر می‌شود»، یا دوره نگهداری‌اش آن را در چه اندازه‌ای نگه می‌دارد، مانند «با دوره نگهداری‌اش، در حدود ۴۸۰ GB از ۵۰۰ GB ثابت می‌ماند».
- **OneUptime Health > Capacity**, under **Capacity plan**, says whether the disk has room for half again as much as its data settles at, and the size that does: with the `helm upgrade` that sets it on Kubernetes, or as the size to grow the server's disk to on Docker Compose.
- دیسکی که پیش‌بینی می‌شود ظرف ۱۴ روز پر شود، هر قدر هم پر باشد، نزدیک سقفش است: هر مدیر ارشد ایمیلی دریافت می‌کند که می‌گوید کی پر می‌شود، و سلامت OneUptime یک یافته **دیسک ClickHouse** با روز پر شدنش نشان می‌دهد. ظرف ۳ روز، ایمیل دوم را با علامت بحرانی دریافت می‌کنند، و یافته به چیزی تبدیل می‌شود که باید رفع شود. اعلان قطعی از راه اعلان پوش و پیامک همچنان در ۹۰٪ استفاده فرستاده می‌شود.
- یک سرور تازه می‌گوید هنوز سابقه کافی نیست: پیش‌بینی به سه روز تله‌متری روی دیسک نیاز دارد.
- جایی که بخش‌های داده ClickHouse خوانده نمی‌شوند، مانند گره‌ای که پاسخ نمی‌دهد، پیش‌بینی به‌جای آن نمونه‌برداری‌های خود دیسک را می‌خواند: میانه تغییرات روزبه‌روز آن در دو هفته گذشته.
- پیش‌بینی برای جدولی که تله‌متری‌ای را نگه می‌دارد که ClickHouse باید حذف می‌کرد، فرض می‌کند همه آن نگه داشته می‌شود، چون دوره نگهداری‌اش اعمال نمی‌شود: [تله‌متری فراتر از دوره نگهداری](#تلهمتری-فراتر-از-دوره-نگهداری) را ببینید.

OneUptime ساعتی یک بار از هر دیسک، و از هر سقف دیگر صفحه ظرفیت، یک نمونه‌برداری ثبت می‌کند و آن را ۴۰۰ روز نگه می‌دارد. کارگرها نمونه‌برداری‌های قدیمی‌تر را حذف می‌کنند.

برای اینکه به دیسکی که در حال پر شدن است جای بیشتری بدهید، روی Kubernetes مقدار `clickhouse.persistence.size` را (با اپراتور Altinity، `clickhouseOperator.altinity.persistence.size` را) افزایش دهید و `helm upgrade` را اجرا کنید. روی Docker Compose، دیسک سروری را که ClickHouse روی آن اجرا می‌شود بزرگ‌تر کنید. یا تله‌متری کمتری نگه دارید: [به ClickHouse جای بیشتری بدهید](#به-clickhouse-جای-بیشتری-بدهید) را ببینید.

## اعلان را تغییر دهید یا خاموش کنید

:::steps
### صفحه ClickHouse را باز کنید
در داشبورد مدیریت، **سلامت OneUptime** و سپس **ClickHouse** را باز کنید.

### سیاست ظرفیت را ویرایش کنید
**ویرایش سیاست ظرفیت** را انتخاب کنید. **اطلاع‌رسانی در ظرفیت بالا** را خاموش کنید، یا **آستانه اعلان (٪)** را تغییر دهید، سپس ذخیره کنید.
:::

- وقتی خاموش باشد، هیچ ایمیل و هیچ اعلان قطعی‌ای درباره دیسک ClickHouse فرستاده نمی‌شود. **سلامت OneUptime ← ظرفیت** همچنان نشان می‌دهد چقدر پر است.
- با آستانه‌ای بالاتر از ۹۰٪، ایمیل دوم و اعلان قطعی به‌جای آن در همان آستانه فرستاده می‌شوند.

## به ClickHouse جای بیشتری بدهید

| نصب | چه کاری انجام دهید |
| --- | --- |
| Kubernetes (Helm) | `clickhouse.persistence.size` را، یا با اپراتور Altinity `clickhouseOperator.altinity.persistence.size` را، افزایش دهید و `helm upgrade` را اجرا کنید. اگر کلاس ذخیره‌سازی ولوم اجازه دهد، چارت ولوم را درجا بزرگ‌تر می‌کند. |
| Docker Compose | دیسک سروری را که Docker Compose روی آن اجرا می‌شود بزرگ‌تر کنید. ClickHouse داده‌هایش را در ولوم `clickhouse`، روی همان دیسک، نگه می‌دارد. |
| هر نصبی | تله‌متری کمتری نگه دارید: دوره نگهداری آن را زیر **تنظیمات پروژه ← تله‌متری و APM ← نگهداری داده** کم کنید. [نگهداری داده](/docs/telemetry/data-retention) را ببینید. |

## پاک‌سازی خودکار

پاک‌سازی خودکار خاموش است، مگر اینکه آن را در صفحه ClickHouse روشن کنید.

وقتی روشن باشد، همین که یک دیسک به آستانه شروع پاک‌سازی برسد (۹۰٪ مگر اینکه تغییرش دهید)، OneUptime قدیمی‌ترین پارتیشن‌های تله‌متری را در سراسر خوشه برای همیشه حذف می‌کند، تا وقتی هر دیسک به هدف پاک‌سازی برگردد (۸۰٪ مگر اینکه تغییرش دهید). تله‌متری حذف‌شده را نمی‌توان برگرداند، مگر اینکه پشتیبان داشته باشید.

## آن‌ها را از پیکربندی‌تان تنظیم کنید

سروری که با Helm یا Docker Compose نصب شده می‌تواند از همان ابتدا با این تنظیمات شروع شود. آن‌ها را در مقادیر `clickhouseCapacity` چارت Helm، یا برای Docker Compose در `config.env` تعیین کنید:

```yaml
clickhouseCapacity:
  notifications:
    thresholdPercent: 75
  pruning:
    enabled: true
    thresholdPercent: 90
    targetPercent: 80
```

| مقدار Helm | `config.env` | چه می‌پذیرد |
| --- | --- | --- |
| `notifications.enabled` | `CLICKHOUSE_CAPACITY_NOTIFICATION_ENABLED` | `true` یا `false`. روشن، مگر با `false` |
| `notifications.thresholdPercent` | `CLICKHOUSE_CAPACITY_NOTIFICATION_THRESHOLD_PERCENT` | یک درصد صحیح از ۱ تا ۱۰۰. اگر تعیین نشود ۸۰ |
| `pruning.enabled` | `CLICKHOUSE_DATA_PRUNING_ENABLED` | `true` یا `false`. خاموش، مگر با `true` |
| `pruning.thresholdPercent` | `CLICKHOUSE_DATA_PRUNING_THRESHOLD_PERCENT` | یک درصد صحیح از ۱ تا ۱۰۰. اگر تعیین نشود ۹۰ |
| `pruning.targetPercent` | `CLICKHOUSE_DATA_PRUNING_TARGET_PERCENT` | یک درصد صحیح از ۱ تا ۱۰۰، کمتر از آستانه شروع. اگر تعیین نشود ۸۰ |

- آن‌ها فقط یک بار خوانده می‌شوند، وقتی سرور تازه است. از آن پس صفحه ClickHouse تنظیمات را نگه می‌دارد و تنظیمات جاری را نشان می‌دهد.
- مقداری که بعداً در پیکربندی تغییر کند اعمال نمی‌شود. آن را در صفحه تغییر دهید.
- هر مقدار همان‌طور بررسی می‌شود که صفحه بررسی‌اش می‌کند. مقداری که رد می‌شد، مانند هدفی بالاتر از آستانه شروع، کنار گذاشته می‌شود و لاگ سرور دلیلش را می‌گوید. بقیه همچنان تنظیم می‌شوند.
- برای نگه داشتن پیش‌فرض OneUptime، مقدار را خالی بگذارید.

## وقتی ClickHouse تله‌متری را رد می‌کند

هر جدول ClickHouse که OneUptime تله‌متری را در آن نگه می‌دارد تکثیرشده است و ClickHouse Keeper آن را هماهنگ می‌کند، روی یک سرور تنها هم. آنجا Keeper درون ClickHouse اجرا می‌شود و لاگش را روی دیسک ClickHouse نگه می‌دارد، پس دیسک پر می‌تواند Keeper را متوقف کند. جدولی که نشست Keeper آن از دست برود فقط‌خواندنی می‌شود، و ClickHouse هر درجی را در آن رد می‌کند، در حالی که خودش همچنان پاسخ می‌دهد. نمای کلی سلامت OneUptime، و `npm run doctor`، این را می‌گویند:

| یافته | چه معنایی دارد |
| --- | --- |
| **درج‌های ردشده ClickHouse** | در ۱۰ دقیقه گذشته ClickHouse تله‌متری را رد کرده است، و دلیلش را می‌گوید: `NOT_ENOUGH_SPACE` (دیسک پر)، `TABLE_IS_READ_ONLY`، `KEEPER_EXCEPTION` یا `NO_ZOOKEEPER` (Keeper)، `AUTHENTICATION_FAILED` (دیگر گذرواژه‌ای را که OneUptime برای ClickHouse دارد نمی‌پذیرد). آن تله‌متری ذخیره نشد. |
| **جدول‌های فقط‌خواندنی ClickHouse** | جدول‌هایی که ClickHouse فقط‌خواندنی نگه می‌دارد، با نامشان. |
| **ClickHouse Keeper** | ClickHouse به Keeper دسترسی ندارد. |
| **درج‌های توزیع‌شده ClickHouse** | تله‌متری‌ای که ClickHouse برای شاردهایش نگه داشته و نتوانسته برایشان بفرستد، همراه با نام جدول. |

بسته به نصب خود، دستورهای زیر را در `clickhouse-client` اجرا کنید و خطا را در لاگ ClickHouse بخوانید:

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
npm run logs --services=clickhouse
```
@tab Kubernetes
```bash
kubectl exec -it my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl logs my-oneuptime-clickhouse-shard0-0 -c clickhouse --tail=200
```

به‌جای `my-oneuptime` نام release خودتان را به کار ببرید. با اپراتور Altinity، `kubectl get pods` پادهای ClickHouse و Keeper آن را فهرست می‌کند.
:::

برای برگرداندن جدول‌های فقط‌خواندنی:

:::steps
### به ClickHouse جا بدهید
اگر دیسکی پر است، اول [به ClickHouse جای بیشتری بدهید](#به-clickhouse-جای-بیشتری-بدهید).

### Keeper را بررسی کنید
روی یک سرور تنها، Keeper خود ClickHouse است: خطای Keeper را در لاگ ClickHouse بخوانید. با اپراتور Altinity، پادهای `<release>-clickhouse-keeper` را بررسی کنید.

### جدول‌های فقط‌خواندنی را دوباره راه‌اندازی کنید
در `clickhouse-client` آن‌ها را فهرست کنید، سپس هر کدام را دوباره راه‌اندازی کنید:

```sql
SELECT database, table FROM system.replicas WHERE is_readonly;
SYSTEM RESTART REPLICA oneuptime.LogItemV3Local;
```

اگر ClickHouse بگوید فراداده یک جدول در Keeper از دست رفته است، به‌جای آن `SYSTEM RESTORE REPLICA` را روی آن جدول اجرا کنید.
:::

برای تله‌متری‌ای که برای شاردها نگه داشته شده است، بخوانید چرا نتوانسته است فرستاده شود:

```sql
SELECT database, table, error_count, data_files, last_exception FROM system.distribution_queue WHERE data_files > 0;
```

آنچه را `last_exception` نام می‌برد رفع کنید، مانند شاردی که از کار افتاده است، جدولی فقط‌خواندنی یا دیسکی پر. آن‌گاه ClickHouse فایل‌ها را خودش می‌فرستد؛ `SYSTEM FLUSH DISTRIBUTED` روی جدول، آن‌ها را بی‌درنگ می‌فرستد.

## تله‌متری فراتر از دوره نگهداری

ClickHouse تله‌متری فراتر از دوره نگهداری را در ادغام‌های پس‌زمینه‌اش حذف می‌کند: ردیف‌های یک روز با یک دوره نگهداری با هم حذف می‌شوند، در نخستین نیمه‌شب پس از پایان دوره نگهداری‌شان. ادغام‌ها روی دیسکی که تقریباً پر است اجرا نمی‌شوند، و یک جهش ناموفق می‌تواند آن‌ها را معطل نگه دارد. آن‌گاه تله‌متری می‌ماند، و دیسک سریع‌تر از آنچه تنظیمات نگهداری اجازه می‌دهد پر می‌شود.

وقتی ClickHouse هنوز تله‌متری‌ای را نگه می‌دارد که باید دست‌کم دو روز پیش حذف می‌کرد، سلامت OneUptime این را همراه با جدول‌ها، پارتیشن‌هایشان و اندازه آن می‌گوید. **سلامت OneUptime → ClickHouse** نشان می‌دهد این تله‌متری، با شمردن کپی هر رونوشت، چقدر از دیسک‌های ClickHouse را گرفته است، با عنوان **فراتر از دوره نگهداری**.

- پارتیشنی فقط وقتی حساب می‌شود که همه آن، روی همه گره‌ها، از دوره نگهداری‌اش گذشته باشد. روزی که هنوز، روی هر شاردی، تله‌متری درون دوره نگهداری‌اش دارد حساب نمی‌شود.
- از روی بخش‌های داده ClickHouse، روی همه گره‌ها، خوانده می‌شود. تا وقتی گره‌ای پاسخ نمی‌دهد، **فراتر از دوره نگهداری** یک خط تیره نشان می‌دهد: نمی‌توان آن را دانست.

بسته به نصب خود، دستورهای زیر را در `clickhouse-client` اجرا کنید:

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
npm run logs --services=clickhouse
```
@tab Kubernetes
```bash
kubectl exec -it my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl logs my-oneuptime-clickhouse-shard0-0 -c clickhouse --tail=200
```

به‌جای `my-oneuptime` نام release خودتان را به کار ببرید. با اپراتور Altinity، `kubectl get pods` پادهای ClickHouse و Keeper آن را فهرست می‌کند.
:::

برای آزاد کردن آن فضا:

:::steps
### بگذارید ClickHouse ادغام کند
اگر دیسکی تقریباً پر است، [به ClickHouse جای بیشتری بدهید](#به-clickhouse-جای-بیشتری-بدهید). سپس در `clickhouse-client` دنبال جهش ناموفق بگردید، و آن را برطرف یا متوقف کنید:

```sql
SELECT database, table, mutation_id, latest_fail_reason FROM system.mutations WHERE latest_fail_reason != '';
```

### دوره نگهداری را اعمال کنید
از ClickHouse بخواهید دوره نگهداری را روی هر پارتیشنی که سلامت OneUptime نام می‌برد، از قدیمی‌ترین، اعمال کند. سلامت OneUptime دستور مربوط به قدیمی‌ترین را با پایگاه داده و خوشه شما نشان می‌دهد، مانند:

```sql
ALTER TABLE oneuptime.LogItemV3Local ON CLUSTER 'oneuptime' MATERIALIZE TTL IN PARTITION ID '20261112';
```

این دستور فقط ردیف‌هایی را حذف می‌کند که از دوره نگهداری‌شان گذشته‌اند. روند آن را در `system.mutations` دنبال کنید تا تمام شود:

```sql
SELECT database, table, mutation_id, parts_to_do, latest_fail_reason FROM system.mutations WHERE NOT is_done;
```

### یا پارتیشن را حذف کنید
برای آزاد کردن فوری فضا، به‌جای آن پارتیشن را روی همه گره‌ها حذف کنید. `max_partition_size_to_drop = 0` محافظ ClickHouse در برابر حذف پارتیشن‌های بزرگ‌تر از ۵۰ GB را، فقط برای همین دستور، برمی‌دارد:

```sql
ALTER TABLE oneuptime.LogItemV3Local ON CLUSTER 'oneuptime' DROP PARTITION ID '20261112' SETTINGS max_partition_size_to_drop = 0;
```
:::

## گام‌های بعدی

:::cards
- [تعیین اندازه](/docs/installation/sizing): ClickHouse چقدر دیسک لازم دارد.
- [نگهداری داده](/docs/telemetry/data-retention): تله‌متری چه مدت نگه داشته می‌شود.
:::
