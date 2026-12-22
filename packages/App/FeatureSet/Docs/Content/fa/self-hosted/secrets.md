# رازها

یک OneUptime خودمیزبان اطلاعات ورود ذخیره‌شده‌اش را با یک کلید، `ENCRYPTION_SECRET`، رمزنگاری‌شده نگه می‌دارد. یک کپی از آن را کنار پشتیبان‌هایتان نگه دارید: در پشتیبانی که بدون آن بازیابی شود، همهٔ اطلاعات ورودی که دارد خالی خوانده می‌شوند. این صفحه همهٔ رازهای یک نصب را فهرست می‌کند: از چه چیزی محافظت می‌کنند، تغییرشان چه چیزی را خراب می‌کند، و چگونه تغییرشان دهید.

:::cards
- [ENCRYPTION_SECRET](#encryption_secret): از چه چیزی محافظت می‌کند، و کجا تنظیم می‌شود.
- [OneUptime چگونه آن را بررسی می‌کند](#oneuptime-چگونه-آن-را-بررسی-میکند): یک متن شناخته‌شده در پایگاه داده، که در هر راه‌اندازی خوانده می‌شود.
- [وقتی جور درنمی‌آید](#وقتی-encryption_secret-با-پایگاه-داده-جور-درنمیآید): آن را به مقداری برگردانید که داده‌ها با آن نوشته شده‌اند.
- [چرخاندن ENCRYPTION_SECRET](#چرخاندن-encryption_secret): یک فرمان روی Docker Compose، یک Job روی Kubernetes.
- [رازهای دیگر](#رازهای-دیگر): کلید خوشه، کلیدهای پراب و Runner، رمزهای عبور پایگاه داده، و کلیدهای VAPID و Let's Encrypt.
:::

## ENCRYPTION_SECRET

`ENCRYPTION_SECRET` همهٔ اطلاعات ورودی را که OneUptime ذخیره می‌کند رمزنگاری می‌کند: تنظیمات SMTP، Twilio و ارائه‌دهندهٔ ایمیل سرور، کلیدهای محرمانه کلاینت ورود یکپارچه، رازهای مانیتور، متغیرهای گردش کاری، توکن‌های یکپارچه‌سازی و کلیدهای خصوصی گواهی‌هایی که OneUptime از Let's Encrypt می‌گیرد. همچنین کلید هر هش رمز عبور است، و کلید هشی که هر کلید API، پراب، Runner، عامل و دریافت داده با آن جست‌وجو می‌شود.

| نصب | کجا تنظیم می‌شود |
| --- | --- |
| Docker Compose | `ENCRYPTION_SECRET` در `config.env`. `npm start` در نصب جدید یک مقدار تصادفی به آن می‌دهد. |
| Kubernetes | `encryptionSecret` در مقادیر Helm شما، یا کلید `encryption-secret` در Secret با نام `<release>-secrets` که چارت می‌سازد، یا `externalSecrets.encryptionSecret` برای یک Secret از خودتان. |

روی نصبی که اطلاعات ورود ذخیره می‌کند، هرگز آن را فقط با ویرایش مقدار تغییر ندهید: آنگاه همهٔ آن اطلاعات ورود خالی خوانده می‌شوند. به جای آن، [آن را بچرخانید](#چرخاندن-encryption_secret).

## OneUptime چگونه آن را بررسی می‌کند

پایگاه داده یک متن شناخته‌شده را نگه می‌دارد، که نخستین بار که OneUptime راه‌اندازی می‌شود با `ENCRYPTION_SECRET` رمزنگاری می‌شود. هر راه‌اندازی آن را با یک رمزگشایی می‌خواند:

- **رمزگشایی می‌شود**: چیزی برای گفتن نیست.
- **رمزگشایی نمی‌شود**: OneUptime راه‌اندازی نمی‌شود، پس چیزی با کلید نادرست نوشته نمی‌شود. لاگ آن، در یک خط و در هر `LOG_LEVEL` جز `OFF`، دلیلش را می‌گوید، و `npm run doctor` و `diagnose.sh` هم همین‌طور.

نصبی که پیش از این بررسی نسخه‌ای را اجرا کرده، هنوز متن شناخته‌شده‌ای ندارد. نخستین راه‌اندازی آن به‌جای آن نمونه‌ای از اعتبارنامه‌هایی را که نگه می‌دارد می‌خواند، و متن شناخته‌شده را فقط وقتی می‌نویسد که همهٔ آن‌ها با `ENCRYPTION_SECRET` رمزگشایی شوند. وقتی رمزگشایی نشوند، صفحهٔ **سلامت OneUptime** در داشبورد مدیریت و لاگ می‌گویند که `ENCRYPTION_SECRET` کلید درست نیست، و OneUptime با این حال راه‌اندازی می‌شود.

`npm run restore` پیش از آنکه چیزی را تغییر دهد، پشتیبان را به همین روش بررسی می‌کند، و بازیابی Enterprise Edition پیش از بازیابی پشتیبانی که با `ENCRYPTION_SECRET` دیگری ساخته شده، از شما می‌خواهد گزینه‌ای را علامت بزنید.

## وقتی ENCRYPTION_SECRET با پایگاه داده جور درنمی‌آید

OneUptime می‌گوید:

> ENCRYPTION_SECRET کلیدی نیست که این پایگاه داده با آن رمزنگاری شده است: اطلاعات ورود ذخیره‌شده خالی خوانده می‌شوند، ورود با رمز عبور ناموفق می‌شود، و کلیدهای API، کلیدهای پراب و کلیدهای دریافت داده جور درنمی‌آیند.

این وقتی پیش می‌آید که `ENCRYPTION_SECRET` پس از نوشته شدن داده‌ها تغییر کرده باشد: انتقال به یک سرور جدید با یک `config.env` جدید، پشتیبانی که روی نصب دیگری بازیابی شده، نصب دوبارهٔ Helm که یک Secret جدید `<release>-secrets` ساخته، یا یک غلط تایپی.

:::steps
### مقداری را که داده‌ها با آن نوشته شده‌اند پیدا کنید

در پشتیبان `config.env` خود، در انبار رازهایتان، یا در Secret همان release که داده‌ها را نوشته است بگردید:

```bash
kubectl get secret <release>-secrets -n <namespace> -o jsonpath='{.data.encryption-secret}' | base64 -d
```

در [شروع سریع مستقل](/docs/installation/docker-compose#شروع-سریع-مستقل-بدون-کلون-بدون-nodejs)، در پشتیبان `.env` آن بگردید، اگر `ENCRYPTION_SECRET` را تنظیم کرده بود، یا در `oneuptime-secrets.tar`، [پشتیبان آن](/docs/installation/docker-compose#پشتیبانگیری-از-شروع-سریع) از ولوم `server-secrets`، که شروع سریع کلید را در آن نگه می‌دارد. این دستور آن را از پشتیبان چاپ می‌کند:

```bash
tar -x -O -f oneuptime-secrets.tar oneuptime-secrets/ENCRYPTION_SECRET
```

### ENCRYPTION_SECRET را به آن برگردانید

با Docker Compose، آن را در `config.env` بگذارید و `npm start` را اجرا کنید. با Kubernetes، `encryptionSecret` (یا Secretی که به چارت می‌دهید) را روی آن تنظیم کنید و `helm upgrade` را اجرا کنید. وقتی `ENCRYPTION_SECRET_FILE` فایلی را نام می‌برد، OneUptime کلید را به‌جای آن از همان فایل می‌خواند، و فقط هنگام شروع: مقدار را در آن فایل بگذارید، یا در انبار رازهایی که فایل از آن می‌آید، سپس OneUptime را دوباره راه‌اندازی کنید (`npm start`، یا `kubectl rollout restart deployment -n <namespace>`).

در شروع سریع مستقل، آن را در `ENCRYPTION_SECRET` در `.env` کنار `compose.quickstart.yml` بگذارید و `docker compose -f compose.quickstart.yml up -d --force-recreate app ingress` را اجرا کنید: `init-secrets` آن، پیش از شروع OneUptime، آن را در ولوم `server-secrets` می‌نویسد.
:::

بدون آن مقدار، اطلاعات ورود ذخیره‌شده را دیگر نمی‌توان خواند. برای اینکه OneUptime به هر حال با کلیدی که دارد راه‌اندازی شود، `ALLOW_ENCRYPTION_SECRET_MISMATCH=true` را تنظیم کنید: در `config.env` با Docker Compose، یا در `extraEnv` چارت با Kubernetes:

```yaml title="values.yaml"
extraEnv:
  - name: ALLOW_ENCRYPTION_SECRET_MISMATCH
    value: "true"
```

در شروع سریع مستقل، `ALLOW_ENCRYPTION_SECRET_MISMATCH=true` را در `.env` کنار `compose.quickstart.yml` تنظیم کنید، سپس `docker compose -f compose.quickstart.yml up -d` را اجرا کنید.

آنگاه OneUptime راه‌اندازی می‌شود، در هر راه‌اندازی می‌گوید که کلید جور درنمی‌آید، و از آن پس آنچه را می‌نویسد با کلیدی که دارد رمزنگاری می‌کند. همهٔ اطلاعات ورود ذخیره‌شده را دوباره وارد کنید، و کلیدهای جدید API، پراب و دریافت داده بسازید. وقتی `ENCRYPTION_SECRET` درست شد، این تنظیم را بردارید: آمیزه‌ای از مقادیر زیر دو کلید را سخت‌تر از هر کدام به‌تنهایی می‌توان به حالت درست برگرداند. وقتی کلیدی که داده‌ها با آن نوشته شده‌اند برای همیشه از دست رفته است، به‌جای آن با یک گام آگاهانه کار را تمام کنید: کلیدی را که OneUptime دارد کلید پایگاه داده کنید. این گام از شما می‌خواهد `adopt` را تایپ کنید، بررسی کلید پایگاه داده را با آن کلید می‌نویسد تا OneUptime دوباره در هر راه‌اندازی آن را بررسی کند، و مقادیر ذخیره‌شده‌ای را که هنوز با آن رمزگشایی نمی‌شوند، به تفکیک جدول، ستون و ردیف فهرست می‌کند: این‌ها همان اطلاعات ورودی‌اند که باید دوباره وارد کنید. سپس این تنظیم را بردارید تا یافتهٔ **کلید رمزنگاری** در **سلامت OneUptime** برطرف شود:

:::tabs
@tab Docker Compose
از پوشه‌ای که OneUptime در آن نصب شده است، اول ببینید چه چیزی فهرست می‌شود، سپس کلید را کلید پایگاه داده کنید:

```bash
npm run adopt-encryption-secret
npm run adopt-encryption-secret -- --apply
```

سپس `ALLOW_ENCRYPTION_SECRET_MISMATCH` را از `config.env` بردارید و `npm start` را اجرا کنید.
@tab Kubernetes
روی آن یافته، **پذیرفتن ENCRYPTION_SECRET** را بزنید. در یک پایگاه دادهٔ بزرگ، فهرست آن ممکن است پس از ۲۰ ثانیه متوقف شود: اجرای آزمایشی در یک پاد app همهٔ مقادیر را فهرست می‌کند و چیزی را تغییر نمی‌دهد:

```bash
kubectl exec deploy/<release>-app -n <namespace> -- oneuptime adopt-encryption-secret --database-only
```

سپس `ALLOW_ENCRYPTION_SECRET_MISMATCH` را از `extraEnv` بردارید و `helm upgrade` را اجرا کنید.
:::

در شروع سریع مستقل، روی آن یافته **پذیرفتن ENCRYPTION_SECRET** را بزنید، سپس `ALLOW_ENCRYPTION_SECRET_MISMATCH` را از `.env` کنار `compose.quickstart.yml` بردارید و `docker compose -f compose.quickstart.yml up -d` را اجرا کنید.

## چرخاندن ENCRYPTION_SECRET

`ENCRYPTION_SECRET` را وقتی بچرخانید که هنوز همان جای‌نگهداری است که `config.example.env` با آن می‌آید، یا وقتی ممکن است لو رفته باشد. یک چرخش OneUptime را با کلید جدید به‌عنوان `ENCRYPTION_SECRET` و کلید قدیمی به‌عنوان `ENCRYPTION_SECRET_PREVIOUS` اجرا می‌کند، سپس همهٔ مقادیر ذخیره‌شده را دوباره با کلید جدید رمزنگاری می‌کند:

- تا وقتی `ENCRYPTION_SECRET_PREVIOUS` تنظیم شده است، OneUptime آنچه را هر یک از دو کلید رمزنگاری کرده می‌خواند و فقط با کلید جدید می‌نویسد، پس در تمام مدت به کار ادامه می‌دهد، و پادی که در این میان دوباره راه‌اندازی شود همه چیز را می‌خواند.
- هر اطلاعات ورود ذخیره‌شده با کلیدی که آن را نوشته رمزگشایی و دوباره رمزنگاری می‌شود، جدول به جدول، در دسته‌های کوچک. هش‌های جست‌وجوی کلیدهای پراب، Runner، عامل، دریافت داده، مانیتور و گردش کاری از خود کلیدها دوباره ساخته می‌شوند، پس آن کلیدها همچنان کار می‌کنند.
- رمزهای عبور، کلیدهای API، کلید API ارشد، توکن‌های Bearer برای SCIM و رازهای فیدهای فهرست مسدودسازی فقط به‌صورت هش نگه داشته می‌شوند، هرگز به‌صورت متن خودشان، پس نمی‌توان آن‌ها را دوباره رمزنگاری کرد. تا وقتی `ENCRYPTION_SECRET_PREVIOUS` تنظیم شده است، هر کدام همچنان کار می‌کند، و نخستین باری که به کار رود با کلید جدید دوباره هش می‌شود.
- همهٔ کاربران از حساب خارج می‌شوند، چون توکن‌های ورود با `ENCRYPTION_SECRET` امضا می‌شوند، و همهٔ کدهای پشتیبان احراز هویت دو مرحله‌ای از کار می‌افتند: کاربران دوباره وارد می‌شوند و کدهای پشتیبان جدید می‌سازند. لینک‌های بازنشانی رمز عبور و لینک‌های تأییدی که از قبل فرستاده شده‌اند هم از کار می‌افتند.
- استثناها، تشخیص‌های امنیتی و اپیزودهایی که حوادث و هشدارهای خصوصی باز می‌کنند، با اثر انگشت‌هایی گروه‌بندی می‌شوند که با `ENCRYPTION_SECRET` ساخته شده‌اند: آن‌هایی که پس از چرخش می‌رسند، به جای پیوستن به گروه‌های پیشین، گروه‌های جدیدی را شروع می‌کنند. جست‌وجوی بازپخش‌های نشست یک کاربر نهایی، نشست‌هایی را که پیش از چرخش ضبط شده‌اند فقط تا وقتی پیدا می‌کند که `ENCRYPTION_SECRET_PREVIOUS` تنظیم شده باشد. درخواست پاک‌سازی بر پایه کاربر، نشست‌های آن شخص از پیش و پس از چرخش را پاک می‌کند، هر کدام از کلیدهای او را که نام ببرد.
- پشتیبان‌هایی که پیش از چرخش ساخته شده‌اند فقط با کلید قدیمی بازیابی می‌شوند. آن را کنارشان نگه دارید.

اجرای آزمایشی چیزی را تغییر نمی‌دهد: ردیف‌هایی را که مقادیر رمزنگاری‌شده دارند می‌شمارد، بررسی می‌کند که نمونه‌ای از آن‌ها با کلید قدیمی رمزگشایی شود، و کلیدهای API و توکن‌های SCIM را که هنوز دوباره هش نشده‌اند فهرست می‌کند، همراه با شمار کاربرانی که از زمان چرخش وارد نشده‌اند. چرخشی که به هر دلیلی نیمه‌کاره بماند، به همان روش دوباره اجرا می‌شود و ادامه می‌دهد: آنچه از قبل دوباره رمزنگاری شده با کلید جدید خوانده می‌شود و همان‌طور که هست می‌ماند.

:::tabs
@tab Docker Compose
:::steps
### ببینید یک چرخش چه می‌کند

از پوشه‌ای که OneUptime در آن نصب شده است:

```bash
npm run rotate-encryption-secret
```

وقتی `ENCRYPTION_SECRET` کلیدی نباشد که پایگاه داده با آن رمزنگاری شده، بدون تغییر دادن چیزی متوقف می‌شود.

### با یک فرمان بچرخانید

```bash
npm run rotate-encryption-secret -- --apply
```

پیش از شروع می‌پرسد. سپس یک کپی از `config.env` کنار خودش می‌گذارد، به `ENCRYPTION_SECRET` یک مقدار تصادفی جدید و به `ENCRYPTION_SECRET_PREVIOUS` مقدار قدیمی را می‌دهد، OneUptime را با هر دو دوباره راه‌اندازی می‌کند، و همهٔ مقادیر ذخیره‌شده را دوباره با کلید جدید رمزنگاری می‌کند.

When `ENCRYPTION_SECRET` is read from a file (`ENCRYPTION_SECRET_FILE`), `npm run rotate-encryption-secret -- --apply` changes nothing and prints the steps to rotate it without putting either key in `config.env`: copy the current key into a second secret file, mount it for the app, set `ENCRYPTION_SECRET_PREVIOUS_FILE` in `config.env` to its path, put a new key (`openssl rand -hex 32`) in the file `ENCRYPTION_SECRET_FILE` names, then run `npm run rotate-encryption-secret -- --apply` again. When the rotation has no API keys or SCIM tokens left to hash again, remove `ENCRYPTION_SECRET_PREVIOUS_FILE` from `config.env`, remove the old key file, and run `npm start`.

### کلید قدیمی را از config.env بردارید

هر از گاهی `npm run rotate-encryption-secret` را دوباره اجرا کنید. وقتی دیگر هیچ کلید API یا توکن SCIM را فهرست نکرد که مانده باشد تا دوباره هش شود، یا برای آن‌هایی که فهرست می‌کند کلید و توکن جدید ساختید، `ENCRYPTION_SECRET_PREVIOUS` را از `config.env` بردارید و `npm start` را اجرا کنید. کاربری که تا آن زمان وارد نشده بود، پس از بازنشانی رمز عبورش وارد می‌شود. تا چرخش تمام نشده، OneUptime بدون کلید قدیمی راه‌اندازی نمی‌شود: آن را برگردانید و چرخش را دوباره اجرا کنید.
:::
@tab Kubernetes
:::steps
### کلید قدیمی را در یک Secret نگه دارید

مقداری را که release با آن اجرا می‌شود در یک Secret جداگانه کپی کنید. با Secret خود چارت:

```bash
kubectl create secret generic oneuptime-encryption-secret-previous -n <namespace> \
  --from-literal=encryption-secret="$(kubectl get secret <release>-secrets -n <namespace> -o jsonpath='{.data.encryption-secret}' | base64 -d)"
```

With the key in a file that `ENCRYPTION_SECRET_FILE` names (for example, mounted from a Secrets Store CSI volume), you do not need to copy the old key into a Kubernetes Secret: store the old key in a second file in the same secret store (such as `/mnt/secrets/encryption-secret-previous`) and point `encryptionSecretRotation.previousSecret.file` at it in the next step.

### پادها را با هر دو کلید اجرا کنید

کلید جدید را تنظیم کنید (`encryptionSecret`، یا Secretی که `externalSecrets.encryptionSecret` نام می‌برد)، کلید قدیمی را نام ببرید، و ارتقا دهید:

```yaml title="values.yaml"
encryptionSecret: <the new key, from openssl rand -hex 32>
encryptionSecretRotation:
  previousSecret:
    existingSecret:
      name: oneuptime-encryption-secret-previous
      passwordKey: encryption-secret
```

صبر کنید تا همهٔ پادها release جدید را اجرا کنند: پادی که هنوز فقط با کلید قدیمی اجرا می‌شود، مقادیری می‌نویسد که چرخش باید دوباره پیدایشان کند.

With the key in a file, which wins over `encryptionSecret`, leave `encryptionSecret` as it is: point `encryptionSecretRotation.previousSecret.file` at the mounted file holding the old key (which sets `ENCRYPTION_SECRET_PREVIOUS_FILE`, keeping the old key out of Kubernetes Secrets), upgrade, and wait for every pod to run the new release. Then put the new key in the file's secret store, and restart the pods, which read the file only as they start: `kubectl rollout restart deployment -n <namespace>`. The rotation Job mounts the same chart-wide volumes and reads both files:

```yaml title="values.yaml"
encryptionSecretRotation:
  previousSecret:
    file: /mnt/secrets/encryption-secret-previous
```

### Job چرخش را اجرا کنید

یک بار دیگر با `encryptionSecretRotation.runJob: true` ارتقا دهید. Job با نام `<release>-rotate-encryption-secret-<revision>` همهٔ مقادیر ذخیره‌شده را دوباره با کلید جدید رمزنگاری می‌کند. لاگ آن می‌گوید چه کرد، و کلیدهای API و توکن‌های SCIM را که هنوز دوباره هش نشده‌اند فهرست می‌کند:

```bash
kubectl logs job/<release>-rotate-encryption-secret-<revision> -n <namespace>
```

اگر ناموفق شد، برای اجرای دوباره‌اش دوباره ارتقا دهید: از همان‌جا ادامه می‌دهد.

### کلید قدیمی را از release بردارید

وقتی لاگ Job، یا اجرای بعدی آن، دیگر هیچ کلید API یا توکن SCIM را فهرست نکرد که مانده باشد تا دوباره هش شود، `runJob` را به `false` برگردانید، `encryptionSecretRotation.previousSecret` را خالی کنید، و ارتقا دهید. تا چرخش تمام نشده، پادها بدون کلید قدیمی راه‌اندازی نمی‌شوند.
:::
:::

## رازهای دیگر

هیچ‌یک از این‌ها آنچه را OneUptime ذخیره می‌کند رمزنگاری نمی‌کند، پس هر کدام را می‌توان فقط با خود تنظیم تغییر داد، با هزینه‌ای که برایش آمده است.

تا وقتی `ONEUPTIME_SECRET` یا `REGISTER_PROBE_KEY` تنظیم نشده یا هنوز مقداری است که در مخزن OneUptime آمده، یا یک رمز عبور پایگاه داده هنوز چنین مقداری دارد، صفحهٔ **سلامت OneUptime** در داشبورد مدیریت این را می‌گوید و نام تنظیم را می‌برد، هرگز مقدارش را.

### ONEUPTIME_SECRET

کلید خوشه، که سرویس‌های خود OneUptime به یکدیگر ارائه می‌دهند. روی Docker Compose، یک مقدار جدید در `config.env` تنظیم کنید و `npm start` را اجرا کنید، که همهٔ کانتینرها را با آن دوباره می‌سازد. روی Kubernetes، `oneuptimeSecret` (یا `externalSecrets.oneuptimeSecret`) را تنظیم کنید و ارتقا دهید: تا وقتی همهٔ پادها release جدید را اجرا نکنند، درخواست‌های میان یک پاد قدیمی و یک پاد جدید رد می‌شوند.

### REGISTER_PROBE_KEY

آنچه یک پراب ارائه می‌دهد تا به‌عنوان پراب سراسری ثبت شود. پراب‌هایی که از قبل ثبت شده‌اند به کار خود ادامه می‌دهند. پرابی که بیرون از نصب اجرا می‌کنید از آن پس با مقدار جدید ثبت می‌شود: آن را آنجا هم تنظیم کنید. روی Docker Compose، آن را در `config.env` تنظیم کنید و `npm start` را اجرا کنید؛ روی Kubernetes، `registerProbeKey` (یا `externalSecrets.registerProbeKey`) را تنظیم کنید و ارتقا دهید.

### کلیدهای پراب و Runner

پراب‌های سراسری و Runner همراه OneUptime، `GLOBAL_PROBE_1_KEY`، `GLOBAL_PROBE_2_KEY` و `GLOBAL_RUNNER_KEY` را ارائه می‌دهند و در هر راه‌اندازی با آن‌ها دوباره ثبت می‌شوند: یک مقدار جدید در `config.env` تنظیم کنید و `npm start` را اجرا کنید، بی‌آنکه پایش قطع شود. پراب یا Runner افزوده‌شده به یک پروژه کلیدی دارد که OneUptime ساخته است: دکمهٔ **بازنشانی کلید پراب** در صفحهٔ پراب، یا دکمهٔ **بازنشانی کلید Runner** در صفحهٔ Runner، کلید جدیدی می‌سازد که سپس آن را به پراب یا Runner می‌دهید. چرخاندن `ENCRYPTION_SECRET` همهٔ این کلیدها را کارا نگه می‌دارد.

### رمزهای عبور پایگاه داده

`DATABASE_PASSWORD` رمز عبور PostgreSQL است، و PostgreSQL آن را فقط هنگام ساختن پایگاه داده‌اش می‌گیرد: اول رمز عبور را در خود PostgreSQL تغییر دهید (`ALTER USER`)، سپس همان مقدار را در `config.env` تنظیم کنید و `npm start` را اجرا کنید. ClickHouse و Valkey که Docker Compose اجرا می‌کند، `CLICKHOUSE_PASSWORD` و `VALKEY_PASSWORD` را در هر راه‌اندازی می‌گیرند، پس یک مقدار جدید در `config.env` و `npm start` کافی است، و ClickHouse داده‌هایش را نگه می‌دارد. پایگاه داده‌ای که OneUptime اجرا نمی‌کند، رمز عبور جدید را اول در جایی که مدیریت می‌شود می‌گیرد، سپس در تنظیمات OneUptime یا مقادیر Helm شما.

### کلیدهای VAPID

`VAPID_PUBLIC_KEY` و `VAPID_PRIVATE_KEY` (مقادیر `vapid` در چارت) اعلان‌های پوش مرورگر را امضا می‌کنند. با یک جفت جدید، اشتراک همهٔ مرورگرهایی که با جفت قدیمی مشترک شده‌اند از کار می‌افتد: کاربران اعلان‌های مرورگر را دوباره روشن می‌کنند. هر دو را با هم تنظیم کنید، سپس `npm start` را اجرا کنید یا ارتقا دهید.

### کلید حساب Let's Encrypt

`LETS_ENCRYPT_ACCOUNT_KEY` (`letsEncrypt.accountKey` در چارت، یا `letsEncrypt.existingSecret`) حسابی است که OneUptime با آن برای دامنه‌های سفارشی گواهی سفارش می‌دهد. اگر خالی بماند، OneUptime یکی می‌سازد و آن را رمزنگاری‌شده با `ENCRYPTION_SECRET` ذخیره می‌کند. کلید جدید یعنی حساب جدید: گواهی‌هایی که از قبل صادر شده‌اند همچنان کار می‌کنند، و تمدیدها با حساب جدید سفارش داده می‌شوند.
