# راهنمای سخت‌سازی

یک OneUptime خودمیزبان را برای شبکه‌ای مشمول مقررات یا ایزوله سخت‌سازی کنید: کانتینرهایش را با کمترین دسترسی‌ای که لازم دارند اجرا کنید، ترافیکش را درون مرزهای خودتان نگه دارید و کنترل‌هایی را روشن کنید که بازبینی‌های امنیتی می‌خواهند. هر بخش تنظیمی را که این کار را انجام می‌دهد نام می‌برد.

برای OneUptime هیچ DISA STIG وجود ندارد. این راهنما از آنچه بازبینی‌های STIG و SRG معمولاً از یک برنامه روی Kubernetes می‌خواهند پیروی می‌کند، و می‌گوید کجا یک الزام را پلتفرم شما برآورده می‌کند، نه OneUptime. ارزیاب شما تعیین می‌کند که مجوز بهره‌برداری شما به چه چیزهایی نیاز دارد.

:::cards
- [کمترین دسترسی](#کانتینرها-را-با-کمترین-دسترسی-اجرا-کنید): زمینه‌های امنیتی، و اینکه کدام کانتینرها با root اجرا می‌شوند و چرا.
- [شبکه](#ترافیک-را-درون-مرزهای-خود-نگه-دارید): بدون اتصال خودبه‌خود به بیرون، و سیاست‌های شبکه.
- [هویت](#کنترل-کنید-چه-کسی-وارد-میشود): ورود یکپارچه برای همه، دو عامل، محدودیت‌های نشست.
- [FIPS 140](#رمزنگاری-و-fips-140): آنچه ایمیج‌های OneUptime به کار می‌برند، و جای یک ماژول اعتبارسنجی‌شده.
:::

## کانتینرها را با کمترین دسترسی اجرا کنید

سرویس‌های App، کارگر و نویسندهٔ تله‌متری با UID 1000 اجرا می‌شوند، و پراب با UID 65532. این را به Kubernetes بگویید، و آنچه را هرگز به کار نمی‌برند از آن‌ها بگیرید:

```yaml title="values.yaml"
app:
  podSecurityContext:
    runAsNonRoot: true
    runAsUser: 1000
    seccompProfile:
      type: RuntimeDefault
  containerSecurityContext:
    allowPrivilegeEscalation: false
    capabilities:
      drop:
        - ALL
```

وقتی `worker` و `telemetryWriter` را اجرا می‌کنید، همین‌ها را زیر آن‌ها هم تنظیم کنید. هر سرویس `podSecurityContext` و `containerSecurityContext` خودش را می‌گیرد؛ مقادیر سطح بالا بر هر سرویسی اعمال می‌شوند که هیچ‌کدام را تنظیم نکرده است. تنظیمات را نخست روی یک خوشهٔ آزمایشی (staging)، همراه با سیاست‌های admission خودتان، امتحان کنید.

یک کانتینر عمداً با root شروع می‌شود:

| کانتینر | چرا | چه چیزی محدودش می‌کند |
| --- | --- | --- |
| دروازهٔ ورودی (nginx) | تنها نقطهٔ ورودی است که نصب را ارائه می‌کند. | سیاست‌های شبکهٔ شما و سطح Pod Security در Kubernetes که روی فضای نام آن اعمال می‌کنید. |

## ترافیک را درون مرزهای خود نگه دارید

- **بدون اتصال خودبه‌خود به بیرون.** با مقادیر [نصب ایزوله (air-gapped)](/docs/installation/air-gapped#از-رجیستری-خود-نصب-کنید)، OneUptime تا وقتی کسی یکپارچه‌سازی‌ای راه‌اندازی نکند، هیچ اتصالی به بیرون از شبکهٔ شما برقرار نمی‌کند. [اتصال‌های رو به بیرون از شبکهٔ شما](/docs/self-hosted/architecture#اتصالهای-رو-به-بیرون-از-شبکهٔ-شما) هر یک از آن‌ها را فهرست می‌کند.
- **سیاست‌های شبکه.** چارت هیچ `NetworkPolicy` نمی‌سازد. سیاست‌های خودتان را بنویسید: ترافیک ورودی را فقط به دروازهٔ ورودی اجازه دهید، به سرویس‌ها اجازه دهید به یکدیگر، به پایگاه‌های داده و به DNS شما برسند، و هر ترافیک خروجی دیگری را رد کنید. سپس برای هر یکپارچه‌سازی‌ای که راه‌اندازی می‌کنید، مانند سرور ایمیل خود، ترافیک خروجی را مجاز کنید.
- **نشانی‌های خصوصی.** تصمیم بگیرید مانیتورها، وب‌هوک‌ها و گردش‌های کاری به چه چیزهایی درون شبکهٔ شما می‌توانند برسند. [دسترسی به شبکه خصوصی](/docs/self-hosted/private-network-access) را ببینید.
- Air-gapped malware scanning: when using bundled ClamAV (`clamav.enabled: true` or `COMPOSE_PROFILES=clamav`), set `clamav.privateMirror` (`CLAMAV_PRIVATE_MIRROR`) to an internal CVD signature mirror (with `ssl.trustedCaBundle` or `TRUSTED_CA_CERTIFICATES_FILE` for internal-CA HTTPS mirrors), or set `clamav.disableFreshclam: true` (`CLAMAV_DISABLE_FRESHCLAM=true`) with preloaded signatures in `clamav.existingSignaturesPvc` so ClamAV never connects to `database.clamav.net`.

## ترافیک در حال انتقال را رمزنگاری کنید

- اتصال TLS نشانی نصب را در متعادل‌کننده بار یا ingress خودتان، با گواهی‌ای از مرجع صدور گواهی خودتان، خاتمه دهید. نصب فقط وقتی `ssl.provision` را روشن کنید از Let's Encrypt گواهی سفارش می‌دهد.
- تنظیم `ssl.skipVerification` را خاموش نگه دارید. این تنظیم بررسی گواهی را برای هر فراخوانی که نصب انجام می‌دهد خاموش می‌کند؛ به‌جای آن، با `ssl.trustedCaBundle` به مرجع صدور گواهی داخلی خود اعتماد کنید. [اعتماد به مرجع صدور گواهی خودتان](/docs/self-hosted/private-network-access#اعتماد-به-مرجع-صدور-گواهی-خودتان) را ببینید.
- برای هر صفحه وضعیتی که روی دامنهٔ اختصاصی خودش است یک گواهی بارگذاری کنید: بدون آن، نصب گواهی را از Let's Encrypt سفارش می‌دهد. [گواهی‌های صفحه وضعیت](/docs/status-pages/branding-and-domains#گواهیهای-ssl) را ببینید.

## زیر بار جمعیت دوام بیاورید

یک صفحه وضعیت بیشترین بازدیدکننده را زمانی دارد که چیزی از کار افتاده است، یعنی وقتی برنامه از همیشه پرمشغله‌تر است. دروازهٔ ورودی این بار را از دوش برنامه برمی‌دارد:

- **کش کوتاه‌مدت صفحه وضعیت.** دروازه پاسخی را که برنامه دربارهٔ یک صفحه وضعیتِ باز برای همه می‌دهد، به مدت چند ثانیه‌ای که برنامه اجازه می‌دهد نگه می‌دارد، خودش به بازدیدکنندگان بعدی پاسخ می‌دهد، و در حالی که برنامه دوباره راه می‌افتد یا از کار می‌افتد همچنان آن را ارائه می‌کند. از صفحهٔ خصوصی، صفحه‌ای پشت رمز عبور یا ورود یکپارچه، یا صفحه‌ای با فهرست مجاز IP چیزی نگه نمی‌دارد، و از هر چیزی که با سرآیند `Authorization` درخواست شده باشد هم. تنها استثنا نشان وضعیت جاسازی‌شدهٔ یک صفحه است که هر کسی با پیوند آن می‌تواند ببیند: نشانی که خاموشش می‌کنید، یا توکنش را دوباره می‌سازید، تا ۳ دقیقه همچنان در پیوند قدیمی‌اش نشان داده می‌شود. این قابلیت به‌طور پیش‌فرض روشن است: `NGINX_STATUS_PAGE_PROXY_CACHE=false` در `config.env`، یا `nginx.statusPageProxyCache.enabled: false` در چارت Helm، آن را خاموش می‌کند.
- **فایل‌های خود صفحه‌ها.** دروازه همچنین اسکریپت‌ها، شیوه‌نامه‌ها و فونت‌های صفحه‌های OneUptime را که نامشان با محتوایشان تغییر می‌کند نگه می‌دارد، که برنامه به هر کسی اجازه می‌دهد آن‌ها را تا یک سال نگه دارد، تا نخستین بازدیدهای جمعیت آن‌ها را از دروازه بارگذاری کنند، حتی وقتی برنامه دوباره راه می‌افتد.
- **محدودیت نرخ برای هر نشانی بازدیدکننده.** `NGINX_EDGE_RATE_LIMIT=true` در `config.env`، یا `nginx.edgeRateLimit.enabled: true` در چارت Helm، هر نشانی بازدیدکننده را روی APIهای عمومی صفحه وضعیت و داشبورد به ۶۰ درخواست در ثانیه، و ۱۲۰ درخواست بیشتر به‌طور هم‌زمان، محدود می‌کند و فراتر از آن با `429` پاسخ می‌دهد. `NGINX_EDGE_RATE_LIMIT_REQUESTS_PER_SECOND` و `NGINX_EDGE_RATE_LIMIT_BURST`، یا `requestsPerSecond` و `burst`، این اعداد را تغییر می‌دهند. آن را فقط جایی روشن کنید که دروازه نشانی خود هر بازدیدکننده را می‌بیند: پشت پراکسی یا متعادل‌کننده باری که آن را پنهان می‌کند، همهٔ بازدیدکنندگان در یک محدودیت شریک می‌شوند. [نشانی بازدیدکنندگان](/docs/installation/docker-compose#نشانی-بازدیدکنندگان) و `nginx.service.externalTrafficPolicy` در چارت Helm را ببینید.

## کنترل کنید چه کسی وارد می‌شود

- **ورود یکپارچه.** در هر نسخه، افراد را با SAML یا OpenID Connect از راه ارائه‌دهندهٔ هویت خود وارد کنید: [SSO](/docs/identity/sso) و، برای همهٔ پروژه‌ها با هم، [SSO سراسری](/docs/identity/global-sso) را ببینید. ارائه‌دهندهٔ هویتی که اطلاعات ورود PIV یا CAC را می‌پذیرد، آن‌ها را از همین راه به OneUptime می‌آورد.
- **الزامی کنید.** **الزامی کردن SSO برای ورود** را برای کل سرور در **Admin Dashboard** > **تنظیمات** > **ورود یکپارچه** روشن کنید: آن‌گاه هر پروژه از همه جز مدیران ارشد SSO می‌خواهد، و صفحهٔ ورود فقط SSO را پیشنهاد می‌کند.
- **لینک‌های ورود.** صفحه ورود پیشنهاد می‌کند برای افراد لینکی ایمیل شود که آن‌ها را بدون رمز عبورشان وارد می‌کند؛ احراز هویت دومرحله‌ای همچنان اعمال می‌شود. **اجازه ورود با لینک ارسال‌شده به ایمیل** را در **Admin Dashboard** > **تنظیمات** > **احراز هویت** خاموش کنید تا این گزینه از صفحه برداشته شود و لینک‌هایی که قبلاً ارسال شده‌اند دیگر کار نکنند. به [با لینک ارسال‌شده به ایمیل وارد شوید](/docs/introduction/your-account#با-لینک-ارسالشده-به-ایمیل-وارد-شوید) مراجعه کنید.
- **دو عامل.** کسانی که با رمز عبور وارد می‌شوند می‌توانند یک اپلیکیشن احراز هویت یا یک کلید امنیتی را به‌عنوان عامل دوم اضافه کنند.
- **دو عامل برای مدیران ارشد.** **الزامی‌کردن احراز هویت دومرحله‌ای برای همه مدیران ارشد** را در **Admin Dashboard** > **تنظیمات** > **احراز هویت** روشن کنید تا هر مدیر ارشدی که با رمز عبور یا پیوندی که با ایمیل فرستاده شده وارد می‌شود، گام دوم را هم بردارد، از جمله کسی که بعداً مدیر ارشد می‌شود. روشن‌کردن آن، مدیران ارشدی را که عامل دومی ندارند از حسابشان بیرون می‌برد، جز در نشستی که آن را روشن کرده است، و هر کدام از آن‌ها در ورود بعدی‌اش یک اپلیکیشن احراز هویت یا یک کلید امنیتی راه‌اندازی می‌کند. تا وقتی روشن است، هیچ مدیر ارشدی نمی‌تواند احراز هویت دومرحله‌ای خودش را خاموش کند. مدیران ارشدی که حسابشان را ورود یکپارچه ساخته است کنار گذاشته می‌شوند: ارائه‌دهندهٔ هویتشان عامل دوم را می‌خواهد. فقط وقتی با پیوندی که با ایمیل فرستاده شده وارد می‌شوند، گام دوم را هم برمی‌دارند.
- **حساب‌ها.** حساب‌ها را با [SCIM](/docs/identity/scim) (در Enterprise Edition) از ارائه‌دهندهٔ هویت خود بسازید و حذف کنید، تا کسی که می‌رود با حذف حسابش دسترسی‌اش را از دست بدهد.
- **پیشنهادهای دعوت.** وقتی افراد نشانی‌ای را برای دعوت تایپ می‌کنند، OneUptime افراد خود پروژه‌شان را پیشنهاد می‌کند، و همهٔ حساب‌های سرور را فقط به مدیران ارشد پیشنهاد می‌دهد. اگر سرور میزبان بیش از یک سازمان است، **پیشنهاد همه حساب‌های این سرور** را در **Admin Dashboard** > **تنظیمات** > **احراز هویت** خاموش بگذارید: اگر روشن باشد، نام و ایمیل همهٔ حساب‌های سرور را به هر کسی که می‌تواند افراد را به یک پروژه دعوت کند نشان می‌دهد.
- **نشست‌ها.** با [مدت نشست](/docs/self-hosted/session-length) (در Enterprise Edition) محدود کنید که یک ورود چه مدت دوام می‌آورد، و چه مدت می‌تواند بدون استفاده بماند.
- **کمترین دسترسی.** به هر فرد، تیم و کلید API فقط دسترسی‌هایی را بدهید که لازم دارد، و به هر کلید API یک تاریخ انقضا. [دسترسی‌ها](/docs/permissions/index) را ببینید.

### راه‌دادن دوبارهٔ یک مدیر ارشد

مدیر ارشدی که گام دوم یا رمز عبورش را از دست داده است از مدیر ارشد دیگری می‌خواهد آن را بازنشانی کند. تنها مدیر ارشد با یک فرمان، از همان جایی که OneUptime اجرا می‌شود، دوباره راه داده می‌شود:

:::tabs
@tab Docker Compose
از پوشه‌ای که OneUptime در آن نصب شده است:

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T app oneuptime recover-admin you@example.com
```
@tab Kubernetes
```bash
kubectl exec deploy/<release>-app -n <namespace> -- oneuptime recover-admin you@example.com
```
:::

این فرمان اپلیکیشن‌های احراز هویت، کلیدهای عبور، کلیدهای امنیتی و کدهای پشتیبان حساب را حذف می‌کند، نشست‌هایش را پایان می‌دهد و پیوندی برای انتخاب رمز عبور تازه چاپ می‌کند. این پیوند یک بار و تا یک روز برای هر کسی که آن را داشته باشد کار می‌کند. اگر پیش‌تر گام دوم خواسته می‌شد، همچنان خواسته می‌شود: حساب در ورود بعدی یکی تازه راه‌اندازی می‌کند. این فرمان فقط برای مدیران ارشد کار می‌کند و در [گزارش ممیزی](/docs/configuration/audit-logs) (در Enterprise Edition) پروژه‌هایشان ثبت می‌شود.

در شروع سریع مستقل، `docker compose -f compose.quickstart.yml exec -T app oneuptime recover-admin you@example.com` را اجرا کنید.

## آنچه رخ می‌دهد را ثبت کنید

- [گزارش‌های ممیزی](/docs/configuration/audit-logs) (در Enterprise Edition) را در هر پروژه روشن کنید. هر مدخل ثبت می‌کند چه کسی اقدام کرد، با کدام منبع چه کرد، و چه چیزی تغییر کرد؛ هیچ‌کس نمی‌تواند مدخلی را ویرایش یا حذف کند، و هر مدخل از ۷ تا ۱۸۰ روز نگه داشته می‌شود.
- برای نگه داشتن طولانی‌تر مدخل‌ها، آن‌ها را همان هنگام ثبت به SIEM، گیرندهٔ syslog یا فضای ذخیره‌سازی خود بفرستید: [خروجی گزارش ممیزی](/docs/configuration/audit-log-export) را ببینید.
- گزارش ممیزی Kubernetes، و لاگ‌های متعادل‌کننده بار و گره‌های شما، از پلتفرم شما می‌آیند.

## رازها را در انبار رازهای خود نگه دارید

گذرواژه‌ها و کلیدهایی را که چارت لازم دارد، به‌جای `values.yaml`، به‌صورت رازهای Kubernetes که خودتان می‌سازید، از راه مقادیر `existingSecret` و `externalSecrets` چارت به آن بدهید. [رازها](/docs/self-hosted/secrets) هر کدام از آن‌ها را فهرست می‌کند، و اینکه تغییرش چه چیزی را خراب می‌کند و چگونه آن را بچرخانید. مقدار `encryptionSecret` را فقط با جاب چرخشی که آن صفحه شرح می‌دهد بچرخانید: یک مقدار تازه به‌تنهایی همهٔ اطلاعات ورود ذخیره‌شده را ناخوانا می‌کند. یک رونوشت از `ENCRYPTION_SECRET` را کنار پشتیبان‌هایتان نگه دارید: پشتیبانی که بدون آن بازیابی شود، همهٔ اطلاعات ورودی را که در خود دارد خالی می‌خواند.

### خواندن رازها از فایل‌ها

هر یک از این تنظیمات می‌تواند به‌جای آن از یک فایل بیاید. مقدار `NAME_FILE` را روی مسیر فایل بگذارید، مانند `ENCRYPTION_SECRET_FILE=/run/secrets/encryption_secret`، تا OneUptime مقدار `NAME` را از فایل بخواند، بدون فاصله‌ها و شکست‌های خط پیرامون آن:

- `ENCRYPTION_SECRET`، `ENCRYPTION_SECRET_PREVIOUS`، `ONEUPTIME_SECRET` و `REGISTER_PROBE_KEY`
- `CLICKHOUSE_PASSWORD`، و گذرواژه‌های Valkey: `VALKEY_PASSWORD` و `VALKEY_SENTINEL_PASSWORD`
- رازهای ایمیل سرور: `GLOBAL_EMAIL_SMTP_PASSWORD`، `GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_SECRET`، `GLOBAL_EMAIL_SENDGRID_API_KEY`، `GLOBAL_EMAIL_AMAZON_SES_SECRET_ACCESS_KEY`، `GLOBAL_EMAIL_MAILGUN_API_KEY`، `GLOBAL_EMAIL_POSTMARK_SERVER_TOKEN` و `GLOBAL_EMAIL_RESEND_API_KEY`
- `GLOBAL_TWILIO_AUTH_TOKEN`، `VAPID_PRIVATE_KEY` و `LETS_ENCRYPT_ACCOUNT_KEY`
- `DATABASE_PASSWORD`، مانند قبل

وقتی هم `NAME` و هم `NAME_FILE` تنظیم شده باشند، فایل برنده است. هنگام شروع، لاگ OneUptime هر تنظیمی را که از یک فایل خوانده نام می‌برد، و می‌گوید اگر `NAME` مقدار دیگری داشت. هرگز محتوای یک فایل را در لاگ نمی‌نویسد. فایلی که نتواند بخواند، یا فایلی خالی، آن را متوقف می‌کند، و لاگ تنظیم و فایل را نام می‌برد.

### Docker Compose

فایل `config.env` همهٔ گذرواژه‌ها و کلیدهای یک نصب Docker Compose را در خود دارد، پس فقط مالکش باید بتواند آن را بخواند:

- فرمان `npm start` و نصب‌کننده، `config.env` را طوری می‌سازند که فقط مالکش بتواند آن را بخواند و بنویسد (حالت `600`). فرمان `npm start` با فایل `config.env` که خودتان از `config.example.env` کپی کرده‌اید هم، پیش از آنکه رازها را در آن بنویسد، همین کار را می‌کند.
- فرمان‌های `npm start` و `npm run doctor` دربارهٔ `config.env` قدیمی‌تری که کاربران دیگر سرور می‌توانند آن را بخوانند یا تغییر دهند هشدار می‌دهند. آن را با `npm run doctor -- --fix` خصوصی کنید، یا با:

```bash
chmod 600 config.env
```

- فرمان‌های `npm start`، `npm run update`، `npm run doctor` و `npm run backup` را با کاربری که مالک `config.env` است، یا با root، اجرا کنید. کاربر دیگری نمی‌تواند `config.env` خصوصی را بخواند: `npm start`، `npm run update` و `npm run doctor` متوقف می‌شوند و می‌گویند فایل مال کیست و چه چیزی را باید اجرا کرد. برای سپردن نصب به کاربر دیگر، فایل را با `sudo chown <user> config.env` به او بدهید.
- هیچ کانتینری `config.env` را نمی‌خواند: `npm start` تنظیمات آن را به Docker Compose می‌دهد. خصوصی بودن `config.env` چیزی را برای خود OneUptime تغییر نمی‌دهد.

برای اینکه یک راز را به‌کلی بیرون از `config.env` نگه دارید، آن را به‌صورت یک راز Docker به برنامه بدهید. برای `ENCRYPTION_SECRET`:

:::steps
### کلید را در یک فایل بگذارید

کلیدی را که OneUptime با آن اجرا می‌شود در فایلی بنویسید که فقط برنامه بتواند آن را بخواند. برنامه با UID 1000 اجرا می‌شود. همان کلید را نگه دارید: کلید تازه نمی‌تواند آنچه را OneUptime رمزنگاری کرده بخواند.

```bash
sudo install -d -m 700 /etc/oneuptime
sh Scripts/Install/WithConfig.sh sh -c 'printf "%s\n" "$ENCRYPTION_SECRET"' | sudo tee /etc/oneuptime/encryption_secret > /dev/null
sudo chown 1000 /etc/oneuptime/encryption_secret
sudo chmod 400 /etc/oneuptime/encryption_secret
```

### فایل را به برنامه بدهید

فایل `docker-compose.override.yml` را کنار `docker-compose.yml` بسازید، یا این را به فایل خودتان اضافه کنید:

```yaml title="docker-compose.override.yml"
services:
  app:
    secrets:
      - encryption_secret
  ingress:
    secrets:
      - encryption_secret
    environment:
      ENCRYPTION_SECRET_FILE: /run/secrets/encryption_secret
secrets:
  encryption_secret:
    file: /etc/oneuptime/encryption_secret
```

سرویس ingress فقط وقتی کلید را می‌خواند که نتواند گواهی‌هایش را از برنامه بخواهد.

### OneUptime را به فایل ارجاع دهید

در `config.env`، `ENCRYPTION_SECRET` را خالی کنید و فایل را نام ببرید:

```ini title="config.env"
ENCRYPTION_SECRET=
ENCRYPTION_SECRET_FILE=/run/secrets/encryption_secret
```

### OneUptime را دوباره راه بیندازید

```bash
npm start
```

برنامه می‌گوید کلید را از کجا خوانده است:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep ENCRYPTION_SECRET_FILE
```

این را چاپ می‌کند: `ENCRYPTION_SECRET is read from /run/secrets/encryption_secret, the file ENCRYPTION_SECRET_FILE names.`
:::

یک رونوشت از کلید را کنار پشتیبان‌هایتان نگه دارید: `npm run backup` پایگاه داده را ذخیره می‌کند، و پایگاه دادهٔ بازیابی‌شده به همان `ENCRYPTION_SECRET` نیاز دارد.

To rotate a key kept in a file without putting the old key back in `config.env`, copy the old key into a second secret file, mount it for the app, and set `ENCRYPTION_SECRET_PREVIOUS_FILE` in `config.env` to its path while the rotation runs.

رازهای `VAPID_PRIVATE_KEY`، `LETS_ENCRYPT_ACCOUNT_KEY`، `GLOBAL_TWILIO_AUTH_TOKEN` و `GLOBAL_EMAIL_` هم به همین روش، بدون ingress، منتقل می‌شوند: فقط برنامه آن‌ها را می‌خواند. مقادیر `ONEUPTIME_SECRET`، `REGISTER_PROBE_KEY`، `CLICKHOUSE_PASSWORD` و `VALKEY_PASSWORD` را در `config.env` نگه دارید: سرویس ingress، پراب‌ها، و سرویس‌های ClickHouse و Valkey که Docker Compose اجرا می‌کند هم آن‌ها را از همان‌جا می‌خوانند.

### Kubernetes

چارت رازهای هر پاد را از Kubernetes Secrets به آن می‌دهد. برای اینکه به‌جای آن، آن‌ها را از انبار رازهای خود بخوانید، آن‌ها را با [Secrets Store CSI Driver](https://secrets-store-csi-driver.sigs.k8s.io/) و ارائه‌دهندهٔ آن برای انبار خودتان، به‌صورت فایل سوار کنید: HashiCorp Vault، AWS Secrets Manager، Azure Key Vault یا Google Secret Manager. سپس `NAME_FILE` را به هر فایل ارجاع دهید.

در فضای نام نصب یک `SecretProviderClass` با نام `oneuptime-secrets` بسازید که کلید را در فایلی با نام `encryption-secret` قرار دهد. سپس این را به `values.yaml` اضافه کنید:

```yaml title="values.yaml"
extraVolumes:
  - name: oneuptime-secrets
    csi:
      driver: secrets-store.csi.k8s.io
      readOnly: true
      volumeAttributes:
        secretProviderClass: oneuptime-secrets
extraVolumeMounts:
  - name: oneuptime-secrets
    mountPath: /mnt/secrets
    readOnly: true
extraEnv:
  - name: ENCRYPTION_SECRET_FILE
    value: /mnt/secrets/encryption-secret
```

مقادیر سطح بالای `extraVolumes`، `extraVolumeMounts` و `extraEnv` به هر سرویسی که این رازها را می‌خواند می‌رسند، پس همهٔ آن‌ها همان کلید را می‌خوانند. چارت همچنان `ENCRYPTION_SECRET` را از Secret خودش تنظیم می‌کند: فایل برنده است، و لاگ هر پاد هنگام شروع فایل را نام می‌برد.

To rotate a key mounted from your secret store without copying the old key into a Kubernetes Secret, mount the old key as a second file (such as `/mnt/secrets/encryption-secret-previous`) and set `encryptionSecretRotation.previousSecret.file` to its path. The chart sets `ENCRYPTION_SECRET_PREVIOUS_FILE` on every pod and on the rotation Job.

با `ONEUPTIME_SECRET_FILE`، `helm test`، CronJob مربوط به doctor و گزارش پشتیبان‌گیری CloudNativePG کلید خوشه را از همان فایل می‌خوانند، پس چارت ولومی را که آن را نگه می‌دارد در پادهای آن‌ها هم سوار می‌کند. این دو CronJob با حساب‌های سرویس خودشان اجرا می‌شوند، `<release>-doctor` و `<release>-postgresql-cnpg-backup-report`: انباری که حساب‌های سرویس را با نامشان راه می‌دهد باید این دو را هم راه بدهد.

کلیدی را که نصب با آن اجرا می‌شود در انبار خود بگذارید. کلید تازه نمی‌تواند آنچه را OneUptime رمزنگاری کرده بخواند. این فرمان کلیدی را که چارت ساخته است چاپ می‌کند:

```bash
kubectl get secret <release>-secrets -n <namespace> -o jsonpath='{.data.encryption-secret}' | base64 -d
```

با HashiCorp Vault، از ارائه‌دهندهٔ CSI آن استفاده کنید. ابزار Vault Agent Injector به annotationهایی روی هر پاد نیاز دارد که چارت اجازهٔ افزودنشان را نمی‌دهد. گذرواژه‌های پایگاه‌های داده‌ای که چارت اجرا می‌کند در Secretهای چارت می‌مانند: پایگاه‌های داده آن‌ها را از همان‌جا می‌خوانند.

## از داده‌های ذخیره‌شده محافظت کنید

OneUptime پیکربندی و صف‌های کار را در PostgreSQL، تله‌متری را در ClickHouse، و کش را در Valkey نگه می‌دارد. ولوم‌هایی را که این‌ها به کار می‌برند با پلتفرم ذخیره‌سازی خود رمزنگاری کنید. از آن‌ها پشتیبان بگیرید و بازیابی را آزمایش کنید: Enterprise Edition، همان‌طور که [پشتیبان‌گیری](/docs/installation/backups) شرح می‌دهد، از PostgreSQL و ClickHouse در فضای ذخیره‌سازی سازگار با S3 که خودتان اجرا می‌کنید پشتیبان می‌گیرد.

ClickHouse سوابق خودش را هم نگه می‌دارد. هر پرس‌وجویی را که اجرا می‌کند، با مقدارهای جای‌گذاری‌شده‌اش، در `system.query_log` می‌نویسد، و در سطح‌های لاگ `debug` و `trace` شرط‌هایی را که برنامه‌ریزی می‌کند در لاگ سرور خود و `system.text_log` می‌نویسد. اسکن‌های امنیتی واژه‌هایی را که به دنبالشان هستند طوری می‌فرستند که هیچ‌یک از این سوابق، در هیچ سطح لاگی، آن‌ها را در خود نداشته باشد. خواندن‌هایی که مقدارهای یک فرد را مقایسه می‌کنند هم آن‌ها را به همین شکل می‌فرستند، و روی یک خوشه از پرس‌وجویی که به هر شارد فرستاده و در آن ثبت می‌شود هم بیرون می‌مانند: نشانی‌ای که کسی جست‌وجو می‌کند در کنار توکنی که یک قاعدهٔ پالایش آن را پشتش پنهان می‌کند، ایمیل‌ها، نشانی‌ها، URLها و هش‌های یک پرونده امنیتی، مقدارهایی که در هوش تهدید جست‌وجو می‌شوند، مدخل‌های یک فهرست پایش، نشانی‌هایی که ترافیک شبکه‌شان خوانده می‌شود، نام متریکی که مقداری را در خود دارد، و الگوهای یک نوع داده، از جمله الگوهای خودتان. اگر ClickHouse را روی تحلیل‌گر قدیمی‌ترش (`enable_analyzer = 0`) تنظیم کنید، خط‌های `trace` برخی نسخه‌ها، از جمله 24.8، هنوز می‌توانند مقداری را نشان دهند که یکی از این خواندن‌ها با یک ایندکس جست‌وجو می‌کند. خواندن‌های دیگر مقدارهایشان را همان‌طور که هستند می‌فرستند، مانند متن یک جست‌وجوی لاگ یا نشانی‌ای که در یک فیلتر تایپ شده است. ClickHouse خود OneUptime در سطح `warning` لاگ می‌نویسد و لاگ‌های سیستمی‌اش را برای مدتی محدود نگه می‌دارد. اگر ClickHouse خودتان را اجرا می‌کنید، همین کار را بکنید: `<logger><level>warning</level></logger>` را تنظیم کنید، و یک TTL روی `system.query_log` و `system.text_log`، همان‌طور که فایل‌های [Clickhouse/config.d](https://github.com/OneUptime/oneuptime/tree/main/Clickhouse/config.d) انجام می‌دهند.

## وصله کردن

هر نسخه را پیش از اجرا، همان‌طور که [امنیت زنجیرهٔ تأمین](/docs/self-hosted/supply-chain-security) نشان می‌دهد، بررسی کنید و یادداشت‌هایش را در [ارتقا](/docs/installation/upgrading) بخوانید. OneUptime اطلاعیه‌های امنیتی خود را در GitHub منتشر می‌کند؛ در شبکه‌ای بدون دسترسی به اینترنت، [بررسی به‌روزرسانی](/docs/self-hosted/update-checks) می‌تواند آن‌ها را از یک آینه بخواند و وقتی یکی از آن‌ها بر نسخه‌ای که اجرا می‌کنید اثر می‌گذارد، به مدیران ارشد شما خبر دهد.

دروازهٔ ورودی nginx را اجرا می‌کند، که OneUptime آن را درون ایمیج `nginx` خود می‌سازد، پس اصلاح‌های امنیتی nginx در نسخه‌های OneUptime به دست شما می‌رسند. برای دیدن اینکه دروازهٔ شما کدام nginx را اجرا می‌کند (در Docker Compose، از پوشه‌ای که OneUptime را در آن نصب کرده‌اید):

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec ingress nginx -v
```
@tab Kubernetes
```bash
kubectl exec -n <namespace> deploy/<release>-nginx -- nginx -v
```
:::

### تا وقتی بتوانید ارتقا دهید، HTTP/2 را خاموش کنید

دروازه روی پورت HTTPS نشانی خود نصب شما فقط وقتی HTTP/2 صحبت می‌کند که خودش TLS آن نشانی را خاتمه دهد، با یک گواهی Let's Encrypt (`PROVISION_SSL=true` در Docker Compose، `ssl.provision: true` در Kubernetes) یا گواهی خودتان (`SSL_CERTIFICATE_FILE`، `ssl.certificate.existingSecret`)، و بدون TLS روی پورت OTLP روی gRPC خود، یعنی ۴۳۱۷. وقتی یک متعادل‌کننده بار یا ingress متعلق به خودتان TLS را جلوی آن خاتمه می‌دهد، دروازه روی پورت HTTPS فقط HTTP/1.1 صحبت می‌کند.

پس وقتی nginx آسیب‌پذیری‌ای را در HTTP/2 اصلاح می‌کند و هنوز نمی‌توانید OneUptime را ارتقا دهید، HTTP/2 را روی دروازه‌ای که TLS را خاتمه می‌دهد خاموش کنید. راه‌حل، ارتقاست، و این تنظیم تا وقتی بتوانید ارتقا دهید HTTP/2 را می‌بندد. برای نمونه، nginx 1.30.7 آسیب‌پذیری‌های CVE-2026-123007 و CVE-2026-123633 را اصلاح کرد، که به هر کسی که به دروازه دسترسی دارد اجازه می‌داد فرایندهای worker آن را از کار بیندازد، و شاید کدی را در آن‌ها اجرا کند. دروازه‌ای که nginx قدیمی‌تری دارد هر دو را دارد، و از نسخه‌ای می‌آید که هنوز این تنظیم را ندارد: آن را ارتقا دهید.

:::tabs
@tab Docker Compose
```bash title="config.env"
NGINX_HTTP2=off
```

سپس کانتینرها را با `config.env` تازه دوباره بسازید:

```bash
npm run start
```
@tab Kubernetes
```yaml title="values.yaml"
nginx:
  http2: false
```

سپس آن را اعمال کنید:

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```
:::

آن‌گاه لاگ دروازه می‌گوید `HTTP/2 is off`. درخواستی که HTTP/2 می‌خواهد HTTP/1.1 می‌گیرد: این فرمان تا وقتی HTTP/2 خاموش است `1.1` را چاپ می‌کند، و وقتی روشن است `2` را.

```bash
curl -s -o /dev/null -w '%{http_version}\n' --http2 https://oneuptime.example.com
```

- **آنچه از کار می‌افتد.** OTLP روی gRPC به نشانی نصب شما. gRPC به HTTP/2 نیاز دارد، پس دروازه اتصال صادرکننده را رد می‌کند، و صادرکننده یک خطای TLS دربارهٔ پروتکل برنامه گزارش می‌دهد. OTLP روی HTTP همچنان کار می‌کند، و مرورگرها به HTTP/1.1 می‌روند.
- **چه مدت می‌ماند.** تا وقتی آن را برگردانید: `NGINX_HTTP2=on`، یا `nginx.http2: true` در Kubernetes. راه‌اندازی‌های دوباره و ارتقاها آن را نگه می‌دارند، پس وقتی دروازهٔ شما nginx اصلاح‌شده‌ای را اجرا کرد، آن را برگردانید. تا آن زمان، `npm start` و `npm run doctor` در Docker Compose، و `helm install` و `helm upgrade` در Kubernetes، می‌گویند که خاموش است.
- **آنچه اصلاح نمی‌کند.** هر چیزی بیرون از HTTP/2. همچنین nginx 1.30.7 آسیب‌پذیری CVE-2026-118899 را اصلاح کرد، یک حملهٔ منع سرویس روی TLS 1.3 که به هر شنوندهٔ HTTPS دارای گواهی می‌رسد، از جمله شنونده‌های صفحات وضعیت روی دامنه‌های اختصاصی‌شان. فقط ارتقا آن را اصلاح می‌کند.

## رمزنگاری و FIPS 140

ایمیج‌های OneUptime بیلدهای اعتبارسنجی‌شده با FIPS 140 نیستند. سرویس‌های آن با کتابخانه‌های رمزنگاری‌ای که به کار می‌برند، مانند OpenSSL و AWS-LC، ساخته شده‌اند و هیچ‌یک از این‌ها ماژولی اعتبارسنجی‌شده با FIPS 140 نیست. PostgreSQL، ClickHouse و Valkey کتابخانه‌های رمزنگاری خودشان را به کار می‌برند. اجرای گره‌های شما در حالت FIPS چیزی را که درون کانتینرها اجرا می‌شود تغییر نمی‌دهد.

جایی که رمزنگاری اعتبارسنجی‌شده با FIPS 140 لازم است:

- اتصال TLS از بیرون خوشه را در یک متعادل‌کننده بار یا کنترلر ingress که ماژولی اعتبارسنجی‌شده به کار می‌برد خاتمه دهید، و شبکهٔ داخلی خوشه را درون مرزهای خود نگه دارید.
- ولوم‌های پایگاه‌های داده را با ماژول اعتبارسنجی‌شدهٔ پلتفرم ذخیره‌سازی خود رمزنگاری کنید.
- دربارهٔ نیازهای خود با [OneUptime](mailto:sales@oneuptime.com) صحبت کنید.

### رمزنگاری پساکوانتومی (تبادل کلید ترکیبی TLS 1.3)

هنگامی که اینگرس nginx در OneUptime اتصال TLS را خاتمه می‌دهد (برای صفحات وضعیت روی دامنه‌های اختصاصی یا نشانی نصب شما با `PROVISION_SSL=true` / `SSL_CERTIFICATE_FILE`)، به صورت پیش‌فرض از `TLSv1.2 TLSv1.3` استفاده می‌کند و گروه‌های تبادل کلید ترکیبی پساکوانتومی ML-KEM را پیش از بازگشت کلاسیک ECDHE در اولویت قرار می‌دهد:

- **گروه‌های ترکیبی پیش‌فرض:** `X25519MLKEM768`، `SecP256r1MLKEM768` و `SecP384r1MLKEM1024` (NIST FIPS 203 ML-KEM ترکیب‌شده با X25519 / NIST P-256 / P-384 کلاسیک)، همراه با بازگشت خودکار به `X25519`، `prime256v1`، `secp384r1` و `secp521r1` برای کلاینت‌هایی که گروه‌های ترکیبی را اعلام نمی‌کنند.
- **TLS 1.3 سخت‌گیرانه یا گروه‌های سفارشی:** برای غیرفعال کردن TLS 1.2 مقدار `NGINX_SSL_PROTOCOLS="TLSv1.3"` (یا `nginx.sslProtocols: "TLSv1.3"` در Helm) را تنظیم کنید، یا `NGINX_SSL_ECDH_CURVE` (یا `nginx.sslEcdhCurve` در Helm) را برای سفارشی‌سازی فهرست گروه‌های OpenSSL بازنویسی کنید. پروتکل‌های منسوخ (`TLSv1`، `TLSv1.1`، `SSLv3`) هرگز پذیرفته نمی‌شوند. The ingress offers only the groups the OpenSSL its nginx links knows, in your order, and its log names any it left out, such as the ML-KEM groups before OpenSSL 3.5, or a typo: with none it knows, it offers `auto`, OpenSSL's own choice.
- **مشاهده‌پذیری و راستی‌آزمایی:** هر خط HTTPS در گزارش دسترسی اینگرس فیلدهای `tls_proto`، `tls_cipher` و `tls_group` (`$ssl_curve`) را ثبت می‌کند تا بتوانید میزان ترافیک مذاکره‌شده با ML-KEM ترکیبی در برابر ECDHE کلاسیک را بررسی کنید. همچنین می‌توانید یک نقطهٔ پایانی زنده را با OpenSSL 3.5+ آزمایش کنید:

```bash
openssl s_client -connect oneuptime.example.com:443 -tls1_3 -groups X25519MLKEM768 </dev/null 2>&1 | grep -E 'Protocol|Cipher|Negotiated TLS1\.3 group'
```

این کار توافق کلید TLS 1.3 را در برابر جمع‌آوری امروز و رمزگشایی در آینده محافظت می‌کند. گواهی‌های سرور X.509 تا زمان استانداردسازی امضاهای پساکوانتومی توسط مراجع صدور گواهی عمومی و مرورگرها همچنان کلاسیک (ECDSA/RSA) باقی می‌مانند و نکتهٔ FIPS 140 در بالا همچنان برقرار است.

## چک‌لیست

| الزام | کجا برآورده می‌شود |
| --- | --- |
| کانتینرها بدون root، بدون افزایش سطح دسترسی و با قابلیت‌های حذف‌شده اجرا می‌شوند | زمینه‌های امنیتی `app`، `worker` و `telemetryWriter`، مانند بالا؛ پیش‌فرض‌های پراب |
| هیچ اتصال خروجی غیرضروری | مقادیر نصب ایزوله، و سیاست‌های شبکهٔ شما |
| انتقال رمزنگاری‌شده | TLS در متعادل‌کننده بار یا ingress شما |
| ورود متمرکز، احراز هویت چندعاملی | SSO با **الزامی کردن SSO برای ورود**، عامل‌های ارائه‌دهندهٔ هویت شما |
| چرخهٔ عمر حساب | SCIM از ارائه‌دهندهٔ هویت شما |
| محدودیت‌های نشست | مدت نشست |
| ردپای ممیزی غیرقابل‌دستکاری که به‌صورت متمرکز نگه داشته می‌شود | گزارش‌های ممیزی و خروجی گزارش ممیزی |
| نرم‌افزار از منبعی شناخته‌شده | امضاهای ایمیج و چارت، SBOMها، گزارش‌های آسیب‌پذیری |
| رازهایی که بیرون از فایل‌های خواندنی نگه داشته می‌شوند | `config.env` که فقط مالکش می‌تواند بخواند؛ تنظیمات `NAME_FILE` با رازهای Docker یا یک ولوم رازهای CSI |
| رمزنگاری اعتبارسنجی‌شده با FIPS 140 | متعادل‌کننده بار، ingress و فضای ذخیره‌سازی شما، مانند بالا |

## گام‌های بعدی

:::cards
- [نگاشت کنترل‌های NIST SP 800-53](/docs/self-hosted/nist-800-53): هر خانوادهٔ کنترل، آنچه OneUptime پوشش می‌دهد، و آنچه بر عهدهٔ شما می‌ماند.
- [امنیت زنجیرهٔ تأمین](/docs/self-hosted/supply-chain-security): هر ایمیج و چارت را پیش از اجرا بررسی کنید.
- [نصب ایزوله (air-gapped)](/docs/installation/air-gapped): یک نسخه را به شبکه‌ای بدون اینترنت ببرید.
:::
